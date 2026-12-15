use std::sync::Arc;

use factory_domain::*;
use factory_harness::HarnessAdapter;
use factory_store::StoreError;
use factory_transport::{StageWatchEvent, read_complete_lf_lines};
use serde::Deserialize;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::state::{AppState, DaemonSseEvent, validate_safe_id};

#[derive(Debug, Deserialize)]
struct BridgeGateRequestFile {
    id: String,
    gate_type: GateType,
    request: GatePayload,
    created_at_ms: i64,
}

/// Spawn the background per-node stage watcher task (`LocalTransport::watch_stages`).
///
/// In `--demo` mode, no filesystem watcher is needed and this returns `None`.
pub fn spawn_stage_watcher(state: Arc<AppState>) -> Option<JoinHandle<()>> {
    if state.demo_mode {
        return None;
    }

    let handle = tokio::spawn(async move {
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

        while let Some(evt) = watch_handle.rx.recv().await {
            match evt {
                StageWatchEvent::EventsUpdated { stage_run_id } => {
                    if let Err(err) = reconcile_stage_dir(&state, &stage_run_id).await {
                        debug!("watcher reconcile error for {stage_run_id}: {err}");
                    }
                }
                StageWatchEvent::GateRequestFound { stage_run_id, .. } => {
                    if let Err(err) = reconcile_stage_dir(&state, &stage_run_id).await {
                        debug!("watcher gate reconcile error for {stage_run_id}: {err}");
                    }
                }
                StageWatchEvent::ReconcileTick => {
                    let active_ids = list_active_attempt_ids(&state);
                    for attempt_id in active_ids {
                        if let Err(err) = reconcile_stage_dir(&state, &attempt_id).await {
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
        .filter(|a| {
            matches!(
                a.status,
                StageAttemptStatus::Running
                    | StageAttemptStatus::WaitingForHuman
                    | StageAttemptStatus::PausedForTakeover
                    | StageAttemptStatus::NeedsIntervention
            )
        })
        .map(|a| a.id)
        .collect()
}

/// Reconcile `events.jsonl` and `gates/*.req.json` for a single stage attempt directory.
pub async fn reconcile_stage_dir(state: &AppState, attempt_id: &str) -> Result<usize, String> {
    if validate_safe_id(attempt_id, "attempt_id").is_err() {
        return Ok(0);
    }

    let attempt = {
        let store = state
            .store
            .lock()
            .map_err(|_| "store mutex poisoned".to_string())?;
        let attempts = store.list_stage_attempts(None).map_err(|e| e.to_string())?;
        attempts.into_iter().find(|a| a.id == attempt_id)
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

        let committed = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            match store.ingest_stage_events(
                &attempt.run_id,
                &attempt.id,
                attempt.last_event_offset,
                consumed_bytes,
                &batch.events,
            ) {
                Ok(next_off) => {
                    attempt.last_event_offset = next_off;
                    apply_event_transitions(&store, &mut attempt, &batch.events)
                        .map_err(|e| e.to_string())?;
                    true
                }
                Err(StoreError::StaleOffset { .. }) => false,
                Err(err) => return Err(err.to_string()),
            }
        };

        if committed {
            ingested_count = batch.events.len();
            for evt in batch.events {
                state.broadcast(DaemonSseEvent::HarnessEvent {
                    run_id: attempt.run_id.clone(),
                    attempt_id: attempt.id.clone(),
                    event: evt,
                });
            }
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: "events_ingested".into(),
                ts_ms: chrono::Utc::now().timestamp_millis(),
            });
        }
    }

    // 2. Scan `<stage_dir>/gates/*.req.json` and register pending gates idempotently.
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

        let registered = {
            let store = state
                .store
                .lock()
                .map_err(|_| "store mutex poisoned".to_string())?;
            let existed = store
                .list_gates(false)
                .map_err(|e| e.to_string())?
                .iter()
                .any(|g| g.id == candidate.id);
            match store.register_gate_request(&candidate) {
                Ok(record) => {
                    if !existed && record.status == GateStatus::Pending {
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        if attempt.status != StageAttemptStatus::PausedForTakeover {
                            attempt.status = StageAttemptStatus::WaitingForHuman;
                            let _ = store.upsert_stage_attempt(&attempt);
                            let _ = store.update_run_status(
                                &attempt.run_id,
                                RunStatus::WaitingForHuman,
                                None,
                                now_ms,
                            );
                        }
                        Some(record)
                    } else {
                        None
                    }
                }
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

    Ok(ingested_count)
}

fn apply_event_transitions(
    store: &factory_store::FactoryStore,
    attempt: &mut StageAttempt,
    events: &[HarnessEvent],
) -> factory_store::StoreResult<()> {
    let mut run_status: Option<RunStatus> = None;
    let mut attempt_dirty = false;

    for event in events {
        match event {
            HarnessEvent::HumanTakeoverStarted { .. } => {
                attempt.status = StageAttemptStatus::PausedForTakeover;
                run_status = Some(RunStatus::PausedForTakeover);
                attempt_dirty = true;
            }
            HarnessEvent::HumanTakeoverReleased { .. } => {
                attempt.status = StageAttemptStatus::Running;
                run_status = Some(RunStatus::Running);
                attempt_dirty = true;
            }
            HarnessEvent::HumanPromptOpened { .. } | HarnessEvent::GateRequested { .. } => {
                if attempt.status != StageAttemptStatus::PausedForTakeover {
                    attempt.status = StageAttemptStatus::WaitingForHuman;
                    run_status = Some(RunStatus::WaitingForHuman);
                    attempt_dirty = true;
                }
            }
            HarnessEvent::HumanPromptClosed { .. } | HarnessEvent::GateResolved { .. } => {
                if attempt.status == StageAttemptStatus::WaitingForHuman {
                    attempt.status = StageAttemptStatus::Running;
                    run_status = Some(RunStatus::Running);
                    attempt_dirty = true;
                }
            }
            HarnessEvent::StageCompleted { verdict, ts_ms, .. } => {
                attempt.verdict = Some(*verdict);
                attempt.ended_at_ms = Some(*ts_ms);
                attempt.status = match verdict {
                    StageVerdict::Pass => StageAttemptStatus::Succeeded,
                    StageVerdict::NeedsHuman => StageAttemptStatus::WaitingForHuman,
                    StageVerdict::BacktrackImplement | StageVerdict::BacktrackPlan => {
                        StageAttemptStatus::Failed
                    }
                };
                run_status = Some(match verdict {
                    StageVerdict::Pass => RunStatus::Completed,
                    StageVerdict::NeedsHuman => RunStatus::WaitingForHuman,
                    StageVerdict::BacktrackImplement | StageVerdict::BacktrackPlan => {
                        RunStatus::NeedsIntervention
                    }
                });
                attempt_dirty = true;
            }
            HarnessEvent::Error {
                retryable: false, ..
            } if attempt.status != StageAttemptStatus::PausedForTakeover => {
                attempt.status = StageAttemptStatus::NeedsIntervention;
                run_status = Some(RunStatus::NeedsIntervention);
                attempt_dirty = true;
            }
            _ => {}
        }
    }

    if attempt_dirty {
        store.upsert_stage_attempt(attempt)?;
    }
    if let Some(status) = run_status {
        store.update_run_status(
            &attempt.run_id,
            status,
            None,
            chrono::Utc::now().timestamp_millis(),
        )?;
    }
    Ok(())
}
