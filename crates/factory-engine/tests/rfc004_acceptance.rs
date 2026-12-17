//! End-to-end verification of RFC-004 §10 Acceptance Checks #3, #4, #5, and #6:
//! - Check #3: Cross-generation PR comment deduplication + durable named transition recovery after crash
//! - Check #4: Multi-repo Change PR aggregation (1/2 merged stays waiting, sibling CI fail keeps merged PR)
//!   and rejection of non-final stacked child PR merge into parent feature branch
//! - Check #5: Real 3-deep Git squash stack (`ch-01 -> ch-02 -> ch-03`) with takeover deferral,
//!   simulated crash between `git push` and SQLite update, preserved grandchild `branch_point_sha`,
//!   >20 KiB full diff conflict materialized in hash-pinned `artifact_inputs`, and retarget recovery
//! - Check #6: Concurrent `auto_replan_v2` freezing merged Changes, rejecting stale waits (even against
//!   another active Change in the same Run), and blocking silent teardown during active takeover.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use factory_domain::*;
use factory_engine::*;
use factory_plugins::{
    PluginError, PluginResult, PrMergeRequest, PrMergeResponse, PrPollRequest, PrPollResponse,
    PrRetargetBaseRequest, PrSensorPlugin,
};
use factory_store::{FactoryStore, demo};
use factory_transport::LocalTransport;
use uuid::Uuid;

struct MockPrPlugin {
    retarget_calls: Mutex<Vec<(u32, String)>>,
    fail_retarget_once: std::sync::atomic::AtomicBool,
}

