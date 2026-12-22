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
                        slug: "alpha".into(),
                        name: "Alpha".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "repo-alpha".into(),
                            local_path: repo_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "app".into(),
                            in_repo_memory_paths: vec![],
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
                        harness_id: None,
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
                        harness_id: None,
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
                        harness_id: Some("pi-alt".into()),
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

    let _ = std::fs::remove_dir_all(&tmp);
}
