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

struct NoopMux;

#[async_trait]
impl MultiplexerAdapter for NoopMux {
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
            block_id: "blk-1".into(),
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

fn init_git_repo_with_develop(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("docs/adr")).unwrap();
    let run = |args: &[&str]| {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success()
        );
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "test@example.test"]);
    run(&["config", "user.name", "Test"]);
    std::fs::write(
        dir.join("AGENTS.md"),
        "# Agent Guidelines\nMAIN_ONLY_MARKER\n",
    )
    .unwrap();
    std::fs::write(dir.join("docs/adr/001.md"), "# ADR 001\nMAIN_ADR_MARKER\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
    run(&["checkout", "-b", "develop"]);
    std::fs::write(
        dir.join("AGENTS.md"),
        "# Agent Guidelines\nDEVELOP_ONLY_MARKER\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("docs/adr/001.md"),
        "# ADR 001\nDEVELOP_ADR_MARKER\n",
    )
    .unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "develop docs"]);
    run(&["checkout", "main"]);
}

async fn json_body<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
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
async fn phase_d_project_and_repository_settings_crud_validation_and_auth() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-phase-d-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo_with_develop(&repo_dir);

    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(NoopMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root,
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    {
        let store = state.store.lock().unwrap();
        let pi_gw = HarnessProfile {
            id: "pi-gw".into(),
            name: "Pi GW".into(),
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
        };
        let mut codex = pi_gw.clone();
        codex.id = "codex-pty".into();
        codex.name = "Codex PTY".into();
        codex.kind = HarnessKind::Codex;
        codex.binary = "codex".into();
        store.upsert_harness_profile(&pi_gw).unwrap();
        store.upsert_harness_profile(&codex).unwrap();
    }

    let auth_store = AuthStore::open(tmp.join("auth.db")).unwrap();
    let tok = auth_store
        .create_token("ci", &[TokenScope::Read, TokenScope::IntakeWrite], 1)
        .unwrap();
    *state.auth_store.lock().unwrap() = Some(auth_store);

    let app = build_app(state.clone());

    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "delta".into(),
                        name: "Delta Original".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "app".into(),
                            local_path: repo_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "service".into(),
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
    let created: CreateProjectResponse = json_body(r_proj).await;
    let project_id = created.project.id;
    let repo_id = created.repositories[0].id.clone();

    // 1. Scoped bearer tokens are forbidden (403) on BOTH project and repository settings mutations.
    let r_tok_proj = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {}", tok.plaintext_token))
                .body(Body::from(r#"{"name":"Hacked"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tok_proj.status(), StatusCode::FORBIDDEN);

    let r_tok_repo = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}/repositories/{repo_id}"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {}", tok.plaintext_token))
                .body(Body::from(r#"{"arch_role":"api"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tok_repo.status(), StatusCode::FORBIDDEN);

    // 2. Reject invalid workflow_id, non-Pi harness (on both endpoints), and empty name -> 400!
    for bad_body in [
        r#"{"workflow_id":"nonexistent-wf"}"#,
        r#"{"default_harness_id":"codex-pty"}"#,
        r#"{"default_harness_id":"unknown-harness"}"#,
        r#"{"name":"   "}"#,
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::put(format!("/api/projects/{project_id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(bad_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "body={bad_body}");
    }
    let r_codex_harness_ep = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}/harness"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"default_harness_id":"codex-pty"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_codex_harness_ep.status(), StatusCode::BAD_REQUEST);

    // 3. Valid PUT /api/projects/{id} updates all fields atomically; then clear default_harness_id back to null!
    let r_upd = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "Delta Updated",
                        "workflow_id": "bugfix-fast-v2",
                        "trust_project_pi": true,
                        "trust_project_workflows": true,
                        "strict_arch_blocking": true,
                        "default_harness_id": "pi-gw"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_upd.status(), StatusCode::OK);
    let upd: UpdateProjectResponse = json_body(r_upd).await;
    assert_eq!(upd.project.name, "Delta Updated");
    assert_eq!(upd.project.workflow_id, "bugfix-fast-v2");
    assert!(upd.project.trust_project_pi);
    assert!(upd.project.trust_project_workflows);
    assert!(upd.project.strict_arch_blocking);
    assert_eq!(upd.project.default_harness_id.as_deref(), Some("pi-gw"));

    // Clear default_harness_id to null (inherit Global Default) without touching other fields!
    let r_clear = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"default_harness_id":null}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_clear.status(), StatusCode::OK);
    let cleared: UpdateProjectResponse = json_body(r_clear).await;
    assert_eq!(cleared.project.name, "Delta Updated");
    assert_eq!(cleared.project.default_harness_id, None);
    assert!(cleared.project.trust_project_pi);

    // 4. Repository settings: reject missing branch, path traversal, and `.` segments (400)
    // WITHOUT mutating SQLite; accept trailing-slash directories & re-sync FTS5 on branch switch!
    for bad_repo_body in [
        r#"{"default_branch":"does-not-exist"}"#,
        r#"{"in_repo_memory_paths":["../outside.md"]}"#,
        r#"{"in_repo_memory_paths":["./AGENTS.md"]}"#,
        r#"{"in_repo_memory_paths":["."]}"#,
        r#"{"in_repo_memory_paths":["/etc/passwd"]}"#,
    ] {
        let r = app
            .clone()
            .oneshot(
                Request::put(format!("/api/projects/{project_id}/repositories/{repo_id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(bad_repo_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "body={bad_repo_body}");
    }
    // Verify SQLite stayed completely untouched after every rejected payload.
    {
        let store = state.store.lock().unwrap();
        let repo_before = store
            .list_repositories()
            .unwrap()
            .into_iter()
            .find(|r| r.id == repo_id)
            .unwrap();
        assert_eq!(repo_before.default_branch, "main");
        assert!(repo_before.in_repo_memory_paths.is_empty());
    }

    // Trailing slash directory path `docs/adr/` normalizes to `docs/adr` and indexes main's docs into FTS5!
    let r_repo_main = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}/repositories/{repo_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "arch_role": "backend-api",
                        "in_repo_memory_paths": ["AGENTS.md", "docs/adr/", "AGENTS.md"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_repo_main.status(), StatusCode::OK);
    let repo_main_upd: UpdateRepositorySettingsResponse = json_body(r_repo_main).await;
    assert_eq!(
        repo_main_upd.repository.in_repo_memory_paths,
        vec!["AGENTS.md", "docs/adr"]
    );
    {
        let store = state.store.lock().unwrap();
        let docs = store.list_memory_docs().unwrap();
        assert!(
            docs.iter().any(|d| d.body.contains("MAIN_ADR_MARKER")),
            "expected docs/adr/001.md from main branch to be indexed into FTS5"
        );
    }

    // Switching `default_branch` to `develop` re-syncs in-repo memory docs from `develop`!
    let r_repo_dev = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}/repositories/{repo_id}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"default_branch":"develop"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_repo_dev.status(), StatusCode::OK);
    let repo_upd: UpdateRepositorySettingsResponse = json_body(r_repo_dev).await;
    assert_eq!(repo_upd.repository.default_branch, "develop");
    assert_eq!(repo_upd.repository.arch_role, "backend-api");
    {
        let store = state.store.lock().unwrap();
        let docs = store.list_memory_docs().unwrap();
        assert!(
            docs.iter().any(|d| d.body.contains("DEVELOP_ADR_MARKER")),
            "expected switching default_branch to develop to re-index develop branch memory docs"
        );
    }

    // 5. Project `memory_root` editing: rejects invalid/relative paths with 400 without mutating SQLite,
    // and indexes docs from a valid new absolute directory into FTS5!
    let bad_mem = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"memory_root":"relative/path"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_mem.status(), StatusCode::BAD_REQUEST);

    let new_mem_root = tmp.join("custom-memory-root");
    std::fs::create_dir_all(new_mem_root.join("projects/delta")).unwrap();
    std::fs::write(
        new_mem_root.join("projects/delta/contracts.md"),
        "---\nid: custom-mem-doc\nlayer: project\n---\nCUSTOM_ROOT_MARKER\n",
    )
    .unwrap();
    let r_mem_ok = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "memory_root": new_mem_root.to_string_lossy().to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_mem_ok.status(), StatusCode::OK);
    let mem_upd: UpdateProjectResponse = json_body(r_mem_ok).await;
    assert_eq!(
        mem_upd.project.memory_root,
        new_mem_root.to_string_lossy().as_ref()
    );
    {
        let store = state.store.lock().unwrap();
        let docs = store.list_memory_docs().unwrap();
        assert!(
            docs.iter().any(|d| d.body.contains("CUSTOM_ROOT_MARKER")),
            "expected updated project memory_root docs to be indexed into FTS5"
        );
    }

    // 6. Project's configured `workflow_id` (`bugfix-fast-v2`) is honored when starting a queued
    // requirement with no explicit/preferred workflow, AND active runs block `default_branch` changes (409)!
    let r_queue = app
        .clone()
        .oneshot(
            Request::post("/api/requirements")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": project_id,
                        "title": "Honor project workflow default",
                        "description": "Queued without preferred_workflow_id",
                        "target_repo_ids": [repo_id],
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_queue.status(), StatusCode::OK);
    let queued: CreateRequirementResponse = json_body(r_queue).await;

    let r_start = app
        .clone()
        .oneshot(
            Request::post(format!("/api/requirements/{}/start", queued.requirement.id))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_start.status(), StatusCode::OK);
    let started: StartRequirementResponse = json_body(r_start).await;
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert_eq!(
            run.workflow_id, "bugfix-fast-v2",
            "starting a queued requirement without explicit/preferred workflow must honor project.workflow_id"
        );
    }

    // While the run is active on `repo_id`, changing `default_branch` must return 409 Conflict!
    let r_branch_conflict = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}/repositories/{repo_id}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"default_branch":"main"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_branch_conflict.status(),
        StatusCode::CONFLICT,
        "changing default_branch while an active Run references the repository must return 409 Conflict"
    );
    // Changing `arch_role` alone while a Run is active remains allowed!
    let r_role_ok = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}/repositories/{repo_id}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"arch_role":"core-service"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_role_ok.status(), StatusCode::OK);

    // Cross-project mismatch returns 404.
    let r_wrong_proj = app
        .oneshot(
            Request::put(format!("/api/projects/proj-unknown/repositories/{repo_id}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"arch_role":"api"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_wrong_proj.status(), StatusCode::NOT_FOUND);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn phase_d_memory_root_safety_workflow_precedence_and_branch_concurrency() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-phase-d-r2-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    let vanished_repo_dir = tmp.join("vanished-repo");
    init_git_repo_with_develop(&repo_dir);
    init_git_repo_with_develop(&vanished_repo_dir);

    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(NoopMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    let app = build_app(state.clone());

    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "gamma".into(),
                        name: "Gamma".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![
                            CreateRepositoryInput {
                                slug: "svc".into(),
                                local_path: repo_dir.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "service".into(),
                                in_repo_memory_paths: vec![],
                                delivery_mode: None,
                                pr_plugin_id: None,
                            },
                            CreateRepositoryInput {
                                slug: "gone".into(),
                                local_path: vanished_repo_dir.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "service".into(),
                                in_repo_memory_paths: vec![],
                                delivery_mode: None,
                                pr_plugin_id: None,
                            },
                        ],
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_proj.status(), StatusCode::OK);
    let created: CreateProjectResponse = json_body(r_proj).await;
    let project_id = created.project.id.clone();
    let svc_repo_id = created
        .repositories
        .iter()
        .find(|r| r.slug == "svc")
        .unwrap()
        .id
        .clone();
    let gone_repo_id = created
        .repositories
        .iter()
        .find(|r| r.slug == "gone")
        .unwrap()
        .id
        .clone();
    let original_memory_root = created.project.memory_root.clone();

    // 1. P1 #1: Populate the default canonical memory root with `projects/gamma/contracts.md`, then
    // attempt to point `gamma.memory_root` elsewhere. Must reject with 400 BEFORE mutating SQLite
    // and subsequent full reconciliation must remain healthy!
    std::fs::create_dir_all(work_root.join("memory/projects/gamma")).unwrap();
    std::fs::write(
        work_root.join("memory/projects/gamma/contracts.md"),
        "---\nid: gamma-old\nlayer: project\n---\nOLD_CANONICAL_DOC\n",
    )
    .unwrap();
    let alt_root = tmp.join("alt-gamma-memory");
    std::fs::create_dir_all(alt_root.join("projects/gamma")).unwrap();
    let r_move_populated = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "memory_root": alt_root.to_string_lossy().to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_move_populated.status(),
        StatusCode::BAD_REQUEST,
        "moving away from a populated canonical memory root must fail pre-validation before SQLite commit"
    );
    {
        let store = state.store.lock().unwrap();
        let proj = store
            .list_projects()
            .unwrap()
            .into_iter()
            .find(|p| p.id == project_id)
            .unwrap();
        assert_eq!(proj.memory_root, original_memory_root);
    }
    state
        .sync_all_memory_roots_locked()
        .await
        .expect("reconciliation must remain healthy after rejected memory_root move");

    // 2. P1 #7: Remove a configured local checkout directory; memory-affecting repository settings
    // MUST fail with 400 BadRequest rather than silently skipping validation!
    std::fs::remove_dir_all(&vanished_repo_dir).unwrap();
    let r_vanished = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/projects/{project_id}/repositories/{gone_repo_id}"
            ))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"in_repo_memory_paths":["AGENTS.md"]}"#))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_vanished.status(), StatusCode::BAD_REQUEST);

    // 3. P1 #4: Configure `project.workflow_id = "bugfix-fast-v2"`:
    //    - Immediate start with omitted workflow honors `bugfix-fast-v2`!
    //    - Immediate start with explicit `workflow_id: "default-sdlc-v1", workflow_yaml: null` starts legacy v1!
    let r_set_wf = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"workflow_id":"bugfix-fast-v2"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_set_wf.status(), StatusCode::OK);

    let r_imm_default = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Immediate uses project default".into(),
                        description: "No workflow supplied".into(),
                        target_repo_ids: vec![svc_repo_id.clone()],
                        work_kind: None,
                        workflow_yaml: None,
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
    assert_eq!(r_imm_default.status(), StatusCode::OK);
    let started_default: StartRequirementResponse = json_body(r_imm_default).await;
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started_default.run_id)
            .unwrap();
        assert_eq!(run.workflow_id, "bugfix-fast-v2");
    }

    let r_imm_legacy = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Immediate explicit legacy v1".into(),
                        description: "Explicit default-sdlc-v1".into(),
                        target_repo_ids: vec![svc_repo_id.clone()],
                        work_kind: None,
                        workflow_yaml: None,
                        workflow_id: Some("default-sdlc-v1".into()),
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
    assert_eq!(r_imm_legacy.status(), StatusCode::OK);
    let started_legacy: StartRequirementResponse = json_body(r_imm_legacy).await;
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started_legacy.run_id)
            .unwrap();
        assert_eq!(
            run.workflow_id, "default-sdlc-v1",
            "explicit workflow_id=default-sdlc-v1 must select legacy v1 even when project default is v2"
        );
    }

    // 4. P1 #2: Outstanding non-reverted awareness event blocks `memory_root` change with 409 Conflict!
    // Remove the old directory from canonical root so only the awareness guard would block moving.
    std::fs::remove_dir_all(work_root.join("memory/projects/gamma")).unwrap();
    {
        let store = state.store.lock().unwrap();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let prop = MemoryProposal {
            id: "mp-phase-d".into(),
            run_id: started_default.run_id.clone(),
            target_layer: MemoryLayer::Project,
            scope_id: project_id.clone(),
            target_path: "contracts.md".into(),
            rationale: "test".into(),
            diff_markdown: "+note".into(),
            status: MemoryProposalStatus::Accepted,
            created_at_ms: now_ms,
        };
        store.upsert_memory_proposal(&prop).unwrap();
        let aw = MemoryAwarenessEvent {
            id: "aw-phase-d".into(),
            operation_id: "op-phase-d".into(),
            revert_operation_id: None,
            proposal_id: prop.id.clone(),
            run_id: started_default.run_id.clone(),
            change_id: None,
            persona_id: None,
            target_layer: MemoryLayer::Project,
            scope_id: project_id.clone(),
            rel_path: "contracts.md".into(),
            before_file_sha256: None,
            after_file_sha256: Some("abc".into()),
            revert_expected_file_sha256: None,
            promoted_block_sha256: "def".into(),
            edited_block_sha256: None,
            commit_sha: Some("111".into()),
            revert_commit_sha: None,
            diff_markdown: "+note".into(),
            status: MemoryAwarenessStatus::Indexed,
            created_at_ms: now_ms,
            acknowledged_at_ms: None,
            reverted_at_ms: None,
        };
        store.upsert_memory_awareness_event(&aw).unwrap();
    }
    let r_aw_conflict = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "memory_root": alt_root.to_string_lossy().to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_aw_conflict.status(),
        StatusCode::CONFLICT,
        "changing memory_root while non-reverted awareness events exist must return 409 Conflict"
    );

    // 5. P1 #5: Missing configured project workflow returns 400 on BOTH immediate and queued starts
    // (never silently falling back to legacy v1 or feature-sdlc-v2)!
    {
        let store = state.store.lock().unwrap();
        let mut proj = store
            .list_projects()
            .unwrap()
            .into_iter()
            .find(|p| p.id == project_id)
            .unwrap();
        proj.workflow_id = "removed-custom-playbook".into();
        store.upsert_project(&proj).unwrap();
    }
    let r_missing_imm = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Missing workflow immediate".into(),
                        description: "Must reject".into(),
                        target_repo_ids: vec![svc_repo_id.clone()],
                        work_kind: None,
                        workflow_yaml: None,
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
    assert_eq!(r_missing_imm.status(), StatusCode::BAD_REQUEST);

    let r_q = app
        .clone()
        .oneshot(
            Request::post("/api/requirements")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": project_id,
                        "title": "Missing workflow queued",
                        "description": "Must reject",
                        "target_repo_ids": [svc_repo_id],
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_q.status(), StatusCode::OK);
    let q_resp: CreateRequirementResponse = json_body(r_q).await;
    let r_missing_q = app
        .clone()
        .oneshot(
            Request::post(format!("/api/requirements/{}/start", q_resp.requirement.id))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_missing_q.status(), StatusCode::BAD_REQUEST);

    // 6. P1 #6: Concurrent default_branch drift during Run creation is rejected transactionally
    // with StoreError::TransitionConflict!
    {
        let store = state.store.lock().unwrap();
        let mut req_drift = store
            .get_requirement(&started_default.requirement_id)
            .unwrap()
            .unwrap();
        req_drift.id = "req-drift".into();
        req_drift.slug = "drift-test".into();
        let mut run_drift = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started_default.run_id)
            .unwrap();
        run_drift.id = "run-drift".into();
        run_drift.requirement_id = req_drift.id.clone();
        let mut att_drift = store
            .list_stage_attempts(Some(&started_default.run_id))
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        att_drift.id = "att-drift".into();
        att_drift.run_id = run_drift.id.clone();
        let err = store
            .persist_requirement_start_v2_atomic_checked(
                &req_drift,
                &run_drift,
                None,
                &att_drift,
                None,
                None,
                1000,
                &[(svc_repo_id.clone(), "stale-branch".into())],
            )
            .expect_err("stale observed default_branch must fail transactionally");
        assert!(
            matches!(err, factory_store::StoreError::TransitionConflict(_)),
            "expected TransitionConflict, got {err:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn phase_d_nested_roots_cross_repo_preflight_and_queued_branch_rollback_retry() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-phase-d-r3-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_a_dir = tmp.join("repo-a");
    let repo_b_dir = tmp.join("repo-b");
    init_git_repo_with_develop(&repo_a_dir);
    init_git_repo_with_develop(&repo_b_dir);

    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(NoopMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    let app = build_app(state.clone());

    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "omega".into(),
                        name: "Omega".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![
                            CreateRepositoryInput {
                                slug: "repo-a".into(),
                                local_path: repo_a_dir.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "service".into(),
                                in_repo_memory_paths: vec!["AGENTS.md".into()],
                                delivery_mode: None,
                                pr_plugin_id: None,
                            },
                            CreateRepositoryInput {
                                slug: "repo-b".into(),
                                local_path: repo_b_dir.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "service".into(),
                                in_repo_memory_paths: vec![],
                                delivery_mode: None,
                                pr_plugin_id: None,
                            },
                        ],
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_proj.status(), StatusCode::OK);
    let created: CreateProjectResponse = json_body(r_proj).await;
    let project_id = created.project.id.clone();
    let original_memory_root = created.project.memory_root.clone();
    let repo_b_id = created
        .repositories
        .iter()
        .find(|r| r.slug == "repo-b")
        .unwrap()
        .id
        .clone();

    // 1. P1 #2: Nested memory root inside canonical `<work_root>/memory/projects/unowned` must be
    // rejected with 400 BEFORE creating any directory on disk!
    let nested_root = work_root.join("memory/projects/unowned");
    assert!(!nested_root.exists());
    let r_nested = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "memory_root": nested_root.to_string_lossy().to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_nested.status(), StatusCode::BAD_REQUEST);
    assert!(
        !nested_root.exists(),
        "rejected nested memory root must NOT create directories inside canonical memory root"
    );
    state
        .sync_all_memory_roots_locked()
        .await
        .expect("canonical memory root must stay completely healthy after nested-root rejection");

    // 2. P1 #1: Remove Repo A's checkout while it has indexed `AGENTS.md`.
    // Updating Repo B's default_branch OR Project's memory_root must fail preflight with 400,
    // leaving BOTH SQLite settings and the previous FTS5 index completely untouched!
    let docs_before = {
        let store = state.store.lock().unwrap();
        store.list_memory_docs().unwrap()
    };
    assert!(
        docs_before
            .iter()
            .any(|d| d.body.contains("MAIN_ONLY_MARKER"))
    );

    std::fs::remove_dir_all(&repo_a_dir).unwrap();

    let r_repo_b_fail = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/projects/{project_id}/repositories/{repo_b_id}"
            ))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"default_branch":"develop"}"#))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_repo_b_fail.status(), StatusCode::BAD_REQUEST);

    let disjoint_root = tmp.join("disjoint-omega-mem");
    std::fs::create_dir_all(&disjoint_root).unwrap();
    let r_proj_fail = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "memory_root": disjoint_root.to_string_lossy().to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_proj_fail.status(), StatusCode::BAD_REQUEST);

    {
        let store = state.store.lock().unwrap();
        let proj = store
            .list_projects()
            .unwrap()
            .into_iter()
            .find(|p| p.id == project_id)
            .unwrap();
        assert_eq!(
            proj.memory_root, original_memory_root,
            "failed preflight must NOT commit project.memory_root"
        );
        let rb = store
            .list_repositories()
            .unwrap()
            .into_iter()
            .find(|r| r.id == repo_b_id)
            .unwrap();
        assert_eq!(
            rb.default_branch, "main",
            "failed preflight must NOT commit repo-b.default_branch"
        );
        let docs_after = store.list_memory_docs().unwrap();
        assert_eq!(
            docs_after.len(),
            docs_before.len(),
            "failed preflight must leave FTS5 memory index intact"
        );
    }

    // 3. P1 #3: Queued-start branch-drift rollback cleans up newly-created Git branch so retry
    // against `develop` checks out `develop`'s actual HEAD commit (not stale `main`)!
    let git_rev = |dir: &std::path::Path, rev: &str| -> String {
        let out = Command::new("git")
            .args(["rev-parse", rev])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let main_sha = git_rev(&repo_b_dir, "refs/heads/main");
    let develop_sha = git_rev(&repo_b_dir, "refs/heads/develop");
    assert_ne!(
        main_sha, develop_sha,
        "main and develop must point to distinct commits"
    );

    let wt_mgr = factory_engine::WorktreeManager::new(work_root.clone());
    let transport = LocalTransport::new(NodeId::local());
    let repo_b_main = Repository {
        id: repo_b_id.clone(),
        project_id: project_id.clone(),
        slug: "repo-b".into(),
        local_path: repo_b_dir.to_string_lossy().into_owned(),
        git_url: None,
        rel_path: None,
        default_branch: "main".into(),
        arch_role: "service".into(),
        in_repo_memory_paths: vec![],
        approval_policy: Default::default(),
        delivery_mode: Default::default(),
        pr_plugin_id: None,
    };
    // First start attempt materializes `factory/queued-retry-slug` from `main`.
    let (ws_first, created_first) = wt_mgr
        .prepare_workspace_tracked(
            &transport,
            "omega",
            "req-queued-retry",
            "queued-retry-slug",
            &[repo_b_main],
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        git_rev(std::path::Path::new(&ws_first.repos[0].path), "HEAD"),
        main_sha
    );
    assert_eq!(created_first.branches.len(), 1);

    // Persistence detects concurrent branch drift and runs rollback_newly_created!
    let rollback_errs = wt_mgr
        .rollback_newly_created(&transport, &created_first)
        .await;
    assert!(
        rollback_errs.is_empty(),
        "rollback errors: {rollback_errs:?}"
    );

    // Verify the newly created branch was deleted!
    let branch_exists = Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            "refs/heads/factory/queued-retry-slug",
        ])
        .current_dir(&repo_b_dir)
        .status()
        .unwrap()
        .success();
    assert!(
        !branch_exists,
        "rollback_newly_created must delete newly created branch so retry does not reuse stale main commit"
    );

    // Retry with the same req_slug against updated default_branch `develop`: HEAD MUST be `develop_sha`!
    let repo_b_dev = Repository {
        id: repo_b_id.clone(),
        project_id: project_id.clone(),
        slug: "repo-b".into(),
        local_path: repo_b_dir.to_string_lossy().into_owned(),
        git_url: None,
        rel_path: None,
        default_branch: "develop".into(),
        arch_role: "service".into(),
        in_repo_memory_paths: vec![],
        approval_policy: Default::default(),
        delivery_mode: Default::default(),
        pr_plugin_id: None,
    };
    let (ws_retry, _) = wt_mgr
        .prepare_workspace_tracked(
            &transport,
            "omega",
            "req-queued-retry",
            "queued-retry-slug",
            &[repo_b_dev],
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        git_rev(std::path::Path::new(&ws_retry.repos[0].path), "HEAD"),
        develop_sha,
        "retried queued start after branch-drift rollback must check out develop's HEAD commit"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn phase_d_missing_git_ref_custom_root_nesting_registration_overlap_and_rollback_errors() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-phase-d-r4-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let custom_mem = tmp.join("custom-mem");
    let repo_a_dir = tmp.join("repo-a");
    let repo_b_dir = tmp.join("repo-b");
    std::fs::create_dir_all(&custom_mem).unwrap();
    init_git_repo_with_develop(&repo_a_dir);
    init_git_repo_with_develop(&repo_b_dir);

    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(NoopMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    let app = build_app(state.clone());

    // 1. P1 #3: Project registration MUST reject a nested `memory_root` inside `<work_root>/memory`
    // BEFORE creating any directory on disk!
    let nested_reg = work_root.join("memory/custom-nested");
    assert!(!nested_reg.exists());
    let r_bad_reg = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "bad-nested".into(),
                        name: "Bad Nested".into(),
                        memory_root: Some(nested_reg.to_string_lossy().into_owned()),
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "a".into(),
                            local_path: repo_a_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "service".into(),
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
    assert_eq!(r_bad_reg.status(), StatusCode::BAD_REQUEST);
    assert!(
        !nested_reg.exists(),
        "rejected overlapping registration must not create nested directory inside canonical memory root"
    );

    // 1b. P1 #2 (r5): Registration with an unresolved `..` traversal through a nonexistent parent
    // (`<work_root>/staging/../memory/projects/unowned`) must be rejected BEFORE touching disk!
    let staging_dir = work_root.join("staging");
    let traversed_target = work_root.join("memory/projects/unowned");
    let traversed_raw = format!("{}/../memory/projects/unowned", staging_dir.display());
    let r_traversed_reg = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "bad-traversed".into(),
                        name: "Bad Traversed".into(),
                        memory_root: Some(traversed_raw),
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "a".into(),
                            local_path: repo_a_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "service".into(),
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
    assert_eq!(r_traversed_reg.status(), StatusCode::BAD_REQUEST);
    assert!(!staging_dir.exists());
    assert!(!traversed_target.exists());

    // Register sole project with a valid disjoint custom memory root and Repo A (indexed AGENTS.md) + Repo B.
    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "sigma".into(),
                        name: "Sigma".into(),
                        memory_root: Some(custom_mem.to_string_lossy().into_owned()),
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![
                            CreateRepositoryInput {
                                slug: "repo-a".into(),
                                local_path: repo_a_dir.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "service".into(),
                                in_repo_memory_paths: vec!["AGENTS.md".into()],
                                delivery_mode: None,
                                pr_plugin_id: None,
                            },
                            CreateRepositoryInput {
                                slug: "repo-b".into(),
                                local_path: repo_b_dir.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "service".into(),
                                in_repo_memory_paths: vec![],
                                delivery_mode: None,
                                pr_plugin_id: None,
                            },
                        ],
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_proj.status(), StatusCode::OK);
    let created: CreateProjectResponse = json_body(r_proj).await;
    let project_id = created.project.id.clone();
    let repo_b_id = created
        .repositories
        .iter()
        .find(|r| r.slug == "repo-b")
        .unwrap()
        .id
        .clone();

    // 2. P1 #2: Sole project attempting to move into a subdirectory of its own current custom root
    // (even alongside an invalid `name: ""`) must be rejected BEFORE creating any directory on disk!
    let nested_inside_custom = custom_mem.join("projects/unowned");
    assert!(!nested_inside_custom.exists());
    let r_self_nested = app
        .clone()
        .oneshot(
            Request::put(format!("/api/projects/{project_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "memory_root": nested_inside_custom.to_string_lossy().to_string(),
                        "name": ""
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_self_nested.status(), StatusCode::BAD_REQUEST);
    assert!(
        !nested_inside_custom.exists(),
        "rejected self-nested custom memory_root update must not create unowned directory inside prior custom root"
    );
    state
        .sync_all_memory_roots_locked()
        .await
        .expect("prior custom memory root must stay healthy after self-nested rejection");

    // 3. P1 #1: Delete Repo A's `main` branch ref while keeping the directory intact.
    // Changing Repo B's default_branch MUST fail with 400 and preserve Repo A's indexed doc in FTS5!
    assert!(
        Command::new("git")
            .args(["checkout", "develop"])
            .current_dir(&repo_a_dir)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .args(["branch", "-D", "main"])
            .current_dir(&repo_a_dir)
            .status()
            .unwrap()
            .success()
    );

    let r_missing_ref = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/projects/{project_id}/repositories/{repo_b_id}"
            ))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"default_branch":"develop"}"#))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_missing_ref.status(),
        StatusCode::BAD_REQUEST,
        "missing git ref on an indexed repo must fail strict preflight instead of erasing indexed docs"
    );
    {
        let store = state.store.lock().unwrap();
        let docs = store.list_memory_docs().unwrap();
        assert!(
            docs.iter().any(|d| d.body.contains("MAIN_ONLY_MARKER")),
            "existing indexed doc for repo-a must remain intact after rejected update"
        );
    }

    // Replace Repo A with a plain non-Git directory -> must ALSO fail strict preflight with 400!
    std::fs::remove_dir_all(&repo_a_dir).unwrap();
    std::fs::create_dir_all(&repo_a_dir).unwrap();
    let r_non_git = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/projects/{project_id}/repositories/{repo_b_id}"
            ))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"default_branch":"develop"}"#))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_non_git.status(),
        StatusCode::BAD_REQUEST,
        "existing non-Git directory on an indexed repo must fail strict preflight"
    );

    // Replace Repo A with a plain directory INSIDE an enclosing Git checkout (with a `main` branch)!
    // Ancestor Git discovery MUST be blocked so PUT returns 400 and retains Repo A's indexed doc!
    let enclosing_git = tmp.join("enclosing-git");
    init_git_repo_with_develop(&enclosing_git);
    let nested_plain = enclosing_git.join("plain-subdir");
    std::fs::create_dir_all(&nested_plain).unwrap();
    {
        let store = state.store.lock().unwrap();
        let mut ra = store
            .list_repositories()
            .unwrap()
            .into_iter()
            .find(|r| r.slug == "repo-a")
            .unwrap();
        ra.local_path = nested_plain.to_string_lossy().into_owned();
        store.upsert_repository(&ra).unwrap();
    }
    let r_enclosing = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/projects/{project_id}/repositories/{repo_b_id}"
            ))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"default_branch":"develop"}"#))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_enclosing.status(),
        StatusCode::BAD_REQUEST,
        "plain directory inside an enclosing Git checkout must NOT satisfy strict repo root check"
    );
    {
        let store = state.store.lock().unwrap();
        let docs = store.list_memory_docs().unwrap();
        assert!(
            docs.iter().any(|d| d.body.contains("MAIN_ONLY_MARKER")),
            "indexed doc for repo-a must still be intact after enclosing-git rejection"
        );
    }

    // P1 + P2 (r6): Restore Repo A to a completely healthy Git checkout FIRST so Repo B's
    // branch-only rejections are tested in complete isolation!
    let restored_repo_a = tmp.join("repo-a-restored");
    init_git_repo_with_develop(&restored_repo_a);
    {
        let store = state.store.lock().unwrap();
        let mut ra = store
            .list_repositories()
            .unwrap()
            .into_iter()
            .find(|r| r.slug == "repo-a")
            .unwrap();
        ra.local_path = restored_repo_a.to_string_lossy().into_owned();
        store.upsert_repository(&ra).unwrap();
    }

    // Case A: Repo B (no `in_repo_memory_paths`) replaced with a plain non-Git directory -> 400
    // naming Repo B, with Repo B's persisted default_branch unchanged!
    std::fs::remove_dir_all(&repo_b_dir).unwrap();
    std::fs::create_dir_all(&repo_b_dir).unwrap();
    let r_repo_b_non_git = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/projects/{project_id}/repositories/{repo_b_id}"
            ))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"default_branch":"develop"}"#))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_repo_b_non_git.status(), StatusCode::BAD_REQUEST);
    let non_git_body = String::from_utf8_lossy(
        &axum::body::to_bytes(r_repo_b_non_git.into_body(), 64 * 1024)
            .await
            .unwrap(),
    )
    .to_string();
    assert!(
        non_git_body.contains("repo-b"),
        "expected error to specifically identify repo-b, got: {non_git_body}"
    );

    // Case B: Repo B pointed at a nested directory with an EMPTY `.git/` inside `enclosing_git`
    // (which DOES have a valid `develop` branch!) -> MUST STILL return 400 and leave Repo B on `main`!
    let fake_dot_git_nested = enclosing_git.join("nested-with-empty-dot-git");
    std::fs::create_dir_all(fake_dot_git_nested.join(".git")).unwrap();
    {
        let store = state.store.lock().unwrap();
        let mut rb = store
            .list_repositories()
            .unwrap()
            .into_iter()
            .find(|r| r.id == repo_b_id)
            .unwrap();
        rb.local_path = fake_dot_git_nested.to_string_lossy().into_owned();
        store.upsert_repository(&rb).unwrap();
    }
    let r_fake_dot_git = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/projects/{project_id}/repositories/{repo_b_id}"
            ))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"default_branch":"develop"}"#))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_fake_dot_git.status(),
        StatusCode::BAD_REQUEST,
        "nested directory with an empty .git dir inside an enclosing checkout must be rejected"
    );
    let fake_body = String::from_utf8_lossy(
        &axum::body::to_bytes(r_fake_dot_git.into_body(), 64 * 1024)
            .await
            .unwrap(),
    )
    .to_string();
    assert!(
        fake_body.contains("nested-with-empty-dot-git"),
        "expected error to identify the invalid repo-b path, got: {fake_body}"
    );
    {
        let store = state.store.lock().unwrap();
        let rb = store
            .list_repositories()
            .unwrap()
            .into_iter()
            .find(|r| r.id == repo_b_id)
            .unwrap();
        assert_eq!(
            rb.default_branch, "main",
            "rejected branch-only updates must leave repo-b default_branch unchanged"
        );
    }

    // 4. P1 #4: Compensation failure during `rollback_newly_created` (e.g. failed branch delete)
    // is explicitly returned so orchestrator persistence rollbacks fail closed instead of ignoring it!
    let wt_mgr = factory_engine::WorktreeManager::new(work_root.clone());
    let transport = LocalTransport::new(NodeId::local());
    let rollback_errs = wt_mgr
        .rollback_newly_created(
            &transport,
            &factory_engine::NewlyCreatedWorkspaceResources {
                worktrees: vec![],
                branches: vec![(
                    repo_b_dir.to_string_lossy().into_owned(),
                    "factory/nonexistent-branch-for-failure-test".into(),
                )],
            },
        )
        .await;
    assert!(
        !rollback_errs.is_empty(),
        "failed branch deletion during rollback_newly_created must surface explicit compensation error"
    );

    // 5. P2 #1 (r7): URL-only repositories (empty local_path) MUST still reject invalid Git ref
    // names such as `feature//broken` and `release.lock` with 400 and leave persistence unchanged!
    let url_only_mem = tmp.join("url-only-mem");
    std::fs::create_dir_all(&url_only_mem).unwrap();
    let r_url_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "url-only".into(),
                        name: "URL Only".into(),
                        memory_root: Some(url_only_mem.to_string_lossy().into_owned()),
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "remote-svc".into(),
                            local_path: String::new(),
                            git_url: Some("https://github.com/example/remote-svc.git".into()),
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "service".into(),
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
    assert_eq!(r_url_proj.status(), StatusCode::OK);
    let url_created: CreateProjectResponse = json_body(r_url_proj).await;
    let url_proj_id = url_created.project.id;
    let url_repo_id = url_created.repositories[0].id.clone();

    for bad_branch in [
        "feature//broken",
        "release.lock",
        ".hidden",
        "bad/seg.lock/x",
    ] {
        let r_bad = app
            .clone()
            .oneshot(
                Request::put(format!(
                    "/api/projects/{url_proj_id}/repositories/{url_repo_id}"
                ))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "default_branch": bad_branch }).to_string(),
                ))
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            r_bad.status(),
            StatusCode::BAD_REQUEST,
            "invalid git ref `{bad_branch}` must be rejected even on URL-only repos"
        );
    }
    {
        let store = state.store.lock().unwrap();
        let persisted = store
            .list_repositories()
            .unwrap()
            .into_iter()
            .find(|r| r.id == url_repo_id)
            .unwrap();
        assert_eq!(persisted.default_branch, "main");
    }

    // Valid 150-char branch name accepted on URL-only repo AND its qualified managed-mirror ref
    // `refs/remotes/origin/<branch>` (170 chars) passes `is_valid_git_ref_name` for workspace prep!
    let long_branch = format!("release/{}", "a".repeat(142));
    assert_eq!(long_branch.len(), 150);
    let r_long_ok = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/projects/{url_proj_id}/repositories/{url_repo_id}"
            ))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({ "default_branch": long_branch }).to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_long_ok.status(), StatusCode::OK);
    let qualified_mirror_ref = format!("refs/remotes/origin/{long_branch}");
    assert!(
        is_valid_git_ref_name(&qualified_mirror_ref),
        "qualified managed-mirror ref `{qualified_mirror_ref}` must remain valid for workspace prep"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
