use std::path::Path as StdPath;
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use factory_domain::*;
use factory_engine::StartRequirementInput;
use factory_harness::HarnessAdapter;
use factory_memory::{MemoryRepository, apply_memory_promotion};
use factory_store::PersonaDeleteOutcome;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::state::{
    AppState, VerifiedArtifactError, canonical_memory_doc_id, canonical_memory_target_key,
    is_attempt_completed_or_terminal, validate_safe_id,
};

const MAX_ARTIFACT_READ_BYTES: usize = 256 * 1024;

pub fn api_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health", get(get_health))
        .route("/api/state", get(get_state))
        .route("/api/workflows", get(get_workflows))
        .route("/api/personas", post(post_create_persona))
        .route(
            "/api/personas/{id}",
            put(put_update_persona).delete(delete_persona),
        )
        .route("/api/events", get(get_events_sse))
        .route("/api/runs/{run_id}/events", get(get_run_events))
        .route("/api/projects", post(post_create_project))
        .route("/api/requirements/start", post(post_start_requirement))
        .route("/api/artifacts/{id}/content", get(get_artifact_content))
        .route("/api/memory/search", get(get_memory_search))
        .route(
            "/api/memory/proposals/{id}/accept",
            post(post_accept_memory_proposal),
        )
        .route(
            "/api/memory/proposals/{id}/reject",
            post(post_reject_memory_proposal),
        )
        .route(
            "/api/memory/awareness/{id}/acknowledge",
            post(post_acknowledge_memory_awareness),
        )
        .route(
            "/api/memory/awareness/{id}/revert",
            post(post_revert_memory_awareness),
        )
        .route("/api/stages/launch", post(post_launch_stage))
        .route("/api/stages/{attempt_id}/steer", post(post_steer_stage))
        .route(
            "/api/stages/{attempt_id}/handback",
            post(post_handback_stage),
        )
        .route("/api/stages/{attempt_id}/focus-rex", post(post_focus_rex))
        .route("/api/gates/{gate_id}/resolve", post(post_resolve_gate))
        .route("/api/feedback", get(get_feedback).post(post_feedback))
        .route("/api/feedback/export.md", get(get_feedback_markdown))
        .route("/api/feedback/{id}", patch(patch_feedback_status))
        .with_state(state)
}

async fn get_health(State(state): State<Arc<AppState>>) -> ApiResult<Json<HealthResponse>> {
    let local_node = if state.demo_mode {
        NodeHealth {
            status: NodeStatus::Online,
            message: Some("Demo mode active (no live subprocesses spawned)".into()),
            git_available: true,
            mux_available: true,
            harness_available: true,
            checked_at_ms: chrono::Utc::now().timestamp_millis(),
        }
    } else {
        let measured = state.transport.health_check().await?;
        let _ = state.update_local_node_health(measured.clone());
        measured
    };

    Ok(Json(HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION").to_string(),
        demo_mode: state.demo_mode,
        local_node,
    }))
}

async fn get_state(State(state): State<Arc<AppState>>) -> ApiResult<Json<FactorySnapshot>> {
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    let snapshot = store.load_snapshot(state.demo_mode)?;
    Ok(Json(snapshot))
}

