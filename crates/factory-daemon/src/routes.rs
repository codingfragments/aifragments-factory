use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::header;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use factory_domain::*;
use factory_harness::HarnessAdapter;
use serde::{Deserialize, Serialize};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::state::{AppState, DaemonSseEvent, validate_safe_id};

pub fn api_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health", get(get_health))
        .route("/api/state", get(get_state))
        .route("/api/events", get(get_events_sse))
        .route("/api/runs/{run_id}/events", get(get_run_events))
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

#[derive(Debug, Serialize)]
struct HealthResponse {
    ok: bool,
    version: &'static str,
    demo_mode: bool,
    local_node: NodeHealth,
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
        state.transport.health_check().await?
    };

    Ok(Json(HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION"),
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
    let rx = state.events_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(evt) => serde_json::to_string(&evt)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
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

#[derive(Debug, Deserialize)]
struct LaunchStageRequest {
    project_name: Option<String>,
    repo_path: String,
    title: String,
    prompt: String,
    stage_id: Option<String>,
    persona_id: Option<String>,
    #[serde(default)]
    trust_project_pi: bool,
}

#[derive(Debug, Serialize)]
struct LaunchStageResponse {
    run_id: String,
    attempt_id: String,
    mux_handle: MuxHandle,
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

    let now_ms = chrono::Utc::now().timestamp_millis();
    let short_id = &Uuid::new_v4().simple().to_string()[..8];
    let project_slug = slugify(req.project_name.as_deref().unwrap_or("local-workspace"));
    let project_id = format!("proj-{project_slug}");
    let repo_slug = std::path::Path::new(&req.repo_path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(slugify)
        .unwrap_or_else(|| "repo".into());
    let repo_id = format!("repo-{project_slug}-{repo_slug}");
    let req_slug = format!("{}-{short_id}", slugify(&req.title));
    let req_id = format!("req-{short_id}");
    let run_id = format!("run-{short_id}");
    let stage_id = req
        .stage_id
        .as_deref()
        .map(slugify)
        .unwrap_or_else(|| "discover".into());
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
            personas
                .into_iter()
                .next()
                .ok_or_else(|| ApiError::Internal("no default persona configured".into()))?
        }
    };

    let stage_dir = state.stage_dir(&attempt_id)?;
    let bundle_dir = state.work_root.join("bundles").join("m0-default");

    let launch_cfg = StageLaunchConfig {
        stage_run_id: attempt_id.clone(),
        workspace: workspace.clone(),
        bundle_dir: bundle_dir.to_string_lossy().into_owned(),
        stage_dir: stage_dir.to_string_lossy().into_owned(),
        session_id: session_id.clone(),
        persona: persona.clone(),
        initial_prompt: req.prompt.clone(),
        budget_cap_usd: persona.stage_budget_cap_usd,
        trust_project_pi: req.trust_project_pi,
    };

    let prepared = state
        .harness
        .prepare_env(state.transport.as_ref(), &launch_cfg, "")
        .await?;

    let session_label = format!("factory-{short_id}");
    let window_label = format!("{stage_id}-1");
    let spawn_spec =
        state
            .harness
            .build_spawn_spec(&launch_cfg, &prepared, &session_label, &window_label)?;

    let rex_session_id = state
        .mux
        .ensure_session(&session_label, &workspace.active_cwd)
        .await?;
    let mux_handle = state.mux.spawn_block(&rex_session_id, spawn_spec).await?;

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.upsert_project(&Project {
            id: project_id.clone(),
            slug: project_slug.clone(),
            name: req.project_name.unwrap_or_else(|| project_slug.clone()),
            workflow_id: "default-sdlc-v1".into(),
            memory_root: state
                .work_root
                .join("memory")
                .to_string_lossy()
                .into_owned(),
            trust_project_pi: req.trust_project_pi,
            strict_arch_blocking: false,
            created_at_ms: now_ms,
        })?;
        store.upsert_repository(&Repository {
            id: repo_id.clone(),
            project_id: project_id.clone(),
            slug: repo_slug,
            local_path: req.repo_path,
            default_branch: "main".into(),
            arch_role: "workspace".into(),
        })?;
        store.upsert_requirement(&Requirement {
            id: req_id.clone(),
            project_id,
            slug: req_slug,
            title: req.title,
            description: req.prompt,
            target_repo_ids: vec![repo_id],
            status: RequirementStatus::Active,
            created_at_ms: now_ms,
        })?;
        store.upsert_run(&Run {
            id: run_id.clone(),
            requirement_id: req_id,
            workflow_id: "default-sdlc-v1".into(),
            workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
            status: RunStatus::Running,
            current_stage: stage_id.clone(),
            workspace,
            pr_set: vec![],
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })?;
        store.upsert_stage_attempt(&StageAttempt {
            id: attempt_id.clone(),
            run_id: run_id.clone(),
            stage_id,
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: Some("manual_m0_launch".into()),
            node_id: NodeId::local(),
            persona_id: persona.id,
            mux_handle: Some(mux_handle.clone()),
            last_event_offset: 0,
            status: StageAttemptStatus::Running,
            verdict: None,
            started_at_ms: now_ms,
            ended_at_ms: None,
        })?;
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "stage_launched".into(),
        ts_ms: now_ms,
    });

    Ok(Json(LaunchStageResponse {
        run_id,
        attempt_id,
        mux_handle,
    }))
}

