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
    extra_events: Vec<ExternalEvent>,
    emit_approved_and_green_event: bool,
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
            extra_events: Vec::new(),
            emit_approved_and_green_event: false,
        });
        let mut events = if entry.state == ChangePrState::Merged {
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
        if entry.emit_approved_and_green_event && entry.state != ChangePrState::Merged {
            events.push(ExternalEvent::PrApprovedAndGreen {
                change_id: req.change_id.clone(),
                repo_id: req.repo_id.clone(),
                pr_number: req.pr_number,
                external_event_id: format!("approved:{}:{}", req.pr_number, entry.head_sha),
                head_sha: entry.head_sha.clone(),
                base_branch: entry.base_branch.clone(),
                ts_ms: chrono::Utc::now().timestamp_millis(),
            });
        }
        events.extend(entry.extra_events.clone());
        Ok(PrPollResponse {
            mergeable_state: None,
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
    git(&local, &["config", "user.name", "Factory Test"]);
    git(&local, &["config", "user.email", "test@factory.local"]);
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
            pr_auto_reply: true,
            default_harness_id: None,
            pr_plugin_id: None,
            created_at_ms: now,
            memory_templates: Vec::new(),
            tracker_link: None,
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
            pr_plugin_id: None,
        })
        .unwrap();
    store
        .upsert_requirement(&Requirement {
            ephemeral: false,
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
            ephemeral: false,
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
            pinned_work_root: None,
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
            mergeable_state: None,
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
            hidden_at_ms: None,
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
            extra_events: Vec::new(),
            emit_approved_and_green_event: false,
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
            extra_events: Vec::new(),
            emit_approved_and_green_event: false,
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
            extra_events: Vec::new(),
            emit_approved_and_green_event: false,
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
                mergeable_state: None,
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
                hidden_at_ms: None,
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
            extra_events: Vec::new(),
            emit_approved_and_green_event: false,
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
            extra_events: Vec::new(),
            emit_approved_and_green_event: false,
        },
    );

    let (state, app) = build_test_app(&tmp, Some(plugin));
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
                mergeable_state: None,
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
                hidden_at_ms: None,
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

    let (pr2_after, post_verify) = {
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
        let post_verify = attempts
            .iter()
            .find(|a| {
                a.change_id.as_deref() == Some(ch2_id.as_str())
                    && a.stage_id == "test_review"
                    && a.transition_reason.as_deref() == Some("post_restack_verify")
            })
            .unwrap_or_else(|| {
                panic!(
                    "verify_after_restack=true MUST automatically launch local test_review after a Git-clean restack; attempts={attempts:?}"
                )
            })
            .clone();
        assert_eq!(
            post_verify.persona_id.as_deref(),
            Some("test-verifier"),
            "post_restack_verify MUST use delivery.stacked.restack_verifier_persona (`test-verifier`) when configured"
        );
        (pr2_after, post_verify)
    };

    // 4. Verify fallback: when `restack_verifier_persona` is omitted from the pinned workflow,
    //    a fresh `post_restack_verify` falls back to `test_review`'s declared persona (`adversarial-reviewer`).
    git(&local, &["checkout", "factory/change-1"]);
    std::fs::write(local.join("lib.rs"), "pub fn helper_v3() {}\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "pr 1 second fix"]);
    let pr1_second_fix_sha = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "origin", "factory/change-1"]);

    {
        let store = state.store.lock().unwrap();
        let mut run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        let mut parsed_wf = parse_and_validate_workflow_v2(&run.workflow_yaml).unwrap();
        parsed_wf.delivery.stacked.restack_verifier_persona = None;
        run.workflow_yaml = serde_yaml::to_string(&parsed_wf).unwrap();
        store.upsert_run(&run).unwrap();
        let mut done_pv = post_verify.clone();
        done_pv.status = StageAttemptStatus::Succeeded;
        done_pv.verdict = Some(StageVerdict::Pass);
        done_pv.ended_at_ms = Some(1_700_000_003_500);
        store.upsert_stage_attempt(&done_pv).unwrap();
        store
            .clear_post_restack_verify_if_attempt_matches_atomic(
                &run_id,
                &ch2_id,
                &post_verify.id,
                1_700_000_003_600,
            )
            .unwrap();
        let mut ch2_re = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch2_id)
            .unwrap();
        ch2_re.status = ChangeStatus::WaitingForExternal;
        ch2_re.current_stage = Some("pr_review_wait".into());
        store.upsert_change(&ch2_re).unwrap();
        let mut pr1_re = store
            .list_change_repo_prs(Some(&ch1_id))
            .unwrap()
            .into_iter()
            .find(|p| p.id == "pr-1")
            .unwrap();
        pr1_re.expected_head_sha = Some(pr1_second_fix_sha.clone());
        pr1_re.remote_head_sha = Some(pr1_second_fix_sha);
        store.upsert_change_repo_pr(&pr1_re).unwrap();
        let mut pr2_re = pr2_after.clone();
        pr2_re.restack_state = RestackState::Pending;
        store.upsert_change_repo_pr(&pr2_re).unwrap();
    }

    let recovered2 = state
        .engine
        .reconcile_pending_restacks_for_run(&state.store, &run_id, 1_700_000_004_000)
        .await
        .unwrap();
    assert!(recovered2 >= 1);

    {
        let store = state.store.lock().unwrap();
        let attempts_after = store.list_stage_attempts(Some(&run_id)).unwrap();
        let fallback_verify = attempts_after
            .iter()
            .filter(|a| {
                a.change_id.as_deref() == Some(ch2_id.as_str())
                    && a.stage_id == "test_review"
                    && a.transition_reason.as_deref() == Some("post_restack_verify")
            })
            .max_by_key(|a| a.attempt_no)
            .expect("second post_restack_verify attempt must be enqueued");
        assert_ne!(fallback_verify.id, post_verify.id);
        assert_eq!(
            fallback_verify.persona_id.as_deref(),
            Some("adversarial-reviewer"),
            "omitting restack_verifier_persona MUST fall back to test_review's persona"
        );
    }

    // 5. Preflight validation: starting a run with `verify_after_restack: true` and an unknown
    //    `restack_verifier_persona` MUST fail fast at run start.
    let bad_restack_yaml = FEATURE_SDLC_V2_YAML.replace(
        "restack_verifier_persona: test-verifier",
        "restack_verifier_persona: nonexistent-verifier",
    );
    let preflight_err = state
        .engine
        .start_requirement(
            &state.store,
            factory_engine::StartRequirementInput {
                project_id: "proj-2c".into(),
                title: "Bad restack persona".into(),
                description: "Should fail preflight".into(),
                target_repo_ids: vec!["repo-2c".into()],
                work_kind: None,
                workflow_yaml: Some(bad_restack_yaml),
                workflow_preset: Some("autopush-stacked".into()),
                workflow_params: BTreeMap::new(),
                harness_id: None,
                node_id: None,
                node_group_id: None,
                parent_run_id: None,
            },
        )
        .await
        .expect_err(
            "unknown restack_verifier_persona with verify_after_restack=true must fail preflight",
        );
    assert!(
        preflight_err.to_string().contains("nonexistent-verifier"),
        "preflight error must name the missing persona; got {preflight_err}"
    );

    // 6. Enqueue `delivery_override` preflight (P1-1): a valid run started with
    //    `verify_after_restack: false` MUST reject an enqueue `delivery_override` that enables
    //    `verify_after_restack: true` with an unknown `restack_verifier_persona`, leaving the
    //    enqueue gate Pending and actionable; a whitespace-padded valid persona passes preflight.
    let started_enq = state
        .engine
        .start_requirement(
            &state.store,
            factory_engine::StartRequirementInput {
                project_id: "proj-2c".into(),
                title: "Enqueue override preflight".into(),
                description: "Starts with verify_after_restack=false".into(),
                target_repo_ids: vec!["repo-2c".into()],
                work_kind: None,
                workflow_yaml: Some(FEATURE_SDLC_V2_YAML.into()),
                workflow_preset: Some("wait-per-pr".into()),
                workflow_params: BTreeMap::new(),
                harness_id: None,
                node_id: None,
                node_group_id: None,
                parent_run_id: None,
            },
        )
        .await
        .unwrap();
    let enqueue_gate = {
        let store = state.store.lock().unwrap();
        store
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started_enq.run.id && g.gate_type == GateType::HumanStageDecision)
            .expect("enqueue HumanStageDecision gate must be open")
    };

    let mut bad_delivery = base_wf.delivery.clone();
    bad_delivery.branch_strategy = BranchStrategy::Stacked;
    bad_delivery.stacked.verify_after_restack = true;
    bad_delivery.stacked.restack_verifier_persona = Some("nonexistent-enqueue-verifier".into());
    let bad_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/gates/{}/resolve", enqueue_gate.id))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "response": {
                            "transition": "start",
                            "delivery_override": bad_delivery,
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        !bad_resp.status().is_success(),
        "enqueue delivery_override with unknown restack_verifier_persona must be rejected; got {}",
        bad_resp.status()
    );
    {
        let store = state.store.lock().unwrap();
        let still_pending = store
            .list_gates(false)
            .unwrap()
            .into_iter()
            .find(|g| g.id == enqueue_gate.id)
            .unwrap();
        assert_eq!(
            still_pending.status,
            GateStatus::Pending,
            "rejected enqueue delivery_override must leave gate Pending and actionable"
        );
    }

    let mut padded_delivery = base_wf.delivery.clone();
    padded_delivery.branch_strategy = BranchStrategy::Stacked;
    padded_delivery.stacked.verify_after_restack = true;
    padded_delivery.stacked.restack_verifier_persona = Some("  test-verifier  ".into());
    {
        let store = state.store.lock().unwrap();
        factory_engine::FactoryEngine::preflight_validate_human_stage_decision(
            &store,
            &started_enq.run.id,
            &enqueue_gate.id,
            &serde_json::json!({
                "transition": "start",
                "delivery_override": padded_delivery,
            }),
        )
        .expect("whitespace-padded valid restack_verifier_persona must pass preflight");
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn track2c_watcher_auto_merge_blocks_on_new_review_comment_and_owns_approved_and_green() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-track2c-watcher-am-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let (bare, local, _base_sha) = init_repo_with_bare_origin(&tmp);

    git(&local, &["checkout", "-b", "factory/change-1"]);
    std::fs::write(local.join("f1.txt"), "one\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "pr 1"]);
    let pr1_sha = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "-u", "origin", "factory/change-1"]);
    git(&local, &["checkout", "main"]);

    let plugin = Arc::new(MockStackPlugin::new(bare));
    // P0 #1: PR has green CI + Approved status, PLUS a brand-new PrReviewComment event!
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
            extra_events: vec![ExternalEvent::PrReviewComment {
                change_id: "chg-2c-1".into(),
                repo_id: "repo-2c".into(),
                pr_number: 1,
                external_event_id: "comment-9001".into(),
                head_sha: pr1_sha.clone(),
                author: "reviewer".into(),
                body: "Please rename this helper before merging".into(),
                path: Some("f1.txt".into()),
                line: Some(1),
                comment_url: None,
                ts_ms: 1_700_000_000_999,
            }],
            emit_approved_and_green_event: true,
        },
    );

    let (state, _app) = build_test_app(&tmp, Some(plugin.clone()));
    let (run_id, _plan_id, ch1_id, _ch2_id, _ws) = seed_stacked_fixture(
        &state,
        &tmp,
        &local,
        FEATURE_SDLC_V2_YAML.to_string(),
        BranchStrategy::Stacked,
        &pr1_sha,
        "factory/change-1",
        true,
    );

    // 1. Run full watcher reconciliation: new PrReviewComment MUST win over approval & produce ZERO merge calls!
    let _ = factory_daemon::watcher::reconcile_external_waits_and_restacks(&state)
        .await
        .unwrap();
    assert_eq!(
        plugin.get_pr(1).merge_calls,
        0,
        "P0 #1: auto-merge MUST NEVER merge a PR that received a new review comment!"
    );
    {
        let store = state.store.lock().unwrap();
        let attempts = store.list_stage_attempts(Some(&run_id)).unwrap();
        assert!(
            attempts
                .iter()
                .any(|a| a.change_id.as_deref() == Some(ch1_id.as_str())
                    && a.stage_id == "implement"),
            "review comment should route Change 1 back to implement; attempts={attempts:?}"
        );
    }

    // 2. P1 #5: On a clean approved+green PR emitting `PrApprovedAndGreen` with `auto_merge_when_green = true`,
    //    the watcher MUST NOT divert the wait into a `merge` human-confirm gate — it MUST auto-merge PR #1!
    let tmp2 = std::env::temp_dir().join(format!(
        "factory-track2c-watcher-am-green-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let (bare2, local2, _) = init_repo_with_bare_origin(&tmp2);
    git(&local2, &["checkout", "-b", "factory/change-1"]);
    std::fs::write(local2.join("g1.txt"), "green\n").unwrap();
    git(&local2, &["add", "."]);
    git(&local2, &["commit", "-m", "pr 1 green"]);
    let pr1_green_sha = git(&local2, &["rev-parse", "HEAD"]);
    git(&local2, &["push", "-u", "origin", "factory/change-1"]);
    git(&local2, &["checkout", "main"]);

    let plugin2 = Arc::new(MockStackPlugin::new(bare2));
    plugin2.set_pr(
        1,
        MockPrEntry {
            head_sha: pr1_green_sha.clone(),
            base_branch: "main".into(),
            branch: "factory/change-1".into(),
            state: ChangePrState::Approved,
            checks_green: true,
            review_status: PrReviewStatus::Approved,
            merge_calls: 0,
            retarget_calls: Vec::new(),
            extra_events: Vec::new(),
            emit_approved_and_green_event: true,
        },
    );
    let (state2, _app2) = build_test_app(&tmp2, Some(plugin2.clone()));
    let (_run2, _plan2, _ch1_2, _ch2_2, _ws2) = seed_stacked_fixture(
        &state2,
        &tmp2,
        &local2,
        FEATURE_SDLC_V2_YAML.to_string(),
        BranchStrategy::Stacked,
        &pr1_green_sha,
        "factory/change-1",
        true,
    );

    let _ = factory_daemon::watcher::reconcile_external_waits_and_restacks(&state2)
        .await
        .unwrap();
    assert_eq!(
        plugin2.get_pr(1).merge_calls,
        1,
        "P1 #5: watcher with auto_merge_when_green=true MUST auto-merge on PrApprovedAndGreen instead of opening a merge confirm gate!"
    );

    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&tmp2);
}

