//! Workflow v2 declarative YAML parser, versionless M1a v1 adapter, Kahn cycle-bound
//! validator, and built-in 5-playbook catalog (RFC-004 §4).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use factory_domain::*;

use crate::dag::parse_and_validate_workflow as parse_v1_workflow;
use crate::error::{EngineError, EngineResult};

pub const FEATURE_SDLC_V2_YAML: &str = r#"id: feature-sdlc-v2
version: 2
workflow_family: feature-sdlc
description: Enqueue, discover, discuss, plan 1..N Changes, PR review/merge loop, and closing docs.
memory_defaults:
  task_max_bytes: 8192
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 3
  stacked:
    start_next_after: push_pr
    restack_timing: on_parent_merge
    retarget_base: true
    push_mode: force_with_lease_expected_sha
  rebase_on_main:
    auto_rebase_before_pr: true
    auto_rebase_on_main_drift: on_merge
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
task_memory:
  initiative:
    - { key: discovery_notes, file: discovery.md }
    - { key: decisions, file: decisions.md }
    - { key: plan_spec, file: plan.yaml }
  change:
    - { key: impl_notes, file: impl-notes.md }
    - { key: review_comments, file: review-comments.json }
    - { key: conflict_summary, file: conflict-summary.md }
stages:
  - id: enqueue
    label: "Triage & Enqueue"
    kind: human
    board_column: intake
    max_cycles: 1
    prompt: "Confirm target repos, priority, and delivery overrides before spending tokens."
    transitions:
      start: discover
      cancel: $cancelled
  - id: discover
    label: "Codebase Discovery"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 6144 }
        - { scope: persona, max_bytes: 6144 }
      write: [task.initiative.discovery_notes]
    outputs: [discovery.md]
    transitions:
      pass: discuss
  - id: discuss
    label: "Architecture Discussion"
    kind: harness
    board_column: discover
    persona: staff-architect
    max_retries: 3
    interactive_tools: [ask, brief, grill]
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 8192 }
        - { scope: task, keys: [initiative.discovery_notes], max_bytes: 8192 }
      write: [task.initiative.decisions]
    outputs: [decisions.md]
    transitions:
      pass: plan
      re_discover: discover
  - id: plan
    label: "Multi-Change Planning"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 4
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 6144 }
        - { scope: task, keys: [initiative.discovery_notes, initiative.decisions], max_bytes: 12288 }
      write: [task.initiative.plan_spec]
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    label: "Plan Sign-Off"
    kind: human
    board_column: plan
    max_cycles: 4
    review_artifacts: [plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: execute_changes
      revise: plan
      back_to_discuss: discuss
      cancel: $cancelled
  - id: execute_changes
    label: "Change Delivery Loop"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: sequential
    transitions:
      all_merged: doc
      plan_invalidated: plan
    stages:
      - id: implement
        label: "Implement Change"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 4
        memory:
          read:
            - { scope: global, max_bytes: 6144 }
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.plan_spec, change.review_comments], max_bytes: 12288 }
          write: [task.change.impl_notes]
          in_repo_memory_editable: true
        transitions:
          pass: test_review
          plan_broken: $replan
      - id: test_review
        label: "Test, Review & Arch Check"
        kind: harness
        board_column: verify
        persona: adversarial-reviewer
        max_retries: 4
        checks: [tests, cross-arch, living-docs]
        outputs: [test-report.json, review.md, arch-check.json, docs-diff.md]
        transitions:
          pass: pr_signoff
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: pr_signoff
        label: "Pre-PR Sign-Off"
        kind: human
        board_column: pr_and_merge
        max_cycles: 5
        review_artifacts: [review.md, engine-arch-check.json, docs-diff.md]
        transitions:
          approve: push_pr
          revise: implement
      - id: push_pr
        label: "Push & Open/Update PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        label: "PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 90
          config: {}
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve
          closed_without_merge: $needs_intervention
          approved_and_green: merge
          merged_externally: $change_done
      - id: merge
        label: "Automated Merge"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        memory:
          read:
            - { scope: repo, max_bytes: 6144 }
            - { scope: persona, max_bytes: 4096 }
            - { scope: task, keys: [initiative.plan_spec], max_bytes: 8192 }
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: conflict_resolve
      - id: conflict_resolve
        label: "Resolve Rebase Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        memory:
          read:
            - { scope: repo, max_bytes: 8192 }
            - { scope: task, keys: [initiative.plan_spec, change.conflict_summary], max_bytes: 12288 }
        outputs: [conflict-resolution.md]
        transitions:
          pass: merge_verify
      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        memory:
          read:
            - { scope: repo, max_bytes: 8192 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.plan_spec, change.conflict_summary], max_bytes: 12288 }
        outputs: [merge-verify.md]
        transitions:
          pass: test_review
          fail: conflict_resolve
  - id: doc
    label: "Closing Docs & Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.plan_spec, initiative.decisions], max_bytes: 12288 }
      propose_promotions: [project, repo, workflow_type, persona]
      in_repo_memory_editable: false
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const BUGFIX_FAST_V2_YAML: &str = r#"id: bugfix-fast-v2
version: 2
workflow_family: bugfix-fast
description: Fast reproduction, fix, test/review, and PR review/merge loop (implicit singleton Change).
stages:
  - id: reproduce
    label: "Reproduce Bug"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    outputs: [repro.md]
    transitions:
      pass: implement
  - id: implement
    label: "Fix & Regression Test"
    kind: harness
    board_column: implement
    persona: careful-implementer
    max_retries: 4
    transitions:
      pass: test_review
  - id: test_review
    label: "Verify Fix"
    kind: harness
    board_column: verify
    persona: adversarial-reviewer
    max_retries: 3
    checks: [tests, cross-arch]
    outputs: [test-report.json, review.md]
    transitions:
      pass: push_pr
      backtrack_implement: implement
  - id: push_pr
    label: "Push & Open PR"
    kind: harness
    board_column: pr_and_merge
    persona: release-operator
    max_retries: 2
    outputs: [pr-result.json]
    transitions:
      pass: pr_review_wait
  - id: pr_review_wait
    label: "PR Awaiting Review"
    kind: wait
    board_column: pr_and_merge
    max_cycles: 5
    sensor:
      plugin: pr-sensor
      poll_interval_secs: 90
      config: {}
    transitions:
      review_comment: implement
      changes_requested: implement
      ci_failed: implement
      closed_without_merge: $needs_intervention
      approved_and_green: merge
      merged_externally: $completed
  - id: merge
    label: "Merge PR"
    kind: harness
    board_column: pr_and_merge
    persona: release-operator
    max_retries: 2
    require_human_confirm: true
    outputs: [merge-result.json]
    transitions:
      pass: $completed
      conflict: implement