async fn get_events_sse(
    State(state): State<Arc<AppState>>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>> {
    let mut rx = state.events_tx.subscribe();
    let mut shutdown_rx = state.subscribe_shutdown();
    let (tx, out_rx) = tokio::sync::mpsc::channel::<Result<Event, std::convert::Infallible>>(64);

    // P1 #3: Terminate SSE streams immediately on daemon shutdown so Axum graceful shutdown never hangs!
    tokio::spawn(async move {
        if *shutdown_rx.borrow() {
            return;
        }
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    break;
                }
                msg = rx.recv() => {
                    let payload = match msg {
                        Ok(evt) => serde_json::to_string(&evt).ok(),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let resync = DaemonSseEvent::StateUpdated {
                                reason: "stream_lag_resync".into(),
                                ts_ms: chrono::Utc::now().timestamp_millis(),
                            };
                            serde_json::to_string(&resync).ok()
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    if let Some(data) = payload {
                        // Make backpressured sends shutdown-aware so a stalled non-reading client
                        // can never block daemon shutdown (P1 #3).
                        tokio::select! {
                            _ = shutdown_rx.changed() => break,
                            res = tx.send(Ok(Event::default().data(data))) => {
                                if res.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(out_rx);
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn get_run_events(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
) -> ApiResult<Json<Vec<HarnessEvent>>> {
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    let events = store.list_telemetry_events(&run_id)?;
    Ok(Json(events))
}

async fn post_launch_stage(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LaunchStageRequest>,
) -> ApiResult<Json<LaunchStageResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Live stage launch is disabled in --demo mode. Restart factoryd without --demo to launch real Rex + Pi sessions."
                .into(),
        ));
    }
    if req.repo_path.trim().is_empty()
        || req.title.trim().is_empty()
        || req.prompt.trim().is_empty()
    {
        return Err(ApiError::BadRequest(
            "repo_path, title, and prompt must all be non-empty".into(),
        ));
    }
    if !StdPath::new(&req.repo_path).is_absolute() {
        return Err(ApiError::BadRequest(
            "repo_path must be an absolute path".into(),
        ));
    }

    // P2-14: Preserve canonical workflow stage IDs like `pr_deploy` without rewriting `_` to `-`.
    let stage_id = match req.stage_id.as_deref() {
        Some(raw) => {
            validate_safe_id(raw, "stage_id")?;
            raw.to_string()
        }
        None => "discover".to_string(),
    };

    let now_ms = chrono::Utc::now().timestamp_millis();
    let short_id = &Uuid::new_v4().simple().to_string()[..8];
    let project_slug = slugify(req.project_name.as_deref().unwrap_or("local-workspace"));
    let project_id = format!("proj-{project_slug}");
    let repo_slug = StdPath::new(&req.repo_path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(slugify)
        .unwrap_or_else(|| "repo".into());
    let repo_id = format!("repo-{project_slug}-{repo_slug}");
    let req_slug = format!("{}-{short_id}", slugify(&req.title));
    let req_id = format!("req-{short_id}");
    let run_id = format!("run-{short_id}");
    let attempt_id = format!("att-{short_id}-1");
    let session_id = format!("pi-{short_id}");

    let workspace = RequirementWorkspace::new(
        state
            .work_root
            .join("workspaces")
            .join(&project_slug)
            .join(&req_id)
            .to_string_lossy(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: repo_slug.clone(),
            path: req.repo_path.clone(),
            branch: "HEAD".into(),
            base_ref: "main".into(),
        }],
    )
    .map_err(|e| ApiError::BadRequest(e.to_string()))?;

    let persona = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let personas = store.list_personas()?;
        if let Some(pid) = &req.persona_id {
            personas
                .into_iter()
                .find(|p| p.id == *pid)
                .ok_or_else(|| ApiError::NotFound(format!("persona `{pid}`")))?
        } else {
            // P1 #7: Deliberate quick-launch default — select `staff-explorer` strictly first,
            // falling back to legacy `staff-engineer` on upgraded M0 databases.
            personas
                .iter()
                .find(|p| p.id == "staff-explorer")
                .or_else(|| personas.iter().find(|p| p.id == "staff-engineer"))
                .cloned()
                .or_else(|| personas.into_iter().next())
                .ok_or_else(|| ApiError::Internal("no default persona configured".into()))?
        }
    };

    // P1-6 & P1-8: Persist durable launch intent BEFORE spawning Rex/Pi, preserving
    // existing project policy and rejecting conflicting repository paths.
    let default_project = Project {
        id: project_id.clone(),
        slug: project_slug.clone(),
        name: req.project_name.unwrap_or_else(|| project_slug.clone()),
        workflow_id: "default-sdlc-v1".into(),
        memory_root: state
            .work_root
            .join("memory")
            .to_string_lossy()
            .into_owned(),
        trust_project_pi: req.trust_project_pi.unwrap_or(false),
        trust_project_workflows: false,
        strict_arch_blocking: false,
        created_at_ms: now_ms,
    };
    let repo_record = Repository {
        id: repo_id.clone(),
        project_id: project_id.clone(),
        slug: repo_slug,
        local_path: req.repo_path.clone(),
        default_branch: "main".into(),
        arch_role: "workspace".into(),
        in_repo_memory_paths: vec![],
    };
    let req_record = Requirement {
        id: req_id.clone(),
        project_id: project_id.clone(),
        slug: req_slug,
        title: req.title,
        description: req.prompt.clone(),
        target_repo_ids: vec![repo_id],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Active,
        created_at_ms: now_ms,
    };
    let run_record = Run {
        id: run_id.clone(),
        requirement_id: req_id,
        workflow_id: "default-sdlc-v1".into(),
        workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
        status: RunStatus::Queued,
        current_stage: stage_id.clone(),
        workspace: workspace.clone(),
        pr_set: vec![],
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let mut attempt_record = StageAttempt {
        id: attempt_id.clone(),
        run_id: run_id.clone(),
        change_id: None,
        stage_id: stage_id.clone(),
        stage_kind: StageKind::Harness,
        board_column: SemanticBoardColumn::from_legacy_stage_id(&stage_id),
        stage_label: Some(stage_id.clone()),
        attempt_no: 1,
        parent_attempt_id: None,
        transition_reason: Some("manual_m0_launch".into()),
        node_id: Some(NodeId::local()),
        persona_id: Some(persona.id.clone()),
        mux_handle: None,
        last_event_offset: 0,
        status: StageAttemptStatus::Queued,
        verdict: None,
        outcome_transition: None,
        started_at_ms: now_ms,
        ended_at_ms: None,
    };

    let resolved_project = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.persist_launch_intent(
            &default_project,
            &repo_record,
            &req_record,
            &run_record,
            &attempt_record,
        )?
    };

    // Resolve Pi trust from persisted project policy unless explicitly requested for a new project.
    let effective_trust = resolved_project.trust_project_pi;
    let stage_dir = state.stage_dir(&attempt_id)?;
    let bundle_dir = state.work_root.join("bundles").join("m0-default");

    let launch_cfg = StageLaunchConfig {
        stage_run_id: attempt_id.clone(),
        workspace: workspace.clone(),
        bundle_dir: bundle_dir.to_string_lossy().into_owned(),
        stage_dir: stage_dir.to_string_lossy().into_owned(),
        session_id,
        persona,
        initial_prompt: req.prompt,
        budget_cap_usd: None,
        trust_project_pi: effective_trust,
    };

    let spawn_result: ApiResult<MuxHandle> = async {
        let prepared = state
            .harness
            .prepare_env(state.transport.as_ref(), &launch_cfg, "")
            .await?;
        let session_label = format!("factory-{short_id}");
        let window_label = format!("{stage_id}-1");
        let spawn_spec = state.harness.build_spawn_spec(
            &launch_cfg,
            &prepared,
            &session_label,
            &window_label,
        )?;
        let rex_session_id = state
            .mux
            .ensure_session(&session_label, &workspace.active_cwd)
            .await?;
        Ok(state.mux.spawn_block(&rex_session_id, spawn_spec).await?)
    }
    .await;

    let mux_handle = match spawn_result {
        Ok(handle) => handle,
        Err(err) => {
            let fail_ts = chrono::Utc::now().timestamp_millis();
            if let Ok(store) = state.store.lock() {
                attempt_record.status = StageAttemptStatus::Failed;
                attempt_record.ended_at_ms = Some(fail_ts);
                let _ = store.upsert_stage_attempt(&attempt_record);
                let _ = store.update_run_status(&run_id, RunStatus::Failed, None, fail_ts);
            }
            return Err(err);
        }
    };

    let started_ts = chrono::Utc::now().timestamp_millis();
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        // P0-2: Atomically attach mux_handle and transition ONLY still-Queued attempts/runs.
        store.finalize_stage_launch(&run_id, &attempt_id, &mux_handle, started_ts)?;
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "stage_launched".into(),
        ts_ms: started_ts,
    });

    Ok(Json(LaunchStageResponse {
        run_id,
        attempt_id,
        mux_handle,
    }))
}

async fn post_steer_stage(
    State(state): State<Arc<AppState>>,
    Path(attempt_id): Path<String>,
    Json(req): Json<SteerStageRequest>,
) -> ApiResult<Json<CommandAck>> {
    validate_safe_id(&attempt_id, "attempt_id")?;
    let attempt = find_attempt(&state, &attempt_id)?;
    if is_attempt_completed_or_terminal(&attempt) {
        return Err(ApiError::Conflict(format!(
            "cannot steer completed/terminal stage attempt `{attempt_id}` (status={:?}, verdict={:?})",
            attempt.status, attempt.verdict
        )));
    }

    let command = match req.mode {
        SteerMode::Steer => {
            let msg = req
                .message
                .filter(|m| !m.trim().is_empty())
                .ok_or_else(|| ApiError::BadRequest("message is required for steer".into()))?;
            HarnessCommand::Steer { message: msg }
        }
        SteerMode::FollowUp => {
            let msg = req
                .message
                .filter(|m| !m.trim().is_empty())
                .ok_or_else(|| ApiError::BadRequest("message is required for follow_up".into()))?;
            HarnessCommand::FollowUp { message: msg }
        }
        SteerMode::Abort => HarnessCommand::Abort {
            reason: req.message.unwrap_or_else(|| "operator_abort".into()),
        },
    };

    if state.demo_mode {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "demo_steer".into(),
            ts_ms: chrono::Utc::now().timestamp_millis(),
        });
        return Ok(Json(CommandAck { ok: true, seq: 1 }));
    }

    let handle = attempt
        .mux_handle
        .clone()
        .ok_or_else(|| ApiError::BadRequest("stage attempt has no active mux handle".into()))?;

    let seq = state
        .dispatch_inbox_command(&attempt_id, &handle, command)
        .await?;

    Ok(Json(CommandAck { ok: true, seq }))
}

