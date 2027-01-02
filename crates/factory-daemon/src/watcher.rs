use std::collections::BTreeSet;
use std::sync::Arc;

use factory_domain::*;
use factory_harness::HarnessAdapter;
use factory_mux::BlockStatus;
use factory_store::{EventLifecycleTransition, StoreError};
use factory_transport::{StageWatchEvent, read_complete_lf_lines};
use serde::Deserialize;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::state::{AppState, is_terminal_attempt_status, validate_safe_id};

#[derive(Debug, Deserialize)]
struct BridgeGateRequestFile {
    id: String,
    gate_type: GateType,
    request: GatePayload,
    created_at_ms: i64,
}

/// Spawn the background per-node stage watcher task (`LocalTransport::watch_stages`).
///
/// Pure validator for `ArtifactEmitted` metadata shared across event ingestion,
/// lifecycle projection, and DAG advancement guards (P1).
pub fn is_valid_artifact_metadata(rel_path: &str, sha256: &str) -> bool {
    let valid_sha = sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit());
    let safe_rel = rel_path.starts_with("artifacts/")
        && !rel_path
            .split(['/', '\\'])
            .any(|seg| seg.is_empty() || seg == "." || seg == "..");
    valid_sha && safe_rel
}

/// Execute the full startup reconciliation pass (testable across real SQLite restarts — P0).
pub async fn run_startup_reconciliation(state: &AppState) {
    if state.demo_mode {
        return;
    }
    if let Ok(health) = state.transport.health_check().await {
        let _ = state.update_local_node_health(health);
    }
    let _ = reconcile_undelivered_gates(state).await;
    let _ = timeout_expired_ask_gates(state).await;
    for attempt_id in list_active_attempt_ids(state) {
        if let Err(err) = reconcile_stage_dir(state, &attempt_id, true).await {
            debug!("startup reconcile error for {attempt_id}: {err}");
        }
    }
    let _ = reconcile_unconsumed_completions(state).await;
    let _ = reconcile_unconsumed_stage_approvals(state).await;
    let _ = reconcile_unconsumed_human_stage_decisions(state).await;
    let _ = reconcile_completed_stage_panes(state).await;
    let _ = reconcile_external_waits_and_restacks(state).await;
    let _ = reconcile_queued_v2_harness_attempts(state).await;
    if let Err(err) = state.reconcile_pending_awareness_events().await {
        warn!("startup awareness journal reconciliation failed: {err}");
    }
    if let Err(err) = state.reconcile_harness_tests().await {
        warn!("startup harness test reconciliation failed: {err}");
    }
}

/// On startup, immediately reconciles active attempts, undelivered resolved gates,
/// and live mux liveness (`block_status`), and refreshes local node health.
pub fn spawn_stage_watcher(state: Arc<AppState>) -> Option<JoinHandle<()>> {
    if state.demo_mode {
        return None;
    }

    let handle = tokio::spawn(async move {
        // Initial startup health probe + active reconciliation pass (stranded intents are reconciled
        // synchronously in main.rs BEFORE accepting HTTP requests so fresh launches are never misclassified).
        run_startup_reconciliation(&state).await;

        let stages_root = state.stages_root();
        let mut watch_handle = match state.transport.watch_stages(&stages_root).await {
            Ok(h) => h,
            Err(err) => {
                warn!(
                    "failed to start stage watcher at {}: {err}",
                    stages_root.display()
                );
                return;
            }
        };

        let mut shutdown_rx = state.subscribe_shutdown();
        loop {
            let evt = tokio::select! {
                _ = shutdown_rx.changed() => break,
                maybe = watch_handle.rx.recv() => match maybe {
                    Some(e) => e,
                    None => break,
                }
            };
            match evt {
                StageWatchEvent::EventsUpdated { stage_run_id } => {
                    if let Err(err) = reconcile_stage_dir(&state, &stage_run_id, false).await {
                        debug!("watcher reconcile error for {stage_run_id}: {err}");
                    }
                }
                StageWatchEvent::GateRequestFound { stage_run_id, .. } => {
                    if let Err(err) = reconcile_stage_dir(&state, &stage_run_id, false).await {
                        debug!("watcher gate reconcile error for {stage_run_id}: {err}");
                    }
                }
                StageWatchEvent::ReconcileTick => {
                    let _ = reconcile_undelivered_gates(&state).await;
                    let _ = timeout_expired_ask_gates(&state).await;
                    for attempt_id in list_active_attempt_ids(&state) {
                        if let Err(err) = reconcile_stage_dir(&state, &attempt_id, true).await {
                            debug!("periodic reconcile error for {attempt_id}: {err}");
                        }
                    }
                    let _ = reconcile_unconsumed_completions(&state).await;
                    let _ = reconcile_unconsumed_stage_approvals(&state).await;
                    let _ = reconcile_unconsumed_human_stage_decisions(&state).await;
                    let _ = reconcile_completed_stage_panes(&state).await;
                    let _ = reconcile_external_waits_and_restacks(&state).await;
                    let _ = reconcile_queued_v2_harness_attempts(&state).await;
                }
            }
        }
    });

    Some(handle)
}

fn list_active_attempt_ids(state: &AppState) -> Vec<String> {
    let Ok(store) = state.store.lock() else {
        return Vec::new();
    };
    let Ok(attempts) = store.list_stage_attempts(None) else {
        return Vec::new();
    };
    attempts
        .into_iter()
        .filter(|a| !is_terminal_attempt_status(a.status))
        .map(|a| a.id)
        .collect()
}

/// Mark any interrupted legacy M1a v1 launch intents (`Queued` with no `mux_handle`) on daemon
/// startup as `NeedsIntervention` so they never remain stranded indefinitely (P1-4).
/// Workflow v2 `Queued` attempts are durably committed successors dispatched by
/// `reconcile_queued_v2_harness_attempts` instead!
pub fn reconcile_stranded_launch_intents(state: &AppState) -> Result<usize, String> {
    if state.demo_mode {
        return Ok(0);
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let count = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        // P0 #1: Reclaim any interrupted pre-spawn `admitted_at_ms` reservations on startup and
        // quarantine ambiguous spawn-boundary crashes; fail closed if recovery errors!
        store
            .clear_stale_harness_admissions()
            .map_err(|e| e.to_string())?;
        // P1 #3 & P0 #1: ONLY unowned manual M0 launch intents (`transition_reason = "manual_m0_launch"`)
        // belonging to NON-quarantined Runs are escalated as stranded on startup; normal engine-owned
        // v1 AND v2 `Queued` attempts stay `Queued` for FIFO dispatch, and post-spawn quarantined
        // Runs (`NeedsIntervention`) stay untouched with their occupied reservation intact!
        let quarantined_run_ids: BTreeSet<String> = store
            .list_runs()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|r| r.status == RunStatus::NeedsIntervention)
            .map(|r| r.id)
            .collect();
        let attempts = store.list_stage_attempts(None).map_err(|e| e.to_string())?;
        let mut stranded = 0usize;
        for mut att in attempts {
            if att.transition_reason.as_deref() != Some("manual_m0_launch")
                || quarantined_run_ids.contains(&att.run_id)
            {
                continue;
            }
            if att.status == StageAttemptStatus::Queued && att.mux_handle.is_none() {
                let reason = "Stranded manual launch attempt recovered on daemon startup without an active Rex pane.";
                att.status = StageAttemptStatus::NeedsIntervention;
                att.intervention_reason = Some(reason.into());
                att.ended_at_ms = Some(now_ms);
                store
                    .upsert_stage_attempt(&att)
                    .map_err(|e| e.to_string())?;
                store
                    .update_run_status_with_reason(
                        &att.run_id,
                        RunStatus::NeedsIntervention,
                        None,
                        Some(reason),
                        now_ms,
                    )
                    .map_err(|e| e.to_string())?;
                stranded += 1;
            }
        }
        stranded
    };
    if count > 0 {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "stranded_launch_reconciled".into(),
            ts_ms: now_ms,
        });
    }
    Ok(count)
}

/// Reconcile any DAG stage completions whose event was ingested before a daemon crash or
/// transient failure (excludes `manual_m0_launch` and `PausedForTakeover` — P0 #1, #2, #6).
pub async fn reconcile_unconsumed_completions(state: &AppState) -> Result<usize, String> {
    if state.demo_mode {
        return Ok(0);
    }
    let pending = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        store
            .list_unconsumed_completed_dag_attempts()
            .map_err(|e| e.to_string())?
    };

    let mut advanced = 0usize;
    for (run_id, attempt_id) in pending {
        // P0: Drain any outstanding `events.jsonl` bytes FIRST before recovering a persisted
        // completion! If the operator took over the still-live Pi pane while the daemon was
        // offline, draining ingests `HumanTakeoverStarted` so Human Agency Always Wins!
        if let Err(err) = reconcile_stage_dir(state, &attempt_id, false).await {
            debug!("pre-recovery event drain error for {attempt_id}: {err}");
            continue;
        }
        if advance_dag_attempt_serialized(state, &run_id, &attempt_id)
            .await
            .unwrap_or(false)
        {
            advanced += 1;
        }
    }
    Ok(advanced)
}

