use std::collections::BTreeMap;
use std::process::Command;
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

#[derive(Default)]
struct RecordingMux {
    spawned: StdMutex<Vec<SpawnSpec>>,
}

#[async_trait]
impl MultiplexerAdapter for RecordingMux {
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
        let label = spec.session_label.clone();
        self.spawned.lock().unwrap().push(spec);
        Ok(MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: session_id.to_string(),
            session_label: label,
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
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.email", "test@example.test"],
        &["config", "user.name", "Test"],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    std::fs::write(dir.join("README.md"), "# Repo\n").unwrap();
    assert!(
        Command::new("git")
            .args(["add", "."])
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success()
    );
}

fn sample_pi_profile(id: &str, declined_personas: Vec<&str>) -> HarnessProfile {
    HarnessProfile {
        id: id.into(),
        name: id.into(),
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
        declined_personas: declined_personas.into_iter().map(str::to_string).collect(),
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
async fn phase_c_node_groups_fallback_rules_and_memory_injected_skills() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-phase-c-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo(&repo_dir);

    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let mux = Arc::new(RecordingMux::default());
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        mux.clone(),
        Arc::new(PiHarnessAdapter::new()),
        work_root,
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_harness_profile(&sample_pi_profile("pi-gw", vec!["staff-explorer"]))
            .unwrap();
        store
            .upsert_harness_profile(&sample_pi_profile("pi-alt", vec![]))
            .unwrap();
        store
            .upsert_harness_profile(&sample_pi_profile("pi-solo", vec![]))
            .unwrap();
        let mut codex = sample_pi_profile("codex-pty", vec![]);
        codex.kind = HarnessKind::Codex;
        codex.binary = "codex".into();
        store.upsert_harness_profile(&codex).unwrap();
    }

    let app = build_app(state.clone());

    // Create Project + seed a Memory-Injected Skill and a secret-containing skill (which MUST be rejected).
    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        slug: "gamma".into(),
                        name: "Gamma".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "repo".into(),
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
    let created_proj: CreateProjectResponse = json_body(r_proj).await;
    let project_id = created_proj.project.id;
    let repo_id = created_proj.repositories[0].id.clone();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_memory_doc(&MemoryDoc {
                id: "mem-skill-safe".into(),
                layer: MemoryLayer::Project,
                source_kind: MemorySourceKind::FactoryRepo,
                scope_id: "gamma".into(),
                rel_path: "skills/rust-safety.md".into(),
                title: "Rust Safety".into(),
                body: "# Rust Safety Playbook\nAlways run clippy with -D warnings.".into(),
                content_sha256: "1".repeat(64),
                updated_at_ms: 10,
            })
            .unwrap();
        store
            .upsert_memory_doc(&MemoryDoc {
                id: "mem-skill-secret".into(),
                layer: MemoryLayer::Project,
                source_kind: MemorySourceKind::FactoryRepo,
                scope_id: "gamma".into(),
                rel_path: "skills/bad-secret.md".into(),
                title: "Leaked".into(),
                body: "api_key=sk-live-do-not-inject".into(),
                content_sha256: "2".repeat(64),
                updated_at_ms: 11,
            })
            .unwrap();
    }