async fn post_handback_stage(
    State(state): State<Arc<AppState>>,
    Path(attempt_id): Path<String>,
    Json(req): Json<HandbackRequest>,
) -> ApiResult<Json<CommandAck>> {
    validate_safe_id(&attempt_id, "attempt_id")?;
    let mut attempt = find_attempt(&state, &attempt_id)?;
    if attempt.status != StageAttemptStatus::PausedForTakeover {
        return Err(ApiError::Conflict(format!(
            "stage attempt `{attempt_id}` is not in PausedForTakeover (status={:?})",
            attempt.status
        )));
    }

    if state.demo_mode {
        let now_ms = chrono::Utc::now().timestamp_millis();
        {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            let has_pending = store
                .list_gates(true)?
                .into_iter()
                .any(|g| g.run_id == attempt.run_id);
            let next_att = if has_pending {
                StageAttemptStatus::WaitingForHuman
            } else {
                StageAttemptStatus::Running
            };
            let next_run = if has_pending {
                RunStatus::WaitingForHuman
            } else {
                RunStatus::Running
            };
            attempt.status = next_att;
            store.upsert_stage_attempt(&attempt)?;
            store.update_run_status(&attempt.run_id, next_run, None, now_ms)?;
        }
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "demo_handback".into(),
            ts_ms: now_ms,
        });
        return Ok(Json(CommandAck { ok: true, seq: 1 }));
    }

    let handle = attempt
        .mux_handle
        .clone()
        .ok_or_else(|| ApiError::BadRequest("stage attempt has no active mux handle".into()))?;

    let seq = state
        .dispatch_inbox_command(
            &attempt_id,
            &handle,
            HarnessCommand::ResumeTakeover { note: req.note },
        )
        .await?;

    Ok(Json(CommandAck { ok: true, seq }))
}

async fn post_focus_rex(
    State(state): State<Arc<AppState>>,
    Path(attempt_id): Path<String>,
    body: Option<Json<FocusRexRequest>>,
) -> ApiResult<Json<FocusOutcome>> {
    validate_safe_id(&attempt_id, "attempt_id")?;
    let attempt = find_attempt(&state, &attempt_id)?;
    let handle = attempt
        .mux_handle
        .ok_or_else(|| ApiError::BadRequest("stage attempt has no Rex mux handle".into()))?;

    if state.demo_mode {
        return Ok(Json(FocusOutcome::ManualHint {
            reason: "Demo mode does not connect to a live Rex client.".into(),
            cli_command: format!("rex focus -s {} {}", handle.session_id, handle.block_id),
        }));
    }

    let client_id = body.and_then(|Json(r)| r.client_id);
    let outcome = state
        .mux
        .focus_client(client_id.as_deref(), &handle)
        .await?;
    Ok(Json(outcome))
}

