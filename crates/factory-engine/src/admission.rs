//! Unified atomic `StageAdmissionController` enforcing per-Plan (`max_concurrent_changes`),
//! per-Node (`Node.max_concurrent_stages`), and strict `PausedForTakeover` veto precedence across
//! EVERY `kind: harness` launch (initial fan-out, resumed `WaitingForExternal`, retries,
//! `conflict_resolve`, and recovery — RFC-006 §5.1).

use std::sync::Mutex;

use factory_domain::*;
use factory_store::{FactoryStore, HarnessAdmissionOutcome};

use crate::error::{EngineError, EngineResult};
use crate::plan_v2::{effective_max_concurrent_changes, extract_plan_delivery_override};
use crate::workflow_v2::parse_and_validate_workflow_v2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionDecision {
    Admitted,
    DeferredForTakeover,
    ParkedNodeCap { active: usize, cap: usize },
    ParkedPlanCap { active: usize, cap: usize },
    AlreadyNotQueued,
}

pub struct StageAdmissionController;

impl StageAdmissionController {
    /// Atomically evaluate BOTH per-Node and per-Plan caps (plus `PausedForTakeover` veto) and
    /// acquire a durable pre-spawn reservation (`admitted_at_ms = now_ms`, while keeping the
    /// `StageAttempt` in `Queued` status until `finalize_stage_launch` commits a live `mux_handle`)
    /// inside ONE SQLite `BEGIN IMMEDIATE` transaction. When either cap is full or takeover is
    /// active, the `StageAttempt` remains durably `Queued` (un-admitted) for deterministic FIFO
    /// dispatch once a slot frees up!
    pub fn admit_or_park(
        store: &Mutex<FactoryStore>,
        run_id: &str,
        attempt_id: &str,
        now_ms: i64,
    ) -> EngineResult<AdmissionDecision> {
        let s = store
            .lock()
            .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;

        let attempt = s
            .list_stage_attempts(Some(run_id))?
            .into_iter()
            .find(|a| a.id == attempt_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "stage_attempt",
                id: attempt_id.to_string(),
            })?;

        if attempt.stage_kind != StageKind::Harness {
            return Ok(AdmissionDecision::Admitted);
        }

        let node_id = attempt
            .node_id
            .as_ref()
            .map(|n| n.as_str().to_string())
            .unwrap_or_else(|| NodeId::local().0);
        let node_cap = s
            .list_nodes()?
            .into_iter()
            .find(|n| n.id.as_str() == node_id)
            .and_then(|n| n.max_concurrent_stages);

        let run = s
            .list_runs()?
            .into_iter()
            .find(|r| r.id == run_id)
            .ok_or_else(|| EngineError::NotFound {
                entity: "run",
                id: run_id.to_string(),
            })?;

        let (plan_id, plan_cap, count_external_waits) = if let Some(ref cid) = attempt.change_id {
            let change = s
                .list_changes(Some(run_id), None)?
                .into_iter()
                .find(|c| &c.id == cid);
            if let Some(ch) = change {
                let wf_spec = parse_and_validate_workflow_v2(&run.workflow_yaml)?;
                let cl_stage = wf_spec
                    .stages
                    .iter()
                    .find(|st| st.kind == StageKind::ChangeLoop);
                let workflow_cap = cl_stage.and_then(|st| st.max_concurrent_changes);
                let count_ext = cl_stage
                    .map(|st| st.count_external_waits_toward_cap)
                    .unwrap_or(false);
                let plan_override_cap = s
                    .list_plans(Some(run_id))?
                    .into_iter()
                    .find(|p| p.id == ch.plan_id)
                    .and_then(|p| extract_plan_delivery_override(&p))
                    .and_then(|ov| ov.max_concurrent_changes);
                let eff_cap = effective_max_concurrent_changes(workflow_cap, plan_override_cap);
                (Some(ch.plan_id), eff_cap, count_ext)
            } else {
                (None, None, false)
            }
        } else {
            (None, None, false)
        };

        // P1 #3: When a Node cap is configured, compute which active Plans on `node_id` are
        // already at their own `plan_cap` so SQL Node-FIFO precedence never lets a Plan-capped
        // Run starve a genuinely runnable Run, while strictly preventing newer Runs from jumping
        // ahead of older runnable Runs on the same Node!
        let mut blocked_plan_ids = Vec::new();
        if node_cap.is_some() {
            let all_runs = s.list_runs()?;
            let all_plans = s.list_plans(None)?;
            for p in all_plans
                .into_iter()
                .filter(|p| p.status == PlanStatus::Active)
            {
                if let Some(r) = all_runs.iter().find(|r| r.id == p.run_id)
                    && let Ok(wf) = parse_and_validate_workflow_v2(&r.workflow_yaml)
                    && let Some(cl) = wf.stages.iter().find(|st| st.kind == StageKind::ChangeLoop)
                {
                    let ov_cap =
                        extract_plan_delivery_override(&p).and_then(|ov| ov.max_concurrent_changes);
                    if let Some(ecap) =
                        effective_max_concurrent_changes(cl.max_concurrent_changes, ov_cap)
                    {
                        let active = s.count_active_changes_in_plan(
                            &p.id,
                            cl.count_external_waits_toward_cap,
                            None,
                        )?;
                        if active >= ecap as usize {
                            blocked_plan_ids.push(p.id);
                        }
                    }
                }
            }
        }

        let outcome = s.try_admit_harness_attempt_atomic(
            run_id,
            attempt_id,
            &node_id,
            node_cap,
            plan_id.as_deref(),
            attempt.change_id.as_deref(),
            plan_cap,
            count_external_waits,
            &blocked_plan_ids,
            now_ms,
        )?;

        Ok(match outcome {
            HarnessAdmissionOutcome::Admitted => AdmissionDecision::Admitted,
            HarnessAdmissionOutcome::DeferredForTakeover => AdmissionDecision::DeferredForTakeover,
            HarnessAdmissionOutcome::ParkedNodeCap { active, cap } => {
                AdmissionDecision::ParkedNodeCap { active, cap }
            }
            HarnessAdmissionOutcome::ParkedPlanCap { active, cap } => {
                AdmissionDecision::ParkedPlanCap { active, cap }
            }
            HarnessAdmissionOutcome::AlreadyNotQueued => AdmissionDecision::AlreadyNotQueued,
        })
    }

    /// Release an un-spawned admission reservation (`admitted_at_ms = NULL`) on pre-spawn failure (P0 #1).
    pub fn release_reservation(store: &Mutex<FactoryStore>, attempt_id: &str) -> EngineResult<()> {
        let s = store
            .lock()
            .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
        let _ = s.release_harness_admission_atomic(attempt_id)?;
        Ok(())
    }
}
