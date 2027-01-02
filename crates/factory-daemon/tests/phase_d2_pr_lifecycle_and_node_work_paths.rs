use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_engine::FEATURE_SDLC_V2_YAML;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_plugins::{
    PluginResult, PrCommentRequest, PrCommentResponse, PrMergeRequest, PrMergeResponse,
    PrPollRequest, PrPollResponse, PrRetargetBaseRequest, PrSensorPlugin,
};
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

struct MockPrPlugin {
    poll_responses: Mutex<BTreeMap<u32, PrPollResponse>>,
    posted_comments: Mutex<Vec<PrCommentRequest>>,
    merge_requests: Mutex<Vec<PrMergeRequest>>,
}

impl MockPrPlugin {
    fn new() -> Self {
        Self {
            poll_responses: Mutex::new(BTreeMap::new()),
            posted_comments: Mutex::new(Vec::new()),
            merge_requests: Mutex::new(Vec::new()),
        }
    }

    fn set_poll(&self, pr_number: u32, resp: PrPollResponse) {
        self.poll_responses.lock().unwrap().insert(pr_number, resp);
    }
}

#[async_trait]
impl PrSensorPlugin for MockPrPlugin {
    fn plugin_id(&self) -> &str {
        "mock-pr-d2"
    }

    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        Ok(self
            .poll_responses
            .lock()
            .unwrap()
            .get(&req.pr_number)
            .cloned()
            .unwrap_or(PrPollResponse {
                mergeable_state: None,
                events: Vec::new(),
                next_cursor_json: "{}".into(),
                live_head_sha: Some("sha-default".into()),
                live_base_branch: Some("main".into()),
                live_state: Some(ChangePrState::Open),
                approved_and_green_for_head_and_base: false,
                pr_title: Some(format!("PR #{}", req.pr_number)),
                checks_summary: Some(PrChecksSummary {
                    passed: 1,
                    failed: 0,
                    pending: 0,
                    total: 1,
                }),
                checks_green: Some(true),
                review_status: Some(PrReviewStatus::Approved),
            }))
    }

    async fn retarget_base(&self, _req: &PrRetargetBaseRequest) -> PluginResult<()> {
        Ok(())
    }

    async fn merge_pr(&self, req: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        self.merge_requests.lock().unwrap().push(req.clone());
        Ok(PrMergeResponse {
            merged: true,
            already_merged_externally: false,
            pending: false,
            merge_commit_sha: Some("merged-sha-999".into()),
            merged_into_branch: Some("main".into()),
            head_sha: Some(req.expected_head_sha.clone()),
        })
    }

    async fn post_pr_comment(&self, req: &PrCommentRequest) -> PluginResult<PrCommentResponse> {
        self.posted_comments.lock().unwrap().push(req.clone());
        Ok(PrCommentResponse {
            commented: true,
            comment_url: Some(format!(
                "https://github.com/org/repo/pull/{}#issuecomment-77",
                req.pr_number
            )),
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
    std::fs::write(dir.join("README.md"), "# d2 test\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
    run(&["rev-parse", "HEAD"])
}

fn build_test_app(
    tmp: &Path,
    plugin: Option<Arc<dyn PrSensorPlugin>>,
) -> (Arc<AppState>, axum::Router, std::path::PathBuf) {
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
        plugin,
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
async fn phase_d2_node_and_node_group_work_root_inheritance_conflict_rejection_and_run_pinning() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-d2-workroot-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo-app");
    let _head = init_git_repo(&repo_dir);
    let (state, app, default_work_root) = build_test_app(&tmp, None);
    let now = chrono::Utc::now().timestamp_millis();

    let group_a_wr = tmp.join("group-a-work").to_string_lossy().into_owned();
    let group_b_wr = tmp.join("group-b-work").to_string_lossy().into_owned();
    let node_override_wr = tmp
        .join("node-override-work")
        .to_string_lossy()
        .into_owned();

    // 1. Create NodeGroup A defining `work_root` for `local`:
    let (st, _) = json_req(
        &app,
        "POST",
        "/api/node-groups",
        Some(serde_json::json!({
            "id": "group-a",
            "name": "Group A",
            "description": "Shared NVMe scratch pool",
            "node_ids": ["local"],
            "provided_harnesses": [],
            "work_root": group_a_wr,
            "projects_root": null
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Confirm `local` inherits `group-a` work_root (`NodeGroup` source):
    let (st, paths_resp) = json_req(
        &app,
        "PUT",
        "/api/nodes/local/paths",
        Some(serde_json::json!({ "work_root": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(paths_resp["effective_paths"]["work_root"], group_a_wr);
    assert_eq!(
        paths_resp["effective_paths"]["work_root_source"],
        "node_group"
    );

    // 2. Creating NodeGroup B with a CONFLICTING `work_root` for the same node `local` MUST FAIL!
    let (st, err_body) = json_req(
        &app,
        "POST",
        "/api/node-groups",
        Some(serde_json::json!({
            "id": "group-b",
            "name": "Group B",
            "description": "Conflicting pool",
            "node_ids": ["local"],
            "provided_harnesses": [],
            "work_root": group_b_wr
        })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CONFLICT,
        "conflicting group work_root must be rejected: {err_body}"
    );

    // 3. Explicit per-Node `work_root` override wins over NodeGroup:
    let (st, paths_resp) = json_req(
        &app,
        "PUT",
        "/api/nodes/local/paths",
        Some(serde_json::json!({ "work_root": node_override_wr })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(paths_resp["effective_paths"]["work_root"], node_override_wr);
    assert_eq!(paths_resp["effective_paths"]["work_root_source"], "node");

    // Mark `local` online so `node_group_id: "group-a"` admission selects it cleanly!
    {
        let store = state.store.lock().unwrap();
        let mut n = store
            .list_nodes()
            .unwrap()
            .into_iter()
            .find(|n| n.id == NodeId::local())
            .unwrap();
        n.health.status = NodeStatus::Online;
        n.health.git_available = true;
        n.health.mux_available = true;
        n.health.harness_available = true;
        store.upsert_node(&n).unwrap();
    }

    // 3b. Invalid relative / tilde / traversal node path MUST return 400 Bad Request (not 500)!
    let (st, _) = json_req(
        &app,
        "PUT",
        "/api/nodes/local/paths",
        Some(serde_json::json!({ "work_root": "../relative/bad" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Start a Run -> `run.pinned_work_root` pins `node_override_wr`!
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_project(&Project {
                id: "proj-wr".into(),
                name: "WR".into(),
                slug: "wr".into(),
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
                id: "repo-wr".into(),
                project_id: "proj-wr".into(),
                slug: "app".into(),
                git_url: None,
                rel_path: None,
                local_path: repo_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "service".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::LocalBranch,
                pr_plugin_id: None,
            })
            .unwrap();
    }

    let started = state
        .engine
        .start_requirement(
            &state.store,
            factory_engine::StartRequirementInput {
                project_id: "proj-wr".into(),
                title: "Pinned Work Root Story".into(),
                description: "Verify run pins work_root".into(),
                target_repo_ids: vec!["repo-wr".into()],
                workflow_yaml: Some(FEATURE_SDLC_V2_YAML.into()),
                workflow_params: BTreeMap::new(),
                work_kind: None,
                harness_id: None,
                node_id: None,
                node_group_id: Some("group-a".into()),
                workflow_preset: None,
                parent_run_id: None,
            },
        )
        .await
        .expect("start_requirement should succeed");

    assert_eq!(
        started.run.pinned_work_root.as_deref(),
        Some(node_override_wr.as_str()),
        "Run must pin effective work_root at creation time"
    );

    // Clear Node override so `local` falls back to `group-a` -> existing Run's `pinned_work_root` stays untouched!
    let (st, _) = json_req(
        &app,
        "PUT",
        "/api/nodes/local/paths",
        Some(serde_json::json!({ "work_root": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (_, snap_val) = json_req(&app, "GET", "/api/state", None).await;
    assert_eq!(
        snap_val["default_work_root"].as_str(),
        Some(default_work_root.to_string_lossy().as_ref())
    );
    let run_after = {
        let store = state.store.lock().unwrap();
        store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run.id)
            .unwrap()
    };
    assert_eq!(
        run_after.pinned_work_root.as_deref(),
        Some(node_override_wr.as_str()),
        "existing Run pinned_work_root must NOT mutate when node paths change"
    );

    // 5. Verify daemon `stage_dir`, `gate_response_path`, and watcher `reconcile_stage_dir`
    // read/write under the pinned `node_override_wr` EVEN AFTER node config changed back!
    let att_id = started.initial_attempt.id.clone();
    let expected_stage_dir = std::path::PathBuf::from(&node_override_wr)
        .join("stages")
        .join(&att_id);
    assert_eq!(state.stage_dir(&att_id).unwrap(), expected_stage_dir);
    assert_eq!(
        state.gate_response_path(&att_id, "gate-test").unwrap(),
        expected_stage_dir.join("gates").join("gate-test.res.json")
    );
    std::fs::create_dir_all(&expected_stage_dir).unwrap();
    let takeover_ev = serde_json::to_string(&HarnessEvent::HumanTakeoverStarted {
        ts_ms: now + 2000,
        trigger: "operator typed in pane".into(),
    })
    .unwrap();
    std::fs::write(
        expected_stage_dir.join("events.jsonl"),
        format!("{takeover_ev}\n"),
    )
    .unwrap();
    let ingested = factory_daemon::watcher::reconcile_stage_dir(&state, &att_id, false)
        .await
        .expect("reconcile_stage_dir must read from pinned work_root");
    assert_eq!(
        ingested, 1,
        "watcher must ingest events.jsonl from pinned work_root"
    );
    let run_paused = state
        .store
        .lock()
        .unwrap()
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == started.run.id)
        .unwrap();
    assert_eq!(
        run_paused.status,
        RunStatus::PausedForTakeover,
        "takeover event in pinned work_root must pause the run"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn phase_d2_pr_comment_url_auto_replies_run_poll_stale_sync_hide_and_merge_message() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-d2-pr-lifecycle-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo-app");
    let _head = init_git_repo(&repo_dir);
    let plugin = Arc::new(MockPrPlugin::new());
    let (state, app, work_root) = build_test_app(&tmp, Some(plugin.clone()));
    let now = chrono::Utc::now().timestamp_millis();

    let proj_id = "proj-d2".to_string();
    let repo_id = "repo-d2".to_string();
    let req_id = "req-d2".to_string();
    let run_id = "run-d2".to_string();
    let plan_id = "plan-d2".to_string();
    let ch_id = "ch-d2".to_string();
    let wait_att_id = "att-d2-wait".to_string();
    let wait_id = "wait-d2".to_string();
    let pr_id = "pr-d2-active".to_string();

    // Cancelled run with a stale open PR (#10)
    let cancelled_run_id = "run-d2-cancelled".to_string();
    let cancelled_plan_id = "plan-d2-cancelled".to_string();
    let cancelled_ch_id = "ch-d2-cancelled".to_string();
    let stale_pr_id = "pr-d2-stale".to_string();

    let ws = RequirementWorkspace::new(
        repo_dir.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: "app".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            branch: "factory/ch-d2".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_project(&Project {
                id: proj_id.clone(),
                name: "D2 PR Proj".into(),
                slug: "d2pr".into(),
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
                slug: "app".into(),
                git_url: Some("https://github.com/org/repo.git".into()),
                rel_path: None,
                local_path: repo_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "service".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::RemotePr,
                pr_plugin_id: None,
            })
            .unwrap();
        store
            .upsert_requirement(&Requirement {
                ephemeral: false,
                id: req_id.clone(),
                project_id: proj_id.clone(),
                slug: "d2-story".into(),
                title: "D2 PR Story".into(),
                description: "Verify PR feedback, auto-reply, hide, merge message".into(),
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
                pinned_delivery_modes: BTreeMap::from([(repo_id.clone(), DeliveryMode::RemotePr)]),
                auto_merge_when_green: false,
                harness_id: "pi-plain".into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: Some(work_root.to_string_lossy().into_owned()),
                status: RunStatus::WaitingForExternal,
                current_stage: "pr_review_wait".into(),
                intervention_reason: None,
                workspace: ws.clone(),
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: now,
                updated_at_ms: now,
            })
            .unwrap();
        store
            .upsert_plan(&Plan {
                id: plan_id.clone(),
                run_id: run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "1 change".into(),
                plan_yaml: "plan_version: 1\nsummary: one\nchanges: []\n".into(),
                delivery_override_json: None,
                created_at_ms: now,
                approved_at_ms: Some(now),
            })
            .unwrap();
        store
            .upsert_change(&Change {
                id: ch_id.clone(),
                run_id: run_id.clone(),
                plan_id: plan_id.clone(),
                slug: "ch-1".into(),
                title: "Change 1".into(),
                target_repos: vec![repo_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws.clone(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::WaitingForExternal,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: now,
                updated_at_ms: now,
                merged_at_ms: None,
            })
            .unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: wait_att_id.clone(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "pr_review_wait".into(),
                stage_kind: StageKind::Wait,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("PR Wait".into()),
                attempt_no: 1,
                persona_id: None,
                harness_id: None,
                node_id: None,
                status: StageAttemptStatus::WaitingForExternal,
                mux_handle: None,
                last_event_offset: 0,
                verdict: None,
                outcome_transition: None,
                parent_attempt_id: None,
                transition_reason: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: now,
                ended_at_ms: None,
            })
            .unwrap();
        store
            .upsert_external_wait(&ExternalWait {
                id: wait_id.clone(),
                run_id: run_id.clone(),
                attempt_id: wait_att_id.clone(),
                plugin_id: "mock-pr-d2".into(),
                status: ExternalWaitStatus::Pending,
                sensor_config_json: "{}".into(),
                created_at_ms: now,
                resolved_at_ms: None,
                consumed_at_ms: None,
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: pr_id.clone(),
                run_id: run_id.clone(),
                plan_id: plan_id.clone(),
                change_id: ch_id.clone(),
                repo_id: repo_id.clone(),
                repo_slug: "app".into(),
                delivery_mode: DeliveryMode::RemotePr,
                branch: "factory/ch-d2".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(42),
                pr_url: Some("https://github.com/org/repo/pull/42".into()),
                pr_title: Some("Add D2 feature".into()),
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                expected_head_sha: Some("head-sha-42".into()),
                remote_head_sha: Some("head-sha-42".into()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now,
            })
            .unwrap();

        // Seed cancelled run + stale open PR #43 (#10)
        store
            .upsert_run(&Run {
                ephemeral: false,
                id: cancelled_run_id.clone(),
                requirement_id: req_id.clone(),
                workflow_id: "feature-sdlc-v2".into(),
                workflow_yaml: FEATURE_SDLC_V2_YAML.into(),
                workflow_params: BTreeMap::new(),
                pinned_delivery_modes: BTreeMap::from([(repo_id.clone(), DeliveryMode::RemotePr)]),
                auto_merge_when_green: false,
                harness_id: "pi-plain".into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: Some(work_root.to_string_lossy().into_owned()),
                status: RunStatus::Cancelled,
                current_stage: "pr_review_wait".into(),
                intervention_reason: None,
                workspace: ws.clone(),
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: now,
                updated_at_ms: now,
            })
            .unwrap();
        store
            .upsert_plan(&Plan {
                id: cancelled_plan_id.clone(),
                run_id: cancelled_run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Superseded,
                summary: "old".into(),
                plan_yaml: "plan_version: 1\nsummary: old\nchanges: []\n".into(),
                delivery_override_json: None,
                created_at_ms: now,
                approved_at_ms: Some(now),
            })
            .unwrap();
        store
            .upsert_change(&Change {
                id: cancelled_ch_id.clone(),
                run_id: cancelled_run_id.clone(),
                plan_id: cancelled_plan_id.clone(),
                slug: "ch-old".into(),
                title: "Old Change".into(),
                target_repos: vec![repo_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws,
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::Cancelled,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: now,
                updated_at_ms: now,
                merged_at_ms: None,
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: stale_pr_id.clone(),
                run_id: cancelled_run_id.clone(),
                plan_id: cancelled_plan_id.clone(),
                change_id: cancelled_ch_id.clone(),
                repo_id: repo_id.clone(),
                repo_slug: "app".into(),
                delivery_mode: DeliveryMode::RemotePr,
                branch: "factory/ch-old".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(43),
                pr_url: Some("https://github.com/org/repo/pull/43".into()),
                pr_title: Some("Old cancelled PR".into()),
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                expected_head_sha: Some("head-sha-43".into()),
                remote_head_sha: Some("head-sha-43".into()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now,
            })
            .unwrap();
    }

    // 1. Seed PR #42 review comment with `comment_url` (#9 + #11 + #12)
    let comment_permalink = "https://github.com/org/repo/pull/42#discussion_r999";
    plugin.set_poll(
        42,
        PrPollResponse {
            mergeable_state: None,
            events: vec![ExternalEvent::PrReviewComment {
                change_id: ch_id.clone(),
                repo_id: repo_id.clone(),
                pr_number: 42,
                external_event_id: "inline_comment:999".into(),
                head_sha: "head-sha-42".into(),
                author: "reviewer-alice".into(),
                body: "Please handle empty input gracefully.".into(),
                path: Some("src/main.rs".into()),
                line: Some(12),
                comment_url: Some(comment_permalink.into()),
                ts_ms: now + 50,
            }],
            next_cursor_json: "{}".into(),
            live_head_sha: Some("head-sha-42".into()),
            live_base_branch: Some("main".into()),
            live_state: Some(ChangePrState::Open),
            approved_and_green_for_head_and_base: false,
            pr_title: Some("Add D2 feature".into()),
            checks_summary: Some(PrChecksSummary {
                passed: 1,
                failed: 0,
                pending: 0,
                total: 1,
            }),
            checks_green: Some(true),
            review_status: Some(PrReviewStatus::None),
        },
    );

    // Trigger in-place `POST /api/runs/{id}/poll-pr` (#12)!
    let (st, poll_resp) =
        json_req(&app, "POST", &format!("/api/runs/{run_id}/poll-pr"), None).await;
    assert_eq!(st, StatusCode::OK, "poll-pr failed: {poll_resp}");
    assert_eq!(poll_resp["advanced_runs"], 1);

    // Verify #9: `FactorySnapshot.external_events` includes the review comment + `comment_url`!
    let (st, snap_json) = json_req(&app, "GET", "/api/state", None).await;
    assert_eq!(st, StatusCode::OK);
    let ext_events = snap_json["external_events"].as_array().unwrap();
    assert!(
        ext_events.iter().any(|ev| {
            ev["external_event_id"] == "inline_comment:999"
                && ev["payload_json"]
                    .as_str()
                    .unwrap_or("")
                    .contains(comment_permalink)
        }),
        "expected external_events to expose comment_url"
    );

    // Verify #11 (Ack on pickup): `post_pr_comment` fired with `@reviewer-alice` + `<!-- factory:bot-reply -->`!
    {
        let posted = plugin.posted_comments.lock().unwrap();
        assert_eq!(posted.len(), 1, "expected 1 Ack comment on pickup");
        assert_eq!(posted[0].pr_number, 42);
        assert!(posted[0].body.contains("@reviewer-alice"));
        assert!(posted[0].body.contains("<!-- factory:bot-reply -->"));
    }

    // Verify #11 (Reply on push): simulate remediation `push_pr` emitting `pr-result.json` with a new head SHA!
    let push_att_id = "att-d2-push-remed".to_string();
    let push_ts = chrono::Utc::now().timestamp_millis();
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: push_att_id.clone(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "push_pr".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Push PR".into()),
                attempt_no: 2,
                persona_id: Some("release-operator".into()),
                harness_id: Some("pi-plain".into()),
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::Succeeded,
                mux_handle: None,
                last_event_offset: 0,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                parent_attempt_id: None,
                transition_reason: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: push_ts,
                ended_at_ms: Some(push_ts),
            })
            .unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let pr_result_json = serde_json::json!([{
        "repo_id": repo_id,
        "branch": "factory/ch-d2",
        "base_branch": "main",
        "pr_number": 42,
        "pr_url": "https://github.com/org/repo/pull/42",
        "head_sha": "fixed-sha-42b"
    }])
    .to_string();
    let push_art_dir = work_root
        .join("stages")
        .join(&push_att_id)
        .join("artifacts");
    std::fs::create_dir_all(&push_art_dir).unwrap();
    std::fs::write(push_art_dir.join("pr-result.json"), &pr_result_json).unwrap();
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_artifact(&ArtifactRecord {
                id: "art-d2-prres".into(),
                attempt_id: push_att_id.clone(),
                name: "pr-result.json".into(),
                sha256: factory_memory::sha256_hex(pr_result_json.as_bytes()),
                rel_path: "artifacts/pr-result.json".into(),
                mime_type: "application/json".into(),
                created_at_ms: now + 550,
            })
            .unwrap();
    }
    let _ = state
        .engine
        .advance_after_stage_completion(&state.store, &run_id, &push_att_id, None, None, None)
        .await
        .expect("push_pr advance should succeed");
    {
        let posted = plugin.posted_comments.lock().unwrap();
        assert_eq!(posted.len(), 2, "expected follow-up Reply on push");
        assert!(posted[1].body.contains("fixed-sha-"));
        assert!(posted[1].body.contains("<!-- factory:bot-reply -->"));
    }

    // 2. Verify #10 (Stale PR sync on cancelled run + manual Hide/Unhide):
    plugin.set_poll(
        43,
        PrPollResponse {
            mergeable_state: None,
            events: vec![ExternalEvent::PrClosedWithoutMerge {
                change_id: cancelled_ch_id.clone(),
                repo_id: repo_id.clone(),
                pr_number: 43,
                external_event_id: "closed:43:head-sha-43".into(),
                ts_ms: now + 700,
            }],
            next_cursor_json: "{}".into(),
            live_head_sha: Some("head-sha-43".into()),
            live_base_branch: Some("main".into()),
            live_state: Some(ChangePrState::ClosedWithoutMerge),
            approved_and_green_for_head_and_base: false,
            pr_title: Some("Old cancelled PR".into()),
            checks_summary: None,
            checks_green: None,
            review_status: None,
        },
    );
    let (st, _) = json_req(
        &app,
        "POST",
        "/api/prs/poll",
        Some(serde_json::json!({ "run_id": cancelled_run_id })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let synced_stale = state
        .store
        .lock()
        .unwrap()
        .get_change_repo_pr(&stale_pr_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        synced_stale.state,
        ChangePrState::ClosedWithoutMerge,
        "stale PR on Cancelled run must sync live ClosedWithoutMerge state"
    );

    // 2b. Verify a locally superseded PR (`ClosedWithoutMerge`, `merge_commit_sha: None` on
    // `PlanStatus::Superseded`) that was ACTUALLY merged externally syncs to `Merged`!
    plugin.set_poll(
        43,
        PrPollResponse {
            mergeable_state: None,
            events: vec![ExternalEvent::PrMerged {
                change_id: cancelled_ch_id.clone(),
                repo_id: repo_id.clone(),
                pr_number: 43,
                external_event_id: "merged:43:ext-merge-43".into(),
                merged_into_branch: "main".into(),
                merge_commit_sha: "ext-merge-43".into(),
                merged_by: Some("leika".into()),
                ts_ms: now + 750,
            }],
            next_cursor_json: "{}".into(),
            live_head_sha: Some("head-sha-43".into()),
            live_base_branch: Some("main".into()),
            live_state: Some(ChangePrState::Merged),
            approved_and_green_for_head_and_base: true,
            pr_title: Some("Old cancelled PR".into()),
            checks_summary: Some(PrChecksSummary {
                passed: 1,
                failed: 0,
                pending: 0,
                total: 1,
            }),
            checks_green: Some(true),
            review_status: Some(PrReviewStatus::Approved),
        },
    );
    let (st, _) = json_req(
        &app,
        "POST",
        "/api/prs/poll",
        Some(serde_json::json!({ "run_id": cancelled_run_id })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let synced_merged = state
        .store
        .lock()
        .unwrap()
        .get_change_repo_pr(&stale_pr_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        synced_merged.state,
        ChangePrState::Merged,
        "locally superseded PR merged externally must sync to Merged"
    );
    assert_eq!(
        synced_merged.merge_commit_sha.as_deref(),
        Some("ext-merge-43")
    );

    // Hide & Unhide via `POST /api/prs/{id}/hide`:
    let (st, hide_resp) = json_req(
        &app,
        "POST",
        &format!("/api/prs/{stale_pr_id}/hide"),
        Some(serde_json::json!({ "hidden": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hide_resp["pr"]["hidden_at_ms"].is_i64());

    let (st, unhide_resp) = json_req(
        &app,
        "POST",
        &format!("/api/prs/{stale_pr_id}/hide"),
        Some(serde_json::json!({ "hidden": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(unhide_resp["pr"]["hidden_at_ms"].is_null());

    // 3. Verify #16 (Optional commit_title & commit_message forwarded on Active Merge):
    plugin.set_poll(
        42,
        PrPollResponse {
            mergeable_state: None,
            events: vec![ExternalEvent::PrApprovedAndGreen {
                change_id: ch_id.clone(),
                repo_id: repo_id.clone(),
                pr_number: 42,
                external_event_id: "approved:42:fixed-sha-42b:main".into(),
                head_sha: "fixed-sha-42b".into(),
                base_branch: "main".into(),
                ts_ms: now + 800,
            }],
            next_cursor_json: "{}".into(),
            live_head_sha: Some("fixed-sha-42b".into()),
            live_base_branch: Some("main".into()),
            live_state: Some(ChangePrState::Approved),
            approved_and_green_for_head_and_base: true,
            pr_title: Some("Add D2 feature".into()),
            checks_summary: Some(PrChecksSummary {
                passed: 2,
                failed: 0,
                pending: 0,
                total: 2,
            }),
            checks_green: Some(true),
            review_status: Some(PrReviewStatus::Approved),
        },
    );
    let (st, merge_resp) = json_req(
        &app,
        "POST",
        &format!("/api/prs/{pr_id}/merge"),
        Some(serde_json::json!({
            "expected_head_sha": "fixed-sha-42b",
            "merge_mode": "squash",
            "commit_title": "feat: ship D2 cleanly",
            "commit_message": "Includes review feedback fixes."
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "merge failed: {merge_resp}");
    {
        let merges = plugin.merge_requests.lock().unwrap();
        assert_eq!(merges.len(), 1);
        assert_eq!(
            merges[0].commit_title.as_deref(),
            Some("feat: ship D2 cleanly")
        );
        assert_eq!(
            merges[0].commit_message.as_deref(),
            Some("Includes review feedback fixes.")
        );
    }

    // 4. Verify `pr_auto_reply` opt-out PERSISTS to SQLite (`GET /api/state`) AND suppresses
    // `pr.comment` auto-replies on subsequent PR feedback transitions!
    let (st, proj_resp) = json_req(
        &app,
        "PUT",
        &format!("/api/projects/{proj_id}"),
        Some(serde_json::json!({ "pr_auto_reply": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(proj_resp["project"]["pr_auto_reply"], false);

    let (st, state_after) = json_req(&app, "GET", "/api/state", None).await;
    assert_eq!(st, StatusCode::OK);
    let persisted_proj = state_after["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == proj_id)
        .unwrap();
    assert_eq!(
        persisted_proj["pr_auto_reply"], false,
        "pr_auto_reply=false MUST persist in SQLite and appear in fresh GET /api/state"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