/// Reconcile any coordinator-owned `StageApproval` gates that were durably resolved before a crash
/// but not yet consumed by `FactoryEngine::advance_after_stage_gate` (P0 #3).
pub async fn reconcile_unconsumed_stage_approvals(state: &AppState) -> Result<usize, String> {
    if state.demo_mode {
        return Ok(0);
    }
    let pending = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        store
            .list_unconsumed_resolved_stage_approvals()
            .map_err(|e| e.to_string())?
    };

    let active_ids: BTreeSet<String> = pending.iter().map(|(_, gid)| gid.clone()).collect();
    state.prune_gate_reconcile_backoff("stage_approval", &active_ids);

    let mut advanced = 0usize;
    let now = std::time::Instant::now();
    for (run_id, gate_id) in pending {
        if !state.gate_reconcile_due("stage_approval", &gate_id, now) {
            continue;
        }
        let Ok(run_lock) = state.run_lock(&run_id) else {
            continue;
        };
        let _guard = run_lock.lock().await;
        match state
            .engine
            .advance_after_stage_gate(&state.store, &run_id, &gate_id)
            .await
        {
            Ok(_) => {
                state.clear_gate_reconcile_backoff("stage_approval", &gate_id);
                advanced += 1;
                state.broadcast(DaemonSseEvent::StateUpdated {
                    reason: "stage_approval_reconciled".into(),
                    ts_ms: chrono::Utc::now().timestamp_millis(),
                });
            }
            Err(err) => {
                let retry_in = state.record_gate_reconcile_failure(
                    "stage_approval",
                    &gate_id,
                    std::time::Instant::now(),
                );
                warn!(
                    "stage approval reconciliation failed for {run_id}/{gate_id} (retrying in {}s): {err}",
                    retry_in.as_secs()
                );
            }
        }
    }
    Ok(advanced)
}

/// Archive final colored ANSI scrollback to `<stage_dir>/terminal.ansi` and close lingering Rex
/// panes for terminal, already-consumed stage attempts (PR 1 / feedback `fb-eb83bad6`), strictly
/// skipping any Run or pane under active Human Takeover.
pub async fn reconcile_completed_stage_panes(state: &AppState) -> Result<usize, String> {
    if state.demo_mode {
        return Ok(0);
    }
    let candidates = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        store
            .list_consumed_completed_attempts_with_live_mux()
            .map_err(|e| e.to_string())?
    };
    let mut cleaned = 0usize;
    for att in candidates {
        let Ok(run_lock) = state.run_lock(&att.run_id) else {
            continue;
        };
        let _guard = run_lock.lock().await;
        match state
            .engine
            .cleanup_completed_stage_pane(&state.store, &att.id)
            .await
        {
            Ok(true) => cleaned += 1,
            Ok(false) => {}
            Err(err) => warn!(
                "completed-stage pane cleanup skipped for {}/{}: {err}",
                att.run_id, att.id
            ),
        }
    }

    // Tear down enclosing Rex sessions for finished (terminal) Runs whose stage panes are all
    // archived & closed so the idle initial shell tab from `rex new` does not linger forever.
    let terminal_run_ids = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        store
            .list_terminal_runs_needing_mux_session_cleanup()
            .map_err(|e| e.to_string())?
    };
    for run_id in terminal_run_ids {
        let Ok(run_lock) = state.run_lock(&run_id) else {
            continue;
        };
        let _guard = run_lock.lock().await;
        match state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &run_id)
            .await
        {
            Ok(true) => cleaned += 1,
            Ok(false) => {}
            Err(err) => warn!("finished-run mux session cleanup skipped for {run_id}: {err}"),
        }
    }
    Ok(cleaned)
}

/// Reconcile any coordinator-only `HumanStageDecision` gates that were resolved before a crash
/// but not yet atomically consumed (RFC-004 §3.4).
pub async fn reconcile_unconsumed_human_stage_decisions(state: &AppState) -> Result<usize, String> {
    if state.demo_mode {
        return Ok(0);
    }
    let pending = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        store
            .list_unconsumed_resolved_human_stage_decisions()
            .map_err(|e| e.to_string())?
    };

    let active_ids: BTreeSet<String> = pending.iter().map(|(_, gid)| gid.clone()).collect();
    state.prune_gate_reconcile_backoff("human_stage_decision", &active_ids);

    let mut consumed = 0usize;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let now = std::time::Instant::now();
    for (run_id, gate_id) in pending {
        if !state.gate_reconcile_due("human_stage_decision", &gate_id, now) {
            continue;
        }
        let Ok(run_lock) = state.run_lock(&run_id) else {
            continue;
        };
        let _guard = run_lock.lock().await;
        match state
            .engine
            .advance_after_human_stage_decision(&state.store, &run_id, &gate_id)
            .await
        {
            Ok(_) => {
                state.clear_gate_reconcile_backoff("human_stage_decision", &gate_id);
                consumed += 1;
                state.broadcast(DaemonSseEvent::StateUpdated {
                    reason: "human_stage_decision_reconciled".into(),
                    ts_ms: now_ms,
                });
            }
            Err(err) => {
                let err_str = err.to_string();
                if err_str.contains("already consumed") {
                    state.clear_gate_reconcile_backoff("human_stage_decision", &gate_id);
                    tracing::debug!(
                        "human stage decision gate {run_id}/{gate_id} was already consumed concurrently"
                    );
                } else {
                    let retry_in = state.record_gate_reconcile_failure(
                        "human_stage_decision",
                        &gate_id,
                        std::time::Instant::now(),
                    );
                    warn!(
                        "human stage decision reconciliation failed for {run_id}/{gate_id} (retrying in {}s): {err_str}",
                        retry_in.as_secs()
                    );
                }
            }
        }
    }
    Ok(consumed)
}

/// Poll pending external PR waits and recover in-flight restacks strictly serialized under each
/// Run's per-run lock (`state.run_lock`, RFC-004 §6.3 — P0 #1 & #3).
pub async fn reconcile_external_waits_and_restacks(state: &AppState) -> Result<usize, String> {
    if state.demo_mode {
        return Ok(0);
    }
    let run_ids: Vec<String> = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let mut ids = BTreeSet::new();
        for w in store
            .list_external_waits(None, true)
            .map_err(|e| e.to_string())?
        {
            ids.insert(w.run_id);
        }
        for pr in store
            .list_change_repo_prs(None)
            .map_err(|e| e.to_string())?
        {
            if matches!(
                pr.restack_state,
                RestackState::Pending
                    | RestackState::RebasedPendingPush
                    | RestackState::PushedPendingRetarget
            ) {
                ids.insert(pr.run_id);
            }
        }
        for rid in store
            .list_runs_with_pending_control_actions()
            .map_err(|e| e.to_string())?
        {
            ids.insert(rid);
        }
        // Track 2C P0 #2: Always recover crash-interrupted durable `control/post_restack_verify` obligations!
        for rid in store
            .list_runs_with_post_restack_verify()
            .map_err(|e| e.to_string())?
        {
            ids.insert(rid);
        }
        ids.into_iter().collect()
    };

    let mut total = 0usize;
    for run_id in run_ids {
        let Ok(run_lock) = state.run_lock(&run_id) else {
            continue;
        };
        let _guard = run_lock.lock().await;
        // Feedback fb-6fa47fc4 / fb-5d70e3ee: a closed Run must never resume automated work —
        // re-check under the Run lock so a concurrent abort/archive always wins over recovery.
        let run_is_closed_or_remote = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            store
                .list_runs()
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|r| r.id == run_id)
                .is_none_or(|r| {
                    r.node_id != *state.transport.node_id()
                        || matches!(
                            r.status,
                            RunStatus::Cancelled | RunStatus::Failed | RunStatus::Completed
                        )
                })
        };
        if run_is_closed_or_remote {
            continue;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        if let Ok(n) = state
            .engine
            .reconcile_pending_restacks_for_run(&state.store, &run_id, now_ms)
            .await
            && n > 0
        {
            total += n;
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: "restack_reconciled".into(),
                ts_ms: now_ms,
            });
        }
        let mut sensor_polled = false;
        if let Ok((n, metadata_updated)) = state
            .engine
            .poll_external_waits_for_run_detailed(&state.store, &run_id, now_ms)
            .await
            && (n > 0 || metadata_updated)
        {
            sensor_polled = true;
            total += n;
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: if n > 0 {
                    "external_wait_advanced".into()
                } else {
                    "pr_metadata_polled".into()
                },
                ts_ms: now_ms,
            });
        }
        // Track 2C Pass 2 P1 #7: Gate background auto-merge evaluation on EITHER a due sensor
        // poll (`sensor_polled`) OR a Run configuration update newer than the latest PR poll
        // (e.g. operator just toggled Auto-Merge ON!) so open unapproved PRs strictly obey the
        // workflow's configured `poll_interval_secs` instead of hammering the PR plugin every 2s!
        let run_updated_since_poll = if sensor_polled {
            true
        } else {
            state
                .store
                .lock()
                .ok()
                .and_then(|store| {
                    let run = store
                        .list_runs()
                        .ok()?
                        .into_iter()
                        .find(|r| r.id == run_id)?;
                    if !run.auto_merge_when_green {
                        return Some(false);
                    }
                    let newest_pr_poll = store
                        .list_change_repo_prs(None)
                        .ok()?
                        .into_iter()
                        .filter(|p| p.run_id == run_id && p.state != ChangePrState::Merged)
                        .filter_map(|p| p.last_polled_at_ms)
                        .max()
                        .unwrap_or(0);
                    Some(run.updated_at_ms > newest_pr_poll)
                })
                .unwrap_or(false)
        };
        if run_updated_since_poll
            && let Ok(true) = state
                .engine
                .reconcile_auto_merge_stack_for_run(&state.store, &run_id, now_ms)
                .await
        {
            total += 1;
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: "stack_auto_merged".into(),
                ts_ms: now_ms,
            });
        }
        if let Ok(n) = state
            .engine
            .reconcile_pending_v2_control_actions_for_run(&state.store, &run_id, now_ms)
            .await
            && n > 0
        {
            total += n;
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: "control_action_reconciled".into(),
                ts_ms: now_ms,
            });
        }
    }
    Ok(total)
}

