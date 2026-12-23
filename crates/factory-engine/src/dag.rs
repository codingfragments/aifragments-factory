use std::collections::{BTreeMap, BTreeSet};

use factory_domain::{
    ArchCheckReport, GateAfterMode, StageAttempt, StageAttemptStatus, StageVerdict, WorkflowSpec,
    WorkflowStageSpec,
};

use crate::error::{EngineError, EngineResult};
use crate::worktrees::validate_safe_slug;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DagDecision {
    HoldForTakeover,
    OpenStageGate {
        stage_id: String,
        mode: GateAfterMode,
        on_revise: String,
    },
    AdvanceStage {
        next_stage_id: String,
        next_attempt_no: u32,
        reason: String,
    },
    BacktrackStage {
        target_stage_id: String,
        next_attempt_no: u32,
        reason: String,
    },
    EscalateRetryExhausted {
        target_stage_id: String,
        max_retries: u32,
        reason: String,
    },
    /// Deterministic Cross-Arch blocker triggered on a stage with no configured backtrack target (P1 #9).
    EscalateUnroutableBlocker {
        stage_id: String,
        reason: String,
    },
    /// Typed escalation strictly for unrecognized workflow transition keys emitted by a harness
    /// stage — eligible for bounded automatic `factory-controller` recovery (PR 0 P1 #1).
    EscalateRecoverableTransition {
        stage_id: String,
        reason: String,
    },
    EscalateNeedsHuman {
        stage_id: String,
    },
    CompleteRun,
}

/// Parse and structurally validate a declarative `WorkflowSpec` YAML (RFC-003).
/// Rejects unknown targets AND unbounded cycles in the forward `next` graph (P1 #9).
pub fn parse_and_validate_workflow(yaml: &str) -> EngineResult<WorkflowSpec> {
    let spec: WorkflowSpec =
        serde_yaml::from_str(yaml).map_err(|e| EngineError::InvalidWorkflow {
            workflow_id: "unknown".into(),
            reason: format!("YAML parse error: {e}"),
        })?;
    validate_workflow(&spec)?;
    Ok(spec)
}

pub fn validate_workflow(spec: &WorkflowSpec) -> EngineResult<()> {
    if spec.id.trim().is_empty() {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "workflow id must not be empty".into(),
        });
    }
    if spec.stages.is_empty() {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "workflow must contain at least one stage".into(),
        });
    }

    let mut stage_ids = BTreeSet::new();
    let mut next_map: BTreeMap<&str, &str> = BTreeMap::new();
    for stage in &spec.stages {
        validate_safe_slug("stage.id", &stage.id)?;
        if stage.id == factory_domain::CONTROLLER_RECOVER_STAGE_ID {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id.clone(),
                reason: format!(
                    "stage id `{}` is reserved for offside factory-controller recovery",
                    factory_domain::CONTROLLER_RECOVER_STAGE_ID
                ),
            });
        }
        if !stage_ids.insert(stage.id.as_str()) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id.clone(),
                reason: format!("duplicate stage id `{}`", stage.id),
            });
        }
        if let Some(ref nxt) = stage.next {
            next_map.insert(stage.id.as_str(), nxt.as_str());
        }
    }

    for stage in &spec.stages {
        let targets: [(&str, Option<&str>); 5] = [
            ("next", stage.next.as_deref()),
            ("on_fail", stage.on_fail.as_deref()),
            ("on_fail_implement", stage.on_fail_implement.as_deref()),
            ("on_fail_plan", stage.on_fail_plan.as_deref()),
            (
                "gate_after.on_revise",
                stage.gate_after.as_ref().map(|g| g.on_revise.as_str()),
            ),
        ];
        for (field, target) in targets {
            if let Some(t) = target
                && !stage_ids.contains(t)
            {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!(
                        "stage `{}` field `{field}` references unknown stage `{t}`",
                        stage.id
                    ),
                });
            }
        }
    }

    // P1 #9: Reject unbounded cycles in the forward `next` graph (self-loops or multi-stage cycles).
    for start in &stage_ids {
        let mut seen = BTreeSet::new();
        let mut cur = *start;
        while let Some(&nxt) = next_map.get(cur) {
            if !seen.insert(cur) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!(
                        "unbounded forward `next` cycle detected involving stage `{cur}`"
                    ),
                });
            }
            if nxt == *start || seen.contains(nxt) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!(
                        "unbounded forward `next` cycle detected involving stage `{nxt}`"
                    ),
                });
            }
            cur = nxt;
        }
    }

    Ok(())
}

pub fn find_stage<'a>(
    spec: &'a WorkflowSpec,
    stage_id: &str,
) -> EngineResult<&'a WorkflowStageSpec> {
    spec.stages
        .iter()
        .find(|s| s.id == stage_id)
        .ok_or_else(|| EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: format!("stage `{stage_id}` not found in workflow"),
        })
}

fn next_attempt_number(prior_attempts: &[StageAttempt], stage_id: &str) -> u32 {
    prior_attempts
        .iter()
        .filter(|a| a.stage_id == stage_id)
        .map(|a| a.attempt_no)
        .max()
        .unwrap_or(0)
        .saturating_add(1)
}

