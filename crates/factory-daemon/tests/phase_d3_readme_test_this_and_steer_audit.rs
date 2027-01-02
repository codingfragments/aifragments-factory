use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_engine::FEATURE_SDLC_V2_YAML;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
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

fn init_git_repo(dir: &Path) -> String {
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
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "test@factory.local"]);
    run(&["config", "user.name", "Factory Test"]);
    std::fs::write(
        dir.join("README.md"),
        "# Todo App\n\nLocal test fixture repository.\n",
    )
    .unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
    run(&["rev-parse", "HEAD"])
}

fn build_test_app(tmp: &Path) -> (Arc<AppState>, axum::Router, std::path::PathBuf) {
    let cfg_dir = tmp.join("cfg");
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();
    let work_root = cfg_dir.join("work");
    std::fs::create_dir_all(&work_root).unwrap();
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
    state.configure_local_config_dir(cfg_dir).unwrap();
    state.ensure_live_defaults().unwrap();
    let router = build_app(state.clone());
    (state, router, work_root)
}

async fn json_req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, val)
}

#[tokio::test]
async fn phase_d3_readme_reader_test_this_scratch_worktree_and_steer_handback_audit() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-phase-d3-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo-todo");
    let head_sha = init_git_repo(&repo_dir);
    let (state, app, work_root) = build_test_app(&tmp);
    let now = chrono::Utc::now().timestamp_millis();

    let proj_id = "proj-d3".to_string();
    let repo_id = "repo-d3".to_string();
    let req_id = "req-d3".to_string();
    let run_id = "run-d3".to_string();
    let att_id = "att-d3-1".to_string();

    let ws = RequirementWorkspace::new(
        repo_dir.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: "todo".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            branch: "main".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_project(&Project {
                id: proj_id.clone(),
                name: "Todo Project".into(),
                slug: "todo".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: tmp.join("mem").to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: BTreeMap::new(),
                created_at_ms: now,
            })
            .unwrap();
        store
            .upsert_repository(&Repository {
                id: repo_id.clone(),
                project_id: proj_id.clone(),
                slug: "todo".into(),
                git_url: None,
                rel_path: None,
                local_path: repo_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "app".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::LocalBranch,
                pr_plugin_id: None,
            })
            .unwrap();
        store
            .upsert_requirement(&Requirement {
                ephemeral: false,
                id: req_id.clone(),
                project_id: proj_id.clone(),
                slug: "d3-story".into(),
                title: "D3 Story".into(),
                description: "Test README, Test This, and Steer audit".into(),
                target_repo_ids: vec![repo_id.clone()],
                workflow_family: "feature-sdlc".into(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: RequirementWorkKind::Feature,
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: Some("feature-sdlc-v2".into()),
                preferred_workflow_params: BTreeMap::new(),
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: now,
            })
            .unwrap();
        store
            .upsert_run(&Run {
                ephemeral: false,
                id: run_id.clone(),
                requirement_id: req_id.clone(),
                workflow_id: "feature-sdlc-v2".into(),
                workflow_yaml: FEATURE_SDLC_V2_YAML.into(),
                workflow_params: BTreeMap::new(),
                pinned_delivery_modes: BTreeMap::from([(
                    repo_id.clone(),
                    DeliveryMode::LocalBranch,
                )]),
                auto_merge_when_green: false,
                harness_id: "pi-plain".into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: Some(work_root.to_string_lossy().into_owned()),
                status: RunStatus::Running,
                current_stage: "implement".into(),
                intervention_reason: None,
                workspace: ws,
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: now,
                updated_at_ms: now,
            })
            .unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: att_id.clone(),
                run_id: run_id.clone(),
                change_id: None,
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Implement".into()),
                attempt_no: 1,
                persona_id: Some("careful-implementer".into()),
                harness_id: Some("pi-plain".into()),
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::Running,
                mux_handle: Some(MuxHandle {
                    node_id: NodeId::local(),
                    mux_kind: MuxKind::Rex,
                    session_id: "sess-d3".into(),
                    session_label: "d3".into(),
                    window_id: "win-1".into(),
                    block_id: "blk-d3".into(),
                }),
                last_event_offset: 0,
                verdict: None,
                outcome_transition: None,
                parent_attempt_id: None,
                transition_reason: None,
                intervention_reason: None,
                started_at_ms: now,
                ended_at_ms: None,
            })
            .unwrap();
    }

    // 1. #23: `GET /api/projects/{id}/readme` reads real README.md cleanly!
    let (st, readme_resp) = json_req(
        &app,
        "GET",
        &format!("/api/projects/{proj_id}/readme"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let readmes = readme_resp["readmes"].as_array().unwrap();
    assert_eq!(readmes.len(), 1);
    assert_eq!(readmes[0]["filename"], "README.md");
    assert!(
        readmes[0]["content"]
            .as_str()
            .unwrap()
            .contains("# Todo App")
    );

    // 2. #21 & #22: `POST /api/projects/{id}/test-this` rejects unsafe git_ref with 400!
    let (st, _) = json_req(
        &app,
        "POST",
        &format!("/api/projects/{proj_id}/test-this"),
        Some(serde_json::json!({ "git_ref": "--exec=bad" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Create a genuine isolated detached scratch worktree under `<work_root>/tmp/`!
    let (st, test_resp) = json_req(
        &app,
        "POST",
        &format!("/api/projects/{proj_id}/test-this"),
        Some(serde_json::json!({ "git_ref": head_sha, "launch_rex": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "test-this failed: {test_resp}");
    let entries = test_resp["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let scratch_path = entries[0]["scratch_path"].as_str().unwrap();
    let canonical_wr = std::fs::canonicalize(&work_root).unwrap();
    let canonical_scratch = std::fs::canonicalize(scratch_path).unwrap();
    assert!(
        canonical_scratch.starts_with(&canonical_wr),
        "scratch worktree must physically reside under canonical work_root: {scratch_path}"
    );
    assert!(
        Path::new(scratch_path).join("README.md").exists(),
        "detached scratch worktree must contain repo files"
    );
    assert!(entries[0]["mux_handle"].is_object());
    let cleanup_cmd = entries[0]["cleanup_cmd"].as_str().unwrap();
    assert!(
        cleanup_cmd.contains("worktree remove") && !cleanup_cmd.contains("--force"),
        "cleanup command must be non-forced to protect dirty experiments: {cleanup_cmd}"
    );
    let focus_cmd = entries[0]["manual_focus_command"].as_str().unwrap();
    let sess_id = entries[0]["mux_handle"]["session_id"].as_str().unwrap();
    let blk_id = entries[0]["mux_handle"]["block_id"].as_str().unwrap();
    assert_eq!(
        focus_cmd,
        format!("rex focus -s '{sess_id}' '{blk_id}'"),
        "manual focus command must include both session_id and block_id"
    );
    // Clean up git worktree cleanly before removing tmp dir!
    let _ = Command::new("git")
        .args([
            "-C",
            repo_dir.to_str().unwrap(),
            "worktree",
            "remove",
            "--force",
            scratch_path,
        ])
        .output();

    // 2b. Verify reserved audit prefixes are rejected on ordinary `POST /api/runs/{id}/comments`!
    let (st, _) = json_req(
        &app,
        "POST",
        &format!("/api/runs/{run_id}/comments"),
        Some(serde_json::json!({ "body": "[steer:interrupt] spoofed" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2c. Verify oversized steer message returns 400 Bad Request instead of silently truncating!
    let huge_msg = "x".repeat(factory_store::FactoryStore::MAX_RUN_COMMENT_CHARS + 50);
    let (st, _) = json_req(
        &app,
        "POST",
        &format!("/api/stages/{att_id}/steer"),
        Some(serde_json::json!({ "mode": "steer", "message": huge_msg })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. #13: UI steer & follow_up & handback notes persist durably into `run_comments`!
    std::fs::create_dir_all(work_root.join("stages").join(&att_id)).unwrap();
    let (st, _) = json_req(
        &app,
        "POST",
        &format!("/api/stages/{att_id}/steer"),
        Some(serde_json::json!({ "mode": "steer", "message": "Use strict TypeScript types" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = json_req(
        &app,
        "POST",
        &format!("/api/stages/{att_id}/steer"),
        Some(serde_json::json!({ "mode": "follow_up", "message": "Then run unit tests" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Put attempt in PausedForTakeover and verify handback note persists!
    {
        let store = state.store.lock().unwrap();
        let mut att = store
            .list_stage_attempts(Some(&run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == att_id)
            .unwrap();
        att.status = StageAttemptStatus::PausedForTakeover;
        store.upsert_stage_attempt(&att).unwrap();
    }
    let (st, _) = json_req(
        &app,
        "POST",
        &format!("/api/stages/{att_id}/handback"),
        Some(serde_json::json!({ "note": "Fixed env var locally, continue" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let comments = state
        .store
        .lock()
        .unwrap()
        .list_run_comments(Some(&run_id))
        .unwrap();
    assert!(
        comments
            .iter()
            .any(|c| c.body == "[steer:interrupt] Use strict TypeScript types")
    );
    assert!(
        comments
            .iter()
            .any(|c| c.body == "[steer:follow_up] Then run unit tests")
    );
    assert!(
        comments
            .iter()
            .any(|c| c.body == "[handback] Fixed env var locally, continue")
    );

    // 4. Physical containment test: symlinked `<work_root>/tmp` MUST be rejected with 409!
    let outside_dir = tmp.join("outside-escape");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let tmp_link = work_root.join("tmp");
    let _ = std::fs::remove_dir_all(&tmp_link);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside_dir, &tmp_link).unwrap();
        let (st, _) = json_req(
            &app,
            "POST",
            &format!("/api/projects/{proj_id}/test-this"),
            Some(serde_json::json!({ "git_ref": head_sha, "launch_rex": false })),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::CONFLICT,
            "symlinked tmp root must be rejected"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
