use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_store::auth::{AuthStore, TokenScope};
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct StubMux;

#[async_trait]
impl MultiplexerAdapter for StubMux {
    fn kind(&self) -> MuxKind {
        MuxKind::Rex
    }
    async fn check_available(&self) -> MuxResult<MuxHealth> {
        Ok(MuxHealth {
            kind: MuxKind::Rex,
            available: true,
            version: Some("stub".into()),
            message: None,
        })
    }
    async fn ensure_session(&self, label: &str, _cwd: &str) -> MuxResult<String> {
        Ok(format!("sess-{label}"))
    }
    async fn spawn_block(&self, session_id: &str, spec: SpawnSpec) -> MuxResult<MuxHandle> {
        Ok(MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: session_id.to_string(),
            session_label: spec.session_label,
            window_id: "win-1".into(),
            block_id: format!("blk-{}", uuid::Uuid::new_v4().simple()),
        })
    }
    async fn block_status(&self, _handle: &MuxHandle) -> MuxResult<BlockStatus> {
        Ok(BlockStatus::Running)
    }
    async fn capture(
        &self,
        _handle: &MuxHandle,
        _format: CaptureFormat,
        _trim: bool,
    ) -> MuxResult<String> {
        Ok(String::new())
    }
    async fn send_input(&self, _handle: &MuxHandle, _text: &str, _submit: bool) -> MuxResult<()> {
        Ok(())
    }
    async fn send_key(&self, _handle: &MuxHandle, _key: &str) -> MuxResult<()> {
        Ok(())
    }
    async fn kill_block(&self, _handle: &MuxHandle) -> MuxResult<()> {
        Ok(())
    }
    async fn kill_session(&self, _session_id: &str) -> MuxResult<()> {
        Ok(())
    }
    async fn focus_client(
        &self,
        client_id: Option<&str>,
        _handle: &MuxHandle,
    ) -> MuxResult<FocusOutcome> {
        Ok(FocusOutcome::Focused {
            client_id: client_id.unwrap_or("c1").into(),
        })
    }
}

fn init_git_repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "test@example.test"]);
    run(&["config", "user.name", "Test"]);
    std::fs::write(dir.join("README.md"), "# Test Repo\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
}

fn sample_profile(id: &str, name: &str) -> HarnessProfile {
    HarnessProfile {
        id: id.into(),
        name: name.into(),
        description: String::new(),
        kind: HarnessKind::Pi,
        binary: "pi".into(),
        builtin: false,
        agent_dir_mode: HarnessAgentDirMode::HostSymlink,
        managed_agent_dir: None,
        host_symlinks: vec![],
        extra_extensions: vec![],
        extra_skills: vec![],
        declined_skills: vec![],
        declined_extensions: vec![],
        declined_mcp_servers: vec![],
        declined_personas: vec![],
        stage_env: BTreeMap::new(),
        env_passthrough: vec![],
        mcp_allowlist: McpAllowlist::default(),
        enabled_models: vec![],
        default_models: vec![ModelSpec {
            provider: "anthropic".into(),
            id: "claude-sonnet-4-6".into(),
            thinking: ThinkingLevel::Medium,
        }],
        persona_models: BTreeMap::new(),
        writable_dirs: vec![],
        catalog_refresh: None,
    }
}

async fn json_body<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "JSON decode error: {e}; body={}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