async fn post_resolve_gate(
    State(state): State<Arc<AppState>>,
    Path(gate_id): Path<String>,
    Json(req): Json<ResolveGateRequest>,
) -> ApiResult<Json<ResolveGateResponse>> {
    validate_safe_id(&gate_id, "gate_id")?;
    let now_ms = chrono::Utc::now().timestamp_millis();

    let (run_id, attempt_id, gate_type, gate_request) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let gate = store
            .list_gates(false)?
            .into_iter()
            .find(|g| g.id == gate_id)
            .ok_or_else(|| ApiError::NotFound(format!("gate `{gate_id}`")))?;
        (gate.run_id, gate.attempt_id, gate.gate_type, gate.request)
    };

    if gate_type.is_coordinator_only() {
        if gate_type == GateType::HumanStageDecision {
            // RFC-004 §3.4: Coordinator-only `HumanStageDecision` NEVER writes a worker `.res.json`!
            let chosen = req
                .response
                .get("transition")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::BadRequest(
                        "HumanStageDecision response requires non-empty string `transition` field"
                            .into(),
                    )
                })?;
            if let GatePayload::HumanStageDecision {
                ref transitions,
                allow_plan_edit,
                ..
            } = gate_request
            {
                if !transitions.iter().any(|t| t == chosen) {
                    return Err(ApiError::BadRequest(format!(
                        "transition `{chosen}` is not a declared transition for gate `{gate_id}`"
                    )));
                }
                // P0 #4 & P1 #2: Enforce `allow_plan_edit`, validate `plan_yaml` syntax/DAG, AND
                // verify every `target_repos` entry belongs to the Run's Project BEFORE resolving
                // the gate so invalid edits NEVER leave a stranded resolved gate!
                if let Some(plan_val) = req.response.get("plan_yaml") {
                    if !allow_plan_edit {
                        return Err(ApiError::BadRequest(format!(
                            "gate `{gate_id}` does not allow plan edits (`allow_plan_edit=false`)"
                        )));
                    }
                    let plan_str = plan_val.as_str().ok_or_else(|| {
                        ApiError::BadRequest("`plan_yaml` must be a YAML string".into())
                    })?;
                    let parsed_plan = factory_engine::parse_and_validate_plan_yaml(plan_str)
                        .map_err(|e| ApiError::BadRequest(format!("invalid `plan_yaml`: {e}")))?;
                    let store = state
                        .store
                        .lock()
                        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                    let run = store
                        .list_runs()?
                        .into_iter()
                        .find(|r| r.id == run_id)
                        .ok_or_else(|| ApiError::NotFound(format!("run `{run_id}`")))?;
                    let req_row = store
                        .list_requirements()?
                        .into_iter()
                        .find(|rq| rq.id == run.requirement_id)
                        .ok_or_else(|| {
                            ApiError::NotFound(format!("requirement `{}`", run.requirement_id))
                        })?;
                    let project_repos: Vec<Repository> = store
                        .list_repositories()?
                        .into_iter()
                        .filter(|r| r.project_id == req_row.project_id)
                        .collect();
                    for ch in &parsed_plan.changes {
                        for target_ref in &ch.target_repos {
                            if !project_repos
                                .iter()
                                .any(|r| r.id == *target_ref || r.slug == *target_ref)
                            {
                                return Err(ApiError::BadRequest(format!(
                                    "plan change `{}` references unknown repository `{target_ref}` for project `{}`",
                                    ch.id, req_row.project_id
                                )));
                            }
                        }
                    }
                }
            }
            let run_lock = state.run_lock(&run_id)?;
            let _guard = run_lock.lock().await;

            let already_consumed_same = {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store.is_human_stage_decision_consumed_with_response(&gate_id, &req.response)?
            };
            if already_consumed_same {
                return Ok(Json(ResolveGateResponse {
                    ok: true,
                    gate_id,
                    delivered: true,
                }));
            }
            {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store.resolve_gate(&gate_id, &req.response, now_ms)?;
            }
            if !state.demo_mode {
                let _ = state
                    .engine
                    .advance_after_human_stage_decision(&state.store, &run_id, &gate_id)
                    .await?;
            }
        } else if !state.demo_mode {
            // P0 #3: Validate boolean `approved` AND acquire per-run lock BEFORE persisting!
            if req
                .response
                .get("approved")
                .and_then(|v| v.as_bool())
                .is_none()
            {
                return Err(ApiError::BadRequest(
                    "StageApproval gate response requires boolean `approved` field".into(),
                ));
            }
            let run_lock = state.run_lock(&run_id)?;
            let _guard = run_lock.lock().await;

            let already_consumed_same = {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store.is_stage_approval_consumed_with_response(&gate_id, &req.response)?
            };
            if already_consumed_same {
                return Ok(Json(ResolveGateResponse {
                    ok: true,
                    gate_id,
                    delivered: true,
                }));
            }

            {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store.resolve_gate(&gate_id, &req.response, now_ms)?;
            }

            let _ = state
                .engine
                .advance_after_stage_gate(&state.store, &run_id, &gate_id)
                .await?;
        } else {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            store.resolve_gate(&gate_id, &req.response, now_ms)?;
        }
    } else {
        {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            store.resolve_gate(&gate_id, &req.response, now_ms)?;
        }
        if !state.demo_mode {
            let res_path = state.gate_response_path(&attempt_id, &gate_id)?;
            let payload = serde_json::to_vec_pretty(&req.response)
                .map_err(|e| ApiError::Internal(e.to_string()))?;
            state
                .transport
                .write_file_atomic(&res_path, &payload)
                .await?;
        }
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.mark_gate_delivered(&gate_id, now_ms)?;
    }

    state.broadcast(DaemonSseEvent::GateResolved {
        run_id,
        gate_id: gate_id.clone(),
    });
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "gate_resolved".into(),
        ts_ms: now_ms,
    });

    Ok(Json(ResolveGateResponse {
        ok: true,
        gate_id,
        delivered: true,
    }))
}

// ---- M1a Project, Requirement DAG, Artifact & Memory Endpoints ----

async fn post_create_project(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateProjectRequest>,
) -> ApiResult<Json<CreateProjectResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Creating projects is disabled in --demo mode.".into(),
        ));
    }
    validate_safe_id(&req.slug, "slug")?;
    if req.name.trim().is_empty() || req.repositories.is_empty() {
        return Err(ApiError::BadRequest(
            "project name and at least one repository are required".into(),
        ));
    }
    // P1 #8: Reject duplicate repository slugs in the request up front!
    let mut seen_repo_slugs = std::collections::BTreeSet::new();
    for repo in &req.repositories {
        validate_safe_id(&repo.slug, "repository.slug")?;
        if !seen_repo_slugs.insert(repo.slug.as_str()) {
            return Err(ApiError::BadRequest(format!(
                "duplicate repository slug `{}` in request",
                repo.slug
            )));
        }
        if !StdPath::new(&repo.local_path).is_absolute() {
            return Err(ApiError::BadRequest(format!(
                "repository `{}` local_path must be an absolute path",
                repo.slug
            )));
        }
        if repo.default_branch.trim().is_empty() {
            return Err(ApiError::BadRequest(format!(
                "repository `{}` default_branch must not be empty",
                repo.slug
            )));
        }
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    let project_id = format!("proj-{}", Uuid::new_v4().simple());
    let memory_root = req
        .memory_root
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            state
                .work_root
                .join("memory")
                .to_string_lossy()
                .into_owned()
        });
    if !StdPath::new(&memory_root).is_absolute() {
        return Err(ApiError::BadRequest(
            "memory_root must be an absolute path".into(),
        ));
    }

    // P1: Acquire exclusive memory_sync_lock BEFORE validating/scanning the proposed memory_root
    // and retain it through project commit & FTS5 doc publication so a concurrent promotion
    // sharing the same memory root can never be overwritten by a stale scan!
    let _sync_write = state.memory_sync_lock.write().await;

    let project = Project {
        id: project_id.clone(),
        slug: req.slug.clone(),
        name: req.name.trim().to_string(),
        workflow_id: "default-sdlc-v1".into(),
        memory_root: memory_root.clone(),
        trust_project_pi: req.trust_project_pi,
        trust_project_workflows: false,
        strict_arch_blocking: req.strict_arch_blocking,
        created_at_ms: now_ms,
    };

    let mut repositories = Vec::with_capacity(req.repositories.len());
    for repo in req.repositories {
        repositories.push(Repository {
            id: format!("repo-{}", Uuid::new_v4().simple()),
            project_id: project_id.clone(),
            slug: repo.slug,
            local_path: repo.local_path,
            default_branch: repo.default_branch,
            arch_role: if repo.arch_role.trim().is_empty() {
                "workspace".into()
            } else {
                repo.arch_role.trim().to_string()
            },
            in_repo_memory_paths: repo.in_repo_memory_paths,
        });
    }

    let owner_hints = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let mut all_projects = store.list_projects()?;
        let mut all_repos = store.list_repositories()?;
        all_projects.push(project.clone());
        all_repos.extend(repositories.clone());
        AppState::collect_owner_hints_for_root(
            &all_projects,
            &all_repos,
            StdPath::new(&memory_root),
        )
    };

    // P1: Strictly open & validate `memory_root` (rejecting symlinks, regular files, ambiguous legacy
    // repo dirs, and unusable paths like `<regular-file>/memory`) BEFORE committing to SQLite!
    let mut scanned_docs =
        AppState::validate_and_scan_memory_root_strict(StdPath::new(&memory_root), &owner_hints)
            .map_err(|e| {
                ApiError::BadRequest(format!("invalid memory_root `{memory_root}`: {e}"))
            })?;

    // P1 #12: Validate & scan opt-in `in_repo_memory_paths` strictly from each repository's
    // configured `default_branch` Git tree BEFORE committing!
    for repo in &repositories {
        if repo.in_repo_memory_paths.is_empty() {
            continue;
        }
        let repo_docs = factory_memory::scan_in_repo_memory_paths_at_default_branch(
            StdPath::new(&repo.local_path),
            &repo.id,
            &repo.default_branch,
            &repo.in_repo_memory_paths,
        )
        .map_err(|e| {
            ApiError::BadRequest(format!(
                "invalid in_repo_memory_paths for repository `{}`: {e}",
                repo.slug
            ))
        })?;
        scanned_docs.extend(repo_docs);
    }

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.create_project_with_repositories(&project, &repositories)?;
        for doc in &scanned_docs {
            store.upsert_memory_doc(doc)?;
        }
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "project_created".into(),
        ts_ms: now_ms,
    });

    Ok(Json(CreateProjectResponse {
        project,
        repositories,
    }))
}

