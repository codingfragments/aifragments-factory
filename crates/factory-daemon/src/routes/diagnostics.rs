use super::*;
use factory_engine::SensorEvaluationOutcome;

pub(super) fn db(state: &AppState) -> ApiResult<std::sync::MutexGuard<'_, FactoryStore>> {
    state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))
}

fn lookup_run(store: &FactoryStore, id: &str) -> ApiResult<Run> {
    store
        .list_runs()?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| ApiError::NotFound(format!("run `{id}`")))
}

/// Call only while holding the owning Run lock. Aggregate status alone can miss a sibling lease.
pub(crate) fn ensure_run_not_paused_for_takeover(state: &AppState, id: &str) -> ApiResult<Run> {
    let store = db(state)?;
    let run = lookup_run(&store, id)?;
    if run.status == RunStatus::PausedForTakeover
        || store
            .list_changes(Some(id), None)?
            .iter()
            .any(|c| c.status == ChangeStatus::PausedForTakeover)
        || store
            .list_stage_attempts(Some(id))?
            .iter()
            .any(|a| a.status == StageAttemptStatus::PausedForTakeover)
    {
        return Err(ApiError::Conflict(format!(
            "run `{id}` is paused for Human Takeover (PausedForTakeover); hand back to Factory first"
        )));
    }
    Ok(run)
}

