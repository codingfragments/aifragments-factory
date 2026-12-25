//! Workflow v2 Runtime Helpers:
//! - Atomic zero-harness `kind: human` stage + `HumanStageDecision` creation (`open_human_stage_and_gate_atomic`)
//! - Atomic zero-harness `kind: wait` stage + `ExternalWait` creation (`open_wait_stage_and_external_wait_atomic`)
//! - Durable named `outcome_transition` resolution & `(run_id, change_id, stage_id)` cycle-cap checking (RFC-004 §4.1–4.2).

use std::sync::Mutex;

use factory_domain::*;
use factory_store::FactoryStore;
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V2TransitionTarget {
    Stage(String),
    Completed,
    Cancelled,
    ChangeDone,
    Replan,
    NeedsIntervention {
        reason: String,
        /// `true` strictly for unrecognized transition keys emitted by a harness stage (eligible
        /// for bounded automatic `factory-controller` recovery); `false` for intentional
        /// `$needs_intervention` or exhausted workflow caps.
        auto_recoverable: bool,
    },
}

/// Atomically open a zero-harness `kind: human` stage attempt (`node_id: None`, `persona_id: None`)
/// AND its coordinator-only `GateType::HumanStageDecision` gate in ONE SQLite transaction (P0 #3).
#[allow(clippy::too_many_arguments)]
pub fn open_human_stage_decision(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    change_id: Option<&str>,
    stage: &WorkflowStageSpecV2,
    parent_attempt_id: Option<&str>,
    transition_reason: Option<&str>,
    artifact_ids: Vec<String>,
    now_ms: i64,
) -> EngineResult<(StageAttempt, GateRecord)> {
    if stage.kind != StageKind::Human {
        return Err(EngineError::InvalidState(format!(
            "stage `{}` is `{:?}`, expected `human`",
            stage.id, stage.kind
        )));
    }
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let prior = s.list_stage_attempts(Some(run_id))?;
    // P1 #3: Resolve the Run's Workflow v2 spec so `open_human_stage_decision` computes the exact
    // canonical `concurrency_review_required` flag (never bypassing `stage_requires_concurrency_review`!).
    let conc_required = s
        .list_runs()?
        .into_iter()
        .find(|r| r.id == run_id)
        .and_then(|r| crate::workflow_v2::parse_and_validate_workflow_v2(&r.workflow_yaml).ok())
        .map(|wf| stage_requires_concurrency_review(&wf, stage, change_id.is_some()))
        .unwrap_or(stage.allow_plan_edit);
    let (attempt, gate) = build_human_stage_and_gate(
        &prior,
        run_id,
        change_id,
        stage,
        parent_attempt_id,
        transition_reason,
        artifact_ids,
        conc_required,
        now_ms,
    );
    s.open_human_stage_and_gate_atomic(&attempt, &gate, now_ms)?;
    Ok((attempt, gate))
}

/// Canonical scope-aware predicate: true whenever a Human gate permits `plan.yaml` editing OR
/// any of its transitions (resolved in `in_change_loop` scope!) targets a `StageKind::ChangeLoop`
/// stage or `$replan` under `auto_replan_v2` (RFC-006 §5.2, P1 #5 & Pass 15 P2).
pub fn stage_requires_concurrency_review(
    workflow: &WorkflowSpecV2,
    stage: &WorkflowStageSpecV2,
    in_change_loop: bool,
) -> bool {
    stage.allow_plan_edit
        || stage.transitions.values().any(|tid| {
            (tid == "$replan"
                && workflow.delivery.on_plan_invalidated == PlanInvalidationPolicy::AutoReplanV2)
                || find_stage_v2(workflow, tid, in_change_loop)
                    .ok()
                    .is_some_and(|s| s.kind == StageKind::ChangeLoop)
        })
}

