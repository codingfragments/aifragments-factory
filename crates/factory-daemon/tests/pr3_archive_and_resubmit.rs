use std::path::Path;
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
use factory_store::portability::{ExportBundleOptions, ImportBundleOptions};
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct DummyMux;

#[async_trait]
impl MultiplexerAdapter for DummyMux {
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
        Ok("ok\n".into())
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

fn init_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.email", "test@factory.local"][..],
        &["config", "user.name", "Factory Test"][..],
    ] {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success());
    }
    std::fs::write(dir.join("README.md"), "# pr3\n").unwrap();
    for args in [&["add", "."][..], &["commit", "-m", "init"][..]] {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success());
    }
}

async fn json_body<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn ephemeral_archive_abort_and_operator_delete_are_isolated() {
    let root = std::env::temp_dir().join(format!("factory-delete-{}", uuid::Uuid::new_v4()));
    let origin = root.join("origin");
    init_git_repo(&origin);
    let store = FactoryStore::open_in_memory().unwrap();
    factory_store::demo::seed_demo(&store).unwrap();
    let snapshot = store.load_snapshot(true).unwrap();
    let mut run = snapshot
        .runs
        .iter()
        .find(|r| r.id == "run-atlas-checkout")
        .unwrap()
        .clone();
    let mut req = store.get_requirement(&run.requirement_id).unwrap().unwrap();
    req.id = "req-temp".into();
    req.slug = "temp".into();
    req.ephemeral = true;
    store.upsert_requirement(&req).unwrap();
    run.id = "run-temp".into();
    run.requirement_id = req.id.clone();
    run.ephemeral = true;
    run.node_id = NodeId::local();
    run.status = RunStatus::Running;
    run.pinned_work_root = Some(root.to_string_lossy().into_owned());
    let project = snapshot
        .projects
        .iter()
        .find(|p| p.id == req.project_id)
        .unwrap();
    let workspace = root.join("worktrees").join(&project.slug).join(&req.id);
    let mut repo = run.workspace.repos[0].clone();
    let wt = workspace.join("repos").join(&repo.slug);
    assert!(
        Command::new("git")
            .current_dir(&origin)
            .args(["worktree", "add", "--detach"])
            .arg(&wt)
            .output()
            .unwrap()
            .status
            .success()
    );
    repo.path = wt.to_string_lossy().into_owned();
    run.workspace = RequirementWorkspace::new(workspace.to_string_lossy(), vec![repo]).unwrap();
    run.workspace_materialized = true;
    store.upsert_run(&run).unwrap();
    let mut attempt = snapshot
        .stage_attempts
        .iter()
        .find(|a| a.stage_kind == StageKind::Human)
        .unwrap()
        .clone();
    attempt.id = "att-temp".into();
    attempt.run_id = run.id.clone();
    attempt.change_id = None;
    attempt.parent_attempt_id = None;
    attempt.status = StageAttemptStatus::WaitingForHuman;
    store.upsert_stage_attempt(&attempt).unwrap();
    let stage = root.join("stages/att-temp");
    let sibling = root.join("stages/att-origin");
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::create_dir_all(&sibling).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        root.clone(),
        false,
        None,
    );
    let auth = AuthStore::open(root.join("auth.db")).unwrap();
    let operator = auth
        .create_token("operator", &[TokenScope::Operator], 1)
        .unwrap();
    let reader = auth
        .create_token("reader", &[TokenScope::ReadOnly], 1)
        .unwrap();
    *state.auth_store.lock().unwrap() = Some(auth);
    let app = build_app(state.clone());
    let send = |builder: axum::http::request::Builder, body: &'static str| {
        app.clone().oneshot(
            builder
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
    };
    let delete = || Request::delete("/api/runs/run-temp");
    for (builder, body) in [
        (Request::post("/api/runs/run-temp/archive"), "{}"),
        (Request::post("/api/requirements/req-temp/archive"), "{}"),
        (
            Request::patch("/api/requirements/req-temp"),
            r#"{"archive":true}"#,
        ),
        (Request::delete("/api/runs/run-atlas-checkout"), ""),
    ] {
        assert_eq!(
            send(builder, body).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        send(delete(), "").await.unwrap().status(),
        StatusCode::CONFLICT
    );
    for (endpoint, body) in [("abort", "{}"), ("intervene", r#"{"action":"abort"}"#)] {
        state.store.lock().unwrap().upsert_run(&run).unwrap();
        let response = send(
            Request::post(format!("/api/runs/run-temp/{endpoint}")),
            body,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        if endpoint == "abort" {
            assert_eq!(
                json_body::<CloseRunResponse>(response)
                    .await
                    .requirement_status,
                RequirementStatus::Completed
            );
        }
        let s = state.store.lock().unwrap();
        assert_eq!(
            s.get_requirement(&req.id).unwrap().unwrap().status,
            RequirementStatus::Completed
        );
        assert!(s.list_runs().unwrap().iter().any(|r| r.id == run.id
            && r.status == RunStatus::Cancelled
            && r.archived_at_ms.is_none()));
    }
    attempt.status = StageAttemptStatus::PausedForTakeover;
    state
        .store
        .lock()
        .unwrap()
        .upsert_stage_attempt(&attempt)
        .unwrap();
    assert_eq!(
        send(delete(), "").await.unwrap().status(),
        StatusCode::CONFLICT
    );
    attempt.status = StageAttemptStatus::Aborted;
    state
        .store
        .lock()
        .unwrap()
        .upsert_stage_attempt(&attempt)
        .unwrap();
    assert_eq!(
        send(
            delete().header(
                "authorization",
                format!("Bearer {}", reader.plaintext_token)
            ),
            ""
        )
        .await
        .unwrap()
        .status(),
        StatusCode::FORBIDDEN
    );
    assert!(stage.exists() && wt.exists());
    #[cfg(unix)]
    {
        // A redirected workspace must neither delete its target nor lose the
        // database record needed to retry cleanup after the path is repaired.
        let saved = root.join("saved");
        std::fs::rename(&workspace, &saved).unwrap();
        std::os::unix::fs::symlink(&origin, &workspace).unwrap();
        assert_eq!(
            send(delete(), "").await.unwrap().status(),
            StatusCode::CONFLICT
        );
        assert!(origin.join("README.md").exists() && stage.exists());
        std::fs::remove_file(&workspace).unwrap();
        std::fs::rename(saved, &workspace).unwrap();
    }
    let res = send(
        delete().header(
            "authorization",
            format!("Bearer {}", operator.plaintext_token),
        ),
        "",
    )
    .await
    .unwrap();
    let status = res.status();
    assert_eq!(
        status,
        StatusCode::OK,
        "{:?}",
        json_body::<serde_json::Value>(res).await
    );
    assert!(!stage.exists() && !workspace.exists());
    assert!(sibling.exists() && origin.join("README.md").exists());
    let listing = Command::new("git")
        .current_dir(&origin)
        .args(["worktree", "list", "--porcelain"])
        .output()
        .unwrap();
    assert!(listing.status.success());
    assert_eq!(
        String::from_utf8_lossy(&listing.stdout)
            .matches("worktree ")
            .count(),
        1
    );
    let s = state.store.lock().unwrap();
    assert!(s.get_requirement(&req.id).unwrap().is_none());
    assert_eq!(s.list_runs().unwrap(), snapshot.runs);
    assert_eq!(
        s.list_change_repo_prs(None).unwrap(),
        snapshot.change_repo_prs
    );
    assert!(
        s.list_operator_audit(Some(&run.id))
            .unwrap()
            .iter()
            .filter(|e| e.action == "delete-run")
            .count()
            >= 4
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn pr3_done_archive_unarchive_guards_and_resubmit_parent_run_lineage() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-pr3-archive-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_a = tmp.join("repo-a");
    let repo_b = tmp.join("repo-b");
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    let auth_store = AuthStore::open(tmp.join("auth.db")).unwrap();
    let tok = auth_store
        .create_token("ci", &[TokenScope::Read, TokenScope::IntakeWrite], 1)
        .unwrap();
    *state.auth_store.lock().unwrap() = Some(auth_store);

    let app = build_app(state.clone());

    // Create two projects so we can verify cross-project `parent_run_id` rejection!
    let proj_a: CreateProjectResponse = json_body(
        app.clone()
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
                                slug: "app".into(),
                                local_path: repo_a.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "web".into(),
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
            .unwrap(),
    )
    .await;
    let proj_b: CreateProjectResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&CreateProjectRequest {
                            memory_templates: Vec::new(),
                            slug: "beta".into(),
                            name: "Beta".into(),
                            memory_root: None,
                            trust_project_pi: false,
                            strict_arch_blocking: false,
                            default_harness_id: None,
                            workflow_id: None,
                            pr_plugin_id: None,
                            repositories: vec![CreateRepositoryInput {
                                slug: "svc".into(),
                                local_path: repo_b.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "api".into(),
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
            .unwrap(),
    )
    .await;

    // 1. Start initial Run in Project Alpha.
    let parent: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj_a.project.id.clone(),
                            title: "Modern todo app".into(),
                            description: "Build todo app".into(),
                            target_repo_ids: vec![proj_a.repositories[0].id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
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
            .unwrap(),
    )
    .await;

    // 2. Active run CANNOT be archived (`409`), CANNOT be restored (`409`, unchanged updated_at_ms),
    //    and CANNOT be resubmitted (`409 Conflict`)!
    let updated_before = {
        let store = state.store.lock().unwrap();
        store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == parent.run_id)
            .unwrap()
            .updated_at_ms
    };
    let r_arch_active = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/archive", parent.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"unarchive":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_arch_active.status(), StatusCode::CONFLICT);

    let r_unarch_active = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/archive", parent.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"unarchive":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_unarch_active.status(), StatusCode::CONFLICT);
    {
        let store = state.store.lock().unwrap();
        let after = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == parent.run_id)
            .unwrap();
        assert_eq!(after.updated_at_ms, updated_before);
    }

    // Explicit blank `parent_run_id` returns 400 BadRequest (never silently starts unrelated Run!)
    let r_blank_parent = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: proj_a.project.id.clone(),
                        title: "Blank parent".into(),
                        description: "Blank parent id".into(),
                        target_repo_ids: vec![proj_a.repositories[0].id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: None,
                        workflow_id: Some("default-sdlc-v1".into()),
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: Some("   ".into()),
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_blank_parent.status(), StatusCode::BAD_REQUEST);

    let r_resub_active = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: proj_a.project.id.clone(),
                        title: "Follow-up too early".into(),
                        description: "Active parent".into(),
                        target_repo_ids: vec![proj_a.repositories[0].id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: None,
                        workflow_id: Some("default-sdlc-v1".into()),
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: Some(parent.run_id.clone()),
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_resub_active.status(), StatusCode::CONFLICT);

    // 3. Scoped bearer token is rejected (`403 Forbidden`) on `POST /api/runs/{id}/archive`!
    let r_tok = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/archive", parent.run_id))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {}", tok.plaintext_token))
                .body(Body::from(r#"{"unarchive":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tok.status(), StatusCode::FORBIDDEN);

    // 4. Mark parent run Completed -> Archive succeeds, Unarchive restores!
    {
        let store = state.store.lock().unwrap();
        let mut r = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == parent.run_id)
            .unwrap();
        r.status = RunStatus::Completed;
        store.upsert_run(&r).unwrap();
    }
    let r_arch = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/archive", parent.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"unarchive":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_arch.status(), StatusCode::OK);
    let arch_resp: ArchiveRunResponse = json_body(r_arch).await;
    assert!(arch_resp.ok);
    assert!(arch_resp.run.archived_at_ms.is_some());

    let r_unarch = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/archive", parent.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"unarchive":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_unarch.status(), StatusCode::OK);
    let unarch_resp: ArchiveRunResponse = json_body(r_unarch).await;
    assert!(unarch_resp.run.archived_at_ms.is_none());

    // 5. Unknown `parent_run_id` -> 404 NotFound; cross-project `parent_run_id` -> 400 BadRequest!
    let r_unknown_parent = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: proj_a.project.id.clone(),
                        title: "Bad parent".into(),
                        description: "Missing".into(),
                        target_repo_ids: vec![proj_a.repositories[0].id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: None,
                        workflow_id: Some("default-sdlc-v1".into()),
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: Some("run-does-not-exist".into()),
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_unknown_parent.status(), StatusCode::NOT_FOUND);

    let r_cross_proj = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: proj_b.project.id.clone(),
                        title: "Cross project parent".into(),
                        description: "Should reject".into(),
                        target_repo_ids: vec![proj_b.repositories[0].id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: None,
                        workflow_id: Some("default-sdlc-v1".into()),
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: Some(parent.run_id.clone()),
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_cross_proj.status(), StatusCode::BAD_REQUEST);

    // 6. Valid Resubmit in same project using Workflow v2 (`feature-sdlc-v2`) persists `parent_run_id` immutably!
    let r_child = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: proj_a.project.id.clone(),
                        title: "Modern todo app (v2)".into(),
                        description: "Build todo app\n\n## Follow-up Notes\nAdd keyboard shortcuts"
                            .into(),
                        target_repo_ids: vec![proj_a.repositories[0].id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: None,
                        workflow_id: Some("feature-sdlc-v2".into()),
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: Some(parent.run_id.clone()),
                        workflow_preset: None,
                        workflow_params: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_child.status(), StatusCode::OK);
    let child: StartRequirementResponse = json_body(r_child).await;
    assert_ne!(child.run_id, parent.run_id);
    assert_ne!(child.requirement_id, parent.requirement_id);

    let child_run = {
        let store = state.store.lock().unwrap();
        store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == child.run_id)
            .unwrap()
    };
    assert_eq!(
        child_run.parent_run_id.as_deref(),
        Some(parent.run_id.as_str())
    );

    // 6b. Restoring an aborted Run whose Requirement was archived restores BOTH `runs.archived_at_ms`
    //     and `requirements.status = Completed` so the Run re-appears in the Board DONE column!
    let r_abort_child = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/abort", child.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"reason":"abort_test"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_abort_child.status(), StatusCode::OK);
    {
        let store = state.store.lock().unwrap();
        let req = store
            .list_requirements()
            .unwrap()
            .into_iter()
            .find(|r| r.id == child.requirement_id)
            .unwrap();
        assert_eq!(req.status, RequirementStatus::Archived);
    }
    let r_restore_aborted = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/archive", child.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"unarchive":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_restore_aborted.status(), StatusCode::OK);
    {
        let store = state.store.lock().unwrap();
        let req = store
            .list_requirements()
            .unwrap()
            .into_iter()
            .find(|r| r.id == child.requirement_id)
            .unwrap();
        assert_eq!(req.status, RequirementStatus::Completed);
    }

    // 7. Re-archive parent BEFORE export, force child BEFORE parent in `bundle.data.runs`, and
    //    verify BOTH `archived_at_ms` AND `parent_run_id` round-trip faithfully!
    let r_rearch = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/archive", parent.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"unarchive":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_rearch.status(), StatusCode::OK);
    let rearch_resp: ArchiveRunResponse = json_body(r_rearch).await;
    let expected_archived_at = rearch_resp.run.archived_at_ms.expect("archived_at_ms set");

    let mut export_bundle = {
        let store = state.store.lock().unwrap();
        store
            .export_bundle(&ExportBundleOptions {
                include_runs: true,
                with_deps: true,
                ..Default::default()
            })
            .unwrap()
    };
    // Explicitly order child BEFORE parent in the bundle!
    export_bundle
        .data
        .runs
        .sort_by_key(|r| if r.id == child.run_id { 0 } else { 1 });
    assert_eq!(export_bundle.data.runs[0].id, child.run_id);

    let dest = FactoryStore::open(tmp.join("dest.db")).unwrap();
    dest.import_bundle(&export_bundle, &ImportBundleOptions::default())
        .unwrap();
    let dest_runs = dest.list_runs().unwrap();
    let imported_parent = dest_runs.iter().find(|r| r.id == parent.run_id).unwrap();
    let imported_child = dest_runs.iter().find(|r| r.id == child.run_id).unwrap();
    assert_eq!(imported_parent.archived_at_ms, Some(expected_archived_at));
    assert_eq!(
        imported_child.parent_run_id.as_deref(),
        Some(parent.run_id.as_str())
    );

    // 8. Portability security & invariant guards (P0 + P1):
    //    (a) Merge mode CANNOT overwrite an already-established `parent_run_id`!
    let mut tamper_bundle = export_bundle.clone();
    let mut fake_parent = imported_parent.clone();
    fake_parent.id = "run-other-parent".into();
    fake_parent.parent_run_id = None;
    tamper_bundle.data.runs.push(fake_parent);
    for r in &mut tamper_bundle.data.runs {
        if r.id == child.run_id {
            r.parent_run_id = Some("run-other-parent".into());
        }
    }
    assert!(
        dest.import_bundle(&tamper_bundle, &ImportBundleOptions::default())
            .is_err(),
        "Merge import MUST reject overwriting established parent_run_id"
    );

    //    (b) 2-run lineage cycle MUST be rejected in BOTH dry-run and real import with rollback!
    let mut cycle_bundle = export_bundle.clone();
    for r in &mut cycle_bundle.data.runs {
        if r.id == parent.run_id {
            r.parent_run_id = Some(child.run_id.clone());
        }
    }
    let dry_dest = FactoryStore::open(tmp.join("dest-cycle.db")).unwrap();
    assert!(
        dry_dest
            .import_bundle(
                &cycle_bundle,
                &ImportBundleOptions {
                    dry_run: true,
                    ..Default::default()
                }
            )
            .is_err(),
        "dry-run MUST reject 2-run lineage cycle"
    );
    assert!(
        dry_dest
            .import_bundle(&cycle_bundle, &ImportBundleOptions::default())
            .is_err(),
        "live import MUST reject 2-run lineage cycle"
    );
    assert!(
        dry_dest.list_runs().unwrap().is_empty(),
        "rejected cycle import MUST roll back cleanly"
    );

    //    (c) Linking imported historical child to a LIVE destination parent MUST be rejected!
    let live_dest = FactoryStore::open(tmp.join("dest-live.db")).unwrap();
    // Seed project + req + LIVE running parent in `live_dest`
    let mut live_seed = export_bundle.clone();
    live_seed.data.runs.retain(|r| r.id == parent.run_id);
    live_seed.data.plans.retain(|p| p.run_id == parent.run_id);
    live_seed.data.changes.retain(|c| c.run_id == parent.run_id);
    live_seed
        .data
        .change_repo_prs
        .retain(|p| p.run_id == parent.run_id);
    live_seed
        .data
        .stage_attempts
        .retain(|a| a.run_id == parent.run_id);
    live_seed.data.gates.retain(|g| g.run_id == parent.run_id);
    live_seed
        .data
        .task_memory_entries
        .retain(|m| m.run_id == parent.run_id);
    live_seed
        .data
        .telemetry_events
        .retain(|e| e.run_id == parent.run_id);
    live_dest
        .import_bundle(&live_seed, &ImportBundleOptions::default())
        .unwrap();
    let mut live_parent_row = live_dest
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == parent.run_id)
        .unwrap();
    live_parent_row.status = RunStatus::Running;
    live_dest.upsert_run(&live_parent_row).unwrap();
    let mut child_only_bundle = export_bundle.clone();
    child_only_bundle.data.runs.retain(|r| r.id == child.run_id);
    child_only_bundle
        .data
        .plans
        .retain(|p| p.run_id == child.run_id);
    child_only_bundle
        .data
        .changes
        .retain(|c| c.run_id == child.run_id);
    child_only_bundle
        .data
        .change_repo_prs
        .retain(|p| p.run_id == child.run_id);
    child_only_bundle
        .data
        .stage_attempts
        .retain(|a| a.run_id == child.run_id);
    child_only_bundle
        .data
        .gates
        .retain(|g| g.run_id == child.run_id);
    child_only_bundle
        .data
        .task_memory_entries
        .retain(|m| m.run_id == child.run_id);
    child_only_bundle
        .data
        .telemetry_events
        .retain(|e| e.run_id == child.run_id);
    assert!(
        live_dest
            .import_bundle(&child_only_bundle, &ImportBundleOptions::default())
            .is_err(),
        "import MUST reject linking historical child to live destination parent"
    );

    //    (d) Cross-project `parent_run_id` inside bundle MUST be rejected!
    let mut xproj_bundle = export_bundle.clone();
    let beta_req = Requirement {
        ephemeral: false,
        id: "req-beta-1".into(),
        project_id: proj_b.project.id.clone(),
        slug: "beta-1".into(),
        title: "Beta".into(),
        description: "Beta".into(),
        target_repo_ids: vec![proj_b.repositories[0].id.clone()],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Completed,
        external_ref: None,
        work_kind: RequirementWorkKind::Story,
        priority: RequirementPriority::Normal,
        labels: Vec::new(),
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: 10,
        preferred_workflow_params: Default::default(),
    };
    xproj_bundle.data.requirements.push(beta_req);
    let mut beta_run = imported_child.clone();
    beta_run.id = "run-beta-child".into();
    beta_run.requirement_id = "req-beta-1".into();
    beta_run.parent_run_id = Some(parent.run_id.clone());
    xproj_bundle.data.runs.push(beta_run);
    let xproj_dest = FactoryStore::open(tmp.join("dest-xproj.db")).unwrap();
    assert!(
        xproj_dest
            .import_bundle(&xproj_bundle, &ImportBundleOptions::default())
            .is_err(),
        "import MUST reject cross-project parent_run_id"
    );

    //    (e) Noncanonical whitespace-padded `parent_run_id` MUST be rejected in BOTH dry-run and real import!
    let mut padded_bundle = export_bundle.clone();
    for r in &mut padded_bundle.data.runs {
        if r.id == child.run_id {
            r.parent_run_id = Some(format!(" {} ", parent.run_id));
        }
    }
    let padded_dest = FactoryStore::open(tmp.join("dest-padded.db")).unwrap();
    assert!(
        padded_dest
            .import_bundle(
                &padded_bundle,
                &ImportBundleOptions {
                    dry_run: true,
                    ..Default::default()
                }
            )
            .is_err(),
        "dry-run MUST reject whitespace-padded parent_run_id"
    );
    assert!(
        padded_dest
            .import_bundle(&padded_bundle, &ImportBundleOptions::default())
            .is_err(),
        "live import MUST reject whitespace-padded parent_run_id"
    );
    assert!(
        padded_dest.list_runs().unwrap().is_empty(),
        "rejected whitespace-padded parent_run_id import MUST roll back cleanly"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