fn check_backtrack_budget(
    spec: &WorkflowSpec,
    prior_attempts: &[StageAttempt],
    target_stage_id: &str,
    reason: String,
) -> EngineResult<DagDecision> {
    let target = find_stage(spec, target_stage_id)?;
    let next_attempt_no = next_attempt_number(prior_attempts, target_stage_id);
    let max_allowed_attempt = target.max_retries.saturating_add(1);
    if next_attempt_no > max_allowed_attempt {
        return Ok(DagDecision::EscalateRetryExhausted {
            target_stage_id: target_stage_id.to_string(),
            max_retries: target.max_retries,
            reason,
        });
    }
    Ok(DagDecision::BacktrackStage {
        target_stage_id: target_stage_id.to_string(),
        next_attempt_no,
        reason,
    })
}

/// Pure, deterministic DAG transition decision upon stage completion (RFC-003).
pub fn decide_stage_completion(
    spec: &WorkflowSpec,
    completed_attempt: &StageAttempt,
    prior_attempts: &[StageAttempt],
    arch_report: Option<&ArchCheckReport>,
    strict_arch_blocking: bool,
) -> EngineResult<DagDecision> {
    if completed_attempt.status == StageAttemptStatus::PausedForTakeover {
        return Ok(DagDecision::HoldForTakeover);
    }

    let stage = find_stage(spec, &completed_attempt.stage_id)?;
    let verdict = completed_attempt.verdict.ok_or_else(|| {
        EngineError::InvalidState(format!(
            "attempt `{}` has no terminal verdict yet",
            completed_attempt.id
        ))
    })?;

    match verdict {
        StageVerdict::NeedsHuman => Ok(DagDecision::EscalateNeedsHuman {
            stage_id: stage.id.clone(),
        }),
        StageVerdict::BacktrackImplement => {
            let target = stage
                .on_fail_implement
                .as_deref()
                .or(stage.on_fail.as_deref())
                .ok_or_else(|| EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!(
                        "stage `{}` has no backtrack target for BacktrackImplement",
                        stage.id
                    ),
                })?;
            check_backtrack_budget(
                spec,
                prior_attempts,
                target,
                format!("{}_backtrack_implement", stage.id),
            )
        }
        StageVerdict::BacktrackPlan => {
            let target = stage
                .on_fail_plan
                .as_deref()
                .or(stage.on_fail.as_deref())
                .ok_or_else(|| EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!(
                        "stage `{}` has no backtrack target for BacktrackPlan",
                        stage.id
                    ),
                })?;
            check_backtrack_budget(
                spec,
                prior_attempts,
                target,
                format!("{}_backtrack_plan", stage.id),
            )
        }
        StageVerdict::Pass => {
            // Deterministic Cross-Architecture HardBlocker check before opening PR Gate or advancing
            if let Some(report) = arch_report
                && report.should_auto_backtrack(strict_arch_blocking)
            {
                let reason = format!(
                    "cross_arch_blocker: {} violation(s)",
                    report.violations.len()
                );
                if let Some(target) = stage
                    .on_fail_implement
                    .as_deref()
                    .or(stage.on_fail.as_deref())
                {
                    return check_backtrack_budget(spec, prior_attempts, target, reason);
                }
                // P1 #9: Never silently ignore an unroutable blocker — escalate for intervention!
                return Ok(DagDecision::EscalateUnroutableBlocker {
                    stage_id: stage.id.clone(),
                    reason,
                });
            }

            if let Some(ref gate_spec) = stage.gate_after {
                return Ok(DagDecision::OpenStageGate {
                    stage_id: stage.id.clone(),
                    mode: gate_spec.mode,
                    on_revise: gate_spec.on_revise.clone(),
                });
            }

            if let Some(ref next_id) = stage.next {
                let next_attempt_no = next_attempt_number(prior_attempts, next_id);
                Ok(DagDecision::AdvanceStage {
                    next_stage_id: next_id.clone(),
                    next_attempt_no,
                    reason: format!("{}_pass", stage.id),
                })
            } else {
                Ok(DagDecision::CompleteRun)
            }
        }
    }
}

/// Pure transition decision after a human resolves a `StageApproval` gate.
/// Strictly requires `stage.gate_after.is_some()` (P0 #1).
pub fn decide_stage_gate_resolution(
    spec: &WorkflowSpec,
    stage_id: &str,
    prior_attempts: &[StageAttempt],
    approved: bool,
) -> EngineResult<DagDecision> {
    let stage = find_stage(spec, stage_id)?;
    let gate_spec = stage
        .gate_after
        .as_ref()
        .ok_or_else(|| EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: format!("stage `{stage_id}` does not declare `gate_after`"),
        })?;

    if approved {
        if let Some(ref next_id) = stage.next {
            let next_attempt_no = next_attempt_number(prior_attempts, next_id);
            Ok(DagDecision::AdvanceStage {
                next_stage_id: next_id.clone(),
                next_attempt_no,
                reason: format!("{stage_id}_gate_approved"),
            })
        } else {
            Ok(DagDecision::CompleteRun)
        }
    } else {
        let next_attempt_no = next_attempt_number(prior_attempts, &gate_spec.on_revise);
        Ok(DagDecision::BacktrackStage {
            target_stage_id: gate_spec.on_revise.clone(),
            next_attempt_no,
            reason: format!("{stage_id}_gate_revision_requested"),
        })
    }
}
