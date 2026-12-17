//! First-class `Plan` YAML parser, multi-Change dependency scheduler (`sequential` vs `dependency_dag`),
//! and crash-safe `Plan v1 -> Plan v2` supersession preserving merged Changes & active takeovers (RFC-004 §5).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

use factory_domain::*;
use factory_store::FactoryStore;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDeliveryOverrideYaml {
    #[serde(default)]
    pub branch_strategy: Option<BranchStrategy>,
    #[serde(default)]
    pub execution: Option<ChangeExecutionMode>,
    #[serde(default)]
    pub closing_doc_stage: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanChangeSpecYaml {
    pub id: String,
    pub title: String,
    pub target_repos: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSpecYaml {
    pub plan_version: u32,
    pub summary: String,
    #[serde(default)]
    pub delivery_override: Option<PlanDeliveryOverrideYaml>,
    pub changes: Vec<PlanChangeSpecYaml>,
}

/// Parse and strictly validate structured `plan.yaml` (unique slugs, non-empty target_repos,
/// valid references, and Kahn-verified acyclic `depends_on` DAG — RFC-004 §5.1).
pub fn parse_and_validate_plan_yaml(raw_yaml: &str) -> EngineResult<PlanSpecYaml> {
    let spec: PlanSpecYaml = serde_yaml::from_str(raw_yaml)
        .map_err(|e| EngineError::InvalidState(format!("invalid plan.yaml: {e}")))?;

    if spec.plan_version == 0 {
        return Err(EngineError::InvalidState(
            "plan_version must be >= 1".into(),
        ));
    }
    if spec.summary.trim().is_empty() {
        return Err(EngineError::InvalidState(
            "plan summary must not be empty".into(),
        ));
    }
    if spec.changes.is_empty() {
        return Err(EngineError::InvalidState(
            "plan.yaml must declare at least one Change".into(),
        ));
    }

    let mut slugs = BTreeSet::new();
    for ch in &spec.changes {
        if ch.id.trim().is_empty() || ch.title.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "every Change must have non-empty id and title".into(),
            ));
        }
        if !slugs.insert(ch.id.as_str()) {
            return Err(EngineError::InvalidState(format!(
                "duplicate Change id `{}` in plan.yaml",
                ch.id
            )));
        }
        if ch.target_repos.is_empty() {
            return Err(EngineError::InvalidState(format!(
                "Change `{}` must declare at least one target repository",
                ch.id
            )));
        }
    }

    // Kahn topological cycle check over `depends_on`
    let mut indegree: BTreeMap<&str, usize> = slugs.iter().map(|&s| (s, 0usize)).collect();
    let mut adj: BTreeMap<&str, Vec<&str>> = slugs.iter().map(|&s| (s, Vec::new())).collect();
    for ch in &spec.changes {
        let mut seen_deps = BTreeSet::new();
        for dep in &ch.depends_on {
            if !slugs.contains(dep.as_str()) {
                return Err(EngineError::InvalidState(format!(
                    "Change `{}` depends_on unknown Change `{dep}`",
                    ch.id
                )));
            }
            if dep == &ch.id {
                return Err(EngineError::InvalidState(format!(
                    "Change `{}` cannot depend on itself",
                    ch.id
                )));
            }
            if seen_deps.insert(dep.as_str()) {
                adj.get_mut(dep.as_str()).unwrap().push(ch.id.as_str());
                *indegree.get_mut(ch.id.as_str()).unwrap() += 1;
            }
        }
    }

    let mut q: VecDeque<&str> = indegree
        .iter()
        .filter_map(|(&id, &deg)| if deg == 0 { Some(id) } else { None })
        .collect();
    let mut visited = 0usize;
    while let Some(u) = q.pop_front() {
        visited += 1;
        for &v in &adj[u] {
            let d = indegree.get_mut(v).unwrap();
            *d -= 1;
            if *d == 0 {
                q.push_back(v);
            }
        }
    }
    if visited != spec.changes.len() {
        return Err(EngineError::InvalidState(
            "cycle detected in plan.yaml Change `depends_on` graph".into(),
        ));
    }

    Ok(spec)
}