#[tokio::test]
async fn track2c_auto_merge_never_skips_blocked_queue_head_on_multirepo_change() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-track2c-multirepo-head-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let (bare, local, _) = init_repo_with_bare_origin(&tmp);
    git(&local, &["checkout", "-b", "factory/change-1"]);
    std::fs::write(local.join("a.txt"), "a\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "pr a"]);
    let sha_a = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "-u", "origin", "factory/change-1"]);
    git(&local, &["checkout", "main"]);

    let plugin = Arc::new(MockStackPlugin::new(bare));
    // Repo A (merge_order 0): FAILING CI!
    plugin.set_pr(
        1,
        MockPrEntry {
            head_sha: sha_a.clone(),
            base_branch: "main".into(),
            branch: "factory/change-1".into(),
            state: ChangePrState::ChecksFailed,
            checks_green: false,
            review_status: PrReviewStatus::Approved,
            merge_calls: 0,
            retarget_calls: Vec::new(),
            extra_events: Vec::new(),
            emit_approved_and_green_event: false,
        },
    );
    // Repo B (merge_order 1): GREEN & APPROVED!
    plugin.set_pr(
        2,
        MockPrEntry {
            head_sha: sha_a.clone(),
            base_branch: "main".into(),
            branch: "factory/change-1".into(),
            state: ChangePrState::Approved,
            checks_green: true,
            review_status: PrReviewStatus::Approved,
            merge_calls: 0,
            retarget_calls: Vec::new(),
            extra_events: Vec::new(),
            emit_approved_and_green_event: true,
        },
    );

    let (state, _app) = build_test_app(&tmp, Some(plugin.clone()));
    let (run_id, plan_id, ch1_id, _ch2_id, _ws) = seed_stacked_fixture(
        &state,
        &tmp,
        &local,
        FEATURE_SDLC_V2_YAML.to_string(),
        BranchStrategy::Stacked,
        &sha_a,
        "factory/change-1",
        true,
    );

    {
        let store = state.store.lock().unwrap();
        // Add second repo `repo-2c-b` to the same Change 1 with merge_order = 1, mark PR #1 failing!
        store
            .upsert_repository(&Repository {
                id: "repo-2c-b".into(),
                project_id: "proj-2c".into(),
                slug: "web".into(),
                git_url: None,
                rel_path: None,
                local_path: local.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "frontend".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::Auto,
                pr_plugin_id: None,
            })
            .unwrap();
        let mut pr1 = store.get_change_repo_pr("pr-1").unwrap().unwrap();
        pr1.state = ChangePrState::ChecksFailed;
        pr1.checks_summary = Some(PrChecksSummary {
            passed: 0,
            failed: 1,
            pending: 0,
            total: 1,
        });
        store.upsert_change_repo_pr(&pr1).unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-1b".into(),
                run_id: run_id.clone(),
                plan_id: plan_id.clone(),
                change_id: ch1_id.clone(),
                repo_id: "repo-2c-b".into(),
                repo_slug: "web".into(),
                branch: "factory/change-1".into(),
                base_branch: "main".into(),
                merge_order: 1,
                pr_number: Some(2),
                pr_url: Some("https://github.com/test/web/pull/2".into()),
                pr_title: Some("PR #2 (web)".into()),
                checks_summary: Some(PrChecksSummary {
                    passed: 2,
                    failed: 0,
                    pending: 0,
                    total: 2,
                }),
                mergeable_state: None,
                last_polled_at_ms: Some(1_700_000_000_100),
                last_poll_error: None,
                expected_head_sha: Some(sha_a.clone()),
                remote_head_sha: Some(sha_a.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Approved,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                delivery_mode: DeliveryMode::RemotePr,
                updated_at_ms: 1_700_000_000_100,
            })
            .unwrap();
    }

    // P1 #6: Auto-merge MUST pause on blocked head PR #1 and NEVER skip ahead to merge PR #2!
    let merged = state
        .engine
        .reconcile_auto_merge_stack_for_run(&state.store, &run_id, 1_700_000_005_000)
        .await
        .unwrap();
    assert!(!merged);
    assert_eq!(plugin.get_pr(1).merge_calls, 0);
    assert_eq!(plugin.get_pr(2).merge_calls, 0);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn track2c_post_restack_verify_invariants_explicit_backtrack_scoped_auth_and_repush_checkpoint()
 {
    // 1. P1 #8: Verify `resolve_transition_target_from_key` NEVER overrides explicit `backtrack_implement`
    //    AND enforces `pr_review_wait`'s own `max_cycles` cap!
    let wf = parse_and_validate_workflow_v2(FEATURE_SDLC_V2_YAML).unwrap();
    let target_pass = factory_engine::resolve_transition_target_from_key(
        &wf,
        &[],
        "test_review",
        Some("ch-1"),
        None,
        Some(StageVerdict::Pass),
        Some("post_restack_verify"),
    )
    .unwrap();
    assert_eq!(
        target_pass,
        factory_engine::V2TransitionTarget::Stage("pr_review_wait".into())
    );

    let target_explicit_backtrack = factory_engine::resolve_transition_target_from_key(
        &wf,
        &[],
        "test_review",
        Some("ch-1"),
        Some("backtrack_implement"),
        Some(StageVerdict::Pass),
        Some("post_restack_verify"),
    )
    .unwrap();
    assert_eq!(
        target_explicit_backtrack,
        factory_engine::V2TransitionTarget::Stage("implement".into()),
        "P1 #8: explicit outcome_transition=backtrack_implement MUST NOT be overridden by post_restack_verify shortcut!"
    );

    // Exhaust `pr_review_wait` cap -> shortcut MUST honor `pr_review_wait` cap and escalate!
    let wait_stage = factory_engine::find_stage_v2(&wf, "pr_review_wait", true).unwrap();
    let wait_cap = wait_stage.max_cycles.unwrap_or(5);
    let exhausted_waits: Vec<StageAttempt> = (0..wait_cap)
        .map(|i| StageAttempt {
            id: format!("att-w-{i}"),
            run_id: "run-1".into(),
            change_id: Some("ch-1".into()),
            stage_id: "pr_review_wait".into(),
            stage_kind: StageKind::Wait,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: None,
            attempt_no: i + 1,
            persona_id: None,
            harness_id: None,
            node_id: Some(NodeId::local()),
            status: StageAttemptStatus::Succeeded,
            mux_handle: None,
            last_event_offset: 0,
            verdict: None,
            outcome_transition: None,
            transition_reason: None,
            intervention_reason: None,
            parent_attempt_id: None,
            started_at_ms: 1000,
            ended_at_ms: Some(1001),
        })
        .collect();
    let target_capped = factory_engine::resolve_transition_target_from_key(
        &wf,
        &exhausted_waits,
        "test_review",
        Some("ch-1"),
        None,
        Some(StageVerdict::Pass),
        Some("post_restack_verify"),
    )
    .unwrap();
    assert!(
        matches!(
            target_capped,
            factory_engine::V2TransitionTarget::NeedsIntervention { .. }
        ),
        "P1 #8: post_restack_verify shortcut MUST enforce pr_review_wait cap; got {target_capped:?}"
    );

    // 2. P0 #2, P1 #7, P1 #9 & Scoped-Token Isolation against a live Store + Router!
    let tmp = std::env::temp_dir().join(format!(
        "factory-track2c-invariants-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let (bare, local, _) = init_repo_with_bare_origin(&tmp);
    git(&local, &["checkout", "-b", "factory/change-1"]);
    std::fs::write(local.join("inv.txt"), "v1\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "v1"]);
    let sha1 = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "-u", "origin", "factory/change-1"]);
    git(&local, &["checkout", "main"]);

    let plugin = Arc::new(MockStackPlugin::new(bare));
    plugin.set_pr(
        1,
        MockPrEntry {
            head_sha: sha1.clone(),
            base_branch: "main".into(),
            branch: "factory/change-1".into(),
            state: ChangePrState::Approved,
            checks_green: true,
            review_status: PrReviewStatus::Approved,
            merge_calls: 0,
            retarget_calls: Vec::new(),
            extra_events: Vec::new(),
            emit_approved_and_green_event: false,
        },
    );
    let (state, app) = build_test_app(&tmp, Some(plugin));
    let (run_id, plan_id, ch1_id, ch2_id, ws) = seed_stacked_fixture(
        &state,
        &tmp,
        &local,
        FEATURE_SDLC_V2_YAML.to_string(),
        BranchStrategy::Stacked,
        &sha1,
        "factory/change-1",
        true,
    );

    // 2a. Scoped bearer token MUST receive 403 Forbidden on BOTH new Track 2C mutation endpoints!
    let auth_store = AuthStore::open(tmp.join("auth.db")).unwrap();
    let scoped_secret = auth_store
        .create_token(
            "intake-only",
            &[TokenScope::IntakeWrite, TokenScope::Read],
            1_700_000_000_000,
        )
        .unwrap()
        .plaintext_token;
    *state.auth_store.lock().unwrap() = Some(auth_store);
    for (method, path, body) in [
        ("POST", format!("/api/runs/{run_id}/stack-next"), None),
        (
            "PUT",
            format!("/api/runs/{run_id}/auto-merge"),
            Some(serde_json::json!({ "enabled": false })),
        ),
    ] {
        let mut req_b = Request::builder()
            .method(method)
            .uri(&path)
            .header("authorization", format!("Bearer {scoped_secret}"));
        let payload = if let Some(b) = body {
            req_b = req_b.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&b).unwrap())
        } else {
            Body::empty()
        };
        let resp = app
            .clone()
            .oneshot(req_b.body(payload).unwrap())
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "scoped token MUST be rejected on {method} {path}"
        );
    }

    // 2b. P0 #2 & Pass 2 P0 #1 / P0 #3 / P2 #8:
    //     Durable `control/post_restack_verify` blocks BOTH `active_merge_pr` AND `execute_ordered_change_merge`,
    //     survives crash discovery (`list_runs_with_post_restack_verify`), invalidates stale passes even with a
    //     matching bound attempt_id when any repo head drifts, and clears cleanly when heads match!
    {
        let store = state.store.lock().unwrap();
        let pr1 = store.get_change_repo_pr("pr-1").unwrap().unwrap();
        let (_marked, requeued) = store
            .complete_restack_and_mark_children_pending_atomic(
                &pr1,
                Some(("main", "base-sha")),
                true,
                1_700_000_001_000,
            )
            .unwrap();
        assert!(!requeued);
        assert!(
            store
                .has_pending_post_restack_verify(&run_id, &ch1_id)
                .unwrap()
        );
        assert!(
            store
                .list_runs_with_post_restack_verify()
                .unwrap()
                .contains(&run_id)
        );
    }
    let merge_err = state
        .engine
        .active_merge_pr(&state.store, "pr-1", &sha1, None, 1_700_000_001_500)
        .await
        .unwrap_err();
    assert!(
        merge_err.to_string().contains("post-restack verification"),
        "P0 #2: active_merge_pr MUST block while control/post_restack_verify is pending; got {merge_err}"
    );
    let ord_err = state
        .engine
        .execute_ordered_change_merge(&state.store, &run_id, &ch1_id, 1_700_000_001_510)
        .await
        .unwrap_err();
    assert!(
        ord_err.to_string().contains("post-restack verification"),
        "Pass 2 P0 #1: execute_ordered_change_merge MUST block while control/post_restack_verify is pending; got {ord_err}"
    );

    {
        let store = state.store.lock().unwrap();
        let valid_persona_id = store.list_personas().unwrap()[0].id.clone();
        let bound_att = StageAttempt {
            id: "att-verify-real-1".into(),
            run_id: run_id.clone(),
            change_id: Some(ch1_id.clone()),
            stage_id: "test_review".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Verify,
            stage_label: Some("Post-Restack Test & Review".into()),
            attempt_no: 1,
            persona_id: Some(valid_persona_id),
            harness_id: None,
            node_id: Some(NodeId::local()),
            status: StageAttemptStatus::Queued,
            mux_handle: None,
            last_event_offset: 0,
            verdict: None,
            outcome_transition: None,
            transition_reason: Some("post_restack_verify".into()),
            intervention_reason: None,
            parent_attempt_id: None,
            started_at_ms: 1_700_000_001_550,
            ended_at_ms: None,
        };
        assert!(
            store
                .enqueue_post_restack_verify_attempt_atomic(
                    &run_id,
                    &ch1_id,
                    &bound_att,
                    1_700_000_001_550
                )
                .unwrap()
        );
        // Drift head SHA while THAT SAME bound attempt (`att-verify-real-1`) was running -> MUST NOT clear!
        let mut pr1 = store.get_change_repo_pr("pr-1").unwrap().unwrap();
        pr1.expected_head_sha = Some("newer-sha-999".into());
        store.upsert_change_repo_pr(&pr1).unwrap();
        let cleared = store
            .clear_post_restack_verify_if_attempt_matches_atomic(
                &run_id,
                &ch1_id,
                "att-verify-real-1",
                1_700_000_001_600,
            )
            .unwrap();
        assert!(!cleared);
        assert!(
            store
                .has_pending_post_restack_verify(&run_id, &ch1_id)
                .unwrap()
        );

        // Control case: bind fresh attempt against `newer-sha-999` and clear with matching heads -> clears!
        let mut ch1_back = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch1_id)
            .unwrap();
        ch1_back.status = ChangeStatus::WaitingForExternal;
        store.upsert_change(&ch1_back).unwrap();
        let mut done_att1 = bound_att.clone();
        done_att1.status = StageAttemptStatus::Succeeded;
        done_att1.ended_at_ms = Some(1_700_000_001_610);
        store.upsert_stage_attempt(&done_att1).unwrap();
        let bound_att2 = StageAttempt {
            id: "att-verify-real-2".into(),
            attempt_no: 2,
            ..bound_att
        };
        assert!(
            store
                .enqueue_post_restack_verify_attempt_atomic(
                    &run_id,
                    &ch1_id,
                    &bound_att2,
                    1_700_000_001_620
                )
                .unwrap()
        );
        let cleared_ok = store
            .clear_post_restack_verify_if_attempt_matches_atomic(
                &run_id,
                &ch1_id,
                "att-verify-real-2",
                1_700_000_001_650,
            )
            .unwrap();
        assert!(cleared_ok);
        assert!(
            !store
                .has_pending_post_restack_verify(&run_id, &ch1_id)
                .unwrap()
        );

        // 2c. P1 #7 & Pass 2 P0 #3: Open parent repush AND parent open -> Merged mid-checkpoint
        //     BOTH requeue child PR as `RestackState::Pending`!
        let pr2 = ChangeRepoPr {
            id: "pr-2-requeue".into(),
            run_id: run_id.clone(),
            plan_id: plan_id.clone(),
            change_id: ch2_id.clone(),
            repo_id: "repo-2c".into(),
            repo_slug: "app".into(),
            branch: "factory/change-2".into(),
            base_branch: "factory/change-1".into(),
            merge_order: 1,
            pr_number: Some(2),
            pr_url: None,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            expected_head_sha: Some("child-sha-1".into()),
            remote_head_sha: Some("child-sha-1".into()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: Some(ch1_id.clone()),
            branch_point_sha: Some("old-parent-sha".into()),
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            hidden_at_ms: None,
            delivery_mode: DeliveryMode::RemotePr,
            updated_at_ms: 1_700_000_001_700,
        };
        let (_m, requeued) = store
            .complete_restack_and_mark_children_pending_atomic(
                &pr2,
                Some(("factory/change-1", "old-parent-sha")),
                true,
                1_700_000_001_700,
            )
            .unwrap();
        assert!(
            requeued,
            "P1 #7: parent moving past pinned target base MUST requeue child as RestackState::Pending"
        );
        let saved_pr2 = store.get_change_repo_pr("pr-2-requeue").unwrap().unwrap();
        assert_eq!(saved_pr2.restack_state, RestackState::Pending);

        // Pass 3 P2 #5: Isolate `parent_merged_since_rebase` strictly (keep `pr2.base_branch`
        // equal to `pinned_branch == "factory/change-1"` so `branch_changed` is FALSE and ONLY
        // parent transitioning to `Merged` triggers the requeue!).
        let mut pr1_merged = store.get_change_repo_pr("pr-1").unwrap().unwrap();
        pr1_merged.state = ChangePrState::Merged;
        store.upsert_change_repo_pr(&pr1_merged).unwrap();
        let mut pr2_same_branch = saved_pr2.clone();
        pr2_same_branch.base_branch = "factory/change-1".into();
        pr2_same_branch.restack_state = RestackState::Idle;
        let (_m2, requeued_on_merge) = store
            .complete_restack_and_mark_children_pending_atomic(
                &pr2_same_branch,
                Some(("factory/change-1", "newer-sha-999")),
                true,
                1_700_000_001_750,
            )
            .unwrap();
        assert!(
            requeued_on_merge,
            "Pass 3 P2 #5: parent open -> Merged mid-checkpoint MUST requeue even when child base_branch == pinned_branch"
        );
        let saved_pr2_m = store.get_change_repo_pr("pr-2-requeue").unwrap().unwrap();
        assert_eq!(saved_pr2_m.restack_state, RestackState::Pending);
        assert_eq!(saved_pr2_m.base_branch, "factory/change-1");

        // 2d. P1 #9: `apply_enqueue_workspace_transition_atomic` MUST synchronize `runs.auto_merge_when_green`!
        store
            .apply_enqueue_workspace_transition_atomic(
                &run_id,
                "req-2c",
                "Stacked Change Feature",
                &["repo-2c".into()],
                &ws,
                true,
                None,
                None,
                None,
                Some(false),
                BranchStrategy::Stacked,
                1_700_000_001_800,
            )
            .unwrap();
        let updated_run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        assert!(
            !updated_run.auto_merge_when_green,
            "P1 #9: enqueue delivery override MUST synchronize runs.auto_merge_when_green"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn track2c_pass3_sensor_child_remediation_pauses_head_and_missing_pin_fails_closed() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-track2c-pass3-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let (bare, local, _) = init_repo_with_bare_origin(&tmp);
    git(&local, &["checkout", "-b", "factory/change-1"]);
    std::fs::write(local.join("p3.txt"), "one\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-m", "pr 1"]);
    let sha1 = git(&local, &["rev-parse", "HEAD"]);
    git(&local, &["push", "-u", "origin", "factory/change-1"]);
    git(&local, &["checkout", "main"]);

    let plugin = Arc::new(MockStackPlugin::new(bare));
    plugin.set_pr(
        1,
        MockPrEntry {
            head_sha: sha1.clone(),
            base_branch: "main".into(),
            branch: "factory/change-1".into(),
            state: ChangePrState::Approved,
            checks_green: true,
            review_status: PrReviewStatus::Approved,
            merge_calls: 0,
            retarget_calls: Vec::new(),
            extra_events: Vec::new(),
            emit_approved_and_green_event: true,
        },
    );
    let (state, _app) = build_test_app(&tmp, Some(plugin.clone()));
    let (run_id, plan_id, _ch1_id, ch2_id, _ws) = seed_stacked_fixture(
        &state,
        &tmp,
        &local,
        FEATURE_SDLC_V2_YAML.to_string(),
        BranchStrategy::Stacked,
        &sha1,
        "factory/change-1",
        true,
    );

    // 1. Pass 3 P1 #3: Child Change 2 has an active sensor-triggered `sensor:review_comment`
    //    remediation attempt while Head PR #1 is Approved + Green -> Auto-Merge MUST pause!
    {
        let store = state.store.lock().unwrap();
        let persona_id = store.list_personas().unwrap()[0].id.clone();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-child-remed".into(),
                run_id: run_id.clone(),
                change_id: Some(ch2_id.clone()),
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Implement".into()),
                attempt_no: 2,
                persona_id: Some(persona_id),
                harness_id: None,
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::Running,
                mux_handle: None,
                last_event_offset: 0,
                verdict: None,
                outcome_transition: None,
                transition_reason: Some("sensor:review_comment".into()),
                intervention_reason: None,
                parent_attempt_id: None,
                started_at_ms: 1_700_000_001_000,
                ended_at_ms: None,
            })
            .unwrap();
    }
    let merged = state
        .engine
        .reconcile_auto_merge_stack_for_run(&state.store, &run_id, 1_700_000_002_000)
        .await
        .unwrap();
    assert!(
        !merged,
        "Pass 3 P1 #3: active `sensor:review_comment` remediation on child MUST pause auto-merge on parent"
    );
    assert_eq!(plugin.get_pr(1).merge_calls, 0);

    // 2. Pass 3 P1 #4 & Pass 4 P1 #1: `PushedPendingRetarget` checkpoint with EITHER missing
    //    OR malformed non-empty (`base_sha: "not-an-oid"`) target pin MUST fail closed into
    //    `NeedsIntervention` while preserving the recovery checkpoint!
    {
        let store = state.store.lock().unwrap();
        let mut pr1 = store.get_change_repo_pr("pr-1").unwrap().unwrap();
        pr1.restack_state = RestackState::PushedPendingRetarget;
        pr1.branch_point_sha = Some("stale-old-bp".into());
        store
            .persist_restack_checkpoint_atomic(&pr1, "main", "not-an-oid", 1_700_000_002_900)
            .unwrap();
    }
    let rec_err = factory_engine::restack_change_repo_pr(
        &state.store,
        state.transport.as_ref(),
        plugin.as_ref(),
        &run_id,
        "chg-2c-1",
        "repo-2c",
        "main",
        "origin/main",
        None,
        1_700_000_003_000,
    )
    .await
    .unwrap_err();
    assert!(
        rec_err.to_string().contains("NeedsIntervention"),
        "Pass 4 P1 #1: malformed non-empty target pin on PushedPendingRetarget MUST escalate to NeedsIntervention; got {rec_err}"
    );
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::NeedsIntervention);
        let pr1_after = store.get_change_repo_pr("pr-1").unwrap().unwrap();
        assert_eq!(
            pr1_after.restack_state,
            RestackState::PushedPendingRetarget,
            "recovery checkpoint MUST be preserved on NeedsIntervention escalation"
        );
    }

    // 2b. Pass 4 P1 #2 & Pass 5 P1 #2: Custom workflow with `verify_after_restack: true` and NO
    //     `test_review` harness stage MUST be rejected cleanly by the new validation rule (while
    //     the EXACT SAME fixture with `verify_after_restack: false` validates Ok!), AND an existing
    //     Run with an invalid pinned workflow + pending `control/post_restack_verify` MUST escalate
    //     to `NeedsIntervention` at runtime instead of stalling silently!
    let custom_wf_template = |verify_flag: bool| {
        format!(
            r#"
id: custom-no-test-review
version: 2
workflow_family: custom-test
summary: custom workflow without test_review
delivery:
  branch_strategy: stacked
  stacked:
    verify_after_restack: {verify_flag}
stages:
  - id: implement
    kind: harness
    persona: developer
    max_retries: 2
    transitions:
      pass: $completed
"#
        )
    };
    assert!(
        parse_and_validate_workflow_v2(&custom_wf_template(false)).is_ok(),
        "control fixture with verify_after_restack: false MUST validate cleanly"
    );
    let bad_wf_yaml = custom_wf_template(true);
    let bad_wf_err = parse_and_validate_workflow_v2(&bad_wf_yaml)
        .unwrap_err()
        .to_string();
    assert!(
        bad_wf_err.contains("verify_after_restack") && bad_wf_err.contains("test_review"),
        "Pass 5 P1 #2: error MUST specifically name verify_after_restack & test_review; got {bad_wf_err}"
    );
    // Runtime invalid pinned workflow escalation check:
    {
        let store = state.store.lock().unwrap();
        let mut r = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        r.workflow_yaml = bad_wf_yaml.clone();
        r.status = RunStatus::WaitingForExternal;
        store.upsert_run(&r).unwrap();
        let mut pr1 = store.get_change_repo_pr("pr-1").unwrap().unwrap();
        pr1.restack_state = RestackState::Idle;
        store.upsert_change_repo_pr(&pr1).unwrap();
        let mut ch1 = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == "chg-2c-1")
            .unwrap();
        ch1.status = ChangeStatus::WaitingForExternal;
        store.upsert_change(&ch1).unwrap();
        store
            .upsert_task_memory_entry(&TaskMemoryEntry {
                id: "tm-prv-inv-wf".into(),
                run_id: run_id.clone(),
                change_id: Some("chg-2c-1".into()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: "control/post_restack_verify".into(),
                content: serde_json::json!({
                    "attempt_id": null,
                    "expected_heads": { "repo-2c": sha1 }
                })
                .to_string(),
                content_sha256: "prv-inv-wf".into(),
                revision: 1,
                updated_at_ms: 1_700_000_003_500,
            })
            .unwrap();
    }
    let _ = state
        .engine
        .reconcile_post_restack_verifications_for_run(&state.store, &run_id, 1_700_000_003_600)
        .await
        .unwrap();
    {
        let store = state.store.lock().unwrap();
        let r = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        assert_eq!(
            r.status,
            RunStatus::NeedsIntervention,
            "Pass 5 P1 #1: invalid pinned workflow with pending post_restack_verify MUST escalate to NeedsIntervention"
        );
        assert!(
            store
                .has_pending_post_restack_verify(&run_id, "chg-2c-1")
                .unwrap(),
            "verification obligation MUST be preserved on escalation"
        );
        // Restore valid workflow YAML for subsequent assertions in this test
        let mut r_restore = r;
        r_restore.workflow_yaml = FEATURE_SDLC_V2_YAML.to_string();
        store.upsert_run(&r_restore).unwrap();
        let _ = store.delete_task_memory_entry_by_key(
            &run_id,
            Some("chg-2c-1"),
            "control/post_restack_verify",
        );
    }

    // Pass 6 P1: Empty/whitespace-only pinned workflow during restack completion MUST ALSO
    // fail closed into `NeedsIntervention` while preserving the `PushedPendingRetarget` checkpoint!
    {
        let store = state.store.lock().unwrap();
        let mut r = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        r.workflow_yaml = "   \n  ".into();
        r.status = RunStatus::WaitingForExternal;
        store.upsert_run(&r).unwrap();
        let mut ch1_w = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == "chg-2c-1")
            .unwrap();
        ch1_w.status = ChangeStatus::WaitingForExternal;
        store.upsert_change(&ch1_w).unwrap();
        let mut pr1 = store.get_change_repo_pr("pr-1").unwrap().unwrap();
        pr1.restack_state = RestackState::PushedPendingRetarget;
        store
            .persist_restack_checkpoint_atomic(&pr1, "main", &sha1, 1_700_000_003_700)
            .unwrap();
    }
    let empty_wf_err = factory_engine::restack_change_repo_pr(
        &state.store,
        state.transport.as_ref(),
        plugin.as_ref(),
        &run_id,
        "chg-2c-1",
        "repo-2c",
        "main",
        "origin/main",
        None,
        1_700_000_003_750,
    )
    .await
    .unwrap_err();
    assert!(
        !empty_wf_err.to_string().is_empty(),
        "empty workflow_yaml on restack completion MUST return Err"
    );
    {
        let store = state.store.lock().unwrap();
        let r = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        assert_eq!(r.status, RunStatus::NeedsIntervention);
        assert_eq!(
            store
                .get_change_repo_pr("pr-1")
                .unwrap()
                .unwrap()
                .restack_state,
            RestackState::PushedPendingRetarget,
            "checkpoint MUST be preserved when restack completion fails on empty workflow_yaml"
        );
        let mut r_restore = r;
        r_restore.workflow_yaml = FEATURE_SDLC_V2_YAML.to_string();
        store.upsert_run(&r_restore).unwrap();
    }

    // 2c. Pass 4 P0: Sibling-conflict detect-only rollback when `main` is initially checked out
    //     MUST restore `factory/change-2` to its exact pre-rebase OID (NEVER resetting it to `main`!)
    //     AND restore the `main` checkout!
    {
        let tmp_rb = std::env::temp_dir().join(format!(
            "factory-track2c-pass4-rb-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let (bare_rb, local_rb, main_sha_rb) = init_repo_with_bare_origin(&tmp_rb);
        git(&local_rb, &["checkout", "-b", "factory/parent-rb"]);
        std::fs::write(local_rb.join("p.txt"), "parent-v1\n").unwrap();
        git(&local_rb, &["add", "."]);
        git(&local_rb, &["commit", "-m", "parent v1"]);
        let p_v1 = git(&local_rb, &["rev-parse", "HEAD"]);
        git(&local_rb, &["push", "-u", "origin", "factory/parent-rb"]);

        git(&local_rb, &["checkout", "-b", "factory/child-rb"]);
        std::fs::write(local_rb.join("c.txt"), "child-work\n").unwrap();
        git(&local_rb, &["add", "."]);
        git(&local_rb, &["commit", "-m", "child commit"]);
        let child_pre_rebase_sha = git(&local_rb, &["rev-parse", "HEAD"]);
        git(&local_rb, &["push", "-u", "origin", "factory/child-rb"]);

        // Parent pushes non-conflicting commit; worktree has `main` checked out!
        git(&local_rb, &["checkout", "factory/parent-rb"]);
        std::fs::write(local_rb.join("p.txt"), "parent-v2\n").unwrap();
        git(&local_rb, &["add", "."]);
        git(&local_rb, &["commit", "-m", "parent v2"]);
        let p_v2 = git(&local_rb, &["rev-parse", "HEAD"]);
        git(&local_rb, &["push", "origin", "factory/parent-rb"]);
        git(&local_rb, &["checkout", "main"]);
        assert_eq!(git(&local_rb, &["rev-parse", "HEAD"]), main_sha_rb);

        let plugin_rb = Arc::new(MockStackPlugin::new(bare_rb));
        plugin_rb.set_pr(
            2,
            MockPrEntry {
                head_sha: child_pre_rebase_sha.clone(),
                base_branch: "factory/parent-rb".into(),
                branch: "factory/child-rb".into(),
                state: ChangePrState::Open,
                checks_green: true,
                review_status: PrReviewStatus::None,
                merge_calls: 0,
                retarget_calls: Vec::new(),
                extra_events: Vec::new(),
                emit_approved_and_green_event: false,
            },
        );
        let (state_rb, _) = build_test_app(&tmp_rb, Some(plugin_rb.clone()));
        let (run_rb, plan_rb, ch1_rb, _ch2_rb, _ws_rb) = seed_stacked_fixture(
            &state_rb,
            &tmp_rb,
            &local_rb,
            FEATURE_SDLC_V2_YAML.to_string(),
            BranchStrategy::Stacked,
            &child_pre_rebase_sha,
            "factory/child-rb",
            false,
        );
        // Set up sibling repo `repo-sib` in Conflict + sibling conflict_resolve attempt so
        // `repo-2c` enters strictly under `SiblingConflictDetectOnly`!
        {
            let s = state_rb.store.lock().unwrap();
            let persona_id = s.list_personas().unwrap()[0].id.clone();
            let mut pr_child = s.get_change_repo_pr("pr-1").unwrap().unwrap();
            pr_child.pr_number = Some(2);
            pr_child.base_branch = "factory/parent-rb".into();
            pr_child.branch_point_sha = Some(p_v1.clone());
            pr_child.restack_state = RestackState::Pending;
            s.upsert_change_repo_pr(&pr_child).unwrap();
            s.upsert_repository(&Repository {
                id: "repo-sib".into(),
                project_id: "proj-2c".into(),
                slug: "sib".into(),
                git_url: None,
                rel_path: None,
                local_path: local_rb.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "lib".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::Auto,
                pr_plugin_id: None,
            })
            .unwrap();
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-sib-conflict".into(),
                run_id: run_rb.clone(),
                plan_id: plan_rb.clone(),
                change_id: ch1_rb.clone(),
                repo_id: "repo-sib".into(),
                repo_slug: "sib".into(),
                branch: "factory/sib".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(9),
                pr_url: None,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                expected_head_sha: Some(child_pre_rebase_sha.clone()),
                remote_head_sha: Some(child_pre_rebase_sha.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Conflict,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                delivery_mode: DeliveryMode::RemotePr,
                updated_at_ms: 1_700_000_000_500,
            })
            .unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-sib-cr".into(),
                run_id: run_rb.clone(),
                change_id: Some(ch1_rb.clone()),
                stage_id: "conflict_resolve".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Resolve Conflict".into()),
                attempt_no: 1,
                persona_id: Some(persona_id),
                harness_id: None,
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::Running,
                mux_handle: None,
                last_event_offset: 0,
                verdict: None,
                outcome_transition: None,
                transition_reason: Some("restack_conflict:repo-sib".into()),
                intervention_reason: None,
                parent_attempt_id: None,
                started_at_ms: 1_700_000_000_600,
                ended_at_ms: None,
            })
            .unwrap();
        }
        let outcome = factory_engine::restack_change_repo_pr(
            &state_rb.store,
            state_rb.transport.as_ref(),
            plugin_rb.as_ref(),
            &run_rb,
            &ch1_rb,
            "repo-2c",
            "factory/parent-rb",
            &p_v2,
            None,
            1_700_000_000_700,
        )
        .await
        .unwrap();
        assert_eq!(outcome, factory_engine::RestackOutcome::DeferredForTakeover);
        assert_eq!(
            git(&local_rb, &["rev-parse", "refs/heads/factory/child-rb"]),
            child_pre_rebase_sha,
            "Pass 4 P0: child branch MUST be restored to its exact pre-rebase OID (NEVER reset to main!)"
        );
        assert_eq!(
            git(&local_rb, &["symbolic-ref", "--short", "HEAD"]),
            "main",
            "Pass 4 P0: original checked-out branch (`main`) MUST be preserved!"
        );
        let _ = std::fs::remove_dir_all(&tmp_rb);
    }

    // 3. Pass 3 P0 #1: On an all-remote two-repo Change (A & B), an A-only `push_pr`
    //    `pr-result.json` MUST NOT erase sibling B's `control/post_restack_verify` obligation!
    {
        let store = state.store.lock().unwrap();
        let persona_id = store.list_personas().unwrap()[0].id.clone();
        store
            .update_run_status(&run_id, RunStatus::Running, None, 1_700_000_004_000)
            .unwrap();
        store
            .upsert_repository(&Repository {
                id: "repo-2c-b".into(),
                project_id: "proj-2c".into(),
                slug: "web".into(),
                git_url: None,
                rel_path: None,
                local_path: local.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "frontend".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::Auto,
                pr_plugin_id: None,
            })
            .unwrap();
        let mut ch1 = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == "chg-2c-1")
            .unwrap();
        ch1.status = ChangeStatus::Running;
        ch1.target_repos = vec!["repo-2c".into(), "repo-2c-b".into()];
        store.upsert_change(&ch1).unwrap();
        let mut pr1 = store.get_change_repo_pr("pr-1").unwrap().unwrap();
        pr1.restack_state = RestackState::Idle;
        store.upsert_change_repo_pr(&pr1).unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-1-b".into(),
                run_id: run_id.clone(),
                plan_id: plan_id.clone(),
                change_id: "chg-2c-1".into(),
                repo_id: "repo-2c-b".into(),
                repo_slug: "web".into(),
                branch: "factory/change-1".into(),
                base_branch: "main".into(),
                merge_order: 1,
                pr_number: Some(2),
                pr_url: None,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                expected_head_sha: Some("sha-b-1".into()),
                remote_head_sha: Some("sha-b-1".into()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                delivery_mode: DeliveryMode::RemotePr,
                updated_at_ms: 1_700_000_004_000,
            })
            .unwrap();
        // Seed outstanding `control/post_restack_verify` covering both A and B
        store
            .upsert_task_memory_entry(&TaskMemoryEntry {
                id: "tm-prv-ab".into(),
                run_id: run_id.clone(),
                change_id: Some("chg-2c-1".into()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: "control/post_restack_verify".into(),
                content: serde_json::json!({
                    "attempt_id": null,
                    "expected_heads": { "repo-2c": sha1, "repo-2c-b": "sha-b-1" }
                })
                .to_string(),
                content_sha256: "prv-ab".into(),
                revision: 1,
                updated_at_ms: 1_700_000_004_000,
            })
            .unwrap();
        // Record a completed `push_pr` attempt with ONLY repo A (`repo-2c`) in `pr-result.json`!
        let push_att = StageAttempt {
            id: "att-push-a-only".into(),
            run_id: run_id.clone(),
            change_id: Some("chg-2c-1".into()),
            stage_id: "push_pr".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("Push PR".into()),
            attempt_no: 2,
            persona_id: Some(persona_id),
            harness_id: None,
            node_id: Some(NodeId::local()),
            status: StageAttemptStatus::Succeeded,
            mux_handle: None,
            last_event_offset: 0,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            transition_reason: Some("pass".into()),
            intervention_reason: None,
            parent_attempt_id: None,
            started_at_ms: 1_700_000_004_100,
            ended_at_ms: Some(1_700_000_004_200),
        };
        store.upsert_stage_attempt(&push_att).unwrap();
        let arts_dir = tmp
            .join("cfg/work/stages")
            .join(&push_att.id)
            .join("artifacts");
        std::fs::create_dir_all(&arts_dir).unwrap();
        std::fs::write(
            arts_dir.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": "repo-2c",
                "branch": "factory/change-1",
                "base_branch": "main",
                "pr_number": 1,
                "head_sha": sha1
            }])
            .to_string(),
        )
        .unwrap();
    }
    let _ = state
        .engine
        .advance_after_stage_completion(&state.store, &run_id, "att-push-a-only", None, None, None)
        .await
        .unwrap();
    {
        let store = state.store.lock().unwrap();
        assert!(
            store
                .has_pending_post_restack_verify(&run_id, "chg-2c-1")
                .unwrap(),
            "Pass 3 P0 #1: A-only push_pr publication MUST preserve sibling B's control/post_restack_verify obligation!"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
