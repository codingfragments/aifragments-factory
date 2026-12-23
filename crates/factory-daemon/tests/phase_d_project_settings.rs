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
                        slug: "delta".into(),
                        name: "Delta Original".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "app".into(),
                            local_path: repo_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "service".into(),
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
                        slug: "gamma".into(),
                        name: "Gamma".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        repositories: vec![
                            CreateRepositoryInput {
                                slug: "svc".into(),
                                local_path: repo_dir.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "service".into(),
                                in_repo_memory_paths: vec![],
                            },
                            CreateRepositoryInput {
                                slug: "gone".into(),
                                local_path: vanished_repo_dir.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "service".into(),
                                in_repo_memory_paths: vec![],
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