async fn post_start_requirement(
    State(state): State<Arc<AppState>>,
    Json(req): Json<StartRequirementRequest>,
) -> ApiResult<Json<StartRequirementResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Starting live 6-stage requirements is disabled in --demo mode.".into(),
        ));
    }

    let started = state
        .engine
        .start_requirement(
            &state.store,
            StartRequirementInput {
                project_id: req.project_id,
                title: req.title,
                description: req.description,
                target_repo_ids: req.target_repo_ids,
                workflow_yaml: req.workflow_yaml,
            },
        )
        .await?;

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "requirement_started".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });

    Ok(Json(StartRequirementResponse {
        requirement_id: started.requirement.id,
        run_id: started.run.id,
        attempt_id: started.initial_attempt.id,
        bundle_hash: started.bundle_hash,
        workspace: started.run.workspace,
    }))
}

async fn get_artifact_content(
    State(state): State<Arc<AppState>>,
    Path(artifact_id): Path<String>,
) -> ApiResult<Json<ArtifactContentResponse>> {
    validate_safe_id(&artifact_id, "artifact_id")?;
    let artifact = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .list_artifacts()?
            .into_iter()
            .find(|a| a.id == artifact_id)
            .ok_or_else(|| ApiError::NotFound(format!("artifact `{artifact_id}`")))?
    };

    if state.demo_mode {
        let content = demo_artifact_content(&artifact.id, &artifact.name);
        return Ok(Json(ArtifactContentResponse {
            artifact,
            content,
            truncated: false,
        }));
    }

    // P0 #3 & #5: Shared bounded, symlink-safe, SHA-256 verified artifact read helper!
    let (bytes, truncated) = state
        .read_verified_artifact(&artifact, MAX_ARTIFACT_READ_BYTES, false)
        .await
        .map_err(|err| match err {
            VerifiedArtifactError::UnsafePath(msg) => ApiError::BadRequest(msg),
            VerifiedArtifactError::NotFound(msg) => ApiError::NotFound(msg),
            VerifiedArtifactError::DigestMismatch { .. } => ApiError::Conflict(err.to_string()),
            VerifiedArtifactError::Truncated { .. } => ApiError::BadRequest(err.to_string()),
            VerifiedArtifactError::Transport(msg) => ApiError::BadRequest(msg),
        })?;

    let content = String::from_utf8_lossy(&bytes).into_owned();
    Ok(Json(ArtifactContentResponse {
        artifact,
        content,
        truncated,
    }))
}

async fn get_memory_search(
    State(state): State<Arc<AppState>>,
    Query(params): Query<MemorySearchQuery>,
) -> ApiResult<Json<MemorySearchResponse>> {
    let limit = params.limit.unwrap_or(20).clamp(1, 50);
    let trimmed = params.q.trim();
    let results = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        if trimmed.is_empty() {
            store.list_memory_docs()?.into_iter().take(limit).collect()
        } else {
            let safe_query = build_safe_fts_query(trimmed);
            if safe_query.is_empty() {
                Vec::new()
            } else {
                store.search_memory(&safe_query, limit)?
            }
        }
    };

    Ok(Json(MemorySearchResponse {
        query: trimmed.to_string(),
        results,
    }))
}

async fn post_accept_memory_proposal(
    State(state): State<Arc<AppState>>,
    Path(proposal_id): Path<String>,
) -> ApiResult<Json<MemoryProposalDecisionResponse>> {
    validate_safe_id(&proposal_id, "proposal_id")?;

    // P0 #4: Serialize concurrent Accept vs. Reject decisions on this proposal!
    let prop_lock = state.proposal_lock(&proposal_id)?;
    let _prop_guard = prop_lock.lock().await;

    let (proposal, project_memory_root, target_slug, scope_owner_id) = {
        let proposal = {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            let proposal = store
                .list_memory_proposals()?
                .into_iter()
                .find(|p| p.id == proposal_id)
                .ok_or_else(|| ApiError::NotFound(format!("memory_proposal `{proposal_id}`")))?;
            if proposal.status == MemoryProposalStatus::Rejected {
                return Err(ApiError::Conflict(format!(
                    "memory proposal `{proposal_id}` was already rejected"
                )));
            }
            proposal
        };
        let (mem_root, slug, owner_id) = state.resolve_memory_target_context(
            &proposal.run_id,
            proposal.target_layer,
            &proposal.scope_id,
            &proposal.target_path,
        )?;
        (proposal, mem_root, slug, owner_id)
    };

    let mut accepted = proposal.clone();
    accepted.status = MemoryProposalStatus::Accepted;

    // P1 #5: Coordinate against full memory synchronization via shared RwLock read guard!
    let _sync_read = state.memory_sync_lock.read().await;

    let updated_doc = if state.demo_mode {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let doc = MemoryDoc {
            id: format!("mem-demo-{}", accepted.id),
            layer: accepted.target_layer,
            source_kind: MemorySourceKind::FactoryRepo,
            scope_id: accepted.scope_id.clone(),
            rel_path: accepted.target_path.clone(),
            title: accepted.target_path.clone(),
            body: accepted.diff_markdown.clone(),
            content_sha256: factory_memory::sha256_hex(accepted.diff_markdown.as_bytes()),
            updated_at_ms: now_ms,
        };
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.accept_memory_proposal_and_upsert_doc(&proposal_id, &doc)?;
        Some(doc)
    } else {
        // P1 #4 & #5: Open & canonicalize MemoryRepository FIRST so target lock key AND
        // canonical root-scoped MemoryDoc ID are normalized across symlinks/aliases and
        // match `scan_memory_root_scoped` 1-for-1!
        let mem_repo = MemoryRepository::open(&project_memory_root)?;
        let canonical_root = mem_repo.root().to_path_buf();
        let target_key = canonical_memory_target_key(
            &canonical_root,
            proposal.target_layer,
            &target_slug,
            &proposal.target_path,
        );
        let target_lock = state.memory_target_lock(&target_key)?;
        let _target_guard = target_lock.lock().await;

        let mut doc = apply_memory_promotion(&mem_repo, &accepted, &target_slug)?;
        doc.scope_id = scope_owner_id.clone();
        doc.id =
            canonical_memory_doc_id(&canonical_root, &scope_owner_id, doc.layer, &doc.rel_path);
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.accept_memory_proposal_and_upsert_doc(&proposal_id, &doc)?;
        Some(doc)
    };

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "memory_proposal_accepted".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });

    Ok(Json(MemoryProposalDecisionResponse {
        ok: true,
        proposal_id,
        status: MemoryProposalStatus::Accepted,
        updated_doc,
    }))
}

