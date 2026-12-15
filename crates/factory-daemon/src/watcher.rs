use std::collections::BTreeSet;
use std::sync::Arc;

use factory_domain::*;
use factory_harness::HarnessAdapter;
use factory_mux::BlockStatus;
use factory_store::{EventLifecycleTransition, StoreError};
use factory_transport::{StageWatchEvent, read_complete_lf_lines};
use serde::Deserialize;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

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
/// On startup, immediately reconciles active attempts, undelivered resolved gates,
/// and live mux liveness (`block_status`), and refreshes local node health.
pub fn spawn_stage_watcher(state: Arc<AppState>) -> Option<JoinHandle<()>> {
    if state.demo_mode {
        return None;
    }

    let handle = tokio::spawn(async move {
        // Initial startup health probe + active reconciliation pass (stranded intents are reconciled
        // synchronously in main.rs BEFORE accepting HTTP requests so fresh launches are never misclassified).
        if let Ok(health) = state.transport.health_check().await {
            let _ = state.update_local_node_health(health);
        }
        let _ = reconcile_undelivered_gates(&state).await;
        for attempt_id in list_active_attempt_ids(&state) {
            if let Err(err) = reconcile_stage_dir(&state, &attempt_id, true).await {
                debug!("startup reconcile error for {attempt_id}: {err}");
            }
        }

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
                    for attempt_id in list_active_attempt_ids(&state) {
                        if let Err(err) = reconcile_stage_dir(&state, &attempt_id, true).await {
                            debug!("periodic reconcile error for {attempt_id}: {err}");
                        }
                    }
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

/// Mark any interrupted launch intents (`Queued` with no `mux_handle`) on daemon startup
/// as `NeedsIntervention` so they never remain stranded indefinitely (P1-4).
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
        let attempts = store.list_stage_attempts(None).map_err(|e| e.to_string())?;
        let mut stranded = 0usize;
        for mut att in attempts {
            if att.status == StageAttemptStatus::Queued && att.mux_handle.is_none() {
                att.status = StageAttemptStatus::NeedsIntervention;
                att.ended_at_ms = Some(now_ms);
                store
                    .upsert_stage_attempt(&att)
                    .map_err(|e| e.to_string())?;
                store
                    .update_run_status(&att.run_id, RunStatus::NeedsIntervention, None, now_ms)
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

/// Repair any resolved gates whose `.res.json` file write failed or was interrupted before crash (P0-4).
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

/// Reconcile `events.jsonl`, `gates/*.req.json`, and (when `check_mux_liveness`) `mux.block_status()`
/// for a single stage attempt directory.
pub async fn reconcile_stage_dir(
    state: &AppState,
    attempt_id: &str,
    check_mux_liveness: bool,
) -> Result<usize, String> {
    if validate_safe_id(attempt_id, "attempt_id").is_err() {
        return Ok(0);
    }

    let (attempt, outstanding_gate_ids, open_prompt_count) = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let attempts = store.list_stage_attempts(None).map_err(|e| e.to_string())?;
        let found = attempts.into_iter().find(|a| a.id == attempt_id);
        let (gate_ids, prompts) = match &found {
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
                for pe in &prior_events {
                    match pe {
                        HarnessEvent::HumanPromptOpened { .. } => {
                            open_p = open_p.saturating_add(1);
                        }
                        HarnessEvent::HumanPromptClosed { .. } => {
                            open_p = open_p.saturating_sub(1);
                        }
                        _ => {}
                    }
                }
                (ids, open_p)
            }
            None => (BTreeSet::new(), 0),
        };
        (found, gate_ids, prompts)
    };

    let Some(mut attempt) = attempt else {
        return Ok(0);
    };

    let stage_dir = state.stages_root().join(attempt_id);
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

        // Compute lifecycle projection BEFORE entering SQLite transaction, then commit
        // telemetry + offset + attempt status + run status in ONE atomic IMMEDIATE tx (P0-3).
        let now_ms = chrono::Utc::now().timestamp_millis();
        let projected = project_lifecycle(
            &attempt,
            &batch.events,
            &outstanding_gate_ids,
            open_prompt_count,
        );
        let transition_arg = projected.as_ref().map(|p| EventLifecycleTransition {
            attempt_status: p.attempt_status,
            verdict: p.verdict,
            ended_at_ms: p.ended_at_ms,
            run_status: p.run_status,
            updated_at_ms: now_ms,
        });

        let committed = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            match store.ingest_stage_events_with_transition(
                &attempt.run_id,
                &attempt.id,
                attempt.last_event_offset,
                consumed_bytes,
                &batch.events,
                transition_arg,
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
                    if let Ok(store) = state.store.lock() {
                        let _ = store.upsert_artifact(&ArtifactRecord {
                            id: art_id,
                            attempt_id: attempt.id.clone(),
                            name: name.clone(),
                            sha256: sha256.clone(),
                            rel_path: rel_path.clone(),
                            mime_type: mime_type.into(),
                            created_at_ms: *ts_ms,
                        });
                    }
                }
                if matches!(evt, HarnessEvent::StageCompleted { .. }) {
                    saw_stage_completed = true;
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

            // Auto-advance the 6-stage DAG cleanly when StageCompleted arrived and takeover is not active!
            if saw_stage_completed
                && attempt.status != StageAttemptStatus::PausedForTakeover
                && let Ok(run_lock) = state.run_lock(&attempt.run_id)
            {
                let _guard = run_lock.lock().await;
                let artifacts_dir = stage_dir.join("artifacts");
                let llm_arch: Option<ArchCheckReport> = state
                    .transport
                    .read_from_offset(&artifacts_dir.join("arch-check.json"), 0)
                    .await
                    .ok()
                    .and_then(|(_, b)| {
                        if b.is_empty() {
                            None
                        } else {
                            serde_json::from_slice(&b).ok()
                        }
                    });
                let docs_diff: Option<String> = state
                    .transport
                    .read_from_offset(&artifacts_dir.join("docs-diff.md"), 0)
                    .await
                    .ok()
                    .and_then(|(_, b)| {
                        if b.is_empty() {
                            None
                        } else {
                            String::from_utf8(b).ok()
                        }
                    });
                let mem_props: Option<String> = state
                    .transport
                    .read_from_offset(&artifacts_dir.join("memory-proposals.json"), 0)
                    .await
                    .ok()
                    .and_then(|(_, b)| {
                        if b.is_empty() {
                            None
                        } else {
                            String::from_utf8(b).ok()
                        }
                    });

                match state
                    .engine
                    .advance_after_stage_completion(
                        &state.store,
                        &attempt.run_id,
                        &attempt.id,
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
                    }
                    Err(err) => {
                        debug!(
                            "DAG auto-advance skipped or failed for {}/{}: {err}",
                            attempt.run_id, attempt.id
                        );
                    }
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
        // P0: StageApproval gates are strictly coordinator-created at verified stage boundaries —
        // never accept a worker-originated StageApproval request from gates/*.req.json!
        if req_file.gate_type == GateType::StageApproval
            || matches!(req_file.request, GatePayload::StageApproval { .. })
        {
            warn!("rejecting unauthorized worker-originated StageApproval gate file `{name}`");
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

    // 3. Verify live multiplexer process liveness on startup & periodic sweeps (P1-7).
    if check_mux_liveness
        && matches!(
            attempt.status,
            StageAttemptStatus::Running | StageAttemptStatus::WaitingForHuman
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
    {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        attempt.status = StageAttemptStatus::NeedsIntervention;
        attempt.ended_at_ms = Some(now_ms);
        store
            .upsert_stage_attempt(attempt)
            .map_err(|e| e.to_string())?;
        store
            .update_run_status(&attempt.run_id, RunStatus::NeedsIntervention, None, now_ms)
            .map_err(|e| e.to_string())?;
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "unexpected_process_exit".into(),
        ts_ms: now_ms,
    });
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedLifecycle {
    pub attempt_status: StageAttemptStatus,
    pub verdict: Option<StageVerdict>,
    pub ended_at_ms: Option<i64>,
    pub run_status: RunStatus,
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
    if is_terminal_attempt_status(attempt.status) {
        return None;
    }

    let mut status = attempt.status;
    let mut verdict = attempt.verdict;
    let mut ended_at_ms = attempt.ended_at_ms;
    let mut outstanding_gates = initial_outstanding_gate_ids.clone();
    let mut open_prompts = initial_open_prompts;
    let mut changed = false;

    for event in events {
        if is_terminal_attempt_status(status) {
            break;
        }
        // After a `NeedsHuman` completion verdict, only human takeover/release transitions apply
        // (preserving verdict and never reviving automated execution to `Running`).
        if verdict == Some(StageVerdict::NeedsHuman) {
            match event {
                HarnessEvent::HumanTakeoverStarted { .. } => {
                    status = StageAttemptStatus::PausedForTakeover;
                    changed = true;
                }
                HarnessEvent::HumanTakeoverReleased { .. }
                    if status == StageAttemptStatus::PausedForTakeover =>
                {
                    status = StageAttemptStatus::WaitingForHuman;
                    changed = true;
                }
                _ => {}
            }
            continue;
        }
        if verdict.is_some() {
            break;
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
                verdict: v, ts_ms, ..
            } => {
                // Takeover remains authoritative until explicit handback (P1-5).
                if status == StageAttemptStatus::PausedForTakeover {
                    continue;
                }
                verdict = Some(*v);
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
            HarnessEvent::SessionEnded { ts_ms } => {
                if status != StageAttemptStatus::PausedForTakeover
                    && !is_terminal_attempt_status(status)
                {
                    status = StageAttemptStatus::NeedsIntervention;
                    ended_at_ms = Some(*ts_ms);
                    changed = true;
                }
            }
            HarnessEvent::Error {
                retryable: false, ..
            } if status != StageAttemptStatus::PausedForTakeover => {
                status = StageAttemptStatus::NeedsIntervention;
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
        StageAttemptStatus::PausedForTakeover => RunStatus::PausedForTakeover,
        StageAttemptStatus::NeedsIntervention => RunStatus::NeedsIntervention,
        StageAttemptStatus::Succeeded => RunStatus::Completed,
        StageAttemptStatus::Failed => RunStatus::NeedsIntervention,
        StageAttemptStatus::Aborted => RunStatus::Cancelled,
    };

    Some(ProjectedLifecycle {
        attempt_status: status,
        verdict,
        ended_at_ms,
        run_status,
    })
}