"#;

pub const REFACTOR_STACKED_V2_YAML: &str = r#"id: refactor-stacked-v2
version: 2
workflow_family: refactor-stacked
description: Stacked multi-PR refactor with strict Cross-Architecture enforcement.
delivery:
  branch_strategy: stacked
  on_plan_invalidated: auto_replan_v2
  max_plan_revisions: 3
stages:
  - id: discover
    label: "Refactor Discovery"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    outputs: [discovery.md]
    transitions:
      pass: plan
  - id: plan
    label: "Stacked Refactor Plan"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 4
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    label: "Plan Sign-Off"
    kind: human
    board_column: plan
    max_cycles: 4
    review_artifacts: [plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: execute_changes
      revise: plan
      cancel: $cancelled
  - id: execute_changes
    label: "Stacked Changes"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: sequential
    transitions:
      all_merged: doc
      plan_invalidated: plan
    stages:
      - id: implement
        label: "Implement Stacked Change"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 4
        transitions:
          pass: test_review
          plan_broken: $replan
      - id: test_review
        label: "Verify & Strict Cross-Arch"
        kind: harness
        board_column: verify
        persona: adversarial-reviewer
        max_retries: 4
        checks: [tests, cross-arch, living-docs]
        outputs: [test-report.json, review.md, arch-check.json]
        transitions:
          pass: pr_signoff
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: pr_signoff
        label: "Pre-PR Sign-Off"
        kind: human
        board_column: pr_and_merge
        max_cycles: 5
        review_artifacts: [review.md, engine-arch-check.json, merge-verify.md]
        transitions:
          approve: push_pr
          revise: implement
      - id: push_pr
        label: "Push Stacked PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        label: "PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 90
          config: {}
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve
          closed_without_merge: $needs_intervention
          approved_and_green: merge
          merged_externally: $change_done
      - id: merge
        label: "Merge Eligible PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: conflict_resolve
      - id: conflict_resolve
        label: "Resolve Restack Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        transitions:
          pass: merge_verify
      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        outputs: [merge-verify.md]
        transitions:
          pass: test_review
          fail: conflict_resolve
  - id: doc
    label: "Closing Docs & Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const RESEARCH_SPIKE_V2_YAML: &str = r#"id: research-spike-v2
version: 2
workflow_family: research-spike
description: Exploration, interactive briefing, and ADR/memory distillation (zero PRs).
stages:
  - id: discover
    label: "Explore & Prototype"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    outputs: [discovery.md]
    transitions:
      pass: discuss
  - id: discuss
    label: "Interactive Briefing & Grill"
    kind: harness
    board_column: discover
    persona: staff-architect
    max_retries: 3
    interactive_tools: [ask, brief, grill]
    outputs: [decisions.md]
    transitions:
      pass: brief_signoff
      re_discover: discover
  - id: brief_signoff
    label: "Spike Sign-Off"
    kind: human
    board_column: plan
    max_cycles: 3
    review_artifacts: [discovery.md, decisions.md]
    transitions:
      approve: doc
      revise: discuss
      cancel: $cancelled
  - id: doc
    label: "Distill ADR & Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const DOC_SYNC_V2_YAML: &str = r#"id: doc-sync-v2
version: 2
workflow_family: doc-sync
description: Documentation audit and docs-only PR loop (implicit singleton Change).
stages:
  - id: discover
    label: "Audit Stale Docs"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    outputs: [discovery.md]
    transitions:
      pass: doc
  - id: doc
    label: "Draft Documentation Updates"
    kind: harness
    board_column: implement
    persona: docs-curator
    max_retries: 3
    outputs: [docs-diff.md]
    transitions:
      pass: pr_signoff
  - id: pr_signoff
    label: "Docs Sign-Off"
    kind: human
    board_column: pr_and_merge
    max_cycles: 3
    review_artifacts: [docs-diff.md]
    transitions:
      approve: push_pr
      revise: doc
      cancel: $cancelled
  - id: push_pr
    label: "Open Docs PR"
    kind: harness
    board_column: pr_and_merge
    persona: release-operator
    max_retries: 2
    outputs: [pr-result.json]
    transitions:
      pass: pr_review_wait
  - id: pr_review_wait
    label: "Docs PR Awaiting Review"
    kind: wait
    board_column: pr_and_merge
    max_cycles: 5
    sensor:
      plugin: pr-sensor
      poll_interval_secs: 90
      config: {}
    transitions:
      review_comment: doc
      changes_requested: doc
      ci_failed: doc
      closed_without_merge: $needs_intervention
      merged_externally: $completed
"#;

/// Built-in 5-playbook Workflow v2 catalog (RFC-004 §4.4).
pub fn builtin_workflow_catalog() -> Vec<WorkflowSpecV2> {
    [
        FEATURE_SDLC_V2_YAML,
        BUGFIX_FAST_V2_YAML,
        REFACTOR_STACKED_V2_YAML,
        RESEARCH_SPIKE_V2_YAML,
        DOC_SYNC_V2_YAML,
    ]
    .into_iter()
    .map(|raw| parse_and_validate_workflow_v2(raw).expect("built-in WorkflowSpecV2 must be valid"))
    .collect()
}

pub fn load_builtin_workflow_yaml(id: &str) -> Option<&'static str> {
    match id {
        "feature-sdlc-v2" => Some(FEATURE_SDLC_V2_YAML),
        "bugfix-fast-v2" => Some(BUGFIX_FAST_V2_YAML),
        "refactor-stacked-v2" => Some(REFACTOR_STACKED_V2_YAML),
        "research-spike-v2" => Some(RESEARCH_SPIKE_V2_YAML),
        "doc-sync-v2" => Some(DOC_SYNC_V2_YAML),
        _ => None,
    }
}