/// Launch any durably committed `Queued` Workflow v2 Harness attempts (from sensor wait transitions,
/// `HumanStageDecision` fan-out, or crash recovery — P0 #3) under each Run's per-run lock!
pub async fn reconcile_queued_v2_harness_attempts(state: &AppState) -> Result<usize, String> {
    if state.demo_mode {
        return Ok(0);
    }
    // P0 #2 & P1 #7: Use the single canonical eligible FIFO+Plan-order queue query, dispatching
    // each attempt strictly under its target Run's own `run_lock`!
    let queued = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        store
            .list_eligible_queued_harness_attempts_fifo()
            .map_err(|e| e.to_string())?
    };

    let mut launched = 0usize;
    for att in queued {
        let Ok(run_lock) = state.run_lock(&att.run_id) else {
            continue;
        };
        let _guard = run_lock.lock().await;
        match state
            .engine
            .launch_queued_v2_attempt(&state.store, &att.run_id, &att.id)
            .await
        {
            Ok(true) => {
                launched += 1;
                state.broadcast(DaemonSseEvent::StateUpdated {
                    reason: "queued_v2_attempt_launched".into(),
                    ts_ms: chrono::Utc::now().timestamp_millis(),
                });
            }
            Ok(false) => {
                // Phase B: If a capacity-deferred queued attempt transitioned into a pending
                // `HarnessSelection` gate (0 Rex panes spawned), broadcast `GatePending` + `StateUpdated`
                // so live Web/TUI clients immediately see the new decision!
                let opened_gate = state.store.lock().ok().and_then(|store| {
                    store.list_gates(true).ok()?.into_iter().find(|g| {
                        g.run_id == att.run_id
                            && g.attempt_id == att.id
                            && g.gate_type == GateType::HarnessSelection
                    })
                });
                if let Some(gate) = opened_gate {
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    state.broadcast(DaemonSseEvent::GatePending {
                        run_id: gate.run_id,
                        attempt_id: gate.attempt_id,
                        gate_id: gate.id,
                        gate_type: GateType::HarnessSelection,
                    });
                    state.broadcast(DaemonSseEvent::StateUpdated {
                        reason: "harness_selection_gate_opened".into(),
                        ts_ms: now_ms,
                    });
                }
            }
            Err(err) => {
                warn!(
                    "failed launching queued v2 attempt {}/{}: {err}",
                    att.run_id, att.id
                );
                // P1 #1 / P1 #7: Durably escalate permanent launch/pinned-input integrity errors
                // (including `BundleIntegrityConflict`!) to `NeedsIntervention` so tampered/missing
                // `artifact_inputs` never retry indefinitely!
                if matches!(
                    err,
                    factory_engine::EngineError::InvalidState(_)
                        | factory_engine::EngineError::InvalidWorkflow { .. }
                        | factory_engine::EngineError::NotFound { .. }
                        | factory_engine::EngineError::BundleIntegrityConflict { .. }
                        | factory_engine::EngineError::Harness(
                            factory_harness::HarnessError::NoModelsConfigured(_)
                                | factory_harness::HarnessError::UnsupportedHarnessKind { .. }
                        )
                ) {
                    let now_ms = chrono::Utc::now().timestamp_millis();
                    let err_msg = format!("Stage launch failed: {err}");
                    if let Ok(store) = state.store.lock() {
                        let mut failed_att = att.clone();
                        failed_att.status = StageAttemptStatus::NeedsIntervention;
                        failed_att.intervention_reason = Some(err_msg.clone());
                        failed_att.ended_at_ms = Some(now_ms);
                        let _ = store.upsert_stage_attempt(&failed_att);
                        if let Some(ref cid) = failed_att.change_id
                            && let Ok(chs) = store.list_changes(Some(&att.run_id), None)
                            && let Some(mut ch) = chs.into_iter().find(|c| c.id == *cid)
                        {
                            ch.status = ChangeStatus::NeedsIntervention;
                            ch.updated_at_ms = now_ms;
                            let _ = store.upsert_change(&ch);
                        }
                        let _ = store.update_run_status_with_reason(
                            &att.run_id,
                            RunStatus::NeedsIntervention,
                            None,
                            Some(&err_msg),
                            now_ms,
                        );
                    }
                    state.broadcast(DaemonSseEvent::StateUpdated {
                        reason: "queued_v2_attempt_escalated".into(),
                        ts_ms: now_ms,
                    });
                }
            }
        }
    }
    Ok(launched)
}

/// Typed error distinguishing recoverable post-SHA-256 schema parse failures (eligible for bounded
/// automatic `factory-controller` repair) from integrity/security/I/O failures (which MUST never
/// auto-spawn a controller!).
#[derive(Debug, Clone)]
pub(crate) enum CompletionArtifactError {
    SchemaMalformed(String),
    IntegrityOrIo(String),
}

impl std::fmt::Display for CompletionArtifactError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SchemaMalformed(s) | Self::IntegrityOrIo(s) => f.write_str(s),
        }
    }
}

/// Read and SHA-256 verify the standard completion artifacts (`arch-check.json`, `docs-diff.md`,
/// `memory-proposals.json`) for `attempt_id` (shared between watcher DAG advancement and
/// operator/controller `ReingestAndAdvance` — PR 0 P0 #5).
pub(crate) async fn read_verified_completion_artifacts(
    state: &AppState,
    attempt_id: &str,
) -> Result<(Option<ArchCheckReport>, Option<String>, Option<String>), CompletionArtifactError> {
    const MAX_CHECK_ARTIFACT_BYTES: usize = 256 * 1024;
    let attempt_artifacts: Vec<ArtifactRecord> = {
        let store = state
            .store
            .lock()
            .map_err(|_| CompletionArtifactError::IntegrityOrIo("store mutex poisoned".into()))?;
        store
            .list_artifacts()
            .map_err(|e| CompletionArtifactError::IntegrityOrIo(e.to_string()))?
            .into_iter()
            .filter(|a| a.attempt_id == attempt_id)
            .collect()
    };
    let artifacts_dir = state
        .stage_dir(attempt_id)
        .map_err(|e| CompletionArtifactError::IntegrityOrIo(e.to_string()))?
        .join("artifacts");

    async fn read_completion_file(
        state: &AppState,
        attempt_artifacts: &[ArtifactRecord],
        artifacts_dir: &std::path::Path,
        filename: &str,
        max_bytes: usize,
    ) -> Result<Option<(Vec<u8>, bool)>, CompletionArtifactError> {
        let expected_rel = format!("artifacts/{filename}");
        let matching_records: Vec<&ArtifactRecord> = attempt_artifacts
            .iter()
            .filter(|a| a.rel_path == expected_rel || a.name == filename)
            .collect();
        // Reject ANY conflicting non-canonical named registration BEFORE schema classification!
        for rec in &matching_records {
            if rec.rel_path != expected_rel {
                return Err(CompletionArtifactError::IntegrityOrIo(format!(
                    "artifact `{filename}` registered with non-canonical rel_path `{}` (expected `{expected_rel}`)",
                    rec.rel_path
                )));
            }
        }
        if let Some(rec) = matching_records.last() {
            let (bytes, _) = state
                .read_verified_artifact(rec, max_bytes, true)
                .await
                .map_err(|e| CompletionArtifactError::IntegrityOrIo(e.to_string()))?;
            return Ok(if bytes.is_empty() {
                None
            } else {
                Some((bytes, true))
            });
        }
        match state
            .transport
            .read_bounded_contained_file(artifacts_dir, filename, max_bytes)
            .await
            .map_err(|e| {
                CompletionArtifactError::IntegrityOrIo(format!("failed reading {filename}: {e}"))
            })? {
            Some((bytes, false)) if !bytes.is_empty() => {
                if filename == "memory-proposals.json" {
                    return Err(CompletionArtifactError::IntegrityOrIo(format!(
                        "unregistered artifact `{expected_rel}` on disk without SHA-256 registration"
                    )));
                }
                Ok(Some((bytes, false)))
            }
            Some((_, true)) => Err(CompletionArtifactError::IntegrityOrIo(format!(
                "{filename} exceeded {max_bytes}-byte bound"
            ))),
            _ => Ok(None),
        }
    }

    // P0 #2 & P0 #3: Complete bounded + SHA-256 integrity verification across ALL registered
    // completion artifacts (`arch-check.json`, `docs-diff.md`, `memory-proposals.json`, AND
    // preflight of registered `pr-result.json` / `plan.yaml`) FIRST so ANY sibling tampering,
    // containment, or size error ALWAYS takes precedence over a recoverable schema error!
    for preflight_rel in ["artifacts/pr-result.json", "artifacts/plan.yaml"] {
        if let Some(rec) = attempt_artifacts
            .iter()
            .find(|a| a.rel_path == preflight_rel)
        {
            state
                .read_verified_artifact(rec, MAX_CHECK_ARTIFACT_BYTES, true)
                .await
                .map_err(|e| CompletionArtifactError::IntegrityOrIo(e.to_string()))?;
        }
    }
    let arch_raw = read_completion_file(
        state,
        &attempt_artifacts,
        &artifacts_dir,
        "arch-check.json",
        MAX_CHECK_ARTIFACT_BYTES,
    )
    .await?;
    let docs_raw = read_completion_file(
        state,
        &attempt_artifacts,
        &artifacts_dir,
        "docs-diff.md",
        MAX_CHECK_ARTIFACT_BYTES,
    )
    .await?;
    let mem_raw = read_completion_file(
        state,
        &attempt_artifacts,
        &artifacts_dir,
        "memory-proposals.json",
        MAX_CHECK_ARTIFACT_BYTES,
    )
    .await?;

    let classify_schema_err = |verified_digest: bool, msg: String| {
        if verified_digest {
            CompletionArtifactError::SchemaMalformed(msg)
        } else {
            CompletionArtifactError::IntegrityOrIo(msg)
        }
    };

    let llm_arch = match arch_raw {
        Some((bytes, verified_digest)) => {
            let parsed: ArchCheckReport = serde_json::from_slice(&bytes).map_err(|e| {
                classify_schema_err(verified_digest, format!("malformed arch-check.json: {e}"))
            })?;
            Some(parsed)
        }
        None => None,
    };

    let docs_diff = docs_raw.map(|(bytes, _)| String::from_utf8_lossy(&bytes).into_owned());

    // P1 #4: Validate `memory-proposals.json` schema for BOTH V1 and V2 stages (not just UTF-8!).
    let mem_props = match mem_raw {
        Some((bytes, verified_digest)) => {
            let text = String::from_utf8(bytes).map_err(|e| {
                classify_schema_err(
                    verified_digest,
                    format!("non-UTF-8 memory-proposals.json: {e}"),
                )
            })?;
            factory_engine::parse_memory_proposals(&text, "validate", attempt_id, 0)
                .map_err(|e| classify_schema_err(verified_digest, e.to_string()))?;
            Some(text)
        }
        None => None,
    };

    Ok((llm_arch, docs_diff, mem_props))
}