async fn post_reject_memory_proposal(
    State(state): State<Arc<AppState>>,
    Path(proposal_id): Path<String>,
) -> ApiResult<Json<MemoryProposalDecisionResponse>> {
    validate_safe_id(&proposal_id, "proposal_id")?;
    let prop_lock = state.proposal_lock(&proposal_id)?;
    let _prop_guard = prop_lock.lock().await;

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.reject_memory_proposal_if_pending(&proposal_id)?;
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "memory_proposal_rejected".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });

    Ok(Json(MemoryProposalDecisionResponse {
        ok: true,
        proposal_id,
        status: MemoryProposalStatus::Rejected,
        updated_doc: None,
    }))
}

async fn get_workflows(State(state): State<Arc<AppState>>) -> Json<WorkflowCatalogResponse> {
    Json(WorkflowCatalogResponse {
        workflows: state.workflow_catalog(),
    })
}

fn is_valid_http_url(raw: &str) -> bool {
    if raw.len() > 400 || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let rest = if let Some(r) = raw.strip_prefix("https://") {
        r
    } else if let Some(r) = raw.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let port_opt = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some(end) = bracketed.find(']') else {
            return false;
        };
        let ipv6_host = &bracketed[..end];
        if ipv6_host.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        let after = &bracketed[end + 1..];
        if after.is_empty() {
            None
        } else if let Some(p) = after.strip_prefix(':') {
            Some(p)
        } else {
            return false;
        }
    } else {
        let (host, port) = if let Some((h, p)) = authority.rsplit_once(':') {
            (h, Some(p))
        } else {
            (authority, None)
        };
        if host.is_empty()
            || host.contains(':')
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
            || host.starts_with('.')
            || host.ends_with('.')
            || host.contains("..")
            || host
                .split('.')
                .any(|label| label.is_empty() || label.starts_with('-') || label.ends_with('-'))
        {
            return false;
        }
        port
    };
    if let Some(p) = port_opt
        && (p.is_empty()
            || !p.bytes().all(|b| b.is_ascii_digit())
            || p.parse::<u16>().ok().filter(|&n| n > 0).is_none())
    {
        return false;
    }
    true
}