#[tokio::test]
async fn phase_a_global_default_config_writethrough_precedence_and_delete_protection() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-phase-a-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo-alpha");
    init_git_repo(&repo_dir);

    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(StubMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    // Seed two additional harness profiles: `pi-gw` and `pi-alt`.
    {
        let store = state.store.lock().unwrap();
        let gw = sample_profile("pi-gw", "Pi Gateway");
        let alt = sample_profile("pi-alt", "Pi Alt");
        store.upsert_harness_profile(&gw).unwrap();
        store.upsert_harness_profile(&alt).unwrap();
        config_dir::write_harness_profile_yaml(&cfg_dir, &gw).unwrap();
        config_dir::write_harness_profile_yaml(&cfg_dir, &alt).unwrap();
    }

    // Add scoped bearer token store to verify auth rules on /api/settings*.
    let auth_store = AuthStore::open(tmp.join("auth.db")).unwrap();
    let tok = auth_store
        .create_token("ci", &[TokenScope::Read, TokenScope::IntakeWrite], 1)
        .unwrap();
    *state.auth_store.lock().unwrap() = Some(auth_store);

    let app = build_app(state.clone());

    // 1. Scoped bearer token can GET /api/settings (200) but CANNOT PUT /api/settings/default-harness (403).
    let r_tok_get = app
        .clone()
        .oneshot(
            Request::get("/api/settings")
                .header("authorization", format!("Bearer {}", tok.plaintext_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tok_get.status(), StatusCode::OK);
    let initial_settings: FactorySettings = json_body(r_tok_get).await;
    assert_eq!(initial_settings.default_harness_id, DEFAULT_HARNESS_ID);

    let r_tok_put = app
        .clone()
        .oneshot(
            Request::put("/api/settings/default-harness")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {}", tok.plaintext_token))
                .body(Body::from(r#"{"default_harness_id":"pi-gw"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tok_put.status(), StatusCode::FORBIDDEN);

    // 2. Loopback PUT /api/settings/default-harness persists to BOTH SQLite & config.yaml.
    let r_put = app
        .clone()
        .oneshot(
            Request::put("/api/settings/default-harness")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"default_harness_id":"pi-gw"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_put.status(), StatusCode::OK);
    assert_eq!(
        config_dir::load_manifest(&cfg_dir)
            .unwrap()
            .default_harness_id
            .as_deref(),
        Some("pi-gw")
    );

    // Snapshot exposes `default_harness_id == "pi-gw"`.
    let r_snap = app
        .clone()
        .oneshot(Request::get("/api/state").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let snap: FactorySnapshot = json_body(r_snap).await;
    assert_eq!(snap.default_harness_id, "pi-gw");

    // 3. Register a Project (no project default_harness_id).
    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "alpha".into(),
                        name: "Alpha".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "repo-alpha".into(),
                            local_path: repo_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "app".into(),
                            in_repo_memory_paths: vec![],
                            delivery_mode: None,
                            pr_plugin_id: None,
                        }],
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_proj.status(), StatusCode::OK);
    let created_proj: CreateProjectResponse = json_body(r_proj).await;
    let project_id = created_proj.project.id.clone();
    let repo_id = created_proj.repositories[0].id.clone();

    // 4. Start Run #1 with NO override -> binds Global Factory Default `pi-gw` and `node_id: local`.
    let r_run1 = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Use Global Default".into(),
                        description: "Should bind pi-gw".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: None,
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_run1.status(), StatusCode::OK);
    let started1: StartRequirementResponse = json_body(r_run1).await;
    {
        let store = state.store.lock().unwrap();
        let run1 = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started1.run_id)
            .unwrap();
        assert_eq!(run1.harness_id, "pi-gw");
        assert_eq!(run1.node_id, NodeId::local());
        let att1 = store
            .list_stage_attempts(Some(&run1.id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started1.attempt_id)
            .unwrap();
        assert_eq!(att1.harness_id.as_deref(), Some("pi-gw"));
    }

    // 5. Set Project default harness to `pi-plain`, then start Run #2 (no Run override -> `pi-plain`)
    //    AND Run #3 (explicit Run override `pi-alt` -> `pi-alt` beats Project & Global!).
    let r_proj_h = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}/harness"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"default_harness_id":"pi-plain"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_proj_h.status(), StatusCode::OK);

    let r_run2 = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Use Project Default".into(),
                        description: "Should bind pi-plain".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: None,
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_run2.status(), StatusCode::OK);
    let started2: StartRequirementResponse = json_body(r_run2).await;

    let r_run3 = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Use Run Override".into(),
                        description: "Should bind pi-alt".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-alt".into()),
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: None,
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_run3.status(), StatusCode::OK);
    let started3: StartRequirementResponse = json_body(r_run3).await;

    {
        let store = state.store.lock().unwrap();
        let runs = store.list_runs().unwrap();
        let run2 = runs.iter().find(|r| r.id == started2.run_id).unwrap();
        let run3 = runs.iter().find(|r| r.id == started3.run_id).unwrap();
        assert_eq!(run2.harness_id, "pi-plain");
        assert_eq!(run3.harness_id, "pi-alt");
    }

    // 6. Active Run using `pi-alt` blocks DELETE /api/harnesses/pi-alt (409 Conflict)!
    let r_del_active = app
        .clone()
        .oneshot(
            Request::delete("/api/harnesses/pi-alt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del_active.status(), StatusCode::CONFLICT);

    // 7. Global Default `pi-gw` cannot be deleted (409 Conflict).
    let r_del_global = app
        .clone()
        .oneshot(
            Request::delete("/api/harnesses/pi-gw")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del_global.status(), StatusCode::CONFLICT);

    // 8. Stage-level override harness on an active Run bound to `pi-plain` ALSO blocks deletion (409)!
    {
        let store = state.store.lock().unwrap();
        let stage_prof = sample_profile("pi-stage-only", "Pi Stage Only");
        store.upsert_harness_profile(&stage_prof).unwrap();
        config_dir::write_harness_profile_yaml(&cfg_dir, &stage_prof).unwrap();
        let att2 = store.list_stage_attempts(Some(&started2.run_id)).unwrap()[0].clone();
        store
            .update_stage_attempt_harness(&att2.id, "pi-stage-only")
            .unwrap();
    }
    let r_del_stage_override = app
        .clone()
        .oneshot(
            Request::delete("/api/harnesses/pi-stage-only")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del_stage_override.status(), StatusCode::CONFLICT);

    // 8b. A Run parked at `enqueue` (bound to `pi-plain`, zero harness attempts yet) whose future
    //     stage `fix` explicitly declares `harness: pi-future` MUST protect `pi-future` from BOTH
    //     deletion (409) AND non-Pi kind downgrade (409)!
    {
        let store = state.store.lock().unwrap();
        let future_prof = sample_profile("pi-future", "Pi Future Stage");
        store.upsert_harness_profile(&future_prof).unwrap();
        config_dir::write_harness_profile_yaml(&cfg_dir, &future_prof).unwrap();
    }
    let mut future_spec =
        factory_engine::parse_and_validate_workflow_v2(factory_engine::FEATURE_SDLC_V2_YAML)
            .unwrap();
    assert_eq!(future_spec.stages[0].id, "enqueue");
    assert_eq!(future_spec.stages[1].kind, StageKind::Harness);
    future_spec.stages[1].harness = Some("pi-future".into());
    let wf_future_stage = serde_yaml::to_string(&future_spec).unwrap();
    let r_future_run = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Parked Enqueue Future Harness".into(),
                        description: "Protects future stage harness before first attempt".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(wf_future_stage),
                        workflow_id: None,
                        harness_id: Some("pi-plain".into()),
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: None,
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_future_run.status(), StatusCode::OK);

    let r_del_future = app
        .clone()
        .oneshot(
            Request::delete("/api/harnesses/pi-future")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del_future.status(), StatusCode::CONFLICT);

    let mut downgraded_future = sample_profile("pi-future", "Pi Future Downgraded");
    downgraded_future.kind = HarnessKind::Codex;
    downgraded_future.binary = "codex".into();
    let r_downgrade_future = app
        .clone()
        .oneshot(
            Request::put("/api/harnesses/pi-future")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&downgraded_future).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_downgrade_future.status(), StatusCode::CONFLICT);

    // 9. Non-Pi profile (Codex) is rejected for Global Default AND workflow start (zero leaked runs!).
    {
        let store = state.store.lock().unwrap();
        let mut codex = sample_profile("codex-pty", "Codex PTY");
        codex.kind = HarnessKind::Codex;
        codex.binary = "codex".into();
        store.upsert_harness_profile(&codex).unwrap();
    }
    let r_codex_default = app
        .clone()
        .oneshot(
            Request::put("/api/settings/default-harness")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"default_harness_id":"codex-pty"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_codex_default.status(), StatusCode::BAD_REQUEST);

    let runs_before_codex = state.store.lock().unwrap().list_runs().unwrap().len();
    let r_codex_start = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Reject Non-Pi Workflow".into(),
                        description: "Must fail before persisting run".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("codex-pty".into()),
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: None,
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_codex_start.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        state.store.lock().unwrap().list_runs().unwrap().len(),
        runs_before_codex,
        "rejected non-Pi workflow start must persist zero runs"
    );

    // 9b. Later-stage non-Pi override (e.g. enqueue -> discover with harness: codex-pty) is ALSO rejected
    //     at preflight BEFORE persisting any Run or creating worktrees!
    let mut late_codex_spec =
        factory_engine::parse_and_validate_workflow_v2(factory_engine::FEATURE_SDLC_V2_YAML)
            .unwrap();
    late_codex_spec.stages[1].harness = Some("codex-pty".into());
    let wf_late_codex = serde_yaml::to_string(&late_codex_spec).unwrap();
    let r_late_codex = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Reject Late Stage Non-Pi".into(),
                        description: "Must fail preflight before persisting enqueue run".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(wf_late_codex),
                        workflow_id: None,
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: None,
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_late_codex.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        state.store.lock().unwrap().list_runs().unwrap().len(),
        runs_before_codex
    );

    // 9c. Updating OR overwrite-importing a protected profile (`pi-gw` Global Default, or `pi-plain`)
    //     to a non-Pi kind MUST be rejected (409 for active Global Default, 400 for `pi-plain`)!
    {
        let mut downgraded_gw = sample_profile("pi-gw", "Pi Gateway Downgraded");
        downgraded_gw.kind = HarnessKind::Codex;
        downgraded_gw.binary = "codex".into();

        let r_put_downgrade = app
            .clone()
            .oneshot(
                Request::put("/api/harnesses/pi-gw")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&downgraded_gw).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_put_downgrade.status(), StatusCode::CONFLICT);

        let r_imp_downgrade = app
            .clone()
            .oneshot(
                Request::post("/api/harnesses/import")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&ImportHarnessProfileRequest {
                            yaml: serde_yaml::to_string(&downgraded_gw).unwrap(),
                            overwrite: true,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_imp_downgrade.status(), StatusCode::CONFLICT);

        let mut downgraded_plain = builtin_pi_plain_profile();
        downgraded_plain.kind = HarnessKind::CustomPty;
        let r_plain_downgrade = app
            .clone()
            .oneshot(
                Request::put("/api/harnesses/pi-plain")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&downgraded_plain).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_plain_downgrade.status(), StatusCode::BAD_REQUEST);
    }

    // 10. Transactional run-creation guard rejects a concurrently-deleted custom harness
    //     across BOTH v2 persistence AND manual `persist_launch_intent`!
    {
        let store = state.store.lock().unwrap();
        let req_ghost = Requirement {
            ephemeral: false,
            id: "req-ghost".into(),
            project_id: project_id.clone(),
            slug: "req-ghost".into(),
            title: "Ghost".into(),
            description: "Ghost".into(),
            target_repo_ids: vec![repo_id.clone()],
            workflow_family: "bugfix-fast".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: RequirementWorkKind::Bug,
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: Some("deleted-harness".into()),
            external_metadata_json: None,
            created_at_ms: 1,
            preferred_workflow_params: Default::default(),
        };
        let ws = RequirementWorkspace::new(
            tmp.join("ghost-ws").to_string_lossy(),
            vec![RepoWorktree {
                repo_id: repo_id.clone(),
                slug: "repo-alpha".into(),
                path: repo_dir.to_string_lossy().into_owned(),
                branch: "main".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap();
        let run_ghost = Run {
            ephemeral: false,
            id: "run-ghost".into(),
            requirement_id: "req-ghost".into(),
            workflow_id: "bugfix-fast-v2".into(),
            workflow_yaml: factory_engine::BUGFIX_FAST_V2_YAML.into(),
            auto_merge_when_green: false,
            harness_id: "deleted-harness".into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Queued,
            current_stage: "fix".into(),
            intervention_reason: None,
            workspace: ws,
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        };
        let att_ghost = StageAttempt {
            id: "att-ghost".into(),
            run_id: "run-ghost".into(),
            change_id: None,
            stage_id: "fix".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Fix".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: Some("deleted-harness".into()),
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 1,
            ended_at_ms: None,
        };
        let err = store
            .persist_requirement_start_v2_atomic(
                &req_ghost, &run_ghost, None, &att_ghost, None, None, 1,
            )
            .unwrap_err();
        assert!(matches!(
            err,
            factory_store::StoreError::TransitionConflict(_)
        ));

        let default_proj = store.list_projects().unwrap().into_iter().next().unwrap();
        let default_repo = store
            .list_repositories()
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let err_manual = store
            .persist_launch_intent(
                &default_proj,
                &default_repo,
                &req_ghost,
                &run_ghost,
                &att_ghost,
            )
            .unwrap_err();
        assert!(matches!(
            err_manual,
            factory_store::StoreError::TransitionConflict(_)
        ));

        // Even when run.harness_id & attempt.harness_id are `pi-plain`, a missing/downgraded
        // future stage override in `run.workflow_yaml` MUST ALSO fail inside the write transaction!
        let mut wf_ghost_stage =
            factory_engine::parse_and_validate_workflow_v2(factory_engine::FEATURE_SDLC_V2_YAML)
                .unwrap();
        wf_ghost_stage.stages[1].harness = Some("deleted-future-stage-harness".into());
        let mut run_future_ghost = run_ghost.clone();
        run_future_ghost.harness_id = DEFAULT_HARNESS_ID.into();
        run_future_ghost.workflow_yaml = serde_yaml::to_string(&wf_ghost_stage).unwrap();
        let mut att_future_ghost = att_ghost.clone();
        att_future_ghost.harness_id = Some(DEFAULT_HARNESS_ID.into());
        let err_future = store
            .persist_requirement_start_v2_atomic(
                &req_ghost,
                &run_future_ghost,
                None,
                &att_future_ghost,
                None,
                None,
                1,
            )
            .unwrap_err();
        assert!(matches!(
            err_future,
            factory_store::StoreError::TransitionConflict(_)
        ));
    }

    // 11. Run-to-node pinning: an engine on `node-b` refuses to launch a Queued attempt whose Run is pinned to `local`!
    {
        let queued_att_id = "att-node-pin-check";
        {
            let store = state.store.lock().unwrap();
            store
                .upsert_node(&Node {
                    id: NodeId("node-b".into()),
                    label: "Node B".into(),
                    transport_kind: TransportKind::Ssh,
                    mux_kind: MuxKind::Rex,
                    ssh_host: Some("node-b.example.test".into()),
                    work_root: work_root.to_string_lossy().into_owned(),
                    projects_root: None,
                    max_concurrent_stages: None,
                    provided_harnesses: vec![],
                    health: NodeHealth {
                        status: NodeStatus::Online,
                        message: None,
                        git_available: true,
                        mux_available: true,
                        harness_available: true,
                        checked_at_ms: 1,
                    },
                })
                .unwrap();
            store
                .upsert_stage_attempt(&StageAttempt {
                    id: queued_att_id.into(),
                    run_id: started1.run_id.clone(),
                    change_id: None,
                    stage_id: "fix".into(),
                    stage_kind: StageKind::Harness,
                    board_column: SemanticBoardColumn::Implement,
                    stage_label: Some("Fix".into()),
                    attempt_no: 2,
                    parent_attempt_id: Some(started1.attempt_id.clone()),
                    transition_reason: Some("node_pin_check".into()),
                    node_id: Some(NodeId("node-b".into())), // even if attempt had node-b, run.node_id == local MUST win!
                    harness_id: Some("pi-gw".into()),
                    persona_id: Some("careful-implementer".into()),
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::Queued,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: 999,
                    ended_at_ms: None,
                })
                .unwrap();
        }
        let engine_b = factory_engine::FactoryEngine::new(
            Arc::new(LocalTransport::new(NodeId("node-b".into()))),
            Arc::new(StubMux),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            None,
        );
        let err = engine_b
            .launch_queued_v2_attempt(&state.store, &started1.run_id, queued_att_id)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("pinned to node"),
            "expected run-level node pinning error, got: {err}"
        );
        // Seed an actionable pending control intent on `started1.run_id` (`local`-pinned):
        // mismatched `node-b` MUST return 0 and leave the pending intent completely untouched!
        {
            let store = state.store.lock().unwrap();
            store
                .upsert_task_memory_entry(&TaskMemoryEntry {
                    id: "tm-pending-pin-test".into(),
                    run_id: started1.run_id.clone(),
                    change_id: None,
                    scope_kind: TaskMemoryScopeKind::Initiative,
                    mem_key: "control/pending_action/cancel".into(),
                    content: r#"{"kind":"cancel_run"}"#.into(),
                    content_sha256: "0".repeat(64),
                    revision: 1,
                    updated_at_ms: 1500,
                })
                .unwrap();
        }
        assert_eq!(
            engine_b
                .reconcile_pending_v2_control_actions_for_run(&state.store, &started1.run_id, 2000)
                .await
                .unwrap(),
            0
        );
        {
            let store = state.store.lock().unwrap();
            let remaining = store
                .list_task_memory_entries(&started1.run_id, None)
                .unwrap();
            assert!(
                remaining
                    .iter()
                    .any(|e| e.mem_key == "control/pending_action/cancel"),
                "mismatched node-b must NOT consume or mutate local-pinned run's pending cancel_run action"
            );
            let run_still_active = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == started1.run_id)
                .unwrap();
            assert_ne!(run_still_active.status, RunStatus::Cancelled);
        }
    }

    // 12. Restart reload: valid `config.yaml#default_harness_id` loads cleanly; missing profile fails loudly!
    {
        let fresh_store = FactoryStore::open(&db_path).unwrap();
        let state_reloaded = AppState::new_with_pr_plugin(
            fresh_store,
            Arc::new(LocalTransport::new(NodeId::local())),
            Arc::new(StubMux),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
            None,
        );
        state_reloaded
            .configure_local_config_dir(cfg_dir.clone())
            .unwrap();
        state_reloaded.ensure_live_defaults().unwrap();
        assert_eq!(
            state_reloaded
                .store
                .lock()
                .unwrap()
                .get_global_default_harness()
                .unwrap(),
            "pi-gw"
        );

        // Now corrupt manifest `default_harness_id` to a missing profile -> startup MUST error!
        config_dir::write_manifest_default_harness(&cfg_dir, "does-not-exist").unwrap();
        let bad_err = state_reloaded.ensure_live_defaults().unwrap_err();
        assert!(
            format!("{bad_err:?}").contains("does-not-exist"),
            "expected loud startup error on missing default_harness_id, got: {bad_err:?}"
        );
        // Restore valid manifest default, then test that editing `pi-future.yaml` on disk to
        // non-Pi (`codex`) is rejected at startup and leaves the SQLite profile untouched!
        config_dir::write_manifest_default_harness(&cfg_dir, "pi-gw").unwrap();
        let mut disk_downgraded = sample_profile("pi-future", "Pi Future Disk Downgrade");
        disk_downgraded.kind = HarnessKind::Codex;
        disk_downgraded.binary = "codex".into();
        config_dir::write_harness_profile_yaml(&cfg_dir, &disk_downgraded).unwrap();

        let disk_err = state_reloaded.ensure_live_defaults().unwrap_err();
        assert!(
            format!("{disk_err:?}").contains("pi-future"),
            "expected startup to reject non-Pi disk downgrade of active-run harness, got: {disk_err:?}"
        );
        let kept = state_reloaded
            .store
            .lock()
            .unwrap()
            .get_harness_profile("pi-future")
            .unwrap()
            .unwrap();
        assert_eq!(kept.kind, HarnessKind::Pi);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