#[derive(Debug, Deserialize)]
struct SteerStageRequest {
    mode: Option<String>, // "steer" (default) | "follow_up" | "abort"
    message: Option<String>,
}

#[derive(Debug, Serialize)]
struct CommandAck {
    ok: bool,
    seq: u64,
}

async fn post_steer_stage(
    State(state): State<Arc<AppState>>,
    Path(attempt_id): Path<String>,
    Json(req): Json<SteerStageRequest>,
) -> ApiResult<Json<CommandAck>> {
    validate_safe_id(&attempt_id, "attempt_id")?;
    let attempt = find_attempt(&state, &attempt_id)?;
    let mode = req.mode.as_deref().unwrap_or("steer");
    let command = match mode {
        "steer" => {
            let msg = req
                .message
                .filter(|m| !m.trim().is_empty())
                .ok_or_else(|| ApiError::BadRequest("message is required for steer".into()))?;
            HarnessCommand::Steer { message: msg }
        }
        "follow_up" => {
            let msg = req
                .message
                .filter(|m| !m.trim().is_empty())
                .ok_or_else(|| ApiError::BadRequest("message is required for follow_up".into()))?;
            HarnessCommand::FollowUp { message: msg }
        }
        "abort" => HarnessCommand::Abort {
            reason: req.message.unwrap_or_else(|| "operator_abort".into()),
        },
        other => {
            return Err(ApiError::BadRequest(format!(
                "unsupported steer mode `{other}`; expected steer, follow_up, or abort"
            )));
        }
    };

    if state.demo_mode {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: format!("demo_{mode}"),
            ts_ms: chrono::Utc::now().timestamp_millis(),
        });
        return Ok(Json(CommandAck { ok: true, seq: 1 }));
    }

    let handle = attempt
        .mux_handle
        .clone()
        .ok_or_else(|| ApiError::BadRequest("stage attempt has no active mux handle".into()))?;
    let stage_dir = state.stage_dir(&attempt_id)?;
    let seq = state.next_inbox_seq(&attempt_id, &stage_dir).await?;
    let envelope = HarnessCommandEnvelope {
        seq,
        cmd_id: Uuid::new_v4().to_string(),
        command,
    };

    state
        .harness
        .send_command(
            state.transport.as_ref(),
            state.mux.as_ref(),
            &handle,
            &stage_dir,
            &envelope,
        )
        .await?;

    Ok(Json(CommandAck { ok: true, seq }))
}

#[derive(Debug, Deserialize)]
struct HandbackRequest {
    note: Option<String>,
}

