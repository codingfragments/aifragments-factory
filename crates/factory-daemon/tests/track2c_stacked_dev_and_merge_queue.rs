use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_engine::{
    FEATURE_SDLC_V2_YAML, compile_workflow_with_params, parse_and_validate_workflow_v2,
};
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
struct MockPrEntry {
    head_sha: String,
    base_branch: String,
    branch: String,
    state: ChangePrState,
    checks_green: bool,
    review_status: PrReviewStatus,
    merge_calls: u32,
    retarget_calls: Vec<String>,
}

struct MockStackPlugin {
    prs: Mutex<BTreeMap<u32, MockPrEntry>>,
    bare_origin: std::path::PathBuf,
}

impl MockStackPlugin {
    fn new(bare_origin: std::path::PathBuf) -> Self {
        Self {
            prs: Mutex::new(BTreeMap::new()),
            bare_origin,
        }
    }

    fn set_pr(&self, num: u32, entry: MockPrEntry) {
        self.prs.lock().unwrap().insert(num, entry);
    }

    fn get_pr(&self, num: u32) -> MockPrEntry {
        self.prs.lock().unwrap().get(&num).unwrap().clone()
    }
}

#[async_trait]
impl PrSensorPlugin for MockStackPlugin {
    fn plugin_id(&self) -> &str {
        "mock-stack-pr-plugin"
    }

    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        let map = self.prs.lock().unwrap();
        let entry = map.get(&req.pr_number).cloned().unwrap_or(MockPrEntry {
            head_sha: "0000000".into(),
            base_branch: "main".into(),
            branch: "factory/unknown".into(),
            state: ChangePrState::Open,
            checks_green: true,
            review_status: PrReviewStatus::Approved,
            merge_calls: 0,
            retarget_calls: Vec::new(),
        });
        let events = if entry.state == ChangePrState::Merged {
            vec![ExternalEvent::PrMerged {
                change_id: req.change_id.clone(),
                repo_id: req.repo_id.clone(),
                pr_number: req.pr_number,
                external_event_id: format!("merged:{}:{}", req.pr_number, entry.head_sha),
                merge_commit_sha: entry.head_sha.clone(),
                merged_into_branch: entry.base_branch.clone(),
                merged_by: Some("leika".into()),
                ts_ms: chrono::Utc::now().timestamp_millis(),
            }]
        } else {
            vec![]
        };
        Ok(PrPollResponse {
            events,
            next_cursor_json: "{}".into(),
            live_head_sha: Some(entry.head_sha.clone()),
            live_base_branch: Some(entry.base_branch.clone()),
            live_state: Some(entry.state),
            approved_and_green_for_head_and_base: entry.checks_green
                && matches!(
                    entry.review_status,
                    PrReviewStatus::Approved | PrReviewStatus::None
                ),
            pr_title: Some(format!("PR #{}", req.pr_number)),
            checks_summary: Some(if entry.checks_green {
                PrChecksSummary {
                    passed: 2,
                    failed: 0,
                    pending: 0,
                    total: 2,
                }
            } else {
                PrChecksSummary {
                    passed: 0,
                    failed: 1,
                    pending: 0,
                    total: 1,
                }
            }),
            checks_green: Some(entry.checks_green),
            review_status: Some(entry.review_status),
        })
    }

    async fn retarget_base(&self, req: &PrRetargetBaseRequest) -> PluginResult<()> {
        let mut map = self.prs.lock().unwrap();
        if let Some(entry) = map.get_mut(&req.pr_number) {
            entry.base_branch = req.new_base_branch.clone();
            entry.retarget_calls.push(req.new_base_branch.clone());
        }
        Ok(())
    }

    async fn merge_pr(&self, req: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        let mut map = self.prs.lock().unwrap();
        let entry = map.get_mut(&req.pr_number).unwrap();
        entry.merge_calls += 1;
        // Fast-forward bare origin's base_branch ref to simulate real remote merge
        let branch_ref = format!("refs/heads/{}", entry.base_branch);
        let head_ref = format!("refs/heads/{}", entry.branch);
        let head_sha = git(&self.bare_origin, &["rev-parse", &head_ref]);
        let _ = git(&self.bare_origin, &["update-ref", &branch_ref, &head_sha]);
        entry.state = ChangePrState::Merged;
        Ok(PrMergeResponse {
            merged: true,
            already_merged_externally: false,
            pending: false,
            merge_commit_sha: Some(head_sha.clone()),
            merged_into_branch: Some(entry.base_branch.clone()),
            head_sha: Some(req.expected_head_sha.clone()),
        })
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Factory Test")
        .env("GIT_AUTHOR_EMAIL", "test@factory.local")
        .env("GIT_COMMITTER_NAME", "Factory Test")
        .env("GIT_COMMITTER_EMAIL", "test@factory.local")
        .output()
        .expect("git command");
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo_with_bare_origin(root: &Path) -> (std::path::PathBuf, std::path::PathBuf, String) {
    let bare = root.join("origin.git");
    let local = root.join("repo-main");
    std::fs::create_dir_all(&bare).unwrap();
    std::fs::create_dir_all(&local).unwrap();
    git(&bare, &["init", "--bare", "-b", "main"]);
    git(&local, &["init", "-b", "main"]);
    std::fs::write(local.join("README.md"), "base\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "initial"]);
    git(
        &local,
        &["remote", "add", "origin", bare.to_string_lossy().as_ref()],
    );
    git(&local, &["push", "-u", "origin", "main"]);
    let base_sha = git(&local, &["rev-parse", "HEAD"]);
    (bare, local, base_sha)
}

fn build_test_app(
    tmp: &Path,
    plugin: Option<Arc<dyn PrSensorPlugin>>,
) -> (Arc<AppState>, axum::Router) {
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
        work_root,
        false,
        plugin,
    );
    state.configure_local_config_dir(cfg_dir).unwrap();
    state.ensure_live_defaults().unwrap();
    let router = build_app(state.clone());
    (state, router)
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

#[allow(clippy::too_many_arguments)]
fn seed_stacked_fixture(
    state: &AppState,
    tmp: &Path,
    local_repo: &Path,
    workflow_yaml: String,
    branch_strategy: BranchStrategy,
    pr1_head_sha: &str,
    pr1_branch: &str,
    auto_merge_when_green: bool,
) -> (String, String, String, String, RequirementWorkspace) {
    let now = 1_700_000_000_000i64;
    let store = state.store.lock().unwrap();
    let project_id = "proj-2c".to_string();
    let repo_id = "repo-2c".to_string();
    let req_id = "req-2c".to_string();
    let run_id = "run-2c".to_string();
    let plan_id = "plan-2c".to_string();
    let ch1_id = "chg-2c-1".to_string();
    let ch2_id = "chg-2c-2".to_string();

    let ws = RequirementWorkspace::new(
        local_repo.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: "app".into(),
            path: local_repo.to_string_lossy().into_owned(),
            branch: pr1_branch.to_string(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    store
        .upsert_project(&Project {
            id: project_id.clone(),
            name: "Track 2C Project".into(),
            slug: "track-2c".into(),
            workflow_id: "feature-sdlc-v2".into(),
            memory_root: tmp.join("mem").to_string_lossy().into_owned(),
            trust_project_pi: false,
            trust_project_workflows: false,
            strict_arch_blocking: false,
            default_harness_id: None,
            created_at_ms: now,
            workflow_param_defaults: BTreeMap::new(),
        })
        .unwrap();
    store
        .upsert_repository(&Repository {
            id: repo_id.clone(),
            project_id: project_id.clone(),
            slug: "app".into(),
            git_url: None,
            rel_path: None,
            local_path: local_repo.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "service".into(),
            in_repo_memory_paths: vec![],
            approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
            delivery_mode: RepositoryDeliveryMode::Auto,
        })
        .unwrap();
    store
        .upsert_requirement(&Requirement {
            id: req_id.clone(),
            project_id: project_id.clone(),
            slug: "stacked-change-feature".into(),
            title: "Stacked Change Feature".into(),
            description: "Two stacked changes".into(),
            target_repo_ids: vec![repo_id.clone()],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: RequirementWorkKind::Feature,
            priority: RequirementPriority::Normal,
            labels: Vec::new(),
            preferred_workflow_id: Some("feature-sdlc-v2".into()),
            preferred_workflow_params: BTreeMap::new(),
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: now,
        })
        .unwrap();
    store
        .upsert_run(&Run {
            id: run_id.clone(),
            requirement_id: req_id.clone(),
            workflow_id: "feature-sdlc-v2".into(),
            workflow_yaml,
            workflow_params: BTreeMap::new(),
            pinned_delivery_modes: BTreeMap::from([(repo_id.clone(), DeliveryMode::RemotePr)]),
            auto_merge_when_green,
            harness_id: "pi-plain".into(),
            node_id: NodeId::local(),
            node_group_id: None,
            status: RunStatus::WaitingForExternal,
            current_stage: "pr_review_wait".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: Vec::new(),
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
            summary: "2-change plan".into(),
            plan_yaml: "plan_version: 1\nsummary: two changes\nchanges:\n  - id: change-1\n    title: First Change\n    target_repos: [app]\n  - id: change-2\n    title: Second Change\n    target_repos: [app]\n    depends_on: [change-1]\n".into(),
            delivery_override_json: None,
            created_at_ms: now,
            approved_at_ms: Some(now),
        })
        .unwrap();

    store
        .upsert_change(&Change {
            id: ch1_id.clone(),
            run_id: run_id.clone(),
            plan_id: plan_id.clone(),
            slug: "change-1".into(),
            title: "First Change".into(),
            target_repos: vec![repo_id.clone()],
            depends_on: Vec::new(),
            acceptance_criteria: Vec::new(),
            workspace: ws.clone(),
            branch_strategy,
            status: ChangeStatus::WaitingForExternal,
            current_stage: Some("pr_review_wait".into()),
            review_cycle_count: 0,
            created_at_ms: now,
            updated_at_ms: now,
            merged_at_ms: None,
        })
        .unwrap();
    let att1 = StageAttempt {
        id: "att-wait-1".into(),
        run_id: run_id.clone(),
        change_id: Some(ch1_id.clone()),
        stage_id: "pr_review_wait".into(),
        stage_kind: StageKind::Wait,
        board_column: SemanticBoardColumn::PrAndMerge,
        stage_label: Some("PR Review Wait".into()),
        attempt_no: 1,
        persona_id: None,
        harness_id: None,
        node_id: Some(NodeId::local()),
        status: StageAttemptStatus::WaitingForExternal,
        mux_handle: None,
        last_event_offset: 0,
        verdict: None,
        outcome_transition: None,
        transition_reason: Some("push_pr".into()),
        intervention_reason: None,
        parent_attempt_id: None,
        started_at_ms: now,
        ended_at_ms: None,
    };
    store.upsert_stage_attempt(&att1).unwrap();
    store
        .upsert_external_wait(&ExternalWait {
            id: "wait-1".into(),
            run_id: run_id.clone(),
            attempt_id: att1.id.clone(),
            plugin_id: "mock-stack-pr-plugin".into(),
            sensor_config_json: "{}".into(),
            status: ExternalWaitStatus::Pending,
            created_at_ms: now,
            resolved_at_ms: None,
            consumed_at_ms: None,
        })
        .unwrap();
    store
        .upsert_change_repo_pr(&ChangeRepoPr {
            id: "pr-1".into(),
            run_id: run_id.clone(),
            plan_id: plan_id.clone(),
            change_id: ch1_id.clone(),
            repo_id: repo_id.clone(),
            repo_slug: "app".into(),
            branch: pr1_branch.to_string(),
            base_branch: "main".into(),
            merge_order: 0,
            pr_number: Some(1),
            pr_url: Some("https://github.com/test/app/pull/1".into()),
            pr_title: Some("PR #1".into()),
            checks_summary: Some(PrChecksSummary {
                passed: 2,
                failed: 0,
                pending: 0,
                total: 2,
            }),
            last_polled_at_ms: Some(now),
            last_poll_error: None,
            expected_head_sha: Some(pr1_head_sha.to_string()),
            remote_head_sha: Some(pr1_head_sha.to_string()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: None,
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Approved,
            cursor_json: "{}".into(),
            delivery_mode: DeliveryMode::RemotePr,
            updated_at_ms: now,
        })
        .unwrap();

    store
        .upsert_change(&Change {
            id: ch2_id.clone(),
            run_id: run_id.clone(),
            plan_id: plan_id.clone(),
            slug: "change-2".into(),
            title: "Second Change".into(),
            target_repos: vec![repo_id.clone()],
            depends_on: vec!["change-1".into()],
            acceptance_criteria: Vec::new(),
            workspace: ws.clone(),
            branch_strategy,
            status: ChangeStatus::Queued,
            current_stage: None,
            review_cycle_count: 0,
            created_at_ms: now + 100,
            updated_at_ms: now + 100,
            merged_at_ms: None,
        })
        .unwrap();

    (run_id, plan_id, ch1_id, ch2_id, ws)
}

#[tokio::test]
async fn track2c_promote_run_to_stacked_upgrades_plan_dispatches_change2_and_blocks_on_takeover() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-track2c-promote-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let (bare, local, _base_sha) = init_repo_with_bare_origin(&tmp);

    git(&local, &["checkout", "-b", "factory/change-1"]);
    std::fs::write(local.join("c1.txt"), "change 1\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "change 1"]);
    let pr1_sha = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "-u", "origin", "factory/change-1"]);
    git(&local, &["checkout", "main"]);

    let plugin = Arc::new(MockStackPlugin::new(bare));
    plugin.set_pr(
        1,
        MockPrEntry {
            head_sha: pr1_sha.clone(),
            base_branch: "main".into(),
            branch: "factory/change-1".into(),
            state: ChangePrState::Open,
            checks_green: true,
            review_status: PrReviewStatus::Approved,
            merge_calls: 0,
            retarget_calls: Vec::new(),
        },
    );
    let (state, app) = build_test_app(&tmp, Some(plugin));
    let (run_id, plan_id, _ch1_id, ch2_id, _ws) = seed_stacked_fixture(
        &state,
        &tmp,
        &local,
        FEATURE_SDLC_V2_YAML.to_string(),
        BranchStrategy::RebaseOnMain,
        &pr1_sha,
        "factory/change-1",
        false,
    );

    // 1. Human Takeover MUST block Stack Next Change Now (409 Conflict)!
    {
        let store = state.store.lock().unwrap();
        store
            .update_run_status(
                &run_id,
                RunStatus::PausedForTakeover,
                None,
                1_700_000_000_500,
            )
            .unwrap();
    }
    let (status, _) = send_json(
        &app,
        "POST",
        &format!("/api/runs/{run_id}/stack-next"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    {
        let store = state.store.lock().unwrap();
        store
            .update_run_status(
                &run_id,
                RunStatus::WaitingForExternal,
                None,
                1_700_000_000_600,
            )
            .unwrap();
    }

    // 2. Stack Next Change Now upgrades active Plan to stacked, records audit comment, and dispatches Change 2!
    let (status, body) = send_json(
        &app,
        "POST",
        &format!("/api/runs/{run_id}/stack-next"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "unexpected response: {body}");
    let resp: PromoteRunToStackedResponse = serde_json::from_value(body).unwrap();
    assert!(resp.ok);
    assert_eq!(resp.plan_id, plan_id);
    assert_eq!(resp.promoted_change_ids, vec![ch2_id.clone()]);
    assert_eq!(resp.dispatched_change_id.as_deref(), Some(ch2_id.as_str()));

    let store = state.store.lock().unwrap();
    let plan = store.get_active_plan(&run_id).unwrap().unwrap();
    let ov: serde_json::Value =
        serde_json::from_str(plan.delivery_override_json.as_deref().unwrap()).unwrap();
    assert_eq!(ov["branch_strategy"], "stacked");

    let ch2 = store
        .list_changes(Some(&run_id), Some(&plan_id))
        .unwrap()
        .into_iter()
        .find(|c| c.id == ch2_id)
        .unwrap();
    assert_eq!(ch2.branch_strategy, BranchStrategy::Stacked);
    assert_ne!(ch2.status, ChangeStatus::Queued);

    let comments = store.list_run_comments(Some(&run_id)).unwrap();
    assert!(
        comments
            .iter()
            .any(|c| c.body.contains("Stack Next Change Now")),
        "expected audit comment recording Stack Next Change Now promotion"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn track2c_auto_merge_stack_enforces_opt_in_parent_order_and_pause_guards() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-track2c-automerge-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let (bare, local, _base_sha) = init_repo_with_bare_origin(&tmp);

    git(&local, &["checkout", "-b", "factory/change-1"]);
    std::fs::write(local.join("f1.txt"), "one\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "pr 1"]);
    let pr1_sha = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "-u", "origin", "factory/change-1"]);

    git(&local, &["checkout", "-b", "factory/change-2"]);
    std::fs::write(local.join("f2.txt"), "two\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "pr 2"]);
    let pr2_sha = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "-u", "origin", "factory/change-2"]);
    git(&local, &["checkout", "main"]);

    let plugin = Arc::new(MockStackPlugin::new(bare));
    plugin.set_pr(
        1,
        MockPrEntry {
            head_sha: pr1_sha.clone(),
            base_branch: "main".into(),
            branch: "factory/change-1".into(),
            state: ChangePrState::Approved,
            checks_green: true,
            review_status: PrReviewStatus::Approved,
            merge_calls: 0,
            retarget_calls: Vec::new(),
        },
    );
    plugin.set_pr(
        2,
        MockPrEntry {
            head_sha: pr2_sha.clone(),
            base_branch: "factory/change-1".into(),
            branch: "factory/change-2".into(),
            state: ChangePrState::Approved,
            checks_green: true,
            review_status: PrReviewStatus::Approved,
            merge_calls: 0,
            retarget_calls: Vec::new(),
        },
    );

    let (state, app) = build_test_app(&tmp, Some(plugin.clone()));
    let (run_id, plan_id, ch1_id, ch2_id, _ws) = seed_stacked_fixture(
        &state,
        &tmp,
        &local,
        FEATURE_SDLC_V2_YAML.to_string(),
        BranchStrategy::Stacked,
        &pr1_sha,
        "factory/change-1",
        false,
    );

    // Put Change 2 in WaitingForExternal stacked on PR #1
    {
        let store = state.store.lock().unwrap();
        let mut ch2 = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch2_id)
            .unwrap();
        ch2.status = ChangeStatus::WaitingForExternal;
        ch2.current_stage = Some("pr_review_wait".into());
        store.upsert_change(&ch2).unwrap();
        let att2 = StageAttempt {
            id: "att-wait-2".into(),
            run_id: run_id.clone(),
            change_id: Some(ch2_id.clone()),
            stage_id: "pr_review_wait".into(),
            stage_kind: StageKind::Wait,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("PR Review Wait".into()),
            attempt_no: 1,
            persona_id: None,
            harness_id: None,
            node_id: Some(NodeId::local()),
            status: StageAttemptStatus::WaitingForExternal,
            mux_handle: None,
            last_event_offset: 0,
            verdict: None,
            outcome_transition: None,
            transition_reason: Some("push_pr".into()),
            intervention_reason: None,
            parent_attempt_id: None,
            started_at_ms: 1_700_000_000_200,
            ended_at_ms: None,
        };
        store.upsert_stage_attempt(&att2).unwrap();
        store
            .upsert_external_wait(&ExternalWait {
                id: "wait-2".into(),
                run_id: run_id.clone(),
                attempt_id: att2.id.clone(),
                plugin_id: "mock-stack-pr-plugin".into(),
                sensor_config_json: "{}".into(),
                status: ExternalWaitStatus::Pending,
                created_at_ms: 1_700_000_000_200,
                resolved_at_ms: None,
                consumed_at_ms: None,
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-2".into(),
                run_id: run_id.clone(),
                plan_id: plan_id.clone(),
                change_id: ch2_id.clone(),
                repo_id: "repo-2c".into(),
                repo_slug: "app".into(),
                branch: "factory/change-2".into(),
                base_branch: "factory/change-1".into(),
                merge_order: 1,
                pr_number: Some(2),
                pr_url: Some("https://github.com/test/app/pull/2".into()),
                pr_title: Some("PR #2".into()),
                checks_summary: Some(PrChecksSummary {
                    passed: 2,
                    failed: 0,
                    pending: 0,
                    total: 2,
                }),
                last_polled_at_ms: Some(1_700_000_000_200),
                last_poll_error: None,
                expected_head_sha: Some(pr2_sha.clone()),
                remote_head_sha: Some(pr2_sha.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: Some(ch1_id.clone()),
                branch_point_sha: Some(pr1_sha.clone()),
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Approved,
                cursor_json: "{}".into(),
                delivery_mode: DeliveryMode::RemotePr,
                updated_at_ms: 1_700_000_000_200,
            })
            .unwrap();
    }

    // 1. Default OFF: reconcile_auto_merge_stack_for_run MUST do nothing!
    let merged = state
        .engine
        .reconcile_auto_merge_stack_for_run(&state.store, &run_id, 1_700_000_001_000)
        .await
        .unwrap();
    assert!(!merged);
    assert_eq!(plugin.get_pr(1).merge_calls, 0);

    // 2. Toggle ON via PUT /api/runs/{id}/auto-merge
    let (status, body) = send_json(
        &app,
        "PUT",
        &format!("/api/runs/{run_id}/auto-merge"),
        Some(serde_json::json!({ "enabled": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "unexpected response: {body}");
    let resp: UpdateRunAutoMergeResponse = serde_json::from_value(body).unwrap();
    assert!(resp.ok);
    assert!(resp.run.auto_merge_when_green);

    // 3. Pause guard: Human Takeover MUST pause Auto-Merge immediately!
    {
        let store = state.store.lock().unwrap();
        store
            .update_run_status(
                &run_id,
                RunStatus::PausedForTakeover,
                None,
                1_700_000_001_100,
            )
            .unwrap();
    }
    let merged = state
        .engine
        .reconcile_auto_merge_stack_for_run(&state.store, &run_id, 1_700_000_001_200)
        .await
        .unwrap();
    assert!(!merged);
    assert_eq!(plugin.get_pr(1).merge_calls, 0);

    {
        let store = state.store.lock().unwrap();
        store
            .update_run_status(
                &run_id,
                RunStatus::WaitingForExternal,
                None,
                1_700_000_001_300,
            )
            .unwrap();
    }

    // 4. First Auto-Merge tick merges ONLY parent PR #1 (never PR #2 before PR #1!) and retargets PR #2 onto main!
    let merged = state
        .engine
        .reconcile_auto_merge_stack_for_run(&state.store, &run_id, 1_700_000_002_000)
        .await
        .unwrap();
    assert!(merged);
    assert_eq!(plugin.get_pr(1).merge_calls, 1);
    assert_eq!(plugin.get_pr(2).merge_calls, 0);
    assert_eq!(plugin.get_pr(2).base_branch, "main");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn track2c_eager_restack_and_post_restack_local_test_review_verification() {
    // 1. Verify `autopush-stacked` preset compiles with `restack_timing: Eager` & `verify_after_restack: true`
    let base_wf = parse_and_validate_workflow_v2(FEATURE_SDLC_V2_YAML).unwrap();
    let compiled = compile_workflow_with_params(
        &base_wf,
        &BTreeMap::new(),
        &BTreeMap::new(),
        Some("autopush-stacked"),
        &BTreeMap::new(),
    )
    .unwrap();
    assert_eq!(
        compiled.spec.delivery.branch_strategy,
        BranchStrategy::Stacked
    );
    assert_eq!(
        compiled.spec.delivery.stacked.restack_timing,
        RestackTiming::Eager
    );
    assert!(compiled.spec.delivery.stacked.verify_after_restack);
    assert!(!compiled.spec.delivery.auto_merge_when_green);

    // 2. Build a real stacked git repo: main <- factory/change-1 (PR #1) <- factory/change-2 (PR #2),
    //    then simulate a review-fix commit pushed onto PR #1 while PR #1 is STILL OPEN!
    let tmp = std::env::temp_dir().join(format!(
        "factory-track2c-eager-verify-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let (bare, local, _base_sha) = init_repo_with_bare_origin(&tmp);

    git(&local, &["checkout", "-b", "factory/change-1"]);
    std::fs::write(local.join("lib.rs"), "pub fn helper_v1() {}\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "pr 1 initial"]);
    let pr1_initial_sha = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "-u", "origin", "factory/change-1"]);

    git(&local, &["checkout", "-b", "factory/change-2"]);
    std::fs::write(local.join("child.rs"), "pub fn use_child() {}\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "pr 2 initial"]);
    let pr2_initial_sha = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "-u", "origin", "factory/change-2"]);

    // Parent PR #1 pushes a non-conflicting review fix commit!
    git(&local, &["checkout", "factory/change-1"]);
    std::fs::write(local.join("lib.rs"), "pub fn helper_v2() {}\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "pr 1 review fix"]);
    let pr1_review_fix_sha = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "origin", "factory/change-1"]);
    git(&local, &["checkout", "main"]);

    let plugin = Arc::new(MockStackPlugin::new(bare));
    plugin.set_pr(
        1,
        MockPrEntry {
            head_sha: pr1_review_fix_sha.clone(),
            base_branch: "main".into(),
            branch: "factory/change-1".into(),
            state: ChangePrState::Open,
            checks_green: true,
            review_status: PrReviewStatus::None,
            merge_calls: 0,
            retarget_calls: Vec::new(),
        },
    );
    plugin.set_pr(
        2,
        MockPrEntry {
            head_sha: pr2_initial_sha.clone(),
            base_branch: "factory/change-1".into(),
            branch: "factory/change-2".into(),
            state: ChangePrState::Open,
            checks_green: true,
            review_status: PrReviewStatus::None,
            merge_calls: 0,
            retarget_calls: Vec::new(),
        },
    );

    let (state, _app) = build_test_app(&tmp, Some(plugin));
    let (run_id, plan_id, ch1_id, ch2_id, _ws) = seed_stacked_fixture(
        &state,
        &tmp,
        &local,
        compiled.compiled_yaml.clone(),
        BranchStrategy::Stacked,
        &pr1_review_fix_sha,
        "factory/change-1",
        false,
    );

    // Put Change 2 in WaitingForExternal with RestackState::Pending (as marked eagerly on PR #1 repush!)
    {
        let store = state.store.lock().unwrap();
        let mut ch2 = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch2_id)
            .unwrap();
        ch2.status = ChangeStatus::WaitingForExternal;
        ch2.current_stage = Some("pr_review_wait".into());
        store.upsert_change(&ch2).unwrap();
        let att2 = StageAttempt {
            id: "att-wait-2".into(),
            run_id: run_id.clone(),
            change_id: Some(ch2_id.clone()),
            stage_id: "pr_review_wait".into(),
            stage_kind: StageKind::Wait,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("PR Review Wait".into()),
            attempt_no: 1,
            persona_id: None,
            harness_id: None,
            node_id: Some(NodeId::local()),
            status: StageAttemptStatus::WaitingForExternal,
            mux_handle: None,
            last_event_offset: 0,
            verdict: None,
            outcome_transition: None,
            transition_reason: Some("push_pr".into()),
            intervention_reason: None,
            parent_attempt_id: None,
            started_at_ms: 1_700_000_000_200,
            ended_at_ms: None,
        };
        store.upsert_stage_attempt(&att2).unwrap();
        store
            .upsert_external_wait(&ExternalWait {
                id: "wait-2".into(),
                run_id: run_id.clone(),
                attempt_id: att2.id.clone(),
                plugin_id: "mock-stack-pr-plugin".into(),
                sensor_config_json: "{}".into(),
                status: ExternalWaitStatus::Pending,
                created_at_ms: 1_700_000_000_200,
                resolved_at_ms: None,
                consumed_at_ms: None,
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-2".into(),
                run_id: run_id.clone(),
                plan_id: plan_id.clone(),
                change_id: ch2_id.clone(),
                repo_id: "repo-2c".into(),
                repo_slug: "app".into(),
                branch: "factory/change-2".into(),
                base_branch: "factory/change-1".into(),
                merge_order: 1,
                pr_number: Some(2),
                pr_url: Some("https://github.com/test/app/pull/2".into()),
                pr_title: Some("PR #2".into()),
                checks_summary: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                expected_head_sha: Some(pr2_initial_sha.clone()),
                remote_head_sha: Some(pr2_initial_sha.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: Some(ch1_id.clone()),
                branch_point_sha: Some(pr1_initial_sha),
                restack_state: RestackState::Pending,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                delivery_mode: DeliveryMode::RemotePr,
                updated_at_ms: 1_700_000_000_200,
            })
            .unwrap();
    }

    // 3. Reconcile pending restacks -> PR #2 cleanly rebases onto PR #1's review fix AND
    //    `verify_after_restack: true` automatically retires PR #2's stale wait and queues local `test_review`!
    let recovered = state
        .engine
        .reconcile_pending_restacks_for_run(&state.store, &run_id, 1_700_000_003_000)
        .await
        .unwrap();
    assert!(recovered >= 1);

    let store = state.store.lock().unwrap();
    let pr2_after = store
        .list_change_repo_prs(Some(&ch2_id))
        .unwrap()
        .into_iter()
        .find(|p| p.id == "pr-2")
        .unwrap();
    assert_eq!(pr2_after.restack_state, RestackState::Idle);
    assert_ne!(
        pr2_after.expected_head_sha.as_deref(),
        Some(pr2_initial_sha.as_str()),
        "PR #2 head SHA should advance after clean eager rebase onto PR #1's review fix"
    );

    let attempts = store.list_stage_attempts(Some(&run_id)).unwrap();
    let post_verify = attempts.iter().find(|a| {
        a.change_id.as_deref() == Some(ch2_id.as_str())
            && a.stage_id == "test_review"
            && a.transition_reason.as_deref() == Some("post_restack_verify")
    });
    assert!(
        post_verify.is_some(),
        "verify_after_restack=true MUST automatically launch local test_review after a Git-clean restack; attempts={attempts:?}"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}