async fn advance_dag_attempt_serialized(
    state: &AppState,
    run_id: &str,
    attempt_id: &str,
) -> Result<bool, String> {
    let run_lock = state.run_lock(run_id).map_err(|e| e.to_string())?;
    let _guard = run_lock.lock().await;
    advance_dag_attempt_locked(state, run_id, attempt_id).await
}

async fn advance_dag_attempt_locked(
    state: &AppState,
    run_id: &str,
    attempt_id: &str,
) -> Result<bool, String> {
    let (eligible, verification_attempt_id, is_controller_attempt) = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        // P1: Check durable current/latest/unconsumed eligibility BEFORE reading ANY completion
        // artifacts so a stale/consumed attempt can NEVER overwrite the current run!
        if !store
            .is_attempt_current_and_unconsumed(run_id, attempt_id)
            .map_err(|e| e.to_string())?
        {
            return Ok(false);
        }
        let att = store
            .list_stage_attempts(Some(run_id))
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|a| a.id == attempt_id);
        let run = store
            .list_runs()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|r| r.id == run_id);
        let prior_events = store
            .list_attempt_telemetry_events(attempt_id)
            .map_err(|e| e.to_string())?;
        let has_invalid_artifact_event = prior_events.iter().any(|ev| {
            matches!(
                ev,
                HarnessEvent::ArtifactEmitted { rel_path, sha256, .. }
                    if !is_valid_artifact_metadata(rel_path, sha256)
            )
        });
        match (att, run) {
            (Some(a), Some(r)) => {
                let is_manual_m0 = a.transition_reason.as_deref() == Some("manual_m0_launch");
                let change_blocked = match a.change_id.as_deref() {
                    Some(cid) => store
                        .list_changes(Some(run_id), None)
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .find(|c| c.id == cid)
                        .is_some_and(|c| {
                            matches!(
                                c.status,
                                ChangeStatus::PausedForTakeover
                                    | ChangeStatus::NeedsIntervention
                                    | ChangeStatus::Merged
                                    | ChangeStatus::Superseded
                                    | ChangeStatus::Cancelled
                            )
                        }),
                    None => r.status == RunStatus::NeedsIntervention,
                };
                let is_blocked = has_invalid_artifact_event
                    || change_blocked
                    || a.status == StageAttemptStatus::PausedForTakeover
                    || a.status == StageAttemptStatus::NeedsIntervention
                    || r.status == RunStatus::PausedForTakeover
                    || r.status == RunStatus::Cancelled;
                let is_ctrl = a.stage_id == CONTROLLER_RECOVER_STAGE_ID;
                let verify_id = if is_ctrl {
                    a.parent_attempt_id
                        .clone()
                        .unwrap_or_else(|| attempt_id.to_string())
                } else {
                    attempt_id.to_string()
                };
                (
                    !is_manual_m0 && !is_blocked && a.verdict.is_some(),
                    verify_id,
                    is_ctrl,
                )
            }
            _ => return Ok(false),
        }
    };
    if !eligible {
        return Ok(false);
    }

    // P0 #4: When a `factory-controller-recover` attempt completes, DO NOT read broken parent
    // completion artifacts beforehand! Controller `retry_stage` and `needs_human` must succeed
    // regardless of parent artifact corruption, and `reingest` verifies POST-REPAIR artifacts!
    let (llm_arch, docs_diff, mem_props) = if is_controller_attempt {
        (None, None, None)
    } else {
        match read_verified_completion_artifacts(state, &verification_attempt_id).await {
            Ok(vals) => vals,
            Err(artifact_err) => {
                let auto_recoverable =
                    matches!(artifact_err, CompletionArtifactError::SchemaMalformed(_));
                let reason = artifact_err.to_string();
                warn!(
                    "DAG completion artifact read/parse error for {run_id}/{attempt_id}: {reason}"
                );
                let escalated = if let Ok(store) = state.store.lock() {
                    store
                        .escalate_run_if_attempt_current_unconsumed(
                            run_id,
                            attempt_id,
                            Some(&reason),
                            chrono::Utc::now().timestamp_millis(),
                        )
                        .unwrap_or(false)
                } else {
                    false
                };
                if escalated {
                    state.broadcast(DaemonSseEvent::StateUpdated {
                        reason: "dag_advance_artifact_error".into(),
                        ts_ms: chrono::Utc::now().timestamp_millis(),
                    });
                    if auto_recoverable
                        && let Ok(Some(_)) = state
                            .engine
                            .spawn_controller_recovery_for_stuck_attempt(
                                &state.store,
                                run_id,
                                attempt_id,
                                None,
                                false,
                            )
                            .await
                    {
                        state.broadcast(DaemonSseEvent::StateUpdated {
                            reason: "controller_recovery_spawned".into(),
                            ts_ms: chrono::Utc::now().timestamp_millis(),
                        });
                    }
                }
                return Err(reason);
            }
        }
    };

    match state
        .engine
        .advance_after_stage_completion(
            &state.store,
            run_id,
            attempt_id,
            llm_arch,
            docs_diff.as_deref(),
            mem_props.as_deref(),
        )
        .await
    {
        Ok(outcome) => {
            if let Some(gate) = outcome.opened_gate {
                state.broadcast(DaemonSseEvent::GatePending {
                    run_id: gate.run_id,
                    attempt_id: gate.attempt_id,
                    gate_id: gate.id,
                    gate_type: gate.gate_type,
                });
            }
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: "dag_stage_advanced".into(),
                ts_ms: chrono::Utc::now().timestamp_millis(),
            });
            // PR 1 (`fb-eb83bad6`): Archive final ANSI scrollback and close the just-completed
            // stage's Rex pane (strictly fail-closed if Human Takeover is active!).
            if let Err(err) = state
                .engine
                .cleanup_completed_stage_pane(&state.store, attempt_id)
                .await
            {
                warn!(
                    "post-advance completed-stage pane cleanup skipped for {run_id}/{attempt_id}: {err}"
                );
            }
            // P1 #1: Typed escalation strictly for unrecognized workflow transition keys
            // (never for intentional `$needs_intervention`, exhausted cycle caps, or controllers!).
            if !is_controller_attempt
                && matches!(
                    outcome.decision,
                    factory_engine::DagDecision::EscalateRecoverableTransition { .. }
                )
                && let Ok(Some(_)) = state
                    .engine
                    .spawn_controller_recovery_for_stuck_attempt(
                        &state.store,
                        run_id,
                        attempt_id,
                        None,
                        false,
                    )
                    .await
            {
                state.broadcast(DaemonSseEvent::StateUpdated {
                    reason: "controller_recovery_spawned".into(),
                    ts_ms: chrono::Utc::now().timestamp_millis(),
                });
            }
            Ok(true)
        }
        Err(factory_engine::EngineError::Store(StoreError::TransitionConflict(_))) => Ok(false),
        Err(err) => {
            // P1 #8: Explicit allowlist — auto-spawn bounded `factory-controller` STRICTLY on
            // classified recoverable schema failures (`InvalidPlanYaml` / `InvalidArtifactSchema`),
            // NEVER on security, integrity, digest tampering, PR lineage, or unknown engine errors!
            let auto_recoverable = !is_controller_attempt
                && matches!(
                    err,
                    factory_engine::EngineError::InvalidPlanYaml(_)
                        | factory_engine::EngineError::InvalidArtifactSchema { .. }
                );
            let err_msg = err.to_string();
            warn!("DAG auto-advance failed for {run_id}/{attempt_id}: {err_msg}");
            let escalated = if let Ok(store) = state.store.lock() {
                store
                    .escalate_run_if_attempt_current_unconsumed(
                        run_id,
                        attempt_id,
                        Some(&err_msg),
                        chrono::Utc::now().timestamp_millis(),
                    )
                    .unwrap_or(false)
            } else {
                false
            };
            if escalated {
                state.broadcast(DaemonSseEvent::StateUpdated {
                    reason: "dag_advance_failed".into(),
                    ts_ms: chrono::Utc::now().timestamp_millis(),
                });
                if auto_recoverable
                    && let Ok(Some(_)) = state
                        .engine
                        .spawn_controller_recovery_for_stuck_attempt(
                            &state.store,
                            run_id,
                            attempt_id,
                            None,
                            false,
                        )
                        .await
                {
                    state.broadcast(DaemonSseEvent::StateUpdated {
                        reason: "controller_recovery_spawned".into(),
                        ts_ms: chrono::Utc::now().timestamp_millis(),
                    });
                }
            }
            Err(err_msg)
        }
    }
}