async fn post_handback_stage(
    State(state): State<Arc<AppState>>,
    Path(attempt_id): Path<String>,
    Json(req): Json<HandbackRequest>,
) -> ApiResult<Json<CommandAck>> {
    validate_safe_id(&attempt_id, "attempt_id")?;
    let mut attempt = find_attempt(&state, &attempt_id)?;

    if state.demo_mode {
        let now_ms = chrono::Utc::now().timestamp_millis();
        {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            attempt.status = StageAttemptStatus::Running;
            store.upsert_stage_attempt(&attempt)?;
            store.update_run_status(&attempt.run_id, RunStatus::Running, None, now_ms)?;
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
    let stage_dir = state.stage_dir(&attempt_id)?;
    let seq = state.next_inbox_seq(&attempt_id, &stage_dir).await?;
    let envelope = HarnessCommandEnvelope {
        seq,
        cmd_id: Uuid::new_v4().to_string(),
        command: HarnessCommand::ResumeTakeover { note: req.note },
    };

    state
        .harness
        .send_command(
            state.transport.as_ref(),
            state.mux.as_ref(),
            &handle,
            &stage_dir,
            &envelope,
        )
        .await?;

    Ok(Json(CommandAck { ok: true, seq }))
}

#[derive(Debug, Deserialize, Default)]
struct FocusRexRequest {
    client_id: Option<String>,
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

#[derive(Debug, Deserialize)]
struct ResolveGateRequest {
    response: serde_json::Value,
}

#[derive(Debug, Serialize)]
struct ResolveGateResponse {
    ok: bool,
    gate_id: String,
}

async fn post_resolve_gate(
    State(state): State<Arc<AppState>>,
    Path(gate_id): Path<String>,
    Json(req): Json<ResolveGateRequest>,
) -> ApiResult<Json<ResolveGateResponse>> {
    validate_safe_id(&gate_id, "gate_id")?;
    let now_ms = chrono::Utc::now().timestamp_millis();

    let (run_id, attempt_id, remaining_pending) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let gate = store
            .list_gates(false)?
            .into_iter()
            .find(|g| g.id == gate_id)
            .ok_or_else(|| ApiError::NotFound(format!("gate `{gate_id}`")))?;
        store.resolve_gate(&gate_id, &req.response, now_ms)?;

        let remaining = store
            .list_gates(true)?
            .into_iter()
            .filter(|g| g.run_id == gate.run_id)
            .count();
        if remaining == 0 {
            let maybe_attempt = store
                .list_stage_attempts(Some(&gate.run_id))?
                .into_iter()
                .find(|a| a.id == gate.attempt_id);
            if let Some(mut att) = maybe_attempt
                && att.status == StageAttemptStatus::WaitingForHuman
            {
                att.status = StageAttemptStatus::Running;
                store.upsert_stage_attempt(&att)?;
                store.update_run_status(&gate.run_id, RunStatus::Running, None, now_ms)?;
            }
        }
        (gate.run_id, gate.attempt_id, remaining)
    };

    // In live mode, atomically write `<stage_dir>/gates/<gate_id>.res.json` to unblock factory-bridge.ts
    // (also heals crash window if DB committed before file write on idempotent retry).
    if !state.demo_mode {
        let res_path = state.gate_response_path(&attempt_id, &gate_id)?;
        let payload = serde_json::to_vec_pretty(&req.response)
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        state
            .transport
            .write_file_atomic(&res_path, &payload)
            .await?;
    }

    let _ = remaining_pending;
    state.broadcast(DaemonSseEvent::GateResolved {
        run_id,
        gate_id: gate_id.clone(),
    });
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "gate_resolved".into(),
        ts_ms: now_ms,
    });

    Ok(Json(ResolveGateResponse { ok: true, gate_id }))
}

// ---- Global Local Feedback Endpoints ----

async fn get_feedback(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<FeedbackItem>>> {
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    Ok(Json(store.list_feedback()?))
}

#[derive(Debug, Deserialize)]
struct CreateFeedbackRequest {
    kind: FeedbackKind,
    title: String,
    #[serde(default)]
    notes: String,
    route: String,
    project_id: Option<String>,
    run_id: Option<String>,
    stage_id: Option<String>,
    screenshot_path: Option<String>,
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

#[derive(Debug, Deserialize)]
struct UpdateFeedbackStatusRequest {
    status: FeedbackStatus,
}

async fn patch_feedback_status(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<UpdateFeedbackStatusRequest>,
) -> ApiResult<Json<serde_json::Value>> {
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
    Ok(Json(serde_json::json!({ "ok": true, "id": id })))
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