fn validate_and_normalize_persona(mut persona: ResolvedPersona) -> ApiResult<ResolvedPersona> {
    persona.id = persona.id.trim().to_string();
    validate_safe_id(&persona.id, "persona.id")?;

    persona.name = persona.name.trim().to_string();
    if persona.name.is_empty() || persona.name.len() > 120 {
        return Err(ApiError::BadRequest(
            "persona.name must be 1..=120 non-empty characters".into(),
        ));
    }

    persona.role = persona.role.trim().to_string();
    if persona.role.is_empty() || persona.role.len() > 400 {
        return Err(ApiError::BadRequest(
            "persona.role must be 1..=400 non-empty characters".into(),
        ));
    }

    persona.system_instructions = persona.system_instructions.trim().to_string();
    if persona.system_instructions.len() > 16_000 {
        return Err(ApiError::BadRequest(
            "persona.system_instructions exceeds 16000 characters".into(),
        ));
    }

    if persona.models.is_empty() {
        return Err(ApiError::BadRequest(
            "persona.models must include at least one primary model".into(),
        ));
    }
    for (idx, model) in persona.models.iter_mut().enumerate() {
        model.provider = model.provider.trim().to_string();
        model.id = model.id.trim().to_string();
        if model.provider.is_empty()
            || model.provider.len() > 80
            || model
                .provider
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || c == '/')
        {
            return Err(ApiError::BadRequest(format!(
                "persona.models[{idx}].provider must be a non-empty identifier without whitespace or `/`"
            )));
        }
        if model.id.is_empty()
            || model.id.len() > 120
            || model
                .id
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(ApiError::BadRequest(format!(
                "persona.models[{idx}].id must be a non-empty identifier without whitespace"
            )));
        }
    }

    if persona.max_transient_errors_before_failover == 0
        || persona.max_transient_errors_before_failover > 20
    {
        return Err(ApiError::BadRequest(
            "persona.max_transient_errors_before_failover must be between 1 and 20".into(),
        ));
    }

    if let Some(cap) = persona.stage_budget_cap_usd
        && (!cap.is_finite() || cap < 0.0)
    {
        return Err(ApiError::BadRequest(
            "persona.stage_budget_cap_usd must be a finite non-negative number".into(),
        ));
    }

    let validate_token_list = |items: &mut Vec<String>,
                               field: &str,
                               forbid_paths: bool|
     -> ApiResult<()> {
        let mut normalized = Vec::with_capacity(items.len());
        for raw in items.iter() {
            let v = raw.trim();
            if v.is_empty() || v.len() > 120 || v.chars().any(|c| c.is_control()) {
                return Err(ApiError::BadRequest(format!(
                    "{field} entries must be 1..=120 non-control characters"
                )));
            }
            if forbid_paths
                && (v == "."
                    || v.contains('/')
                    || v.contains('\\')
                    || v.contains("..")
                    || v.contains(','))
            {
                return Err(ApiError::BadRequest(format!(
                    "{field} entry `{v}` must not be `.` or contain `,`, path separators, or `..`"
                )));
            }
            if !normalized.iter().any(|existing| existing == v) {
                normalized.push(v.to_string());
            }
        }
        *items = normalized;
        Ok(())
    };

    validate_token_list(&mut persona.skills, "persona.skills", true)?;
    validate_token_list(&mut persona.extensions, "persona.extensions", true)?;
    let mut seen_servers = std::collections::BTreeSet::new();
    for (idx, srv) in persona.mcp_allowlist.servers.iter_mut().enumerate() {
        srv.name = srv.name.trim().to_string();
        if srv.name.is_empty()
            || srv.name.len() > 80
            || srv
                .name
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(ApiError::BadRequest(format!(
                "persona.mcp_allowlist.servers[{idx}].name must be a non-empty identifier without whitespace"
            )));
        }
        if !seen_servers.insert(srv.name.clone()) {
            return Err(ApiError::BadRequest(format!(
                "duplicate MCP server name `{}` in persona.mcp_allowlist.servers",
                srv.name
            )));
        }
        srv.command = srv
            .command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        srv.url = srv
            .url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        match (&srv.command, &srv.url) {
            (None, None) => {
                return Err(ApiError::BadRequest(format!(
                    "MCP server `{}` must specify either `command` or `url`",
                    srv.name
                )));
            }
            (Some(_), Some(_)) => {
                return Err(ApiError::BadRequest(format!(
                    "MCP server `{}` cannot specify both `command` and `url`",
                    srv.name
                )));
            }
            (Some(cmd), None) => {
                if cmd.len() > 240 || cmd.chars().any(|c| c.is_control()) {
                    return Err(ApiError::BadRequest(format!(
                        "MCP server `{}` command is invalid",
                        srv.name
                    )));
                }
            }
            (None, Some(url)) => {
                if !is_valid_http_url(url) {
                    return Err(ApiError::BadRequest(format!(
                        "MCP server `{}` url must be a valid http:// or https:// URL with a host",
                        srv.name
                    )));
                }
                if !srv.args.is_empty() {
                    return Err(ApiError::BadRequest(format!(
                        "MCP server `{}` cannot include command `args` when using `url` transport",
                        srv.name
                    )));
                }
            }
        }
        for arg in &mut srv.args {
            if arg.len() > 400 || arg.chars().any(|c| c.is_control()) {
                return Err(ApiError::BadRequest(format!(
                    "MCP server `{}` contains an invalid arg",
                    srv.name
                )));
            }
        }
        validate_token_list(
            &mut srv.env_passthrough,
            &format!("persona.mcp_allowlist.servers[{idx}].env_passthrough"),
            false,
        )?;
        for env_name in &srv.env_passthrough {
            if !env_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Err(ApiError::BadRequest(format!(
                    "MCP server `{}` env_passthrough `{env_name}` must be an env var name (ASCII alphanumeric/_)",
                    srv.name
                )));
            }
        }
    }

    Ok(persona)
}

async fn post_create_persona(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<ResolvedPersona>, JsonRejection>,
) -> ApiResult<Json<PersonaActionResponse>> {
    let Json(payload) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let persona = validate_and_normalize_persona(payload)?;
    let inserted = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.insert_persona_if_absent(&persona)?
    };
    if !inserted {
        return Err(ApiError::Conflict(format!(
            "persona `{}` already exists",
            persona.id
        )));
    }
    if !state.demo_mode
        && let Some(cfg_dir) = state.active_config_dir()
        && let Err(err) = crate::config_dir::write_persona_file_atomic(&cfg_dir, &persona)
    {
        if let Ok(store) = state.store.lock() {
            let empty_protected = std::collections::BTreeSet::new();
            let _ = store.delete_persona_with_protected_ids(&persona.id, &empty_protected);
        }
        return Err(ApiError::Internal(format!(
            "failed to persist persona `{}` YAML to config directory: {err}",
            persona.id
        )));
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "persona_created".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(PersonaActionResponse { ok: true, persona }))
}

async fn put_update_persona(
    State(state): State<Arc<AppState>>,
    Path(persona_id): Path<String>,
    payload: Result<Json<ResolvedPersona>, JsonRejection>,
) -> ApiResult<Json<PersonaActionResponse>> {
    validate_safe_id(&persona_id, "persona_id")?;
    let Json(payload) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let persona = validate_and_normalize_persona(payload)?;
    if persona.id != persona_id {
        return Err(ApiError::BadRequest(format!(
            "path persona id `{persona_id}` does not match body id `{}`",
            persona.id
        )));
    }
    let (previous, updated) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let prev = store.get_persona(&persona_id)?;
        let ok = store.update_persona_if_exists(&persona)?;
        (prev, ok)
    };
    if !updated {
        return Err(ApiError::NotFound(format!("persona `{persona_id}`")));
    }
    if !state.demo_mode
        && let Some(cfg_dir) = state.active_config_dir()
        && let Err(err) = crate::config_dir::write_persona_file_atomic(&cfg_dir, &persona)
    {
        if let Some(prev) = previous
            && let Ok(store) = state.store.lock()
        {
            let _ = store.upsert_persona(&prev);
        }
        return Err(ApiError::Internal(format!(
            "failed to sync updated persona `{}` YAML to config directory: {err}",
            persona.id
        )));
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "persona_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(PersonaActionResponse { ok: true, persona }))
}

async fn delete_persona(
    State(state): State<Arc<AppState>>,
    Path(persona_id): Path<String>,
) -> ApiResult<Json<DeletePersonaResponse>> {
    validate_safe_id(&persona_id, "persona_id")?;
    let protected_ids = state.referenced_workflow_persona_ids();
    let outcome = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        match protected_ids {
            Some(ref ids) => store.delete_persona_with_protected_ids(&persona_id, ids)?,
            None => store.delete_persona_if_unreferenced(&persona_id)?,
        }
    };
    match outcome {
        PersonaDeleteOutcome::Deleted => {
            if !state.demo_mode
                && let Some(cfg_dir) = state.active_config_dir()
                && let Err(err) =
                    crate::config_dir::remove_persona_file_if_exists(&cfg_dir, &persona_id)
            {
                tracing::warn!(persona_id = %persona_id, error = %err, "failed to remove persona YAML from config dir");
            }
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: "persona_deleted".into(),
                ts_ms: chrono::Utc::now().timestamp_millis(),
            });
            Ok(Json(DeletePersonaResponse {
                ok: true,
                id: persona_id,
            }))
        }
        PersonaDeleteOutcome::NotFound => {
            Err(ApiError::NotFound(format!("persona `{persona_id}`")))
        }
        PersonaDeleteOutcome::BuiltInProtected => Err(ApiError::Conflict(format!(
            "persona `{persona_id}` is required by active workflows and cannot be deleted"
        ))),
        PersonaDeleteOutcome::InUse { attempt_count } => Err(ApiError::Conflict(format!(
            "persona `{persona_id}` is referenced by {attempt_count} stage attempt(s) and cannot be deleted"
        ))),
    }
}