pub(super) async fn get_run_diagnostics(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<RunDiagnosticsResponse>> {
    validate_safe_id(&id, "run_id")?;
    let store = db(&state)?;
    let run = lookup_run(&store, &id)?;
    let stage_attempts = store.list_stage_attempts(Some(&id))?;
    let attempt_ids: std::collections::HashSet<_> = stage_attempts.iter().map(|a| &a.id).collect();
    let artifacts = store
        .list_artifacts()?
        .into_iter()
        .filter(|a| attempt_ids.contains(&a.attempt_id))
        .collect();
    let mut pending_pr_feedback_replies = Vec::new();
    for entry in store.list_task_memory_entries(&id, None)? {
        if entry
            .mem_key
            .starts_with("control/pending_pr_feedback_reply/")
        {
            match serde_json::from_str::<PendingPrFeedbackReply>(&entry.content) {
                Ok(mut reply) => {
                    reply.change_id = entry.change_id;
                    pending_pr_feedback_replies.push(reply);
                }
                Err(_) => tracing::warn!(entry_id = %entry.id, "invalid pending PR feedback reply"),
            }
        }
    }
    Ok(Json(RunDiagnosticsResponse {
        run,
        changes: store.list_changes(Some(&id), None)?,
        stage_attempts,
        external_waits: store.list_external_waits(Some(&id), false)?,
        external_events: store.list_external_event_ledger_for_run(&id, 2000)?,
        pending_pr_feedback_replies,
        gates: store
            .list_gates(false)?
            .into_iter()
            .filter(|g| g.run_id == id)
            .collect(),
        artifacts,
        run_comments: store.list_run_comments(Some(&id))?,
        operator_audit_log: store.list_operator_audit(Some(&id))?,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PendingQuery {
    run_id: Option<String>,
    #[serde(default)]
    pending_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LedgerQuery {
    run_id: Option<String>,
    repo_id: Option<String>,
    pr_number: Option<u32>,
    limit: Option<usize>,
}

pub(super) async fn get_external_waits(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PendingQuery>,
) -> ApiResult<Json<Vec<ExternalWait>>> {
    Ok(Json(db(&state)?.list_external_waits(
        q.run_id.as_deref(),
        q.pending_only,
    )?))
}

pub(super) async fn get_external_events(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LedgerQuery>,
) -> ApiResult<Json<Vec<ExternalEventLedgerEntry>>> {
    Ok(Json(db(&state)?.filtered_external_events(
        q.run_id.as_deref(),
        q.repo_id.as_deref(),
        q.pr_number,
        q.limit.unwrap_or(500),
    )?))
}

pub(super) async fn get_gates(
    State(state): State<Arc<AppState>>,
    Query(q): Query<PendingQuery>,
) -> ApiResult<Json<Vec<GateRecord>>> {
    Ok(Json(
        db(&state)?
            .list_gates(q.pending_only)?
            .into_iter()
            .filter(|g| q.run_id.as_ref().is_none_or(|id| id == &g.run_id))
            .collect(),
    ))
}

pub(super) async fn get_gate(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<GateRecord>> {
    db(&state)?
        .list_gates(false)?
        .into_iter()
        .find(|g| g.id == id)
        .map(Json)
        .ok_or_else(|| ApiError::NotFound(format!("gate `{id}`")))
}

pub(super) async fn get_node_health(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<NodeHealthEntry>>> {
    Ok(Json(
        db(&state)?
            .list_nodes()?
            .into_iter()
            .map(|n| NodeHealthEntry {
                node_id: n.id,
                label: n.label,
                health: n.health,
            })
            .collect(),
    ))
}

pub(super) async fn get_stage_artifacts(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<ArtifactRecord>>> {
    validate_safe_id(&id, "attempt_id")?;
    find_attempt(&state, &id)?;
    Ok(Json(
        db(&state)?
            .list_artifacts()?
            .into_iter()
            .filter(|a| a.attempt_id == id)
            .collect(),
    ))
}

pub(super) async fn get_stage_artifact_content(
    State(state): State<Arc<AppState>>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<Json<ArtifactContentResponse>> {
    let Json(records) = get_stage_artifacts(State(state.clone()), Path(id)).await?;
    let mut matches = records.into_iter().filter(|a| a.name == name);
    let record = matches
        .next()
        .ok_or_else(|| ApiError::NotFound(format!("artifact `{name}`")))?;
    if matches.next().is_some() {
        return Err(ApiError::Conflict("ambiguous artifact name".into()));
    }
    verified_content(&state, record, true).await
}

pub(super) async fn post_unblock_run(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
    payload: Result<Json<UnblockRunRequest>, JsonRejection>,
) -> ApiResult<(Extension<audit::ResolvedTarget>, Json<UnblockRunResponse>)> {
    validate_safe_id(&run_id, "run_id")?;
    let Json(req) = payload.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let lock = state.run_lock(&run_id)?;
    let _guard = lock.lock().await;
    let run = ensure_run_not_paused_for_takeover(&state, &run_id)?;
    if state.demo_mode || !db(&state)?.is_run_advanceable(&run_id)? {
        return Err(ApiError::Conflict(
            "unblocking requires a live, non-terminal run".into(),
        ));
    }
    let reason = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if matches!(req.action, UnblockAction::OverrideWait { .. }) && reason.is_none() {
        return Err(ApiError::BadRequest(
            "override_wait requires a non-empty reason".into(),
        ));
    }
    let now = chrono::Utc::now().timestamp_millis();
    let mut attempt_id = match &req.action {
        UnblockAction::CancelAttempt { attempt_id }
        | UnblockAction::ReconcileWatcher { attempt_id } => {
            validate_safe_id(attempt_id, "attempt_id")?;
            if find_attempt(&state, attempt_id)?.run_id != run_id {
                return Err(ApiError::NotFound("attempt not in run".into()));
            }
            Some(attempt_id.clone())
        }
        UnblockAction::PollWait { wait_id } | UnblockAction::OverrideWait { wait_id, .. } => {
            let wait = db(&state)?
                .list_external_waits(Some(&run_id), true)?
                .into_iter()
                .find(|w| w.id == *wait_id && w.consumed_at_ms.is_none())
                .ok_or_else(|| ApiError::NotFound("pending wait not in run".into()))?;
            Some(wait.attempt_id)
        }
        _ => None,
    };
    // Durable intent before any transport side effects; never represent an intent as success.
    let body = format!(
        "Unblock requested: {}",
        serde_json::to_string(&req).map_err(|e| ApiError::Internal(e.to_string()))?
    );
    if body.chars().count() > FactoryStore::MAX_RUN_COMMENT_CHARS {
        return Err(ApiError::BadRequest("unblock request too long".into()));
    }
    db(&state)?.insert_run_comment(&RunComment {
        id: format!("comment-{}", Uuid::new_v4().simple()),
        run_id: run_id.clone(),
        requirement_id: run.requirement_id,
        stage_id: None,
        attempt_id: attempt_id.clone(),
        body,
        created_at_ms: now,
    })?;
    let message = match &req.action {
        UnblockAction::ReconcileWatcher { attempt_id } => {
            let count = crate::watcher::reconcile_stage_dir_locked(&state, attempt_id)
                .await
                .map_err(ApiError::Conflict)?;
            format!("Reconciled watcher ({count})")
        }
        UnblockAction::PollWait { wait_id } => match state
            .engine
            .poll_specific_external_wait_now(&state.store, &run_id, wait_id, now)
            .await?
        {
            SensorEvaluationOutcome::StaleWaitRejected { reason } => {
                return Err(ApiError::Conflict(reason));
            }
            SensorEvaluationOutcome::DeferredForTakeover { .. } => {
                return Err(ApiError::Conflict("PausedForTakeover".into()));
            }
            SensorEvaluationOutcome::StillWaiting { .. } => "Still waiting".into(),
            SensorEvaluationOutcome::EscalatedIntervention { reason } => reason,
            SensorEvaluationOutcome::TransitionTriggered { transition_key, .. } => {
                format!("Triggered {transition_key}")
            }
        },
        UnblockAction::OverrideWait {
            wait_id,
            transition_key,
        } => {
            factory_engine::sensor::override_external_wait(
                &state.store,
                &run_id,
                wait_id,
                transition_key,
                now,
            )?;
            format!("Overrode wait via {transition_key}")
        }
        UnblockAction::CancelAttempt { attempt_id } => {
            let reason = reason.unwrap_or("Cancelled by operator");
            let handle = {
                let store = db(&state)?;
                let attempt = store
                    .list_stage_attempts(Some(&run_id))?
                    .into_iter()
                    .find(|a| a.id == *attempt_id && a.stage_kind == StageKind::Harness)
                    .ok_or_else(|| {
                        ApiError::BadRequest("cancel_attempt requires a harness attempt".into())
                    })?;
                store.park_operator_attempt(&run_id, attempt_id, reason, now)?;
                if attempt.mux_handle.is_none()
                    && (attempt.status == StageAttemptStatus::Running
                        || store
                            .list_started_spawn_attempt_ids(&run_id)?
                            .contains(attempt_id))
                {
                    return Err(ApiError::Conflict(
                        "attempt parked but no handle to stop live process".into(),
                    ));
                }
                attempt.mux_handle
            };
            if let Some(handle) = handle {
                state
                    .dispatch_inbox_command(
                        attempt_id,
                        &handle,
                        HarnessCommand::Abort {
                            reason: reason.into(),
                            close_run: true,
                        },
                    )
                    .await?;
            }
            "Attempt parked for intervention; run remains open".into()
        }
        UnblockAction::Reingest | UnblockAction::RetryStage | UnblockAction::Escalate => {
            let action = match req.action {
                UnblockAction::Reingest => InterveneAction::ReingestAndAdvance,
                UnblockAction::RetryStage => InterveneAction::RetryStage,
                _ => InterveneAction::Escalate,
            };
            let Json(resp) = intervene_locked(
                &state,
                run_id.clone(),
                InterveneRunRequest {
                    action,
                    change_id: None,
                    note: req.reason,
                },
                None,
            )
            .await?;
            attempt_id = resp.attempt_id;
            resp.message
        }
    };
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "run_unblocked".into(),
        ts_ms: now,
    });
    Ok((
        Extension(audit::ResolvedTarget {
            attempt_id: attempt_id.clone(),
            gate_id: None,
        }),
        Json(UnblockRunResponse {
            ok: true,
            run_id,
            action: req.action,
            message,
            attempt_id,
        }),
    ))
}