/// Returns true if a flat delivery workflow (`bugfix-fast-v2`, `doc-sync-v2`) has external PR waits
/// without an explicit `change_loop` and therefore receives an implicit singleton Plan + Change (RFC-004 §4.4).
pub fn workflow_needs_implicit_singleton_change(spec: &WorkflowSpecV2) -> bool {
    let has_change_loop = spec.stages.iter().any(|s| s.kind == StageKind::ChangeLoop);
    let has_wait_sensor = spec.stages.iter().any(|s| s.kind == StageKind::Wait);
    !has_change_loop && has_wait_sensor
}

/// Parse and strictly validate either a v2 Workflow YAML (`version: 2`) OR a versionless legacy M1a
/// v1 Workflow YAML (such as `default-sdlc-v1`) upgraded deterministically in memory (RFC-004 §4.2 & §9.3).
pub fn parse_and_validate_workflow_v2(raw_yaml: &str) -> EngineResult<WorkflowSpecV2> {
    let probe: serde_yaml::Value =
        serde_yaml::from_str(raw_yaml).map_err(|e| EngineError::InvalidWorkflow {
            workflow_id: "<unknown>".into(),
            reason: format!("YAML parse error: {e}"),
        })?;

    if probe.get("version").is_none() {
        let v1 = parse_v1_workflow(raw_yaml)?;
        return Ok(adapt_v1_to_v2(&v1));
    }

    let spec: WorkflowSpecV2 =
        serde_yaml::from_str(raw_yaml).map_err(|e| EngineError::InvalidWorkflow {
            workflow_id: probe
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("<unknown>")
                .to_string(),
            reason: format!("WorkflowSpecV2 parse error: {e}"),
        })?;

    validate_workflow_v2(&spec)?;
    Ok(spec)
}