async fn post_acknowledge_memory_awareness(
    State(state): State<Arc<AppState>>,
    Path(event_id): Path<String>,
) -> ApiResult<Json<MemoryAwarenessActionResponse>> {
    validate_safe_id(&event_id, "event_id")?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let event = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.acknowledge_memory_awareness_event(&event_id, now_ms)?;
        store
            .list_memory_awareness_events()?
            .into_iter()
            .find(|e| e.id == event_id)
            .ok_or_else(|| ApiError::NotFound(format!("memory_awareness_event `{event_id}`")))?
    };
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "memory_awareness_acknowledged".into(),
        ts_ms: now_ms,
    });
    Ok(Json(MemoryAwarenessActionResponse { ok: true, event }))
}

async fn post_revert_memory_awareness(
    State(state): State<Arc<AppState>>,
    Path(event_id): Path<String>,
) -> ApiResult<Json<MemoryAwarenessActionResponse>> {
    validate_safe_id(&event_id, "event_id")?;
    let event = if state.demo_mode {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.mark_awareness_demo_reverted(&event_id, now_ms)?
    } else {
        state.revert_awareness_event_durable(&event_id).await?
    };
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "memory_awareness_reverted".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(MemoryAwarenessActionResponse { ok: true, event }))
}

/// Build a literal, injection-safe FTS5 query quoting every Unicode alphanumeric token
/// so uppercase FTS5 keywords (`AND`, `OR`, `NOT`, `NEAR`) never trigger syntax errors (P1 #10).
fn build_safe_fts_query(raw: &str) -> String {
    raw.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|tok| !tok.is_empty())
        .take(8)
        .map(|tok| format!("\"{tok}\""))
        .collect::<Vec<_>>()
        .join(" ")
}

fn demo_artifact_content(artifact_id: &str, name: &str) -> String {
    match artifact_id {
        "art-atlas-arch" => serde_json::to_string_pretty(&ArchCheckReport {
            verdict: ArchCheckVerdict::Warn,
            violations: vec![ArchViolation {
                severity: ArchViolationSeverity::Advisory,
                origin: ArchViolationOrigin::LlmInferred,
                rule_ref: "projects/atlas-commerce/contracts.md#idempotency".into(),
                repo: "sdk".into(),
                file: "src/checkout-client.ts".into(),
                summary: "Retry helper reuses Idempotency-Key across 503 responses; consider documenting 24h TTL window in SDK README.".into(),
                suggested_fix: "Add a short TTL note under SDK retry examples or accept as-is.".into(),
            }],
        })
        .unwrap_or_default(),
        "art-atlas-docs" => {
            "# Living Documentation Diff\n\n- Updated `api/docs/checkout.md` with `Idempotency-Key` header specification.\n- Updated `sdk/readme.md` with automatic retry behavior.\n".into()
        }
        "art-gw-merge-verify" => {
            "# Merge Verifier Report (`ch-02-gateway-sdk`)\n\n- **Verdict:** `PASS` — zero semantic regressions vs `original.diff` + `parent-merge.diff`\n- **Verified Inputs (SHA-256 pinned):** `conflict-report.md`, `original.diff`, `parent-merge.diff`, `resolved.diff`\n- **Checks:** Preserved `IdempotencyKey` export, kept v2 retry jitter, and retained parent squash-merge error enum.\n".into()
        }
        "art-gw-web-review" => {
            "# Review Summary (`ch-03-gateway-web`)\n\n- Stacked cleanly on `factory/gw-ch02-sdk-d4e5f6` (PR #102).\n- Playwright checkout happy path and accessible fallback banner verified.\n- Cross-Architecture check: `PASS` (zero boundary violations).\n".into()
        }
        _ => format!("# Demo Artifact: {name}\n\nStatic preview content for `{artifact_id}`.\n"),
    }
}

// ---- Global Local Feedback Endpoints ----

async fn get_feedback(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<FeedbackItem>>> {
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    Ok(Json(store.list_feedback()?))
}

async fn post_feedback(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CreateFeedbackRequest>,
) -> ApiResult<Json<FeedbackItem>> {
    if req.title.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "feedback title must not be empty".into(),
        ));
    }
    let item = FeedbackItem {
        id: format!("fb-{}", &Uuid::new_v4().simple().to_string()[..8]),
        kind: req.kind,
        title: req.title.trim().to_string(),
        notes: req.notes.trim().to_string(),
        route: req.route,
        project_id: req.project_id,
        run_id: req.run_id,
        stage_id: req.stage_id,
        screenshot_path: req.screenshot_path,
        status: FeedbackStatus::New,
        created_at_ms: chrono::Utc::now().timestamp_millis(),
    };
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.insert_feedback(&item)?;
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "feedback_created".into(),
        ts_ms: item.created_at_ms,
    });
    Ok(Json(item))
}

async fn patch_feedback_status(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<UpdateFeedbackStatusRequest>,
) -> ApiResult<Json<UpdateFeedbackStatusResponse>> {
    validate_safe_id(&id, "feedback_id")?;
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.update_feedback_status(&id, req.status)?;
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "feedback_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(UpdateFeedbackStatusResponse { ok: true, id }))
}

async fn get_feedback_markdown(State(state): State<Arc<AppState>>) -> ApiResult<Response> {
    let md = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.export_feedback_markdown()?
    };
    Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8")], md).into_response())
}

fn find_attempt(state: &AppState, attempt_id: &str) -> ApiResult<StageAttempt> {
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    store
        .list_stage_attempts(None)?
        .into_iter()
        .find(|a| a.id == attempt_id)
        .ok_or_else(|| ApiError::NotFound(format!("stage attempt `{attempt_id}`")))
}

fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}