impl MockPrPlugin {
    fn new() -> Self {
        Self {
            retarget_calls: Mutex::new(Vec::new()),
            fail_retarget_once: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl PrSensorPlugin for MockPrPlugin {
    fn plugin_id(&self) -> &str {
        "mock-pr-sensor"
    }

    async fn poll_pr(&self, _req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        Ok(PrPollResponse {
            events: vec![],
            next_cursor_json: "{}".into(),
            live_head_sha: None,
            live_base_branch: None,
            live_state: None,
            approved_and_green_for_head_and_base: false,
        })
    }

    async fn retarget_base(&self, req: &PrRetargetBaseRequest) -> PluginResult<()> {
        if self
            .fail_retarget_once
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(PluginError::RpcError {
                plugin_id: "mock-pr-sensor".into(),
                code: -32000,
                message: "simulated crash before pr.retarget_base".into(),
            });
        }
        self.retarget_calls
            .lock()
            .unwrap()
            .push((req.pr_number, req.new_base_branch.clone()));
        Ok(())
    }

    async fn merge_pr(&self, _req: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        Ok(PrMergeResponse {
            merged: true,
            already_merged_externally: false,
            merge_commit_sha: Some("merged-sha".into()),
        })
    }
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git invocation");
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn mk_tmp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "factory-rfc004-acc-{tag}-{}",
        Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn workflow_v2_catalog_validation_kahn_cycles_and_v1_adapter() {
    // All 5 built-in playbooks validate cleanly!
    let catalog = builtin_workflow_catalog();
    assert_eq!(catalog.len(), 5);
    assert!(workflow_needs_implicit_singleton_change(
        catalog.iter().find(|w| w.id == "bugfix-fast-v2").unwrap()
    ));
    assert!(workflow_needs_implicit_singleton_change(
        catalog.iter().find(|w| w.id == "doc-sync-v2").unwrap()
    ));
    assert!(!workflow_needs_implicit_singleton_change(
        catalog
            .iter()
            .find(|w| w.id == "research-spike-v2")
            .unwrap()
    ));
    assert!(!workflow_needs_implicit_singleton_change(
        catalog.iter().find(|w| w.id == "feature-sdlc-v2").unwrap()
    ));

    // Versionless legacy M1a v1 workflow adapts deterministically!
    let adapted = parse_and_validate_workflow_v2(DEFAULT_WORKFLOW_YAML).unwrap();
    assert_eq!(adapted.id, "default-sdlc-v1");
    assert_eq!(adapted.version, 1);
    assert_eq!(adapted.stages.len(), 6);

    // Reject unbounded subcycle in `G[V_unbounded]` (even if an adjacent bounded stage exists)!
    let unbounded_subcycle = r#"id: bad-cycle
version: 2
workflow_family: test
stages:
  - id: bounded_entry
    kind: harness
    persona: staff-explorer
    max_retries: 2
    transitions:
      pass: wait_a
  - id: wait_a
    kind: human
    transitions:
      loop: wait_b
      done: $completed
  - id: wait_b
    kind: human
    transitions:
      back: wait_a
"#;
    assert!(parse_and_validate_workflow_v2(unbounded_subcycle).is_err());

    // Reject `$completed` inside `change_loop`!
    let bad_inner_term = FEATURE_SDLC_V2_YAML.replace("pass: $change_done", "pass: $completed");
    assert!(parse_and_validate_workflow_v2(&bad_inner_term).is_err());

    // Reject `in_repo_memory_editable: true` on outer `doc` stage!
    let bad_outer_edit = FEATURE_SDLC_V2_YAML.replace(
        "in_repo_memory_editable: false",
        "in_repo_memory_editable: true",
    );
    assert!(parse_and_validate_workflow_v2(&bad_outer_edit).is_err());
}

#[test]
fn acceptance_check_3_4_and_6_dedup_named_transition_multirepo_aggregation_and_replan() {
    let tmp = mk_tmp("acc346");
    let db_path = tmp.join("factory.db");

    // Seed real file-backed SQLite so we test real reopen persistence!
    {
        let store = FactoryStore::open(&db_path).unwrap();
        demo::seed_demo(&store).unwrap();
    }

    let store = Mutex::new(FactoryStore::open(&db_path).unwrap());
    let run_id = "run-atlas-checkout";

    // Create active Plan v1 with 2 Changes:
    // - ch-1: single-repo (`repo-atlas-api`)
    // - ch-2: multi-repo (`repo-atlas-sdk` + `repo-atlas-web`)
    let plan1_yaml = r#"plan_version: 1
summary: "Checkout rollout"
changes:
  - id: ch-01-api
    title: "API changes"
    target_repos: [repo-atlas-api]
    depends_on: []
  - id: ch-02-sdk-web
    title: "SDK and Web"
    target_repos: [repo-atlas-sdk, repo-atlas-web]
    depends_on: [ch-01-api]
"#;
    assert!(parse_and_validate_plan_yaml(plan1_yaml).is_ok());

    let plan1 = Plan {
        id: "plan-v1".into(),
        run_id: run_id.into(),
        version: 1,
        implicit: false,
        status: PlanStatus::Active,
        summary: "Checkout rollout".into(),
        plan_yaml: plan1_yaml.into(),
        delivery_override_json: None,
        created_at_ms: 100,
        approved_at_ms: Some(101),
    };
    let ws_api = RequirementWorkspace::new(
        "/work/ch1",
        vec![RepoWorktree {
            repo_id: "repo-atlas-api".into(),
            slug: "api".into(),
            path: "/work/ch1/repos/api".into(),
            branch: "feat/ch-01".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();
    let ws_multi = RequirementWorkspace::new(
        "/work/ch2",
        vec![
            RepoWorktree {
                repo_id: "repo-atlas-sdk".into(),
                slug: "sdk".into(),
                path: "/work/ch2/repos/sdk".into(),
                branch: "feat/ch-02-sdk".into(),
                base_ref: "main".into(),
            },
            RepoWorktree {
                repo_id: "repo-atlas-web".into(),
                slug: "web".into(),
                path: "/work/ch2/repos/web".into(),
                branch: "feat/ch-02-web".into(),
                base_ref: "main".into(),
            },
        ],
    )
    .unwrap();
    let ch1 = Change {
        id: "ch-1".into(),
        run_id: run_id.into(),
        plan_id: "plan-v1".into(),
        slug: "ch-01-api".into(),
        title: "API changes".into(),
        target_repos: vec!["repo-atlas-api".into()],
        depends_on: vec![],
        acceptance_criteria: vec![],
        workspace: ws_api,
        branch_strategy: BranchStrategy::Stacked,
        status: ChangeStatus::WaitingForExternal,
        current_stage: Some("pr_review_wait".into()),
        review_cycle_count: 0,
        created_at_ms: 110,
        updated_at_ms: 110,
        merged_at_ms: None,
    };
    let ch2 = Change {
        id: "ch-2".into(),
        run_id: run_id.into(),
        plan_id: "plan-v1".into(),
        slug: "ch-02-sdk-web".into(),
        title: "SDK and Web".into(),
        target_repos: vec!["repo-atlas-sdk".into(), "repo-atlas-web".into()],
        depends_on: vec!["ch-01-api".into()],
        acceptance_criteria: vec![],
        workspace: ws_multi,
        branch_strategy: BranchStrategy::RebaseOnMain,
        status: ChangeStatus::WaitingForExternal,
        current_stage: Some("pr_review_wait".into()),
        review_cycle_count: 0,
        created_at_ms: 115,
        updated_at_ms: 115,
        merged_at_ms: None,
    };

    {
        let s = store.lock().unwrap();
        s.update_run_status(
            run_id,
            RunStatus::WaitingForExternal,
            Some("pr_review_wait"),
            115,
        )
        .unwrap();
        s.upsert_plan(&plan1).unwrap();
        s.upsert_change(&ch1).unwrap();
        s.upsert_change(&ch2).unwrap();
        // Multi-repo PRs for ch-2
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "pr-ch2-sdk".into(),
            run_id: run_id.into(),
            plan_id: "plan-v1".into(),
            change_id: "ch-2".into(),
            repo_id: "repo-atlas-sdk".into(),
            repo_slug: "sdk".into(),
            branch: "feat/ch-02-sdk".into(),
            base_branch: "main".into(),
            merge_order: 0,
            pr_number: Some(201),
            pr_url: None,
            expected_head_sha: Some("sdk-sha-1".into()),
            remote_head_sha: Some("sdk-sha-1".into()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: None,
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            updated_at_ms: 115,
        })
        .unwrap();
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "pr-ch2-web".into(),
            run_id: run_id.into(),
            plan_id: "plan-v1".into(),
            change_id: "ch-2".into(),
            repo_id: "repo-atlas-web".into(),
            repo_slug: "web".into(),
            branch: "feat/ch-02-web".into(),
            base_branch: "main".into(),
            merge_order: 1,
            pr_number: Some(202),
            pr_url: None,
            expected_head_sha: Some("web-sha-1".into()),
            remote_head_sha: Some("web-sha-1".into()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: None,
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            updated_at_ms: 115,
        })
        .unwrap();
        // Wait attempt #1 on ch-2
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-ch2-wait-1".into(),
            run_id: run_id.into(),
            change_id: Some("ch-2".into()),
            stage_id: "pr_review_wait".into(),
            stage_kind: StageKind::Wait,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("PR Awaiting Review".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForExternal,
            verdict: None,
            outcome_transition: None,
            started_at_ms: 120,
            ended_at_ms: None,
        })
        .unwrap();
        s.upsert_external_wait(&ExternalWait {
            id: "wait-ch2-1".into(),
            run_id: run_id.into(),
            attempt_id: "att-ch2-wait-1".into(),
            plugin_id: "github".into(),
            status: ExternalWaitStatus::Pending,
            sensor_config_json: "{}".into(),
            created_at_ms: 120,
            resolved_at_ms: None,
            consumed_at_ms: None,
        })
        .unwrap();
    }

    // --- Acceptance Check #4 (Part A): Merging 1 of 2 required PRs keeps Change waiting! ---
    let partial_merge = vec![(
        "pr-ch2-sdk".to_string(),
        PrPollResponse {
            events: vec![ExternalEvent::PrMerged {
                change_id: "ch-2".into(),
                repo_id: "repo-atlas-sdk".into(),
                pr_number: 201,
                external_event_id: "merged-sdk-201".into(),
                merged_into_branch: "main".into(),
                merge_commit_sha: "merge-sdk-sha".into(),
                merged_by: Some("reviewer".into()),
                ts_ms: 130,
            }],
            next_cursor_json: "{\"c\":1}".into(),
            live_head_sha: Some("sdk-sha-1".into()),
            live_base_branch: Some("main".into()),
            live_state: Some(ChangePrState::Merged),
            approved_and_green_for_head_and_base: true,
        },
    )];
    let res_partial = evaluate_poll_batch_in_store(
        &store,
        "github",
        run_id,
        "wait-ch2-1",
        "att-ch2-wait-1",
        "ch-2",
        &partial_merge,
        130,
    )
    .unwrap();
    assert_eq!(
        res_partial,
        SensorEvaluationOutcome::StillWaiting {
            observed_new_events: 1,
            merged_repo_count: 1,
            total_repo_count: 2,
        },
        "1 of 2 merged PRs MUST NOT complete the multi-repo Change!"
    );

    // --- Acceptance Check #3 (Part A): PR comment triggers fix loop ONCE; replaying after restart
    //     AND in a brand-new wait attempt #2 MUST NOT trigger a second fix cycle! ---
    let comment_ev = ExternalEvent::PrReviewComment {
        change_id: "ch-2".into(),
        repo_id: "repo-atlas-web".into(),
        pr_number: 202,
        external_event_id: "comment-web-777".into(),
        head_sha: "web-sha-1".into(),
        author: "alice".into(),
        body: "Please handle empty cart.".into(),
        path: Some("src/checkout.ts".into()),
        line: Some(42),
        ts_ms: 140,
    };
    let comment_batch = vec![(
        "pr-ch2-web".to_string(),
        PrPollResponse {
            events: vec![comment_ev.clone()],
            next_cursor_json: "{\"c\":2}".into(),
            live_head_sha: Some("web-sha-1".into()),
            live_base_branch: Some("main".into()),
            live_state: Some(ChangePrState::Open),
            approved_and_green_for_head_and_base: false,
        },
    )];
    let res_comment = evaluate_poll_batch_in_store(
        &store,
        "github",
        run_id,
        "wait-ch2-1",
        "att-ch2-wait-1",
        "ch-2",
        &comment_batch,
        140,
    )
    .unwrap();
    assert_eq!(
        res_comment,
        SensorEvaluationOutcome::TransitionTriggered {
            transition_key: "review_comment".into(),
            coalesced_comments: 1,
        }
    );
    // Verify `repo-atlas-sdk` STAYED Merged (never rolled back!)
    {
        let prs = store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some("ch-2"))
            .unwrap();
        assert_eq!(
            prs.iter().find(|p| p.id == "pr-ch2-sdk").unwrap().state,
            ChangePrState::Merged
        );
    }

    // Reopen SQLite (simulating restart!) + create wait attempt #2 on ch-2, replay EXACT SAME comment!
    drop(store);
    let store2 = Mutex::new(FactoryStore::open(&db_path).unwrap());
    {
        let s = store2.lock().unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-ch2-wait-2".into(),
            run_id: run_id.into(),
            change_id: Some("ch-2".into()),
            stage_id: "pr_review_wait".into(),
            stage_kind: StageKind::Wait,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("PR Awaiting Review".into()),
            attempt_no: 2,
            parent_attempt_id: Some("att-ch2-wait-1".into()),
            transition_reason: Some("after_fix".into()),
            node_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForExternal,
            verdict: None,
            outcome_transition: None,
            started_at_ms: 150,
            ended_at_ms: None,
        })
        .unwrap();
        s.upsert_external_wait(&ExternalWait {
            id: "wait-ch2-2".into(),
            run_id: run_id.into(),
            attempt_id: "att-ch2-wait-2".into(),
            plugin_id: "github".into(),
            status: ExternalWaitStatus::Pending,
            sensor_config_json: "{}".into(),
            created_at_ms: 150,
            resolved_at_ms: None,
            consumed_at_ms: None,
        })
        .unwrap();
    }
    let replay_res = evaluate_poll_batch_in_store(
        &store2,
        "github",
        run_id,
        "wait-ch2-2",
        "att-ch2-wait-2",
        "ch-2",
        &comment_batch,
        155,
    )
    .unwrap();
    assert_eq!(
        replay_res,
        SensorEvaluationOutcome::StillWaiting {
            observed_new_events: 0,
            merged_repo_count: 1,
            total_repo_count: 2,
        },
        "replaying same PR comment in wait generation #2 after restart MUST trigger 0 fix cycles!"
    );