/// Repair any resolved worker-blocking gates whose `.res.json` file write failed or was interrupted (P0-4).
pub async fn reconcile_undelivered_gates(state: &AppState) -> Result<usize, String> {
    if state.demo_mode {
        return Ok(0);
    }
    let undelivered = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        store
            .list_undelivered_resolved_gates()
            .map_err(|e| e.to_string())?
    };

    let mut repaired = 0usize;
    for gate in undelivered {
        let Some(ref response) = gate.response else {
            continue;
        };
        // Synthetic coordinator-generated timeout answers (`timeout: true`) MUST respect Human
        // Takeover: drain pending worker events (an offline `HumanTakeoverStarted` may not be
        // ingested yet) and skip delivery while the attempt or run is PausedForTakeover. The
        // response stays resolved-but-undelivered and is delivered after explicit handback.
        // Human answers keep their existing delivery semantics unchanged.
        let is_synthetic_timeout = response
            .get("timeout")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_synthetic_timeout {
            if let Err(err) = reconcile_stage_dir(state, &gate.attempt_id, false).await {
                warn!(
                    "gate {} timeout-delivery repair: skipping, failed to drain events for attempt {}: {err}",
                    gate.id, gate.attempt_id
                );
                continue;
            }
            let paused = {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| "store mutex poisoned".to_string())?;
                let attempt_paused = store
                    .list_stage_attempts(Some(&gate.run_id))
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|a| a.id == gate.attempt_id)
                    .is_some_and(|a| a.status == StageAttemptStatus::PausedForTakeover);
                let run_paused = store
                    .list_runs()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|r| r.id == gate.run_id)
                    .is_some_and(|r| r.status == RunStatus::PausedForTakeover);
                attempt_paused || run_paused
            };
            if paused {
                debug!(
                    "gate {} timeout-delivery repair: attempt or run PausedForTakeover; deferring until handback",
                    gate.id
                );
                continue;
            }
        }
        let Ok(res_path) = state.gate_response_path(&gate.attempt_id, &gate.id) else {
            continue;
        };
        let Ok(bytes) = serde_json::to_vec_pretty(response) else {
            continue;
        };
        if let Err(err) = state.transport.write_file_atomic(&res_path, &bytes).await {
            warn!("failed to deliver gate {} response file: {err}", gate.id);
            continue;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        {
            let store = state
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            if let Err(err) = store.mark_gate_delivered(&gate.id, now_ms) {
                warn!("failed to mark gate {} delivered: {err}", gate.id);
                continue;
            }
        }
        repaired += 1;
        state.broadcast(DaemonSseEvent::GateResolved {
            run_id: gate.run_id,
            gate_id: gate.id,
        });
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "gate_delivery_repaired".into(),
            ts_ms: now_ms,
        });
    }

    Ok(repaired)
}

/// Auto-resolve expired pending `ask` gates when the Run's resolved workflow params set
/// `ask_gate_timeout_secs > 0` (workflow-level default `0` = disabled; projects may set a default
/// via `workflow_param_defaults_json`, and Run-start params override both). The synthetic response
/// follows the canonical UI ask-answer shape (`{answers: {qid: {selected, custom}}}`) so the
/// worker's pending `factory_ask` tool call unblocks with an explicit proceed-on-defaults
/// instruction. Human-agency invariant: attempts in `PausedForTakeover` are NEVER auto-resolved.
pub async fn timeout_expired_ask_gates(state: &AppState) -> Result<usize, String> {
    if state.demo_mode {
        return Ok(0);
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    let pending_asks: Vec<GateRecord> = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        store
            .list_gates(true)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|g| g.gate_type == GateType::Ask)
            .collect()
    };
    if pending_asks.is_empty() {
        return Ok(0);
    }

    // Resolve each Run's `ask_gate_timeout_secs` ONCE per sweep (0/disabled by default; only
    // positive integers enable the timeout).
    let timeout_by_run: std::collections::BTreeMap<String, i64> = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        store
            .list_runs()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter_map(|r| {
                r.workflow_params
                    .get("ask_gate_timeout_secs")
                    .and_then(|v| match v {
                        WorkflowParamValue::Int(secs) if *secs > 0 => Some(*secs),
                        _ => None,
                    })
                    .map(|secs| (r.id, secs))
            })
            .collect()
    };
    if timeout_by_run.is_empty() {
        return Ok(0);
    }

    let mut timed_out = 0usize;
    for gate in pending_asks {
        let Some(&timeout_secs) = timeout_by_run.get(&gate.run_id) else {
            continue;
        };
        let deadline_ms = gate
            .created_at_ms
            .saturating_add(timeout_secs.saturating_mul(1000));
        if now_ms < deadline_ms {
            continue;
        }

        // P0 (Human-agency invariant): drain the attempt's pending worker events BEFORE resolving
        // so an un-ingested `HumanTakeoverStarted` (e.g. written while the daemon was offline)
        // flips the attempt to `PausedForTakeover` before any timeout decision. Fail closed on
        // drain errors. `reconcile_stage_dir` is idempotent and also refreshes the authoritative
        // attempt status consumed below.
        if let Err(err) = reconcile_stage_dir(state, &gate.attempt_id, false).await {
            warn!(
                "ask-gate timeout: skipping {}: failed to drain events for attempt {}: {err}",
                gate.id, gate.attempt_id
            );
            continue;
        }

        // Recheck authoritative attempt AND run takeover status after the drain, in the same lock
        // used for resolution eligibility.
        let (attempt_paused, run_paused) = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            let attempt_paused = store
                .list_stage_attempts(Some(&gate.run_id))
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|a| a.id == gate.attempt_id)
                .is_some_and(|a| a.status == StageAttemptStatus::PausedForTakeover);
            let run_paused = store
                .list_runs()
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|r| r.id == gate.run_id)
                .is_some_and(|r| r.status == RunStatus::PausedForTakeover);
            (attempt_paused, run_paused)
        };
        if attempt_paused || run_paused {
            debug!(
                "ask-gate timeout: skipping {}: attempt or run is PausedForTakeover",
                gate.id
            );
            continue;
        }

        let GatePayload::Ask { questions } = &gate.request else {
            continue;
        };
        let mut answers = serde_json::Map::new();
        for question in questions {
            answers.insert(
                question.id.clone(),
                serde_json::json!({
                    "selected": [],
                    "custom": format!(
                        "TIMEOUT: no operator answer within {timeout_secs}s. Proceed with the recommended defaults and record the assumption explicitly in decisions.md."
                    ),
                }),
            );
        }
        let response = serde_json::json!({
            "answers": answers,
            "timeout": true,
            "timeout_secs": timeout_secs,
        });

        let transitioned = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            match store.resolve_gate_returning_transitioned(&gate.id, &response, now_ms) {
                Ok(transitioned) => transitioned,
                // A concurrent human answer (different response) or gate cancellation won the race:
                // per-gate skip, never abort the remaining sweep.
                Err(StoreError::GateConflict { .. })
                | Err(StoreError::GateAlreadyClosed { .. }) => {
                    debug!(
                        "ask-gate timeout: gate {} was concurrently resolved/cancelled; skipping",
                        gate.id
                    );
                    continue;
                }
                Err(err) => {
                    warn!(
                        "ask-gate timeout: failed to resolve gate {}: {err}",
                        gate.id
                    );
                    continue;
                }
            }
        };
        if !transitioned {
            continue;
        }
        // Deliver the response to the worker exactly like a human answer does. Delivery is
        // fail-closed: `mark_gate_delivered` happens ONLY after a successful atomic write, so an
        // interrupted delivery stays visible to `reconcile_undelivered_gates` (P0-4 crash-repair).
        let mut delivered = false;
        if let Ok(res_path) = state.gate_response_path(&gate.attempt_id, &gate.id) {
            match serde_json::to_vec_pretty(&response) {
                Ok(bytes) => match state.transport.write_file_atomic(&res_path, &bytes).await {
                    Ok(()) => {
                        let store = state
                            .store
                            .lock()
                            .map_err(|_| "store mutex poisoned".to_string())?;
                        if let Err(err) = store.mark_gate_delivered(&gate.id, now_ms) {
                            warn!(
                                "ask-gate timeout: resolved but failed to mark {} delivered: {err}",
                                gate.id
                            );
                        } else {
                            delivered = true;
                        }
                    }
                    Err(err) => {
                        warn!(
                            "ask-gate timeout: resolved but failed to write response file for {} (stays undelivered for reconcile repair): {err}",
                            gate.id
                        );
                    }
                },
                Err(err) => {
                    warn!(
                        "ask-gate timeout: resolved but failed to serialize response for {} (stays undelivered for reconcile repair): {err}",
                        gate.id
                    );
                }
            }
        }
        timed_out += 1;
        info!(
            "ask gate {} timed out after {timeout_secs}s; auto-resolved with proceed-on-defaults{}",
            gate.id,
            if delivered {
                ""
            } else {
                " (delivery pending reconcile repair)"
            }
        );
        state.broadcast(DaemonSseEvent::GateResolved {
            run_id: gate.run_id.clone(),
            gate_id: gate.id.clone(),
        });
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "ask_gate_timeout".into(),
            ts_ms: now_ms,
        });
    }
    Ok(timed_out)
}

