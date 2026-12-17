//! Vendor-neutral External PR Sensor evaluator (RFC-004 §5.2 & §6):
//! - Cross-generation deduplication via `external_event_ledger`
//! - Stale/superseded Plan/Change wait rejection
//! - Per-Repository Merge Eligibility Invariant enforcement (blocks non-final stacked merges!)
//! - Multi-repo Change PR set aggregation (completes ONLY when ALL required PRs merge into default_branch)
//! - Deterministic poll precedence (`1..=6`) & comment coalescing into `task.change.review_comments`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use factory_domain::*;
use factory_memory::sha256_hex;
use factory_plugins::{PrPollRequest, PrPollResponse, PrSensorPlugin};
use factory_store::FactoryStore;
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SensorEvaluationOutcome {
    /// Wait is superseded, already consumed, or belongs to a non-active Plan/Change (rejected cleanly).
    StaleWaitRejected { reason: String },
    /// Change or Run is `PausedForTakeover`: observations recorded in ledger, transition deferred!
    DeferredForTakeover { observed_new_events: usize },
    /// Polled cleanly; no actionable new transition yet (e.g. partial multi-repo merge or quiet PR).
    StillWaiting {
        observed_new_events: usize,
        merged_repo_count: usize,
        total_repo_count: usize,
    },
    /// Non-final stacked merge or integrity violation escalated to `NeedsIntervention`.
    EscalatedIntervention { reason: String },
    /// Actionable transition matched & atomically consumed (`external_waits` + `stage_attempts`).
    TransitionTriggered {
        transition_key: String,
        coalesced_comments: usize,
    },
}

/// Poll all unmerged repository PRs of a `Change` via the vendor-neutral `PrSensorPlugin`
/// and evaluate the aggregated sensor decision (RFC-004 §5.2 & §6).
pub async fn poll_and_evaluate_external_wait(
    store: &Mutex<FactoryStore>,
    plugin: &dyn PrSensorPlugin,
    run_id: &str,
    wait_id: &str,
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    let (wait, attempt, change, repo_prs, repos_by_id) = {
        let s = store
            .lock()
            .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
        let wait = s
            .list_external_waits(Some(run_id), false)?
            .into_iter()
            .find(|w| w.id == wait_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "external_wait",
                id: wait_id.to_string(),
            })?;
        if wait.status != ExternalWaitStatus::Pending || wait.consumed_at_ms.is_some() {
            return Ok(SensorEvaluationOutcome::StaleWaitRejected {
                reason: format!(
                    "wait `{wait_id}` is already `{:?}` or consumed",
                    wait.status
                ),
            });
        }

        let attempt = s
            .list_stage_attempts(Some(run_id))?
            .into_iter()
            .find(|a| a.id == wait.attempt_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "stage_attempt",
                id: wait.attempt_id.clone(),
            })?;
        let Some(ref change_id) = attempt.change_id else {
            return Ok(SensorEvaluationOutcome::StaleWaitRejected {
                reason: "external wait attempt has no Change owner".into(),
            });
        };
        let active_plan = s.get_active_plan(run_id)?;
        let change = s
            .list_changes(Some(run_id), None)?
            .into_iter()
            .find(|c| c.id == *change_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "change",
                id: change_id.clone(),
            })?;
        // RFC-004 §5.1 & Acceptance Check #6: Reject waits belonging to a superseded Plan or Change!
        if active_plan.as_ref().map(|p| p.id.as_str()) != Some(change.plan_id.as_str())
            || matches!(
                change.status,
                ChangeStatus::Superseded | ChangeStatus::Cancelled | ChangeStatus::Merged
            )
        {
            return Ok(SensorEvaluationOutcome::StaleWaitRejected {
                reason: format!(
                    "change `{}` belongs to non-active plan `{}` or terminal status `{:?}`",
                    change.id, change.plan_id, change.status
                ),
            });
        }

        let repo_prs = s.list_change_repo_prs(Some(&change.id))?;
        let repos_by_id: BTreeMap<String, Repository> = s
            .list_repositories()?
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();
        (wait, attempt, change, repo_prs, repos_by_id)
    };

    if repo_prs.is_empty() {
        return Ok(SensorEvaluationOutcome::StillWaiting {
            observed_new_events: 0,
            merged_repo_count: 0,
            total_repo_count: 0,
        });
    }

    let sensor_cfg: serde_json::Value =
        serde_json::from_str(&wait.sensor_config_json).unwrap_or_else(|_| serde_json::json!({}));

    let mut poll_results: Vec<(String, PrPollResponse)> = Vec::new();
    for pr in &repo_prs {
        if pr.state == ChangePrState::Merged {
            continue;
        }
        let Some(pr_number) = pr.pr_number else {
            continue;
        };
        let repo_path = repos_by_id
            .get(&pr.repo_id)
            .map(|r| r.local_path.clone())
            .unwrap_or_else(|| change.workspace.active_cwd.clone());

        let resp = plugin
            .poll_pr(&PrPollRequest {
                change_id: change.id.clone(),
                repo_id: pr.repo_id.clone(),
                repo_path,
                pr_number,
                cursor_json: pr.cursor_json.clone(),
                config: sensor_cfg.clone(),
            })
            .await?;
        poll_results.push((pr.id.clone(), resp));
    }

    evaluate_poll_batch_in_store(
        store,
        plugin.plugin_id(),
        run_id,
        &wait.id,
        &attempt.id,
        &change.id,
        &poll_results,
        now_ms,
    )
}