    // --- Acceptance Check #4 (Part B): Non-final stacked merge into parent feature branch REJECTED! ---
    {
        let s = store2.lock().unwrap();
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "pr-ch1-api".into(),
            run_id: run_id.into(),
            plan_id: "plan-v1".into(),
            change_id: "ch-1".into(),
            repo_id: "repo-atlas-api".into(),
            repo_slug: "api".into(),
            branch: "feat/ch-01".into(),
            base_branch: "main".into(),
            merge_order: 0,
            pr_number: Some(101),
            pr_url: None,
            expected_head_sha: Some("api-sha-1".into()),
            remote_head_sha: Some("api-sha-1".into()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: None,
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            updated_at_ms: 155,
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-ch1-wait-1".into(),
            run_id: run_id.into(),
            change_id: Some("ch-1".into()),
            stage_id: "pr_review_wait".into(),
            stage_kind: StageKind::Wait,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: None,
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForExternal,
            verdict: None,
            outcome_transition: None,
            started_at_ms: 156,
            ended_at_ms: None,
        })
        .unwrap();
        s.upsert_external_wait(&ExternalWait {
            id: "wait-ch1-1".into(),
            run_id: run_id.into(),
            attempt_id: "att-ch1-wait-1".into(),
            plugin_id: "github".into(),
            status: ExternalWaitStatus::Pending,
            sensor_config_json: "{}".into(),
            created_at_ms: 156,
            resolved_at_ms: None,
            consumed_at_ms: None,
        })
        .unwrap();
    }
    let bad_stacked_merge = vec![(
        "pr-ch1-api".to_string(),
        PrPollResponse {
            events: vec![ExternalEvent::PrMerged {
                change_id: "ch-1".into(),
                repo_id: "repo-atlas-api".into(),
                pr_number: 101,
                external_event_id: "merged-nonfinal-101".into(),
                merged_into_branch: "feat/parent-unmerged".into(), // NOT `main`!
                merge_commit_sha: "bad-merge".into(),
                merged_by: Some("oops".into()),
                ts_ms: 160,
            }],
            next_cursor_json: "{}".into(),
            live_head_sha: Some("api-sha-1".into()),
            live_base_branch: Some("feat/parent-unmerged".into()),
            live_state: Some(ChangePrState::Merged),
            approved_and_green_for_head_and_base: true,
        },
    )];
    let bad_merge_res = evaluate_poll_batch_in_store(
        &store2,
        "github",
        run_id,
        "wait-ch1-1",
        "att-ch1-wait-1",
        "ch-1",
        &bad_stacked_merge,
        160,
    )
    .unwrap();
    assert!(
        matches!(
            bad_merge_res,
            SensorEvaluationOutcome::EscalatedIntervention { .. }
        ),
        "merge into non-final branch MUST escalate to NeedsIntervention, got {bad_merge_res:?}"
    );

    // --- Acceptance Check #3 (Part B): Durable non-default named transition (`re_discover`) recovery! ---
    let wf_v2 = parse_and_validate_workflow_v2(FEATURE_SDLC_V2_YAML).unwrap();
    let discuss_ts = chrono::Utc::now().timestamp_millis();
    {
        let s = store2.lock().unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-discuss-re-1".into(),
            run_id: run_id.into(),
            change_id: None,
            stage_id: "discuss".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Discover,
            stage_label: Some("Architecture Discussion".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            persona_id: Some("staff-architect".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Running,
            verdict: None,
            outcome_transition: None,
            started_at_ms: discuss_ts,
            ended_at_ms: None,
        })
        .unwrap();
        s.ingest_stage_events_with_transition(
            run_id,
            "att-discuss-re-1",
            0,
            32,
            &[HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: Some("re_discover".into()),
                summary: "need deeper scan".into(),
                ts_ms: discuss_ts + 1,
            }],
            Some(factory_store::EventLifecycleTransition {
                attempt_status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("re_discover".into()),
                ended_at_ms: Some(discuss_ts + 1),
                run_status: RunStatus::Running,
                updated_at_ms: discuss_ts + 1,
            }),
        )
        .unwrap();
    }
    // Reopen SQLite after simulated crash -> MUST recover `"discover"` (from `"re_discover"`), NOT `"plan"`!
    drop(store2);
    let store3 = Mutex::new(FactoryStore::open(&db_path).unwrap());
    let recovered_target =
        resolve_attempt_v2_transition_target(&store3, &wf_v2, run_id, "att-discuss-re-1").unwrap();
    assert_eq!(
        recovered_target,
        V2TransitionTarget::Stage("discover".into()),
        "restart recovery MUST honor durable `outcome_transition = re_discover` instead of remapping Pass -> plan"
    );

    // --- Acceptance Check #6: Concurrent `auto_replan_v2` ---
    // Mark ch-1 Merged (immutable fact!), put ch-2 under PausedForTakeover -> replan MUST block!
    {
        let s = store3.lock().unwrap();
        let mut m_ch1 = ch1.clone();
        m_ch1.status = ChangeStatus::Merged;
        m_ch1.merged_at_ms = Some(175);
        s.upsert_change(&m_ch1).unwrap();
        let mut p_ch2 = ch2.clone();
        p_ch2.status = ChangeStatus::PausedForTakeover;
        s.upsert_change(&p_ch2).unwrap();
    }
    let plan2_yaml = r#"plan_version: 2