#[allow(clippy::too_many_arguments)]
pub fn build_human_stage_and_gate(
    prior_attempts: &[StageAttempt],
    run_id: &str,
    change_id: Option<&str>,
    stage: &WorkflowStageSpecV2,
    parent_attempt_id: Option<&str>,
    transition_reason: Option<&str>,
    artifact_ids: Vec<String>,
    concurrency_review_required: bool,
    now_ms: i64,
) -> (StageAttempt, GateRecord) {
    let next_attempt_no = prior_attempts
        .iter()
        .filter(|a| a.stage_id == stage.id && a.change_id.as_deref() == change_id)
        .map(|a| a.attempt_no)
        .max()
        .unwrap_or(0)
        .saturating_add(1);

    let attempt = StageAttempt {
        id: format!("att-{}", Uuid::new_v4().simple()),
        run_id: run_id.to_string(),
        change_id: change_id.map(str::to_string),
        stage_id: stage.id.clone(),
        stage_kind: StageKind::Human,
        board_column: stage.board_column,
        stage_label: stage.label.clone().or_else(|| Some(stage.id.clone())),
        attempt_no: next_attempt_no,
        parent_attempt_id: parent_attempt_id.map(str::to_string),
        transition_reason: transition_reason.map(str::to_string),
        node_id: None,
        harness_id: None,
        persona_id: None,
        mux_handle: None,
        last_event_offset: 0,
        status: StageAttemptStatus::WaitingForHuman,
        verdict: None,
        outcome_transition: None,
        intervention_reason: None,
        started_at_ms: now_ms,
        ended_at_ms: None,
    };

    let transitions: Vec<String> = stage.transitions.keys().cloned().collect();
    let gate = GateRecord {
        id: format!("gate-hsd-{}", Uuid::new_v4().simple()),
        run_id: run_id.to_string(),
        attempt_id: attempt.id.clone(),
        gate_type: GateType::HumanStageDecision,
        status: GateStatus::Pending,
        request: GatePayload::HumanStageDecision {
            stage_id: stage.id.clone(),
            stage_label: stage.label.clone(),
            prompt: stage.prompt.clone(),
            artifact_ids,
            transitions,
            allow_plan_edit: stage.allow_plan_edit,
            concurrency_review_required,
        },
        response: None,
        created_at_ms: now_ms,
        resolved_at_ms: None,
    };
    (attempt, gate)
}

#[allow(clippy::too_many_arguments)]
pub fn build_wait_stage_and_external_wait(
    prior_attempts: &[StageAttempt],
    run_id: &str,
    change_id: Option<&str>,
    stage: &WorkflowStageSpecV2,
    parent_attempt_id: Option<&str>,
    transition_reason: Option<&str>,
    now_ms: i64,
) -> EngineResult<(StageAttempt, ExternalWait)> {
    let next_attempt_no = prior_attempts
        .iter()
        .filter(|a| a.stage_id == stage.id && a.change_id.as_deref() == change_id)
        .map(|a| a.attempt_no)
        .max()
        .unwrap_or(0)
        .saturating_add(1);

    let attempt = StageAttempt {
        id: format!("att-{}", Uuid::new_v4().simple()),
        run_id: run_id.to_string(),
        change_id: change_id.map(str::to_string),
        stage_id: stage.id.clone(),
        stage_kind: StageKind::Wait,
        board_column: stage.board_column,
        stage_label: stage.label.clone().or_else(|| Some(stage.id.clone())),
        attempt_no: next_attempt_no,
        parent_attempt_id: parent_attempt_id.map(str::to_string),
        transition_reason: transition_reason.map(str::to_string),
        node_id: None,
        harness_id: None,
        persona_id: None,
        mux_handle: None,
        last_event_offset: 0,
        status: StageAttemptStatus::WaitingForExternal,
        verdict: None,
        outcome_transition: None,
        intervention_reason: None,
        started_at_ms: now_ms,
        ended_at_ms: None,
    };

    let (plugin_id, cfg_json) = match &stage.sensor {
        Some(sensor) => {
            let mut val = sensor.config.clone();
            if let Some(obj) = val.as_object_mut() {
                obj.entry("poll_interval_secs".to_string())
                    .or_insert_with(|| serde_json::json!(sensor.poll_interval_secs));
            }
            (sensor.plugin.clone(), serde_json::to_string(&val)?)
        }
        None => ("pr-sensor".into(), "{}".into()),
    };
    let wait = ExternalWait {
        id: format!("wait-{}", Uuid::new_v4().simple()),
        run_id: run_id.to_string(),
        attempt_id: attempt.id.clone(),
        plugin_id,
        status: ExternalWaitStatus::Pending,
        sensor_config_json: cfg_json,
        created_at_ms: now_ms,
        resolved_at_ms: None,
        consumed_at_ms: None,
    };
    Ok((attempt, wait))
}

/// Resolve the next v2 transition target for a completed stage attempt using its durable
/// `stage_attempts.outcome_transition` verbatim (recovering non-default named transitions such as
/// `verdict: Pass, transition: "re_discover"` after crashes — RFC-004 §4.1 & Acceptance Check #3!),
/// while enforcing scoped `(run_id, change_id, stage_id)` cycle/retry caps!
pub fn resolve_attempt_v2_transition_target(
    store: &Mutex<FactoryStore>,
    workflow: &WorkflowSpecV2,
    run_id: &str,
    attempt_id: &str,
) -> EngineResult<V2TransitionTarget> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let all_attempts = s.list_stage_attempts(Some(run_id))?;
    let attempt = all_attempts
        .iter()
        .find(|a| a.id == attempt_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "stage_attempt",
            id: attempt_id.to_string(),
        })?;

    resolve_transition_target_from_key(
        workflow,
        &all_attempts,
        &attempt.stage_id,
        attempt.change_id.as_deref(),
        attempt.outcome_transition.as_deref(),
        attempt.verdict,
        attempt.transition_reason.as_deref(),
    )
}