/// Reconcile `events.jsonl`, `gates/*.req.json`, and (when `check_mux_liveness`) `mux.block_status()`
/// for a single stage attempt directory.
pub async fn reconcile_stage_dir(
    state: &AppState,
    attempt_id: &str,
    check_mux_liveness: bool,
) -> Result<usize, String> {
    reconcile_stage_dir_inner(state, attempt_id, check_mux_liveness, false).await
}

/// Operator reconciliation already holds the owning Run lock; never reacquire it on completion.
pub(crate) async fn reconcile_stage_dir_locked(
    state: &AppState,
    attempt_id: &str,
) -> Result<usize, String> {
    reconcile_stage_dir_inner(state, attempt_id, false, true).await
}

async fn reconcile_stage_dir_inner(
    state: &AppState,
    attempt_id: &str,
    check_mux_liveness: bool,
    lock_held: bool,
) -> Result<usize, String> {
    if validate_safe_id(attempt_id, "attempt_id").is_err() {
        return Ok(0);
    }

    let (attempt, outstanding_gate_ids, open_prompt_count, prior_invalid_artifact) = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let attempts = store.list_stage_attempts(None).map_err(|e| e.to_string())?;
        let found = attempts.into_iter().find(|a| a.id == attempt_id);
        let (gate_ids, prompts, invalid_art) = match &found {
            Some(a) => {
                let ids: BTreeSet<String> = store
                    .list_outstanding_gate_ids(&a.run_id)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .collect();
                let prior_events = store
                    .list_attempt_telemetry_events(&a.id)
                    .map_err(|e| e.to_string())?;
                let mut open_p = 0usize;
                let mut inv_art = false;
                for pe in &prior_events {
                    match pe {
                        HarnessEvent::HumanPromptOpened { .. } => {
                            open_p = open_p.saturating_add(1);
                        }
                        HarnessEvent::HumanPromptClosed { .. } => {
                            open_p = open_p.saturating_sub(1);
                        }
                        HarnessEvent::ArtifactEmitted {
                            rel_path, sha256, ..
                        } if !is_valid_artifact_metadata(rel_path, sha256) => {
                            inv_art = true;
                        }
                        _ => {}
                    }
                }
                (ids, open_p, inv_art)
            }
            None => (BTreeSet::new(), 0, false),
        };
        (found, gate_ids, prompts, invalid_art)
    };

    let Some(mut attempt) = attempt else {
        return Ok(0);
    };

    let stage_dir = state.stage_dir(attempt_id).map_err(|e| e.to_string())?;
    let events_path = stage_dir.join("events.jsonl");

    // 1. Read complete LF-framed bytes strictly from `attempt.last_event_offset`.
    let (new_offset, complete_lines) = read_complete_lf_lines(
        state.transport.as_ref(),
        &events_path,
        attempt.last_event_offset,
    )
    .await
    .map_err(|e| e.to_string())?;

    let mut ingested_count = 0usize;
    let consumed_bytes = new_offset.saturating_sub(attempt.last_event_offset);
    if consumed_bytes > 0 {
        let mut raw_complete = Vec::new();
        for line in &complete_lines {
            raw_complete.extend_from_slice(line);
            raw_complete.push(b'\n');
        }
        let batch = state.harness.decode_events(&raw_complete);
        if !batch.malformed_lines.is_empty() {
            warn!(
                "attempt {} had {} malformed JSONL line(s)",
                attempt_id,
                batch.malformed_lines.len()
            );
        }

        // Build ArtifactRecord list from valid ArtifactEmitted events so they commit atomically
        // WITH events, while classifying malformed digests/paths BEFORE the tx so a corrupt
        // artifact event can NEVER stall event tailing or offset advancement (P0 #2 & P1 #6).
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut emitted_artifacts = Vec::new();
        let mut invalid_artifact_meta = false;
        for evt in &batch.events {
            if let HarnessEvent::ArtifactEmitted {
                name,
                rel_path,
                sha256,
                ts_ms,
            } = evt
            {
                let art_id = format!(
                    "art-{}",
                    &factory_memory::sha256_hex(
                        format!("{}:{rel_path}:{sha256}", attempt.id).as_bytes()
                    )[..16]
                );
                let mime_type = if name.ends_with(".json") {
                    "application/json"
                } else {
                    "text/markdown"
                };
                let candidate = ArtifactRecord {
                    id: art_id,
                    attempt_id: attempt.id.clone(),
                    name: name.clone(),
                    sha256: sha256.clone(),
                    rel_path: rel_path.clone(),
                    mime_type: mime_type.into(),
                    created_at_ms: *ts_ms,
                };
                if is_valid_artifact_metadata(rel_path, sha256) {
                    emitted_artifacts.push(candidate);
                } else {
                    warn!(
                        "attempt {} emitted invalid artifact metadata (rel_path=`{rel_path}`, sha256=`{sha256}`); preserving event ingestion and latching intervention",
                        attempt.id
                    );
                    invalid_artifact_meta = true;
                }
            }
        }

        // Compute lifecycle projection BEFORE entering SQLite transaction, preserving any
        // durable invalid-artifact intervention independently of transient takeover status (P1).
        let projected = project_lifecycle_with_intervention(
            &attempt,
            &batch.events,
            &outstanding_gate_ids,
            open_prompt_count,
            prior_invalid_artifact,
        );
        let transition_arg = projected.as_ref().map(|p| EventLifecycleTransition {
            attempt_status: p.attempt_status,
            verdict: p.verdict,
            outcome_transition: p.outcome_transition.clone(),
            intervention_reason: p.intervention_reason.clone(),
            ended_at_ms: p.ended_at_ms,
            run_status: p.run_status,
            updated_at_ms: now_ms,
        });

        let committed = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            match store.ingest_stage_events_with_transition_and_artifacts(
                &attempt.run_id,
                &attempt.id,
                attempt.last_event_offset,
                consumed_bytes,
                &batch.events,
                transition_arg,
                &emitted_artifacts,
            ) {
                Ok(next_off) => {
                    attempt.last_event_offset = next_off;
                    if let Some(p) = projected {
                        attempt.status = p.attempt_status;
                        if p.verdict.is_some() {
                            attempt.verdict = p.verdict;
                        }
                        if p.ended_at_ms.is_some() {
                            attempt.ended_at_ms = p.ended_at_ms;
                        }
                        if let Some(ref reason) = p.intervention_reason {
                            attempt.intervention_reason = Some(reason.clone());
                        }
                    }
                    true
                }
                Err(StoreError::StaleOffset { .. }) => false,
                Err(err) => return Err(err.to_string()),
            }
        };

        if committed {
            ingested_count = batch.events.len();
            let mut saw_stage_completed = false;
            let mut saw_takeover_released = false;
            for evt in &batch.events {
                if matches!(evt, HarnessEvent::StageCompleted { .. }) {
                    saw_stage_completed = true;
                }
                if matches!(evt, HarnessEvent::HumanTakeoverReleased { .. }) {
                    saw_takeover_released = true;
                }
                state.broadcast(DaemonSseEvent::HarnessEvent {
                    run_id: attempt.run_id.clone(),
                    attempt_id: attempt.id.clone(),
                    event: evt.clone(),
                });
            }
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: "events_ingested".into(),
                ts_ms: now_ms,
            });

            if !invalid_artifact_meta
                && !prior_invalid_artifact
                && (saw_stage_completed || (saw_takeover_released && attempt.verdict.is_some()))
                && attempt.status != StageAttemptStatus::PausedForTakeover
                && attempt.status != StageAttemptStatus::NeedsIntervention
            {
                if lock_held {
                    crate::routes::ensure_run_not_paused_for_takeover(state, &attempt.run_id)
                        .map_err(|e| e.to_string())?;
                    advance_dag_attempt_locked(state, &attempt.run_id, &attempt.id).await?;
                } else {
                    let _ =
                        advance_dag_attempt_serialized(state, &attempt.run_id, &attempt.id).await;
                }
            }
        }
    }

    // 2. Scan `<stage_dir>/gates/*.req.json` and register pending gates atomically (P0-3).
    let gates_dir = stage_dir.join("gates");
    let entries = state
        .transport
        .list_dir(&gates_dir)
        .await
        .map_err(|e| e.to_string())?;

    let mut new_gate_detected = false;
    for name in entries {
        if !name.ends_with(".req.json") {
            continue;
        }
        let (_, bytes) = state
            .transport
            .read_from_offset(&gates_dir.join(&name), 0)
            .await
            .map_err(|e| e.to_string())?;
        if bytes.is_empty() {
            continue;
        }
        let req_file: BridgeGateRequestFile = match serde_json::from_slice(&bytes) {
            Ok(parsed) => parsed,
            Err(err) => {
                warn!("ignoring unreadable gate file {name}: {err}");
                continue;
            }
        };
        if validate_safe_id(&req_file.id, "gate_id").is_err() {
            warn!("ignoring gate file {name} with unsafe id `{}`", req_file.id);
            continue;
        }
        // P0 #1 (RFC-004 §3.4): Coordinator-only gates (`StageApproval` & `HumanStageDecision`)
        // are strictly coordinator-created — NEVER accept worker-originated requests from gates/*.req.json!
        if req_file.gate_type.is_coordinator_only()
            || req_file.request.gate_type().is_coordinator_only()
        {
            warn!(
                "rejecting unauthorized worker-originated coordinator-only gate `{:?}` from `{name}`",
                req_file.gate_type
            );
            continue;
        }

        let candidate = GateRecord {
            id: req_file.id.clone(),
            run_id: attempt.run_id.clone(),
            attempt_id: attempt.id.clone(),
            gate_type: req_file.gate_type,
            status: GateStatus::Pending,
            request: req_file.request,
            response: None,
            created_at_ms: req_file.created_at_ms,
            resolved_at_ms: None,
        };

        let now_ms = chrono::Utc::now().timestamp_millis();
        let registered = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            match store.register_gate_and_transition(&candidate, now_ms) {
                Ok((record, true)) => {
                    if attempt.status != StageAttemptStatus::PausedForTakeover
                        && !is_terminal_attempt_status(attempt.status)
                    {
                        attempt.status = StageAttemptStatus::WaitingForHuman;
                    }
                    Some(record)
                }
                Ok((_, false)) => None,
                Err(err) => {
                    warn!("rejected invalid gate request {}: {err}", candidate.id);
                    None
                }
            }
        };

        if let Some(record) = registered {
            new_gate_detected = true;
            state.broadcast(DaemonSseEvent::GatePending {
                run_id: record.run_id,
                attempt_id: record.attempt_id,
                gate_id: record.id,
                gate_type: record.gate_type,
            });
        }
    }

    if new_gate_detected {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "gate_registered".into(),
            ts_ms: chrono::Utc::now().timestamp_millis(),
        });
    }

    // 3. Verify live multiplexer process liveness on startup & periodic sweeps (P1-7 & RFC-006 P1).
    //    Also sweep `NeedsIntervention` attempts whose mux process exit has NOT yet been confirmed
    //    (e.g. invalid artifact metadata while the harness is still alive!) so Node/Plan capacity
    //    stays occupied while alive and releases immediately upon confirmed `Exited` / `Missing`!
    let already_exited = if attempt.status == StageAttemptStatus::NeedsIntervention {
        state
            .store
            .lock()
            .ok()
            .and_then(|s| s.is_attempt_process_exited(&attempt.id).ok())
            .unwrap_or(false)
    } else {
        false
    };
    if check_mux_liveness
        && !already_exited
        && matches!(
            attempt.status,
            StageAttemptStatus::Running
                | StageAttemptStatus::WaitingForHuman
                | StageAttemptStatus::NeedsIntervention
        )
        && let Some(ref handle) = attempt.mux_handle
    {
        match state.mux.block_status(handle).await {
            Ok(BlockStatus::Running) => {}
            Ok(BlockStatus::Exited { exit_code }) => {
                warn!(
                    "attempt {} mux block exited unexpectedly (code={exit_code:?}) without terminal verdict",
                    attempt.id
                );
                mark_unexpected_exit(state, &mut attempt)?;
            }
            Ok(BlockStatus::Missing) => {
                warn!(
                    "attempt {} mux block missing without terminal verdict",
                    attempt.id
                );
                mark_unexpected_exit(state, &mut attempt)?;
            }
            Err(err) => {
                // Transient connectivity / mux failure — do NOT falsely mark attempt crashed.
                debug!("transient mux block_status error for {}: {err}", attempt.id);
            }
        }
    }

    Ok(ingested_count)
}

