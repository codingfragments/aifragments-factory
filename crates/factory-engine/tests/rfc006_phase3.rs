use std::sync::Mutex;

use factory_domain::*;
use factory_engine::{
    AdmissionDecision, FactoryEngine, StageAdmissionController, analyze_plan_concurrency,
    apply_plan_delivery_override, parse_and_validate_plan_yaml,
};
use factory_memory::{TopologyConfig, TopologyRepoEntry};
use factory_store::FactoryStore;

fn sample_repos() -> Vec<Repository> {
    vec![
        Repository {
            id: "repo-api".into(),
            project_id: "proj-1".into(),
            slug: "api".into(),
            git_url: None,
            rel_path: Some("api".into()),
            local_path: "/tmp/api".into(),
            default_branch: "main".into(),
            arch_role: "api".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        },
        Repository {
            id: "repo-web".into(),
            project_id: "proj-1".into(),
            slug: "web".into(),
            git_url: None,
            rel_path: Some("web".into()),
            local_path: "/tmp/web".into(),
            default_branch: "main".into(),
            arch_role: "web".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        },
    ]
}

#[test]
fn rfc006_phase3_analyze_plan_concurrency_detects_all_four_limiter_classes_and_waves() {
    let plan_yaml = r#"plan_version: 1
summary: BMAD parallel webhook + DLQ milestone
delivery_override:
  branch_strategy: stacked
  execution: dependency_dag
  max_concurrent_changes: 2
changes:
  - id: ch-01-schema
    title: Base webhook schema
    target_repos: [api]
    depends_on: []
    touched_paths:
      - "api:src/schema/base.rs"
  - id: ch-02-retry
    title: Retry worker + migration
    target_repos: [api]
    depends_on: [ch-01-schema]
    touched_paths:
      - "api:migrations/0010_retry.sql"
      - "api:src/api/webhook.rs"
    shared_resources:
      - "db:migrations"
      - "contract:webhook-v1"
  - id: ch-03-dlq
    title: DLQ API + migration
    target_repos: [api]
    depends_on: [ch-01-schema]
    touched_paths:
      - "api:migrations/**"
    shared_resources:
      - "db:migrations"
      - "contract:webhook-v1"
  - id: ch-04-web-ui
    title: Web DLQ console
    target_repos: [web]
    depends_on: [ch-01-schema]
    touched_paths:
      - "web:src/routes/dlq/**"
  - id: ch-05-api-unannotated
    title: Telemetry polish
    target_repos: [api]
    depends_on: [ch-01-schema]
"#;
    let plan = parse_and_validate_plan_yaml(plan_yaml).unwrap();
    let repos = sample_repos();
    let topo = TopologyConfig {
        project: "atlas".into(),
        repos: vec![
            TopologyRepoEntry {
                slug: "api".into(),
                role: "backend".into(),
                merge_order: Some(1),
                depends_on: vec![],
                exported_paths: vec!["src/api/**".into()],
            },
            TopologyRepoEntry {
                slug: "web".into(),
                role: "frontend".into(),
                merge_order: Some(2),
                depends_on: vec!["api".into()],
                exported_paths: vec![],
            },
        ],
        forbidden_imports: vec![],
    };

    let report = analyze_plan_concurrency(
        &plan,
        &repos,
        Some(&topo),
        Some(4),
        ChangeExecutionMode::DependencyDag,
    );

    // Wave 0 = [ch-01-schema], Wave 1 = [ch-02-retry, ch-03-dlq, ch-04-web-ui, ch-05-api-unannotated]
    assert_eq!(report.waves.len(), 2);
    assert_eq!(report.waves[0], vec!["ch-01-schema"]);
    assert_eq!(report.waves[1].len(), 4);
    assert_eq!(report.theoretical_max_parallelism, 4);
    // Bounded by min(workflow=4, plan_override=2) = 2!
    assert_eq!(report.effective_max_parallelism, 2);

    // 1. SameRepoPathOverlap (Blocker on migrations/** hotspot between ch-02 and ch-03!)
    assert!(report.findings.iter().any(|f| {
        f.kind == ConcurrencyFindingKind::SameRepoPathOverlap
            && f.severity == ConcurrencyFindingSeverity::Blocker
            && f.change_ids.contains(&"ch-02-retry".to_string())
            && f.change_ids.contains(&"ch-03-dlq".to_string())
    }));

    // 2. SharedResourceContention (`db:migrations` -> Blocker, `contract:webhook-v1` -> Warning)
    assert!(report.findings.iter().any(|f| {
        f.kind == ConcurrencyFindingKind::SharedResourceContention
            && f.severity == ConcurrencyFindingSeverity::Blocker
            && f.detail.contains("db:migrations")
    }));
    assert!(report.findings.iter().any(|f| {
        f.kind == ConcurrencyFindingKind::SharedResourceContention
            && f.severity == ConcurrencyFindingSeverity::Warning
            && f.detail.contains("contract:webhook-v1")
    }));

    // 3. UndeclaredTopologyDependency (`web` depends on `api`; ch-02 touches `src/api/webhook.rs` matching `exported_paths` -> Warning; ch-03 doesn't -> Advisory)
    assert!(report.findings.iter().any(|f| {
        f.kind == ConcurrencyFindingKind::UndeclaredTopologyDependency
            && f.severity == ConcurrencyFindingSeverity::Warning
            && f.change_ids.contains(&"ch-02-retry".to_string())
            && f.change_ids.contains(&"ch-04-web-ui".to_string())
    }));
    assert!(report.findings.iter().any(|f| {
        f.kind == ConcurrencyFindingKind::UndeclaredTopologyDependency
            && f.severity == ConcurrencyFindingSeverity::Advisory
            && f.change_ids.contains(&"ch-03-dlq".to_string())
            && f.change_ids.contains(&"ch-04-web-ui".to_string())
    }));

    // 4. SameRepoHotspotWithoutPaths (ch-05-api-unannotated omits `touched_paths` -> Advisory)
    assert!(report.findings.iter().any(|f| {
        f.kind == ConcurrencyFindingKind::SameRepoHotspotWithoutPaths
            && f.severity == ConcurrencyFindingSeverity::Advisory
            && f.change_ids.contains(&"ch-05-api-unannotated".to_string())
    }));

    // Transitive ancestor ch-01-schema must NOT appear in any concurrent-pair finding!
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.change_ids.contains(&"ch-01-schema".to_string()))
    );

    // Live delivery_override propagation helper
    let (eff_del, eff_exec, eff_cap) = apply_plan_delivery_override(
        &DeliveryConfig::default(),
        ChangeExecutionMode::Sequential,
        Some(4),
        plan.delivery_override.as_ref(),
    );
    assert_eq!(eff_del.branch_strategy, BranchStrategy::Stacked);
    assert_eq!(eff_exec, ChangeExecutionMode::DependencyDag);
    assert_eq!(eff_cap, Some(2));
}