/// Returns true if the pinned YAML has no `version` field (legacy M1a v1 workflow).
pub fn is_legacy_v1_yaml(raw_yaml: &str) -> bool {
    serde_yaml::from_str::<serde_yaml::Value>(raw_yaml)
        .ok()
        .is_some_and(|v| v.get("version").is_none())
}

/// Deterministic in-memory adapter for legacy versionless M1a v1 workflows preserving `gate_after`
/// (`mode` + `on_revise`) as explicit zero-harness `StageKind::Human` sign-off stages (P1 #14).
pub fn adapt_v1_to_v2(v1: &WorkflowSpec) -> WorkflowSpecV2 {
    let mut stages = Vec::with_capacity(v1.stages.len() * 2);
    for s in &v1.stages {
        let gate_stage_id = s.gate_after.as_ref().map(|_| format!("{}_gate", s.id));
        let mut transitions = BTreeMap::new();
        if let Some(ref gid) = gate_stage_id {
            transitions.insert("pass".into(), gid.clone());
        } else if let Some(ref nxt) = s.next {
            transitions.insert("pass".into(), nxt.clone());
        } else {
            transitions.insert("pass".into(), "$completed".into());
        }
        if let Some(target) = s.on_fail_implement.as_ref().or(s.on_fail.as_ref()) {
            transitions.insert("backtrack_implement".into(), target.clone());
        }
        if let Some(target) = s.on_fail_plan.as_ref().or(s.on_fail.as_ref()) {
            transitions.insert("backtrack_plan".into(), target.clone());
        }
        stages.push(WorkflowStageSpecV2 {
            id: s.id.clone(),
            label: Some(s.id.clone()),
            kind: StageKind::Harness,
            board_column: SemanticBoardColumn::from_legacy_stage_id(&s.id),
            persona: Some(s.persona.clone()),
            prompt: None,
            max_retries: Some(s.max_retries.max(1)),
            max_cycles: None,
            interactive_tools: vec![],
            checks: s.checks.clone(),
            outputs: s.outputs.clone(),
            artifact_inputs: vec![],
            review_artifacts: vec![],
            allow_plan_edit: false,
            require_human_confirm: false,
            memory: None,
            sensor: None,
            source: None,
            execution: None,
            stages: vec![],
            transitions,
        });

        if let Some(ref gate_after) = s.gate_after {
            let gid = gate_stage_id.unwrap();
            let mut gate_transitions = BTreeMap::new();
            gate_transitions.insert(
                "approve".into(),
                s.next.clone().unwrap_or_else(|| "$completed".into()),
            );
            gate_transitions.insert("revise".into(), gate_after.on_revise.clone());
            let mode_lbl = match gate_after.mode {
                GateAfterMode::Interactive => "Interactive Plan Gate",
                GateAfterMode::PrSignoff => "PR Sign-Off Gate",
            };
            stages.push(WorkflowStageSpecV2 {
                id: gid,
                label: Some(mode_lbl.into()),
                kind: StageKind::Human,
                board_column: SemanticBoardColumn::from_legacy_stage_id(&s.id),
                persona: None,
                prompt: Some(format!("Approve or revise `{}` outputs.", s.id)),
                max_retries: None,
                max_cycles: Some(5),
                interactive_tools: vec![],
                checks: vec![],
                outputs: vec![],
                artifact_inputs: vec![],
                review_artifacts: s.outputs.clone(),
                allow_plan_edit: gate_after.mode == GateAfterMode::Interactive,
                require_human_confirm: false,
                memory: None,
                sensor: None,
                source: None,
                execution: None,
                stages: vec![],
                transitions: gate_transitions,
            });
        }
    }

    WorkflowSpecV2 {
        id: v1.id.clone(),
        version: 1,
        workflow_family: "feature-sdlc".into(),
        description: Some("Adapted legacy M1a v1 workflow".into()),
        memory_defaults: MemoryDefaultsConfig::default(),
        delivery: DeliveryConfig::default(),
        task_memory: TaskMemoryConfig::default(),
        stages,
    }
}