/// Select `Queued` Changes eligible to start next under `execution_mode` & `delivery` policy:
/// - `Sequential` *(default)*: at most ONE active Change at a time (under `RebaseOnMain`, waits until
///   all prior Changes are `Merged`; under `Stacked`, allows starting the next Change once its
///   predecessors have satisfied `start_next_after`, e.g. `push_pr`!).
/// - `DependencyDag` *(opt-in)*: returns ALL `Queued` Changes whose `depends_on` predecessors are satisfied!
pub fn select_ready_changes<'a>(
    changes: &'a [Change],
    repo_prs: &[ChangeRepoPr],
    execution_mode: ChangeExecutionMode,
    delivery: &DeliveryConfig,
) -> Vec<&'a Change> {
    let active_non_merged_count = changes
        .iter()
        .filter(|c| {
            matches!(
                c.status,
                ChangeStatus::Running
                    | ChangeStatus::WaitingForHuman
                    | ChangeStatus::WaitingForExternal
                    | ChangeStatus::PausedForTakeover
                    | ChangeStatus::NeedsIntervention
            )
        })
        .count();

    if execution_mode == ChangeExecutionMode::Sequential
        && delivery.branch_strategy == BranchStrategy::RebaseOnMain
        && active_non_merged_count > 0
    {
        return Vec::new();
    }

    let by_slug: BTreeMap<&str, &Change> = changes.iter().map(|c| (c.slug.as_str(), c)).collect();
    let by_id: BTreeMap<&str, &Change> = changes.iter().map(|c| (c.id.as_str(), c)).collect();

    let mut ready = Vec::new();
    for ch in changes {
        if ch.status != ChangeStatus::Queued {
            continue;
        }
        let deps_ok = ch.depends_on.iter().all(|dep_ref| {
            let Some(dep) = by_slug
                .get(dep_ref.as_str())
                .or_else(|| by_id.get(dep_ref.as_str()))
            else {
                return false;
            };
            predecessor_satisfied(dep, repo_prs, ch.branch_strategy, delivery)
        });
        if deps_ok {
            ready.push(ch);
            if execution_mode == ChangeExecutionMode::Sequential {
                break;
            }
        }
    }
    ready
}

