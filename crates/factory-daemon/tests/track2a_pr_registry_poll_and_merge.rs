use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_plugins::{
    PluginResult, PrMergeRequest, PrMergeResponse, PrPollRequest, PrPollResponse,
    PrRetargetBaseRequest, PrSensorPlugin,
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

#[derive(Clone)]
struct MockPrState {
    head_sha: String,
    base_branch: String,
    state: ChangePrState,
    title: String,
    checks_green: Option<bool>,
    checks_summary: PrChecksSummary,
    review_status: Option<PrReviewStatus>,
    force_legacy_approved: bool,
    poll_calls: u32,
    fail_next_poll: bool,
    whitespace_merge_sha: bool,
    simulate_external_merge_race: bool,
    recorded_merge_modes: Vec<MergeMode>,
}

struct ProgrammablePrPlugin {
    state: Arc<Mutex<MockPrState>>,
}

#[async_trait]
impl PrSensorPlugin for ProgrammablePrPlugin {
    fn plugin_id(&self) -> &str {
        "github-pr-test"
    }
    fn program_display(&self) -> Option<String> {
        Some("/plugins/factory-plugin-github.mjs".into())
    }
    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        let mut st = self.state.lock().unwrap();
        st.poll_calls += 1;
        if st.fail_next_poll {
            st.fail_next_poll = false;
            return Err(factory_plugins::PluginError::RpcError {
                plugin_id: "github-pr-test".into(),
                code: -32000,
                message: "simulated GitHub API timeout".into(),
            });
        }
        let approved_and_green = st.checks_green == Some(true)
            && matches!(st.review_status, Some(PrReviewStatus::Approved));
        let legacy_agg = st.force_legacy_approved
            || approved_and_green
            || (st.state == ChangePrState::Merged
                && st.checks_green == Some(true)
                && st.review_status == Some(PrReviewStatus::None));
        let events = if st.state == ChangePrState::Merged {
            vec![ExternalEvent::PrMerged {
                change_id: req.change_id.clone(),
                repo_id: req.repo_id.clone(),
                pr_number: req.pr_number,
                external_event_id: format!("merged:{}:{}", req.pr_number, st.head_sha),
                merge_commit_sha: format!("merge-sha-{}", req.pr_number),
                merged_into_branch: st.base_branch.clone(),
                merged_by: Some("leika".into()),
                ts_ms: chrono::Utc::now().timestamp_millis(),
            }]
        } else {
            vec![]
        };
        Ok(PrPollResponse {
            mergeable_state: None,
            events,
            next_cursor_json: format!("{{\"polls\":{}}}", st.poll_calls),
            live_head_sha: Some(st.head_sha.clone()),
            live_base_branch: Some(st.base_branch.clone()),
            live_state: Some(st.state),
            approved_and_green_for_head_and_base: legacy_agg,
            pr_title: Some(st.title.clone()),
            checks_summary: Some(st.checks_summary.clone()),
            checks_green: st.checks_green,
            review_status: st.review_status,
        })
    }
    async fn retarget_base(&self, _req: &PrRetargetBaseRequest) -> PluginResult<()> {
        Ok(())
    }
    async fn merge_pr(&self, req: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        let mut st = self.state.lock().unwrap();
        if st.whitespace_merge_sha {
            st.whitespace_merge_sha = false;
            return Ok(PrMergeResponse {
                merged: true,
                already_merged_externally: false,
                pending: false,
                merge_commit_sha: Some("   ".into()),
                merged_into_branch: Some(st.base_branch.clone()),
                head_sha: Some(req.expected_head_sha.clone()),
            });
        }
        if st.simulate_external_merge_race {
            st.simulate_external_merge_race = false;
            // Remote was merged externally with unverified review_status -> fresh poll MUST fail validation!
            st.state = ChangePrState::Merged;
            st.review_status = Some(PrReviewStatus::Unknown);
            return Ok(PrMergeResponse {
                merged: true,
                already_merged_externally: true,
                pending: false,
                merge_commit_sha: Some("race-merge-sha".into()),
                merged_into_branch: Some(st.base_branch.clone()),
                head_sha: Some(req.expected_head_sha.clone()),
            });
        }
        st.recorded_merge_modes.push(req.merge_mode);
        st.state = ChangePrState::Merged;
        Ok(PrMergeResponse {
            merged: true,
            already_merged_externally: false,
            pending: false,
            merge_commit_sha: Some(format!("merge-sha-{}", req.pr_number)),
            merged_into_branch: Some(st.base_branch.clone()),
            head_sha: Some(req.expected_head_sha.clone()),
        })
    }
}