/// Enforce ALL RFC-004 §4.2 static validation rules:
/// 1. Scope-constrained terminal/control targets.
/// 2. Executor purity (`harness` MUST have non-empty `persona` & `max_retries >= 1`;
///    `human`/`wait` MUST NOT have `persona`; at most one `change_loop`).
/// 3. Mathematical cycle bounding: induced subgraph `G[V_unbounded]` MUST be strictly acyclic (Kahn sort).
/// 4. `in_repo_memory_editable: true` forbidden on outer stages.
pub fn validate_workflow_v2(spec: &WorkflowSpecV2) -> EngineResult<()> {
    if spec.id.trim().is_empty() {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "workflow id must not be empty".into(),
        });
    }
    if spec.version != 2 {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: format!(
                "unsupported workflow version `{}` (expected 2)",
                spec.version
            ),
        });
    }
    if spec.workflow_family.trim().is_empty() {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "workflow_family must not be empty".into(),
        });
    }
    if spec.stages.is_empty() {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "workflow must contain at least one stage".into(),
        });
    }

    let change_loop_count = spec
        .stages
        .iter()
        .filter(|s| s.kind == StageKind::ChangeLoop)
        .count();
    if change_loop_count > 1 {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: format!(
                "at most one `change_loop` stage is permitted, found {change_loop_count}"
            ),
        });
    }

    validate_stage_scope(
        &spec.id,
        &spec.stages,
        false,
        spec.delivery.max_plan_revisions,
    )?;

    for s in &spec.stages {
        if s.kind == StageKind::ChangeLoop {
            if s.stages.is_empty() {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!("change_loop stage `{}` must declare inner stages", s.id),
                });
            }
            if s.stages
                .iter()
                .any(|inner| inner.kind == StageKind::ChangeLoop)
            {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: "nested `change_loop` inside `change_loop` is forbidden".into(),
                });
            }
            validate_stage_scope(&spec.id, &s.stages, true, spec.delivery.max_plan_revisions)?;
        }
    }

    Ok(())
}