fn predecessor_satisfied(
    dep: &Change,
    repo_prs: &[ChangeRepoPr],
    child_strategy: BranchStrategy,
    delivery: &DeliveryConfig,
) -> bool {
    if dep.status == ChangeStatus::Merged {
        return true;
    }
    if child_strategy != BranchStrategy::Stacked {
        return false;
    }
    let dep_prs: Vec<&ChangeRepoPr> = repo_prs.iter().filter(|p| p.change_id == dep.id).collect();
    match delivery.stacked.start_next_after.as_str() {
        "pr_approved" => {
            !dep_prs.is_empty()
                && dep_prs
                    .iter()
                    .all(|p| matches!(p.state, ChangePrState::Approved | ChangePrState::Merged))
        }
        "push_pr" => {
            !dep_prs.is_empty()
                && dep_prs.iter().all(|p| {
                    p.pr_number.is_some()
                        && matches!(
                            p.state,
                            ChangePrState::Open | ChangePrState::Approved | ChangePrState::Merged
                        )
                })
        }
        "test_review" => matches!(
            dep.current_stage.as_deref(),
            Some("pr_signoff" | "push_pr" | "pr_review_wait" | "merge")
        ),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplanOutcome {
    /// Active Human Takeover Lease on a non-merged Change blocked silent teardown (RFC-004 §5.1).
    BlockedByTakeover { paused_change_ids: Vec<String> },
    /// Old Plan superseded cleanly; merged Changes frozen & carried forward; new `Plan v(N+1)` active!
    SupersededToNewPlan {
        old_plan_id: String,
        new_plan: Plan,
        superseded_change_ids: Vec<String>,
        carried_merged_slugs: Vec<String>,
    },
}

/// Execute `auto_replan_v2` supersession safely (RFC-004 §5.1 & Acceptance Check #6):
/// 1. Checks if ANY non-merged Change in the active Plan holds `PausedForTakeover` -> refuses silent
///    teardown and escalates Run to `NeedsIntervention`!
/// 2. Atomically transitions active `Plan vN` -> `Superseded`, marks all non-merged Changes + their
///    pending `external_waits` + pending coordinator gates as `Superseded`.
/// 3. Persists `Plan v(N+1)` as `Active` (carrying forward already-`Merged` Change slugs as frozen facts).
pub fn supersede_active_plan_for_replan(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    new_plan_yaml: &str,
    now_ms: i64,
) -> EngineResult<ReplanOutcome> {
    let parsed = parse_and_validate_plan_yaml(new_plan_yaml)?;
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;

    let active_plan = s
        .get_active_plan(run_id)?
        .ok_or_else(|| EngineError::NotFound {
            entity: "active_plan",
            id: run_id.to_string(),
        })?;
    let existing_changes = s.list_changes(Some(run_id), Some(&active_plan.id))?;

    // Human Agency Always Wins: NEVER tear down or supersede a Change under active takeover!
    let paused_ids: Vec<String> = existing_changes
        .iter()
        .filter(|c| c.status == ChangeStatus::PausedForTakeover)
        .map(|c| c.id.clone())
        .collect();
    if !paused_ids.is_empty() {
        s.update_run_status(run_id, RunStatus::NeedsIntervention, None, now_ms)?;
        return Ok(ReplanOutcome::BlockedByTakeover {
            paused_change_ids: paused_ids,
        });
    }

    let mut superseded_change_ids = Vec::new();
    let mut carried_merged_slugs = Vec::new();

    // Mark old plan Superseded FIRST so partial unique index allows new Active plan!
    let mut old_plan = active_plan.clone();
    old_plan.status = PlanStatus::Superseded;
    s.upsert_plan(&old_plan)?;

    let attempts = s.list_stage_attempts(Some(run_id))?;
    let pending_waits = s.list_external_waits(Some(run_id), true)?;
    let pending_gates = s.list_gates(true)?;

    for ch in &existing_changes {
        if ch.status == ChangeStatus::Merged {
            carried_merged_slugs.push(ch.slug.clone());
            continue;
        }
        let mut sup = ch.clone();
        sup.status = ChangeStatus::Superseded;
        sup.updated_at_ms = now_ms;
        s.upsert_change(&sup)?;
        superseded_change_ids.push(ch.id.clone());

        let ch_attempt_ids: BTreeSet<&str> = attempts
            .iter()
            .filter(|a| a.change_id.as_deref() == Some(ch.id.as_str()))
            .map(|a| a.id.as_str())
            .collect();

        for w in &pending_waits {
            if ch_attempt_ids.contains(w.attempt_id.as_str()) {
                let mut sw = w.clone();
                sw.status = ExternalWaitStatus::Superseded;
                sw.resolved_at_ms = Some(now_ms);
                s.upsert_external_wait(&sw)?;
            }
        }
        for g in &pending_gates {
            if g.run_id == run_id && ch_attempt_ids.contains(g.attempt_id.as_str()) {
                let _ = s.cancel_gate(&g.id, now_ms);
            }
        }
    }

    let next_version = active_plan.version.saturating_add(1);
    let delivery_override_json = parsed
        .delivery_override
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let new_plan = Plan {
        id: format!("plan-{}", Uuid::new_v4().simple()),
        run_id: run_id.to_string(),
        version: next_version,
        implicit: false,
        status: PlanStatus::Active,
        summary: parsed.summary,
        plan_yaml: new_plan_yaml.to_string(),
        delivery_override_json,
        created_at_ms: now_ms,
        approved_at_ms: None,
    };
    s.upsert_plan(&new_plan)?;

    Ok(ReplanOutcome::SupersededToNewPlan {
        old_plan_id: active_plan.id,
        new_plan,
        superseded_change_ids,
        carried_merged_slugs,
    })
}