fn init_git_repo(dir: &Path) {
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
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Test"]);
    std::fs::write(dir.join("README.md"), "# test\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
}

async fn send_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let payload = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(serde_json::to_vec(&b).unwrap())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(payload).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| serde_json::json!({}));
    (status, val)
}

#[tokio::test]
async fn track2a_pr_registry_poll_and_active_merge_enforce_all_invariants() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-track2a-test-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo-api");
    init_git_repo(&repo_dir);
    let cfg_dir = tmp.join("cfg");
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();
    let work_root = cfg_dir.join("work");
    std::fs::create_dir_all(&work_root).unwrap();

    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let now_ms = chrono::Utc::now().timestamp_millis();

    let mock_state = Arc::new(Mutex::new(MockPrState {
        head_sha: "sha-head-101".into(),
        base_branch: "main".into(),
        state: ChangePrState::Open,
        title: "feat: ship Track 2A PR Registry".into(),
        checks_green: Some(true),
        checks_summary: PrChecksSummary {
            passed: 4,
            failed: 0,
            pending: 0,
            total: 4,
        },
        review_status: Some(PrReviewStatus::None), // Solo repo: no required-review rule!
        force_legacy_approved: false,
        poll_calls: 0,
        fail_next_poll: false,
        whitespace_merge_sha: false,
        simulate_external_merge_race: false,
        recorded_merge_modes: vec![],
    }));
    let pr_plugin: Arc<dyn PrSensorPlugin> = Arc::new(ProgrammablePrPlugin {
        state: mock_state.clone(),
    });

    let app_state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root,
        false,
        Some(pr_plugin),
    );
    app_state.configure_local_config_dir(cfg_dir).unwrap();
    app_state.ensure_live_defaults().unwrap();

    let project = Project {
        id: "proj-track2a".into(),
        name: "Track 2A Demo".into(),
        slug: "track2a".into(),
        workflow_id: "feature-sdlc-v2".into(),
        memory_root: tmp.join("mem").to_string_lossy().into_owned(),
        trust_project_pi: false,
        trust_project_workflows: false,
        strict_arch_blocking: false,
        pr_auto_reply: true,
        default_harness_id: None,
        pr_plugin_id: None,
        created_at_ms: now_ms,
        memory_templates: Vec::new(),
        tracker_link: None,
        workflow_param_defaults: Default::default(),
    };
    let repo = Repository {
        id: "repo-api".into(),
        project_id: project.id.clone(),
        slug: "api".into(),
        git_url: None,
        rel_path: None,
        local_path: repo_dir.to_string_lossy().into_owned(),
        default_branch: "main".into(),
        arch_role: "service".into(),
        in_repo_memory_paths: vec![],
        approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
        delivery_mode: Default::default(),
        pr_plugin_id: None,
    };
    let req = Requirement {
        ephemeral: false,
        id: "req-1".into(),
        project_id: project.id.clone(),
        slug: "ship-pr-registry".into(),
        title: "Ship PR Registry & Active Merge".into(),
        description: "End-to-end Track 2A test".into(),
        target_repo_ids: vec![repo.id.clone()],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Active,
        external_ref: None,
        work_kind: RequirementWorkKind::Feature,
        priority: RequirementPriority::High,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: now_ms,
        preferred_workflow_params: Default::default(),
    };
    // Canonical Workflow v2 YAML customized to `merge_mode: rebase` + `branch_strategy: stacked`
    // so we prove Active Merge & engine honor workflow `delivery.merge_mode` (never hardcoding Squash)!
    let wf_yaml = factory_engine::FEATURE_SDLC_V2_YAML
        .replace("merge_mode: squash", "merge_mode: rebase")
        .replace(
            "branch_strategy: rebase_on_main",
            "branch_strategy: stacked",
        );
    assert_eq!(
        factory_engine::parse_and_validate_workflow_v2(&wf_yaml)
            .unwrap()
            .delivery
            .merge_mode,
        MergeMode::Rebase
    );

    let ws = RequirementWorkspace::new(
        repo_dir.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: repo.id.clone(),
            slug: repo.slug.clone(),
            path: repo_dir.to_string_lossy().into_owned(),
            branch: "feat/ch1".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    let run = Run {
        ephemeral: false,
        id: "run-1".into(),
        requirement_id: req.id.clone(),
        workflow_id: "test-track2a-v2".into(),
        workflow_yaml: wf_yaml,
        auto_merge_when_green: false,
        harness_id: "pi-plain".into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::WaitingForExternal,
        current_stage: "pr_review_wait".into(),
        intervention_reason: None,
        workspace: ws.clone(),
        workspace_materialized: true,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
    };
    // Superseded Plan v1 + Active Plan v2
    let plan_old = Plan {
        id: "plan-v1".into(),
        run_id: run.id.clone(),
        version: 1,
        implicit: false,
        status: PlanStatus::Superseded,
        summary: "old plan".into(),
        plan_yaml: "".into(),
        delivery_override_json: None,
        created_at_ms: now_ms - 10_000,
        approved_at_ms: None,
    };
    let plan_active = Plan {
        id: "plan-v2".into(),
        run_id: run.id.clone(),
        version: 2,
        implicit: false,
        status: PlanStatus::Active,
        summary: "active plan".into(),
        plan_yaml: "plan_version: 2\nsummary: active plan\nchanges:\n  - id: ch-1\n    slug: parent-change\n    title: Parent Change\n    target_repos: [api]\n  - id: ch-2\n    slug: child-change\n    title: Stacked Child Change\n    target_repos: [api]\n    depends_on: [ch-1]\n".into(),
        delivery_override_json: None,
        created_at_ms: now_ms,
        approved_at_ms: Some(now_ms),
    };
    let ch_old = Change {
        id: "ch-old".into(),
        run_id: run.id.clone(),
        plan_id: plan_old.id.clone(),
        slug: "old-ch".into(),
        title: "Old superseded change".into(),
        target_repos: vec![repo.id.clone()],
        depends_on: vec![],
        acceptance_criteria: vec![],
        workspace: ws.clone(),
        branch_strategy: BranchStrategy::Stacked,
        status: ChangeStatus::Superseded,
        current_stage: None,
        review_cycle_count: 0,
        created_at_ms: now_ms - 10_000,
        updated_at_ms: now_ms - 10_000,
        merged_at_ms: None,
    };
    let ch1 = Change {
        id: "ch-1".into(),
        run_id: run.id.clone(),
        plan_id: plan_active.id.clone(),
        slug: "parent-change".into(),
        title: "Parent Change".into(),
        target_repos: vec![repo.id.clone()],
        depends_on: vec![],
        acceptance_criteria: vec![],
        workspace: ws.clone(),
        branch_strategy: BranchStrategy::Stacked,
        status: ChangeStatus::WaitingForExternal,
        current_stage: Some("pr_review_wait".into()),
        review_cycle_count: 0,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        merged_at_ms: None,
    };
    let ch2 = Change {
        id: "ch-2".into(),
        run_id: run.id.clone(),
        plan_id: plan_active.id.clone(),
        slug: "child-change".into(),
        title: "Stacked Child Change".into(),
        target_repos: vec![repo.id.clone()],
        depends_on: vec!["ch-1".into()],
        acceptance_criteria: vec![],
        workspace: ws.clone(),
        branch_strategy: BranchStrategy::Stacked,
        status: ChangeStatus::WaitingForExternal,
        current_stage: Some("pr_review_wait".into()),
        review_cycle_count: 0,
        created_at_ms: now_ms + 1,
        updated_at_ms: now_ms + 1,
        merged_at_ms: None,
    };
    // PR rows: superseded PR + parent PR #101 + stacked child PR #102
    let pr_old = ChangeRepoPr {
        id: "pr-old".into(),
        run_id: run.id.clone(),
        plan_id: plan_old.id.clone(),
        change_id: ch_old.id.clone(),
        repo_id: repo.id.clone(),
        repo_slug: repo.slug.clone(),
        branch: "feat/old".into(),
        base_branch: "main".into(),
        merge_order: 1,
        pr_number: Some(99),
        pr_url: Some("https://github.com/org/api/pull/99".into()),
        pr_title: None,
        checks_summary: None,
        mergeable_state: None,
        last_polled_at_ms: None,
        last_poll_error: None,
        expected_head_sha: Some("sha-old".into()),
        remote_head_sha: Some("sha-old".into()),
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: None,
        branch_point_sha: None,
        restack_state: RestackState::Idle,
        merge_commit_sha: None,
        state: ChangePrState::ClosedWithoutMerge,
        cursor_json: "{}".into(),
        hidden_at_ms: None,
        updated_at_ms: now_ms - 10_000,
        delivery_mode: Default::default(),
    };
    let pr1 = ChangeRepoPr {
        id: "pr-101".into(),
        run_id: run.id.clone(),
        plan_id: plan_active.id.clone(),
        change_id: ch1.id.clone(),
        repo_id: repo.id.clone(),
        repo_slug: repo.slug.clone(),
        branch: "feat/ch1".into(),
        base_branch: "main".into(),
        merge_order: 1,
        pr_number: Some(101),
        pr_url: Some("https://github.com/org/api/pull/101".into()),
        pr_title: None,
        checks_summary: None,
        mergeable_state: None,
        last_polled_at_ms: None,
        last_poll_error: None,
        expected_head_sha: Some("sha-head-101".into()),
        remote_head_sha: Some("sha-head-101".into()),
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: None,
        branch_point_sha: None,
        restack_state: RestackState::Idle,
        merge_commit_sha: None,
        state: ChangePrState::Open,
        cursor_json: "{}".into(),
        hidden_at_ms: None,
        updated_at_ms: now_ms,
        delivery_mode: Default::default(),
    };
    let pr2 = ChangeRepoPr {
        id: "pr-102".into(),
        run_id: run.id.clone(),
        plan_id: plan_active.id.clone(),
        change_id: ch2.id.clone(),
        repo_id: repo.id.clone(),
        repo_slug: repo.slug.clone(),
        branch: "feat/ch2".into(),
        base_branch: "feat/ch1".into(),
        merge_order: 2,
        pr_number: Some(102),
        pr_url: Some("https://github.com/org/api/pull/102".into()),
        pr_title: None,
        checks_summary: None,
        mergeable_state: None,
        last_polled_at_ms: None,
        last_poll_error: None,
        expected_head_sha: Some("sha-head-102".into()),
        remote_head_sha: Some("sha-head-102".into()),
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: Some(ch1.id.clone()),
        branch_point_sha: Some("sha-head-101".into()),
        restack_state: RestackState::Idle,
        merge_commit_sha: None,
        state: ChangePrState::Open,
        cursor_json: "{}".into(),
        hidden_at_ms: None,
        updated_at_ms: now_ms + 1,
        delivery_mode: Default::default(),
    };
    let att1 = StageAttempt {
        id: "att-wait-1".into(),
        run_id: run.id.clone(),
        change_id: Some(ch1.id.clone()),
        stage_id: "pr_review_wait".into(),
        stage_kind: StageKind::Wait,
        board_column: SemanticBoardColumn::PrAndMerge,
        stage_label: Some("Waiting on PR #101".into()),
        attempt_no: 1,
        persona_id: None,
        harness_id: None,
        node_id: Some(NodeId::local()),
        status: StageAttemptStatus::WaitingForExternal,
        mux_handle: None,
        last_event_offset: 0,
        verdict: None,
        outcome_transition: None,
        transition_reason: None,
        intervention_reason: None,
        parent_attempt_id: None,
        started_at_ms: now_ms,
        ended_at_ms: None,
    };
    {
        let store = app_state.store.lock().unwrap();
        store.upsert_project(&project).unwrap();
        store.upsert_repository(&repo).unwrap();
        store.upsert_requirement(&req).unwrap();
        store.upsert_run(&run).unwrap();
        store.upsert_plan(&plan_old).unwrap();
        store.upsert_plan(&plan_active).unwrap();
        store.upsert_change(&ch_old).unwrap();
        store.upsert_change(&ch1).unwrap();
        store.upsert_change(&ch2).unwrap();
        store.upsert_change_repo_pr(&pr_old).unwrap();
        store.upsert_change_repo_pr(&pr1).unwrap();
        store.upsert_change_repo_pr(&pr2).unwrap();
        store.upsert_stage_attempt(&att1).unwrap();
        store
            .upsert_external_wait(&ExternalWait {
                id: "wait-1".into(),
                run_id: run.id.clone(),
                attempt_id: att1.id.clone(),
                plugin_id: "github-pr-test".into(),
                sensor_config_json: "{}".into(),
                status: ExternalWaitStatus::Pending,
                created_at_ms: now_ms,
                resolved_at_ms: None,
                consumed_at_ms: None,
            })
            .unwrap();
    }
    let app = build_app(app_state.clone());

    // 1. GET /api/prs excludes superseded plan by default, includes stacked parent linkage!
    let (st, body) = send_json(&app, "GET", "/api/prs", None).await;
    assert_eq!(st, StatusCode::OK);
    let listed: ListPrsResponse = serde_json::from_value(body).unwrap();
    assert!(listed.pr_plugin_active);
    assert_eq!(listed.prs.len(), 2);
    let child_entry = listed.prs.iter().find(|e| e.pr.id == "pr-102").unwrap();
    assert_eq!(child_entry.parent_pr_id.as_deref(), Some("pr-101"));
    assert_eq!(child_entry.parent_pr_number, Some(101));
    assert_eq!(child_entry.default_merge_mode, MergeMode::Rebase);

    let (st, body) = send_json(&app, "GET", "/api/prs?include_superseded=true", None).await;
    assert_eq!(st, StatusCode::OK);
    let listed_all: ListPrsResponse = serde_json::from_value(body).unwrap();
    assert_eq!(listed_all.prs.len(), 3);

    // 2. POST /api/prs/pr-101/poll bypasses 90s backoff twice in a row and persists pr_title + checks_summary!
    let (st, body) = send_json(&app, "POST", "/api/prs/pr-101/poll", None).await;
    assert_eq!(st, StatusCode::OK);
    let polled1: PollPrResponse = serde_json::from_value(body).unwrap();
    assert_eq!(polled1.polled_count, 1);
    assert_eq!(
        polled1.prs[0].pr_title.as_deref(),
        Some("feat: ship Track 2A PR Registry")
    );
    assert_eq!(polled1.prs[0].checks_summary.as_ref().unwrap().passed, 4);
    assert!(polled1.prs[0].last_polled_at_ms.is_some());

    // Second immediate poll STILL executes (bypasses 90s backoff!)
    let (st, _) = send_json(&app, "POST", "/api/prs/pr-101/poll", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mock_state.lock().unwrap().poll_calls, 2);

    // 3. Guardrail: Stacked child PR #102 CANNOT be merged before parent PR #101!
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-102/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-102" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 4. Guardrail: Live remote head SHA drift returns 409 Conflict, refreshes remote_head_sha,
    //    and preserves `cursor_json` untouched (P1 #7)!
    let cursor_before_preflight = app_state
        .store
        .lock()
        .unwrap()
        .get_change_repo_pr("pr-101")
        .unwrap()
        .unwrap()
        .cursor_json;
    mock_state.lock().unwrap().head_sha = "sha-remote-unexpected-push".into();
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    {
        let refreshed = app_state
            .store
            .lock()
            .unwrap()
            .get_change_repo_pr("pr-101")
            .unwrap()
            .unwrap();
        assert_eq!(
            refreshed.remote_head_sha.as_deref(),
            Some("sha-remote-unexpected-push")
        );
        assert_eq!(refreshed.cursor_json, cursor_before_preflight);
    }
    mock_state.lock().unwrap().head_sha = "sha-head-101".into();

    // 4b. Guardrail: Missing persisted `expected_head_sha` fails closed (409 — P1 #5)!
    {
        let s = app_state.store.lock().unwrap();
        let mut no_expected = s.get_change_repo_pr("pr-101").unwrap().unwrap();
        no_expected.expected_head_sha = None;
        s.upsert_change_repo_pr(&no_expected).unwrap();
    }
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    {
        let s = app_state.store.lock().unwrap();
        let mut restore = s.get_change_repo_pr("pr-101").unwrap().unwrap();
        restore.expected_head_sha = Some("sha-head-101".into());
        s.upsert_change_repo_pr(&restore).unwrap();
    }

    // 4c. Guardrail: Invalid external merge of stacked child PR #102 into feature branch `feat/ch1`
    //     on direct Poll Now MUST NOT mark PR #102 Merged (P0 #1)!
    {
        let mut st_guard = mock_state.lock().unwrap();
        st_guard.state = ChangePrState::Merged;
        st_guard.base_branch = "feat/ch1".into();
        st_guard.head_sha = "sha-head-102".into();
    }
    let (st, _) = send_json(&app, "POST", "/api/prs/pr-102/poll", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(
        app_state
            .store
            .lock()
            .unwrap()
            .get_change_repo_pr("pr-102")
            .unwrap()
            .unwrap()
            .state,
        ChangePrState::Merged
    );
    {
        let mut st_guard = mock_state.lock().unwrap();
        st_guard.state = ChangePrState::Open;
        st_guard.base_branch = "main".into();
        st_guard.head_sha = "sha-head-101".into();
    }

    // 4d. Guardrail: Forced poll failure propagates HTTP 500 (never silent 200 ok:true) and records `last_poll_error` (P1 #6)!
    mock_state.lock().unwrap().fail_next_poll = true;
    let (st, _) = send_json(&app, "POST", "/api/prs/pr-101/poll", None).await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        app_state
            .store
            .lock()
            .unwrap()
            .get_change_repo_pr("pr-101")
            .unwrap()
            .unwrap()
            .last_poll_error
            .is_some()
    );

    // 4e. Guardrail: Change back in `Running` (`implement`) rejects Active Merge (409 — P0 #2)!
    {
        let s = app_state.store.lock().unwrap();
        let mut ch_running = s
            .list_changes(Some(&run.id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-1")
            .unwrap();
        ch_running.status = ChangeStatus::Running;
        s.upsert_change(&ch_running).unwrap();
    }
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    {
        let s = app_state.store.lock().unwrap();
        let mut ch_back = s
            .list_changes(Some(&run.id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-1")
            .unwrap();
        ch_back.status = ChangeStatus::WaitingForExternal;
        s.upsert_change(&ch_back).unwrap();
    }

    // 4f. Guardrail: `PrReviewStatus::Unknown` AND missing `review_status: None` with
    //     `checks_green: Some(true)` + legacy `approved_and_green: true` BOTH fail closed (409 — P0 #1a)!
    mock_state.lock().unwrap().review_status = Some(PrReviewStatus::Unknown);
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    {
        let mut st_g = mock_state.lock().unwrap();
        st_g.review_status = None;
        st_g.checks_green = Some(true);
        st_g.force_legacy_approved = true;
    }
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    // Ordered merge path MUST also fail closed with zero `merge_pr` calls on partial normalized evidence
    // even when PR #101's persisted state is already `Approved` (proving `check_active_merge_policy_and_checks`
    // is what blocks it, not `self.state == Open`)!
    {
        let s = app_state.store.lock().unwrap();
        let mut approved_pr = s.get_change_repo_pr("pr-101").unwrap().unwrap();
        approved_pr.state = ChangePrState::Approved;
        s.upsert_change_repo_pr(&approved_pr).unwrap();
    }
    let ordered_res = app_state
        .engine
        .execute_ordered_change_merge(&app_state.store, &run.id, &ch1.id, now_ms)
        .await
        .unwrap();
    assert!(!ordered_res);
    assert!(mock_state.lock().unwrap().recorded_merge_modes.is_empty());
    {
        let s = app_state.store.lock().unwrap();
        let mut open_pr = s.get_change_repo_pr("pr-101").unwrap().unwrap();
        open_pr.state = ChangePrState::Open;
        s.upsert_change_repo_pr(&open_pr).unwrap();
    }
    {
        let mut st_g = mock_state.lock().unwrap();
        st_g.review_status = Some(PrReviewStatus::None);
        st_g.force_legacy_approved = false;
    }

    // 4g. Guardrail: Remote-node ownership mismatch rejects Poll & Merge BEFORE calling plugin (409 — P0 #4)!
    let calls_before_remote = mock_state.lock().unwrap().poll_calls;
    {
        let s = app_state.store.lock().unwrap();
        s.upsert_node(&Node {
            id: NodeId("remote-ssh-1".into()),
            label: "Remote SSH".into(),
            transport_kind: TransportKind::Ssh,
            mux_kind: MuxKind::Rex,
            ssh_host: Some("devbox".into()),
            work_root: "/remote/work".into(),
            projects_root: None,
            max_concurrent_stages: None,
            provided_harnesses: vec![],
            health: NodeHealth {
                status: NodeStatus::Online,
                message: None,
                git_available: true,
                mux_available: true,
                harness_available: true,
                checked_at_ms: now_ms,
            },
        })
        .unwrap();
        let mut r_remote = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run.id)
            .unwrap();
        r_remote.node_id = NodeId("remote-ssh-1".into());
        s.upsert_run(&r_remote).unwrap();
    }
    let (st_p, _) = send_json(&app, "POST", "/api/prs/pr-101/poll", None).await;
    let (st_m, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st_p, StatusCode::CONFLICT);
    assert_eq!(st_m, StatusCode::CONFLICT);
    assert_eq!(mock_state.lock().unwrap().poll_calls, calls_before_remote);
    {
        let s = app_state.store.lock().unwrap();
        let mut r_local = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run.id)
            .unwrap();
        r_local.node_id = NodeId::local();
        s.upsert_run(&r_local).unwrap();
    }

    // 5. Guardrail: Failing CI checks return 409 Conflict!
    mock_state.lock().unwrap().checks_green = Some(false);
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    mock_state.lock().unwrap().checks_green = Some(true);

    // 6. Guardrail: Strict `require_approved` policy rejects `review_status == None` on BOTH
    //    Active Merge AND external-merge detection even when legacy `approved_and_green == true` (P0 #1)!
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/projects/proj-track2a/repositories/repo-api",
        Some(serde_json::json!({ "approval_policy": "require_approved" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    mock_state.lock().unwrap().state = ChangePrState::Merged;
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    mock_state.lock().unwrap().state = ChangePrState::Open;

    // Switch back to default `allow_green_without_review_rule` (solo-repo policy)!
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/projects/proj-track2a/repositories/repo-api",
        Some(serde_json::json!({ "approval_policy": "allow_green_without_review_rule" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 6b. Guardrail: Inconsistent pending wait with `consumed_at_ms = Some(...)` blocks Active Merge
    //     BEFORE invoking remote `merge_pr` (zero merge calls — P0 #3)!
    {
        let s = app_state.store.lock().unwrap();
        s.upsert_external_wait(&ExternalWait {
            id: "wait-1".into(),
            run_id: run.id.clone(),
            attempt_id: att1.id.clone(),
            plugin_id: "github-pr-test".into(),
            sensor_config_json: "{}".into(),
            status: ExternalWaitStatus::Pending,
            created_at_ms: now_ms,
            resolved_at_ms: None,
            consumed_at_ms: Some(now_ms + 1),
        })
        .unwrap();
    }
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(mock_state.lock().unwrap().recorded_merge_modes.is_empty());
    {
        // Insert a fresh unconsumed wait for `att1` so subsequent steps have a valid live wait
        // (`upsert_external_wait` intentionally preserves non-null `consumed_at_ms` via COALESCE!)
        let s = app_state.store.lock().unwrap();
        s.upsert_external_wait(&ExternalWait {
            id: "wait-1-live".into(),
            run_id: run.id.clone(),
            attempt_id: att1.id.clone(),
            plugin_id: "github-pr-test".into(),
            sensor_config_json: "{}".into(),
            status: ExternalWaitStatus::Pending,
            created_at_ms: now_ms + 2,
            resolved_at_ms: None,
            consumed_at_ms: None,
        })
        .unwrap();
    }

    // 6c. Historical consumed `NeedsIntervention` attempt on `ch-1` MUST NOT block Active Merge (P1 #4),
    //     and an unrelated pre-existing sibling control intent MUST remain untouched by targeted wait eval (P1 #5)!
    {
        let s = app_state.store.lock().unwrap();
        let old_int = StageAttempt {
            id: "att-old-intervention".into(),
            run_id: run.id.clone(),
            change_id: Some(ch1.id.clone()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 1,
            persona_id: Some("careful-implementer".into()),
            harness_id: Some("pi-plain".into()),
            node_id: Some(NodeId::local()),
            status: StageAttemptStatus::NeedsIntervention,
            mux_handle: None,
            last_event_offset: 0,
            verdict: None,
            outcome_transition: None,
            transition_reason: None,
            intervention_reason: Some("old recovered issue".into()),
            parent_attempt_id: None,
            started_at_ms: now_ms - 5_000,
            ended_at_ms: Some(now_ms - 4_000),
        };
        s.upsert_stage_attempt(&old_int).unwrap();
        // Seed an unrelated pre-existing sibling control intent to verify P1 #5 isolation!
        s.upsert_task_memory_entry(&TaskMemoryEntry {
            id: "tm-sibling-intent".into(),
            run_id: run.id.clone(),
            change_id: None,
            scope_kind: TaskMemoryScopeKind::Initiative,
            mem_key: "control/pending_action/sibling_unrelated".into(),
            content: r#"{"kind":"cancel_run"}"#.into(),
            content_sha256: "deadbeef".into(),
            revision: 1,
            updated_at_ms: now_ms - 1_000,
        })
        .unwrap();
        assert!(
            !s.is_attempt_current_and_unconsumed(&run.id, &old_int.id)
                .unwrap()
        );
    }

    // 7. Guardrail: PausedForTakeover blocks Active Merge (409)!
    {
        let s = app_state.store.lock().unwrap();
        s.update_run_status(&run.id, RunStatus::PausedForTakeover, None, now_ms + 10)
            .unwrap();
    }
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    {
        let s = app_state.store.lock().unwrap();
        s.update_run_status(&run.id, RunStatus::WaitingForExternal, None, now_ms + 20)
            .unwrap();
    }

    // 7b. Guardrail: Whitespace `merge_commit_sha` AND unverified `already_merged_externally` race
    //     both fail closed without marking PR #101 Merged (409 — P0 #1b)!
    mock_state.lock().unwrap().whitespace_merge_sha = true;
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    mock_state.lock().unwrap().simulate_external_merge_race = true;
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    {
        let mut st_g = mock_state.lock().unwrap();
        st_g.state = ChangePrState::Open;
        st_g.review_status = Some(PrReviewStatus::None);
    }

    // 7c. Seed a pre-existing eligible `Queued` sibling harness attempt on `ch-2` to prove P1 #5
    //     nested scheduling isolation (targeted merge of `ch-1` MUST NOT launch `att-sibling-queued`)!
    {
        let s = app_state.store.lock().unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-sibling-queued".into(),
            run_id: run.id.clone(),
            change_id: Some(ch2.id.clone()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement Sibling".into()),
            attempt_no: 1,
            persona_id: Some("careful-implementer".into()),
            harness_id: Some("pi-plain".into()),
            node_id: Some(NodeId::local()),
            status: StageAttemptStatus::Queued,
            mux_handle: None,
            last_event_offset: 0,
            verdict: None,
            outcome_transition: None,
            transition_reason: None,
            intervention_reason: None,
            parent_attempt_id: None,
            started_at_ms: now_ms - 500,
            ended_at_ms: None,
        })
        .unwrap();
    }

    // 8. Happy path: Solo-repo Active Merge succeeds with workflow's `MergeMode::Rebase`,
    //    marks PR #101 Merged, consumes pending ExternalWait immediately, and marks Change 1 Merged!
    let (st, body) = send_json(
        &app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "merge failed: {body}");
    let merged: MergePrResponse = serde_json::from_value(body).unwrap();
    assert!(merged.ok);
    assert_eq!(merged.pr.state, ChangePrState::Merged);
    assert_eq!(merged.pr.merge_commit_sha.as_deref(), Some("merge-sha-101"));
    assert!(merged.change_merged);
    assert!(merged.run_advanced);
    assert_eq!(
        mock_state.lock().unwrap().recorded_merge_modes,
        vec![MergeMode::Rebase]
    );

    // Verify durable SQLite state: ExternalWait consumed, Change 1 Merged, PR #101 Merged!
    {
        let s = app_state.store.lock().unwrap();
        let wait_after = s
            .list_external_waits(Some(&run.id), false)
            .unwrap()
            .into_iter()
            .find(|w| w.id == "wait-1-live")
            .unwrap();
        assert_eq!(wait_after.status, ExternalWaitStatus::Resolved);
        assert!(wait_after.consumed_at_ms.is_some());
        let ch1_after = s
            .list_changes(Some(&run.id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-1")
            .unwrap();
        assert_eq!(ch1_after.status, ChangeStatus::Merged);
        // P1 #5: Pre-existing unrelated sibling `cancel_run` control intent was NOT executed!
        let run_after = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run.id)
            .unwrap();
        assert_ne!(run_after.status, RunStatus::Cancelled);
        assert!(
            s.list_task_memory_entries(&run.id, None)
                .unwrap()
                .iter()
                .any(|e| e.mem_key == "control/pending_action/sibling_unrelated")
        );
        // P1 #5: Pre-existing queued sibling attempt on `ch-2` remained Queued (never drained by targeted merge)!
        let sib_after = s
            .list_stage_attempts(Some(&run.id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-sibling-queued")
            .unwrap();
        assert_eq!(sib_after.status, StageAttemptStatus::Queued);
        assert!(sib_after.mux_handle.is_none());
    }

    // 9. Demo-mode isolation: daemon in demo_mode rejects live PR poll & merge with 409 (P2 #3)!
    let demo_store = FactoryStore::open_in_memory().unwrap();
    let demo_state = AppState::new_with_pr_plugin(
        demo_store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        tmp.join("demo-work"),
        true,
        Some(Arc::new(ProgrammablePrPlugin {
            state: mock_state.clone(),
        })),
    );
    let demo_app = build_app(demo_state);
    let (st_dp, _) = send_json(&demo_app, "POST", "/api/prs/pr-101/poll", None).await;
    let (st_dm, _) = send_json(
        &demo_app,
        "POST",
        "/api/prs/pr-101/merge",
        Some(serde_json::json!({ "expected_head_sha": "sha-head-101" })),
    )
    .await;
    assert_eq!(st_dp, StatusCode::CONFLICT);
    assert_eq!(st_dm, StatusCode::CONFLICT);
}
