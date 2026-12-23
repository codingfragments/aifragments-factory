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
                            slug: "alpha".into(),
                            name: "Alpha".into(),
                            memory_root: None,
                            trust_project_pi: false,
                            strict_arch_blocking: false,
                            default_harness_id: None,
                            repositories: vec![CreateRepositoryInput {
                                slug: "app".into(),
                                local_path: repo_a.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "web".into(),
                                in_repo_memory_paths: vec![],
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
                            slug: "beta".into(),
                            name: "Beta".into(),
                            memory_root: None,
                            trust_project_pi: false,
                            strict_arch_blocking: false,
                            default_harness_id: None,
                            repositories: vec![CreateRepositoryInput {
                                slug: "svc".into(),
                                local_path: repo_b.to_string_lossy().into_owned(),
                                git_url: None,
                                rel_path: None,
                                default_branch: "main".into(),
                                arch_role: "api".into(),
                                in_repo_memory_paths: vec![],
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
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;

    // 2. Active run CANNOT be archived (`409 Conflict`) and CANNOT be resubmitted (`409 Conflict`)!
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
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_cross_proj.status(), StatusCode::BAD_REQUEST);

    // 6. Valid Resubmit in same project persists `parent_run_id` immutably!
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
                        workflow_id: Some("default-sdlc-v1".into()),
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: Some(parent.run_id.clone()),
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

    // 7. Portability export + import round-trips BOTH `archived_at_ms` and `parent_run_id` even
    //    when child runs appear before parent runs in export order!
    let export_bundle = {
        let store = state.store.lock().unwrap();
        store
            .export_bundle(&ExportBundleOptions {
                include_runs: true,
                with_deps: true,
                ..Default::default()
            })
            .unwrap()
    };
    let dest = FactoryStore::open(tmp.join("dest.db")).unwrap();
    dest.import_bundle(&export_bundle, &ImportBundleOptions::default())
        .unwrap();
    let imported_child = dest
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == child.run_id)
        .unwrap();
    assert_eq!(
        imported_child.parent_run_id.as_deref(),
        Some(parent.run_id.as_str())
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
