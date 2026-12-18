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
                created_at_ms: 1,
            },
            &sample_repos(),
        )
        .unwrap();

        // Run 1 with 3 Changes (ch-1 & ch-2 actively Running, ch-3 resuming from WaitingForExternal!)
        s.upsert_requirement(&Requirement {
            id: "req-1".into(),
            project_id: "proj-1".into(),
            slug: "req-1".into(),
            title: "Run 1".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-api".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            external_metadata_json: None,
            created_at_ms: 1,
        })
        .unwrap();
        s.upsert_run(&Run {
            id: "run-1".into(),
            requirement_id: "req-1".into(),
            workflow_id: "bmad-cap-test-v2".into(),
            workflow_yaml: CONC_WF_YAML.into(),
            status: RunStatus::Running,
            current_stage: "execute_changes".into(),
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            created_at_ms: 1,
            updated_at_ms: 1,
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
                persona_id: Some("careful-implementer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Running,
                verdict: None,
                outcome_transition: None,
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
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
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
            id: "req-2".into(),
            project_id: "proj-1".into(),
            slug: "req-2".into(),
            title: "Run 2".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-api".into()],
            workflow_family: "bmad-agile".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            external_metadata_json: None,
            created_at_ms: 40,
        })
        .unwrap();
        s.upsert_run(&Run {
            id: "run-2".into(),
            requirement_id: "req-2".into(),
            workflow_id: "bmad-cap-test-v2".into(),
            workflow_yaml: CONC_WF_YAML.into(),
            status: RunStatus::Running,
            current_stage: "plan".into(),
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            created_at_ms: 40,
            updated_at_ms: 40,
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
            persona_id: Some("staff-architect".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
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
            persona_id: Some("careful-implementer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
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
