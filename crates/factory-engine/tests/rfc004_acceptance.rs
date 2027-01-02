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
    sdk_poll: Option<PrPollResponse>,
    retarget_calls: Mutex<Vec<(u32, String)>>,
    fail_retarget_once: std::sync::atomic::AtomicBool,
}

impl MockPrPlugin {
    fn new() -> Self {
        Self {
            sdk_poll: None,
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

    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        if req.pr_number == 201
            && let Some(resp) = &self.sdk_poll
        {
            return Ok(resp.clone());
        }
        Ok(PrPollResponse {
            mergeable_state: None,
            events: vec![],
            next_cursor_json: "{}".into(),
            live_head_sha: None,
            live_base_branch: None,
            live_state: None,
            approved_and_green_for_head_and_base: false,
            pr_title: None,
            checks_summary: None,
            checks_green: None,
            review_status: None,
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
            pending: false,
            merge_commit_sha: Some("merged-sha".into()),
            merged_into_branch: Some("main".into()),
            head_sha: Some("head-sha".into()),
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
    // All 10 built-in playbooks (5 core + 5 methodology) validate cleanly!
    let catalog = builtin_workflow_catalog();
    assert_eq!(catalog.len(), 10);
    for wf in &catalog {
        assert!(
            wf.summary.as_deref().is_some_and(|s| !s.trim().is_empty()),
            "built-in workflow `{}` must declare non-empty `summary`",
            wf.id
        );
        assert!(
            wf.description
                .as_deref()
                .is_some_and(|s| s.trim().len() >= wf.summary.as_deref().unwrap_or("").len()),
            "built-in workflow `{}` must declare a detailed `description` at least as long as `summary`",
            wf.id
        );
        assert!(
            wf.best_use.as_deref().is_some_and(|s| !s.trim().is_empty()),
            "built-in workflow `{}` must declare non-empty `best_use`",
            wf.id
        );
        // Every harness stage across all built-in playbooks must resolve to a protected built-in persona!
        let check_personas = |stages: &[WorkflowStageSpecV2]| {
            for s in stages {
                if let Some(pid) = s.persona.as_deref() {
                    assert!(
                        is_builtin_persona_id(pid),
                        "built-in workflow `{}` stage `{}` references unknown persona `{pid}`",
                        wf.id,
                        s.id
                    );
                }
            }
        };
        check_personas(&wf.stages);
        for s in &wf.stages {
            check_personas(&s.stages);
        }
        assert!(
            load_builtin_workflow_yaml(&wf.id).is_some(),
            "load_builtin_workflow_yaml must resolve `{}`",
            wf.id
        );
    }

    // Verify methodology-specific invariants on the 5 new built-in playbooks
    let gsd = catalog.iter().find(|w| w.id == "gsd-waves-v2").unwrap();
    assert_eq!(gsd.delivery.branch_strategy, BranchStrategy::Stacked);
    assert_eq!(
        gsd.stages
            .iter()
            .find(|s| s.kind == StageKind::ChangeLoop)
            .unwrap()
            .execution,
        Some(ChangeExecutionMode::DependencyDag)
    );

    let sp = catalog
        .iter()
        .find(|w| w.id == "superpowers-tdd-v2")
        .unwrap();
    let sp_loop = sp
        .stages
        .iter()
        .find(|s| s.kind == StageKind::ChangeLoop)
        .unwrap();
    assert!(sp_loop.stages.iter().any(|s| s.id == "write_failing_tests"));
    assert!(sp_loop.stages.iter().any(|s| s.id == "implement"));
    assert!(sp_loop.stages.iter().any(|s| s.id == "test_review"));
    assert!(sp_loop.stages.iter().any(|s| s.id == "code_quality_review"));

    // Every new methodology workflow uses canonical `implement`/`test_review` inside its change_loop
    // and routes ordinary merge conflicts safely to `$needs_intervention`.
    for wf_id in [
        "gsd-waves-v2",
        "superpowers-tdd-v2",
        "openspec-brownfield-v2",
        "ralph-oracle-v2",
        "bmad-agile-v2",
    ] {
        let wf = catalog.iter().find(|w| w.id == wf_id).unwrap();
        let cl = wf
            .stages
            .iter()
            .find(|s| s.kind == StageKind::ChangeLoop)
            .unwrap();
        assert!(cl.stages.iter().any(|s| s.id == "implement"), "{wf_id}");
        assert!(cl.stages.iter().any(|s| s.id == "test_review"), "{wf_id}");
        let merge_stage = cl.stages.iter().find(|s| s.id == "merge").unwrap();
        assert_eq!(
            merge_stage.transitions.get("conflict").map(String::as_str),
            Some("$needs_intervention"),
            "{wf_id} merge conflict must route to $needs_intervention"
        );
    }

    let os = catalog
        .iter()
        .find(|w| w.id == "openspec-brownfield-v2")
        .unwrap();
    assert!(os.stages.iter().any(|s| s.id == "author_spec_delta"));
    assert!(os.stages.iter().any(|s| s.id == "archive_spec_delta"));

    let ralph = catalog.iter().find(|w| w.id == "ralph-oracle-v2").unwrap();
    let ralph_loop = ralph
        .stages
        .iter()
        .find(|s| s.kind == StageKind::ChangeLoop)
        .unwrap();
    assert_eq!(
        ralph_loop.execution,
        Some(ChangeExecutionMode::DependencyDag)
    );
    assert!(
        !ralph_loop.stages.iter().any(|s| s.kind == StageKind::Human),
        "ralph-oracle-v2 must have zero human gates inside its autonomous change_loop"
    );

    let bmad = catalog.iter().find(|w| w.id == "bmad-agile-v2").unwrap();
    assert!(bmad.stages.iter().any(|s| s.id == "analyst_brief"));
    assert!(bmad.stages.iter().any(|s| s.id == "pm_prd"));
    assert!(bmad.stages.iter().any(|s| s.id == "architect_design"));
    assert!(bmad.stages.iter().any(|s| s.id == "shard_stories"));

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

    // Versionless legacy M1a v1 workflow adapts deterministically AND preserves `gate_after`!
    let adapted = parse_and_validate_workflow_v2(DEFAULT_WORKFLOW_YAML).unwrap();
    assert_eq!(adapted.id, "default-sdlc-v1");
    assert_eq!(adapted.version, 1);
    assert!(adapted.stages.iter().any(|s| s.id == "plan_gate"
        && s.kind == StageKind::Human
        && s.transitions.get("revise").map(String::as_str) == Some("plan")));
    assert!(adapted.stages.iter().any(|s| s.id == "review_gate"
        && s.kind == StageKind::Human
        && s.transitions.get("revise").map(String::as_str) == Some("implement")));

    // Cyclic Human stage WITHOUT `max_cycles` MUST be rejected even in a cycle with a bounded Harness!
    let uncapped_human_cycle = r#"id: bad-human-cycle
version: 2
workflow_family: test
stages:
  - id: plan
    kind: harness
    persona: staff-architect
    max_retries: 2
    transitions:
      pass: signoff
  - id: signoff
    kind: human
    transitions:
      revise: plan
      approve: $completed
"#;
    assert!(
        parse_and_validate_workflow_v2(uncapped_human_cycle).is_err(),
        "cyclic human stage missing max_cycles MUST be rejected"
    );

    // Direct `select_ready_changes` tests (Sequential Stacked vs DependencyDag vs Multi-same-repo parents)!
    let mk_ws = |slug: &str, repo: &str| {
        RequirementWorkspace::new(
            format!("/work/{slug}"),
            vec![RepoWorktree {
                repo_id: repo.into(),
                slug: repo.into(),
                path: format!("/work/{slug}/repos/{repo}"),
                branch: format!("feat/{slug}"),
                base_ref: "main".into(),
            }],
        )
        .unwrap()
    };
    let mk_ch = |id: &str, repo: &str, deps: Vec<&str>, st: ChangeStatus| Change {
        id: id.into(),
        run_id: "r1".into(),
        plan_id: "p1".into(),
        slug: id.into(),
        title: id.into(),
        target_repos: vec![repo.into()],
        depends_on: deps.into_iter().map(str::to_string).collect(),
        acceptance_criteria: vec![],
        workspace: mk_ws(id, repo),
        branch_strategy: BranchStrategy::Stacked,
        status: st,
        current_stage: None,
        review_cycle_count: 0,
        created_at_ms: 1,
        updated_at_ms: 1,
        merged_at_ms: None,
    };
    let stacked_cfg = DeliveryConfig {
        branch_strategy: BranchStrategy::Stacked,
        ..DeliveryConfig::default()
    };
    let c1_run = mk_ch("c1", "api", vec![], ChangeStatus::Running);
    let c2_q = mk_ch("c2", "web", vec![], ChangeStatus::Queued);
    assert!(
        select_ready_changes(
            &[c1_run.clone(), c2_q.clone()],
            &[],
            ChangeExecutionMode::Sequential,
            &stacked_cfg
        )
        .is_empty(),
        "Sequential stacked mode MUST NOT start later Change while earlier Change is still Running"
    );
    assert_eq!(
        select_ready_changes(
            &[c1_run, c2_q],
            &[],
            ChangeExecutionMode::DependencyDag,
            &stacked_cfg
        )
        .len(),
        1
    );
    let c1_w = mk_ch("c1", "api", vec![], ChangeStatus::WaitingForExternal);
    let c2_w = mk_ch("c2", "api", vec![], ChangeStatus::WaitingForExternal);
    let c3_multi = mk_ch("c3", "api", vec!["c1", "c2"], ChangeStatus::Queued);
    let mk_pr = |cid: &str, num: u32| ChangeRepoPr {
        id: format!("pr-{cid}"),
        run_id: "r1".into(),
        plan_id: "p1".into(),
        change_id: cid.into(),
        repo_id: "api".into(),
        repo_slug: "api".into(),
        branch: format!("feat/{cid}"),
        base_branch: "main".into(),
        merge_order: 0,
        pr_number: Some(num),
        pr_url: None,
        expected_head_sha: Some("sha".into()),
        remote_head_sha: Some("sha".into()),
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: None,
        branch_point_sha: None,
        restack_state: RestackState::Idle,
        merge_commit_sha: None,
        state: ChangePrState::Open,
        cursor_json: "{}".into(),
        hidden_at_ms: None,
        updated_at_ms: 1,
        pr_title: None,
        checks_summary: None,
        mergeable_state: None,
        last_polled_at_ms: None,
        last_poll_error: None,
        delivery_mode: Default::default(),
    };
    assert!(
        select_ready_changes(
            &[c1_w, c2_w, c3_multi],
            &[mk_pr("c1", 1), mk_pr("c2", 2)],
            ChangeExecutionMode::DependencyDag,
            &stacked_cfg
        )
        .is_empty(),
        "child with >1 unmerged same-repo parents MUST wait until all merge"
    );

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

fn seed_multi_repo_wait(tmp: &Path) -> (Mutex<FactoryStore>, Change, Change) {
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
            hidden_at_ms: None,
            updated_at_ms: 115,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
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
            hidden_at_ms: None,
            updated_at_ms: 115,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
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
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForExternal,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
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

    (store, ch1, ch2)
}

#[test]
fn drift_policy_validation_and_binding() {
    let yaml = FEATURE_SDLC_V2_YAML.replacen("parameters:", "parameters:\n  drift: { type: enum, label: Drift, options: [on_merge, on_conflict, never], default: on_merge, binds: auto_rebase_on_main_drift }", 1);
    let wf = parse_and_validate_workflow_v2(&yaml).unwrap();
    for policy in ["on_merge", "on_conflict", "never"] {
        let compiled = compile_workflow_with_params(
            &wf,
            &Default::default(),
            &Default::default(),
            None,
            &[("drift".into(), WorkflowParamValue::String(policy.into()))].into(),
        )
        .unwrap();
        assert_eq!(
            compiled
                .spec
                .delivery
                .rebase_on_main
                .auto_rebase_on_main_drift,
            policy
        );
    }
    assert!(
        parse_and_validate_workflow_v2(&yaml.replace("on_conflict, never", "on_conflict, always"))
            .is_err()
    );
    assert!(
        parse_and_validate_workflow_v2(&yaml.replace("drift: on_merge", "drift: always")).is_err()
    );
}

fn pin_drift_workflow(s: &FactoryStore, yaml: &str) {
    let mut run = s
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == "run-atlas-checkout")
        .unwrap();
    run.workflow_yaml = yaml.into();
    run.node_id = NodeId::local();
    s.upsert_run(&run).unwrap();
}

#[test]
fn drift_events_replay_after_takeover_and_only_schedule_expected_heads_once() {
    for (policy, head, expected) in [
        ("never", "sdk-sha-1", RestackState::Idle),
        ("on_merge", "foreign", RestackState::Idle),
        ("on_merge", "sdk-sha-1", RestackState::Pending),
        ("on_conflict", "sdk-sha-1", RestackState::Pending),
    ] {
        let tmp = mk_tmp("drift-event");
        let (store, _, ch) = seed_multi_repo_wait(&tmp);
        let run = &ch.run_id;
        let poll = |emit| {
            let mut resp = PrPollResponse {
                events: vec![],
                next_cursor_json: "{}".into(),
                live_state: Some(ChangePrState::Open),
                live_head_sha: Some(head.into()),
                live_base_branch: Some("main".into()),
                mergeable_state: Some(PrMergeableState::Conflicting),
                approved_and_green_for_head_and_base: true,
                checks_green: Some(true),
                review_status: Some(PrReviewStatus::Approved),
                checks_summary: None,
                pr_title: None,
            };
            if emit {
                resp.events.push(ExternalEvent::PrMergeConflict {
                    change_id: ch.id.clone(),
                    repo_id: "repo-atlas-sdk".into(),
                    pr_number: 201,
                    external_event_id: "conflict:201:head:main".into(),
                    head_sha: head.into(),
                    base_branch: "main".into(),
                    ts_ms: 140,
                });
            }
            sensor::evaluate_poll_batch_in_store(
                &store,
                "provider",
                run,
                "wait-ch2-1",
                "att-ch2-wait-1",
                &ch.id,
                &[("pr-ch2-sdk".into(), resp)],
                None,
                150,
            )
            .unwrap()
        };
        {
            let s = store.lock().unwrap();
            pin_drift_workflow(
                &s,
                &FEATURE_SDLC_V2_YAML.replace("drift: on_merge", &format!("drift: {policy}")),
            );
            s.update_run_status(run, RunStatus::PausedForTakeover, None, 130)
                .unwrap();
        }
        assert!(matches!(
            poll(true),
            SensorEvaluationOutcome::DeferredForTakeover { .. }
        ));
        {
            let s = store.lock().unwrap();
            assert_eq!(
                s.get_change_repo_pr("pr-ch2-sdk")
                    .unwrap()
                    .unwrap()
                    .restack_state,
                RestackState::Idle
            );
            assert_eq!(
                s.list_unconsumed_external_events_for_pr("provider", "repo-atlas-sdk", 201)
                    .unwrap()
                    .len(),
                1
            );
            s.update_run_status(run, RunStatus::WaitingForExternal, None, 151)
                .unwrap();
        }
        assert!(matches!(
            poll(false),
            SensorEvaluationOutcome::StillWaiting { .. }
        ));
        {
            let s = store.lock().unwrap();
            let mut pr = s.get_change_repo_pr("pr-ch2-sdk").unwrap().unwrap();
            assert_eq!(pr.mergeable_state, Some(PrMergeableState::Conflicting));
            assert_eq!(pr.restack_state, expected);
            pr.restack_state = RestackState::Idle;
            s.upsert_change_repo_pr(&pr).unwrap();
        }
        assert!(matches!(
            poll(true),
            SensorEvaluationOutcome::StillWaiting { .. }
        ));
        assert_eq!(
            store
                .lock()
                .unwrap()
                .get_change_repo_pr("pr-ch2-sdk")
                .unwrap()
                .unwrap()
                .restack_state,
            RestackState::Idle
        );
        drop(store);
        fs::remove_dir_all(tmp).unwrap();
    }
}

#[tokio::test]
async fn proactive_drift_only_follows_factory_merges_in_the_same_repo() {
    let tmp = mk_tmp("proactive-drift");
    let (store, parent, sibling) = seed_multi_repo_wait(&tmp);
    let engine = FactoryEngine::new(
        Arc::new(LocalTransport::local()),
        Arc::new(factory_mux::RexAdapter::local()),
        Arc::new(factory_harness::PiHarnessAdapter::new()),
        tmp.clone(),
        None,
    );
    for (policy, base, expected) in [
        ("never", "main", RestackState::Idle),
        ("on_conflict", "main", RestackState::Idle),
        ("on_merge", "other", RestackState::Idle),
        ("on_merge", "main", RestackState::Pending),
    ] {
        {
            let s = store.lock().unwrap();
            pin_drift_workflow(
                &s,
                &FEATURE_SDLC_V2_YAML.replace("drift: on_merge", &format!("drift: {policy}")),
            );
            let mut merged = s.get_change_repo_pr("pr-ch2-sdk").unwrap().unwrap();
            merged.id = "pr-merged".into();
            merged.change_id = parent.id.clone();
            merged.state = ChangePrState::Merged;
            merged.pr_number = Some(199);
            merged.base_branch = base.into();
            s.upsert_change_repo_pr(&merged).unwrap();
        }
        engine
            .restack_dependent_changes_after_parent_merge(&store, &sibling.run_id, &parent.id, 160)
            .await
            .unwrap();
        let s = store.lock().unwrap();
        assert_eq!(
            s.get_change_repo_pr("pr-ch2-sdk")
                .unwrap()
                .unwrap()
                .restack_state,
            expected
        );
        assert_eq!(
            s.get_change_repo_pr("pr-ch2-web")
                .unwrap()
                .unwrap()
                .restack_state,
            RestackState::Idle
        );
    }
    drop(store);
    fs::remove_dir_all(tmp).unwrap();
}

#[tokio::test]
async fn standalone_drift_rebases_or_records_exact_conflict_and_routes_by_policy() {
    for case in ["clean", "resolver", "human", "cap", "missing"] {
        let tmp = mk_tmp("standalone");
        let (store, _, mut change) = seed_multi_repo_wait(&tmp);
        let wt = tmp.join("repos/sdk");
        fs::create_dir_all(&wt).unwrap();
        let git = |args: &[&str]| run_git(&wt, args);
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.org"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "commit.gpgsign", "false"]);
        git(&["init", "--bare", "../../origin.git"]);
        git(&["remote", "add", "origin", "../../origin.git"]);
        let commit = |name: &str, text: &str| {
            fs::write(wt.join(name), text).unwrap();
            git(&["add", name]);
            git(&["commit", "-m", text]);
        };
        commit("my file", "base");
        git(&["branch", "feat/ch-02-sdk"]);
        commit(
            if case == "clean" { "other" } else { "my file" },
            "upstream",
        );
        git(&["push", "origin", "main"]);
        git(&["checkout", "feat/ch-02-sdk"]);
        commit("my file", "mine");
        git(&["push", "origin", "HEAD"]);
        let head = git(&["rev-parse", "HEAD"]);
        {
            let s = store.lock().unwrap();
            for gate in s.list_gates(true).unwrap() {
                s.cancel_gate(&gate.id, 123).unwrap();
            }
            let yaml = match case {
                "human" => {
                    FEATURE_SDLC_V2_YAML.replace("mode: harness_resolve", "mode: human_gate")
                }
                "missing" => BUGFIX_FAST_V2_YAML.into(),
                _ => FEATURE_SDLC_V2_YAML.into(),
            };
            pin_drift_workflow(&s, &yaml);
            if case == "cap" {
                let mut previous = s
                    .list_stage_attempts(Some(&change.run_id))
                    .unwrap()
                    .into_iter()
                    .find(|a| a.id == "att-ch2-wait-1")
                    .unwrap();
                previous.id = "previous-resolver".into();
                previous.stage_id = "conflict_resolve".into();
                previous.stage_kind = StageKind::Harness;
                previous.node_id = Some(NodeId::local());
                previous.persona_id = Some("careful-implementer".into());
                previous.status = StageAttemptStatus::Succeeded;
                previous.attempt_no = 6;
                previous.started_at_ms = 100;
                s.upsert_stage_attempt(&previous).unwrap();
            }
            change.workspace = RequirementWorkspace::new(
                tmp.to_str().unwrap(),
                change
                    .workspace
                    .repos
                    .into_iter()
                    .map(|mut r| {
                        r.path = tmp.join("repos").join(&r.slug).display().to_string();
                        r
                    })
                    .collect(),
            )
            .unwrap();
            s.upsert_change(&change).unwrap();
            let mut pr = s.get_change_repo_pr("pr-ch2-sdk").unwrap().unwrap();
            pr.expected_head_sha = Some(head.clone());
            pr.remote_head_sha = Some(head.clone());
            pr.mergeable_state = Some(PrMergeableState::Conflicting);
            pr.restack_state = RestackState::Pending;
            s.upsert_change_repo_pr(&pr).unwrap();
        }
        let plugin = MockPrPlugin::new();
        let dir = tmp.join("conflict");
        let outcome = restack_change_repo_pr(
            &store,
            &LocalTransport::local(),
            &plugin,
            &change.run_id,
            &change.id,
            "repo-atlas-sdk",
            "main",
            "origin/main",
            Some(&dir),
            200,
        )
        .await
        .unwrap();
        assert!(plugin.retarget_calls.lock().unwrap().is_empty());
        let s = store.lock().unwrap();
        let pr = s.get_change_repo_pr("pr-ch2-sdk").unwrap().unwrap();
        if case == "clean" {
            assert!(matches!(outcome, RestackOutcome::Completed { .. }));
            assert_eq!(pr.restack_state, RestackState::Idle);
            assert_eq!(pr.mergeable_state, None);
            assert_ne!(pr.expected_head_sha, Some(head));
            assert_eq!(
                pr.expected_head_sha,
                Some(git(&["rev-parse", "origin/feat/ch-02-sdk"]))
            );
            assert_eq!(
                git(&["rev-parse", "HEAD^"]),
                git(&["rev-parse", "origin/main"])
            );
            assert!(
                s.list_external_waits(Some(&change.run_id), true)
                    .unwrap()
                    .iter()
                    .any(|w| w.id == "wait-ch2-1")
            );
        } else {
            assert!(
                matches!(outcome, RestackOutcome::ConflictDetected { .. }),
                "{case}: {outcome:?}"
            );
            assert_eq!(pr.restack_state, RestackState::Conflict);
            let summary = s
                .list_task_memory_entries(&change.run_id, Some(&change.id))
                .unwrap()
                .into_iter()
                .find(|e| e.mem_key == "conflict_summary")
                .unwrap();
            let data: serde_json::Value = serde_json::from_str(&summary.content).unwrap();
            assert_eq!(
                data["repo-atlas-sdk"]["conflicting_files"],
                serde_json::json!(["my file"])
            );
            assert_eq!(data["repo-atlas-sdk"]["target_base"], "origin/main");
            assert!(dir.join("inputs/conflict-report.md").is_file());
            let run = s
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == change.run_id)
                .unwrap();
            match case {
                "human" => {
                    assert_eq!(run.status, RunStatus::WaitingForHuman);
                    assert!(!s.list_gates(true).unwrap().is_empty());
                }
                "resolver" => assert_eq!(run.current_stage, "conflict_resolve"),
                _ => assert_eq!(run.status, RunStatus::NeedsIntervention, "{case}"),
            }
        }
        drop(s);
        drop(store);
        fs::remove_dir_all(tmp).unwrap();
    }
}

#[tokio::test]
async fn external_update_branch_rejects_non_default_code_commits() {
    for integration in ["--no-ff", "--squash"] {
        let tmp = mk_tmp("update-branch");
        let (seed, _, change) = seed_multi_repo_wait(&tmp);
        drop(seed);
        let origin = tmp.join("origin");
        fs::create_dir_all(&origin).unwrap();
        let git = |args: &[&str]| run_git(&origin, args);
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.org"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "commit.gpgsign", "false"]);
        let commit = |name: &str| {
            fs::write(origin.join(name), name).unwrap();
            git(&["add", name]);
            git(&["commit", "-m", name]);
        };
        commit("initial");
        git(&["checkout", "-b", "old-feature"]);
        commit("old-review");
        let diverged = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-b", "feature", "main"]);
        commit("reviewed");
        let original = git(&["rev-parse", "HEAD"]);
        commit("additional");
        let reviewed = git(&["rev-parse", "HEAD"]);
        run_git(&tmp, &["clone", "origin", "repos/sdk"]);
        for name in ["update1", "update2"] {
            git(&["checkout", "main"]);
            commit(name);
            git(&["checkout", "feature"]);
            git(&["merge", "--no-edit", "main"]);
        }
        let integrate = || {
            let live = git(&["rev-parse", "feature"]);
            git(&["checkout", "main"]);
            git(&["merge", integration, "--no-edit", "feature"]);
            if integration == "--squash" {
                git(&["commit", "-m", "squash"]);
            }
            (live, git(&["rev-parse", "HEAD"]))
        };
        let clean = integrate();
        commit("later");
        let queued = git(&["rev-parse", "feature^1"]);
        // Protocol v0 refuses raw wants for unadvertised objects. On squash the
        // first poll must fetch feature to recover its no-longer-advertised tip.
        git(&["checkout", "feature"]);
        commit("later-feature");
        git(&["branch", "-m", "feat/ch-02-sdk"]);
        let sdk = tmp.join("repos/sdk");
        run_git(&sdk, &["config", "protocol.version", "0"]);
        for case in [
            "clean", "active", "single", "replay", "queue", "extra", "diverged", "missing",
            "invalid",
        ] {
            let expected = match case {
                "extra" => original.clone(), // additional commit wasn't reviewed
                "diverged" => diverged.clone(),
                "missing" => "a".repeat(40),
                "invalid" => "HEAD".into(),
                _ => reviewed.clone(),
            };
            let (live, merged) = &clean;
            let live = if case == "queue" { &queued } else { live };
            let db = tmp.join(format!("{case}.db"));
            fs::copy(tmp.join("factory.db"), &db).unwrap();
            let store = Mutex::new(FactoryStore::open(&db).unwrap());
            let mut change = change.clone();
            {
                let s = store.lock().unwrap();
                for gate in s.list_gates(true).unwrap() {
                    s.cancel_gate(&gate.id, 123).unwrap();
                }
                change.workspace = RequirementWorkspace::new(
                    tmp.to_str().unwrap(),
                    change
                        .workspace
                        .repos
                        .into_iter()
                        .map(|mut r| {
                            r.path = tmp.join("repos").join(&r.slug).display().to_string();
                            r
                        })
                        .collect(),
                )
                .unwrap();
                s.upsert_change(&change).unwrap();
                let mut pr = s.get_change_repo_pr("pr-ch2-sdk").unwrap().unwrap();
                pr.expected_head_sha = Some(expected.clone());
                pr.remote_head_sha = Some(expected.clone());
                s.upsert_change_repo_pr(&pr).unwrap();
                if case == "single" {
                    let mut wait = s
                        .list_external_waits(Some(&change.run_id), true)
                        .unwrap()
                        .into_iter()
                        .find(|w| w.id == "wait-ch2-1")
                        .unwrap();
                    wait.status = ExternalWaitStatus::Cancelled;
                    s.upsert_external_wait(&wait).unwrap();
                }
            }
            let mut poll = PrPollResponse {
                events: vec![ExternalEvent::PrMerged {
                    change_id: change.id.clone(),
                    repo_id: "repo-atlas-sdk".into(),
                    pr_number: 201,
                    external_event_id: "merge".into(),
                    merged_into_branch: "main".into(),
                    merge_commit_sha: merged.clone(),
                    merged_by: None,
                    ts_ms: 130,
                }],
                live_state: Some(ChangePrState::Merged),
                live_head_sha: Some(live.clone()),
                live_base_branch: Some("main".into()),
                approved_and_green_for_head_and_base: true,
                next_cursor_json: "{}".into(),
                pr_title: None,
                checks_summary: None,
                checks_green: Some(true),
                review_status: Some(PrReviewStatus::Approved),
                mergeable_state: None,
            };
            let engine = |response| {
                FactoryEngine::new(
                    Arc::new(LocalTransport::local()),
                    Arc::new(factory_mux::RexAdapter::local()),
                    Arc::new(factory_harness::PiHarnessAdapter::new()),
                    tmp.clone(),
                    None,
                )
                .with_pr_plugin(Arc::new(MockPrPlugin {
                    sdk_poll: Some(response),
                    ..MockPrPlugin::new()
                }))
            };
            if case == "replay" {
                let event = poll.events.pop().unwrap();
                store
                    .lock()
                    .unwrap()
                    .record_external_event_if_new(&ExternalEventLedgerEntry {
                        id: "deferred".into(),
                        provider: "mock-pr-sensor".into(),
                        repo_id: event.repo_id().into(),
                        pr_number: event.pr_number(),
                        external_event_id: event.external_event_id().into(),
                        event_type: event.transition_key().into(),
                        head_sha: None,
                        payload_json: serde_json::to_string(&event).unwrap(),
                        observed_at_ms: 125,
                        consumed_by_wait_id: None,
                    })
                    .unwrap();
            }
            let merged_engine = engine(poll.clone());
            if case == "single" {
                let (pr, _) = merged_engine
                    .poll_single_pr_now(&store, "pr-ch2-sdk", 130)
                    .await
                    .unwrap();
                assert_eq!(pr.expected_head_sha.as_ref(), Some(live));
            } else if case == "active" {
                let open = engine(PrPollResponse {
                    live_state: Some(ChangePrState::Open),
                    events: vec![],
                    ..poll
                });
                let err = open
                    .active_merge_pr(&store, "pr-ch2-sdk", &expected, None, 125)
                    .await
                    .unwrap_err();
                assert!(err.to_string().contains("remote head SHA drifted"), "{err}");
                merged_engine
                    .active_merge_pr(&store, "pr-ch2-sdk", &expected, None, 130)
                    .await
                    .unwrap();
            } else {
                let outcome = sensor::poll_and_evaluate_external_wait_with_registry(
                    &store,
                    &LocalTransport::local(),
                    &merged_engine.pr_plugin_registry_snapshot(),
                    &change.run_id,
                    "wait-ch2-1",
                    None,
                    &NodeId::local(),
                    130,
                )
                .await
                .unwrap();
                if matches!(case, "clean" | "queue" | "replay") {
                    assert!(
                        matches!(
                            outcome,
                            SensorEvaluationOutcome::StillWaiting {
                                merged_repo_count: 1,
                                ..
                            }
                        ),
                        "{integration} {case}: {outcome:?}"
                    );
                } else {
                    assert!(
                        matches!(
                            outcome,
                            SensorEvaluationOutcome::EscalatedIntervention { .. }
                        ),
                        "{case}: {outcome:?}"
                    );
                }
            }
            let pr = store
                .lock()
                .unwrap()
                .get_change_repo_pr("pr-ch2-sdk")
                .unwrap()
                .unwrap();
            let accepted = matches!(case, "active" | "clean" | "queue" | "single" | "replay");
            assert_eq!(pr.state == ChangePrState::Merged, accepted);
            assert_eq!(
                pr.expected_head_sha,
                Some(if accepted { live.clone() } else { expected })
            );
        }
        fs::remove_dir_all(tmp).unwrap();
    }
}

#[test]
fn acceptance_check_3_4_and_6_dedup_named_transition_multirepo_aggregation_and_replan() {
    let tmp = mk_tmp("acc346");
    let db_path = tmp.join("factory.db");
    let (store, ch1, ch2) = seed_multi_repo_wait(&tmp);
    let run_id = "run-atlas-checkout";
    // --- Acceptance Check #4 (Part A): Merging 1 of 2 required PRs keeps Change waiting! ---
    let partial_merge = vec![(
        "pr-ch2-sdk".to_string(),
        PrPollResponse {
            mergeable_state: None,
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
            pr_title: None,
            checks_summary: None,
            checks_green: None,
            review_status: None,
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
        None,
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

    // Real sibling `PrChecksFailed` triggers `ci_failed` AND leaves merged sibling PR untouched!
    let ci_fail_batch = vec![(
        "pr-ch2-web".to_string(),
        PrPollResponse {
            mergeable_state: None,
            events: vec![ExternalEvent::PrChecksFailed {
                change_id: "ch-2".into(),
                repo_id: "repo-atlas-web".into(),
                pr_number: 202,
                external_event_id: "ci-fail-web-1".into(),
                head_sha: "web-sha-1".into(),
                failed_checks: vec!["vitest".into()],
                details_url: None,
                ts_ms: 135,
            }],
            next_cursor_json: "{\"c\":1.5}".into(),
            live_head_sha: Some("web-sha-1".into()),
            live_base_branch: Some("main".into()),
            live_state: Some(ChangePrState::ChecksFailed),
            approved_and_green_for_head_and_base: false,
            pr_title: None,
            checks_summary: None,
            checks_green: None,
            review_status: None,
        },
    )];
    assert_eq!(
        evaluate_poll_batch_in_store(
            &store,
            "github",
            run_id,
            "wait-ch2-1",
            "att-ch2-wait-1",
            "ch-2",
            &ci_fail_batch,
            None,
            135,
        )
        .unwrap(),
        SensorEvaluationOutcome::TransitionTriggered {
            transition_key: "ci_failed".into(),
            coalesced_comments: 0,
            feedback_targets: Vec::new(),
        }
    );
    assert_eq!(
        store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some("ch-2"))
            .unwrap()
            .iter()
            .find(|p| p.id == "pr-ch2-sdk")
            .unwrap()
            .state,
        ChangePrState::Merged
    );

    // Open wait #1b, pause `ch-2` for takeover, record comment -> DeferredForTakeover, release takeover -> REPLAYS ONCE!
    {
        let s = store.lock().unwrap();
        s.open_wait_stage_and_external_wait_atomic(
            &StageAttempt {
                id: "att-ch2-wait-1b".into(),
                run_id: run_id.into(),
                change_id: Some("ch-2".into()),
                stage_id: "pr_review_wait".into(),
                stage_kind: StageKind::Wait,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("PR Awaiting Review".into()),
                attempt_no: 2,
                parent_attempt_id: Some("att-ch2-wait-1".into()),
                transition_reason: Some("after_ci".into()),
                node_id: None,
                harness_id: None,
                persona_id: None,
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::WaitingForExternal,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: 138,
                ended_at_ms: None,
            },
            &ExternalWait {
                id: "wait-ch2-1b".into(),
                run_id: run_id.into(),
                attempt_id: "att-ch2-wait-1b".into(),
                plugin_id: "github".into(),
                status: ExternalWaitStatus::Pending,
                sensor_config_json: "{}".into(),
                created_at_ms: 138,
                resolved_at_ms: None,
                consumed_at_ms: None,
            },
            138,
        )
        .unwrap();
        let mut paused = ch2.clone();
        paused.status = ChangeStatus::PausedForTakeover;
        s.upsert_change(&paused).unwrap();
    }

    // --- Acceptance Check #3 (Part A): PR comment deferred during takeover replays cleanly after handback,
    //     and replaying after restart in wait attempt #3 triggers 0 fix cycles! ---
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
        comment_url: None,
        ts_ms: 140,
    };
    let comment_batch = vec![(
        "pr-ch2-web".to_string(),
        PrPollResponse {
            mergeable_state: None,
            events: vec![comment_ev.clone()],
            next_cursor_json: "{\"c\":2}".into(),
            live_head_sha: Some("web-sha-1".into()),
            live_base_branch: Some("main".into()),
            live_state: Some(ChangePrState::Open),
            approved_and_green_for_head_and_base: false,
            pr_title: None,
            checks_summary: None,
            checks_green: None,
            review_status: None,
        },
    )];
    assert_eq!(
        evaluate_poll_batch_in_store(
            &store,
            "github",
            run_id,
            "wait-ch2-1b",
            "att-ch2-wait-1b",
            "ch-2",
            &comment_batch,
            None,
            140,
        )
        .unwrap(),
        SensorEvaluationOutcome::DeferredForTakeover {
            observed_new_events: 1
        }
    );
    {
        let s = store.lock().unwrap();
        let mut resumed = ch2.clone();
        resumed.status = ChangeStatus::WaitingForExternal;
        s.upsert_change(&resumed).unwrap();
    }
    let res_comment = evaluate_poll_batch_in_store(
        &store,
        "github",
        run_id,
        "wait-ch2-1b",
        "att-ch2-wait-1b",
        "ch-2",
        &[],
        None,
        142,
    )
    .unwrap();
    assert!(matches!(
        res_comment,
        SensorEvaluationOutcome::TransitionTriggered {
            ref transition_key,
            coalesced_comments: 1,
            ..
        } if transition_key == "review_comment"
    ));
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
            attempt_no: 3,
            parent_attempt_id: Some("att-ch2-wait-1b".into()),
            transition_reason: Some("after_fix".into()),
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForExternal,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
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
        None,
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

    // --- Acceptance Check #4 (Part B): Non-final stacked merge with REAL parent_change_id escalates BOTH child AND parent! ---
    {
        let s = store2.lock().unwrap();
        let ch_parent = Change {
            id: "ch-parent".into(),
            run_id: run_id.into(),
            plan_id: "plan-v1".into(),
            slug: "ch-parent".into(),
            title: "Parent API".into(),
            target_repos: vec!["repo-atlas-api".into()],
            depends_on: vec![],
            acceptance_criteria: vec![],
            workspace: ch1.workspace.clone(),
            branch_strategy: BranchStrategy::Stacked,
            status: ChangeStatus::WaitingForExternal,
            current_stage: Some("pr_review_wait".into()),
            review_cycle_count: 0,
            created_at_ms: 154,
            updated_at_ms: 154,
            merged_at_ms: None,
        };
        s.upsert_change(&ch_parent).unwrap();
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "pr-ch-parent-api".into(),
            run_id: run_id.into(),
            plan_id: "plan-v1".into(),
            change_id: "ch-parent".into(),
            repo_id: "repo-atlas-api".into(),
            repo_slug: "api".into(),
            branch: "feat/parent-unmerged".into(),
            base_branch: "main".into(),
            merge_order: 0,
            pr_number: Some(100),
            pr_url: None,
            expected_head_sha: Some("parent-sha".into()),
            remote_head_sha: Some("parent-sha".into()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: None,
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            hidden_at_ms: None,
            updated_at_ms: 154,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
        })
        .unwrap();
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "pr-ch1-api".into(),
            run_id: run_id.into(),
            plan_id: "plan-v1".into(),
            change_id: "ch-1".into(),
            repo_id: "repo-atlas-api".into(),
            repo_slug: "api".into(),
            branch: "feat/ch-01".into(),
            base_branch: "feat/parent-unmerged".into(),
            merge_order: 0,
            pr_number: Some(101),
            pr_url: None,
            expected_head_sha: Some("api-sha-1".into()),
            remote_head_sha: Some("api-sha-1".into()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: Some("ch-parent".into()),
            branch_point_sha: Some("parent-sha".into()),
            restack_state: RestackState::Idle,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            hidden_at_ms: None,
            updated_at_ms: 155,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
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
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForExternal,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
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
            mergeable_state: None,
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
            pr_title: None,
            checks_summary: None,
            checks_green: None,
            review_status: None,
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
        None,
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
    {
        let chs = store2
            .lock()
            .unwrap()
            .list_changes(Some(run_id), None)
            .unwrap();
        assert_eq!(
            chs.iter().find(|c| c.id == "ch-parent").unwrap().status,
            ChangeStatus::NeedsIntervention,
            "non-final stacked merge MUST also escalate same-repo parent Change!"
        );
    }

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
            harness_id: None,
            persona_id: Some("staff-architect".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Running,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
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
                intervention_reason: None,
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
    let blocked = supersede_active_plan_for_replan(&store3, run_id, plan2_yaml, 3, 180).unwrap();
    assert!(
        matches!(blocked, ReplanOutcome::BlockedByTakeover { .. }),
        "active takeover MUST block silent teardown during replan"
    );

    // Release takeover on ch-2 -> verify `max_plan_revisions = 1` rolls back cleanly!
    {
        let s = store3.lock().unwrap();
        let mut r_ch2 = ch2.clone();
        r_ch2.status = ChangeStatus::WaitingForExternal;
        s.upsert_change(&r_ch2).unwrap();
    }
    assert!(
        supersede_active_plan_for_replan(&store3, run_id, plan2_yaml, 1, 184).is_err(),
        "exceeding max_plan_revisions MUST roll back cleanly"
    );
    let replanned = supersede_active_plan_for_replan(&store3, run_id, plan2_yaml, 3, 185).unwrap();
    let (new_plan_id, new_web_ch_id) = match replanned {
        ReplanOutcome::SupersededToNewPlan {
            new_plan,
            superseded_change_ids,
            carried_merged_changes,
            new_changes,
            ..
        } => {
            assert_eq!(new_plan.version, 2);
            assert_eq!(carried_merged_changes.len(), 1);
            assert_eq!(carried_merged_changes[0].slug, "ch-01-api");
            assert_eq!(carried_merged_changes[0].status, ChangeStatus::Merged);
            assert_eq!(new_changes.len(), 1);
            assert_eq!(new_changes[0].slug, "ch-02-web-v2");
            assert_eq!(new_changes[0].status, ChangeStatus::Queued);
            assert!(superseded_change_ids.contains(&"ch-2".to_string()));
            (new_plan.id, new_changes[0].id.clone())
        }
        other => panic!("expected SupersededToNewPlan, got {other:?}"),
    };
    assert_eq!(
        store3
            .lock()
            .unwrap()
            .list_changes(Some(run_id), Some(&new_plan_id))
            .unwrap()
            .len(),
        2,
        "supersede_active_plan_for_replan MUST atomically persist carried Merged + new Queued Changes"
    );

    // Attempt to consume superseded `wait-ch2-2` against the auto-persisted active Change -> REJECTED!
    let stale_attempt = evaluate_poll_batch_in_store(
        &store3,
        "github",
        run_id,
        "wait-ch2-2",
        "att-ch2-wait-2",
        &new_web_ch_id,
        &[],
        None,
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
    let hsd_ts = discuss_ts + 100;
    let (hsd_att, hsd_gate) = open_human_stage_decision(
        &store3,
        run_id,
        None,
        signoff_stage,
        None,
        Some("plan_v2"),
        vec![],
        hsd_ts,
    )
    .unwrap();
    assert_eq!(hsd_att.stage_kind, StageKind::Human);
    assert!(hsd_att.persona_id.is_none());
    {
        let s = store3.lock().unwrap();
        s.resolve_gate(
            &hsd_gate.id,
            &serde_json::json!({"transition": "approve"}),
            hsd_ts + 1,
        )
        .unwrap();
        let (consumed_att, chosen) = s
            .consume_human_stage_decision_atomic(run_id, &hsd_gate.id, hsd_ts + 2)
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
            hidden_at_ms: None,
            updated_at_ms: 1,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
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
            hidden_at_ms: None,
            updated_at_ms: 1,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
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
            hidden_at_ms: None,
            updated_at_ms: 1,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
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

    // Takeover while in `PushedPendingRetarget` MUST preserve the checkpoint (never overwrite with `Pending`!)
    {
        let s = store.lock().unwrap();
        let mut c2 = s
            .list_changes(Some(run_id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "s-ch2")
            .unwrap();
        c2.status = ChangeStatus::PausedForTakeover;
        s.upsert_change(&c2).unwrap();
    }
    assert_eq!(
        restack_change_repo_pr(
            &store,
            &transport,
            plugin.as_ref(),
            run_id,
            "s-ch2",
            "repo-atlas-api",
            "main",
            "origin/main",
            None,
            21,
        )
        .await
        .unwrap(),
        RestackOutcome::DeferredForTakeover
    );
    assert_eq!(
        store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some("s-ch2"))
            .unwrap()[0]
            .restack_state,
        RestackState::PushedPendingRetarget,
        "takeover MUST preserve PushedPendingRetarget checkpoint"
    );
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

    // Direct recovery from `PushedPendingRetarget` (NO rewind!) completes retarget cleanly!
    let new_c2_head = run_git(&wt_c2, &["rev-parse", "HEAD"]);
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

    // ALSO verify `RebasedPendingPush` crash recovery when remote already holds `pending_push_head_sha`!
    {
        let s = store.lock().unwrap();
        let mut pr2 = s
            .list_change_repo_prs(Some("s-ch2"))
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let pinned_base = pr2.branch_point_sha.clone().unwrap();
        pr2.restack_state = RestackState::RebasedPendingPush;
        pr2.pre_push_remote_sha = Some(c2_old_head.clone());
        pr2.pending_push_head_sha = Some(new_c2_head.clone());
        s.persist_restack_checkpoint_atomic(&pr2, "main", &pinned_base, 25)
            .unwrap();
    }
    assert_eq!(
        restack_change_repo_pr(
            &store,
            &transport,
            plugin.as_ref(),
            run_id,
            "s-ch2",
            "repo-atlas-api",
            "main",
            "origin/main",
            None,
            26,
        )
        .await
        .unwrap(),
        RestackOutcome::Completed {
            new_head_sha: new_c2_head.clone()
        }
    );

    // P0 #6: Even if a sensor poll observed an unexpected remote commit `B` and stored it in
    // `remote_head_sha`, fresh restack MUST compare strictly against `expected_head_sha` (`A`)
    // and escalate `EscalatedRemoteDivergence` without rebasing or overwriting `B`!
    {
        fs::write(wt_c2.join("human_push.txt"), "human-commit\n").unwrap();
        run_git(&wt_c2, &["add", "human_push.txt"]);
        run_git(&wt_c2, &["commit", "-m", "human out-of-band push"]);
        run_git(&wt_c2, &["push", "origin", "feat/ch-2"]);
        let human_remote_sha = run_git(&wt_c2, &["rev-parse", "HEAD"]);
        {
            let s = store.lock().unwrap();
            let mut pr2 = s
                .list_change_repo_prs(Some("s-ch2"))
                .unwrap()
                .into_iter()
                .next()
                .unwrap();
            // Simulate sensor poll updating `remote_head_sha` while `expected_head_sha` stays `new_c2_head`!
            pr2.expected_head_sha = Some(new_c2_head.clone());
            pr2.remote_head_sha = Some(human_remote_sha.clone());
            pr2.branch_point_sha = Some(c1_head.clone());
            pr2.restack_state = RestackState::Idle;
            s.upsert_change_repo_pr(&pr2).unwrap();
        }
        let div_res = restack_change_repo_pr(
            &store,
            &transport,
            plugin.as_ref(),
            run_id,
            "s-ch2",
            "repo-atlas-api",
            "main",
            "origin/main",
            None,
            27,
        )
        .await
        .unwrap();
        assert_eq!(
            div_res,
            RestackOutcome::EscalatedRemoteDivergence {
                actual_remote_sha: human_remote_sha.clone()
            },
            "sensor-observed remote_head_sha MUST NEVER authorize overwriting an unexpected human push!"
        );
        // Restore `s-ch2` status & remote tip for subsequent conflict check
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
            s.update_run_status(run_id, RunStatus::WaitingForExternal, None, 28)
                .unwrap();
        }
    }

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
    let pinned = match conflict_res {
        RestackOutcome::ConflictDetected {
            conflicting_files,
            pinned_inputs,
        } => {
            assert!(conflicting_files.iter().any(|f| f == "big.txt"));
            assert!(pinned_inputs.manifest.files.contains_key("original.diff"));
            assert!(
                pinned_inputs
                    .manifest
                    .files
                    .contains_key("parent-merge.diff")
            );
            assert!(
                pinned_inputs
                    .manifest
                    .files
                    .contains_key("conflict-report.md")
            );
            pinned_inputs
        }
        other => panic!("expected ConflictDetected, got {other:?}"),
    };

    // Simulate `conflict_resolve` resolving `big.txt` cleanly onto `conflict_c2_sha`, then
    // materialize the complete 4-file `merge-verifier` `artifact_inputs` (including `resolved.diff`)!
    let verifier_stage_dir = tmp.join("stage-verifier");
    run_git(&wt_c3, &["reset", "--hard", &conflict_c2_sha]);
    fs::write(
        wt_c3.join("big.txt"),
        format!("CONFLICTING_PARENT_CONTENT\n{large_body}"),
    )
    .unwrap();
    run_git(&wt_c3, &["add", "big.txt"]);
    run_git(&wt_c3, &["commit", "-m", "resolved big.txt"]);

    let verifier_pinned = materialize_resolved_diff_for_merge_verifier(
        &transport,
        &wt_c3,
        &conflict_c2_sha,
        &conflict_stage_dir,
        &pinned.manifest_sha256,
        &verifier_stage_dir,
    )
    .await
    .unwrap();

    // Verify full untruncated (> 20 KiB!) `artifact_inputs` pass SHA-256 verification and fail closed on tampering!
    let verified = verify_required_artifact_inputs(
        &transport,
        &verifier_stage_dir,
        &verifier_pinned.manifest_sha256,
        &[
            "conflict-report.md".into(),
            "original.diff".into(),
            "parent-merge.diff".into(),
            "resolved.diff".into(),
        ],
    )
    .await
    .unwrap();
    assert!(
        verified["original.diff"].len() > 20 * 1024,
        "full untruncated diff (> 20 KiB) MUST be preserved in artifact_inputs!"
    );
    assert!(
        verified["resolved.diff"].len() > 20 * 1024,
        "full untruncated resolved.diff (> 20 KiB) MUST be materialized for merge-verifier!"
    );
    // Tampering with `manifest.json` itself MUST fail closed against caller-pinned `manifest_sha256`!
    fs::write(
        verifier_stage_dir.join("inputs/manifest.json"),
        r#"{"files":{}}"#,
    )
    .unwrap();
    assert!(
        verify_required_artifact_inputs(
            &transport,
            &verifier_stage_dir,
            &verifier_pinned.manifest_sha256,
            &["resolved.diff".into()],
        )
        .await
        .is_err(),
        "tampered manifest.json MUST fail closed against independently pinned manifest_sha256!"
    );

    let _ = fs::remove_dir_all(&tmp);
}