pub fn resolve_transition_target_from_key(
    workflow: &WorkflowSpecV2,
    all_attempts: &[StageAttempt],
    stage_id: &str,
    change_id: Option<&str>,
    explicit_outcome: Option<&str>,
    verdict: Option<StageVerdict>,
    transition_reason: Option<&str>,
) -> EngineResult<V2TransitionTarget> {
    let stage = find_stage_v2(workflow, stage_id, change_id.is_some())?;
    let transition_key = if let Some(key) = explicit_outcome {
        key.to_string()
    } else if let Some(v) = verdict {
        HarnessEvent::resolve_stage_transition(v, None)
            .map_err(|e| EngineError::InvalidState(e.to_string()))?
    } else {
        return Err(EngineError::InvalidState(format!(
            "stage `{stage_id}` has neither outcome_transition nor verdict"
        )));
    };

    if transition_key == "$needs_intervention" {
        return Ok(V2TransitionTarget::NeedsIntervention {
            reason: "stage requested human intervention".into(),
            auto_recoverable: false,
        });
    }

    let Some(target) = stage.transitions.get(&transition_key) else {
        return Ok(V2TransitionTarget::NeedsIntervention {
            reason: format!(
                "stage `{}` emitted unrecognized transition key `{transition_key}`",
                stage.id
            ),
            auto_recoverable: true,
        });
    };

    match target.as_str() {
        "$completed" => Ok(V2TransitionTarget::Completed),
        "$cancelled" => Ok(V2TransitionTarget::Cancelled),
        "$change_done" => Ok(V2TransitionTarget::ChangeDone),
        "$replan" => Ok(V2TransitionTarget::Replan),
        "$needs_intervention" => Ok(V2TransitionTarget::NeedsIntervention {
            reason: format!("stage `{}` transitioned to `$needs_intervention`", stage.id),
            auto_recoverable: false,
        }),
        raw_next_stage_id => {
            // Track 2C P1 #8: Apply the post-restack verification shortcut strictly on an ordinary
            // resolved `"pass"` publication transition BEFORE target-specific cap validation so
            // explicit backtracking (`outcome_transition: "backtrack_implement"`) is NEVER
            // overridden AND `pr_review_wait`'s own stage cap is enforced!
            let next_stage_id = if change_id.is_some()
                && stage_id == "test_review"
                && transition_reason == Some("post_restack_verify")
                && transition_key == "pass"
                && matches!(
                    raw_next_stage_id,
                    "pr_signoff" | "push_pr" | "pr_review_wait"
                )
                && find_stage_v2(workflow, "pr_review_wait", true).is_ok()
            {
                "pr_review_wait"
            } else {
                raw_next_stage_id
            };
            let next_stage = find_stage_v2(workflow, next_stage_id, change_id.is_some())?;
            let count_in_scope = all_attempts
                .iter()
                .filter(|a| a.stage_id == next_stage_id && a.change_id.as_deref() == change_id)
                .count() as u32;
            let cap = match next_stage.kind {
                StageKind::Harness => next_stage.max_retries,
                StageKind::Human | StageKind::Wait => next_stage.max_cycles,
                StageKind::ChangeLoop => Some(workflow.delivery.max_plan_revisions),
            };
            if let Some(max_allowed) = cap
                && count_in_scope >= max_allowed
            {
                return Ok(V2TransitionTarget::NeedsIntervention {
                    reason: format!(
                        "stage `{next_stage_id}` reached its cap ({max_allowed}) in scope {change_id:?}"
                    ),
                    auto_recoverable: false,
                });
            }
            Ok(V2TransitionTarget::Stage(next_stage_id.to_string()))
        }
    }
}

pub fn find_stage_v2<'a>(
    workflow: &'a WorkflowSpecV2,
    stage_id: &str,
    in_change_loop: bool,
) -> EngineResult<&'a WorkflowStageSpecV2> {
    if in_change_loop
        && let Some(loop_stage) = workflow
            .stages
            .iter()
            .find(|s| s.kind == StageKind::ChangeLoop)
        && let Some(inner) = loop_stage.stages.iter().find(|s| s.id == stage_id)
    {
        return Ok(inner);
    }
    workflow
        .stages
        .iter()
        .find(|s| s.id == stage_id)
        .ok_or_else(|| EngineError::InvalidWorkflow {
            workflow_id: workflow.id.clone(),
            reason: format!("stage `{stage_id}` not found in workflow"),
        })
}