fn validate_stage_scope(
    workflow_id: &str,
    stages: &[WorkflowStageSpecV2],
    is_inner_change_loop: bool,
    max_plan_revisions: u32,
) -> EngineResult<()> {
    let mut stage_ids = BTreeSet::new();
    for stage in stages {
        if stage.id.trim().is_empty() {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: "stage id must not be empty".into(),
            });
        }
        if !stage_ids.insert(stage.id.as_str()) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!("duplicate stage id `{}`", stage.id),
            });
        }

        // Executor purity checks (RFC-004 §4.2 #2)
        match stage.kind {
            StageKind::Harness => {
                if stage
                    .persona
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "harness stage `{}` must declare a non-empty `persona`",
                            stage.id
                        ),
                    });
                }
                if stage.max_retries.unwrap_or(0) < 1 {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "harness stage `{}` must declare `max_retries >= 1`",
                            stage.id
                        ),
                    });
                }
            }
            StageKind::Human | StageKind::Wait => {
                if stage.persona.is_some() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "{:?} stage `{}` must NOT declare a `persona`",
                            stage.kind, stage.id
                        ),
                    });
                }
                if stage.kind == StageKind::Wait && stage.sensor.is_none() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!("wait stage `{}` must declare a `sensor` block", stage.id),
                    });
                }
            }
            StageKind::ChangeLoop => {
                if stage.persona.is_some() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "change_loop stage `{}` must NOT declare a `persona`",
                            stage.id
                        ),
                    });
                }
            }
        }

        // `in_repo_memory_editable: true` forbidden on outer stages (RFC-004 §4.2 #4)!
        if !is_inner_change_loop
            && stage
                .memory
                .as_ref()
                .is_some_and(|m| m.in_repo_memory_editable)
        {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!(
                    "outer stage `{}` cannot set `in_repo_memory_editable: true` (permitted only inside change_loop)",
                    stage.id
                ),
            });
        }
    }

    // Scope-constrained transition target checks (RFC-004 §4.2 #1)
    let allowed_controls: &[&str] = if is_inner_change_loop {
        &["$change_done", "$replan", "$needs_intervention"]
    } else {
        &["$completed", "$cancelled", "$needs_intervention"]
    };

    for stage in stages {
        for (key, target) in &stage.transitions {
            if key.trim().is_empty() {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!("stage `{}` contains blank transition key", stage.id),
                });
            }
            if target.starts_with('$') {
                if !allowed_controls.contains(&target.as_str()) {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "stage `{}` transition `{key}` targets `{target}` which is forbidden in this scope",
                            stage.id
                        ),
                    });
                }
            } else if !stage_ids.contains(target.as_str()) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "stage `{}` transition `{key}` references unknown stage `{target}`",
                        stage.id
                    ),
                });
            }
        }
    }

    // Mathematical Kahn cycle bounding over `G[V_unbounded]` (RFC-004 §4.2 #3):
    // Remove all vertices with an explicit positive cycle cap; the remaining induced subgraph MUST be acyclic!
    let is_bounded = |s: &WorkflowStageSpecV2| -> bool {
        match s.kind {
            StageKind::Harness => s.max_retries.unwrap_or(0) >= 1,
            StageKind::Human | StageKind::Wait => s.max_cycles.unwrap_or(0) >= 1,
            StageKind::ChangeLoop => max_plan_revisions >= 1,
        }
    };
    let unbounded: BTreeSet<&str> = stages
        .iter()
        .filter(|s| !is_bounded(s))
        .map(|s| s.id.as_str())
        .collect();

    if !unbounded.is_empty() {
        let mut indegree: BTreeMap<&str, usize> =
            unbounded.iter().map(|&id| (id, 0usize)).collect();
        let mut adj: BTreeMap<&str, Vec<&str>> =
            unbounded.iter().map(|&id| (id, Vec::new())).collect();

        for s in stages {
            if !unbounded.contains(s.id.as_str()) {
                continue;
            }
            let mut targets_seen = BTreeSet::new();
            for target in s.transitions.values() {
                if unbounded.contains(target.as_str()) && targets_seen.insert(target.as_str()) {
                    if target.as_str() == s.id.as_str() {
                        return Err(EngineError::InvalidWorkflow {
                            workflow_id: workflow_id.into(),
                            reason: format!(
                                "unbounded self-loop detected on stage `{}` (declare `max_cycles >= 1`)",
                                s.id
                            ),
                        });
                    }
                    adj.get_mut(s.id.as_str()).unwrap().push(target.as_str());
                    *indegree.get_mut(target.as_str()).unwrap() += 1;
                }
            }
        }

        let mut queue: VecDeque<&str> = indegree
            .iter()
            .filter_map(|(&id, &deg)| if deg == 0 { Some(id) } else { None })
            .collect();
        let mut visited = 0usize;
        while let Some(u) = queue.pop_front() {
            visited += 1;
            for &v in &adj[u] {
                let d = indegree.get_mut(v).unwrap();
                *d -= 1;
                if *d == 0 {
                    queue.push_back(v);
                }
            }
        }
        if visited != unbounded.len() {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: "unbounded transition cycle detected in G[V_unbounded]; every cycle must traverse a stage with explicit max_retries/max_cycles >= 1".into(),
            });
        }
    }

    // P1 #14 (RFC-004 §4.2 #2): Independently verify that EVERY `Human` or `Wait` stage
    // participating in ANY directed cycle (even one containing a capped harness!) declares `max_cycles >= 1`!
    let full_adj: BTreeMap<&str, Vec<&str>> = stages
        .iter()
        .map(|s| {
            let outs: Vec<&str> = s
                .transitions
                .values()
                .filter(|t| stage_ids.contains(t.as_str()))
                .map(String::as_str)
                .collect();
            (s.id.as_str(), outs)
        })
        .collect();
    for s in stages {
        if matches!(s.kind, StageKind::Human | StageKind::Wait) && s.max_cycles.unwrap_or(0) < 1 {
            // BFS from s's outgoing edges: if s is reachable from itself, s is in a cycle!
            let mut visited_set = BTreeSet::new();
            let mut q = VecDeque::new();
            for &nxt in &full_adj[s.id.as_str()] {
                if visited_set.insert(nxt) {
                    q.push_back(nxt);
                }
            }
            while let Some(cur) = q.pop_front() {
                if cur == s.id.as_str() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "cyclic {:?} stage `{}` must declare `max_cycles >= 1`",
                            s.kind, s.id
                        ),
                    });
                }
                for &nxt in &full_adj[cur] {
                    if visited_set.insert(nxt) {
                        q.push_back(nxt);
                    }
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_workflows_web_fixture_matches_rust_catalog_exactly() {
        let out_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../web/src/lib/generated/builtin-workflows.json");
        let catalog = builtin_workflow_catalog();
        let serialized = format!(
            "{}\n",
            serde_json::to_string_pretty(&catalog).expect("serialize builtin_workflow_catalog")
        );
        if std::env::var_os("FACTORY_EXPORT_WORKFLOWS").is_some() {
            std::fs::write(&out_path, &serialized).expect("write builtin-workflows.json");
        }
        let existing = std::fs::read_to_string(&out_path).unwrap_or_else(|e| {
            panic!(
                "missing generated web workflow fixture at {} ({e}); run with FACTORY_EXPORT_WORKFLOWS=1",
                out_path.display()
            )
        });
        let parsed: Vec<WorkflowSpecV2> =
            serde_json::from_str(&existing).expect("parse builtin-workflows.json");
        assert_eq!(
            parsed, catalog,
            "web/src/lib/generated/builtin-workflows.json drifted from factory_engine::builtin_workflow_catalog()"
        );
    }
}