#[test]
fn rfc006_phase3_atomic_stage_admission_enforces_plan_cap_node_cap_resumed_wait_and_takeover_veto()
{
    let store = Mutex::new(FactoryStore::open_in_memory().unwrap());

    const CONC_WF_YAML: &str = r#"id: bmad-cap-test-v2
version: 2
workflow_family: bmad-agile
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 2
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
stages:
  - id: plan
    label: "Plan"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 2
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    label: "Plan Sign-Off"
    kind: human
    board_column: plan
    max_cycles: 3
    allow_plan_edit: true
    transitions:
      approve: execute_changes
      revise: plan
  - id: execute_changes
    label: "Execute Changes"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: dependency_dag
    max_concurrent_changes: 2
    concurrency_policy: block_on_overlap
    stages:
      - id: implement
        label: "Implement"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 2
        transitions:
          pass: pr_signoff
      - id: pr_signoff
        label: "PR Signoff"
        kind: human
        board_column: pr_and_merge
        max_cycles: 3
        transitions:
          approve: pr_wait
      - id: pr_wait
        label: "PR Wait"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 3
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 60
          config: {}
        transitions:
          changes_requested: implement
          merged_externally: $change_done
    transitions:
      all_merged: $completed
"#;

    let ws = RequirementWorkspace::new(
        "/work/p/req-1",
        vec![RepoWorktree {
            repo_id: "repo-api".into(),
            slug: "api".into(),
            path: "/work/p/req-1/repos/api".into(),
            branch: "factory/req-1".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    // Setup Node with `node_cap = 8` > `plan_cap = 2` (exact RFC-006 §6 Phase 3 acceptance scenario!)
    {
        let s = store.lock().unwrap();
        s.upsert_node(&Node {
            id: NodeId::local(),
            label: "local".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: "/work".into(),
            projects_root: None,
            max_concurrent_stages: Some(8),
            provided_harnesses: vec![],
            health: NodeHealth {
                status: NodeStatus::Online,
                message: None,
                git_available: true,
                mux_available: true,
                harness_available: true,
                checked_at_ms: 1,
            },
        })
        .unwrap();
        for pid in ["staff-architect", "careful-implementer", "merge-verifier"] {
            s.upsert_persona(&ResolvedPersona {
                id: pid.into(),
                name: pid.into(),
                role: "role".into(),
                system_instructions: "inst".into(),
                models: vec![ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::Low,
                }],
                max_transient_errors_before_failover: 2,
                stage_budget_cap_usd: None,
                skills: vec![],
                extensions: vec!["factory-bridge.ts".into()],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
        }
        s.create_project_with_repositories(
            &Project {
                id: "proj-1".into(),
                slug: "atlas".into(),
                name: "Atlas".into(),
                workflow_id: "bmad-cap-test-v2".into(),
                memory_root: "/mem".into(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 1,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            },
            &sample_repos(),
        )
        .unwrap();

        // Run 1 with 3 Changes (ch-1 & ch-2 actively Running, ch-3 resuming from WaitingForExternal!)
        s.upsert_requirement(&Requirement {
            ephemeral: false,
            id: "req-1".into(),
            project_id: "proj-1".into(),
            slug: "req-1".into(),
            title: "Run 1".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-api".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 1,
            preferred_workflow_params: Default::default(),
        })
        .unwrap();
        s.upsert_run(&Run {
            ephemeral: false,
            id: "run-1".into(),
            requirement_id: "req-1".into(),
            workflow_id: "bmad-cap-test-v2".into(),
            workflow_yaml: CONC_WF_YAML.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Running,
            current_stage: "execute_changes".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        })
        .unwrap();
        let overlapping_plan_yaml = r#"plan_version: 1
summary: Overlapping migrations test
changes:
  - id: ch-1
    title: Change 1
    target_repos: [api]
    touched_paths: ["api:migrations/001.sql"]
  - id: ch-2
    title: Change 2
    target_repos: [api]
    touched_paths: ["api:migrations/002.sql"]
  - id: ch-3
    title: Change 3
    target_repos: [web]
    touched_paths: ["web:src/app.ts"]
"#;
        s.upsert_plan(&Plan {
            id: "plan-1".into(),
            run_id: "run-1".into(),
            version: 1,
            implicit: false,
            status: PlanStatus::Active,
            summary: "Plan 1".into(),
            plan_yaml: overlapping_plan_yaml.into(),
            delivery_override_json: None,
            created_at_ms: 1,
            approved_at_ms: Some(1),
        })
        .unwrap();
        for (cid, slug, st) in [
            ("ch-1", "ch-1", ChangeStatus::Running),
            ("ch-2", "ch-2", ChangeStatus::Running),
            ("ch-3", "ch-3", ChangeStatus::WaitingForExternal),
        ] {
            s.upsert_change(&Change {
                id: cid.into(),
                run_id: "run-1".into(),
                plan_id: "plan-1".into(),
                slug: slug.into(),
                title: cid.into(),
                target_repos: vec!["repo-api".into()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws.clone(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: st,
                current_stage: Some("implement".into()),
                review_cycle_count: 0,
                created_at_ms: 1,
                updated_at_ms: 1,
                merged_at_ms: None,
            })
            .unwrap();
        }
        // Seed active Running harness attempts for ch-1 & ch-2 (exact active plan_cap = 2 state!)
        for (aid, cid) in [("att-ch1-impl", "ch-1"), ("att-ch2-impl", "ch-2")] {
            s.upsert_stage_attempt(&StageAttempt {
                id: aid.into(),
                run_id: "run-1".into(),
                change_id: Some(cid.into()),
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Implement".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("careful-implementer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Running,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: 5,
                ended_at_ms: None,
            })
            .unwrap();
        }
        // Resumed `implement` attempt for `ch-3` (e.g. PR got `changes_requested` while `ch-1` & `ch-2` are Running!)
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-ch3-resume".into(),
            run_id: "run-1".into(),
            change_id: Some("ch-3".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 2,
            parent_attempt_id: None,
            transition_reason: Some("wait:changes_requested".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 10,
            ended_at_ms: None,
        })
        .unwrap();
    }

    // 1. Even though `node_cap = 8` has 6 free slots, `plan_cap = 2` MUST park resumed `att-ch3-resume`!
    let res1 =
        StageAdmissionController::admit_or_park(&store, "run-1", "att-ch3-resume", 20).unwrap();
    assert_eq!(res1, AdmissionDecision::ParkedPlanCap { active: 2, cap: 2 });

    // 2. When `ch-1` completes its harness stage & enters `WaitingForExternal` (0-token PR wait,
    //    `count_external_waits_toward_cap = false`), `att-ch3-resume` is immediately ADMITTED
    //    with a pre-spawn reservation (`status` remains `Queued`, `admitted_at_ms` set — P0 #1)!
    {
        let s = store.lock().unwrap();
        let mut att1 = s
            .list_stage_attempts(Some("run-1"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-ch1-impl")
            .unwrap();
        att1.status = StageAttemptStatus::Succeeded;
        att1.ended_at_ms = Some(25);
        s.upsert_stage_attempt(&att1).unwrap();
        let mut ch1 = s
            .list_changes(Some("run-1"), Some("plan-1"))
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-1")
            .unwrap();
        ch1.status = ChangeStatus::WaitingForExternal;
        s.upsert_change(&ch1).unwrap();
    }
    let res2 =
        StageAdmissionController::admit_or_park(&store, "run-1", "att-ch3-resume", 30).unwrap();
    assert_eq!(res2, AdmissionDecision::Admitted);
    let att_after = store
        .lock()
        .unwrap()
        .list_stage_attempts(Some("run-1"))
        .unwrap()
        .into_iter()
        .find(|a| a.id == "att-ch3-resume")
        .unwrap();
    assert_eq!(att_after.status, StageAttemptStatus::Queued);

    // 3. Multi-Run per-Node cap (`max_concurrent_stages = 2`): active Node slots are `att-ch2-impl` (Running)
    //    + `att-ch3-resume` (Reserved) = 2 -> Run 2's queued attempt is PARKED by Node cap!
    {
        let s = store.lock().unwrap();
        let mut node = s.list_nodes().unwrap().pop().unwrap();
        node.max_concurrent_stages = Some(2);
        s.upsert_node(&node).unwrap();

        s.upsert_requirement(&Requirement {
            ephemeral: false,
            id: "req-2".into(),
            project_id: "proj-1".into(),
            slug: "req-2".into(),
            title: "Run 2".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-api".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 40,
            preferred_workflow_params: Default::default(),
        })
        .unwrap();
        s.upsert_run(&Run {
            ephemeral: false,
            id: "run-2".into(),
            requirement_id: "req-2".into(),
            workflow_id: "bmad-cap-test-v2".into(),
            workflow_yaml: CONC_WF_YAML.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Running,
            current_stage: "plan".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 40,
            updated_at_ms: 40,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-run2-plan".into(),
            run_id: "run-2".into(),
            change_id: None,
            stage_id: "plan".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Plan,
            stage_label: Some("Plan".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("staff-architect".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 41,
            ended_at_ms: None,
        })
        .unwrap();
    }
    let node_parked =
        StageAdmissionController::admit_or_park(&store, "run-2", "att-run2-plan", 45).unwrap();
    assert_eq!(
        node_parked,
        AdmissionDecision::ParkedNodeCap { active: 2, cap: 2 }
    );

    // 4. Strict `PausedForTakeover` veto takes precedence even when Node cap has free slots!
    {
        let s = store.lock().unwrap();
        let mut node = s.list_nodes().unwrap().pop().unwrap();
        node.max_concurrent_stages = Some(10);
        s.upsert_node(&node).unwrap();
        s.update_run_status("run-2", RunStatus::PausedForTakeover, None, 48)
            .unwrap();
    }
    let veto =
        StageAdmissionController::admit_or_park(&store, "run-2", "att-run2-plan", 50).unwrap();
    assert_eq!(veto, AdmissionDecision::DeferredForTakeover);

    // P0 #1: Reservation stays `Queued` (with `admitted_at_ms` set), releases cleanly on error,
    // and is reclaimed by `clear_stale_harness_admissions` after an interrupted daemon crash!
    {
        let s = store.lock().unwrap();
        s.update_run_status("run-2", RunStatus::Running, None, 51)
            .unwrap();
        // Node cap = 3 (att-ch2-impl Running + att-ch3-resume Reserved = 2; admitting att-run2-plan takes slot 3)
        let mut node = s.list_nodes().unwrap().pop().unwrap();
        node.max_concurrent_stages = Some(3);
        s.upsert_node(&node).unwrap();
    }
    let d_r2 =
        StageAdmissionController::admit_or_park(&store, "run-2", "att-run2-plan", 52).unwrap();
    assert_eq!(d_r2, AdmissionDecision::Admitted);
    {
        let s = store.lock().unwrap();
        let att = s
            .list_stage_attempts(Some("run-2"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-run2-plan")
            .unwrap();
        // Still `Queued` until `finalize_stage_launch` attaches mux_handle!
        assert_eq!(att.status, StageAttemptStatus::Queued);
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            3
        );
    }
    // Releasing reservation on pre-spawn failure immediately returns Node active count to 2!
    StageAdmissionController::release_reservation(&store, "att-run2-plan").unwrap();
    {
        let s = store.lock().unwrap();
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            2
        );
    }
    // Re-admit and verify startup `clear_stale_harness_admissions()` reclaims BOTH stranded reservations
    // (`att-ch3-resume` + `att-run2-plan`), leaving only `att-ch2-impl` (Running = 1)!
    assert_eq!(
        StageAdmissionController::admit_or_park(&store, "run-2", "att-run2-plan", 55).unwrap(),
        AdmissionDecision::Admitted
    );
    {
        let s = store.lock().unwrap();
        assert_eq!(s.clear_stale_harness_admissions().unwrap(), 2);
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            1
        );
    }

    // P0 #2: Cancelled / InterventionNeeded Runs are strictly excluded from FIFO queue & admission!
    {
        let s = store.lock().unwrap();
        s.update_run_status("run-2", RunStatus::Cancelled, None, 58)
            .unwrap();
        let eligible = s.list_eligible_queued_harness_attempts_fifo().unwrap();
        assert!(!eligible.iter().any(|a| a.id == "att-run2-plan"));
    }
    assert_eq!(
        StageAdmissionController::admit_or_park(&store, "run-2", "att-run2-plan", 60).unwrap(),
        AdmissionDecision::AlreadyNotQueued
    );

    // P1 #5: Parked `conflict_resolve` attempt on a `Running` Change does NOT self-block Plan cap!
    {
        let s = store.lock().unwrap();
        // Mark `ch-1` as `Running` (exact restack conflict_resolve state — no active harness attempt yet!)
        let mut ch1 = s
            .list_changes(Some("run-1"), Some("plan-1"))
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-1")
            .unwrap();
        ch1.status = ChangeStatus::Running;
        s.upsert_change(&ch1).unwrap();
        // Complete `att-ch2-impl` so Plan has 0 active harness Changes while `ch-1` is `Running` and `ch-3` is `WaitingForExternal`
        let mut att2 = s
            .list_stage_attempts(Some("run-1"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-ch2-impl")
            .unwrap();
        att2.status = StageAttemptStatus::Succeeded;
        att2.ended_at_ms = Some(62);
        s.upsert_stage_attempt(&att2).unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-ch1-conflict".into(),
            run_id: "run-1".into(),
            change_id: Some("ch-1".into()),
            stage_id: "conflict_resolve".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Conflict Resolve".into()),
            attempt_no: 2,
            parent_attempt_id: Some("att-ch1-impl".into()),
            transition_reason: Some("restack_conflict".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 63,
            ended_at_ms: None,
        })
        .unwrap();
        assert_eq!(
            s.count_active_changes_in_plan("plan-1", false, None)
                .unwrap(),
            0
        );
        // With `count_external_waits = true`, ch-3 (`WaitingForExternal`) DOES count (P1 #4)
        assert_eq!(
            s.count_active_changes_in_plan("plan-1", true, None)
                .unwrap(),
            1
        );
    }
    assert_eq!(
        StageAdmissionController::admit_or_park(&store, "run-1", "att-ch1-conflict", 64).unwrap(),
        AdmissionDecision::Admitted
    );

    // 5. P1 #6: `concurrency_policy: block_on_overlap` blocks ONLY gates whose chosen transition
    //    enters a `StageKind::ChangeLoop` stage — NEVER unrelated `pr_signoff -> push_pr` gates!
    {
        let s = store.lock().unwrap();
        s.register_gate_request(&GateRecord {
            id: "gate-plan-signoff".into(),
            run_id: "run-1".into(),
            attempt_id: "att-ch1-impl".into(),
            gate_type: GateType::HumanStageDecision,
            status: GateStatus::Pending,
            request: GatePayload::HumanStageDecision {
                stage_id: "plan_signoff".into(),
                stage_label: Some("Plan Signoff".into()),
                prompt: Some("Approve plan?".into()),
                transitions: vec!["approve".into(), "revise".into()],
                artifact_ids: vec![],
                allow_plan_edit: true,
                concurrency_review_required: true,
            },
            response: None,
            created_at_ms: 65,
            resolved_at_ms: None,
        })
        .unwrap();
        s.register_gate_request(&GateRecord {
            id: "gate-pr-signoff".into(),
            run_id: "run-1".into(),
            attempt_id: "att-ch1-impl".into(),
            gate_type: GateType::HumanStageDecision,
            status: GateStatus::Pending,
            request: GatePayload::HumanStageDecision {
                stage_id: "pr_signoff".into(),
                stage_label: Some("PR Signoff".into()),
                prompt: Some("Push PR?".into()),
                transitions: vec!["approve".into()],
                artifact_ids: vec![],
                allow_plan_edit: false,
                concurrency_review_required: false,
            },
            response: None,
            created_at_ms: 66,
            resolved_at_ms: None,
        })
        .unwrap();

        let blocked = FactoryEngine::preflight_validate_human_stage_decision(
            &s,
            "run-1",
            "gate-plan-signoff",
            &serde_json::json!({ "transition": "approve" }),
        );
        assert!(blocked.is_err());
        assert!(
            blocked
                .unwrap_err()
                .to_string()
                .contains("block_on_overlap")
        );

        // Unrelated `pr_signoff` gate (does NOT enter ChangeLoop) is NOT blocked!
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                "run-1",
                "gate-pr-signoff",
                &serde_json::json!({ "transition": "approve" }),
            )
            .is_ok()
        );

        // Explicit `acknowledge_blockers: true` succeeds on `plan_signoff`
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                "run-1",
                "gate-plan-signoff",
                &serde_json::json!({ "transition": "approve", "acknowledge_blockers": true }),
            )
            .is_ok()
        );

        // Resolving overlap via `depends_on: [ch-1]` in inline `plan_yaml` succeeds WITHOUT acknowledgment!
        let fixed_plan_yaml = r#"plan_version: 1
summary: Serialized migrations
changes:
  - id: ch-1
    title: Change 1
    target_repos: [api]
    touched_paths: ["api:migrations/001.sql"]
  - id: ch-2
    title: Change 2
    target_repos: [api]
    depends_on: [ch-1]
    touched_paths: ["api:migrations/002.sql"]
"#;
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                "run-1",
                "gate-plan-signoff",
                &serde_json::json!({ "transition": "approve", "plan_yaml": fixed_plan_yaml }),
            )
            .is_ok()
        );
    }
}

#[test]
fn glob_overlap_symmetric_multi_wildcard_and_dilworth_dag_width() {
    // P1 #8: Symmetric multi-wildcard + bare directory prefix matching
    assert!(factory_engine::glob_patterns_may_overlap(
        "crates/**/src/*.rs",
        "crates/foo/src/lib.rs"
    ));
    assert!(factory_engine::glob_patterns_may_overlap(
        "crates/foo/src/lib.rs",
        "crates/**/src/*.rs"
    ));
    assert!(factory_engine::glob_patterns_may_overlap(
        "src/",
        "src/lib.rs"
    ));
    assert!(factory_engine::glob_patterns_may_overlap(
        "src/lib.rs",
        "src/"
    ));
    assert!(factory_engine::glob_patterns_may_overlap(
        "a/*/b/*", "a/x/b/y"
    ));
    assert!(!factory_engine::glob_patterns_may_overlap(
        "src/*.rs",
        "docs/*.md"
    ));

    // P1 (Pass 14): Dotted & hidden directory literal ancestor overlap + Blocker escalation!
    assert!(factory_engine::glob_patterns_may_overlap(
        "src/v1.0",
        "src/v1.0/migrations/001.sql"
    ));
    assert!(factory_engine::glob_patterns_may_overlap(
        "src/v1.0/migrations/001.sql",
        "src/v1.0"
    ));
    assert!(factory_engine::glob_patterns_may_overlap(
        ".github",
        ".github/workflows/ci.yml"
    ));
    // P1 (Pass 15): Recursive `**` glob matching zero segments with dotted/hidden directory ancestors!
    assert!(factory_engine::glob_patterns_may_overlap(
        "src/v1.0",
        "src/**/v1.0/migrations/001.sql"
    ));
    assert!(factory_engine::glob_patterns_may_overlap(
        "src/**/v1.0/migrations/001.sql",
        "src/v1.0"
    ));
    assert!(factory_engine::glob_patterns_may_overlap(
        ".github",
        "**/.github/workflows/ci.yml"
    ));
    assert!(!factory_engine::glob_patterns_may_overlap(
        "src/v1.0",
        "src/v1.00/migrations/001.sql"
    ));
    assert!(!factory_engine::glob_patterns_may_overlap(
        "src/foo.rs",
        "src/**/*.sql"
    ));
    let dotted_recursive_yaml = r#"plan_version: 1
summary: Recursive dotted dir migration overlap
changes:
  - id: r1
    title: V1 dir edit
    target_repos: [api]
    touched_paths: ["api:src/v1.0"]
  - id: r2
    title: Recursive V1 migration
    target_repos: [api]
    touched_paths: ["api:src/**/v1.0/migrations/001.sql"]
"#;
    let dotted_rec_spec = parse_and_validate_plan_yaml(dotted_recursive_yaml).unwrap();
    let dotted_rec_report = analyze_plan_concurrency(
        &dotted_rec_spec,
        &sample_repos(),
        None,
        None,
        ChangeExecutionMode::DependencyDag,
    );
    assert!(
        dotted_rec_report
            .findings
            .iter()
            .any(|f| f.severity == ConcurrencyFindingSeverity::Blocker
                && f.kind == ConcurrencyFindingKind::SameRepoPathOverlap),
        "expected Blocker finding for recursive dotted directory ancestor overlapping migration, got: {:?}",
        dotted_rec_report.findings
    );

    // P1 (Pass 16): Bare, trailing-slash, and recursive `migrations` & `generated` hotspot
    // directory segments MUST all escalate identically to `Blocker`!
    for (p1, p2) in [
        ("api:src/v1.0", "api:src/**/v1.0/migrations"),
        ("api:src/v1.0", "api:src/**/v1.0/migrations/"),
        ("api:src/v1.0", "api:src/v1.0/migrations"),
        ("api:web/src/lib", "api:web/src/lib/generated"),
        ("api:web/src/lib", "api:web/src/lib/generated/"),
    ] {
        let yaml = format!(
            "plan_version: 1\nsummary: Hotspot dir\nchanges:\n  - id: h1\n    title: H1\n    target_repos: [api]\n    touched_paths: [\"{p1}\"]\n  - id: h2\n    title: H2\n    target_repos: [api]\n    touched_paths: [\"{p2}\"]\n"
        );
        let spec = parse_and_validate_plan_yaml(&yaml).unwrap();
        let rep = analyze_plan_concurrency(
            &spec,
            &sample_repos(),
            None,
            None,
            ChangeExecutionMode::DependencyDag,
        );
        assert!(
            rep.findings
                .iter()
                .any(|f| f.severity == ConcurrencyFindingSeverity::Blocker
                    && f.kind == ConcurrencyFindingKind::SameRepoPathOverlap),
            "expected Blocker for ({p1}, {p2}), got: {:?}",
            rep.findings
        );
    }
    let dotted_yaml = r#"plan_version: 1
summary: Dotted dir migration overlap
changes:
  - id: d1
    title: V1 dir edit
    target_repos: [api]
    touched_paths: ["api:src/v1.0"]
  - id: d2
    title: V1 migration
    target_repos: [api]
    touched_paths: ["api:src/v1.0/migrations/001.sql"]
"#;
    let dotted_spec = parse_and_validate_plan_yaml(dotted_yaml).unwrap();
    let dotted_report = analyze_plan_concurrency(
        &dotted_spec,
        &sample_repos(),
        None,
        None,
        ChangeExecutionMode::DependencyDag,
    );
    assert!(
        dotted_report
            .findings
            .iter()
            .any(|f| f.severity == ConcurrencyFindingSeverity::Blocker
                && f.kind == ConcurrencyFindingKind::SameRepoPathOverlap),
        "expected Blocker finding for dotted directory ancestor overlapping migration, got: {:?}",
        dotted_report.findings
    );

    // P2 #2: Exact Dilworth DAG width vs naive earliest-wave width!
    // DAG:
    //   c1 (wave 0) -> c3 (wave 1)
    //   c2 (wave 0) -> c4 (wave 1)
    //   c5 (wave 0, isolated) — wait: wave 0 has {c1, c2, c5} (size 3).
    // Even better classic counterexample where naive wave max == 2 but Dilworth width == 3:
    //   a -> b -> c   (waves: a=0, b=1, c=2)
    //   a -> d        (wave 1)
    //   e -> c        (wave 0)
    // Waves: W0={a,e} (2), W1={b,d} (2), W2={c} (1) -> naive max wave = 2!
    // True antichain: {b, d, e} (mutually incomparable!) -> Dilworth width = 3!
    let dag_yaml = r#"plan_version: 1
summary: Dilworth counterexample DAG
changes:
  - id: a
    title: A
    target_repos: [api]
    touched_paths: ["api:src/a.rs"]
  - id: e
    title: E
    target_repos: [api]
    touched_paths: ["api:src/e.rs"]
  - id: b
    title: B
    target_repos: [api]
    depends_on: [a]
    touched_paths: ["api:src/b.rs"]
  - id: d
    title: D
    target_repos: [api]
    depends_on: [a]
    touched_paths: ["api:src/d.rs"]
  - id: c
    title: C
    target_repos: [api]
    depends_on: [b, e]
    touched_paths: ["api:src/c.rs"]
"#;
    let spec = parse_and_validate_plan_yaml(dag_yaml).unwrap();
    let repos = sample_repos();
    let report = analyze_plan_concurrency(
        &spec,
        &repos,
        None,
        None,
        ChangeExecutionMode::DependencyDag,
    );
    // Naive wave max is 2, exact Dilworth width is 3!
    assert_eq!(report.waves.iter().map(|w| w.len()).max().unwrap(), 2);
    assert_eq!(report.theoretical_max_parallelism, 3);
    assert_eq!(report.effective_max_parallelism, 3);
}

#[test]
fn phase3_pass2_regressions_fifo_sequential_manual_wait_and_blocker_ordering() {
    let store = Mutex::new(FactoryStore::open_in_memory().unwrap());

    // 1. P1 #5: Sequential `delivery_override` with forward-declared dep (`a depends_on [b]`)
    //    MUST NOT strand the Plan — waves & `select_ready_changes` order `b` BEFORE `a`!
    let seq_plan_yaml = r#"plan_version: 1
summary: Forward-declared sequential dependency
delivery_override:
  execution: sequential
changes:
  - id: a
    title: Change A (depends on B)
    target_repos: [api]
    depends_on: [b]
  - id: b
    title: Change B
    target_repos: [api]
"#;
    let seq_spec = parse_and_validate_plan_yaml(seq_plan_yaml).unwrap();
    let seq_report = analyze_plan_concurrency(
        &seq_spec,
        &sample_repos(),
        None,
        None,
        ChangeExecutionMode::DependencyDag,
    );
    assert_eq!(
        seq_report.waves,
        vec![vec!["b".to_string()], vec!["a".to_string()]]
    );

    let ws = RequirementWorkspace::new(
        "/work/p/seq",
        vec![RepoWorktree {
            repo_id: "repo-api".into(),
            slug: "api".into(),
            path: "/work/p/seq/repos/api".into(),
            branch: "factory/seq".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();
    let ch_a = Change {
        id: "ch-a".into(),
        run_id: "run-seq".into(),
        plan_id: "plan-seq".into(),
        slug: "a".into(),
        title: "A".into(),
        target_repos: vec!["repo-api".into()],
        depends_on: vec!["b".into()],
        acceptance_criteria: vec![],
        workspace: ws.clone(),
        branch_strategy: BranchStrategy::RebaseOnMain,
        status: ChangeStatus::Queued,
        current_stage: None,
        review_cycle_count: 0,
        created_at_ms: 1,
        updated_at_ms: 1,
        merged_at_ms: None,
    };
    let ch_b = Change {
        id: "ch-b".into(),
        run_id: "run-seq".into(),
        plan_id: "plan-seq".into(),
        slug: "b".into(),
        title: "B".into(),
        target_repos: vec!["repo-api".into()],
        depends_on: vec![],
        acceptance_criteria: vec![],
        workspace: ws.clone(),
        branch_strategy: BranchStrategy::RebaseOnMain,
        status: ChangeStatus::Queued,
        current_stage: None,
        review_cycle_count: 0,
        created_at_ms: 2,
        updated_at_ms: 2,
        merged_at_ms: None,
    };
    let seq_changes = [ch_a, ch_b];
    let ready = factory_engine::select_ready_changes(
        &seq_changes,
        &[],
        ChangeExecutionMode::Sequential,
        &DeliveryConfig::default(),
    );
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].slug, "b");

    // 2. P2 #12: Findings are ALWAYS sorted `Blocker` first, then `Warning`, then `Advisory`!
    let mixed_yaml = r#"plan_version: 1
summary: Mixed severity findings
changes:
  - id: c1
    title: C1
    target_repos: [api]
    touched_paths: ["api:src/lib.rs", "api:migrations/001.sql"]
  - id: c2
    title: C2
    target_repos: [web]
    touched_paths: ["web:src/app.ts"]
  - id: c3
    title: C3
    target_repos: [api]
    touched_paths: ["api:src/lib.rs", "api:migrations/002.sql"]
"#;
    let mixed_spec = parse_and_validate_plan_yaml(mixed_yaml).unwrap();
    let topo = factory_memory::TopologyConfig {
        project: "atlas".into(),
        repos: vec![
            factory_memory::TopologyRepoEntry {
                slug: "api".into(),
                role: "backend".into(),
                depends_on: vec![],
                merge_order: Some(1),
                exported_paths: vec![],
            },
            factory_memory::TopologyRepoEntry {
                slug: "web".into(),
                role: "frontend".into(),
                depends_on: vec!["api".into()],
                merge_order: Some(2),
                exported_paths: vec![],
            },
        ],
        forbidden_imports: vec![],
    };
    let mixed_report = analyze_plan_concurrency(
        &mixed_spec,
        &sample_repos(),
        Some(&topo),
        None,
        ChangeExecutionMode::DependencyDag,
    );
    assert!(mixed_report.findings.len() >= 2);
    assert_eq!(
        mixed_report.findings[0].severity,
        ConcurrencyFindingSeverity::Blocker
    );
    // Verify monotonic non-decreasing severity rank (Blocker <= Warning <= Advisory)
    let rank = |s: ConcurrencyFindingSeverity| match s {
        ConcurrencyFindingSeverity::Blocker => 0u8,
        ConcurrencyFindingSeverity::Warning => 1u8,
        ConcurrencyFindingSeverity::Advisory => 2u8,
    };
    for pair in mixed_report.findings.windows(2) {
        assert!(rank(pair[0].severity) <= rank(pair[1].severity));
    }

    // 3. P0 #2, P1 #3, P1 #4, P2 #10 & P2 #11: Setup Run with `plan_cap = 1`, parked older Change B,
    //    newer Change C, manual M0 launch intent, Wait `schedule_loop` intent, and `WaitingForExternal` -> `Running`!
    const CAP1_WF: &str = r#"version: 2
id: cap1-fifo-v2
name: Cap-1 FIFO
workflow_family: bmad-agile
entry: execute_changes
delivery:
  branch_strategy: rebase_on_main
  merge_mode: squash
stages:
  - id: execute_changes
    label: "Execute Changes"
    kind: change_loop
    board_column: implement
    execution: dependency_dag
    max_concurrent_changes: 1
    stages:
      - id: implement
        label: "Implement"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 1
        transitions:
          pass: pr_wait
      - id: pr_wait
        label: "PR Wait"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 3
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 60
          config: {}
        transitions:
          merged_externally: $change_done
    transitions:
      all_merged: $completed
"#;
    {
        let s = store.lock().unwrap();
        s.upsert_node(&Node {
            id: NodeId::local(),
            label: "local".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: "/work".into(),
            projects_root: None,
            max_concurrent_stages: Some(4),
            provided_harnesses: vec![],
            health: NodeHealth {
                status: NodeStatus::Online,
                message: None,
                git_available: true,
                mux_available: true,
                harness_available: true,
                checked_at_ms: 1,
            },
        })
        .unwrap();
        s.upsert_persona(&ResolvedPersona {
            id: "careful-implementer".into(),
            name: "careful-implementer".into(),
            role: "role".into(),
            system_instructions: "inst".into(),
            models: vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::Low,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: None,
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        })
        .unwrap();
        s.create_project_with_repositories(
            &Project {
                id: "proj-fifo".into(),
                slug: "fifo".into(),
                name: "FIFO".into(),
                workflow_id: "cap1-fifo-v2".into(),
                memory_root: "/mem".into(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 1,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            },
            &[Repository {
                id: "repo-fifo".into(),
                project_id: "proj-fifo".into(),
                slug: "api".into(),
                local_path: "/tmp/api".into(),
                git_url: None,
                rel_path: None,
                default_branch: "main".into(),
                arch_role: "backend".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            }],
        )
        .unwrap();
        s.upsert_requirement(&Requirement {
            ephemeral: false,
            id: "req-fifo".into(),
            project_id: "proj-fifo".into(),
            slug: "req-fifo".into(),
            title: "FIFO test".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-fifo".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 1,
            preferred_workflow_params: Default::default(),
        })
        .unwrap();
        s.upsert_run(&Run {
            ephemeral: false,
            id: "run-fifo".into(),
            requirement_id: "req-fifo".into(),
            workflow_id: "cap1-fifo-v2".into(),
            workflow_yaml: CAP1_WF.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::WaitingForExternal,
            current_stage: "execute_changes".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        })
        .unwrap();
        s.upsert_plan(&Plan {
            id: "plan-fifo".into(),
            run_id: "run-fifo".into(),
            version: 1,
            implicit: false,
            status: PlanStatus::Active,
            summary: "FIFO".into(),
            plan_yaml: "plan_version: 1\nsummary: fifo\nchanges:\n  - id: b\n    title: B\n    target_repos: [api]\n  - id: c\n    title: C\n    target_repos: [api]\n".into(),
            delivery_override_json: None,
            created_at_ms: 1,
            approved_at_ms: Some(1),
        })
        .unwrap();
        for (cid, slug) in [("ch-b", "b"), ("ch-c", "c")] {
            s.upsert_change(&Change {
                id: cid.into(),
                run_id: "run-fifo".into(),
                plan_id: "plan-fifo".into(),
                slug: slug.into(),
                title: slug.into(),
                target_repos: vec!["repo-fifo".into()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws.clone(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::Queued,
                current_stage: None,
                review_cycle_count: 0,
                created_at_ms: 1,
                updated_at_ms: 1,
                merged_at_ms: None,
            })
            .unwrap();
        }
        // Older parked Change B (`started_at_ms = 10`) vs newer Change C (`started_at_ms = 20`)!
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-b".into(),
            run_id: "run-fifo".into(),
            change_id: Some("ch-b".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 10,
            ended_at_ms: None,
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-c".into(),
            run_id: "run-fifo".into(),
            change_id: Some("ch-c".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 20,
            ended_at_ms: None,
        })
        .unwrap();
        // Seed a manual M0 launch intent (`transition_reason = "manual_m0_launch"`)
        s.upsert_requirement(&Requirement {
            ephemeral: false,
            id: "req-manual".into(),
            project_id: "proj-fifo".into(),
            slug: "req-manual".into(),
            title: "Manual".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-fifo".into()],
            workflow_family: "default-sdlc-v1".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 5,
            preferred_workflow_params: Default::default(),
        })
        .unwrap();
        s.upsert_run(&Run {
            ephemeral: false,
            id: "run-manual".into(),
            requirement_id: "req-manual".into(),
            workflow_id: "default-sdlc-v1".into(),
            workflow_yaml: CAP1_WF.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Queued,
            current_stage: "implement".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 5,
            updated_at_ms: 5,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-manual".into(),
            run_id: "run-manual".into(),
            change_id: None,
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("manual_m0_launch".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 5,
            ended_at_ms: None,
        })
        .unwrap();

        // P0 #2: Automatic FIFO queue MUST strictly exclude `manual_m0_launch`!
        let fifo = s.list_eligible_queued_harness_attempts_fifo().unwrap();
        assert!(!fifo.iter().any(|a| a.id == "att-manual"));
        assert_eq!(
            fifo.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            vec!["att-b", "att-c"]
        );

        // P2 #10: `cleanup_manual_launch_atomic` archives Requirement & cancels Run/Attempt atomically!
        s.cleanup_manual_launch_atomic(
            "req-manual",
            "run-manual",
            "att-manual",
            StageAttemptStatus::Aborted,
            RunStatus::Cancelled,
            RequirementStatus::Archived,
            99,
        )
        .unwrap();
        assert_eq!(
            s.get_requirement("req-manual").unwrap().unwrap().status,
            RequirementStatus::Archived
        );
    }

    // P1 #3: Newer Change C CANNOT jump ahead of older parked Change B under `plan_cap = 1`!
    let jump = StageAdmissionController::admit_or_park(&store, "run-fifo", "att-c", 30).unwrap();
    assert_eq!(jump, AdmissionDecision::ParkedPlanCap { active: 0, cap: 1 });
    // Older Change B IS admitted!
    let older = StageAdmissionController::admit_or_park(&store, "run-fifo", "att-b", 31).unwrap();
    assert_eq!(older, AdmissionDecision::Admitted);

    // P2 #11: `finalize_stage_launch` transitions `RunStatus::WaitingForExternal` -> `Running`!
    {
        let s = store.lock().unwrap();
        s.finalize_stage_launch(
            "run-fifo",
            "att-b",
            &MuxHandle {
                node_id: NodeId::local(),
                mux_kind: MuxKind::Rex,
                session_id: "sess-1".into(),
                window_id: "win-1".into(),
                block_id: "blk-1".into(),
                session_label: "fifo-sess".into(),
            },
            32,
        )
        .unwrap();
        let run_after = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-fifo")
            .unwrap();
        assert_eq!(run_after.status, RunStatus::Running);
    }

    // P0 #1: Real admitted reservation + post-spawn quarantine survives `commit_change_loop_fanout_atomic`
    // AND `clear_stale_harness_admissions()` (count stays active, zero double-spawn possible)!
    {
        let s = store.lock().unwrap();
        // Complete `att-b` so `att-c` can obtain a REAL admitted reservation (`admitted_at_ms = Some(...)`)
        let mut att_b = s
            .list_stage_attempts(Some("run-fifo"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-b")
            .unwrap();
        att_b.status = StageAttemptStatus::Succeeded;
        att_b.ended_at_ms = Some(35);
        s.upsert_stage_attempt(&att_b).unwrap();
    }
    assert_eq!(
        StageAdmissionController::admit_or_park(&store, "run-fifo", "att-c", 36).unwrap(),
        AdmissionDecision::Admitted
    );
    {
        let s = store.lock().unwrap();
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            1
        );
        // Simulate post-spawn `finalize_stage_launch` failure quarantine!
        s.quarantine_post_spawn_failure_atomic("run-fifo", "att-c", Some("ch-c"), 40)
            .unwrap();
        // `commit_change_loop_fanout_atomic` MUST authoritatively reject overwriting the quarantined Run!
        let plan_fifo = s
            .list_plans(Some("run-fifo"))
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert!(
            s.commit_change_loop_fanout_atomic("run-fifo", &plan_fifo, &[], &[], true, 41)
                .is_err()
        );
        // Startup `clear_stale_harness_admissions()` MUST NOT release the quarantined reservation!
        assert_eq!(s.clear_stale_harness_admissions().unwrap(), 0);
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            1
        );
        // P0 #1: Even if a legacy launch caller invokes `record_attempt_launch_failure` on a
        // post-spawn quarantined reservation, its status stays `NeedsIntervention` with
        // `admitted_at_ms` intact and STILL occupies its Node slot!
        s.record_attempt_launch_failure("run-fifo", "att-c", 42)
            .unwrap();
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            1
        );
        let att_c_after = s
            .list_stage_attempts(Some("run-fifo"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-c")
            .unwrap();
        assert_eq!(att_c_after.status, StageAttemptStatus::NeedsIntervention);

        // P0 #2: A pending `"replan"` control action on a quarantined `NeedsIntervention` Run MUST
        // be rejected atomically by `consume_control_action_and_queue_attempt_atomic`!
        s.upsert_task_memory_entry(&TaskMemoryEntry {
            id: "tm-replan-q".into(),
            run_id: "run-fifo".into(),
            change_id: None,
            scope_kind: TaskMemoryScopeKind::Initiative,
            mem_key: "control/pending_action/replan".into(),
            revision: 1,
            content_sha256: "0".repeat(64),
            content: r#"{"kind":"replan"}"#.into(),
            updated_at_ms: 43,
        })
        .unwrap();
        let replan_att = StageAttempt {
            id: "att-replan-q".into(),
            run_id: "run-fifo".into(),
            change_id: None,
            stage_id: "plan".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Plan,
            stage_label: Some("Plan".into()),
            attempt_no: 2,
            parent_attempt_id: None,
            transition_reason: Some("auto_replan_v2".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 43,
            ended_at_ms: None,
        };
        assert!(
            !s.consume_control_action_and_queue_attempt_atomic(
                "run-fifo",
                "control/pending_action/replan",
                &replan_att,
                43,
            )
            .unwrap()
        );
        let run_q = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-fifo")
            .unwrap();
        assert_eq!(run_q.status, RunStatus::NeedsIntervention);
        assert!(
            s.list_task_memory_entries("run-fifo", None)
                .unwrap()
                .iter()
                .any(|e| e.mem_key == "control/pending_action/replan")
        );
        let ch_q = s
            .list_changes(Some("run-fifo"), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-c")
            .unwrap();
        assert_eq!(ch_q.status, ChangeStatus::NeedsIntervention);
    }

    // P1 #2: Incoming `manual_m0_launch` MUST respect strict Node FIFO precedence against older
    // eligible automatic work when `node_cap = 1`!
    {
        let s = store.lock().unwrap();
        let mut node = s.list_nodes().unwrap().pop().unwrap();
        // 1 quarantined reservation on local + 1 free slot -> set cap = 2 (1 remaining slot!)
        node.max_concurrent_stages = Some(2);
        s.upsert_node(&node).unwrap();
        for (req_id, run_id, att_id, started, reason) in [
            (
                "req-auto-older",
                "run-auto-older",
                "att-auto-older",
                100i64,
                None,
            ),
            (
                "req-man-newer",
                "run-man-newer",
                "att-man-newer",
                110i64,
                Some("manual_m0_launch".to_string()),
            ),
        ] {
            s.upsert_requirement(&Requirement {
                ephemeral: false,
                id: req_id.into(),
                project_id: "proj-fifo".into(),
                slug: req_id.into(),
                title: req_id.into(),
                description: "desc".into(),
                target_repo_ids: vec!["repo-fifo".into()],
                workflow_family: "bmad-agile".into(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: Default::default(),
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: None,
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: started,
                preferred_workflow_params: Default::default(),
            })
            .unwrap();
            s.upsert_run(&Run {
                ephemeral: false,
                id: run_id.into(),
                requirement_id: req_id.into(),
                workflow_id: "cap1-fifo-v2".into(),
                workflow_yaml: CAP1_WF.into(),
                auto_merge_when_green: false,
                harness_id: DEFAULT_HARNESS_ID.into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: None,
                status: RunStatus::Queued,
                current_stage: "implement".into(),
                intervention_reason: None,
                workspace: ws.clone(),
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: started,
                updated_at_ms: started,
                workflow_params: Default::default(),
                pinned_delivery_modes: Default::default(),
            })
            .unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: att_id.into(),
                run_id: run_id.into(),
                change_id: None,
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Implement".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: reason,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("careful-implementer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Queued,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: started,
                ended_at_ms: None,
            })
            .unwrap();
        }
    }
    // Newer manual launch CANNOT jump ahead of older eligible automatic attempt on the same Node!
    assert_eq!(
        StageAdmissionController::admit_or_park(&store, "run-man-newer", "att-man-newer", 120)
            .unwrap(),
        AdmissionDecision::ParkedNodeCap { active: 1, cap: 2 }
    );
    // Older automatic attempt IS admitted!
    assert_eq!(
        StageAdmissionController::admit_or_park(&store, "run-auto-older", "att-auto-older", 121)
            .unwrap(),
        AdmissionDecision::Admitted
    );

    // P1 #3 & P1 #4: Verify ALL THREE replenishment persistence paths + flat-workflow guard:
    // (a) Harness->Wait (`transition_completed_attempt_to_external_wait_atomic`) with `record_sched=true`,
    // (b) Harness->Human (`transition_completed_attempt_to_human_gate_atomic`) with `record_sched=true`,
    // (c) Human->Wait (`consume_human_stage_decision_to_wait_atomic`) with `record_sched=true` + flat-workflow check!
    {
        let s = store.lock().unwrap();
        // Reset `run-fifo` to Running and set `att-b` as unconsumed Succeeded for Harness->Wait
        s.update_run_status("run-fifo", RunStatus::Running, None, 200)
            .unwrap();
        let mut att_b = s
            .list_stage_attempts(Some("run-fifo"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-b")
            .unwrap();
        att_b.verdict = Some(StageVerdict::Pass);
        s.upsert_stage_attempt(&att_b).unwrap();
        let wait_att = StageAttempt {
            id: "att-b-wait".into(),
            run_id: "run-fifo".into(),
            change_id: Some("ch-b".into()),
            stage_id: "pr_wait".into(),
            stage_kind: StageKind::Wait,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("PR Wait".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-b".into()),
            transition_reason: Some("pass".into()),
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForExternal,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 205,
            ended_at_ms: None,
        };
        let ext_wait = ExternalWait {
            id: "wait-b".into(),
            run_id: "run-fifo".into(),
            attempt_id: "att-b-wait".into(),
            plugin_id: "pr-sensor".into(),
            status: ExternalWaitStatus::Pending,
            sensor_config_json: "{}".into(),
            created_at_ms: 205,
            resolved_at_ms: None,
            consumed_at_ms: None,
        };
        s.transition_completed_attempt_to_external_wait_atomic(
            "run-fifo", "att-b", &wait_att, &ext_wait, true, 205,
        )
        .unwrap();
        assert!(
            s.list_task_memory_entries("run-fifo", None)
                .unwrap()
                .iter()
                .any(|e| e.mem_key == "control/pending_action/schedule_loop")
        );

        // (b) Harness->Human replenishment (P1 #3): entering a Change-scoped Human stage also persists `schedule_loop`!
        s.delete_task_memory_entry_by_key("run-fifo", None, "control/pending_action/schedule_loop")
            .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-b-impl2".into(),
            run_id: "run-fifo".into(),
            change_id: Some("ch-b".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 2,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: 210,
            ended_at_ms: Some(211),
        })
        .unwrap();
        let hum_att = StageAttempt {
            id: "att-b-hum".into(),
            run_id: "run-fifo".into(),
            change_id: Some("ch-b".into()),
            stage_id: "pr_signoff".into(),
            stage_kind: StageKind::Human,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("PR Signoff".into()),
            attempt_no: 1,
            parent_attempt_id: Some("att-b-impl2".into()),
            transition_reason: Some("pass".into()),
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForHuman,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 212,
            ended_at_ms: None,
        };
        let hum_gate = GateRecord {
            id: "gate-b-hum".into(),
            run_id: "run-fifo".into(),
            attempt_id: "att-b-hum".into(),
            gate_type: GateType::HumanStageDecision,
            status: GateStatus::Pending,
            request: GatePayload::HumanStageDecision {
                stage_id: "pr_signoff".into(),
                stage_label: Some("PR Signoff".into()),
                prompt: Some("Push PR?".into()),
                artifact_ids: vec![],
                transitions: vec!["approve".into()],
                allow_plan_edit: false,
                concurrency_review_required: false,
            },
            response: None,
            created_at_ms: 212,
            resolved_at_ms: None,
        };
        s.transition_completed_attempt_to_human_gate_atomic(
            "run-fifo",
            "att-b-impl2",
            &hum_att,
            &hum_gate,
            true,
            212,
        )
        .unwrap();
        assert!(
            s.list_task_memory_entries("run-fifo", None)
                .unwrap()
                .iter()
                .any(|e| e.mem_key == "control/pending_action/schedule_loop")
        );

        // (c) Human->Wait (`consume_human_stage_decision_to_wait_atomic`) persists `schedule_loop` when true!
        s.delete_task_memory_entry_by_key("run-fifo", None, "control/pending_action/schedule_loop")
            .unwrap();
        s.resolve_gate(
            "gate-b-hum",
            &serde_json::json!({ "transition": "approve" }),
            215,
        )
        .unwrap();
        let wait_att2 = StageAttempt {
            id: "att-b-wait2".into(),
            run_id: "run-fifo".into(),
            change_id: Some("ch-b".into()),
            stage_id: "pr_wait".into(),
            stage_kind: StageKind::Wait,
            board_column: SemanticBoardColumn::PrAndMerge,
            stage_label: Some("PR Wait".into()),
            attempt_no: 2,
            parent_attempt_id: Some("att-b-hum".into()),
            transition_reason: Some("human:approve".into()),
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForExternal,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 216,
            ended_at_ms: None,
        };
        let ext_wait2 = ExternalWait {
            id: "wait-b2".into(),
            run_id: "run-fifo".into(),
            attempt_id: "att-b-wait2".into(),
            plugin_id: "pr-sensor".into(),
            status: ExternalWaitStatus::Pending,
            sensor_config_json: "{}".into(),
            created_at_ms: 216,
            resolved_at_ms: None,
            consumed_at_ms: None,
        };
        s.consume_human_stage_decision_to_wait_atomic(
            "run-fifo",
            "gate-b-hum",
            &wait_att2,
            &ext_wait2,
            None,
            true,
            216,
        )
        .unwrap();
        assert!(
            s.list_task_memory_entries("run-fifo", None)
                .unwrap()
                .iter()
                .any(|e| e.mem_key == "control/pending_action/schedule_loop")
        );

        // Flat workflow check (`bugfix-fast-v2` has NO `StageKind::ChangeLoop` stage -> never schedules loop!)
        let flat_wf =
            factory_engine::parse_and_validate_workflow_v2(factory_engine::BUGFIX_FAST_V2_YAML)
                .unwrap();
        assert!(
            !flat_wf
                .stages
                .iter()
                .any(|st| st.kind == StageKind::ChangeLoop)
        );
    }
}

#[tokio::test]
async fn phase3_pass5_spawn_crash_boundary_open_human_predicate_and_flat_workflows() {
    use std::sync::Arc;

    let store = Mutex::new(FactoryStore::open_in_memory().unwrap());
    let ws = RequirementWorkspace::new(
        "/work/p/p5",
        vec![RepoWorktree {
            repo_id: "repo-p5".into(),
            slug: "api".into(),
            path: "/work/p/p5/repos/api".into(),
            branch: "factory/p5".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    const NONEDIT_LOOP_WF: &str = r#"version: 2
id: nonedit-loop-v2
name: Non-editable ChangeLoop Signoff
workflow_family: bmad-agile
entry: gate_before_loop
delivery:
  branch_strategy: rebase_on_main
  merge_mode: squash
stages:
  - id: gate_before_loop
    label: "Signoff (Non-editable)"
    kind: human
    board_column: plan
    allow_plan_edit: false
    transitions:
      approve: execute_changes
      cancel: $cancelled
  - id: execute_changes
    label: "Execute Changes"
    kind: change_loop
    board_column: implement
    execution: dependency_dag
    max_concurrent_changes: 1
    concurrency_policy: block_on_overlap
    stages:
      - id: implement
        label: "Implement"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 1
        transitions:
          pass: $change_done
    transitions:
      all_merged: $completed
"#;

    // 1. P0 #1: Distinguish demonstrably pre-spawn crash (`spawn_started_at_ms = NULL`) from
    //    ambiguous crash across the `spawn_block` / `finalize_stage_launch` boundary (`spawn_started_at_ms IS NOT NULL`)!
    {
        let s = store.lock().unwrap();
        s.upsert_node(&Node {
            id: NodeId::local(),
            label: "local".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: "/work".into(),
            projects_root: None,
            max_concurrent_stages: Some(4),
            provided_harnesses: vec![],
            health: NodeHealth {
                status: NodeStatus::Online,
                message: None,
                git_available: true,
                mux_available: true,
                harness_available: true,
                checked_at_ms: 1,
            },
        })
        .unwrap();
        s.upsert_persona(&ResolvedPersona {
            id: "careful-implementer".into(),
            name: "careful-implementer".into(),
            role: "role".into(),
            system_instructions: "inst".into(),
            models: vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::Low,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: None,
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        })
        .unwrap();
        s.create_project_with_repositories(
            &Project {
                id: "proj-p5".into(),
                slug: "p5".into(),
                name: "P5".into(),
                workflow_id: "nonedit-loop-v2".into(),
                memory_root: "/mem".into(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 1,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            },
            &[Repository {
                id: "repo-p5".into(),
                project_id: "proj-p5".into(),
                slug: "api".into(),
                local_path: "/tmp/api".into(),
                git_url: None,
                rel_path: None,
                default_branch: "main".into(),
                arch_role: "backend".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            }],
        )
        .unwrap();
        for (req_id, run_id, wf_id, wf_yaml, att_id) in [
            (
                "req-pre",
                "run-pre",
                "nonedit-loop-v2",
                NONEDIT_LOOP_WF,
                "att-pre",
            ),
            (
                "req-mid",
                "run-mid",
                "nonedit-loop-v2",
                NONEDIT_LOOP_WF,
                "att-mid",
            ),
        ] {
            s.upsert_requirement(&Requirement {
                ephemeral: false,
                id: req_id.into(),
                project_id: "proj-p5".into(),
                slug: req_id.into(),
                title: req_id.into(),
                description: "desc".into(),
                target_repo_ids: vec!["repo-p5".into()],
                workflow_family: "bmad-agile".into(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: Default::default(),
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: None,
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: 10,
                preferred_workflow_params: Default::default(),
            })
            .unwrap();
            s.upsert_run(&Run {
                ephemeral: false,
                id: run_id.into(),
                requirement_id: req_id.into(),
                workflow_id: wf_id.into(),
                workflow_yaml: wf_yaml.into(),
                auto_merge_when_green: false,
                harness_id: DEFAULT_HARNESS_ID.into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: None,
                status: RunStatus::Running,
                current_stage: "implement".into(),
                intervention_reason: None,
                workspace: ws.clone(),
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: 10,
                updated_at_ms: 10,
                workflow_params: Default::default(),
                pinned_delivery_modes: Default::default(),
            })
            .unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: att_id.into(),
                run_id: run_id.into(),
                change_id: None,
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Implement".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("careful-implementer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Queued,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: 10,
                ended_at_ms: None,
            })
            .unwrap();
        }
    }
    assert_eq!(
        StageAdmissionController::admit_or_park(&store, "run-pre", "att-pre", 20).unwrap(),
        AdmissionDecision::Admitted
    );
    assert_eq!(
        StageAdmissionController::admit_or_park(&store, "run-mid", "att-mid", 21).unwrap(),
        AdmissionDecision::Admitted
    );
    {
        let s = store.lock().unwrap();
        // Only `att-mid` crossed the spawn boundary (`mark_harness_spawn_started_atomic`), then crashed BEFORE `finalize_stage_launch`!
        assert_eq!(
            s.mark_harness_spawn_started_atomic("run-mid", "att-mid", 22)
                .unwrap(),
            factory_store::SpawnStartOutcome::Marked
        );
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            2
        );

        // Simulated daemon restart!
        // - `att-pre` (`spawn_started_at_ms IS NULL`) is cleanly reclaimed (count = 1),
        // - `att-mid` (`spawn_started_at_ms IS NOT NULL`) is quarantined fail-closed (`NeedsIntervention`)
        //   AND retains its occupied Node slot so NO duplicate Rex block can EVER be spawned!
        assert_eq!(s.clear_stale_harness_admissions().unwrap(), 1);
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            1
        );
        let mid_run = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-mid")
            .unwrap();
        assert_eq!(mid_run.status, RunStatus::NeedsIntervention);
        let mid_att = s
            .list_stage_attempts(Some("run-mid"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-mid")
            .unwrap();
        assert_eq!(mid_att.status, StageAttemptStatus::NeedsIntervention);
        // `att-pre` stays eligible in FIFO queue while `att-mid` is completely excluded!
        let fifo = s.list_eligible_queued_harness_attempts_fifo().unwrap();
        assert!(fifo.iter().any(|a| a.id == "att-pre"));
        assert!(!fifo.iter().any(|a| a.id == "att-mid"));
    }

    // 2. P1 #3: Exported `open_human_stage_decision` computes canonical `concurrency_review_required = true`
    //    on a non-editable (`allow_plan_edit: false`) Human stage entering a `ChangeLoop` with ZERO artifacts!
    let nonedit_wf = factory_engine::parse_and_validate_workflow_v2(NONEDIT_LOOP_WF).unwrap();
    let gate_stage = nonedit_wf
        .stages
        .iter()
        .find(|st| st.id == "gate_before_loop")
        .unwrap();
    let (_att_ne, gate_ne) = factory_engine::open_human_stage_decision(
        &store,
        "run-pre",
        None,
        gate_stage,
        None,
        Some("signoff"),
        vec![],
        50,
    )
    .unwrap();
    match gate_ne.request {
        GatePayload::HumanStageDecision {
            allow_plan_edit,
            concurrency_review_required,
            ..
        } => {
            assert!(!allow_plan_edit);
            assert!(concurrency_review_required);
        }
        other => panic!("expected HumanStageDecision, got {other:?}"),
    }

    // 3. P2 #4: Real engine transitions (`FactoryEngine::advance_after_human_stage_decision`) on
    //    BOTH flat workflows (`bugfix-fast-v2` and `doc-sync-v2`) entering Wait MUST NOT enqueue
    //    an impossible `control/pending_action/schedule_loop` intent!
    let base_dir = std::env::temp_dir().join(format!(
        "factory-phase3-flat-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let transport: Arc<dyn factory_transport::NodeTransport> =
        Arc::new(factory_transport::LocalTransport::new(NodeId::local()));
    let mux: Arc<dyn factory_mux::MultiplexerAdapter> = Arc::new(factory_mux::RexAdapter::local());
    let harness = Arc::new(factory_harness::PiHarnessAdapter::new());
    let engine = FactoryEngine::new(
        transport,
        mux,
        harness,
        base_dir.clone(),
        Some(base_dir.join("bridge.ts")),
    );

    for (idx, (wf_id, wf_yaml, human_stage, wait_transition)) in [
        (
            "bugfix-fast-v2",
            factory_engine::BUGFIX_FAST_V2_YAML,
            "pr_signoff",
            "approve",
        ),
        (
            "doc-sync-v2",
            factory_engine::DOC_SYNC_V2_YAML,
            "pr_signoff",
            "approve",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let wf_spec = factory_engine::parse_and_validate_workflow_v2(wf_yaml).unwrap();
        // Add a custom synthetic flat workflow variant where a Human stage transitions straight into `pr_wait`
        // (matching the exact `Human -> Wait` engine path in `advance_after_human_stage_decision`)!
        let flat_human_to_wait_yaml = format!(
            r#"version: 2
id: {wf_id}-humwait
name: Flat Human->Wait ({wf_id})
workflow_family: {}
entry: {human_stage}
delivery:
  branch_strategy: rebase_on_main
  merge_mode: squash
stages:
  - id: {human_stage}
    label: "PR Signoff"
    kind: human
    board_column: pr_and_merge
    transitions:
      {wait_transition}: pr_wait
  - id: pr_wait
    label: "PR Wait"
    kind: wait
    board_column: pr_and_merge
    max_cycles: 3
    sensor:
      plugin: pr-sensor
      poll_interval_secs: 60
      config: {{}}
    transitions:
      merged_externally: $completed
"#,
            wf_spec.workflow_family
        );
        let run_id = format!("run-flat-{idx}");
        let req_id = format!("req-flat-{idx}");
        let plan_id = format!("plan-flat-{idx}");
        let ch_id = format!("ch-flat-{idx}");
        let att_id = format!("att-flat-hum-{idx}");
        let gate_id = format!("gate-flat-hum-{idx}");
        {
            let s = store.lock().unwrap();
            s.upsert_requirement(&Requirement {
                ephemeral: false,
                id: req_id.clone(),
                project_id: "proj-p5".into(),
                slug: req_id.clone(),
                title: req_id.clone(),
                description: "flat desc".into(),
                target_repo_ids: vec!["repo-p5".into()],
                workflow_family: wf_spec.workflow_family.clone(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: Default::default(),
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: None,
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: 100,
                preferred_workflow_params: Default::default(),
            })
            .unwrap();
            s.upsert_run(&Run {
                ephemeral: false,
                id: run_id.clone(),
                requirement_id: req_id,
                workflow_id: format!("{wf_id}-humwait"),
                workflow_yaml: flat_human_to_wait_yaml,
                auto_merge_when_green: false,
                harness_id: DEFAULT_HARNESS_ID.into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: None,
                status: RunStatus::WaitingForHuman,
                current_stage: human_stage.into(),
                intervention_reason: None,
                workspace: ws.clone(),
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: 100,
                updated_at_ms: 100,
                workflow_params: Default::default(),
                pinned_delivery_modes: Default::default(),
            })
            .unwrap();
            s.upsert_plan(&Plan {
                id: plan_id.clone(),
                run_id: run_id.clone(),
                version: 1,
                implicit: true,
                status: PlanStatus::Active,
                summary: "Implicit singleton".into(),
                plan_yaml: "plan_version: 1\nsummary: flat\nchanges:\n  - id: ch-flat\n    title: Flat\n    target_repos: [api]\n".into(),
                delivery_override_json: None,
                created_at_ms: 100,
                approved_at_ms: Some(100),
            })
            .unwrap();
            s.upsert_change(&Change {
                id: ch_id.clone(),
                run_id: run_id.clone(),
                plan_id,
                slug: "ch-flat".into(),
                title: "Flat".into(),
                target_repos: vec!["repo-p5".into()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws.clone(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::WaitingForHuman,
                current_stage: Some(human_stage.into()),
                review_cycle_count: 0,
                created_at_ms: 100,
                updated_at_ms: 100,
                merged_at_ms: None,
            })
            .unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: att_id.clone(),
                run_id: run_id.clone(),
                change_id: Some(ch_id),
                stage_id: human_stage.into(),
                stage_kind: StageKind::Human,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("PR Signoff".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: None,
                harness_id: None,
                persona_id: None,
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::WaitingForHuman,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: 100,
                ended_at_ms: None,
            })
            .unwrap();
            s.register_gate_request(&GateRecord {
                id: gate_id.clone(),
                run_id: run_id.clone(),
                attempt_id: att_id,
                gate_type: GateType::HumanStageDecision,
                status: GateStatus::Pending,
                request: GatePayload::HumanStageDecision {
                    stage_id: human_stage.into(),
                    stage_label: Some("PR Signoff".into()),
                    prompt: Some("Wait for PR?".into()),
                    artifact_ids: vec![],
                    transitions: vec![wait_transition.into()],
                    allow_plan_edit: false,
                    concurrency_review_required: false,
                },
                response: None,
                created_at_ms: 100,
                resolved_at_ms: None,
            })
            .unwrap();
            s.resolve_gate(
                &gate_id,
                &serde_json::json!({ "transition": wait_transition }),
                105,
            )
            .unwrap();
        }
        let outcome = engine
            .advance_after_human_stage_decision(&store, &run_id, &gate_id)
            .await
            .unwrap();
        assert_eq!(outcome.launched_attempt.unwrap().stage_id, "pr_wait");
        // Flat workflow MUST NOT persist an impossible `control/pending_action/schedule_loop`!
        let s = store.lock().unwrap();
        assert!(
            !s.list_task_memory_entries(&run_id, None)
                .unwrap()
                .iter()
                .any(|e| e.mem_key == "control/pending_action/schedule_loop")
        );
    }
}

#[tokio::test]
async fn phase3_pass6_ambiguous_mux_invalid_json_quarantines_change_and_confirmed_exit_frees_slot()
{
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use factory_mux::{BlockStatus, MultiplexerAdapter, MuxError, MuxHealth, MuxResult};

    struct AmbiguousInvalidJsonMux {
        spawn_calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl MultiplexerAdapter for AmbiguousInvalidJsonMux {
        fn kind(&self) -> MuxKind {
            MuxKind::Rex
        }
        async fn check_available(&self) -> MuxResult<MuxHealth> {
            Ok(MuxHealth {
                kind: MuxKind::Rex,
                available: true,
                version: Some("mock".into()),
                message: None,
            })
        }
        async fn ensure_session(&self, label: &str, _cwd: &str) -> MuxResult<String> {
            Ok(format!("sess-{label}"))
        }
        async fn spawn_block(&self, _session_id: &str, _spec: SpawnSpec) -> MuxResult<MuxHandle> {
            // Simulate `rex window new` succeeding in creating a live block, then returning corrupt JSON!
            self.spawn_calls.fetch_add(1, Ordering::SeqCst);
            Err(MuxError::InvalidJson {
                command: "rex window new".into(),
                message: "truncated stdout after window creation".into(),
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
            Ok(String::new())
        }
        async fn send_input(
            &self,
            _handle: &MuxHandle,
            _text: &str,
            _submit: bool,
        ) -> MuxResult<()> {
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
            _client_id: Option<&str>,
            _handle: &MuxHandle,
        ) -> MuxResult<FocusOutcome> {
            Ok(FocusOutcome::ManualHint {
                reason: "mock".into(),
                cli_command: "rex attach".into(),
            })
        }
    }

    let base_dir = std::env::temp_dir().join(format!(
        "factory-phase3-p6-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let work_repo = base_dir.join("repo-api");
    let mem_dir = base_dir.join("mem");
    std::fs::create_dir_all(&work_repo).unwrap();
    std::fs::create_dir_all(&mem_dir).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.email", "test@factory.local"][..],
        &["config", "user.name", "Factory Test"][..],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(&work_repo)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(work_repo.join("README.md"), "# api\n").unwrap();
    for args in [&["add", "."][..], &["commit", "-m", "init"][..]] {
        assert!(
            std::process::Command::new("git")
                .current_dir(&work_repo)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    let store = Mutex::new(FactoryStore::open_in_memory().unwrap());
    let ws = RequirementWorkspace::new(
        base_dir.to_string_lossy(),
        vec![RepoWorktree {
            repo_id: "repo-p6".into(),
            slug: "api".into(),
            path: work_repo.to_string_lossy().into_owned(),
            branch: "factory/p6".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    const P6_WF: &str = r#"version: 2
id: p6-fault-v2
name: P6 Fault Injection
workflow_family: bmad-agile
entry: execute_changes
delivery:
  branch_strategy: rebase_on_main
  merge_mode: squash
stages:
  - id: execute_changes
    label: "Execute Changes"
    kind: change_loop
    board_column: implement
    execution: dependency_dag
    max_concurrent_changes: 1
    stages:
      - id: implement
        label: "Implement"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 1
        transitions:
          pass: $change_done
    transitions:
      all_merged: $completed
"#;

    {
        let s = store.lock().unwrap();
        s.upsert_node(&Node {
            id: NodeId::local(),
            label: "local".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: base_dir.to_string_lossy().into_owned(),
            projects_root: None,
            max_concurrent_stages: Some(1),
            provided_harnesses: vec![],
            health: NodeHealth {
                status: NodeStatus::Online,
                message: None,
                git_available: true,
                mux_available: true,
                harness_available: true,
                checked_at_ms: 1,
            },
        })
        .unwrap();
        s.upsert_persona(&ResolvedPersona {
            id: "careful-implementer".into(),
            name: "careful-implementer".into(),
            role: "role".into(),
            system_instructions: "inst".into(),
            models: vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::Low,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: None,
            skills: vec![],
            extensions: vec![],
            mcp_allowlist: McpAllowlist::default(),
        })
        .unwrap();
        s.create_project_with_repositories(
            &Project {
                id: "proj-p6".into(),
                slug: "p6".into(),
                name: "P6".into(),
                workflow_id: "p6-fault-v2".into(),
                memory_root: mem_dir.to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 1,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            },
            &[Repository {
                id: "repo-p6".into(),
                project_id: "proj-p6".into(),
                slug: "api".into(),
                local_path: work_repo.to_string_lossy().into_owned(),
                git_url: None,
                rel_path: None,
                default_branch: "main".into(),
                arch_role: "backend".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            }],
        )
        .unwrap();
        s.upsert_requirement(&Requirement {
            ephemeral: false,
            id: "req-p6".into(),
            project_id: "proj-p6".into(),
            slug: "req-p6".into(),
            title: "P6 Fault".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-p6".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 1,
            preferred_workflow_params: Default::default(),
        })
        .unwrap();
        s.upsert_run(&Run {
            ephemeral: false,
            id: "run-p6".into(),
            requirement_id: "req-p6".into(),
            workflow_id: "p6-fault-v2".into(),
            workflow_yaml: P6_WF.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Running,
            current_stage: "execute_changes".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        })
        .unwrap();
        s.upsert_plan(&Plan {
            id: "plan-p6".into(),
            run_id: "run-p6".into(),
            version: 1,
            implicit: false,
            status: PlanStatus::Active,
            summary: "P6".into(),
            plan_yaml: "plan_version: 1\nsummary: p6\nchanges:\n  - id: ch-p6\n    title: Ch P6\n    target_repos: [api]\n".into(),
            delivery_override_json: None,
            created_at_ms: 1,
            approved_at_ms: Some(1),
        })
        .unwrap();
        s.upsert_change(&Change {
            id: "ch-p6".into(),
            run_id: "run-p6".into(),
            plan_id: "plan-p6".into(),
            slug: "ch-p6".into(),
            title: "Ch P6".into(),
            target_repos: vec!["repo-p6".into()],
            depends_on: vec![],
            acceptance_criteria: vec![],
            workspace: ws.clone(),
            branch_strategy: BranchStrategy::RebaseOnMain,
            status: ChangeStatus::Queued,
            current_stage: Some("implement".into()),
            review_cycle_count: 0,
            created_at_ms: 1,
            updated_at_ms: 1,
            merged_at_ms: None,
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-p6".into(),
            run_id: "run-p6".into(),
            change_id: Some("ch-p6".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 10,
            ended_at_ms: None,
        })
        .unwrap();
    }

    let spawn_calls = Arc::new(AtomicUsize::new(0));
    let transport: Arc<dyn factory_transport::NodeTransport> =
        Arc::new(factory_transport::LocalTransport::new(NodeId::local()));
    let mux: Arc<dyn MultiplexerAdapter> = Arc::new(AmbiguousInvalidJsonMux {
        spawn_calls: spawn_calls.clone(),
    });
    let harness = Arc::new(factory_harness::PiHarnessAdapter::new());
    let engine = FactoryEngine::new(transport, mux, harness, base_dir.clone(), None);

    // 1. P0: Ambiguous `MuxError::InvalidJson` after crossing `spawn_block` MUST quarantine
    //    Attempt + Run + Change as `NeedsIntervention` while RETAINING Node occupancy (zero retry)!
    let res = engine
        .launch_queued_v2_attempt(&store, "run-p6", "att-p6")
        .await;
    let err = res.expect_err("expected InvalidJson mux error");
    assert_eq!(
        spawn_calls.load(Ordering::SeqCst),
        1,
        "spawn_block was not reached; got error: {err:?}"
    );
    {
        let s = store.lock().unwrap();
        let att = s
            .list_stage_attempts(Some("run-p6"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-p6")
            .unwrap();
        assert_eq!(att.status, StageAttemptStatus::NeedsIntervention);
        let run = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-p6")
            .unwrap();
        assert_eq!(run.status, RunStatus::NeedsIntervention);
        let ch = s
            .list_changes(Some("run-p6"), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-p6")
            .unwrap();
        assert_eq!(ch.status, ChangeStatus::NeedsIntervention);
        // P1 #3: Ambiguous Change-scoped reservation MUST stay counted in BOTH Plan occupancy branches!
        assert_eq!(
            s.count_active_changes_in_plan("plan-p6", false, None)
                .unwrap(),
            1
        );
        assert_eq!(
            s.count_active_changes_in_plan("plan-p6", true, None)
                .unwrap(),
            1
        );
        // P1 #3: Sibling Change worker gate registration & delivery MUST NOT overwrite Run `NeedsIntervention`!
        s.upsert_change(&Change {
            id: "ch-p6-sib".into(),
            run_id: "run-p6".into(),
            plan_id: "plan-p6".into(),
            slug: "ch-p6-sib".into(),
            title: "Sibling".into(),
            target_repos: vec!["repo-p6".into()],
            depends_on: vec![],
            acceptance_criteria: vec![],
            workspace: ws.clone(),
            branch_strategy: BranchStrategy::RebaseOnMain,
            status: ChangeStatus::Running,
            current_stage: Some("implement".into()),
            review_cycle_count: 0,
            created_at_ms: 15,
            updated_at_ms: 15,
            merged_at_ms: None,
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-p6-sib".into(),
            run_id: "run-p6".into(),
            change_id: Some("ch-p6-sib".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Running,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 15,
            ended_at_ms: None,
        })
        .unwrap();
        let sib_gate = GateRecord {
            id: "gate-p6-sib-ask".into(),
            run_id: "run-p6".into(),
            attempt_id: "att-p6-sib".into(),
            gate_type: GateType::Ask,
            status: GateStatus::Pending,
            request: GatePayload::Ask {
                questions: vec![AskQuestion {
                    id: "q-confirm".into(),
                    question: "Proceed?".into(),
                    context: None,
                    multi_select: false,
                    options: vec![
                        AskOption {
                            label: "Yes".into(),
                            description: Some("Continue".into()),
                            recommended: true,
                            tradeoffs: vec![],
                        },
                        AskOption {
                            label: "No".into(),
                            description: Some("Stop".into()),
                            recommended: false,
                            tradeoffs: vec![],
                        },
                    ],
                }],
            },
            response: None,
            created_at_ms: 20,
            resolved_at_ms: None,
        };
        let _ = s.register_gate_and_transition(&sib_gate, 20).unwrap();
        let run_after_reg = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-p6")
            .unwrap();
        assert_eq!(run_after_reg.status, RunStatus::NeedsIntervention);
        s.resolve_gate(
            "gate-p6-sib-ask",
            &serde_json::json!({ "answers": ["Yes"] }),
            21,
        )
        .unwrap();
        s.mark_gate_delivered("gate-p6-sib-ask", 22).unwrap();
        let run_after_deliv = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-p6")
            .unwrap();
        assert_eq!(run_after_deliv.status, RunStatus::NeedsIntervention);
        // Occupied Node slot MUST remain 2 (`att-p6` quarantined + `att-p6-sib` running) AND
        // survive startup `clear_stale_harness_admissions()`!
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            2
        );
        assert_eq!(s.clear_stale_harness_admissions().unwrap(), 0);
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            2
        );
        assert!(
            !s.list_eligible_queued_harness_attempts_fifo()
                .unwrap()
                .iter()
                .any(|a| a.id == "att-p6")
        );
    }

    // 2. P1: Confirmed exited/missing harness (after `finalize_stage_launch` succeeded!) MUST
    //    immediately release Node capacity under `max_concurrent_stages = 1` so unrelated Run B admits!
    let store2 = Mutex::new(FactoryStore::open_in_memory().unwrap());
    {
        let s = store2.lock().unwrap();
        s.upsert_node(&Node {
            id: NodeId::local(),
            label: "local".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: base_dir.to_string_lossy().into_owned(),
            projects_root: None,
            max_concurrent_stages: Some(1),
            provided_harnesses: vec![],
            health: NodeHealth {
                status: NodeStatus::Online,
                message: None,
                git_available: true,
                mux_available: true,
                harness_available: true,
                checked_at_ms: 1,
            },
        })
        .unwrap();
        s.upsert_persona(&ResolvedPersona {
            id: "careful-implementer".into(),
            name: "careful-implementer".into(),
            role: "role".into(),
            system_instructions: "inst".into(),
            models: vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::Low,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: None,
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        })
        .unwrap();
        s.create_project_with_repositories(
            &Project {
                id: "proj-exit".into(),
                slug: "exit".into(),
                name: "Exit".into(),
                workflow_id: "p6-fault-v2".into(),
                memory_root: mem_dir.to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 1,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            },
            &[Repository {
                id: "repo-exit".into(),
                project_id: "proj-exit".into(),
                slug: "api".into(),
                local_path: work_repo.to_string_lossy().into_owned(),
                git_url: None,
                rel_path: None,
                default_branch: "main".into(),
                arch_role: "backend".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            }],
        )
        .unwrap();
        for (req_id, run_id, att_id, started) in [
            ("req-ex-1", "run-ex-1", "att-ex-1", 10i64),
            ("req-ex-2", "run-ex-2", "att-ex-2", 20i64),
        ] {
            s.upsert_requirement(&Requirement {
                ephemeral: false,
                id: req_id.into(),
                project_id: "proj-exit".into(),
                slug: req_id.into(),
                title: req_id.into(),
                description: "desc".into(),
                target_repo_ids: vec!["repo-exit".into()],
                workflow_family: "bmad-agile".into(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: Default::default(),
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: None,
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: started,
                preferred_workflow_params: Default::default(),
            })
            .unwrap();
            s.upsert_run(&Run {
                ephemeral: false,
                id: run_id.into(),
                requirement_id: req_id.into(),
                workflow_id: "p6-fault-v2".into(),
                workflow_yaml: P6_WF.into(),
                auto_merge_when_green: false,
                harness_id: DEFAULT_HARNESS_ID.into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: None,
                status: RunStatus::Queued,
                current_stage: "implement".into(),
                intervention_reason: None,
                workspace: ws.clone(),
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: started,
                updated_at_ms: started,
                workflow_params: Default::default(),
                pinned_delivery_modes: Default::default(),
            })
            .unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: att_id.into(),
                run_id: run_id.into(),
                change_id: None,
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Implement".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("careful-implementer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Queued,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: started,
                ended_at_ms: None,
            })
            .unwrap();
        }
    }
    assert_eq!(
        StageAdmissionController::admit_or_park(&store2, "run-ex-1", "att-ex-1", 30).unwrap(),
        AdmissionDecision::Admitted
    );
    {
        let s = store2.lock().unwrap();
        // Finalize launch (clears `admitted_at_ms`, attaches `mux_handle`, sets `Running`)!
        s.finalize_stage_launch(
            "run-ex-1",
            "att-ex-1",
            &MuxHandle {
                node_id: NodeId::local(),
                mux_kind: MuxKind::Rex,
                session_id: "sess-ex".into(),
                window_id: "win-ex".into(),
                block_id: "blk-ex".into(),
                session_label: "ex".into(),
            },
            31,
        )
        .unwrap();
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            1
        );
        // First simulate LIVE `NeedsIntervention` (e.g. invalid artifact metadata while the harness
        // is STILL running — NO confirmed process exit yet!): Node slot MUST stay occupied (1)!
        let mut att1 = s
            .list_stage_attempts(Some("run-ex-1"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-ex-1")
            .unwrap();
        att1.status = StageAttemptStatus::NeedsIntervention;
        s.upsert_stage_attempt(&att1).unwrap();
        s.update_run_status("run-ex-1", RunStatus::NeedsIntervention, None, 33)
            .unwrap();
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            1
        );
    }
    // While Run 1's `NeedsIntervention` harness is STILL alive, unrelated Run 2 MUST be parked!
    assert_eq!(
        StageAdmissionController::admit_or_park(&store2, "run-ex-2", "att-ex-2", 34).unwrap(),
        AdmissionDecision::ParkedNodeCap { active: 1, cap: 1 }
    );
    {
        let s = store2.lock().unwrap();
        // Now Rex confirms `BlockStatus::Exited` -> `mark_attempt_process_exited_atomic` sets
        // `process_exited_at_ms` and IMMEDIATELY frees the Node slot!
        s.mark_attempt_process_exited_atomic("run-ex-1", "att-ex-1", 35)
            .unwrap();
        assert!(s.is_attempt_process_exited("att-ex-1").unwrap());
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            0
        );
    }
    // Unrelated Run 2 MUST be admitted immediately under `max_concurrent_stages = 1`!
    assert_eq!(
        StageAdmissionController::admit_or_park(&store2, "run-ex-2", "att-ex-2", 40).unwrap(),
        AdmissionDecision::Admitted
    );

    // 3. P1 #1: If a reservation is lost during pre-spawn preparation (`mark_harness_spawn_started_atomic`
    //    returns `Ok(false)`), `launch_queued_v2_attempt` MUST abort WITHOUT calling `spawn_block`!
    struct DropReservationMux {
        store_ref: Arc<Mutex<FactoryStore>>,
        attempt_id: String,
        spawn_calls: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl MultiplexerAdapter for DropReservationMux {
        fn kind(&self) -> MuxKind {
            MuxKind::Rex
        }
        async fn check_available(&self) -> MuxResult<MuxHealth> {
            Ok(MuxHealth {
                kind: MuxKind::Rex,
                available: true,
                version: Some("mock".into()),
                message: None,
            })
        }
        async fn ensure_session(&self, label: &str, _cwd: &str) -> MuxResult<String> {
            // Simulate concurrent release/invalidation of the reservation before spawn!
            let s = self.store_ref.lock().unwrap();
            let _ = s
                .release_harness_admission_atomic(&self.attempt_id)
                .unwrap();
            Ok(format!("sess-{label}"))
        }
        async fn spawn_block(&self, _session_id: &str, _spec: SpawnSpec) -> MuxResult<MuxHandle> {
            self.spawn_calls.fetch_add(1, Ordering::SeqCst);
            Ok(MuxHandle {
                node_id: NodeId::local(),
                mux_kind: MuxKind::Rex,
                session_id: "s".into(),
                window_id: "w".into(),
                block_id: "b".into(),
                session_label: "lbl".into(),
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
            Ok(String::new())
        }
        async fn send_input(
            &self,
            _handle: &MuxHandle,
            _text: &str,
            _submit: bool,
        ) -> MuxResult<()> {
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
            _client_id: Option<&str>,
            _handle: &MuxHandle,
        ) -> MuxResult<FocusOutcome> {
            Ok(FocusOutcome::ManualHint {
                reason: "mock".into(),
                cli_command: "rex attach".into(),
            })
        }
    }

    let store3 = Arc::new(Mutex::new(FactoryStore::open_in_memory().unwrap()));
    {
        let s = store3.lock().unwrap();
        s.upsert_node(&Node {
            id: NodeId::local(),
            label: "local".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: base_dir.to_string_lossy().into_owned(),
            projects_root: None,
            max_concurrent_stages: Some(2),
            provided_harnesses: vec![],
            health: NodeHealth {
                status: NodeStatus::Online,
                message: None,
                git_available: true,
                mux_available: true,
                harness_available: true,
                checked_at_ms: 1,
            },
        })
        .unwrap();
        s.upsert_persona(&ResolvedPersona {
            id: "careful-implementer".into(),
            name: "careful-implementer".into(),
            role: "role".into(),
            system_instructions: "inst".into(),
            models: vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::Low,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: None,
            skills: vec![],
            extensions: vec![],
            mcp_allowlist: McpAllowlist::default(),
        })
        .unwrap();
        s.create_project_with_repositories(
            &Project {
                id: "proj-drop".into(),
                slug: "drop".into(),
                name: "Drop".into(),
                workflow_id: "p6-fault-v2".into(),
                memory_root: mem_dir.to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 1,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            },
            &[Repository {
                id: "repo-drop".into(),
                project_id: "proj-drop".into(),
                slug: "api".into(),
                local_path: work_repo.to_string_lossy().into_owned(),
                git_url: None,
                rel_path: None,
                default_branch: "main".into(),
                arch_role: "backend".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            }],
        )
        .unwrap();
        s.upsert_requirement(&Requirement {
            ephemeral: false,
            id: "req-drop".into(),
            project_id: "proj-drop".into(),
            slug: "req-drop".into(),
            title: "Drop".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-drop".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 1,
            preferred_workflow_params: Default::default(),
        })
        .unwrap();
        s.upsert_run(&Run {
            ephemeral: false,
            id: "run-drop".into(),
            requirement_id: "req-drop".into(),
            workflow_id: "p6-fault-v2".into(),
            workflow_yaml: P6_WF.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Running,
            current_stage: "implement".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-drop".into(),
            run_id: "run-drop".into(),
            change_id: None,
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 1,
            ended_at_ms: None,
        })
        .unwrap();
    }
    let drop_spawns = Arc::new(AtomicUsize::new(0));
    let drop_engine = FactoryEngine::new(
        Arc::new(factory_transport::LocalTransport::new(NodeId::local())),
        Arc::new(DropReservationMux {
            store_ref: store3.clone(),
            attempt_id: "att-drop".into(),
            spawn_calls: drop_spawns.clone(),
        }),
        Arc::new(factory_harness::PiHarnessAdapter::new()),
        base_dir.clone(),
        None,
    );
    let drop_res = drop_engine
        .launch_queued_v2_attempt(&store3, "run-drop", "att-drop")
        .await;
    assert!(matches!(
        drop_res,
        Err(factory_engine::EngineError::ReservationLost { .. })
    ));
    assert_eq!(drop_spawns.load(Ordering::SeqCst), 0);
    {
        let s = store3.lock().unwrap();
        let att = s
            .list_stage_attempts(Some("run-drop"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-drop")
            .unwrap();
        assert_eq!(att.status, StageAttemptStatus::Queued);
        assert_eq!(att.ended_at_ms, None);
        let run = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-drop")
            .unwrap();
        assert_eq!(run.status, RunStatus::Running);
    }

    // 4. P1 #3: Sibling enters `PausedForTakeover` DURING async `ensure_session` ->
    //    `mark_harness_spawn_started_atomic` vetoes launch (`DeferredForTakeover`), releases
    //    pre-spawn reservation cleanly, calls ZERO `spawn_block`, and leaves attempt `Queued`!
    struct TakeoverDuringPrepMux {
        store_ref: Arc<Mutex<FactoryStore>>,
        run_id: String,
        spawn_calls: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl MultiplexerAdapter for TakeoverDuringPrepMux {
        fn kind(&self) -> MuxKind {
            MuxKind::Rex
        }
        async fn check_available(&self) -> MuxResult<MuxHealth> {
            Ok(MuxHealth {
                kind: MuxKind::Rex,
                available: true,
                version: Some("mock".into()),
                message: None,
            })
        }
        async fn ensure_session(&self, label: &str, _cwd: &str) -> MuxResult<String> {
            // Simulate human takeover arriving on the Run/sibling during async prep!
            let s = self.store_ref.lock().unwrap();
            s.update_run_status(&self.run_id, RunStatus::PausedForTakeover, None, 50)
                .unwrap();
            Ok(format!("sess-{label}"))
        }
        async fn spawn_block(&self, _session_id: &str, _spec: SpawnSpec) -> MuxResult<MuxHandle> {
            self.spawn_calls.fetch_add(1, Ordering::SeqCst);
            Ok(MuxHandle {
                node_id: NodeId::local(),
                mux_kind: MuxKind::Rex,
                session_id: "s".into(),
                window_id: "w".into(),
                block_id: "b".into(),
                session_label: "lbl".into(),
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
            Ok(String::new())
        }
        async fn send_input(
            &self,
            _handle: &MuxHandle,
            _text: &str,
            _submit: bool,
        ) -> MuxResult<()> {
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
            _client_id: Option<&str>,
            _handle: &MuxHandle,
        ) -> MuxResult<FocusOutcome> {
            Ok(FocusOutcome::ManualHint {
                reason: "mock".into(),
                cli_command: "rex attach".into(),
            })
        }
    }
    let tk_spawns = Arc::new(AtomicUsize::new(0));
    let tk_engine = FactoryEngine::new(
        Arc::new(factory_transport::LocalTransport::new(NodeId::local())),
        Arc::new(TakeoverDuringPrepMux {
            store_ref: store3.clone(),
            run_id: "run-drop".into(),
            spawn_calls: tk_spawns.clone(),
        }),
        Arc::new(factory_harness::PiHarnessAdapter::new()),
        base_dir.clone(),
        None,
    );
    let tk_launched = tk_engine
        .launch_queued_v2_attempt(&store3, "run-drop", "att-drop")
        .await
        .unwrap();
    assert!(!tk_launched);
    assert_eq!(tk_spawns.load(Ordering::SeqCst), 0);
    {
        let s = store3.lock().unwrap();
        // Pre-spawn reservation was cleanly released (Node active == 0) while attempt stays `Queued`!
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            0
        );
        let att = s
            .list_stage_attempts(Some("run-drop"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-drop")
            .unwrap();
        assert_eq!(att.status, StageAttemptStatus::Queued);
    }

    // 5. P1 #2: Change-scoped `mark_attempt_process_exited_atomic` updates owning Change to
    //    `NeedsIntervention` AND preserves sibling `PausedForTakeover` on Run!
    {
        let s = store.lock().unwrap();
        // Put sibling `ch-p6-sib` into `PausedForTakeover` and Run `run-p6` into `PausedForTakeover`
        let mut ch_sib = s
            .list_changes(Some("run-p6"), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-p6-sib")
            .unwrap();
        ch_sib.status = ChangeStatus::PausedForTakeover;
        s.upsert_change(&ch_sib).unwrap();
        s.update_run_status("run-p6", RunStatus::PausedForTakeover, None, 60)
            .unwrap();
        // When `att-p6` exits unexpectedly, Run MUST preserve `PausedForTakeover` while `ch-p6` is `NeedsIntervention`!
        s.mark_attempt_process_exited_atomic("run-p6", "att-p6", 65)
            .unwrap();
        let run_after = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-p6")
            .unwrap();
        assert_eq!(run_after.status, RunStatus::PausedForTakeover);
        let ch_exited = s
            .list_changes(Some("run-p6"), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-p6")
            .unwrap();
        assert_eq!(ch_exited.status, ChangeStatus::NeedsIntervention);
        // Once sibling leaves takeover back to `Running`, Change-aggregate status MUST still be
        // `NeedsIntervention` (because `ch-p6` was durably marked `NeedsIntervention`!)
        ch_sib.status = ChangeStatus::Running;
        s.upsert_change(&ch_sib).unwrap();
        let all_chs = s.list_changes(Some("run-p6"), None).unwrap();
        assert_eq!(
            aggregate_run_status_from_changes(&all_chs),
            RunStatus::NeedsIntervention
        );

        // 6. P1 #2 (Pass 9 & Pass 10): `quarantine_post_spawn_failure_atomic` AND
        //    `clear_stale_harness_admissions` BOTH preserve sibling `PausedForTakeover` & terminal
        //    Run states while transitioning a fresh owning Change to `NeedsIntervention` and
        //    retaining occupied Node slots!
        ch_sib.status = ChangeStatus::PausedForTakeover;
        s.upsert_change(&ch_sib).unwrap();
        s.update_run_status("run-p6", RunStatus::PausedForTakeover, None, 70)
            .unwrap();
        s.quarantine_post_spawn_failure_atomic("run-p6", "att-p6", Some("ch-p6"), 71)
            .unwrap();
        let run_q_tk = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-p6")
            .unwrap();
        assert_eq!(run_q_tk.status, RunStatus::PausedForTakeover);

        // Fresh Change `ch-p6-ambig` with ambiguous `spawn_started_at_ms` crash during sibling takeover:
        s.upsert_change(&Change {
            id: "ch-p6-ambig".into(),
            run_id: "run-p6".into(),
            plan_id: "plan-p6".into(),
            slug: "ch-p6-ambig".into(),
            title: "Ambiguous Crash".into(),
            target_repos: vec!["repo-p6".into()],
            depends_on: vec![],
            acceptance_criteria: vec![],
            workspace: ws.clone(),
            branch_strategy: BranchStrategy::RebaseOnMain,
            status: ChangeStatus::Queued,
            current_stage: Some("implement".into()),
            review_cycle_count: 0,
            created_at_ms: 72,
            updated_at_ms: 72,
            merged_at_ms: None,
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-p6-ambig".into(),
            run_id: "run-p6".into(),
            change_id: Some("ch-p6-ambig".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 72,
            ended_at_ms: None,
        })
        .unwrap();
        // Temporarily lift takeover just to admit & cross spawn marker, then re-enter takeover before crash!
        s.update_run_status("run-p6", RunStatus::Running, None, 73)
            .unwrap();
        ch_sib.status = ChangeStatus::Running;
        s.upsert_change(&ch_sib).unwrap();
    }
    {
        // Raise node cap temporarily so `att-p6-ambig` can be admitted alongside existing slots
        let s = store.lock().unwrap();
        let mut node = s.list_nodes().unwrap().pop().unwrap();
        node.max_concurrent_stages = Some(10);
        s.upsert_node(&node).unwrap();
        // Temporarily mark plan cap unbounded on run-p6 or test directly via store admission
        let outcome = s
            .try_admit_harness_attempt_atomic(
                "run-p6",
                "att-p6-ambig",
                NodeId::local().as_str(),
                Some(10),
                Some("plan-p6"),
                Some("ch-p6-ambig"),
                Some(10),
                false,
                &[],
                74,
            )
            .unwrap();
        assert_eq!(outcome, factory_store::HarnessAdmissionOutcome::Admitted);
        assert_eq!(
            s.mark_harness_spawn_started_atomic("run-p6", "att-p6-ambig", 75)
                .unwrap(),
            factory_store::SpawnStartOutcome::Marked
        );
        // Sibling enters takeover AFTER spawn marker was written, then daemon crashes!
        let mut ch_sib = s
            .list_changes(Some("run-p6"), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-p6-sib")
            .unwrap();
        ch_sib.status = ChangeStatus::PausedForTakeover;
        s.upsert_change(&ch_sib).unwrap();
        s.update_run_status("run-p6", RunStatus::PausedForTakeover, None, 76)
            .unwrap();
        let active_before = s
            .count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
            .unwrap();
        assert_eq!(s.clear_stale_harness_admissions().unwrap(), 0);
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            active_before
        );
        // Run preserves `PausedForTakeover` while fresh `ch-p6-ambig` transitions `Queued -> NeedsIntervention`!
        let run_tk = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-p6")
            .unwrap();
        assert_eq!(run_tk.status, RunStatus::PausedForTakeover);
        let ch_ambig = s
            .list_changes(Some("run-p6"), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == "ch-p6-ambig")
            .unwrap();
        assert_eq!(ch_ambig.status, ChangeStatus::NeedsIntervention);
    }

    // 7. P1 #1 (Pass 9): Run enters `NeedsIntervention` DURING async `ensure_session` ->
    //    `mark_harness_spawn_started_atomic` releases demonstrably pre-spawn `admitted_at_ms`
    //    so Node capacity drops back to 0 (no permanent leak!) and zero spawns occur!
    {
        let s = store3.lock().unwrap();
        s.update_run_status("run-drop", RunStatus::Running, None, 80)
            .unwrap();
    }
    struct InterventionDuringPrepMux {
        store_ref: Arc<Mutex<FactoryStore>>,
        run_id: String,
        spawn_calls: Arc<AtomicUsize>,
    }
    #[async_trait]
    impl MultiplexerAdapter for InterventionDuringPrepMux {
        fn kind(&self) -> MuxKind {
            MuxKind::Rex
        }
        async fn check_available(&self) -> MuxResult<MuxHealth> {
            Ok(MuxHealth {
                kind: MuxKind::Rex,
                available: true,
                version: Some("mock".into()),
                message: None,
            })
        }
        async fn ensure_session(&self, label: &str, _cwd: &str) -> MuxResult<String> {
            let s = self.store_ref.lock().unwrap();
            s.update_run_status(&self.run_id, RunStatus::NeedsIntervention, None, 85)
                .unwrap();
            Ok(format!("sess-{label}"))
        }
        async fn spawn_block(&self, _session_id: &str, _spec: SpawnSpec) -> MuxResult<MuxHandle> {
            self.spawn_calls.fetch_add(1, Ordering::SeqCst);
            Ok(MuxHandle {
                node_id: NodeId::local(),
                mux_kind: MuxKind::Rex,
                session_id: "s".into(),
                window_id: "w".into(),
                block_id: "b".into(),
                session_label: "lbl".into(),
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
            Ok(String::new())
        }
        async fn send_input(
            &self,
            _handle: &MuxHandle,
            _text: &str,
            _submit: bool,
        ) -> MuxResult<()> {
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
            _client_id: Option<&str>,
            _handle: &MuxHandle,
        ) -> MuxResult<FocusOutcome> {
            Ok(FocusOutcome::ManualHint {
                reason: "mock".into(),
                cli_command: "rex attach".into(),
            })
        }
    }
    let ni_spawns = Arc::new(AtomicUsize::new(0));
    let ni_engine = FactoryEngine::new(
        Arc::new(factory_transport::LocalTransport::new(NodeId::local())),
        Arc::new(InterventionDuringPrepMux {
            store_ref: store3.clone(),
            run_id: "run-drop".into(),
            spawn_calls: ni_spawns.clone(),
        }),
        Arc::new(factory_harness::PiHarnessAdapter::new()),
        base_dir.clone(),
        None,
    );
    let ni_res = ni_engine
        .launch_queued_v2_attempt(&store3, "run-drop", "att-drop")
        .await;
    assert!(matches!(
        ni_res,
        Err(factory_engine::EngineError::ReservationLost { .. })
    ));
    assert_eq!(ni_spawns.load(Ordering::SeqCst), 0);
    {
        let s = store3.lock().unwrap();
        // Demonstrably pre-spawn reservation was released cleanly (Node active == 0, Run stays NeedsIntervention)!
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            0
        );
        let run_ni = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-drop")
            .unwrap();
        assert_eq!(run_ni.status, RunStatus::NeedsIntervention);
    }

    // 8. P1 (Pass 10): Startup crash recovery (`clear_stale_harness_admissions`) reclaims
    //    demonstrably pre-spawn (`spawn_started_at_ms IS NULL`) reservations even if the Run
    //    entered `NeedsIntervention` or terminal `Cancelled` before the crash (no capacity leak!),
    //    while preserving the protected Run status!
    {
        let s = store3.lock().unwrap();
        s.update_run_status("run-drop", RunStatus::Running, None, 90)
            .unwrap();
    }
    assert_eq!(
        StageAdmissionController::admit_or_park(&store3, "run-drop", "att-drop", 91).unwrap(),
        AdmissionDecision::Admitted
    );
    {
        let s = store3.lock().unwrap();
        // Run enters `NeedsIntervention` BEFORE `mark_harness_spawn_started_atomic` -> daemon crashes!
        s.update_run_status("run-drop", RunStatus::NeedsIntervention, None, 92)
            .unwrap();
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            1
        );
        // Startup recovery reclaims the demonstrably pre-spawn reservation & preserves `NeedsIntervention`!
        assert_eq!(s.clear_stale_harness_admissions().unwrap(), 1);
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            0
        );
        let run_after = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-drop")
            .unwrap();
        assert_eq!(run_after.status, RunStatus::NeedsIntervention);
    }

    // Also verify terminal `Cancelled` Run preserves `Cancelled` on ambiguous spawn-marker crash!
    {
        let s = store3.lock().unwrap();
        s.update_run_status("run-drop", RunStatus::Running, None, 95)
            .unwrap();
    }
    assert_eq!(
        StageAdmissionController::admit_or_park(&store3, "run-drop", "att-drop", 96).unwrap(),
        AdmissionDecision::Admitted
    );
    {
        let s = store3.lock().unwrap();
        assert_eq!(
            s.mark_harness_spawn_started_atomic("run-drop", "att-drop", 97)
                .unwrap(),
            factory_store::SpawnStartOutcome::Marked
        );
        s.update_run_status("run-drop", RunStatus::Cancelled, None, 98)
            .unwrap();
        assert_eq!(s.clear_stale_harness_admissions().unwrap(), 0);
        // Ambiguous post-spawn-marker reservation remains occupied & Run preserves `Cancelled`!
        assert_eq!(
            s.count_active_harness_attempts_on_node(NodeId::local().as_str(), None)
                .unwrap(),
            1
        );
        let run_term = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-drop")
            .unwrap();
        assert_eq!(run_term.status, RunStatus::Cancelled);
    }

    // 9. P1 (Pass 11): Direct `Harness -> ChangeLoop` transition MUST enforce
    //    `concurrency_policy: block_on_overlap` BEFORE materializing any Changes or worktrees!
    const DIRECT_BLOCK_WF: &str = r#"version: 2
id: direct-block-v2
name: Direct Harness->ChangeLoop Block
workflow_family: bmad-agile
entry: plan
delivery:
  branch_strategy: rebase_on_main
  merge_mode: squash
stages:
  - id: plan
    label: "Plan"
    kind: harness
    board_column: plan
    persona: careful-implementer
    max_retries: 1
    transitions:
      pass: execute_changes
  - id: execute_changes
    label: "Execute Changes"
    kind: change_loop
    board_column: implement
    execution: dependency_dag
    max_concurrent_changes: 2
    concurrency_policy: block_on_overlap
    stages:
      - id: implement
        label: "Implement"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 1
        transitions:
          pass: $change_done
    transitions:
      all_merged: $completed
"#;
    {
        let s = store3.lock().unwrap();
        s.upsert_requirement(&Requirement {
            ephemeral: false,
            id: "req-direct-blk".into(),
            project_id: "proj-drop".into(),
            slug: "req-direct-blk".into(),
            title: "Direct Block".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-drop".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 100,
            preferred_workflow_params: Default::default(),
        })
        .unwrap();
        s.upsert_run(&Run {
            ephemeral: false,
            id: "run-direct-blk".into(),
            requirement_id: "req-direct-blk".into(),
            workflow_id: "direct-block-v2".into(),
            workflow_yaml: DIRECT_BLOCK_WF.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Running,
            current_stage: "plan".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 100,
            updated_at_ms: 100,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        })
        .unwrap();
        s.upsert_plan(&Plan {
            id: "plan-direct-blk".into(),
            run_id: "run-direct-blk".into(),
            version: 1,
            implicit: false,
            status: PlanStatus::Draft,
            summary: "Overlapping migrations".into(),
            plan_yaml: r#"plan_version: 1
summary: Overlapping migrations
changes:
  - id: m1
    title: Migration 1
    target_repos: [api]
    touched_paths: ["api:migrations/001.sql"]
  - id: m2
    title: Migration 2
    target_repos: [api]
    touched_paths: ["api:migrations/002.sql"]
"#
            .into(),
            delivery_override_json: None,
            created_at_ms: 100,
            approved_at_ms: None,
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-direct-plan".into(),
            run_id: "run-direct-blk".into(),
            change_id: None,
            stage_id: "plan".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Plan,
            stage_label: Some("Plan".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("pass".into()),
            intervention_reason: None,
            started_at_ms: 100,
            ended_at_ms: Some(105),
        })
        .unwrap();
    }
    let direct_err = drop_engine
        .advance_after_stage_completion(
            &store3,
            "run-direct-blk",
            "att-direct-plan",
            None,
            None,
            None,
        )
        .await
        .expect_err("direct Harness -> ChangeLoop with overlapping migrations must be blocked");
    assert!(
        direct_err.to_string().contains("block_on_overlap"),
        "unexpected error: {direct_err}"
    );
    {
        let s = store3.lock().unwrap();
        // Zero Changes materialized or persisted when blocked!
        assert!(
            s.list_changes(Some("run-direct-blk"), None)
                .unwrap()
                .is_empty()
        );
    }

    // 10. P1 (Pass 12): `auto_replan_v2` `$replan` (BOTH Harness `$replan` AND Human `$replan`
    //     preflight!) MUST enforce `concurrency_policy: block_on_overlap` BEFORE superseding the
    //     Active Plan or materializing replacement Changes!
    const AUTO_REPLAN_BLK_WF: &str = r#"version: 2
id: auto-replan-blk-v2
name: Auto Replan BlockOnOverlap
workflow_family: bmad-agile
entry: execute_changes
delivery:
  branch_strategy: rebase_on_main
  merge_mode: squash
  on_plan_invalidated: auto_replan_v2
  max_plan_revisions: 3
stages:
  - id: execute_changes
    label: "Execute Changes"
    kind: change_loop
    board_column: implement
    execution: dependency_dag
    max_concurrent_changes: 2
    concurrency_policy: block_on_overlap
    stages:
      - id: implement
        label: "Implement"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 1
        transitions:
          pass: $change_done
          plan_invalidated: $replan
      - id: replan_gate
        label: "Replan Signoff"
        kind: human
        board_column: plan
        allow_plan_edit: true
        transitions:
          replan: $replan
    transitions:
      all_merged: $completed
"#;
    let overlapping_replacement_yaml = r#"plan_version: 1
summary: Overlapping replacement
changes:
  - id: rm1
    title: Repl Migration 1
    target_repos: [api]
    touched_paths: ["api:migrations/010.sql"]
  - id: rm2
    title: Repl Migration 2
    target_repos: [api]
    touched_paths: ["api:migrations/011.sql"]
"#;
    {
        let s = store3.lock().unwrap();
        s.upsert_requirement(&Requirement {
            ephemeral: false,
            id: "req-replan-blk".into(),
            project_id: "proj-drop".into(),
            slug: "req-replan-blk".into(),
            title: "Replan Block".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-drop".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 200,
            preferred_workflow_params: Default::default(),
        })
        .unwrap();
        s.upsert_run(&Run {
            ephemeral: false,
            id: "run-replan-blk".into(),
            requirement_id: "req-replan-blk".into(),
            workflow_id: "auto-replan-blk-v2".into(),
            workflow_yaml: AUTO_REPLAN_BLK_WF.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Running,
            current_stage: "execute_changes".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 200,
            updated_at_ms: 200,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        })
        .unwrap();
        s.upsert_plan(&Plan {
            id: "plan-orig-v1".into(),
            run_id: "run-replan-blk".into(),
            version: 1,
            implicit: false,
            status: PlanStatus::Active,
            summary: "Original Active Plan v1".into(),
            plan_yaml: "plan_version: 1\nsummary: orig\nchanges:\n  - id: orig1\n    title: Orig\n    target_repos: [api]\n".into(),
            delivery_override_json: None,
            created_at_ms: 200,
            approved_at_ms: Some(200),
        })
        .unwrap();
        s.upsert_change(&Change {
            id: "ch-orig1".into(),
            run_id: "run-replan-blk".into(),
            plan_id: "plan-orig-v1".into(),
            slug: "orig1".into(),
            title: "Orig".into(),
            target_repos: vec!["repo-drop".into()],
            depends_on: vec![],
            acceptance_criteria: vec![],
            workspace: ws.clone(),
            branch_strategy: BranchStrategy::RebaseOnMain,
            status: ChangeStatus::Running,
            current_stage: Some("implement".into()),
            review_cycle_count: 0,
            created_at_ms: 200,
            updated_at_ms: 200,
            merged_at_ms: None,
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-replan-impl".into(),
            run_id: "run-replan-blk".into(),
            change_id: Some("ch-orig1".into()),
            stage_id: "implement".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: Some("Implement".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: Some("plan_invalidated".into()),
            intervention_reason: None,
            started_at_ms: 200,
            ended_at_ms: Some(205),
        })
        .unwrap();
        let art_dir = base_dir
            .join("stages")
            .join("att-replan-impl")
            .join("artifacts");
        std::fs::create_dir_all(&art_dir).unwrap();
        std::fs::write(art_dir.join("plan.yaml"), overlapping_replacement_yaml).unwrap();
        s.upsert_artifact(&ArtifactRecord {
            id: "art-repl-plan".into(),
            attempt_id: "att-replan-impl".into(),
            name: "plan.yaml".into(),
            sha256: factory_memory::sha256_hex(overlapping_replacement_yaml.as_bytes()),
            rel_path: "artifacts/plan.yaml".into(),
            mime_type: "application/yaml".into(),
            created_at_ms: 204,
        })
        .unwrap();
        s.register_gate_request(&GateRecord {
            id: "gate-replan-human".into(),
            run_id: "run-replan-blk".into(),
            attempt_id: "att-replan-impl".into(),
            gate_type: GateType::HumanStageDecision,
            status: GateStatus::Pending,
            request: GatePayload::HumanStageDecision {
                stage_id: "replan_gate".into(),
                stage_label: Some("Replan Signoff".into()),
                prompt: Some("Approve replacement plan?".into()),
                artifact_ids: vec![],
                transitions: vec!["replan".into()],
                allow_plan_edit: true,
                concurrency_review_required: true,
            },
            response: None,
            created_at_ms: 206,
            resolved_at_ms: None,
        })
        .unwrap();

        // (a) Human `$replan` preflight MUST block overlapping replacement `plan_yaml` unless acknowledged!
        let hum_blk = FactoryEngine::preflight_validate_human_stage_decision(
            &s,
            "run-replan-blk",
            "gate-replan-human",
            &serde_json::json!({
                "transition": "replan",
                "plan_yaml": overlapping_replacement_yaml,
            }),
        );
        assert!(hum_blk.is_err());
        assert!(
            hum_blk
                .unwrap_err()
                .to_string()
                .contains("block_on_overlap")
        );
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                "run-replan-blk",
                "gate-replan-human",
                &serde_json::json!({
                    "transition": "replan",
                    "plan_yaml": overlapping_replacement_yaml,
                    "acknowledge_blockers": true,
                }),
            )
            .is_ok()
        );
        // Close the synthetic preflight gate before exercising harness `$replan` on the same run
        s.cancel_gate("gate-replan-human", 207).unwrap();
    }

    // (b) Harness `auto_replan_v2` `$replan` with overlapping replacement `plan.yaml` MUST be blocked,
    //     preserving original Active Plan `plan-orig-v1` and creating ZERO replacement Changes!
    let replan_err = drop_engine
        .advance_after_stage_completion(
            &store3,
            "run-replan-blk",
            "att-replan-impl",
            None,
            None,
            None,
        )
        .await
        .expect_err("auto_replan_v2 with overlapping replacement plan must be blocked");
    assert!(
        replan_err.to_string().contains("block_on_overlap"),
        "unexpected error: {replan_err}"
    );
    {
        let s = store3.lock().unwrap();
        let active_plan = s.get_active_plan("run-replan-blk").unwrap().unwrap();
        assert_eq!(active_plan.id, "plan-orig-v1");
        let all_chs = s.list_changes(Some("run-replan-blk"), None).unwrap();
        assert_eq!(all_chs.len(), 1);
        assert_eq!(all_chs[0].id, "ch-orig1");
    }

    // 11. P1 (Pass 13): Duplicate outer/inner stage ID (`review`) resolves strictly by
    //     `attempt.change_id.is_some()` AND `$replan` escalation WITHOUT `plan_yaml` succeeds
    //     even when an overlapping existing Plan is present!
    const DUP_SCOPE_WF: &str = r#"version: 2
id: dup-scope-v2
name: Duplicate Outer/Inner Stage ID
workflow_family: bmad-agile
entry: review
delivery:
  branch_strategy: rebase_on_main
  merge_mode: squash
  on_plan_invalidated: auto_replan_v2
  max_plan_revisions: 3
stages:
  - id: review
    label: "Outer Review"
    kind: human
    board_column: plan
    transitions:
      approve: execute_changes
  - id: execute_changes
    label: "Execute Changes"
    kind: change_loop
    board_column: implement
    execution: dependency_dag
    max_concurrent_changes: 2
    concurrency_policy: block_on_overlap
    stages:
      - id: review
        label: "Inner Review"
        kind: human
        board_column: verify
        allow_plan_edit: true
        transitions:
          replan: $replan
          continue: execute_changes
          done: $change_done
      - id: execute_changes
        label: "Inner Continuation Harness"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 1
        transitions:
          pass: $change_done
    transitions:
      all_merged: $completed
"#;
    {
        let s = store3.lock().unwrap();
        s.upsert_requirement(&Requirement {
            ephemeral: false,
            id: "req-dup-scope".into(),
            project_id: "proj-drop".into(),
            slug: "req-dup-scope".into(),
            title: "Dup Scope".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-drop".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 300,
            preferred_workflow_params: Default::default(),
        })
        .unwrap();
        s.upsert_run(&Run {
            ephemeral: false,
            id: "run-dup-scope".into(),
            requirement_id: "req-dup-scope".into(),
            workflow_id: "dup-scope-v2".into(),
            workflow_yaml: DUP_SCOPE_WF.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::WaitingForHuman,
            current_stage: "review".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 300,
            updated_at_ms: 300,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        })
        .unwrap();
        // Existing Active Plan has overlapping migrations (previously acknowledged)
        s.upsert_plan(&Plan {
            id: "plan-dup-v1".into(),
            run_id: "run-dup-scope".into(),
            version: 1,
            implicit: false,
            status: PlanStatus::Active,
            summary: "Overlapping existing".into(),
            plan_yaml: overlapping_replacement_yaml.into(),
            delivery_override_json: None,
            created_at_ms: 300,
            approved_at_ms: Some(300),
        })
        .unwrap();
        s.upsert_change(&Change {
            id: "ch-dup-1".into(),
            run_id: "run-dup-scope".into(),
            plan_id: "plan-dup-v1".into(),
            slug: "rm1".into(),
            title: "RM1".into(),
            target_repos: vec!["repo-drop".into()],
            depends_on: vec![],
            acceptance_criteria: vec![],
            workspace: ws.clone(),
            branch_strategy: BranchStrategy::RebaseOnMain,
            status: ChangeStatus::WaitingForHuman,
            current_stage: Some("review".into()),
            review_cycle_count: 0,
            created_at_ms: 300,
            updated_at_ms: 300,
            merged_at_ms: None,
        })
        .unwrap();
        s.upsert_stage_attempt(&StageAttempt {
            id: "att-dup-inner-review".into(),
            run_id: "run-dup-scope".into(),
            change_id: Some("ch-dup-1".into()),
            stage_id: "review".into(),
            stage_kind: StageKind::Human,
            board_column: SemanticBoardColumn::Verify,
            stage_label: Some("Inner Review".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForHuman,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 300,
            ended_at_ms: None,
        })
        .unwrap();
        s.register_gate_request(&GateRecord {
            id: "gate-dup-inner-review".into(),
            run_id: "run-dup-scope".into(),
            attempt_id: "att-dup-inner-review".into(),
            gate_type: GateType::HumanStageDecision,
            status: GateStatus::Pending,
            request: GatePayload::HumanStageDecision {
                stage_id: "review".into(),
                stage_label: Some("Inner Review".into()),
                prompt: Some("Replan or escalate?".into()),
                artifact_ids: vec![],
                transitions: vec!["replan".into(), "continue".into(), "done".into()],
                allow_plan_edit: true,
                concurrency_review_required: true,
            },
            response: None,
            created_at_ms: 300,
            resolved_at_ms: None,
        })
        .unwrap();

        // (a) Inner `review` (same ID as outer `review`!) with overlapping `plan_yaml` IS caught by preflight
        //     and leaves the gate `Pending`!
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                "run-dup-scope",
                "gate-dup-inner-review",
                &serde_json::json!({
                    "transition": "replan",
                    "plan_yaml": overlapping_replacement_yaml,
                }),
            )
            .is_err()
        );
        let gate_still_pending = s
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.id == "gate-dup-inner-review")
            .unwrap();
        assert_eq!(gate_still_pending.status, GateStatus::Pending);

        // (b) Escalating `$replan` WITHOUT `plan_yaml` succeeds even though the existing Active Plan
        //     contains overlapping migrations (because no replacement Plan activation occurs)!
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                "run-dup-scope",
                "gate-dup-inner-review",
                &serde_json::json!({ "transition": "replan" }),
            )
            .is_ok()
        );

        // (b2) P1 (Pass 14 & Pass 15 P2): Inner `review -> execute_changes` targets the INNER
        //      harness stage sharing the outer ChangeLoop's ID — MUST NOT falsely trigger ChangeLoop
        //      blocker check OR classify a non-editable inner stage as requiring concurrency review!
        let dup_wf = factory_engine::parse_and_validate_workflow_v2(DUP_SCOPE_WF).unwrap();
        let mut nonedit_inner_stage = factory_engine::find_stage_v2(&dup_wf, "review", true)
            .unwrap()
            .clone();
        nonedit_inner_stage.allow_plan_edit = false;
        nonedit_inner_stage.transitions.remove("replan");
        assert!(!factory_engine::stage_requires_concurrency_review(
            &dup_wf,
            &nonedit_inner_stage,
            true
        ));
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                "run-dup-scope",
                "gate-dup-inner-review",
                &serde_json::json!({ "transition": "continue" }),
            )
            .is_ok()
        );

        // (c) Supplying a corrected serialized replacement `plan_yaml` resolves the still-Pending gate cleanly!
        let fixed_yaml = r#"plan_version: 1
summary: Serialized replacement
changes:
  - id: rm1
    title: Repl Migration 1
    target_repos: [api]
    touched_paths: ["api:migrations/010.sql"]
  - id: rm2
    title: Repl Migration 2
    target_repos: [api]
    depends_on: [rm1]
    touched_paths: ["api:migrations/011.sql"]
"#;
        let ok_resp = serde_json::json!({ "transition": "replan", "plan_yaml": fixed_yaml });
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                "run-dup-scope",
                "gate-dup-inner-review",
                &ok_resp,
            )
            .is_ok()
        );
        s.resolve_gate("gate-dup-inner-review", &ok_resp, 305)
            .unwrap();
    }

    let _ = std::fs::remove_dir_all(&base_dir);
}