fn mark_unexpected_exit(state: &AppState, attempt: &mut StageAttempt) -> Result<(), String> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let should_broadcast = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        // P1 #9 & Item #12 (Pass 2 P1 #1): Always delegate to the transactional
        // `mark_attempt_process_exited_atomic` so:
        // - Already-ended / terminal attempts record ONLY `process_exited_at_ms` (no Run/Change clobber).
        // - Superseded STILL-RUNNING attempts retire atomically to `aborted` (releasing node/Plan
        //   capacity immediately without touching Run/Change status!).
        // - Genuine unexpected exits escalate cleanly to `needs_intervention`.
        let before = store
            .list_stage_attempts(Some(&attempt.run_id))
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|a| a.id == attempt.id);
        let was_already_terminal = before.as_ref().is_some_and(|a| {
            a.verdict.is_some()
                || a.ended_at_ms.is_some()
                || matches!(
                    a.status,
                    StageAttemptStatus::Succeeded
                        | StageAttemptStatus::Failed
                        | StageAttemptStatus::Aborted
                        | StageAttemptStatus::NeedsIntervention
                )
        });
        if attempt.stage_id == CONTROLLER_RECOVER_STAGE_ID && was_already_terminal {
            let _ = store.mark_attempt_process_exited_only(&attempt.id, now_ms);
            return Ok(());
        }
        store
            .mark_attempt_process_exited_atomic(&attempt.run_id, &attempt.id, now_ms)
            .map_err(|e| e.to_string())?;
        if let Some(after) = store
            .list_stage_attempts(Some(&attempt.run_id))
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|a| a.id == attempt.id)
        {
            attempt.status = after.status;
            attempt.ended_at_ms = after.ended_at_ms;
            before.as_ref().is_some_and(|b| b.status != after.status)
        } else {
            false
        }
    };
    if should_broadcast {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "unexpected_process_exit".into(),
            ts_ms: now_ms,
        });
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedLifecycle {
    pub attempt_status: StageAttemptStatus,
    pub verdict: Option<StageVerdict>,
    pub outcome_transition: Option<String>,
    pub ended_at_ms: Option<i64>,
    pub run_status: RunStatus,
    pub intervention_reason: Option<String>,
}

/// Pure, deterministic lifecycle reducer (P1-3, P1-5 & P2-15):
/// - Terminal attempts (`Succeeded`/`Failed`/`Aborted`) are never revived.
/// - `NeedsHuman` verdicts keep steering disabled while still honoring `HumanTakeoverStarted`
///   (`-> PausedForTakeover`) and `HumanTakeoverReleased` (`-> WaitingForHuman`, preserving verdict).
/// - `PausedForTakeover` is authoritative until explicit `HumanTakeoverReleased`.
/// - Tracks exact outstanding gate IDs (pending + undelivered) and durable open-prompt count.
pub fn project_lifecycle(
    attempt: &StageAttempt,
    events: &[HarnessEvent],
    initial_outstanding_gate_ids: &BTreeSet<String>,
    initial_open_prompts: usize,
) -> Option<ProjectedLifecycle> {
    project_lifecycle_with_intervention(
        attempt,
        events,
        initial_outstanding_gate_ids,
        initial_open_prompts,
        false,
    )
}