summary: "Revised checkout rollout preserving ch-01-api"
changes:
  - id: ch-01-api
    title: "API changes (merged)"
    target_repos: [repo-atlas-api]
    depends_on: []
  - id: ch-02-web-v2
    title: "Redesigned Web"
    target_repos: [repo-atlas-web]
    depends_on: [ch-01-api]
"#;
    let blocked = supersede_active_plan_for_replan(&store3, run_id, plan2_yaml, 180).unwrap();
    assert!(
        matches!(blocked, ReplanOutcome::BlockedByTakeover { .. }),
        "active takeover MUST block silent teardown during replan"
    );

    // Release takeover on ch-2 -> replan supersedes Plan v1 & wait-ch2-2, freezes ch-1!
    {
        let s = store3.lock().unwrap();
        let mut r_ch2 = ch2.clone();
        r_ch2.status = ChangeStatus::WaitingForExternal;
        s.upsert_change(&r_ch2).unwrap();
    }
    let replanned = supersede_active_plan_for_replan(&store3, run_id, plan2_yaml, 185).unwrap();
    let new_plan_id = match replanned {
        ReplanOutcome::SupersededToNewPlan {
            new_plan,
            superseded_change_ids,
            carried_merged_slugs,
            ..
        } => {
            assert_eq!(new_plan.version, 2);
            assert_eq!(carried_merged_slugs, vec!["ch-01-api".to_string()]);
            assert_eq!(superseded_change_ids, vec!["ch-2".to_string()]);
            new_plan.id
        }
        other => panic!("expected SupersededToNewPlan, got {other:?}"),
    };

    // Attempt to consume superseded `wait-ch2-2` (even against a new active Change in the SAME Run) -> REJECTED!
    let ch2_new = Change {
        id: "ch-2-v2".into(),
        run_id: run_id.into(),
        plan_id: new_plan_id,
        slug: "ch-02-web-v2".into(),
        title: "Redesigned Web".into(),
        target_repos: vec!["repo-atlas-web".into()],
        depends_on: vec![],
        acceptance_criteria: vec![],
        workspace: RequirementWorkspace::new(
            "/work/ch2v2",
            vec![RepoWorktree {
                repo_id: "repo-atlas-web".into(),
                slug: "web".into(),
                path: "/work/ch2v2/repos/web".into(),
                branch: "feat/ch-02-v2".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap(),
        branch_strategy: BranchStrategy::RebaseOnMain,
        status: ChangeStatus::Running,
        current_stage: Some("implement".into()),
        review_cycle_count: 0,
        created_at_ms: 186,
        updated_at_ms: 186,
        merged_at_ms: None,
    };
    store3.lock().unwrap().upsert_change(&ch2_new).unwrap();
    let stale_attempt = evaluate_poll_batch_in_store(
        &store3,
        "github",
        run_id,
        "wait-ch2-2",
        "att-ch2-wait-2",
        "ch-2-v2",
        &[],
        190,
    )
    .unwrap();
    assert!(
        matches!(
            stale_attempt,
            SensorEvaluationOutcome::StaleWaitRejected { .. }
        ),
        "superseded wait MUST be rejected even against another active Change in the same Run!"
    );

    // Zero-harness `HumanStageDecision` end-to-end transactional consumption!
    let signoff_stage = find_stage_v2(&wf_v2, "plan_signoff", false).unwrap();
    let (hsd_att, hsd_gate) = open_human_stage_decision(
        &store3,
        run_id,
        None,
        signoff_stage,
        None,
        Some("plan_v2"),
        vec![],
        195,
    )
    .unwrap();
    assert_eq!(hsd_att.stage_kind, StageKind::Human);
    assert!(hsd_att.persona_id.is_none());
    {
        let s = store3.lock().unwrap();
        s.resolve_gate(
            &hsd_gate.id,
            &serde_json::json!({"transition": "approve"}),
            196,
        )
        .unwrap();
        let (consumed_att, chosen) = s
            .consume_human_stage_decision_atomic(run_id, &hsd_gate.id, 197)
            .unwrap();
        assert_eq!(consumed_att, hsd_att.id);
        assert_eq!(chosen, "approve");
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn acceptance_check_5_three_deep_squash_stack_crash_recovery_takeover_and_large_conflict_inputs()
 {
    let tmp = mk_tmp("acc5-stack");
    let bare = tmp.join("origin.git");
    let work_main = tmp.join("wt-main");
    let wt_c2 = tmp.join("wt-ch2");
    let wt_c3 = tmp.join("wt-ch3");
    let conflict_stage_dir = tmp.join("stage-conflict");

    // 1. Create real bare remote + 3-deep stack: main -> feat/ch-1 -> feat/ch-2 -> feat/ch-3!
    fs::create_dir_all(&bare).unwrap();
    run_git(&bare, &["init", "--bare", "-b", "main"]);
    run_git(&tmp, &["clone", bare.to_str().unwrap(), "wt-main"]);
    run_git(&work_main, &["config", "user.email", "stack@local"]);
    run_git(&work_main, &["config", "user.name", "Stack Bot"]);
    fs::write(work_main.join("shared.txt"), "base-line\n").unwrap();
    run_git(&work_main, &["add", "."]);
    run_git(&work_main, &["commit", "-m", "base"]);
    run_git(&work_main, &["push", "-u", "origin", "main"]);

    // ch-1 on feat/ch-1 (two commits that will be SQUASH-merged onto main!)
    run_git(&work_main, &["checkout", "-b", "feat/ch-1"]);
    fs::write(work_main.join("c1.txt"), "c1-part1\n").unwrap();
    run_git(&work_main, &["add", "."]);
    run_git(&work_main, &["commit", "-m", "c1 commit 1"]);
    fs::write(work_main.join("c1.txt"), "c1-part1\nc1-part2\n").unwrap();
    run_git(&work_main, &["add", "."]);
    run_git(&work_main, &["commit", "-m", "c1 commit 2"]);
    run_git(&work_main, &["push", "-u", "origin", "feat/ch-1"]);
    let c1_head = run_git(&work_main, &["rev-parse", "HEAD"]);

    // ch-2 branched from feat/ch-1 in its own worktree (`wt-ch2`), modifying c2.txt cleanly!
    run_git(
        &work_main,
        &[
            "worktree",
            "add",
            "-b",
            "feat/ch-2",
            wt_c2.to_str().unwrap(),
            &c1_head,
        ],
    );
    fs::write(wt_c2.join("c2.txt"), "c2-feature\n").unwrap();
    run_git(&wt_c2, &["add", "."]);
    run_git(&wt_c2, &["commit", "-m", "c2 commit"]);
    run_git(&wt_c2, &["push", "-u", "origin", "feat/ch-2"]);
    let c2_old_head = run_git(&wt_c2, &["rev-parse", "HEAD"]);

    // ch-3 branched from feat/ch-2 in its own worktree (`wt-ch3`), with a >20 KiB file!
    run_git(
        &work_main,
        &[
            "worktree",
            "add",
            "-b",
            "feat/ch-3",
            wt_c3.to_str().unwrap(),
            &c2_old_head,
        ],
    );
    let large_body = "line_of_ch3_payload_0123456789abcdef\n".repeat(700); // > 25 KiB (> 16 KiB cap!)
    assert!(large_body.len() > 20 * 1024);
    fs::write(wt_c3.join("big.txt"), &large_body).unwrap();
    run_git(&wt_c3, &["add", "."]);
    run_git(&wt_c3, &["commit", "-m", "c3 large change"]);
    run_git(&wt_c3, &["push", "-u", "origin", "feat/ch-3"]);
    let c3_old_head = run_git(&wt_c3, &["rev-parse", "HEAD"]);

    // Squash-merge feat/ch-1 into `main` on origin (different commit hash from c1_head!)
    run_git(&work_main, &["checkout", "main"]);
    run_git(&work_main, &["merge", "--squash", "feat/ch-1"]);
    run_git(&work_main, &["commit", "-m", "feat: ch-1 (#101)"]);
    run_git(&work_main, &["push", "origin", "main"]);
    run_git(&wt_c2, &["fetch", "origin"]);
    run_git(&wt_c3, &["fetch", "origin"]);

    // Populate Store with Plan v1 + ch-1 (Merged), ch-2 (PausedForTakeover!), ch-3!
    let store = Mutex::new(FactoryStore::open_in_memory().unwrap());
    {
        let s = store.lock().unwrap();
        demo::seed_demo(&s).unwrap();
        let run_id = "run-atlas-checkout";
        s.update_run_status(run_id, RunStatus::Running, Some("pr_review_wait"), 1)
            .unwrap();
        s.upsert_plan(&Plan {
            id: "plan-stack".into(),
            run_id: run_id.into(),
            version: 1,
            implicit: false,
            status: PlanStatus::Active,
            summary: "3-deep stack".into(),
            plan_yaml: "plan_version: 1\nchanges: []\n".into(),
            delivery_override_json: None,
            created_at_ms: 1,
            approved_at_ms: Some(1),
        })
        .unwrap();

        let mk_ch = |id: &str, slug: &str, wt: &Path, br: &str, st: ChangeStatus| Change {
            id: id.into(),
            run_id: run_id.into(),
            plan_id: "plan-stack".into(),
            slug: slug.into(),
            title: slug.into(),
            target_repos: vec!["repo-atlas-api".into()],
            depends_on: vec![],
            acceptance_criteria: vec![],
            workspace: RequirementWorkspace::new(
                wt.to_string_lossy().into_owned(),
                vec![RepoWorktree {
                    repo_id: "repo-atlas-api".into(),
                    slug: "api".into(),
                    path: wt.to_string_lossy().into_owned(),
                    branch: br.into(),
                    base_ref: "main".into(),
                }],
            )
            .unwrap(),
            branch_strategy: BranchStrategy::Stacked,
            status: st,
            current_stage: Some("pr_review_wait".into()),
            review_cycle_count: 0,
            created_at_ms: 1,
            updated_at_ms: 1,
            merged_at_ms: None,
        };
        s.upsert_change(&mk_ch(
            "s-ch1",
            "ch-1",
            &work_main,
            "feat/ch-1",
            ChangeStatus::Merged,
        ))
        .unwrap();
        s.upsert_change(&mk_ch(
            "s-ch2",
            "ch-2",
            &wt_c2,
            "feat/ch-2",
            ChangeStatus::PausedForTakeover,
        ))
        .unwrap();
        s.upsert_change(&mk_ch(
            "s-ch3",
            "ch-3",
            &wt_c3,
            "feat/ch-3",
            ChangeStatus::WaitingForExternal,
        ))
        .unwrap();

        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "spr-1".into(),
            run_id: run_id.into(),
            plan_id: "plan-stack".into(),
            change_id: "s-ch1".into(),
            repo_id: "repo-atlas-api".into(),
            repo_slug: "api".into(),
            branch: "feat/ch-1".into(),
            base_branch: "main".into(),
            merge_order: 0,
            pr_number: Some(101),
            pr_url: None,
            expected_head_sha: Some(c1_head.clone()),
            remote_head_sha: Some(c1_head.clone()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: None,
            restack_state: RestackState::Idle,
            merge_commit_sha: Some("sq".into()),
            state: ChangePrState::Merged,
            cursor_json: "{}".into(),
            updated_at_ms: 1,
        })
        .unwrap();
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "spr-2".into(),
            run_id: run_id.into(),
            plan_id: "plan-stack".into(),
            change_id: "s-ch2".into(),
            repo_id: "repo-atlas-api".into(),
            repo_slug: "api".into(),
            branch: "feat/ch-2".into(),
            base_branch: "feat/ch-1".into(),
            merge_order: 0,
            pr_number: Some(102),
            pr_url: None,
            expected_head_sha: Some(c2_old_head.clone()),
            remote_head_sha: Some(c2_old_head.clone()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: Some("s-ch1".into()),
            branch_point_sha: Some(c1_head.clone()),
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            updated_at_ms: 1,
        })
        .unwrap();
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "spr-3".into(),
            run_id: run_id.into(),
            plan_id: "plan-stack".into(),
            change_id: "s-ch3".into(),
            repo_id: "repo-atlas-api".into(),
            repo_slug: "api".into(),
            branch: "feat/ch-3".into(),
            base_branch: "feat/ch-2".into(),
            merge_order: 0,
            pr_number: Some(103),
            pr_url: None,
            expected_head_sha: Some(c3_old_head.clone()),
            remote_head_sha: Some(c3_old_head.clone()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: Some("s-ch2".into()),
            branch_point_sha: Some(c2_old_head.clone()),
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            updated_at_ms: 1,
        })
        .unwrap();
    }

    let transport = LocalTransport::local();
    let plugin = Arc::new(MockPrPlugin::new());
    let run_id = "run-atlas-checkout";

    // A. Takeover active on s-ch2 -> restack MUST defer cleanly!
    let def_res = restack_change_repo_pr(
        &store,
        &transport,
        plugin.as_ref(),
        run_id,
        "s-ch2",
        "repo-atlas-api",
        "main",
        "origin/main",
        None,
        10,
    )
    .await
    .unwrap();
    assert_eq!(def_res, RestackOutcome::DeferredForTakeover);

    // B. Release takeover on s-ch2 + simulate crash right before `pr.retarget_base`!
    {
        let s = store.lock().unwrap();
        let mut c2 = s
            .list_changes(Some(run_id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "s-ch2")
            .unwrap();
        c2.status = ChangeStatus::WaitingForExternal;
        s.upsert_change(&c2).unwrap();
    }
    plugin
        .fail_retarget_once
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let crashed = restack_change_repo_pr(
        &store,
        &transport,
        plugin.as_ref(),
        run_id,
        "s-ch2",
        "repo-atlas-api",
        "main",
        "origin/main",
        None,
        20,
    )
    .await;
    assert!(crashed.is_err(), "simulated crash before pr.retarget_base");

    // Now ALSO test crash immediately AFTER `git push` BEFORE SQLite updated `RebasedPendingPush` ->
    // rewind state back to `RebasedPendingPush` with `pre_push_remote_sha = c2_old_head` and
    // `pending_push_head_sha = new_c2_head` (while remote ALREADY has `new_c2_head`!)
    let new_c2_head = run_git(&wt_c2, &["rev-parse", "HEAD"]);
    {
        let s = store.lock().unwrap();
        let mut pr2 = s
            .list_change_repo_prs(Some("s-ch2"))
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(pr2.restack_state, RestackState::PushedPendingRetarget);
        pr2.restack_state = RestackState::RebasedPendingPush;
        pr2.pre_push_remote_sha = Some(c2_old_head.clone());
        pr2.pending_push_head_sha = Some(new_c2_head.clone());
        s.upsert_change_repo_pr(&pr2).unwrap();
    }
    // Recovery detects remote ALREADY has `new_c2_head`, skips force-push, and runs `pr.retarget_base(102, "main")`!
    let rec_c2 = restack_change_repo_pr(
        &store,
        &transport,
        plugin.as_ref(),
        run_id,
        "s-ch2",
        "repo-atlas-api",
        "main",
        "origin/main",
        None,
        25,
    )
    .await
    .unwrap();
    assert_eq!(
        rec_c2,
        RestackOutcome::Completed {
            new_head_sha: new_c2_head.clone()
        }
    );
    assert_eq!(
        *plugin.retarget_calls.lock().unwrap(),
        vec![(102, "main".to_string())]
    );

    // CRITICAL: Grandchild `s-ch3` STILL preserves its OLD `branch_point_sha == c2_old_head`!
    {
        let pr3 = store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some("s-ch3"))
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(
            pr3.branch_point_sha.as_deref(),
            Some(c2_old_head.as_str()),
            "grandchild branch_point_sha MUST survive parent restack intact!"
        );
    }

    // C. Now introduce a conflicting commit on `feat/ch-2` touching `big.txt` so restacking `s-ch3`
    //    hits a real Git merge conflict with >20 KiB original.diff materialized in hash-pinned `artifact_inputs`!
    fs::write(wt_c2.join("big.txt"), "CONFLICTING_PARENT_CONTENT\n").unwrap();
    run_git(&wt_c2, &["add", "big.txt"]);
    run_git(&wt_c2, &["commit", "-m", "parent conflicting big.txt"]);
    run_git(&wt_c2, &["push", "origin", "feat/ch-2"]);
    run_git(&wt_c3, &["fetch", "origin"]);
    let conflict_c2_sha = run_git(&wt_c2, &["rev-parse", "HEAD"]);

    let conflict_res = restack_change_repo_pr(
        &store,
        &transport,
        plugin.as_ref(),
        run_id,
        "s-ch3",
        "repo-atlas-api",
        "feat/ch-2",
        &conflict_c2_sha,
        Some(&conflict_stage_dir),
        30,
    )
    .await
    .unwrap();
    match conflict_res {
        RestackOutcome::ConflictDetected {
            conflicting_files,
            inputs_manifest,
        } => {
            assert!(conflicting_files.iter().any(|f| f == "big.txt"));
            assert!(inputs_manifest.files.contains_key("original.diff"));
            assert!(inputs_manifest.files.contains_key("parent-merge.diff"));
            assert!(inputs_manifest.files.contains_key("conflict-report.md"));
        }
        other => panic!("expected ConflictDetected, got {other:?}"),
    }

    // Verify full untruncated (> 20 KiB!) `artifact_inputs` pass SHA-256 verification and fail closed on tampering!
    let verified = verify_required_artifact_inputs(
        &transport,
        &conflict_stage_dir,
        &[
            "conflict-report.md".into(),
            "original.diff".into(),
            "parent-merge.diff".into(),
        ],
    )
    .await
    .unwrap();
    assert!(
        verified["original.diff"].len() > 20 * 1024,
        "full untruncated diff (> 20 KiB) MUST be preserved in artifact_inputs!"
    );
    // Tampering with `original.diff` MUST fail closed!
    fs::write(conflict_stage_dir.join("inputs/original.diff"), "tampered").unwrap();
    assert!(
        verify_required_artifact_inputs(&transport, &conflict_stage_dir, &["original.diff".into()])
            .await
            .is_err(),
        "tampered artifact_input MUST fail closed!"
    );

    let _ = fs::remove_dir_all(&tmp);
}