/// Pure store-transactional evaluation of polled external events (also directly testable without
/// spawning subprocesses — RFC-004 §5.2 & §6 & Acceptance Checks #3, #4, #6!).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_poll_batch_in_store(
    store: &Mutex<FactoryStore>,
    provider: &str,
    run_id: &str,
    wait_id: &str,
    attempt_id: &str,
    change_id: &str,
    poll_results: &[(String, PrPollResponse)],
    now_ms: i64,
) -> EngineResult<SensorEvaluationOutcome> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;

    // Re-verify wait & active Plan eligibility right under store lock!
    let wait = s
        .list_external_waits(Some(run_id), false)?
        .into_iter()
        .find(|w| w.id == wait_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "external_wait",
            id: wait_id.to_string(),
        })?;
    if wait.status != ExternalWaitStatus::Pending
        || wait.consumed_at_ms.is_some()
        || wait.attempt_id != attempt_id
    {
        return Ok(SensorEvaluationOutcome::StaleWaitRejected {
            reason: format!("wait `{wait_id}` is no longer pending/current"),
        });
    }
    let attempt = s
        .list_stage_attempts(Some(run_id))?
        .into_iter()
        .find(|a| a.id == attempt_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "stage_attempt",
            id: attempt_id.to_string(),
        })?;
    if attempt.change_id.as_deref() != Some(change_id) {
        return Ok(SensorEvaluationOutcome::StaleWaitRejected {
            reason: format!(
                "wait `{wait_id}` attempt `{attempt_id}` does not belong to change `{change_id}`"
            ),
        });
    }
    let active_plan = s.get_active_plan(run_id)?;
    let change = s
        .list_changes(Some(run_id), None)?
        .into_iter()
        .find(|c| c.id == change_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "change",
            id: change_id.to_string(),
        })?;
    if active_plan.as_ref().map(|p| p.id.as_str()) != Some(change.plan_id.as_str())
        || matches!(
            change.status,
            ChangeStatus::Superseded | ChangeStatus::Cancelled | ChangeStatus::Merged
        )
    {
        return Ok(SensorEvaluationOutcome::StaleWaitRejected {
            reason: format!("change `{change_id}` is superseded or not in active plan"),
        });
    }
    let run = s
        .list_runs()?
        .into_iter()
        .find(|r| r.id == run_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "run",
            id: run_id.to_string(),
        })?;

    let all_plan_prs = s.list_change_repo_prs(None)?;
    let mut change_prs: Vec<ChangeRepoPr> = all_plan_prs
        .iter()
        .filter(|p| p.change_id == change_id)
        .cloned()
        .collect();
    let repos_by_id: BTreeMap<String, Repository> = s
        .list_repositories()?
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();

    let mut fresh_events: Vec<ExternalEvent> = Vec::new();
    let mut approved_verified_by_pr_id: BTreeMap<String, bool> = BTreeMap::new();
    let mut non_final_merge_violation: Option<String> = None;

    // 1. Persist cursors + deduplicate every event via cross-generation `external_event_ledger`!
    for (pr_row_id, resp) in poll_results {
        if let Some(pr_row) = change_prs.iter_mut().find(|p| p.id == *pr_row_id) {
            pr_row.cursor_json = resp.next_cursor_json.clone();
            if let Some(ref base) = resp.live_base_branch {
                pr_row.base_branch = base.clone();
            }
            if let Some(ref head) = resp.live_head_sha {
                pr_row.remote_head_sha = Some(head.clone());
            }
            if let Some(st) = resp.live_state
                && pr_row.state != ChangePrState::Merged
            {
                // Do not mark Merged blindly before checking final integration branch below!
                if st != ChangePrState::Merged {
                    pr_row.state = st;
                }
            }
            approved_verified_by_pr_id
                .insert(pr_row.id.clone(), resp.approved_and_green_for_head_and_base);
            pr_row.updated_at_ms = now_ms;
            s.upsert_change_repo_pr(pr_row)?;
        }

        for ev in &resp.events {
            let entry = ExternalEventLedgerEntry {
                id: format!("eel-{}", Uuid::new_v4().simple()),
                provider: provider.to_string(),
                repo_id: ev.repo_id().to_string(),
                pr_number: ev.pr_number(),
                external_event_id: ev.external_event_id().to_string(),
                event_type: ev.transition_key().to_string(),
                head_sha: ev.head_sha().map(str::to_string),
                payload_json: serde_json::to_string(ev)?,
                observed_at_ms: now_ms,
                consumed_by_wait_id: Some(wait_id.to_string()),
            };
            if s.record_external_event_if_new(&entry)? {
                fresh_events.push(ev.clone());
            }
        }
    }

    // 2. Process `PrMerged` events strictly under the RFC-004 §5.2 Merge Eligibility Invariant!
    for ev in &fresh_events {
        if let ExternalEvent::PrMerged {
            repo_id,
            merged_into_branch,
            merge_commit_sha,
            ..
        } = ev
            && let Some(pr_row) = change_prs.iter_mut().find(|p| p.repo_id == *repo_id)
        {
            let default_branch = repos_by_id
                .get(repo_id)
                .map(|r| r.default_branch.as_str())
                .unwrap_or("main");
            let parent_state = pr_row.parent_change_id.as_deref().and_then(|pid| {
                all_plan_prs
                    .iter()
                    .find(|p| {
                        p.plan_id == pr_row.plan_id && p.change_id == pid && p.repo_id == *repo_id
                    })
                    .map(|p| p.state)
            });
            let merged_head = pr_row
                .remote_head_sha
                .as_deref()
                .or(pr_row.expected_head_sha.as_deref())
                .unwrap_or("");
            let approved_green = approved_verified_by_pr_id
                .get(&pr_row.id)
                .copied()
                .unwrap_or(true);

            // Non-final stacked merge (e.g., child PR merged into parent feature branch `feat/ch-1`)
            // MUST NEVER complete the Change — escalate cleanly to `NeedsIntervention`!
            if !pr_row.is_final_external_merge(
                parent_state,
                default_branch,
                merged_into_branch,
                merged_head,
                approved_green,
            ) {
                non_final_merge_violation = Some(format!(
                    "PR #{} for repo `{}` merged into `{merged_into_branch}` (expected final `{default_branch}`, parent_state={parent_state:?}, restack={:?})",
                    pr_row.pr_number.unwrap_or(0),
                    pr_row.repo_slug,
                    pr_row.restack_state
                ));
            } else {
                pr_row.state = ChangePrState::Merged;
                pr_row.merge_commit_sha = Some(merge_commit_sha.clone());
                pr_row.updated_at_ms = now_ms;
                s.upsert_change_repo_pr(pr_row)?;
            }
        }
    }

    // 3. Human Agency Always Wins: record observations above, defer transitions during takeover!
    if run.status == RunStatus::PausedForTakeover
        || change.status == ChangeStatus::PausedForTakeover
        || attempt.status == StageAttemptStatus::PausedForTakeover
    {
        return Ok(SensorEvaluationOutcome::DeferredForTakeover {
            observed_new_events: fresh_events.len(),
        });
    }

    // 4. Escalate non-final stacked merges immediately!
    if let Some(reason) = non_final_merge_violation {
        let mut esc_ch = change.clone();
        esc_ch.status = ChangeStatus::NeedsIntervention;
        esc_ch.updated_at_ms = now_ms;
        s.upsert_change(&esc_ch)?;
        s.update_run_status(run_id, RunStatus::NeedsIntervention, None, now_ms)?;
        return Ok(SensorEvaluationOutcome::EscalatedIntervention { reason });
    }

    // 5. Evaluate deterministic precedence across fresh events & multi-repo aggregation!
    // Filter head-bound events (`PrChecksFailed`, `PrApprovedAndGreen`) against `expected_head_sha`!
    let mut actionable: Vec<&ExternalEvent> = Vec::new();
    let mut review_comments: Vec<&ExternalEvent> = Vec::new();

    for ev in &fresh_events {
        let pr_row = change_prs.iter().find(|p| p.repo_id == ev.repo_id());
        match ev {
            ExternalEvent::PrClosedWithoutMerge { .. } => {
                if let Some(p) = pr_row
                    && p.state != ChangePrState::Merged
                {
                    actionable.push(ev);
                }
            }
            ExternalEvent::PrReviewComment { .. } | ExternalEvent::PrChangesRequested { .. } => {
                if let Some(p) = pr_row
                    && p.state != ChangePrState::Merged
                {
                    review_comments.push(ev);
                    actionable.push(ev);
                }
            }
            ExternalEvent::PrChecksFailed { head_sha, .. } => {
                if let Some(p) = pr_row
                    && p.state != ChangePrState::Merged
                    && p.expected_head_sha.as_deref() == Some(head_sha.as_str())
                {
                    actionable.push(ev);
                }
            }
            ExternalEvent::PrApprovedAndGreen {
                head_sha,
                base_branch,
                ..
            } => {
                if let Some(p) = pr_row
                    && p.expected_head_sha.as_deref() == Some(head_sha.as_str())
                {
                    let def_br = repos_by_id
                        .get(&p.repo_id)
                        .map(|r| r.default_branch.as_str())
                        .unwrap_or("main");
                    let parent_state = p.parent_change_id.as_deref().and_then(|pid| {
                        all_plan_prs
                            .iter()
                            .find(|pp| {
                                pp.plan_id == p.plan_id
                                    && pp.change_id == pid
                                    && pp.repo_id == p.repo_id
                            })
                            .map(|pp| pp.state)
                    });
                    if p.is_merge_eligible(parent_state, def_br, base_branch, head_sha, true) {
                        actionable.push(ev);
                    }
                }
            }
            ExternalEvent::PrMerged { .. } => {}
        }
    }

    let total_repo_count = change_prs.len();
    let merged_repo_count = change_prs
        .iter()
        .filter(|p| p.state == ChangePrState::Merged)
        .count();

    // Multi-repo aggregation:
    // Priority 1: ClosedWithoutMerge on any unmerged PR!
    // Priority 2: ALL required PRs are now Merged into their final default branch!
    // Priority 3/4: Review comments / ChangesRequested (coalesced into task.change.review_comments!)
    // Priority 5: ChecksFailed on matching expected_head_sha!
    // Priority 6: ALL unmerged required PRs are merge-eligible & approved_and_green!
    let selected_transition: Option<&'static str> = if actionable
        .iter()
        .any(|e| matches!(e, ExternalEvent::PrClosedWithoutMerge { .. }))
    {
        Some("closed_without_merge")
    } else if merged_repo_count == total_repo_count && total_repo_count > 0 {
        Some("merged_externally")
    } else if actionable
        .iter()
        .any(|e| matches!(e, ExternalEvent::PrChangesRequested { .. }))
    {
        Some("changes_requested")
    } else if actionable
        .iter()
        .any(|e| matches!(e, ExternalEvent::PrReviewComment { .. }))
    {
        Some("review_comment")
    } else if actionable
        .iter()
        .any(|e| matches!(e, ExternalEvent::PrChecksFailed { .. }))
    {
        Some("ci_failed")
    } else {
        let all_unmerged_eligible = change_prs
            .iter()
            .filter(|p| p.state != ChangePrState::Merged)
            .all(|p| {
                let def_br = repos_by_id
                    .get(&p.repo_id)
                    .map(|r| r.default_branch.as_str())
                    .unwrap_or("main");
                let parent_state = p.parent_change_id.as_deref().and_then(|pid| {
                    all_plan_prs
                        .iter()
                        .find(|pp| {
                            pp.plan_id == p.plan_id
                                && pp.change_id == pid
                                && pp.repo_id == p.repo_id
                        })
                        .map(|pp| pp.state)
                });
                let head = p
                    .remote_head_sha
                    .as_deref()
                    .or(p.expected_head_sha.as_deref())
                    .unwrap_or("");
                let verified = approved_verified_by_pr_id
                    .get(&p.id)
                    .copied()
                    .unwrap_or(false);
                p.is_merge_eligible(parent_state, def_br, &p.base_branch, head, verified)
            });
        if all_unmerged_eligible && !fresh_events.is_empty() {
            Some("approved_and_green")
        } else {
            None
        }
    };

    let Some(transition_key) = selected_transition else {
        return Ok(SensorEvaluationOutcome::StillWaiting {
            observed_new_events: fresh_events.len(),
            merged_repo_count,
            total_repo_count,
        });
    };

    // Coalesce review comments into `task.change.review_comments` when looping back to implement!
    let coalesced_comments = review_comments.len();
    if coalesced_comments > 0 {
        let json_body = serde_json::to_string_pretty(&review_comments)?;
        let sha = sha256_hex(json_body.as_bytes());
        s.upsert_task_memory_entry(&TaskMemoryEntry {
            id: format!("tm-{}", Uuid::new_v4().simple()),
            run_id: run_id.to_string(),
            change_id: Some(change_id.to_string()),
            scope_kind: TaskMemoryScopeKind::Change,
            mem_key: "review_comments".into(),
            revision: 1,
            content: json_body,
            content_sha256: sha,
            updated_at_ms: now_ms,
        })?;
    }

    // Atomically mark external_wait resolved/consumed & persist durable outcome_transition on attempt!
    let mut done_wait = wait;
    done_wait.status = ExternalWaitStatus::Resolved;
    done_wait.resolved_at_ms = Some(now_ms);
    done_wait.consumed_at_ms = Some(now_ms);
    s.upsert_external_wait(&done_wait)?;

    let mut done_att = attempt;
    done_att.status = StageAttemptStatus::Succeeded;
    done_att.verdict = Some(StageVerdict::Pass);
    done_att.outcome_transition = Some(transition_key.to_string());
    done_att.ended_at_ms = Some(now_ms);
    s.upsert_stage_attempt(&done_att)?;

    if transition_key == "merged_externally" {
        let mut merged_ch = change;
        merged_ch.status = ChangeStatus::Merged;
        merged_ch.merged_at_ms = Some(now_ms);
        merged_ch.updated_at_ms = now_ms;
        s.upsert_change(&merged_ch)?;
    }

    Ok(SensorEvaluationOutcome::TransitionTriggered {
        transition_key: transition_key.to_string(),
        coalesced_comments,
    })
}
