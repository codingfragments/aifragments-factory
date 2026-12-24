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
    std::fs::write(dir.join("README.md"), "# keep me safe\n").unwrap();
    for args in [&["add", "."][..], &["commit", "-m", "init"][..]] {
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
}

async fn json_body<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn delete_project_guards_active_runs_cleans_fk_and_fts_preserves_feedback_and_disk_repos() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-delete-proj-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("source-repo");
    init_git_repo(&repo_dir);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root,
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

    let proj: CreateProjectResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&CreateProjectRequest {
                            slug: "delproj".into(),
                            name: "Delete Me".into(),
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
    let project_id = proj.project.id.clone();
    let repo_id = proj.repositories[0].id.clone();

    // 1. Scoped bearer token rejected (`403 Forbidden`), unknown project -> `404 NotFound`!
    let r_tok = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/projects/{project_id}"))
                .header("authorization", format!("Bearer {}", tok.plaintext_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tok.status(), StatusCode::FORBIDDEN);

    let r_missing = app
        .clone()
        .oneshot(
            Request::delete("/api/projects/proj-missing")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_missing.status(), StatusCode::NOT_FOUND);

    // 2. Start an active Run -> DELETE MUST return `409 Conflict` and leave project intact!
    let started: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: project_id.clone(),
                            title: "Active run blocks delete".into(),
                            description: "Blocks delete".into(),
                            target_repo_ids: vec![repo_id.clone()],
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

    let r_conflict = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/projects/{project_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_conflict.status(), StatusCode::CONFLICT);

    // 3. Seed self-referencing attempt (`parent_attempt_id`), memory_doc, and feedback item, then
    //    abort the active Run so all runs are terminal -> DELETE succeeds cleanly!
    let now_ms = chrono::Utc::now().timestamp_millis();
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-child-restrict".into(),
                run_id: started.run_id.clone(),
                change_id: None,
                stage_id: "discover".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Discover,
                stage_label: None,
                attempt_no: 2,
                parent_attempt_id: Some(started.attempt_id.clone()),
                transition_reason: Some("retry".into()),
                node_id: Some(NodeId::local()),
                harness_id: Some(DEFAULT_HARNESS_ID.into()),
                persona_id: Some("staff-explorer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Aborted,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: now_ms + 1,
                ended_at_ms: Some(now_ms + 2),
            })
            .unwrap();
        store
            .upsert_memory_doc(&MemoryDoc {
                id: "mdoc-delproj-1".into(),
                layer: MemoryLayer::Project,
                scope_id: "delproj".into(),
                source_kind: MemorySourceKind::FactoryRepo,
                rel_path: "projects/delproj/arch.md".into(),
                title: "Delproj Unique Architecture Token".into(),
                body: "delproj_unique_fts_keyword".into(),
                content_sha256: "a".repeat(64),
                updated_at_ms: now_ms,
            })
            .unwrap();
        store
            .insert_feedback(&FeedbackItem {
                id: "fb-keep-me".into(),
                kind: FeedbackKind::Idea,
                title: "Keep feedback after project delete".into(),
                notes: "Still useful".into(),
                route: "/hub".into(),
                project_id: Some(project_id.clone()),
                run_id: Some(started.run_id.clone()),
                stage_id: None,
                screenshot_path: None,
                status: FeedbackStatus::New,
                created_at_ms: now_ms,
            })
            .unwrap();
    }

    let r_abort = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/abort", started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"reason":"cleanup"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_abort.status(), StatusCode::OK);

    let r_del = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/projects/{project_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del.status(), StatusCode::OK);
    let del_resp: DeleteProjectResponse = json_body(r_del).await;
    assert!(del_resp.ok);
    assert_eq!(del_resp.project_id, project_id);
    assert_eq!(del_resp.deleted_repositories, 1);
    assert_eq!(del_resp.deleted_requirements, 1);
    assert_eq!(del_resp.deleted_runs, 1);

    // 4. Verify DB cleaned, FTS5 cleaned, feedback preserved with detached refs, and disk repo untouched!
    {
        let store = state.store.lock().unwrap();
        assert!(
            !store
                .list_projects()
                .unwrap()
                .iter()
                .any(|p| p.id == project_id)
        );
        assert!(store.list_repositories().unwrap().is_empty());
        assert!(store.list_runs().unwrap().is_empty());
        assert!(
            store
                .search_memory("delproj_unique_fts_keyword", 10)
                .unwrap()
                .is_empty()
        );
        let fb = store
            .list_feedback()
            .unwrap()
            .into_iter()
            .find(|f| f.id == "fb-keep-me")
            .expect("feedback item MUST survive project deletion");
        assert!(fb.project_id.is_none());
        assert!(fb.run_id.is_none());
    }
    assert!(
        repo_dir.join("README.md").exists(),
        "deleting a Project MUST NEVER touch the user's source git repository on disk"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
