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
                            memory_templates: Vec::new(),
                            slug: "delproj".into(),
                            name: "Delete Me".into(),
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
        // P1 #2: Seed an operator RunComment (no SQLite FK) to verify explicit cleanup!
        store
            .insert_run_comment(&RunComment {
                id: "rc-delproj-1".into(),
                run_id: started.run_id.clone(),
                requirement_id: started.requirement_id.clone(),
                stage_id: Some("discover".into()),
                attempt_id: Some(started.attempt_id.clone()),
                body: "Sensitive project comment that must not leak after delete".into(),
                created_at_ms: now_ms,
            })
            .unwrap();
    }

    // P1 #3: Write real promoted Markdown files under the shared Factory `memory_root` for `delproj`!
    let mem_root = std::path::PathBuf::from(&proj.project.memory_root);
    let proj_mem_dir = mem_root.join("projects").join("delproj");
    std::fs::create_dir_all(&proj_mem_dir).unwrap();
    std::fs::write(proj_mem_dir.join("arch.md"), "# Delproj Arch\n").unwrap();

    // P1 #4: Seed a surviving second project + canonical ID-scoped memory_doc & shared-slug doc
    // that MUST survive deleting `delproj`!
    let repo_dir_2 = tmp.join("source-repo-2");
    init_git_repo(&repo_dir_2);
    let surviving: CreateProjectResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&CreateProjectRequest {
                            memory_templates: Vec::new(),
                            slug: "surviving".into(),
                            name: "Surviving".into(),
                            memory_root: None,
                            trust_project_pi: false,
                            strict_arch_blocking: false,
                            default_harness_id: None,
                            workflow_id: None,
                            pr_plugin_id: None,
                            repositories: vec![CreateRepositoryInput {
                                slug: "app".into(),
                                local_path: repo_dir_2.to_string_lossy().into_owned(),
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
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_memory_doc(&MemoryDoc {
                id: "mdoc-surviving-repo".into(),
                layer: MemoryLayer::Repository,
                scope_id: surviving.repositories[0].id.clone(),
                source_kind: MemorySourceKind::FactoryRepo,
                rel_path: "repos/surviving/app/conventions.md".into(),
                title: "Surviving Repo Doc".into(),
                body: "surviving_repo_body".into(),
                content_sha256: "b".repeat(64),
                updated_at_ms: now_ms,
            })
            .unwrap();
        store
            .upsert_memory_doc(&MemoryDoc {
                id: "mdoc-shared-slug".into(),
                layer: MemoryLayer::Repository,
                scope_id: "app".into(),
                source_kind: MemorySourceKind::FactoryRepo,
                rel_path: "repos/app/legacy.md".into(),
                title: "Shared Slug Doc".into(),
                body: "shared_slug_survives".into(),
                content_sha256: "c".repeat(64),
                updated_at_ms: now_ms,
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

    // 4. Verify DB cleaned, `run_comments` cleaned, FTS5 cleaned, surviving project & shared-slug
    //    docs preserved, feedback preserved with detached refs, retired tombstone written, and
    //    creating a NEW project on the SAME shared memory_root succeeds!
    {
        let store = state.store.lock().unwrap();
        assert!(
            !store
                .list_projects()
                .unwrap()
                .iter()
                .any(|p| p.id == project_id)
        );
        assert!(
            store
                .list_repositories()
                .unwrap()
                .iter()
                .all(|r| r.project_id != project_id)
        );
        assert!(store.list_runs().unwrap().is_empty());
        assert!(
            store
                .list_run_comments(Some(&started.run_id))
                .unwrap()
                .is_empty(),
            "deleted project's run_comments MUST be removed"
        );
        assert!(
            store
                .search_memory("delproj_unique_fts_keyword", 10)
                .unwrap()
                .is_empty()
        );
        assert!(
            !store
                .search_memory("surviving_repo_body", 10)
                .unwrap()
                .is_empty(),
            "surviving project's canonical ID-scoped memory_doc MUST remain intact"
        );
        assert!(
            !store
                .search_memory("shared_slug_survives", 10)
                .unwrap()
                .is_empty(),
            "surviving project's shared-slug repository memory_doc MUST remain intact"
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
    // Verify `/api/state` snapshot contains ZERO orphaned `run_comments`!
    let snap: FactorySnapshot = json_body(
        app.clone()
            .oneshot(Request::get("/api/state").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert!(
        snap.run_comments.is_empty(),
        "GET /api/state MUST not publish orphaned run_comments from deleted project"
    );
    assert!(
        proj_mem_dir
            .join(factory_memory::RETIRED_MEMORY_SCOPE_MARKER)
            .is_file(),
        "retired project memory scope directory must receive .factory-retired tombstone"
    );
    assert!(
        proj_mem_dir.join("arch.md").exists(),
        "historical markdown file stays preserved on disk"
    );
    // Creating a third project on the SAME shared memory_root succeeds even with `projects/delproj/` on disk!
    let repo_dir_3 = tmp.join("source-repo-3");
    init_git_repo(&repo_dir_3);
    let r_third = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "third".into(),
                        name: "Third".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "svc".into(),
                            local_path: repo_dir_3.to_string_lossy().into_owned(),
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
        .unwrap();
    assert_eq!(
        r_third.status(),
        StatusCode::OK,
        "creating a new project on the shared memory_root after project deletion MUST succeed"
    );
    assert!(
        repo_dir.join("README.md").exists(),
        "deleting a Project MUST NEVER touch the user's source git repository on disk"
    );

    // 5. P1 #3 r2 regressions:
    //    (a) Distinct-root shared repo slug: Project A on root A (repo `shared`) with `repos/shared/notes.md`,
    //        Project B on root B (repo `shared`). Deleting A MUST write `.factory-retired` in root A so
    //        creating Project C on root A succeeds!
    let root_a = tmp.join("mem-root-a");
    let root_b = tmp.join("mem-root-b");
    std::fs::create_dir_all(root_a.join("repos/shared")).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    let repo_a = tmp.join("src-a");
    let repo_b = tmp.join("src-b");
    let repo_c = tmp.join("src-c");
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);
    init_git_repo(&repo_c);

    let p_a: CreateProjectResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&CreateProjectRequest {
                            memory_templates: Vec::new(),
                            slug: "roota".into(),
                            name: "RootA".into(),
                            memory_root: Some(root_a.to_string_lossy().into_owned()),
                            trust_project_pi: false,
                            strict_arch_blocking: false,
                            default_harness_id: None,
                            workflow_id: None,
                            pr_plugin_id: None,
                            repositories: vec![CreateRepositoryInput {
                                slug: "shared".into(),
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
    std::fs::write(root_a.join("repos/shared/notes.md"), "# Shared Root A\n").unwrap();
    let _p_b: CreateProjectResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&CreateProjectRequest {
                            memory_templates: Vec::new(),
                            slug: "rootb".into(),
                            name: "RootB".into(),
                            memory_root: Some(root_b.to_string_lossy().into_owned()),
                            trust_project_pi: false,
                            strict_arch_blocking: false,
                            default_harness_id: None,
                            workflow_id: None,
                            pr_plugin_id: None,
                            repositories: vec![CreateRepositoryInput {
                                slug: "shared".into(),
                                local_path: repo_b.to_string_lossy().into_owned(),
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

    let r_del_a = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/projects/{}", p_a.project.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del_a.status(), StatusCode::OK);
    assert!(
        root_a
            .join("repos/shared")
            .join(factory_memory::RETIRED_MEMORY_SCOPE_MARKER)
            .is_file(),
        "root-scoped retirement MUST tombstone root_a/repos/shared even when distinct root_b has slug `shared`"
    );
    let r_p_c = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "rootc".into(),
                        name: "RootC".into(),
                        memory_root: Some(root_a.to_string_lossy().into_owned()),
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "other".into(),
                            local_path: repo_c.to_string_lossy().into_owned(),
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
        .unwrap();
    assert_eq!(r_p_c.status(), StatusCode::OK);

    //    (b) Retired project-qualified `repos/alpha/oldrepo/notes.md` MUST NOT be recursively
    //        adopted by an unrelated surviving repository whose slug is `alpha` on strict rescan!
    let root_q = tmp.join("mem-root-q");
    std::fs::create_dir_all(root_q.join("repos/alpha/oldrepo")).unwrap();
    std::fs::write(
        root_q.join("repos/alpha/oldrepo/notes.md"),
        "# Alpha Old Secret\nalpha_retired_qualified_token\n",
    )
    .unwrap();
    std::fs::write(
        root_q
            .join("repos/alpha")
            .join(factory_memory::RETIRED_MEMORY_SCOPE_MARKER),
        r#"{"scope_kind":"project_qualified","retired_project_slug":"alpha"}"#,
    )
    .unwrap();
    let mem_q = factory_memory::MemoryRepository::open(&root_q).unwrap();
    let scanned_q = mem_q
        .scan_all_with_owners(&[factory_memory::RepoOwnerHint {
            project_id: "proj-other".into(),
            project_slug: "otherproj".into(),
            repo_id: "repo-alpha-survivor".into(),
            repo_slug: "alpha".into(),
        }])
        .expect("strict scan must cleanly skip retired project_qualified directory");
    assert!(
        scanned_q.is_empty(),
        "retired project_qualified repos/alpha/ MUST NOT be indexed for unrelated repo slug `alpha`: {scanned_q:?}"
    );
    assert!(root_q.join("repos/alpha/oldrepo/notes.md").exists());

    //    (c) Unwritable memory scope directory MUST fail DELETE before committing SQLite deletion!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let root_ro = tmp.join("mem-root-ro");
        let ro_proj_dir = root_ro.join("projects/readonlyproj");
        std::fs::create_dir_all(&ro_proj_dir).unwrap();
        let repo_ro = tmp.join("src-ro");
        init_git_repo(&repo_ro);
        let p_ro: CreateProjectResponse = json_body(
            app.clone()
                .oneshot(
                    Request::post("/api/projects")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&CreateProjectRequest {
                                memory_templates: Vec::new(),
                                slug: "readonlyproj".into(),
                                name: "ReadOnlyProj".into(),
                                memory_root: Some(root_ro.to_string_lossy().into_owned()),
                                trust_project_pi: false,
                                strict_arch_blocking: false,
                                default_harness_id: None,
                                workflow_id: None,
                                pr_plugin_id: None,
                                repositories: vec![CreateRepositoryInput {
                                    slug: "roapp".into(),
                                    local_path: repo_ro.to_string_lossy().into_owned(),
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
        std::fs::set_permissions(&ro_proj_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let r_ro_del = app
            .clone()
            .oneshot(
                Request::delete(format!("/api/projects/{}", p_ro.project.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        std::fs::set_permissions(&ro_proj_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            r_ro_del.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "unwritable memory directory must fail DELETE cleanly before committing SQLite deletion"
        );
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_projects()
                .unwrap()
                .iter()
                .any(|p| p.id == p_ro.project.id),
            "project MUST remain intact in SQLite when tombstone write fails"
        );

        // (d) Inaccessible parent `projects/` directory (metadata PermissionDenied, NOT NotFound)
        //     MUST ALSO fail DELETE before committing SQLite deletion!
        let ro_parent = root_ro.join("projects");
        std::fs::set_permissions(&ro_parent, std::fs::Permissions::from_mode(0o000)).unwrap();
        let r_inacc = app
            .clone()
            .oneshot(
                Request::delete(format!("/api/projects/{}", p_ro.project.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        std::fs::set_permissions(&ro_parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            r_inacc.status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "inaccessible parent directory metadata error MUST fail DELETE rather than failing open"
        );
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_projects()
                .unwrap()
                .iter()
                .any(|p| p.id == p_ro.project.id)
        );
    }

    // (e) P1 #3b sequential delete: deleting project `seqalpha` (with `repos/seqalpha/r1/notes.md`),
    //     then deleting another project whose repo slug is `seqalpha` on the SAME root MUST NOT
    //     downgrade `repos/seqalpha/.factory-retired` from `project_qualified` to `legacy_repo`!
    let root_seq = tmp.join("mem-root-seq");
    std::fs::create_dir_all(root_seq.join("repos/seqalpha/r1")).unwrap();
    std::fs::write(
        root_seq.join("repos/seqalpha/r1/notes.md"),
        "# Old SeqAlpha\n",
    )
    .unwrap();
    let src_s1 = tmp.join("src-s1");
    let src_s2 = tmp.join("src-s2");
    init_git_repo(&src_s1);
    init_git_repo(&src_s2);
    let p_s1: CreateProjectResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&CreateProjectRequest {
                            memory_templates: Vec::new(),
                            slug: "seqalpha".into(),
                            name: "SeqAlpha".into(),
                            memory_root: Some(root_seq.to_string_lossy().into_owned()),
                            trust_project_pi: false,
                            strict_arch_blocking: false,
                            default_harness_id: None,
                            workflow_id: None,
                            pr_plugin_id: None,
                            repositories: vec![CreateRepositoryInput {
                                slug: "r1".into(),
                                local_path: src_s1.to_string_lossy().into_owned(),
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
    assert_eq!(
        app.clone()
            .oneshot(
                Request::delete(format!("/api/projects/{}", p_s1.project.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let p_s2: CreateProjectResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&CreateProjectRequest {
                            memory_templates: Vec::new(),
                            slug: "seqbeta".into(),
                            name: "SeqBeta".into(),
                            memory_root: Some(root_seq.to_string_lossy().into_owned()),
                            trust_project_pi: false,
                            strict_arch_blocking: false,
                            default_harness_id: None,
                            workflow_id: None,
                            pr_plugin_id: None,
                            repositories: vec![CreateRepositoryInput {
                                slug: "seqalpha".into(),
                                local_path: src_s2.to_string_lossy().into_owned(),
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
    assert_eq!(
        app.clone()
            .oneshot(
                Request::delete(format!("/api/projects/{}", p_s2.project.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let marker_after = std::fs::read_to_string(
        root_seq
            .join("repos/seqalpha")
            .join(factory_memory::RETIRED_MEMORY_SCOPE_MARKER),
    )
    .unwrap();
    assert!(
        marker_after.contains("project_qualified"),
        "later repo-slug deletion MUST NOT downgrade existing project_qualified marker: {marker_after}"
    );

    // (f) P1 #3b/c r4: Write-only (`0o200`) existing marker MUST fail closed (never downgraded), AND
    //     overwriting an earlier existing marker MUST roll back to its exact previous bytes if a
    //     later stage fails!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let root_rb = tmp.join("mem-root-rb");
        let proj_rb_dir = root_rb.join("projects/rbproj");
        let repo_rb_dir = root_rb.join("repos/rbproj");
        std::fs::create_dir_all(&proj_rb_dir).unwrap();
        std::fs::create_dir_all(&repo_rb_dir).unwrap();
        let prev_proj_marker = r#"{"scope_kind":"project","sentinel":"keep_exact_previous_bytes"}"#;
        let prev_repo_marker =
            r#"{"scope_kind":"project_qualified","sentinel":"untouched_0o200_bytes"}"#;
        let proj_marker_path = proj_rb_dir.join(factory_memory::RETIRED_MEMORY_SCOPE_MARKER);
        let repo_marker_path = repo_rb_dir.join(factory_memory::RETIRED_MEMORY_SCOPE_MARKER);
        std::fs::write(&proj_marker_path, prev_proj_marker).unwrap();
        std::fs::write(&repo_marker_path, prev_repo_marker).unwrap();

        let src_rb = tmp.join("src-rb");
        init_git_repo(&src_rb);
        let p_rb: CreateProjectResponse = json_body(
            app.clone()
                .oneshot(
                    Request::post("/api/projects")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&CreateProjectRequest {
                                memory_templates: Vec::new(),
                                slug: "rbproj".into(),
                                name: "RollbackProj".into(),
                                memory_root: Some(root_rb.to_string_lossy().into_owned()),
                                trust_project_pi: false,
                                strict_arch_blocking: false,
                                default_harness_id: None,
                                workflow_id: None,
                                pr_plugin_id: None,
                                repositories: vec![CreateRepositoryInput {
                                    slug: "rbrepo".into(),
                                    local_path: src_rb.to_string_lossy().into_owned(),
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

        // Make second marker (`repos/rbproj/.factory-retired`) write-only (`0o200`):
        // Stage 1 overwrites `projects/rbproj/.factory-retired`, Stage 2 fails reading `0o200`
        // -> MUST return 500, keep project in SQLite, keep `0o200` marker untouched, AND restore
        // `projects/rbproj/.factory-retired` back to `prev_proj_marker`!
        std::fs::set_permissions(&repo_marker_path, std::fs::Permissions::from_mode(0o200))
            .unwrap();
        let r_rb = app
            .clone()
            .oneshot(
                Request::delete(format!("/api/projects/{}", p_rb.project.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        std::fs::set_permissions(&repo_marker_path, std::fs::Permissions::from_mode(0o644))
            .unwrap();
        assert_eq!(r_rb.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            std::fs::read_to_string(&proj_marker_path).unwrap(),
            prev_proj_marker,
            "earlier overwritten marker MUST be restored byte-for-byte on rollback"
        );
        assert_eq!(
            std::fs::read_to_string(&repo_marker_path).unwrap(),
            prev_repo_marker,
            "write-only 0o200 marker MUST remain byte-for-byte untouched"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