    // 1. NodeGroup CRUD + sole-harness delete protection + `(NodeGroup, Harness)` admission.
    let r_ng1 = app
        .clone()
        .oneshot(
            Request::post("/api/node-groups")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&NodeGroup {
                        id: "local-pool".into(),
                        name: "Local Pool".into(),
                        description: "Primary local worker".into(),
                        node_ids: vec![NodeId::local()],
                        provided_harnesses: vec!["pi-plain".into(), "pi-alt".into()],
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ng1.status(), StatusCode::OK);

    let r_ng_solo = app
        .clone()
        .oneshot(
            Request::post("/api/node-groups")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&NodeGroup {
                        id: "solo-pool".into(),
                        name: "Solo Pool".into(),
                        description: String::new(),
                        node_ids: vec![NodeId::local()],
                        provided_harnesses: vec!["pi-solo".into()],
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ng_solo.status(), StatusCode::OK);

    // Deleting `pi-solo` MUST fail with 409 because it's the sole harness on `solo-pool`!
    let r_del_solo = app
        .clone()
        .oneshot(
            Request::delete("/api/harnesses/pi-solo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del_solo.status(), StatusCode::CONFLICT);

    // Specifying BOTH `node_id` and `node_group_id` -> 400 BadRequest
    let r_both = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Both Node and Group".into(),
                        description: "Invalid".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        harness_id: Some("pi-alt".into()),
                        node_id: Some("local".into()),
                        node_group_id: Some("local-pool".into()),
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_both.status(), StatusCode::BAD_REQUEST);

    // Starting on `local-pool` with disallowed `pi-gw` -> 400 BadRequest
    let r_disallowed = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Disallowed by Group".into(),
                        description: "pi-gw not in local-pool".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        harness_id: Some("pi-gw".into()),
                        node_id: None,
                        node_group_id: Some("local-pool".into()),
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_disallowed.status(), StatusCode::BAD_REQUEST);

    // Starting on `local-pool` with allowed `pi-alt` -> 200 OK + Memory-Injected Skill materialized!
    let r_ok_group = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Group Allowed + Memory Skill".into(),
                        description: "Should bind local + pi-alt + inject rust-safety skill".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        harness_id: Some("pi-alt".into()),
                        node_id: None,
                        node_group_id: Some("local-pool".into()),
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ok_group.status(), StatusCode::OK);
    let started_group: StartRequirementResponse = json_body(r_ok_group).await;

    // Verify Memory-Injected Skill `rust-safety` was materialized & passed via `--skill`,
    // and `bad-secret` was rejected!
    let safe_skill_path = state
        .work_root
        .join("stages")
        .join(&started_group.attempt_id)
        .join("memory-skills")
        .join("rust-safety")
        .join("SKILL.md");
    assert!(safe_skill_path.is_file());
    assert!(
        std::fs::read_to_string(&safe_skill_path)
            .unwrap()
            .contains("# Rust Safety Playbook")
    );
    assert!(
        !state
            .work_root
            .join("stages")
            .join(&started_group.attempt_id)
            .join("memory-skills")
            .join("bad-secret")
            .exists()
    );
    {
        let spawned = mux.spawned.lock().unwrap();
        assert_eq!(spawned.len(), 1);
        let safe_str = safe_skill_path.to_string_lossy().into_owned();
        assert!(
            spawned[0].command.iter().any(|arg| arg == &safe_str),
            "expected Pi spawn command to include --skill {safe_str}, got {:?}",
            spawned[0].command
        );
    }

    // 2. Declarative Fallback Rules: reject non-Pi target (400), then add Pi rule and verify auto-fallback!
    let r_bad_rule = app
        .clone()
        .oneshot(
            Request::post("/api/harness-rules")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&HarnessFallbackRule {
                        id: "bad-codex-rule".into(),
                        priority: 10,
                        persona_id: "*".into(),
                        from_harness_id: None,
                        target_harness_ids: vec!["codex-pty".into()],
                        enabled: true,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_bad_rule.status(), StatusCode::BAD_REQUEST);

    let rule = HarnessFallbackRule {
        id: "explorer-gw-to-alt".into(),
        priority: 10,
        persona_id: "staff-explorer".into(),
        from_harness_id: Some("pi-gw".into()),
        target_harness_ids: vec!["pi-alt".into()],
        enabled: true,
    };
    let r_add_rule = app
        .clone()
        .oneshot(
            Request::post("/api/harness-rules")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&rule).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_add_rule.status(), StatusCode::OK);

    // Start Run on `pi-gw` (which declines `staff-explorer`): rule auto-resolves to `pi-alt`
    // with ZERO human gates injected!
    let r_auto = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Rule Auto-Fallback".into(),
                        description: "Should auto-resolve pi-gw -> pi-alt via rule".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        harness_id: Some("pi-gw".into()),
                        node_id: None,
                        node_group_id: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_auto.status(), StatusCode::OK);
    let started_auto: StartRequirementResponse = json_body(r_auto).await;
    assert_eq!(mux.spawned.lock().unwrap().len(), 2);
    {
        let store = state.store.lock().unwrap();
        let att = store
            .list_stage_attempts(Some(&started_auto.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started_auto.attempt_id)
            .unwrap();
        assert_eq!(att.harness_id.as_deref(), Some("pi-alt"));
        assert_eq!(att.status, StageAttemptStatus::Running);
        let gates: Vec<_> = store
            .list_gates(true)
            .unwrap()
            .into_iter()
            .filter(|g| g.run_id == started_auto.run_id)
            .collect();
        assert!(gates.is_empty(), "enabled rule must bypass human gate");
    }

    // Disable rule -> next Run on `pi-gw` falls back to injecting `HarnessSelection` human gate!
    let mut disabled_rule = rule.clone();
    disabled_rule.enabled = false;
    let r_dis = app
        .clone()
        .oneshot(
            Request::put("/api/harness-rules/explorer-gw-to-alt")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&disabled_rule).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_dis.status(), StatusCode::OK);

    let r_gated = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Disabled Rule Escalates".into(),
                        description: "Should inject HarnessSelection human gate".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        harness_id: Some("pi-gw".into()),
                        node_id: None,
                        node_group_id: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_gated.status(), StatusCode::OK);
    let started_gated: StartRequirementResponse = json_body(r_gated).await;
    assert_eq!(mux.spawned.lock().unwrap().len(), 2);
    {
        let store = state.store.lock().unwrap();
        let gates: Vec<_> = store
            .list_gates(true)
            .unwrap()
            .into_iter()
            .filter(|g| g.run_id == started_gated.run_id)
            .collect();
        assert_eq!(gates.len(), 1);
        assert_eq!(gates[0].gate_type, GateType::HarnessSelection);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