pub fn project_lifecycle_with_intervention(
    attempt: &StageAttempt,
    events: &[HarnessEvent],
    initial_outstanding_gate_ids: &BTreeSet<String>,
    initial_open_prompts: usize,
    initial_intervention_latched: bool,
) -> Option<ProjectedLifecycle> {
    let is_manual_m0 = attempt.transition_reason.as_deref() == Some("manual_m0_launch");
    let mut status = attempt.status;
    let mut intervention_latched =
        initial_intervention_latched || attempt.status == StageAttemptStatus::NeedsIntervention;
    let mut verdict = attempt.verdict;
    let mut outcome_transition = attempt.outcome_transition.clone();
    let mut ended_at_ms = attempt.ended_at_ms;
    let mut intervention_reason = attempt.intervention_reason.clone();
    let mut outstanding_gates = initial_outstanding_gate_ids.clone();
    let mut open_prompts = initial_open_prompts;
    let mut changed = false;

    for event in events {
        // Detect invalid ArtifactEmitted metadata EVEN DURING human takeover so intervention
        // is durably latched independently of transient `PausedForTakeover` status (P1)!
        if let HarnessEvent::ArtifactEmitted {
            rel_path, sha256, ..
        } = event
            && !is_valid_artifact_metadata(rel_path, sha256)
        {
            intervention_latched = true;
            intervention_reason = Some(format!(
                "Invalid artifact metadata emitted (`{rel_path}`, sha256=`{sha256}`)."
            ));
            if status != StageAttemptStatus::PausedForTakeover {
                status = StageAttemptStatus::NeedsIntervention;
                changed = true;
            }
            continue;
        }
        // P1: Durable intervention (from prior invalid artifact or current status) survives
        // takeover + handback and is never cleared by normal events or `StageCompleted`!
        if intervention_latched || status == StageAttemptStatus::NeedsIntervention {
            match event {
                HarnessEvent::HumanTakeoverStarted { .. } => {
                    status = StageAttemptStatus::PausedForTakeover;
                    changed = true;
                }
                HarnessEvent::HumanTakeoverReleased { .. }
                    if status == StageAttemptStatus::PausedForTakeover =>
                {
                    status = StageAttemptStatus::NeedsIntervention;
                    changed = true;
                }
                _ => {}
            }
            continue;
        }
        // P0 #6: Honor HumanTakeoverStarted / HumanTakeoverReleased EVEN AFTER a stage verdict
        // so completion followed immediately by human takeover defers DAG advancement!
        if verdict.is_some() || is_terminal_attempt_status(status) {
            match event {
                HarnessEvent::HumanTakeoverStarted { .. } => {
                    status = StageAttemptStatus::PausedForTakeover;
                    changed = true;
                }
                HarnessEvent::HumanTakeoverReleased { .. }
                    if status == StageAttemptStatus::PausedForTakeover =>
                {
                    status = match verdict {
                        Some(StageVerdict::Pass) => StageAttemptStatus::Succeeded,
                        Some(StageVerdict::NeedsHuman) => StageAttemptStatus::WaitingForHuman,
                        Some(StageVerdict::BacktrackImplement | StageVerdict::BacktrackPlan) => {
                            StageAttemptStatus::Failed
                        }
                        None => status,
                    };
                    changed = true;
                }
                _ => {}
            }
            continue;
        }
        match event {
            HarnessEvent::HumanTakeoverStarted { .. } => {
                status = StageAttemptStatus::PausedForTakeover;
                changed = true;
            }
            HarnessEvent::HumanTakeoverReleased { .. } => {
                if status == StageAttemptStatus::PausedForTakeover {
                    status = if !outstanding_gates.is_empty() || open_prompts > 0 {
                        StageAttemptStatus::WaitingForHuman
                    } else {
                        StageAttemptStatus::Running
                    };
                    changed = true;
                }
            }
            HarnessEvent::GateRequested { gate_id, .. } => {
                outstanding_gates.insert(gate_id.clone());
                if status != StageAttemptStatus::PausedForTakeover {
                    status = StageAttemptStatus::WaitingForHuman;
                    changed = true;
                }
            }
            HarnessEvent::GateResolved { gate_id, .. } => {
                outstanding_gates.remove(gate_id);
                if status == StageAttemptStatus::WaitingForHuman
                    && outstanding_gates.is_empty()
                    && open_prompts == 0
                {
                    status = StageAttemptStatus::Running;
                    changed = true;
                }
            }
            HarnessEvent::HumanPromptOpened { .. } => {
                open_prompts = open_prompts.saturating_add(1);
                if status != StageAttemptStatus::PausedForTakeover {
                    status = StageAttemptStatus::WaitingForHuman;
                    changed = true;
                }
            }
            HarnessEvent::HumanPromptClosed { .. } => {
                open_prompts = open_prompts.saturating_sub(1);
                if status == StageAttemptStatus::WaitingForHuman
                    && outstanding_gates.is_empty()
                    && open_prompts == 0
                {
                    status = StageAttemptStatus::Running;
                    changed = true;
                }
            }
            HarnessEvent::StageCompleted {
                verdict: v,
                transition,
                ts_ms,
                ..
            } => {
                // Takeover remains authoritative until explicit handback (P1-5 / PR 2 P1 #1):
                // if a `StageCompleted` event arrives while paused (e.g. coordinator-side Web raw
                // input takeover), durably record its verdict & transition while KEEPING
                // `PausedForTakeover` so Hand Back resumes & advances cleanly without losing it!
                if status == StageAttemptStatus::PausedForTakeover {
                    if let Ok(resolved) =
                        HarnessEvent::resolve_stage_transition(*v, transition.as_deref())
                    {
                        verdict = Some(*v);
                        outcome_transition = Some(resolved);
                        ended_at_ms = Some(*ts_ms);
                        changed = true;
                    }
                    continue;
                }
                match HarnessEvent::resolve_stage_transition(*v, transition.as_deref()) {
                    Ok(resolved) => {
                        verdict = Some(*v);
                        outcome_transition = Some(resolved);
                        ended_at_ms = Some(*ts_ms);
                        status = match v {
                            StageVerdict::Pass => StageAttemptStatus::Succeeded,
                            StageVerdict::NeedsHuman => StageAttemptStatus::WaitingForHuman,
                            StageVerdict::BacktrackImplement | StageVerdict::BacktrackPlan => {
                                StageAttemptStatus::Failed
                            }
                        };
                        changed = true;
                    }
                    Err(err_msg) => {
                        // Explicit blank transition key escalates fail-closed to NeedsIntervention (P2).
                        ended_at_ms = Some(*ts_ms);
                        status = StageAttemptStatus::NeedsIntervention;
                        intervention_reason = Some(format!(
                            "Invalid stage completion transition key: {err_msg}"
                        ));
                        changed = true;
                    }
                }
            }
            HarnessEvent::SessionEnded { ts_ms } => {
                if status != StageAttemptStatus::PausedForTakeover
                    && !is_terminal_attempt_status(status)
                {
                    status = StageAttemptStatus::NeedsIntervention;
                    ended_at_ms = Some(*ts_ms);
                    intervention_reason = Some(format!(
                        "Harness session for stage `{}` ended before calling `factory_complete_stage`.",
                        attempt.stage_id
                    ));
                    changed = true;
                }
            }
            HarnessEvent::Error {
                message,
                retryable: false,
                ..
            } if status != StageAttemptStatus::PausedForTakeover => {
                status = StageAttemptStatus::NeedsIntervention;
                intervention_reason = Some(format!(
                    "Fatal harness error in stage `{}`: {message}",
                    attempt.stage_id
                ));
                changed = true;
            }
            _ => {}
        }
    }

    if !changed {
        return None;
    }

    let run_status = match status {
        StageAttemptStatus::Queued => RunStatus::Queued,
        StageAttemptStatus::Running => RunStatus::Running,
        StageAttemptStatus::WaitingForHuman => RunStatus::WaitingForHuman,
        StageAttemptStatus::WaitingForExternal => RunStatus::WaitingForExternal,
        StageAttemptStatus::PausedForTakeover => RunStatus::PausedForTakeover,
        StageAttemptStatus::NeedsIntervention => RunStatus::NeedsIntervention,
        StageAttemptStatus::Succeeded => {
            if is_manual_m0 {
                RunStatus::Completed
            } else {
                RunStatus::Running
            }
        }
        // P0 #1: Keep unconsumed DAG BacktrackImplement/BacktrackPlan completions in RunStatus::Running
        // so restart recovery (`reconcile_unconsumed_completions`) always recovers them!
        StageAttemptStatus::Failed => {
            if !is_manual_m0
                && matches!(
                    verdict,
                    Some(StageVerdict::BacktrackImplement | StageVerdict::BacktrackPlan)
                )
            {
                RunStatus::Running
            } else {
                RunStatus::NeedsIntervention
            }
        }
        StageAttemptStatus::Aborted => RunStatus::Cancelled,
    };

    Some(ProjectedLifecycle {
        attempt_status: status,
        verdict,
        outcome_transition,
        ended_at_ms,
        run_status,
        intervention_reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppState;
    use factory_store::FactoryStore;

    #[test]
    fn startup_reconciliation_preserves_parked_legacy_v1_attempts_and_escalates_manual_m0() {
        let base_dir = std::env::temp_dir().join(format!(
            "factory-watcher-reconcile-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let store = FactoryStore::open_in_memory().unwrap();
        let ws = RequirementWorkspace::new(
            "/work/p/r1",
            vec![RepoWorktree {
                repo_id: "repo-1".into(),
                slug: "app".into(),
                path: "/work/p/r1/repos/app".into(),
                branch: "factory/r1".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap();
        store
            .upsert_node(&Node {
                id: NodeId::local(),
                label: "local".into(),
                transport_kind: TransportKind::Local,
                mux_kind: MuxKind::Rex,
                ssh_host: None,
                work_root: "/work".into(),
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
        store
            .upsert_persona(&ResolvedPersona {
                id: "careful-implementer".into(),
                name: "careful-implementer".into(),
                role: "engineer".into(),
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
        store
            .create_project_with_repositories(
                &Project {
                    id: "proj-1".into(),
                    slug: "p".into(),
                    name: "P".into(),
                    workflow_id: "default-sdlc-v1".into(),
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
                    id: "repo-1".into(),
                    project_id: "proj-1".into(),
                    slug: "app".into(),
                    local_path: "/tmp/app".into(),
                    git_url: None,
                    rel_path: None,
                    default_branch: "main".into(),
                    arch_role: "service".into(),
                    in_repo_memory_paths: vec![],
                    approval_policy: Default::default(),
                    delivery_mode: Default::default(),
                    pr_plugin_id: None,
                }],
            )
            .unwrap();
        for (req_id, run_id, att_id, reason) in [
            ("req-v1-parked", "run-v1-parked", "att-v1-parked", None),
            (
                "req-m0-stranded",
                "run-m0-stranded",
                "att-m0-stranded",
                Some("manual_m0_launch".to_string()),
            ),
        ] {
            store
                .upsert_requirement(&Requirement {
                    ephemeral: false,
                    id: req_id.into(),
                    project_id: "proj-1".into(),
                    slug: req_id.into(),
                    title: req_id.into(),
                    description: "desc".into(),
                    target_repo_ids: vec!["repo-1".into()],
                    workflow_family: "feature-sdlc".into(),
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
            store
                .upsert_run(&Run {
                    ephemeral: false,
                    id: run_id.into(),
                    requirement_id: req_id.into(),
                    workflow_id: "default-sdlc-v1".into(),
                    workflow_yaml: "id: default-sdlc-v1\nstages: []\n".into(),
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
                    created_at_ms: 1,
                    updated_at_ms: 1,
                    workflow_params: Default::default(),
                    pinned_delivery_modes: Default::default(),
                })
                .unwrap();
            store
                .upsert_stage_attempt(&StageAttempt {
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
                    started_at_ms: 1,
                    ended_at_ms: None,
                })
                .unwrap();
        }
        let state = AppState::new(
            store,
            Arc::new(factory_transport::LocalTransport::new(NodeId::local())),
            Arc::new(factory_mux::RexAdapter::local()),
            Arc::new(factory_harness::PiHarnessAdapter::new()),
            base_dir,
            false,
        );
        let escalated = reconcile_stranded_launch_intents(&state).unwrap();
        assert_eq!(escalated, 1);
        let s = state.store.lock().unwrap();
        let v1_att = s
            .list_stage_attempts(Some("run-v1-parked"))
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(v1_att.status, StageAttemptStatus::Queued);
        let m0_att = s
            .list_stage_attempts(Some("run-m0-stranded"))
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(m0_att.status, StageAttemptStatus::NeedsIntervention);
    }
}
