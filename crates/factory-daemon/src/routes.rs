use std::path::Path as StdPath;
use std::sync::Arc;

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, Extension, Path, Query, Request, State};
use axum::http::{Method, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use factory_domain::*;
use factory_engine::{BundleBuilder, FactoryEngine, StartRequirementInput};
use factory_harness::{GenericPtyHarnessAdapter, HarnessAdapter};
use factory_memory::{MemoryRepository, apply_memory_promotion};
use factory_mux::BlockStatus;
use factory_store::FactoryStore;
use factory_store::auth::{TokenScope, VerifiedToken};
use factory_store::{HarnessProfileDeleteOutcome, PersonaDeleteOutcome};
use serde::Deserialize;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::state::{
    AppState, VerifiedArtifactError, canonical_memory_doc_id, canonical_memory_target_key,
    is_attempt_completed_or_terminal, read_pi_bridge_takeover_state, validate_safe_id,
};

mod audit;
mod diagnostics;
pub(crate) use diagnostics::ensure_run_not_paused_for_takeover;
use diagnostics::*;

const MAX_ARTIFACT_READ_BYTES: usize = 256 * 1024;

pub fn api_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health", get(get_health))
        .route("/api/state", get(get_state))
        .route("/api/settings", get(get_settings))
        .route("/api/settings/default-harness", put(put_default_harness))
        .route("/api/workflows", get(get_workflows))
        .route("/api/personas", post(post_create_persona))
        .route(
            "/api/personas/{id}",
            put(put_update_persona).delete(delete_persona),
        )
        .route("/api/harness-types", get(get_harness_types))
        .route("/api/harness-types/{kind}", put(put_update_harness_type))
        .route(
            "/api/harnesses",
            get(get_harnesses).post(post_create_harness),
        )
        .route("/api/harnesses/import", post(post_import_harness))
        .route(
            "/api/harnesses/{id}",
            put(put_update_harness).delete(delete_harness),
        )
        .route(
            "/api/harnesses/{id}/export.yaml",
            get(get_export_harness_yaml),
        )
        .route("/api/harnesses/{id}/models", get(get_harness_models))
        .route(
            "/api/harnesses/{id}/refresh-catalog",
            post(post_refresh_harness_catalog),
        )
        .route(
            "/api/harnesses/{id}/copy-host-catalog",
            post(post_copy_host_catalog),
        )
        .route("/api/nodes/{id}/harnesses", put(put_node_harnesses))
        .route("/api/nodes/{id}/paths", put(put_node_paths))
        .route(
            "/api/node-groups",
            get(get_node_groups).post(post_create_node_group),
        )
        .route(
            "/api/node-groups/{id}",
            put(put_update_node_group).delete(delete_node_group),
        )
        .route(
            "/api/harness-rules",
            get(get_harness_rules).post(post_create_harness_rule),
        )
        .route(
            "/api/harness-rules/{id}",
            put(put_update_harness_rule).delete(delete_harness_rule),
        )
        .route("/api/projects/{id}/harness", put(put_project_harness))
        .route(
            "/api/projects/{id}/effective-delivery",
            get(get_project_effective_delivery),
        )
        .route("/api/projects/{id}/readme", get(get_project_readme))
        .route("/api/projects/{id}/test-this", post(post_project_test_this))
        .route(
            "/api/projects/{id}",
            put(put_update_project).delete(delete_project),
        )
        .route(
            "/api/projects/{project_id}/repositories/{repo_id}",
            put(put_update_repository_settings),
        )
        .route(
            "/api/harness-tests",
            get(get_harness_tests).post(post_start_harness_test),
        )
        .route(
            "/api/harness-tests/{id}/focus-rex",
            post(post_focus_harness_test_rex),
        )
        .route(
            "/api/harness-tests/{id}/handback",
            post(post_handback_harness_test),
        )
        .route("/api/harness-tests/{id}/stop", post(post_stop_harness_test))
        .route("/api/events", get(get_events_sse))
        .route("/api/runs/{run_id}/events", get(get_run_events))
        .route(
            "/api/runs/{run_id}/analyze-plan",
            post(post_analyze_run_plan),
        )
        .route(
            "/api/runs/{run_id}/concurrency-report",
            get(get_run_concurrency_report),
        )
        .route("/api/projects", post(post_create_project))
        .route("/api/plugins", post(post_create_plugin_profile))
        .route(
            "/api/plugins/{id}",
            put(put_update_plugin_profile).delete(delete_plugin_profile),
        )
        .route("/api/plugins/{id}/test", post(post_test_plugin))
        .route("/api/plugins/{id}/repos", get(get_plugin_repos))
        .route(
            "/api/requirements",
            get(get_requirements).post(post_create_requirement),
        )
        .route("/api/requirements/import", post(post_import_requirements))
        .route(
            "/api/requirements/sync-tracker",
            post(post_sync_tracker_requirements),
        )
        .route("/api/requirements/start", post(post_start_requirement))
        .route("/api/requirements/{id}", patch(patch_requirement))
        .route(
            "/api/requirements/{id}/start",
            post(post_start_queued_requirement),
        )
        .route(
            "/api/requirements/{id}/comment-pr-link",
            post(post_comment_tracker_pr_link),
        )
        .route(
            "/api/requirements/{id}/archive",
            post(post_archive_requirement),
        )
        .route(
            "/api/requirements/{id}/unarchive",
            post(post_unarchive_requirement),
        )
        .route(
            "/api/runs/{run_id}/comments",
            get(get_run_comments).post(post_run_comment),
        )
        .route("/api/runs/{run_id}", delete(delete_run))
        .route("/api/runs/{run_id}/abort", post(post_abort_run))
        .route("/api/runs/{run_id}/archive", post(post_archive_run))
        .route("/api/runs/{run_id}/diagnostics", get(get_run_diagnostics))
        .route("/api/runs/{run_id}/unblock", post(post_unblock_run))
        .route("/api/external-waits", get(get_external_waits))
        .route("/api/external-events", get(get_external_events))
        .route("/api/gates", get(get_gates))
        .route("/api/gates/{gate_id}", get(get_gate))
        .route(
            "/api/stages/{attempt_id}/artifacts",
            get(get_stage_artifacts),
        )
        .route(
            "/api/stages/{attempt_id}/artifacts/{name}/content",
            get(get_stage_artifact_content),
        )
        .route("/api/nodes/health", get(get_node_health))
        .route("/api/runs/{run_id}/intervene", post(post_intervene_run))
        .route("/api/runs/{run_id}/stack-next", post(post_stack_next_run))
        .route("/api/runs/{run_id}/auto-merge", put(put_run_auto_merge))
        .route("/api/runs/{run_id}/poll-pr", post(post_poll_run_prs))
        .route("/api/prs", get(get_prs))
        .route("/api/prs/poll", post(post_poll_prs))
        .route("/api/prs/{id}/poll", post(post_poll_single_pr))
        .route("/api/prs/{id}/hide", post(post_hide_pr))
        .route("/api/prs/{id}/merge", post(post_merge_pr))
        .route("/api/artifacts/{id}/content", get(get_artifact_content))
        .route("/api/memory/search", get(get_memory_search))
        .route("/api/memory/docs", post(post_upsert_memory_doc))
        .route("/api/memory/apply", post(post_apply_memory))
        .route("/api/memory/docs/{id}", delete(delete_memory_doc_route))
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
        .route(
            "/api/stages/{attempt_id}/session",
            get(get_stage_session_transcript),
        )
        .route("/api/stages/{attempt_id}/terminal", get(get_stage_terminal))
        .route("/api/stages/{attempt_id}/input", post(post_stage_input))
        .route("/api/gates/{gate_id}/resolve", post(post_resolve_gate))
        .route("/api/feedback", get(get_feedback).post(post_feedback))
        .route("/api/feedback/export.md", get(get_feedback_markdown))
        .route("/api/feedback/{id}", patch(patch_feedback_status))
        .route("/api/feedback/{id}/promote", post(post_promote_feedback))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            enforce_scoped_token_auth,
        ))
        .with_state(state)
}

/// Enforce scoped bearer-token authentication when an `Authorization` header is supplied (RFC-006 §2.3).
///
/// - Unauthenticated loopback requests remain frictionless for local Web/TUI/CLI.
/// - Whenever `Authorization` is present, the token is verified strictly against `auth.db` (fail-closed
///   401 on malformed/unknown/revoked tokens) and every route is gated by explicit scope checks:
///   - `GET`/`HEAD` on `/api/*` require `TokenScope::Read`.
///   - `POST /api/requirements`, `POST /api/requirements/import`, and `PATCH /api/requirements/{id}`
///     require `TokenScope::IntakeWrite`.
///   - Operational mutations require operator; all remaining writes require admin.
async fn enforce_scoped_token_auth(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> ApiResult<Response> {
    let rejection = match authenticate(&state, &req) {
        Err(err) => Some(err),
        Ok(None) => None,
        Ok(Some(token)) => {
            let denied = !allowed(&req, &token);
            req.extensions_mut().insert(token);
            denied.then(|| {
                ApiError::Forbidden(format!(
                    "token lacks permission for `{} {}`",
                    req.method(),
                    req.uri().path()
                ))
            })
        }
    };
    audit::dispatch(&state, req, next, rejection).await
}

fn authenticate(state: &AppState, req: &Request) -> ApiResult<Option<VerifiedToken>> {
    let Some(raw_auth) = req.headers().get(header::AUTHORIZATION) else {
        // P0 #1: Allow unauthenticated requests ONLY for verified loopback peers!
        let peer_addr = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| *addr);
        match peer_addr {
            Some(addr) if addr.ip().is_loopback() => return Ok(None),
            Some(addr) => {
                return Err(ApiError::Unauthorized(format!(
                    "non-loopback peer `{}` must authenticate with a scoped Bearer token",
                    addr.ip()
                )));
            }
            None => {
                if state.require_peer_connect_info.load(Ordering::SeqCst) {
                    return Err(ApiError::Unauthorized(
                        "peer socket address unavailable; refusing unauthenticated request".into(),
                    ));
                }
                return Ok(None);
            }
        }
    };
    let Ok(auth_str) = raw_auth.to_str() else {
        return Err(ApiError::Unauthorized(
            "invalid Authorization header encoding".into(),
        ));
    };
    let Some(bearer) = auth_str
        .strip_prefix("Bearer ")
        .or_else(|| auth_str.strip_prefix("bearer "))
    else {
        return Err(ApiError::Unauthorized(
            "Authorization header must use `Bearer <token>`".into(),
        ));
    };

    let guard = state
        .auth_store
        .lock()
        .map_err(|_| ApiError::Internal("auth_store mutex poisoned".into()))?;
    let auth = guard.as_ref().ok_or_else(|| {
        ApiError::Unauthorized("bearer token authentication is not enabled in this mode".into())
    })?;
    auth.verify_bearer_token(bearer)
        .map_err(|e| ApiError::Internal(format!("auth token verification failed: {e}")))?
        .map(Some)
        .ok_or_else(|| ApiError::Unauthorized("invalid or revoked bearer token".into()))
}

fn allowed(req: &Request, token: &VerifiedToken) -> bool {
    let route = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map_or("", |p| p.as_str());
    let scope = match (req.method(), route) {
        (&Method::GET | &Method::HEAD, _) => TokenScope::ReadOnly,
        (&Method::POST, "/api/requirements" | "/api/requirements/import")
        | (&Method::PATCH, "/api/requirements/{id}") => TokenScope::Intake,
        (
            &Method::POST,
            "/api/requirements/start"
            | "/api/requirements/{id}/start"
            | "/api/requirements/{id}/archive",
        ) => TokenScope::Operator,
        (_, path)
            if ["/api/runs/", "/api/stages/", "/api/gates/", "/api/prs/"]
                .iter()
                .any(|prefix| path.starts_with(prefix)) =>
        {
            TokenScope::Operator
        }
        _ => TokenScope::Admin,
    };
    token.has_scope(scope)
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
        config_dir: if state.demo_mode {
            None
        } else {
            state.live_data_root().map(|p| p.display().to_string())
        },
    }))
}

async fn get_state(State(state): State<Arc<AppState>>) -> ApiResult<Json<FactorySnapshot>> {
    let mut snapshot = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.load_snapshot(state.demo_mode)?
    };
    snapshot.default_work_root = state.work_root.to_string_lossy().into_owned();
    if !state.demo_mode {
        let (ext_plugins, plugin_profiles) = state.all_plugin_snapshots();
        for ext_plugin in ext_plugins {
            if let Some(existing) = snapshot.plugins.iter_mut().find(|p| p.id == ext_plugin.id) {
                *existing = ext_plugin;
            } else {
                snapshot.plugins.push(ext_plugin);
            }
        }
        snapshot.plugin_profiles = plugin_profiles;
    }
    Ok(Json(snapshot))
}

fn is_exact_application_json_content_type(raw: &str) -> bool {
    let media_type = raw.split(';').next().unwrap_or("").trim();
    media_type.eq_ignore_ascii_case("application/json")
}

fn is_trusted_loopback_origin(origin: &str) -> bool {
    // Strictly parse an RFC 6454 origin: `<http|https>://<host>[:<port>]` with ZERO path, query,
    // fragment, userinfo, or whitespace!
    if origin.is_empty()
        || origin != origin.trim()
        || origin.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    if rest.is_empty() || rest.contains(['/', '?', '#', '@']) {
        return false;
    }
    let (host_ok, port_opt) = if let Some(after_lbrack) = rest.strip_prefix('[') {
        let Some((ipv6, tail)) = after_lbrack.split_once(']') else {
            return false;
        };
        let port_opt = if tail.is_empty() {
            None
        } else if let Some(port_str) = tail.strip_prefix(':') {
            Some(port_str)
        } else {
            return false;
        };
        // Bracketed IPv6 literal strictly accepts `[::1]` only (rejects `[localhost]` / `[127.0.0.1]`)!
        (ipv6 == "::1", port_opt)
    } else if let Some((h, port_str)) = rest.split_once(':') {
        (matches!(h, "127.0.0.1" | "localhost"), Some(port_str))
    } else {
        (matches!(rest, "127.0.0.1" | "localhost"), None)
    };
    if !host_ok {
        return false;
    }
    if let Some(p) = port_opt
        && (p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) || p.parse::<u16>().is_err())
    {
        return false;
    }
    true
}

fn verify_plugin_csrf_headers(
    headers: &axum::http::HeaderMap,
    require_json_content_type: bool,
) -> ApiResult<()> {
    if require_json_content_type {
        let content_type_hdr = headers
            .get(axum::http::header::CONTENT_TYPE)
            .ok_or_else(|| {
                ApiError::BadRequest(
                    "plugin management endpoint requires `Content-Type: application/json`".into(),
                )
            })?;
        let content_type = content_type_hdr
            .to_str()
            .map_err(|_| ApiError::BadRequest("invalid non-ASCII Content-Type header".into()))?;
        if !is_exact_application_json_content_type(content_type) {
            return Err(ApiError::BadRequest(
                "plugin management endpoint requires exact `Content-Type: application/json`".into(),
            ));
        }
    }
    if let Some(origin_hdr) = headers.get(axum::http::header::ORIGIN) {
        let origin = origin_hdr.to_str().map_err(|_| {
            ApiError::Forbidden("malformed undecodable Origin header rejected".into())
        })?;
        if !is_trusted_loopback_origin(origin) {
            return Err(ApiError::Forbidden(format!(
                "untrusted Origin `{origin}` rejected for plugin operation"
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
struct PluginReposQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

async fn get_plugin_repos(
    State(state): State<Arc<AppState>>,
    Path(plugin_id): Path<String>,
    Query(query): Query<PluginReposQuery>,
) -> ApiResult<Json<PluginReposListResponse>> {
    validate_safe_id(&plugin_id, "plugin_id")?;
    let limit = query.limit.unwrap_or(25).clamp(1, 50);
    if state.demo_mode {
        let needle = query.q.as_deref().unwrap_or("").trim().to_ascii_lowercase();
        let demo_repos = vec![
            RemoteRepoCandidate {
                full_name: "acme-org/core-service".into(),
                slug: "core-service".into(),
                default_branch: "main".into(),
                clone_url: Some("https://git.example.org/acme-org/core-service.git".into()),
                ssh_url: Some("git@git.example.org:acme-org/core-service.git".into()),
                private: false,
                description: Some("Core backend service repository".into()),
            },
            RemoteRepoCandidate {
                full_name: "acme-org/web-client".into(),
                slug: "web-client".into(),
                default_branch: "main".into(),
                clone_url: Some("https://git.example.org/acme-org/web-client.git".into()),
                ssh_url: Some("git@git.example.org:acme-org/web-client.git".into()),
                private: true,
                description: Some("Frontend application repository".into()),
            },
        ]
        .into_iter()
        .filter(|r| {
            needle.is_empty()
                || r.full_name.to_ascii_lowercase().contains(&needle)
                || r.description
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .contains(&needle)
        })
        .take(limit as usize)
        .collect();
        return Ok(Json(PluginReposListResponse {
            plugin_id,
            supported: true,
            repos: demo_repos,
            message: Some("Demo fixture repositories".into()),
        }));
    }
    let resp = state
        .list_repos_for_plugin(&plugin_id, query.q.as_deref(), limit)
        .await?;
    Ok(Json(resp))
}

async fn post_test_plugin(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(plugin_id): Path<String>,
) -> ApiResult<Json<PluginHealthTestResponse>> {
    verify_plugin_csrf_headers(&headers, true)?;
    validate_safe_id(&plugin_id, "plugin_id")?;
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "live plugin health checks are disabled in daemon demo mode".into(),
        ));
    }
    let resp = state.test_any_plugin(&plugin_id).await?;
    Ok(Json(resp))
}

fn build_plugin_config_from_upsert_req(
    req: UpsertPluginProfileRequest,
    existing_env: Option<&std::collections::BTreeMap<String, String>>,
) -> ApiResult<PluginProfileConfig> {
    let mut env_map = std::collections::BTreeMap::new();
    for entry in req.env {
        let key = entry.key.trim().to_string();
        if key.is_empty() {
            continue;
        }
        if entry.keep_existing {
            let prev = existing_env.and_then(|m| m.get(&key)).ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "env `{key}` requested `keep_existing`, but no prior value exists on disk"
                ))
            })?;
            env_map.insert(key, prev.clone());
        } else if let Some(val) = entry.value {
            env_map.insert(key, val);
        } else {
            return Err(ApiError::BadRequest(format!(
                "env `{key}` must provide either `value` or `keep_existing: true`"
            )));
        }
    }

    let cfg = PluginProfileConfig {
        id: req.id,
        name: req
            .name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        kind: req.kind,
        program: req.program.trim().to_string(),
        args: req.args,
        enabled: req.enabled,
        match_repos: req
            .match_repos
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        env: env_map,
        timeout_ms: req.timeout_ms,
        default: req.default,
    };
    validate_plugin_profile_config(&cfg).map_err(ApiError::BadRequest)?;
    Ok(cfg)
}

fn check_plugin_unbound_in_store(state: &AppState, plugin_id: &str) -> ApiResult<()> {
    let bound_refs: Vec<String> = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let mut refs = Vec::new();
        for p in store.list_projects()? {
            if p.pr_plugin_id.as_deref() == Some(plugin_id) {
                refs.push(format!("project `{}`", p.slug));
            }
        }
        for r in store.list_repositories()? {
            if r.pr_plugin_id.as_deref() == Some(plugin_id) {
                refs.push(format!("repository `{}`", r.slug));
            }
        }
        refs
    };
    if !bound_refs.is_empty() {
        return Err(ApiError::Conflict(format!(
            "cannot remove or change kind of PR plugin profile `{plugin_id}` while bound by {} — clear those bindings in Project Settings first",
            bound_refs.join(", ")
        )));
    }
    Ok(())
}

/// Apply pre-serialized plugin YAML writes atomically through ONE pinned `PinnedPluginsDir`
/// descriptor with verbatim raw-byte rollback and fail-closed rollback error reporting (Phase D6 P1 #3 & #4)!
#[allow(clippy::too_many_arguments)]
fn apply_plugin_yaml_writes_with_rollback(
    state: &AppState,
    cfg_dir: &std::path::Path,
    pinned_dir: &crate::config_dir::PinnedPluginsDir,
    cleared_defaults: Vec<(String, Vec<u8>, Vec<u8>)>,
    target_filename: &str,
    target_old_raw_bytes: Option<Vec<u8>>,
    target_new_bytes: Vec<u8>,
    create_exclusive: bool,
    target_id: &str,
) -> ApiResult<()> {
    let mut written_defaults: Vec<(String, Vec<u8>)> = Vec::new();

    let rollback = |written_defs: &[(String, Vec<u8>)],
                    wrote_target: bool,
                    tgt_old: Option<&[u8]>|
     -> Vec<String> {
        let mut rb_errors = Vec::new();
        if wrote_target {
            let res = if let Some(old_b) = tgt_old {
                pinned_dir.write_file_atomic_0600(target_filename, old_b, false)
            } else {
                pinned_dir.remove_file(target_filename)
            };
            if let Err(e) = res {
                rb_errors.push(format!("restore `{target_filename}`: {e}"));
            }
        }
        for (fname, old_b) in written_defs.iter().rev() {
            if let Err(e) = pinned_dir.write_file_atomic_0600(fname, old_b, false) {
                rb_errors.push(format!("restore `{fname}`: {e}"));
            }
        }
        if let Err(e) = state.load_declarative_plugins_from_pinned_dir(cfg_dir, pinned_dir) {
            rb_errors.push(format!("reload registry: {e:?}"));
        }
        rb_errors
    };

    for (fname, old_raw_b, new_b) in cleared_defaults {
        if let Err(err) = pinned_dir.write_file_atomic_0600(&fname, &new_b, false) {
            let rb_errs = rollback(&written_defaults, false, target_old_raw_bytes.as_deref());
            return Err(if rb_errs.is_empty() {
                ApiError::Internal(err)
            } else {
                ApiError::Internal(format!(
                    "{err}; rollback also failed: {}",
                    rb_errs.join("; ")
                ))
            });
        }
        written_defaults.push((fname, old_raw_b));
    }

    if let Err(err) =
        pinned_dir.write_file_atomic_0600(target_filename, &target_new_bytes, create_exclusive)
    {
        let rb_errs = rollback(&written_defaults, false, target_old_raw_bytes.as_deref());
        if !rb_errs.is_empty() {
            return Err(ApiError::Internal(format!(
                "{err}; rollback also failed: {}",
                rb_errs.join("; ")
            )));
        }
        let is_conflict = err.contains("already exists");
        return Err(if is_conflict {
            ApiError::Conflict(err)
        } else {
            ApiError::Internal(err)
        });
    }

    state.invalidate_plugin_env_cache(target_id);
    if let Err(err) = state.load_declarative_plugins_from_pinned_dir(cfg_dir, pinned_dir) {
        let rb_errs = rollback(&written_defaults, true, target_old_raw_bytes.as_deref());
        return Err(if rb_errs.is_empty() {
            err
        } else {
            ApiError::Internal(format!(
                "{err:?}; rollback also failed: {}",
                rb_errs.join("; ")
            ))
        });
    }
    Ok(())
}

async fn post_create_plugin_profile(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    payload: Result<Json<UpsertPluginProfileRequest>, JsonRejection>,
) -> ApiResult<Json<PluginProfileActionResponse>> {
    verify_plugin_csrf_headers(&headers, true)?;
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "creating declarative plugin profiles is disabled in daemon demo mode".into(),
        ));
    }
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let cfg = build_plugin_config_from_upsert_req(req, None)?;
    // Serialize & enforce 64 KiB cap BEFORE touching the filesystem!
    let target_new_bytes = crate::config_dir::serialize_plugin_profile_yaml_bounded(&cfg)
        .map_err(ApiError::BadRequest)?;
    let cfg_dir = state.live_data_root().ok_or_else(|| {
        ApiError::Conflict(
            "daemon has no live config directory configured to store plugins/*.yaml".into(),
        )
    })?;

    let _crud_guard = state
        .plugin_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("plugin_crud_lock poisoned".into()))?;
    if state
        .all_plugin_profile_summaries()
        .iter()
        .any(|p| p.id == cfg.id)
    {
        return Err(ApiError::Conflict(format!(
            "plugin profile `{}` already exists",
            cfg.id
        )));
    }
    if cfg.kind == PluginKind::Tracker && state.is_immutable_tracker_id(&cfg.id) {
        return Err(ApiError::Conflict(format!(
            "tracker plugin id `{}` conflicts with an existing host-discovered or built-in tracker plugin — choose a distinct profile id",
            cfg.id
        )));
    }
    // Pin `<config_dir>/plugins/` ONCE and retain it across load -> write -> rollback!
    let pinned_dir = crate::config_dir::PinnedPluginsDir::open_or_create(&cfg_dir)
        .map_err(ApiError::Internal)?;
    let existing_disk = pinned_dir.load_profiles().map_err(ApiError::Internal)?;
    if existing_disk.iter().any(|f| f.config.id == cfg.id) {
        return Err(ApiError::Conflict(format!(
            "plugin profile `{}` already exists on disk",
            cfg.id
        )));
    }
    let target_filename = format!("{}.yaml", cfg.id);
    if let Some(owner) = existing_disk
        .iter()
        .find(|f| f.filename.eq_ignore_ascii_case(&target_filename))
    {
        return Err(ApiError::Conflict(format!(
            "filename `{target_filename}` is already occupied by plugin profile `{}` — choose a different profile id",
            owner.config.id
        )));
    }

    let mut cleared_defaults = Vec::new();
    if cfg.enabled && cfg.default {
        for other in &existing_disk {
            if other.config.kind == cfg.kind && other.config.default {
                let mut cleared = other.config.clone();
                cleared.default = false;
                let new_bytes = crate::config_dir::serialize_plugin_profile_yaml_bounded(&cleared)
                    .map_err(ApiError::Internal)?;
                cleared_defaults.push((other.filename.clone(), other.raw_bytes.clone(), new_bytes));
            }
        }
    }

    apply_plugin_yaml_writes_with_rollback(
        &state,
        &cfg_dir,
        &pinned_dir,
        cleared_defaults,
        &target_filename,
        None,
        target_new_bytes,
        true,
        &cfg.id,
    )?;

    let summary = state
        .all_plugin_profile_summaries()
        .into_iter()
        .find(|p| p.id == cfg.id)
        .ok_or_else(|| {
            ApiError::Internal("newly saved plugin profile missing after reload".into())
        })?;
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "plugin_profile_created".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(PluginProfileActionResponse {
        ok: true,
        profile: summary,
    }))
}

async fn put_update_plugin_profile(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(plugin_id): Path<String>,
    payload: Result<Json<UpsertPluginProfileRequest>, JsonRejection>,
) -> ApiResult<Json<PluginProfileActionResponse>> {
    verify_plugin_csrf_headers(&headers, true)?;
    validate_safe_id(&plugin_id, "plugin_id")?;
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "updating declarative plugin profiles is disabled in daemon demo mode".into(),
        ));
    }
    let Json(mut req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    if !req.id.is_empty() && req.id != plugin_id {
        return Err(ApiError::BadRequest(format!(
            "body id `{}` must match path id `{plugin_id}`",
            req.id
        )));
    }
    req.id = plugin_id.clone();

    let cfg_dir = state.live_data_root().ok_or_else(|| {
        ApiError::Conflict(
            "daemon has no live config directory configured to store plugins/*.yaml".into(),
        )
    })?;

    let _crud_guard = state
        .plugin_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("plugin_crud_lock poisoned".into()))?;

    if let Some(loaded) = state
        .all_plugin_profile_summaries()
        .into_iter()
        .find(|p| p.id == plugin_id)
        && loaded.source != PluginProfileSource::ConfigDir
    {
        return Err(ApiError::Conflict(format!(
            "plugin profile `{plugin_id}` comes from {:?} and cannot be edited via YAML CRUD",
            loaded.source
        )));
    }

    let pinned_dir = crate::config_dir::PinnedPluginsDir::open_existing(&cfg_dir)
        .map_err(ApiError::Internal)?
        .ok_or_else(|| ApiError::NotFound(format!("declarative plugin profile `{plugin_id}`")))?;
    let existing_disk = pinned_dir.load_profiles().map_err(ApiError::Internal)?;
    let existing_file = existing_disk
        .iter()
        .find(|f| f.config.id == plugin_id)
        .ok_or_else(|| ApiError::NotFound(format!("declarative plugin profile `{plugin_id}`")))?;

    let cfg = build_plugin_config_from_upsert_req(req, Some(&existing_file.config.env))?;
    if existing_file.config.kind == PluginKind::PrSensor && cfg.kind != PluginKind::PrSensor {
        check_plugin_unbound_in_store(&state, &plugin_id)?;
    }
    if cfg.kind == PluginKind::Tracker && state.is_immutable_tracker_id(&cfg.id) {
        return Err(ApiError::Conflict(format!(
            "tracker plugin id `{}` conflicts with an immutable host-discovered tracker plugin",
            cfg.id
        )));
    }

    let target_new_bytes = crate::config_dir::serialize_plugin_profile_yaml_bounded(&cfg)
        .map_err(ApiError::BadRequest)?;

    let mut cleared_defaults = Vec::new();
    if cfg.enabled && cfg.default {
        for other in &existing_disk {
            if other.config.id != cfg.id && other.config.kind == cfg.kind && other.config.default {
                let mut cleared = other.config.clone();
                cleared.default = false;
                let new_bytes = crate::config_dir::serialize_plugin_profile_yaml_bounded(&cleared)
                    .map_err(ApiError::Internal)?;
                cleared_defaults.push((other.filename.clone(), other.raw_bytes.clone(), new_bytes));
            }
        }
    }

    apply_plugin_yaml_writes_with_rollback(
        &state,
        &cfg_dir,
        &pinned_dir,
        cleared_defaults,
        &existing_file.filename,
        Some(existing_file.raw_bytes.clone()),
        target_new_bytes,
        false,
        &cfg.id,
    )?;

    let summary = state
        .all_plugin_profile_summaries()
        .into_iter()
        .find(|p| p.id == cfg.id)
        .ok_or_else(|| ApiError::Internal("updated plugin profile missing after reload".into()))?;
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "plugin_profile_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(PluginProfileActionResponse {
        ok: true,
        profile: summary,
    }))
}

async fn delete_plugin_profile(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Path(plugin_id): Path<String>,
) -> ApiResult<Json<DeletePluginProfileResponse>> {
    verify_plugin_csrf_headers(&headers, false)?;
    validate_safe_id(&plugin_id, "plugin_id")?;
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "deleting declarative plugin profiles is disabled in daemon demo mode".into(),
        ));
    }
    let cfg_dir = state.live_data_root().ok_or_else(|| {
        ApiError::Conflict(
            "daemon has no live config directory configured to manage plugins/*.yaml".into(),
        )
    })?;

    let _crud_guard = state
        .plugin_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("plugin_crud_lock poisoned".into()))?;

    if let Some(loaded) = state
        .all_plugin_profile_summaries()
        .into_iter()
        .find(|p| p.id == plugin_id)
        && loaded.source != PluginProfileSource::ConfigDir
    {
        return Err(ApiError::Conflict(format!(
            "plugin profile `{plugin_id}` comes from {:?} and cannot be deleted via UI",
            loaded.source
        )));
    }

    check_plugin_unbound_in_store(&state, &plugin_id)?;

    let pinned_dir = crate::config_dir::PinnedPluginsDir::open_existing(&cfg_dir)
        .map_err(ApiError::Internal)?
        .ok_or_else(|| ApiError::NotFound(format!("declarative plugin profile `{plugin_id}`")))?;
    let existing_disk = pinned_dir.load_profiles().map_err(ApiError::Internal)?;
    let target_file = existing_disk
        .iter()
        .find(|f| f.config.id == plugin_id)
        .ok_or_else(|| ApiError::NotFound(format!("declarative plugin profile `{plugin_id}`")))?;

    pinned_dir
        .remove_file(&target_file.filename)
        .map_err(ApiError::Internal)?;
    state.invalidate_plugin_env_cache(&plugin_id);
    if let Err(err) = state.load_declarative_plugins_from_pinned_dir(&cfg_dir, &pinned_dir) {
        let rb_res =
            pinned_dir.write_file_atomic_0600(&target_file.filename, &target_file.raw_bytes, false);
        let reload_res = state.load_declarative_plugins_from_pinned_dir(&cfg_dir, &pinned_dir);
        let mut rb_errs = Vec::new();
        if let Err(e) = rb_res {
            rb_errs.push(format!("restore `{}`: {e}", target_file.filename));
        }
        if let Err(e) = reload_res {
            rb_errs.push(format!("reload registry: {e:?}"));
        }
        return Err(if rb_errs.is_empty() {
            err
        } else {
            ApiError::Internal(format!(
                "{err:?}; delete rollback also failed: {}",
                rb_errs.join("; ")
            ))
        });
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "plugin_profile_deleted".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(DeletePluginProfileResponse {
        ok: true,
        deleted_id: plugin_id,
    }))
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
    let detected_default_branch = detect_local_git_default_branch(StdPath::new(&req.repo_path))
        .await?
        .unwrap_or_else(|| "main".into());
    let detected_default_branch = validate_local_git_default_branch(
        &repo_slug,
        StdPath::new(&req.repo_path),
        &detected_default_branch,
    )
    .await?;
    let req_slug = format!("{}-{short_id}", slugify(&req.title));
    let req_id = format!("req-{short_id}");
    let run_id = format!("run-{short_id}");
    let attempt_id = format!("att-{short_id}-1");
    let session_id = format!("pi-{short_id}");

    let effective_manual_work_root: std::path::PathBuf = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let default_wr = state.work_root.to_string_lossy().into_owned();
        let maybe_local = store
            .list_nodes()?
            .into_iter()
            .find(|n| n.id == NodeId::local());
        let groups = store.list_node_groups()?;
        let eff_str = match maybe_local {
            Some(ref n) => resolve_effective_node_paths(n, &groups, &default_wr)
                .map(|e| e.work_root)
                .unwrap_or(default_wr),
            None => default_wr,
        };
        if let Some(rest) = eff_str.trim().strip_prefix("~/")
            && let Some(home) = std::env::var_os("HOME")
        {
            std::path::PathBuf::from(home).join(rest)
        } else {
            std::path::PathBuf::from(eff_str)
        }
    };
    let workspace = RequirementWorkspace::new(
        effective_manual_work_root
            .join("workspaces")
            .join(&project_slug)
            .join(&req_id)
            .to_string_lossy(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: repo_slug.clone(),
            path: req.repo_path.clone(),
            branch: "HEAD".into(),
            base_ref: detected_default_branch.clone(),
        }],
    )
    .map_err(|e| ApiError::BadRequest(e.to_string()))?;

    let (persona, effective_persona, resolved_harness_profile, resolved_harness_type_cfg) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let personas = store.list_personas()?;
        let persona = if let Some(pid) = &req.persona_id {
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
        };
        // P0 #1: Resolve target HarnessProfile BEFORE persisting launch intent or admitting a
        // capacity slot so incompatible Node/Harness rejections never leak reservations or orphans!
        let profiles = store.list_harness_profiles()?;
        let existing_project_harness = store
            .list_projects()?
            .into_iter()
            .find(|p| p.slug == project_slug)
            .and_then(|p| p.default_harness_id);
        let local_node = store
            .list_nodes()?
            .into_iter()
            .find(|n| n.id == *state.transport.node_id());
        let global_default = store.get_global_default_harness()?;
        let mut resolved = factory_engine::orchestrator::resolve_target_harness_for_stage(
            None,
            None,
            None,
            existing_project_harness.as_deref(),
            &global_default,
            local_node.as_ref(),
            &profiles,
        )?;
        if resolved.agent_dir_mode == HarnessAgentDirMode::FactoryManaged {
            let base_dir = harness_config_base_dir(&state);
            let managed_dir = factory_harness::resolve_profile_agent_dir(&resolved, &base_dir);
            resolved.managed_agent_dir = Some(managed_dir.to_string_lossy().into_owned());
        }
        let type_cfg = store.get_harness_type(resolved.kind)?;
        let mut eff = persona.clone();
        eff.models = resolved.effective_models_for_persona(&persona).to_vec();
        if resolved.kind != HarnessKind::Pi {
            return Err(ApiError::BadRequest(format!(
                "harness profile `{}` uses kind `{:?}` which is not yet executable by PiHarnessAdapter",
                resolved.id, resolved.kind
            )));
        }
        if eff.models.is_empty() {
            return Err(ApiError::BadRequest(format!(
                "persona `{}` has no models configured on harness `{}`",
                persona.id, resolved.id
            )));
        }
        (persona, eff, resolved, type_cfg)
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
        pr_auto_reply: true,
        default_harness_id: None,
        pr_plugin_id: None,
        created_at_ms: now_ms,
        memory_templates: Vec::new(),
        tracker_link: None,
        workflow_param_defaults: Default::default(),
    };
    let repo_record = Repository {
        id: repo_id.clone(),
        project_id: project_id.clone(),
        slug: repo_slug,
        git_url: None,
        rel_path: None,
        local_path: req.repo_path.clone(),
        default_branch: detected_default_branch,
        arch_role: "workspace".into(),
        in_repo_memory_paths: vec![],
        approval_policy: Default::default(),
        delivery_mode: Default::default(),
        pr_plugin_id: None,
    };
    let req_record = Requirement {
        ephemeral: false,
        id: req_id.clone(),
        project_id: project_id.clone(),
        slug: req_slug,
        title: req.title,
        description: req.prompt.clone(),
        target_repo_ids: vec![repo_id],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Active,
        external_ref: None,
        work_kind: RequirementWorkKind::default(),
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: now_ms,
        preferred_workflow_params: Default::default(),
    };
    let run_record = Run {
        ephemeral: false,
        id: run_id.clone(),
        requirement_id: req_id,
        workflow_id: "default-sdlc-v1".into(),
        workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
        auto_merge_when_green: false,
        harness_id: resolved_harness_profile.id.clone(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: Some(effective_manual_work_root.to_string_lossy().into_owned()),
        status: RunStatus::Queued,
        current_stage: stage_id.clone(),
        intervention_reason: None,
        workspace: workspace.clone(),
        workspace_materialized: true,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
    };
    let attempt_record = StageAttempt {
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
        harness_id: Some(resolved_harness_profile.id.clone()),
        persona_id: Some(persona.id.clone()),
        mux_handle: None,
        last_event_offset: 0,
        status: StageAttemptStatus::Queued,
        verdict: None,
        outcome_transition: None,
        intervention_reason: None,
        started_at_ms: now_ms,
        ended_at_ms: None,
    };

    // P0 #2: Acquire the Run's per-Run lock BEFORE persisting the manual M0 launch intent so
    // automatic dispatch (which ALSO excludes `manual_m0_launch`) can never race ownership!
    let run_lock = state
        .run_lock(&run_id)
        .map_err(|_| ApiError::Internal("run lock mutex poisoned".into()))?;
    let _run_guard = run_lock.lock().await;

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

    // P0 #2, P0 #3 & P2 #10: Route manual harness launches through atomic `StageAdmissionController`
    // and clean up Attempt + Run + Requirement atomically on rejection so no orphan Requirement remains!
    match factory_engine::StageAdmissionController::admit_or_park(
        &state.store,
        &run_id,
        &attempt_id,
        now_ms,
    )? {
        factory_engine::AdmissionDecision::Admitted => {}
        factory_engine::AdmissionDecision::AlreadyNotQueued => {
            return Err(ApiError::Conflict(format!(
                "manual stage launch `{attempt_id}` is no longer queued"
            )));
        }
        other => {
            let cancel_ts = chrono::Utc::now().timestamp_millis();
            if let Ok(store) = state.store.lock() {
                let _ = store.cleanup_manual_launch_atomic(
                    &req_record.id,
                    &run_id,
                    &attempt_id,
                    StageAttemptStatus::Aborted,
                    RunStatus::Cancelled,
                    RequirementStatus::Archived,
                    cancel_ts,
                );
            }
            return Err(ApiError::Conflict(format!(
                "manual stage launch rejected by admission controller ({other:?}); wait for an active stage to finish"
            )));
        }
    }

    // Resolve Pi trust from persisted project policy unless explicitly requested for a new project.
    let effective_trust = resolved_project.trust_project_pi;
    let stage_dir = state.stage_dir(&attempt_id)?;
    let bundle_dir = effective_manual_work_root
        .join("bundles")
        .join("m0-default");

    let launch_cfg = StageLaunchConfig {
        stage_run_id: attempt_id.clone(),
        workspace: workspace.clone(),
        bundle_dir: bundle_dir.to_string_lossy().into_owned(),
        stage_dir: stage_dir.to_string_lossy().into_owned(),
        session_id,
        persona: effective_persona,
        initial_prompt: req.prompt,
        budget_cap_usd: None,
        trust_project_pi: effective_trust,
        harness_profile: Some(resolved_harness_profile),
        harness_type_config: Some(resolved_harness_type_cfg),
        memory_skills: vec![],
        allowed_transitions: vec![],
    };

    let prep_result: ApiResult<(String, SpawnSpec)> = async {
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
        Ok((rex_session_id, spawn_spec))
    }
    .await;

    let (rex_session_id, spawn_spec) = match prep_result {
        Ok(pair) => pair,
        Err(err) => {
            let fail_ts = chrono::Utc::now().timestamp_millis();
            if let Ok(store) = state.store.lock() {
                let _ = store.cleanup_manual_launch_atomic(
                    &req_record.id,
                    &run_id,
                    &attempt_id,
                    StageAttemptStatus::Failed,
                    RunStatus::Failed,
                    RequirementStatus::Archived,
                    fail_ts,
                );
            }
            return Err(err);
        }
    };

    // P0 #1, P1 #1 & P1 #3: Persist `spawn_started_at_ms` immediately BEFORE invoking
    // `mux.spawn_block`, atomically rechecking takeover & reservation ownership!
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        match store.mark_harness_spawn_started_atomic(
            &run_id,
            &attempt_id,
            chrono::Utc::now().timestamp_millis(),
        ) {
            Ok(factory_store::SpawnStartOutcome::Marked) => {}
            Ok(factory_store::SpawnStartOutcome::DeferredForTakeover) => {
                let _ = store.cleanup_manual_launch_atomic(
                    &req_record.id,
                    &run_id,
                    &attempt_id,
                    StageAttemptStatus::Aborted,
                    RunStatus::Cancelled,
                    RequirementStatus::Archived,
                    chrono::Utc::now().timestamp_millis(),
                );
                return Err(ApiError::Conflict(format!(
                    "manual stage launch `{attempt_id}` deferred by human takeover before spawn"
                )));
            }
            Ok(factory_store::SpawnStartOutcome::ReservationLost) => {
                return Err(ApiError::Conflict(format!(
                    "manual stage launch `{attempt_id}` lost its admission reservation before spawn"
                )));
            }
            Err(err) => {
                let _ = store.cleanup_manual_launch_atomic(
                    &req_record.id,
                    &run_id,
                    &attempt_id,
                    StageAttemptStatus::Failed,
                    RunStatus::Failed,
                    RequirementStatus::Archived,
                    chrono::Utc::now().timestamp_millis(),
                );
                return Err(err.into());
            }
        }
    }

    let mux_handle = match state.mux.spawn_block(&rex_session_id, spawn_spec).await {
        Ok(handle) => handle,
        Err(err) => {
            if let Ok(store) = state.store.lock() {
                let _ = store.quarantine_post_spawn_failure_atomic(
                    &run_id,
                    &attempt_id,
                    None,
                    chrono::Utc::now().timestamp_millis(),
                );
            }
            return Err(err.into());
        }
    };

    let started_ts = chrono::Utc::now().timestamp_millis();
    let finalize_res = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        // P0-2: Atomically attach mux_handle and transition ONLY still-Queued attempts/runs.
        store.finalize_stage_launch(&run_id, &attempt_id, &mux_handle, started_ts)
    };
    if let Err(err) = finalize_res {
        // P0 #1: Never release `admitted_at_ms` after a live mux handle was spawned!
        let _ = state.mux.kill_block(&mux_handle).await;
        if let Ok(store) = state.store.lock() {
            let _ = store.quarantine_post_spawn_failure_atomic(
                &run_id,
                &attempt_id,
                None,
                chrono::Utc::now().timestamp_millis(),
            );
        }
        return Err(err.into());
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
    token: Option<Extension<VerifiedToken>>,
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
            reason: req
                .message
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| "operator_abort".into()),
            // Abort Turn cancels the CURRENT TURN only; permanent closure uses the Run abort path.
            close_run: false,
        },
    };

    let steer_audit_body: Option<String> = match &command {
        HarnessCommand::Steer { message } => Some(format!("[steer:interrupt] {}", message.trim())),
        HarnessCommand::FollowUp { message } => {
            Some(format!("[steer:follow_up] {}", message.trim()))
        }
        HarnessCommand::Abort { .. } => None,
        _ => None,
    };
    if let Some(ref audit_body) = steer_audit_body
        && audit_body.chars().count() > FactoryStore::MAX_RUN_COMMENT_CHARS
    {
        return Err(ApiError::BadRequest(format!(
            "steer message exceeds {} characters",
            FactoryStore::MAX_RUN_COMMENT_CHARS.saturating_sub(20)
        )));
    }

    if state.demo_mode {
        let mut audit_failures = Vec::new();
        if let Some(ref audit_body) = steer_audit_body
            && let Err(err) = record_stage_audit_comment(&state, &attempt, audit_body)
        {
            audit_failures.push(format!("audit log persistence failed: {err}"));
        }
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "demo_steer".into(),
            ts_ms: chrono::Utc::now().timestamp_millis(),
        });
        return Ok(Json(CommandAck {
            ok: true,
            seq: 1,
            dispatch_failures: audit_failures,
        }));
    }

    // Feedback fb-5d70e3ee: a human stage attempt NEVER has a live mux handle, so an `abort`
    // here must close the Run instead of failing with "stage attempt has no active mux handle".
    let Some(handle) = attempt.mux_handle.clone() else {
        if matches!(command, HarnessCommand::Abort { .. }) {
            // Only a HUMAN stage legitimately has no mux handle for an abort; every other
            // handle-less attempt must use the explicit `POST /api/runs/{id}/abort` endpoint.
            if attempt.stage_kind != StageKind::Human {
                return Err(ApiError::Conflict(format!(
                    "stage attempt `{attempt_id}` has no live mux handle ({:?} stage, status={:?}); use POST /api/runs/{}/abort to abort the whole Run",
                    attempt.stage_kind, attempt.status, attempt.run_id
                )));
            }
            let reason = match &command {
                HarnessCommand::Abort { reason, .. } => {
                    validate_close_reason(Some(reason), "aborted")?
                        .unwrap_or_else(|| "operator_abort".to_string())
                }
                _ => "operator_abort".to_string(),
            };
            let run_lock = state.run_lock(&attempt.run_id)?;
            let _run_guard = run_lock.lock().await;
            if token.is_some() {
                ensure_run_not_paused_for_takeover(&state, &attempt.run_id)?;
            }
            let requirement_id = {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store
                    .list_runs()?
                    .into_iter()
                    .find(|r| r.id == attempt.run_id)
                    .map(|r| r.requirement_id)
                    .ok_or_else(|| ApiError::NotFound(format!("run `{}`", attempt.run_id)))?
            };
            // Stop ANY other live harness of this Run (concurrent Change fan-out), then close.
            let (_, sibling_dispatch_failures) =
                abort_live_harnesses(&state, &attempt.run_id, &reason, false).await;
            let now_ms = chrono::Utc::now().timestamp_millis();
            let _outcome = {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store.close_run_and_archive_requirement_with_reason(
                    &requirement_id,
                    Some(&attempt.run_id),
                    Some(("aborted", reason.as_str())),
                    now_ms,
                )?
            };
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: "run_aborted".into(),
                ts_ms: now_ms,
            });
            tracing::info!(
                "aborted run `{}` from non-live attempt `{attempt_id}` ({reason})",
                attempt.run_id
            );
            return Ok(Json(CommandAck {
                ok: true,
                seq: 1,
                dispatch_failures: sibling_dispatch_failures,
            }));
        }
        return Err(ApiError::BadRequest(
            "stage attempt has no active mux handle".into(),
        ));
    };

    let seq = state
        .dispatch_inbox_command(&attempt_id, &handle, command)
        .await?;

    // Phase D3 #13: Persist UI steer / follow-up note durably (reporting any persistence failure in
    // `dispatch_failures` rather than failing the already-dispatched command or losing it silently!).
    let mut dispatch_failures = Vec::new();
    if let Some(ref audit_body) = steer_audit_body {
        match record_stage_audit_comment(&state, &attempt, audit_body) {
            Ok(()) => {
                state.broadcast(DaemonSseEvent::StateUpdated {
                    reason: "stage_steered".into(),
                    ts_ms: chrono::Utc::now().timestamp_millis(),
                });
            }
            Err(err) => {
                dispatch_failures.push(format!("steer audit persistence failed: {err}"));
            }
        }
    }

    Ok(Json(CommandAck {
        ok: true,
        seq,
        dispatch_failures,
    }))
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

    let handback_note = req
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("[handback] {s}"));
    if let Some(ref body) = handback_note
        && body.chars().count() > FactoryStore::MAX_RUN_COMMENT_CHARS
    {
        return Err(ApiError::BadRequest(format!(
            "handback note exceeds {} characters",
            FactoryStore::MAX_RUN_COMMENT_CHARS.saturating_sub(12)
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
        let mut audit_failures = Vec::new();
        if let Some(ref body) = handback_note
            && let Err(err) = record_stage_audit_comment(&state, &attempt, body)
        {
            audit_failures.push(format!("handback audit persistence failed: {err}"));
        }
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "demo_handback".into(),
            ts_ms: now_ms,
        });
        return Ok(Json(CommandAck {
            ok: true,
            seq: 1,
            dispatch_failures: audit_failures,
        }));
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

    // Phase D3 #13: Persist non-empty handback note durably for Decisions & Q&A!
    let mut dispatch_failures = Vec::new();
    if let Some(ref body) = handback_note {
        match record_stage_audit_comment(&state, &attempt, body) {
            Ok(()) => {
                state.broadcast(DaemonSseEvent::StateUpdated {
                    reason: "stage_handback".into(),
                    ts_ms: chrono::Utc::now().timestamp_millis(),
                });
            }
            Err(err) => {
                dispatch_failures.push(format!("handback audit persistence failed: {err}"));
            }
        }
    }

    Ok(Json(CommandAck {
        ok: true,
        seq,
        dispatch_failures,
    }))
}

fn record_stage_audit_comment(
    state: &AppState,
    attempt: &StageAttempt,
    raw_body: &str,
) -> Result<(), String> {
    let body = raw_body.trim();
    if body.is_empty() {
        return Ok(());
    }
    let store = state
        .store
        .lock()
        .map_err(|_| "store mutex poisoned".to_string())?;
    let run = store
        .list_runs()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|r| r.id == attempt.run_id)
        .ok_or_else(|| format!("run `{}` not found", attempt.run_id))?;
    store
        .insert_run_comment(&RunComment {
            id: format!("rc-{}", Uuid::new_v4().simple()),
            run_id: attempt.run_id.clone(),
            requirement_id: run.requirement_id,
            stage_id: Some(attempt.stage_id.clone()),
            attempt_id: Some(attempt.id.clone()),
            body: body.to_string(),
            created_at_ms: chrono::Utc::now().timestamp_millis(),
        })
        .map_err(|e| e.to_string())?;
    Ok(())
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

async fn get_stage_session_transcript(
    State(state): State<Arc<AppState>>,
    Path(attempt_id): Path<String>,
) -> ApiResult<Json<StageSessionTranscriptResponse>> {
    validate_safe_id(&attempt_id, "attempt_id")?;
    // Load metadata only (NEVER eagerly deserializing all telemetry_events under the store mutex — PR 2 P1 #3!).
    let (attempt, configured_skills) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let attempt = store
            .list_stage_attempts(None)?
            .into_iter()
            .find(|a| a.id == attempt_id)
            .ok_or_else(|| ApiError::NotFound(format!("stage_attempt `{attempt_id}`")))?;
        let mut skills = Vec::new();
        let persona_opt = attempt
            .persona_id
            .as_deref()
            .and_then(|pid| store.get_persona(pid).ok().flatten());
        if let Some(ref hid) = attempt.harness_id
            && let Ok(Some(profile)) = store.get_harness_profile(hid)
        {
            let type_cfg = store.get_harness_type(profile.kind)?;
            if let Some(ref persona) = persona_opt {
                let eff =
                    resolve_effective_harness_capabilities(Some(&type_cfg), &profile, persona);
                for s in eff.extra_skills {
                    if !skills.contains(&s) {
                        skills.push(s);
                    }
                }
            } else {
                for s in type_cfg.skills.iter().chain(profile.extra_skills.iter()) {
                    if !profile.declined_skills.contains(s) && !skills.contains(s) {
                        skills.push(s.clone());
                    }
                }
            }
        }
        if let Some(ref persona) = persona_opt {
            for s in &persona.skills {
                if !skills.contains(s) {
                    skills.push(s.clone());
                }
            }
        }
        (attempt, skills)
    };

    let stage_dir = state.stage_dir(&attempt.id)?;
    let stages_root = stage_dir
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| state.stages_root());
    let att_id_for_fallback = attempt.id.clone();
    let store_ref = &state.store;
    let resp = crate::session_parser::load_stage_session_transcript(
        state.transport.as_ref(),
        &stages_root,
        &attempt,
        configured_skills,
        |limit| {
            store_ref
                .lock()
                .ok()
                .and_then(|s| {
                    s.list_attempt_telemetry_events_tail(&att_id_for_fallback, limit)
                        .ok()
                })
                .unwrap_or_default()
        },
    )
    .await;
    Ok(Json(resp))
}

fn truncate_ansi_tail(ansi: String, max_bytes: usize) -> String {
    if ansi.len() <= max_bytes {
        return ansi;
    }
    let mut start = ansi.len() - max_bytes;
    while start < ansi.len() && !ansi.is_char_boundary(start) {
        start += 1;
    }
    ansi[start..].to_string()
}

async fn get_stage_terminal(
    State(state): State<Arc<AppState>>,
    Path(attempt_id): Path<String>,
) -> ApiResult<Json<StageTerminalResponse>> {
    const MAX_TERMINAL_READ_BYTES: usize = 512 * 1024;
    validate_safe_id(&attempt_id, "attempt_id")?;
    let now_ms = chrono::Utc::now().timestamp_millis();

    let (attempt, harness_kind, exited_in_db) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let attempt = store
            .list_stage_attempts(None)?
            .into_iter()
            .find(|a| a.id == attempt_id)
            .ok_or_else(|| ApiError::NotFound(format!("stage_attempt `{attempt_id}`")))?;
        let hk = attempt
            .harness_id
            .as_deref()
            .and_then(|hid| store.get_harness_profile(hid).ok().flatten())
            .map(|p| p.kind)
            .unwrap_or(HarnessKind::Pi);
        let exited = store.is_attempt_process_exited(&attempt.id)?;
        (attempt, hk, exited)
    };

    if state.demo_mode {
        return Ok(Json(StageTerminalResponse {
            attempt_id: attempt.id,
            live: false,
            ansi: format!(
                "\x1b[36m[demo]\x1b[0m Stage `{}` ({:?}) — colored ANSI terminal tail preview.\n",
                attempt.stage_id, attempt.status
            ),
            captured_at_ms: now_ms,
            takeover_active: attempt.status == StageAttemptStatus::PausedForTakeover,
            harness_kind,
        }));
    }

    let is_terminal = matches!(
        attempt.status,
        StageAttemptStatus::Succeeded | StageAttemptStatus::Failed | StageAttemptStatus::Aborted
    );
    let takeover_active = attempt.status == StageAttemptStatus::PausedForTakeover;

    // P1 #5 & P1 #3: Check actual `mux.block_status` so retained exited panes report `live: false`
    // (never inviting raw PTY input to a dead process!), and cap live captures to a 512 KiB tail!
    if let Some(ref handle) = attempt.mux_handle
        && !exited_in_db
        && !is_terminal
        && attempt.verdict.is_none()
        && let Ok(status) = state.mux.block_status(handle).await
    {
        let process_running = matches!(status, factory_mux::BlockStatus::Running);
        if let Ok(ansi) = state.mux.capture(handle, CaptureFormat::Vt, false).await {
            return Ok(Json(StageTerminalResponse {
                attempt_id: attempt.id,
                live: process_running,
                ansi: truncate_ansi_tail(ansi, MAX_TERMINAL_READ_BYTES),
                captured_at_ms: now_ms,
                takeover_active,
                harness_kind,
            }));
        }
    }

    // Fallback to archived `<pinned_work_root>/stages/<attempt_id>/terminal.ansi`.
    let stage_dir = state.stage_dir(&attempt.id)?;
    if let Ok(Some((bytes, _))) = state
        .transport
        .read_bounded_contained_file(&stage_dir, "terminal.ansi", MAX_TERMINAL_READ_BYTES)
        .await
    {
        return Ok(Json(StageTerminalResponse {
            attempt_id: attempt.id,
            live: false,
            ansi: String::from_utf8_lossy(&bytes).into_owned(),
            captured_at_ms: now_ms,
            takeover_active,
            harness_kind,
        }));
    }

    // Final best-effort capture for retained non-running panes (strictly `live: false`).
    if let Some(ref handle) = attempt.mux_handle
        && let Ok(ansi) = state.mux.capture(handle, CaptureFormat::Vt, false).await
    {
        return Ok(Json(StageTerminalResponse {
            attempt_id: attempt.id,
            live: false,
            ansi: truncate_ansi_tail(ansi, MAX_TERMINAL_READ_BYTES),
            captured_at_ms: now_ms,
            takeover_active,
            harness_kind,
        }));
    }

    Ok(Json(StageTerminalResponse {
        attempt_id: attempt.id,
        live: false,
        ansi: String::new(),
        captured_at_ms: now_ms,
        takeover_active,
        harness_kind,
    }))
}

const ALLOWED_TERMINAL_KEYS: &[&str] = &[
    "Enter",
    "Escape",
    "Tab",
    "Backspace",
    "Space",
    "Up",
    "Down",
    "Left",
    "Right",
    "Ctrl+C",
    "Ctrl+D",
    "y",
    "n",
];

async fn post_stage_input(
    State(state): State<Arc<AppState>>,
    Path(attempt_id): Path<String>,
    payload: Result<Json<StageSendInputRequest>, JsonRejection>,
) -> ApiResult<Json<StageSendInputResponse>> {
    validate_safe_id(&attempt_id, "attempt_id")?;
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Sending raw terminal input is disabled in --demo mode.".into(),
        ));
    }

    let key_opt = req
        .key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if key_opt.is_none() && req.text.is_empty() {
        return Err(ApiError::BadRequest(
            "specify non-empty `text` or an allowlisted `key`".into(),
        ));
    }
    if req.text.len() > 8192 || req.text.contains('\0') {
        return Err(ApiError::BadRequest(
            "terminal input `text` must be <= 8192 bytes without NUL bytes".into(),
        ));
    }
    if let Some(ref k) = key_opt
        && !ALLOWED_TERMINAL_KEYS.contains(&k.as_str())
    {
        return Err(ApiError::BadRequest(format!(
            "unsupported terminal key `{k}` (allowed: {})",
            ALLOWED_TERMINAL_KEYS.join(", ")
        )));
    }

    // P0 #1 & P1 #5: Look up `run_id`, acquire per-run lifecycle lock, and revalidate EVERYTHING
    // under the lock so raw input can NEVER race stage completion, auto-advance, or pane cleanup!
    let run_id = find_attempt(&state, &attempt_id)?.run_id;
    let run_lock = state.run_lock(&run_id)?;
    let _run_guard = run_lock.lock().await;

    let (attempt, harness_kind, exited_in_db) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let attempt = store
            .list_stage_attempts(Some(&run_id))?
            .into_iter()
            .find(|a| a.id == attempt_id)
            .ok_or_else(|| ApiError::NotFound(format!("stage_attempt `{attempt_id}`")))?;
        let hk = attempt
            .harness_id
            .as_deref()
            .and_then(|hid| store.get_harness_profile(hid).ok().flatten())
            .map(|p| p.kind)
            .unwrap_or(HarnessKind::Pi);
        let exited = store.is_attempt_process_exited(&attempt.id)?;
        (attempt, hk, exited)
    };

    if exited_in_db
        || attempt.verdict.is_some()
        || matches!(
            attempt.status,
            StageAttemptStatus::Succeeded
                | StageAttemptStatus::Failed
                | StageAttemptStatus::Aborted
        )
    {
        return Err(ApiError::Conflict(format!(
            "stage attempt `{attempt_id}` is already completed or closed (`{:?}`) and cannot receive terminal input",
            attempt.status
        )));
    }
    let handle = attempt.mux_handle.ok_or_else(|| {
        ApiError::Conflict(format!(
            "stage attempt `{attempt_id}` has no live Rex terminal pane"
        ))
    })?;

    // Verify the mux block's process is ACTUALLY running (reject retained Exited / Missing panes!).
    match state.mux.block_status(&handle).await? {
        factory_mux::BlockStatus::Running => {}
        other => {
            return Err(ApiError::Conflict(format!(
                "stage attempt `{attempt_id}` terminal process is no longer running ({other:?})"
            )));
        }
    }

    // P0 #1: Establish durable `PausedForTakeover` lease BEFORE delivering raw PTY input to a
    // live Pi pane so auto-advance and completed-stage cleanup are immediately frozen even for
    // `Escape`, `Ctrl+C`, or `submit: false` keystrokes!
    let now_ms = chrono::Utc::now().timestamp_millis();
    if harness_kind == HarnessKind::Pi {
        {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            store.mark_attempt_paused_for_takeover_atomic(&run_id, &attempt_id, now_ms)?;
        }
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "web_raw_input_takeover".into(),
            ts_ms: now_ms,
        });
    }

    if let Some(ref key) = key_opt {
        state.mux.send_key(&handle, key).await?;
    } else {
        state.mux.send_input(&handle, &req.text, req.submit).await?;
    }

    let takeover_notice = if harness_kind == HarnessKind::Pi {
        Some(
            "Human Takeover activated before raw PTY delivery — click Hand Back (or run /factory-resume) when finished."
                .into(),
        )
    } else {
        None
    };

    Ok(Json(StageSendInputResponse {
        ok: true,
        attempt_id,
        takeover_notice,
    }))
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
                // P1 #3: Preflight-validate `target_repo_ids`, `delivery_override`, and `plan_yaml`
                // BEFORE resolving the gate so invalid enqueue edits leave the gate `Pending`!
                if !state.demo_mode {
                    let store = state
                        .store
                        .lock()
                        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                    FactoryEngine::preflight_validate_human_stage_decision(
                        &store,
                        &run_id,
                        &gate_id,
                        &req.response,
                    )?;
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
            let transitioned_from_pending = {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store.resolve_gate_returning_transitioned(&gate_id, &req.response, now_ms)?
            };
            if !state.demo_mode {
                if let Err(failure) = state
                    .engine
                    .advance_after_human_stage_decision_with_reopen_hint(
                        &state.store,
                        &run_id,
                        &gate_id,
                    )
                    .await
                {
                    if transitioned_from_pending && failure.safe_to_reopen_gate {
                        let reopened = state
                            .store
                            .lock()
                            .ok()
                            .and_then(|store| store.reopen_unconsumed_gate(&gate_id).ok())
                            .unwrap_or(false);
                        if reopened {
                            state.clear_gate_reconcile_backoff("human_stage_decision", &gate_id);
                            state.broadcast(DaemonSseEvent::StateUpdated {
                                reason: "gate_reopened_after_error".into(),
                                ts_ms: chrono::Utc::now().timestamp_millis(),
                            });
                        }
                    }
                    return Err(failure.error.into());
                }
                state.clear_gate_reconcile_backoff("human_stage_decision", &gate_id);
            }
        } else if gate_type == GateType::HarnessSelection {
            // Phase B: Coordinator-only `HarnessSelection` gate — NEVER writes worker `.res.json`!
            let chosen_harness_id = req
                .response
                .get("harness_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::BadRequest(
                        "HarnessSelection response requires non-empty string `harness_id` field"
                            .into(),
                    )
                })?;
            validate_safe_id(chosen_harness_id, "harness_id")?;
            let apply_to_run = match req.response.get("apply_to_run") {
                None | Some(serde_json::Value::Null) => false,
                Some(serde_json::Value::Bool(b)) => *b,
                Some(_) => {
                    return Err(ApiError::BadRequest(
                        "HarnessSelection `apply_to_run` must be a boolean".into(),
                    ));
                }
            };

            let run_lock = state.run_lock(&run_id)?;
            let _guard = run_lock.lock().await;

            if state.demo_mode {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                store.resolve_gate(&gate_id, &req.response, now_ms)?;
            } else {
                state
                    .engine
                    .advance_after_harness_selection_gate(
                        &state.store,
                        &gate_id,
                        chosen_harness_id,
                        apply_to_run,
                        &req.response,
                        now_ms,
                    )
                    .await
                    .map_err(|err| match err {
                        factory_engine::EngineError::Store(
                            factory_store::StoreError::TransitionConflict(msg),
                        ) => ApiError::BadRequest(msg),
                        factory_engine::EngineError::Store(
                            factory_store::StoreError::CorruptRecord(msg),
                        ) => ApiError::BadRequest(msg),
                        other => other.into(),
                    })?;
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
            state.clear_gate_reconcile_backoff("stage_approval", &gate_id);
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

fn normalize_templates(slugs: &[String]) -> ApiResult<Vec<String>> {
    let mut seen = std::collections::BTreeSet::new();
    let mut result = Vec::new();
    for slug in slugs.iter().map(|s| s.trim()) {
        validate_safe_id(slug, "memory_templates")?;
        if seen.insert(slug) {
            result.push(slug.to_owned());
        }
    }
    Ok(result)
}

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
    let memory_templates = normalize_templates(&req.memory_templates)?;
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
        let has_git_url = repo
            .git_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty());
        if let Some(ref url) = repo.git_url
            && !url.trim().is_empty()
        {
            validate_credential_free_git_url(url)
                .map_err(|e| ApiError::BadRequest(e.to_string()))?;
        }
        if let Some(ref rel) = repo.rel_path
            && !rel.trim().is_empty()
        {
            validate_portable_rel_path(rel).map_err(|e| ApiError::BadRequest(e.to_string()))?;
        }
        if repo.local_path.trim().is_empty() {
            if !has_git_url && repo.rel_path.as_deref().is_none_or(|r| r.trim().is_empty()) {
                return Err(ApiError::BadRequest(format!(
                    "repository `{}` must specify an absolute `local_path`, a portable `rel_path`, or a credential-free `git_url`",
                    repo.slug
                )));
            }
        } else if !StdPath::new(&repo.local_path).is_absolute() {
            return Err(ApiError::BadRequest(format!(
                "repository `{}` local_path must be an absolute path",
                repo.slug
            )));
        }
        let normalized_branch = normalize_git_branch_name(&repo.slug, &repo.default_branch)?;
        if !repo.local_path.trim().is_empty() {
            let _ = validate_local_git_default_branch(
                &repo.slug,
                StdPath::new(&repo.local_path),
                &normalized_branch,
            )
            .await?;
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
    if !StdPath::new(&memory_root).is_absolute()
        || StdPath::new(&memory_root)
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(ApiError::BadRequest(
            "memory_root must be an absolute path without `..` traversal".into(),
        ));
    }

    // P1: Acquire exclusive memory_sync_lock BEFORE validating/scanning the proposed memory_root
    // and retain it through project commit & FTS5 doc publication so a concurrent promotion
    // sharing the same memory root can never be overwritten by a stale scan!
    let _sync_write = state.memory_sync_lock.write().await;

    let workflow_id = match req
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(wf_id) => {
            validate_safe_id(wf_id, "project.workflow_id")?;
            let known = wf_id == "default-sdlc-v1"
                || state.workflow_catalog().iter().any(|wf| wf.id == wf_id);
            if !known {
                return Err(ApiError::BadRequest(format!(
                    "unknown project.workflow_id `{wf_id}`"
                )));
            }
            wf_id.to_string()
        }
        None => "default-sdlc-v1".into(),
    };

    // Validate syntax up-front (early 400 before touching memory_root); live registry existence
    // is revalidated atomically under `plugin_crud_lock -> store` immediately before SQLite insert!
    let pr_plugin_id = match req
        .pr_plugin_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(pid) => {
            validate_safe_id(pid, "project.pr_plugin_id")?;
            Some(pid.to_string())
        }
        None => None,
    };

    let project = Project {
        id: project_id.clone(),
        slug: req.slug.clone(),
        name: req.name.trim().to_string(),
        workflow_id,
        memory_root: memory_root.clone(),
        trust_project_pi: req.trust_project_pi,
        trust_project_workflows: false,
        strict_arch_blocking: req.strict_arch_blocking,
        pr_auto_reply: true,
        default_harness_id: req
            .default_harness_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        pr_plugin_id,
        created_at_ms: now_ms,
        memory_templates,
        tracker_link: None,
        workflow_param_defaults: Default::default(),
    };
    if let Some(ref hid) = project.default_harness_id {
        validate_safe_id(hid, "project.default_harness_id")?;
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        if hid != DEFAULT_HARNESS_ID && store.get_harness_profile(hid)?.is_none() {
            return Err(ApiError::BadRequest(format!(
                "unknown project.default_harness_id `{hid}`"
            )));
        }
    }

    let mut repositories = Vec::with_capacity(req.repositories.len());
    for repo in req.repositories {
        let default_branch = normalize_git_branch_name(&repo.slug, &repo.default_branch)?;
        let repo_pr_plugin_id = match repo
            .pr_plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(pid) => {
                validate_safe_id(pid, "repository.pr_plugin_id")?;
                Some(pid.to_string())
            }
            None => None,
        };
        repositories.push(Repository {
            id: format!("repo-{}", Uuid::new_v4().simple()),
            project_id: project_id.clone(),
            slug: repo.slug,
            git_url: repo
                .git_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            rel_path: repo
                .rel_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            local_path: repo.local_path,
            default_branch,
            arch_role: if repo.arch_role.trim().is_empty() {
                "workspace".into()
            } else {
                repo.arch_role.trim().to_string()
            },
            in_repo_memory_paths: repo.in_repo_memory_paths,
            approval_policy: Default::default(),
            delivery_mode: repo.delivery_mode.unwrap_or_default(),
            pr_plugin_id: repo_pr_plugin_id,
        });
    }

    let (all_projects, owner_hints) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let mut all_projects = store.list_projects()?;
        let mut all_repos = store.list_repositories()?;
        all_projects.push(project.clone());
        all_repos.extend(repositories.clone());
        let hints = AppState::collect_owner_hints_for_root(
            &all_projects,
            &all_repos,
            StdPath::new(&memory_root),
        );
        (all_projects, hints)
    };
    state.validate_memory_roots_disjoint(&all_projects, &[])?;

    // P1: Strictly open & validate `memory_root` (rejecting symlinks, regular files, ambiguous legacy
    // repo dirs, and unusable paths like `<regular-file>/memory`) BEFORE committing to SQLite!
    let mut scanned_docs = state
        .scan_indexable_memory_root(StdPath::new(&memory_root), &owner_hints)
        .map_err(|e| ApiError::BadRequest(format!("invalid memory_root `{memory_root}`: {e}")))?;

    // P1 #12: Validate & scan opt-in `in_repo_memory_paths` strictly from each repository's
    // configured `default_branch` Git tree BEFORE committing (skip URL-only repos without local checkout)!
    for repo in &repositories {
        if repo.in_repo_memory_paths.is_empty() || repo.local_path.trim().is_empty() {
            continue;
        }
        let repo_docs = factory_memory::scan_in_repo_memory_paths_at_default_branch_strict(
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
        // P1: Acquire `plugin_crud_lock -> store` in the canonical order and revalidate project +
        // repo `pr_plugin_id` bindings against ONE registry snapshot immediately before commit so
        // concurrent plugin deletion/kind-change can NEVER leave a dangling plugin reference!
        let _plugin_guard = state
            .plugin_crud_lock
            .lock()
            .map_err(|_| ApiError::Internal("plugin_crud_lock poisoned".into()))?;
        let pr_reg = state.engine.pr_plugin_registry_snapshot();
        if let Some(ref pid) = project.pr_plugin_id
            && pr_reg.get(pid).is_none()
        {
            return Err(ApiError::BadRequest(format!(
                "unknown project.pr_plugin_id `{pid}` (not a loaded PR plugin profile)"
            )));
        }
        for repo in &repositories {
            if let Some(ref pid) = repo.pr_plugin_id
                && pr_reg.get(pid).is_none()
            {
                return Err(ApiError::BadRequest(format!(
                    "unknown repository.pr_plugin_id `{pid}` on `{}` (not a loaded PR plugin profile)",
                    repo.slug
                )));
            }
        }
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

    let req_harness_id = req
        .harness_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref hid) = req_harness_id {
        validate_safe_id(hid, "harness_id")?;
    }
    let req_node_id = req
        .node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref nid) = req_node_id {
        validate_safe_id(nid, "node_id")?;
    }
    let req_node_group_id = req
        .node_group_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref gid) = req_node_group_id {
        validate_safe_id(gid, "node_group_id")?;
    }
    if req_node_id.is_some() && req_node_group_id.is_some() {
        return Err(ApiError::BadRequest(
            "specify at most one of `node_id` or `node_group_id`".into(),
        ));
    }

    let req_parent_run_id = match req.parent_run_id {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(ApiError::BadRequest(
                    "parent_run_id must not be empty".into(),
                ));
            }
            validate_safe_id(trimmed, "parent_run_id")?;
            Some(trimmed.to_owned())
        }
    };
    if let Some(ref pid) = req_parent_run_id {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let parent_run = store
            .list_runs()?
            .into_iter()
            .find(|r| r.id == *pid)
            .ok_or_else(|| ApiError::NotFound(format!("parent run `{pid}` not found")))?;
        let parent_req = store
            .list_requirements()?
            .into_iter()
            .find(|r| r.id == parent_run.requirement_id)
            .ok_or_else(|| {
                ApiError::NotFound(format!(
                    "parent run `{pid}` requirement `{}` not found",
                    parent_run.requirement_id
                ))
            })?;
        if parent_req.project_id != req.project_id {
            return Err(ApiError::BadRequest(format!(
                "parent_run_id `{pid}` belongs to project `{}`, not `{}`",
                parent_req.project_id, req.project_id
            )));
        }
        if !matches!(
            parent_run.status,
            RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
        ) {
            return Err(ApiError::Conflict(format!(
                "parent_run_id `{pid}` is still active (status={:?}); wait for it to finish or abort before resubmitting",
                parent_run.status
            )));
        }
    }

    // Unified workflow precedence:
    //   1. Explicit `workflow_yaml`
    //   2. Explicit `workflow_id` (`default-sdlc-v1` explicitly selects legacy v1; unknown IDs -> 400)
    //   3. Project's configured `workflow_id` (`default-sdlc-v1`/empty -> legacy v1; missing non-legacy ID -> 400)
    let effective_workflow_yaml = if req.workflow_yaml.is_some() {
        req.workflow_yaml
    } else if let Some(ref raw_wf_id) = req.workflow_id {
        let trimmed = raw_wf_id.trim();
        if trimmed.is_empty() {
            return Err(ApiError::BadRequest("workflow_id must not be empty".into()));
        }
        if trimmed == "default-sdlc-v1" {
            None
        } else {
            let yaml = state
                .resolve_workflow_yaml_by_id(trimmed)
                .ok_or_else(|| ApiError::BadRequest(format!("unknown workflow `{trimmed}`")))?;
            Some(yaml)
        }
    } else {
        let proj_wf_id = {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            store
                .list_projects()?
                .into_iter()
                .find(|p| p.id == req.project_id)
                .map(|p| p.workflow_id)
        };
        match proj_wf_id.as_deref().map(str::trim) {
            None | Some("") | Some("default-sdlc-v1") => None,
            Some(wf_id) => {
                let yaml = state.resolve_workflow_yaml_by_id(wf_id).ok_or_else(|| {
                    ApiError::BadRequest(format!(
                        "configured default workflow `{wf_id}` on project `{}` is not available in the active workflow catalog",
                        req.project_id
                    ))
                })?;
                Some(yaml)
            }
        }
    };

    let started = state
        .engine
        .start_requirement(
            &state.store,
            StartRequirementInput {
                project_id: req.project_id,
                title: req.title,
                description: req.description,
                target_repo_ids: req.target_repo_ids,
                work_kind: req.work_kind,
                workflow_yaml: effective_workflow_yaml,
                workflow_preset: req.workflow_preset,
                workflow_params: req.workflow_params.unwrap_or_default(),
                harness_id: req_harness_id,
                node_id: req_node_id,
                node_group_id: req_node_group_id,
                parent_run_id: req_parent_run_id,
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

// ---- RFC-006 Phase 1: Pure Queued Intake Backlog, Batch Import, Patch, Start & Feedback Promotion ----

#[derive(Debug, Default, Deserialize)]
struct ListRequirementsQuery {
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    source: Option<String>,
}

fn slugify_requirement_title(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "req".to_string()
    } else {
        trimmed.to_string()
    }
}

fn normalize_requirement_labels(labels: &[String]) -> ApiResult<Vec<String>> {
    if labels.len() > 32 {
        return Err(ApiError::BadRequest(
            "requirements may specify at most 32 labels".into(),
        ));
    }
    let mut out = Vec::with_capacity(labels.len());
    for raw in labels {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(|c| c.is_control()) {
            return Err(ApiError::BadRequest(
                "each label must be 1..=64 non-control characters".into(),
            ));
        }
        if !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    Ok(out)
}

fn validate_external_ref(
    raw: Option<ExternalRequirementRef>,
) -> ApiResult<Option<ExternalRequirementRef>> {
    let Some(mut er) = raw else {
        return Ok(None);
    };
    er.source_plugin = er.source_plugin.trim().to_string();
    validate_safe_id(&er.source_plugin, "external_ref.source_plugin")?;
    er.external_id = er.external_id.trim().to_string();
    if er.external_id.is_empty()
        || er.external_id.len() > 200
        || er.external_id.chars().any(|c| c.is_control())
    {
        return Err(ApiError::BadRequest(
            "external_ref.external_id must be 1..=200 non-control characters".into(),
        ));
    }
    er.external_key = er
        .external_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref k) = er.external_key
        && (k.len() > 120 || k.chars().any(|c| c.is_control()))
    {
        return Err(ApiError::BadRequest(
            "external_ref.external_key must be <= 120 non-control characters".into(),
        ));
    }
    er.external_url = er
        .external_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref u) = er.external_url
        && !crate::config_dir::is_valid_http_url(u)
    {
        return Err(ApiError::BadRequest(
            "external_ref.external_url must be a valid http:// or https:// URL without credentials"
                .into(),
        ));
    }
    Ok(Some(er))
}

fn validate_external_metadata_json(raw: Option<String>) -> ApiResult<Option<String>> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 16_384 {
        return Err(ApiError::BadRequest(
            "external_metadata_json exceeds 16384 bytes".into(),
        ));
    }
    let _: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
        ApiError::BadRequest(format!("external_metadata_json must be valid JSON: {e}"))
    })?;
    Ok(Some(trimmed.to_string()))
}

fn build_queued_requirement_from_request(
    store: &factory_store::FactoryStore,
    req: CreateRequirementRequest,
    now_ms: i64,
) -> ApiResult<(Requirement, bool)> {
    let title = req.title.trim().to_string();
    if title.is_empty() || title.len() > 300 {
        return Err(ApiError::BadRequest(
            "requirement title must be 1..=300 non-empty characters".into(),
        ));
    }
    let description = req.description.trim().to_string();
    if description.len() > 65_536 {
        return Err(ApiError::BadRequest(
            "requirement description exceeds 65536 bytes".into(),
        ));
    }
    let proj_sel = req.project_id.trim();
    let project = store
        .list_projects()?
        .into_iter()
        .find(|p| p.id == proj_sel || p.slug == proj_sel)
        .ok_or_else(|| ApiError::NotFound(format!("project `{proj_sel}`")))?;

    let all_proj_repos: Vec<Repository> = store
        .list_repositories()?
        .into_iter()
        .filter(|r| r.project_id == project.id)
        .collect();
    let mut target_repo_ids = Vec::with_capacity(req.target_repo_ids.len());
    for sel in &req.target_repo_ids {
        let found = all_proj_repos
            .iter()
            .find(|r| r.id == *sel || r.slug == *sel)
            .ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "repository `{sel}` not found in project `{}`",
                    project.slug
                ))
            })?;
        if !target_repo_ids.contains(&found.id) {
            target_repo_ids.push(found.id.clone());
        }
    }

    let labels = normalize_requirement_labels(&req.labels)?;
    let external_ref = validate_external_ref(req.external_ref)?;
    let external_metadata_json = validate_external_metadata_json(req.external_metadata_json)?;
    let preferred_workflow_id = req
        .preferred_workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref wf_id) = preferred_workflow_id {
        validate_safe_id(wf_id, "preferred_workflow_id")?;
    }
    let preferred_harness_id = req
        .preferred_harness_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref hid) = preferred_harness_id {
        validate_safe_id(hid, "preferred_harness_id")?;
        if hid != DEFAULT_HARNESS_ID && store.get_harness_profile(hid)?.is_none() {
            return Err(ApiError::BadRequest(format!(
                "unknown preferred_harness_id `{hid}`"
            )));
        }
    }

    let req_uuid = Uuid::new_v4().simple().to_string();
    let req_id = format!("req-{req_uuid}");
    let req_slug = format!("{}-{}", slugify_requirement_title(&title), &req_uuid[..8]);
    let workflow_family = preferred_workflow_id
        .as_deref()
        .and_then(factory_engine::load_builtin_workflow_yaml)
        .and_then(|y| factory_engine::parse_and_validate_workflow_v2(y).ok())
        .map(|s| s.workflow_family)
        .unwrap_or_else(|| "feature-sdlc".to_string());

    let explicit_or_inferred = req
        .work_kind
        .or_else(|| RequirementWorkKind::infer_from_labels(&labels));
    let has_work_kind = explicit_or_inferred.is_some();
    let work_kind = explicit_or_inferred.unwrap_or_default();

    Ok((
        Requirement {
            ephemeral: false,
            id: req_id,
            project_id: project.id,
            slug: req_slug,
            title,
            description,
            target_repo_ids,
            workflow_family,
            status: RequirementStatus::Queued,
            external_ref,
            work_kind,
            priority: req.priority,
            labels,
            preferred_workflow_id,
            preferred_workflow_params: req.preferred_workflow_params.unwrap_or_default(),
            preferred_harness_id,
            external_metadata_json,
            created_at_ms: now_ms,
        },
        has_work_kind,
    ))
}

async fn post_create_requirement(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<CreateRequirementRequest>, JsonRejection>,
) -> ApiResult<Json<CreateRequirementResponse>> {
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    // P1 #1: Serialize deduplicating external_ref upserts against concurrent `start` / `patch`!
    let existing_lock_id = if let Some(ref er) = req.external_ref {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let proj_sel = req.project_id.trim();
        let proj_id = store
            .list_projects()?
            .into_iter()
            .find(|p| p.id == proj_sel || p.slug == proj_sel)
            .map(|p| p.id);
        proj_id.and_then(|pid| {
            store
                .list_requirements()
                .ok()?
                .into_iter()
                .find(|r| {
                    r.project_id == pid
                        && r.external_ref.as_ref().is_some_and(|e| {
                            e.source_plugin == er.source_plugin.trim()
                                && e.external_id == er.external_id.trim()
                        })
                })
                .map(|r| r.id)
        })
    } else {
        None
    };
    let _req_guard = if let Some(ref eid) = existing_lock_id {
        Some(state.requirement_lock(eid)?.lock_owned().await)
    } else {
        None
    };
    let (requirement, deduped, updated) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let (candidate, has_work_kind) =
            build_queued_requirement_from_request(&store, req, now_ms)?;
        store.enqueue_or_upsert_requirement_with_kind_atomic(&candidate, has_work_kind, false)?
    };
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: if deduped {
            "requirement_upserted".into()
        } else {
            "requirement_queued".into()
        },
        ts_ms: now_ms,
    });
    Ok(Json(CreateRequirementResponse {
        requirement,
        deduped,
        updated,
    }))
}

async fn post_import_requirements(
    State(state): State<Arc<AppState>>,
    token: Option<Extension<VerifiedToken>>,
    payload: Result<Json<ImportRequirementsRequest>, JsonRejection>,
) -> ApiResult<Json<ImportRequirementsResponse>> {
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    // P0 #2: Scoped `intake:write` tokens are strictly restricted to Queued requirements and MUST
    // NEVER force mutations to Active/Completed/Archived requirements!
    if token.is_some_and(|t| !t.has_scope(TokenScope::Admin)) && req.force_update_non_queued {
        return Err(ApiError::Forbidden(
            "scoped bearer tokens cannot set `force_update_non_queued=true` (only Queued requirements may be modified)".into(),
        ));
    }
    if req.items.len() > 500 {
        return Err(ApiError::BadRequest(
            "batch import accepts at most 500 items per request".into(),
        ));
    }
    let now_ms = chrono::Utc::now().timestamp_millis();
    // P1 #1: Collect and acquire per-requirement locks in deterministic sorted order for any
    // matching existing `external_ref` items so batch imports serialize cleanly against `start`/`patch`!
    let matched_ids: Vec<String> = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let projects = store.list_projects()?;
        let existing_reqs = store.list_requirements()?;
        let mut ids = std::collections::BTreeSet::new();
        for item in &req.items {
            if let Some(ref er) = item.external_ref {
                let proj_sel = item.project_id.trim();
                if let Some(proj) = projects
                    .iter()
                    .find(|p| p.id == proj_sel || p.slug == proj_sel)
                {
                    for existing in &existing_reqs {
                        if existing.project_id == proj.id
                            && existing.external_ref.as_ref().is_some_and(|e| {
                                e.source_plugin == er.source_plugin.trim()
                                    && e.external_id == er.external_id.trim()
                            })
                        {
                            ids.insert(existing.id.clone());
                        }
                    }
                }
            }
        }
        ids.into_iter().collect()
    };
    let mut _req_guards = Vec::with_capacity(matched_ids.len());
    for id in &matched_ids {
        _req_guards.push(state.requirement_lock(id)?.lock_owned().await);
    }

    let mut created = 0usize;
    let mut updated = 0usize;
    let mut skipped = 0usize;
    let mut out_items = Vec::with_capacity(req.items.len());
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        // Pre-validate every item BEFORE mutating so partial bad batches fail cleanly!
        let mut candidates = Vec::with_capacity(req.items.len());
        for item in req.items {
            candidates.push(build_queued_requirement_from_request(&store, item, now_ms)?);
        }
        for (candidate, has_work_kind) in candidates {
            let (requirement, deduped, was_updated) = store
                .enqueue_or_upsert_requirement_with_kind_atomic(
                    &candidate,
                    has_work_kind,
                    req.force_update_non_queued,
                )?;
            if !deduped {
                created += 1;
            } else if was_updated {
                updated += 1;
            } else {
                skipped += 1;
            }
            out_items.push(CreateRequirementResponse {
                requirement,
                deduped,
                updated: was_updated,
            });
        }
    }
    if created > 0 || updated > 0 {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "requirements_imported".into(),
            ts_ms: now_ms,
        });
    }
    Ok(Json(ImportRequirementsResponse {
        created,
        updated,
        skipped,
        items: out_items,
    }))
}

/// Deterministic canonical JSON stringification (recursively sorts object keys) for tracker cursor scope hashing.
fn canonical_json_string(val: &serde_json::Value) -> String {
    match val {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                out.push_str(&canonical_json_string(&map[k]));
            }
            out.push('}');
            out
        }
        serde_json::Value::Array(arr) => {
            let mut out = String::from("[");
            for (i, v) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json_string(v));
            }
            out.push(']');
            out
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".into()),
    }
}

/// Vendor-neutral external tracker sync (`POST /api/requirements/sync-tracker`, RFC-006 Phase 4/5).
/// Invokes ONLY pre-registered coordinator tracker plugins (`TrackerPlugin::poll_issues`) and
/// feeds results through the exact same idempotent `Queued` intake pipeline (0 worktrees, 0 tokens!).
async fn post_sync_tracker_requirements(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<SyncTrackerRequest>, JsonRejection>,
) -> ApiResult<Json<SyncTrackerResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "external tracker sync is disabled in standalone --demo mode".into(),
        ));
    }
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    if let Some(lim) = req.limit
        && (lim == 0 || lim > 500)
    {
        return Err(ApiError::BadRequest(format!(
            "sync limit must be between 1 and 500 (got {lim})"
        )));
    }
    let plugin_id = req
        .plugin_id
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    validate_safe_id(&plugin_id, "plugin_id")?;
    let plugin = state.tracker_plugin(&plugin_id).ok_or_else(|| {
        let avail = state.list_tracker_plugin_ids();
        ApiError::NotFound(format!(
            "tracker plugin `{plugin_id}` is not installed or configured on this coordinator (available: {avail:?})"
        ))
    })?;

    let scope_key = factory_memory::sha256_hex(canonical_json_string(&req.config).as_bytes());
    let project_id = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let proj_sel = req.project_id.trim();
        store
            .list_projects()?
            .into_iter()
            .find(|p| p.id == proj_sel || p.slug == proj_sel)
            .ok_or_else(|| ApiError::NotFound(format!("project `{proj_sel}`")))?
            .id
    };

    // P1 #4 & Pass 6 P1: Serialize sync end-to-end at `(project_id, plugin_id)` granularity
    // (while keeping per-config `scope_key` cursors in SQLite!) so even two overlapping filter
    // scopes returning the same upstream issue NEVER overwrite a newer snapshot with a stale one!
    let sync_lock_key = format!("{project_id}:{plugin_id}");
    let _sync_guard = state.tracker_sync_lock(&sync_lock_key)?.lock_owned().await;

    let prior_cursor = if req.reset_cursor {
        String::new()
    } else {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .get_tracker_sync_cursor(&project_id, &plugin_id, &scope_key)?
            .unwrap_or_default()
    };

    let poll_resp = plugin
        .poll_issues(&factory_plugins::TrackerPollIssuesRequest {
            cursor_json: prior_cursor,
            limit: req.limit,
            config: req.config.clone(),
        })
        .await
        .map_err(|e| ApiError::BadRequest(format!("tracker plugin `{plugin_id}` error: {e}")))?;

    if poll_resp.issues.len() > 500 {
        return Err(ApiError::BadRequest(
            "tracker plugin returned more than 500 issues in a single poll".into(),
        ));
    }
    if let Some(cap) = req.limit
        && poll_resp.issues.len() > cap as usize
    {
        return Err(ApiError::BadRequest(format!(
            "tracker plugin `{plugin_id}` returned {} issues, exceeding requested limit {cap}",
            poll_resp.issues.len()
        )));
    }

    let fetched = poll_resp.issues.len();
    let create_reqs: Vec<CreateRequirementRequest> = poll_resp
        .issues
        .into_iter()
        .map(|issue| {
            let target_repo_ids = if !issue.target_repo_slugs.is_empty() {
                issue.target_repo_slugs
            } else {
                req.target_repo_ids.clone()
            };
            let preferred_workflow_id = issue
                .preferred_workflow_id
                .or_else(|| req.preferred_workflow_id.clone());
            CreateRequirementRequest {
                project_id: project_id.clone(),
                title: issue.title,
                description: issue.description,
                target_repo_ids,
                work_kind: None,
                priority: issue.priority.unwrap_or_default(),
                labels: issue.labels,
                preferred_workflow_id,
                preferred_harness_id: None,
                external_ref: Some(ExternalRequirementRef {
                    source_plugin: plugin_id.clone(),
                    external_id: issue.external_id,
                    external_key: if issue.external_key.trim().is_empty() {
                        None
                    } else {
                        Some(issue.external_key)
                    },
                    external_url: issue.external_url,
                }),
                external_metadata_json: issue.metadata_json.map(|v| v.to_string()),
                preferred_workflow_params: None,
            }
        })
        .collect();

    let now_ms = chrono::Utc::now().timestamp_millis();

    // Serialize against concurrent `start`/`patch` on any matching existing Requirements
    let matched_ids: Vec<String> = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let existing_reqs = store.list_requirements()?;
        let mut ids = std::collections::BTreeSet::new();
        for item in &create_reqs {
            if let Some(ref er) = item.external_ref {
                for existing in &existing_reqs {
                    if existing.project_id == project_id
                        && existing.external_ref.as_ref().is_some_and(|e| {
                            e.source_plugin == er.source_plugin && e.external_id == er.external_id
                        })
                    {
                        ids.insert(existing.id.clone());
                    }
                }
            }
        }
        ids.into_iter().collect()
    };
    let mut _req_guards = Vec::with_capacity(matched_ids.len());
    for id in &matched_ids {
        _req_guards.push(state.requirement_lock(id)?.lock_owned().await);
    }

    let mut created = 0usize;
    let mut updated = 0usize;
    let mut skipped = 0usize;
    let mut out_items = Vec::with_capacity(create_reqs.len());

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let mut candidates = Vec::with_capacity(create_reqs.len());
        for item in create_reqs {
            candidates.push(build_queued_requirement_from_request(&store, item, now_ms)?);
        }

        if req.dry_run {
            // P2 #9: Use the EXACT shared `merge_requirement_for_upsert` helper AND overlay map
            // so dry-run previews match live upsert semantics 1:1 (including omitted optional
            // fields, `external_ref` URL/key changes, and duplicate `external_id`s within one poll!).
            let mut by_ext: std::collections::BTreeMap<(String, String), Requirement> = store
                .list_requirements()?
                .into_iter()
                .filter(|r| r.project_id == project_id)
                .filter_map(|r| {
                    let er = r.external_ref.as_ref()?;
                    Some(((er.source_plugin.clone(), er.external_id.clone()), r))
                })
                .collect();
            for (cand, has_work_kind) in candidates {
                let key_opt = cand
                    .external_ref
                    .as_ref()
                    .map(|er| (er.source_plugin.clone(), er.external_id.clone()));
                if let Some(key) = key_opt {
                    if let Some(ex) = by_ext.get(&key) {
                        let (merged, changed) =
                            factory_store::merge_requirement_for_upsert_with_kind(
                                ex,
                                &cand,
                                has_work_kind,
                                false,
                            );
                        if changed {
                            updated += 1;
                            by_ext.insert(key, merged.clone());
                            out_items.push(merged);
                        } else {
                            skipped += 1;
                            out_items.push(ex.clone());
                        }
                    } else {
                        created += 1;
                        by_ext.insert(key, cand.clone());
                        out_items.push(cand);
                    }
                } else {
                    created += 1;
                    out_items.push(cand);
                }
            }
        } else {
            for (candidate, has_work_kind) in candidates {
                let (requirement, deduped, was_updated) = store
                    .enqueue_or_upsert_requirement_with_kind_atomic(
                        &candidate,
                        has_work_kind,
                        false,
                    )?;
                if !deduped {
                    created += 1;
                } else if was_updated {
                    updated += 1;
                } else {
                    skipped += 1;
                }
                out_items.push(requirement);
            }
            if !poll_resp.next_cursor_json.trim().is_empty() {
                store.upsert_tracker_sync_cursor(
                    &project_id,
                    &plugin_id,
                    &scope_key,
                    &poll_resp.next_cursor_json,
                    now_ms,
                )?;
            }
        }
    }

    if !req.dry_run && (created > 0 || updated > 0) {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "tracker_synced".into(),
            ts_ms: now_ms,
        });
    }

    Ok(Json(SyncTrackerResponse {
        ok: true,
        plugin_id,
        dry_run: req.dry_run,
        fetched,
        created,
        updated,
        skipped,
        next_cursor_json: poll_resp.next_cursor_json,
        items: out_items,
    }))
}

/// Explicitly post an idempotent PR link comment back to a Requirement's originating tracker issue
/// (`POST /api/requirements/{id}/comment-pr-link`, RFC-006 Phase 4/5). Requires loopback or admin.
async fn post_comment_tracker_pr_link(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    payload: Result<Json<CommentTrackerPrLinkRequest>, JsonRejection>,
) -> ApiResult<Json<CommentTrackerPrLinkResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "tracker PR-link comments are disabled in standalone --demo mode".into(),
        ));
    }
    validate_safe_id(&id, "requirement_id")?;
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let pr_url = req.pr_url.trim().to_string();
    if !pr_url.starts_with("https://") || !is_valid_credential_free_http_url(&pr_url) {
        return Err(ApiError::BadRequest(
            "pr_url must be a credential-free https:// URL without query/fragment".into(),
        ));
    }

    let ext_ref = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let requirement = store
            .get_requirement(&id)?
            .ok_or_else(|| ApiError::NotFound(format!("requirement `{id}`")))?;
        requirement.external_ref.ok_or_else(|| {
            ApiError::BadRequest(format!(
                "requirement `{id}` has no external_ref (not imported from an external tracker)"
            ))
        })?
    };

    let plugin_id = ext_ref.source_plugin.trim().to_ascii_lowercase();
    validate_safe_id(&plugin_id, "source_plugin")?;
    let plugin = state.tracker_plugin(&plugin_id).ok_or_else(|| {
        ApiError::NotFound(format!(
            "tracker plugin `{plugin_id}` is not installed or configured on this coordinator"
        ))
    })?;

    // P1 #5: Serialize PR-link comments per `(plugin_id, external_id, pr_url)` around the entire
    // read-marker + post-comment cycle so concurrent identical requests NEVER post duplicate comments!
    let comment_lock_key = format!("{plugin_id}:{}:{pr_url}", ext_ref.external_id);
    let _comment_guard = state
        .tracker_comment_lock(&comment_lock_key)?
        .lock_owned()
        .await;

    let resp = plugin
        .comment_pr_link(&factory_plugins::TrackerCommentPrLinkRequest {
            external_id: ext_ref.external_id.clone(),
            external_key: ext_ref
                .external_key
                .unwrap_or_else(|| ext_ref.external_id.clone()),
            pr_url,
            pr_number: req.pr_number,
            repo_slug: req.repo_slug,
            run_id: req.run_id,
            change_slug: req.change_slug,
            config: req.config,
        })
        .await
        .map_err(|e| ApiError::BadRequest(format!("tracker plugin `{plugin_id}` error: {e}")))?;

    Ok(Json(CommentTrackerPrLinkResponse {
        ok: true,
        plugin_id,
        commented: resp.commented,
        already_linked: resp.already_linked,
        comment_url: resp.comment_url,
    }))
}

async fn get_requirements(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListRequirementsQuery>,
) -> ApiResult<Json<ListRequirementsResponse>> {
    let status_filter: Option<RequirementStatus> = match query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => Some(
            serde_json::from_str::<RequirementStatus>(&format!("\"{raw}\"")).map_err(|_| {
                ApiError::BadRequest(format!(
                    "unknown requirement status `{raw}` (expected queued, active, waiting_for_human, completed, archived)"
                ))
            })?,
        ),
    };
    let label_filter = query
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let source_filter = query
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let requirements = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let project_id_filter: Option<String> = match query
            .project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None => None,
            Some(sel) => Some(
                store
                    .list_projects()?
                    .into_iter()
                    .find(|p| p.id == sel || p.slug == sel)
                    .map(|p| p.id)
                    .unwrap_or_else(|| sel.to_string()),
            ),
        };
        store
            .list_requirements()?
            .into_iter()
            .filter(|r| {
                if let Some(ref pid) = project_id_filter
                    && r.project_id != *pid
                {
                    return false;
                }
                if let Some(st) = status_filter
                    && r.status != st
                {
                    return false;
                }
                if let Some(lbl) = label_filter
                    && !r.labels.iter().any(|l| l == lbl)
                {
                    return false;
                }
                if let Some(src) = source_filter
                    && r.external_ref.as_ref().map(|e| e.source_plugin.as_str()) != Some(src)
                {
                    return false;
                }
                true
            })
            .collect()
    };
    Ok(Json(ListRequirementsResponse { requirements }))
}

async fn patch_requirement(
    State(state): State<Arc<AppState>>,
    Path(requirement_id): Path<String>,
    payload: Result<Json<PatchRequirementRequest>, JsonRejection>,
) -> ApiResult<Json<Requirement>> {
    validate_safe_id(&requirement_id, "requirement_id")?;
    let req_lock = state.requirement_lock(&requirement_id)?;
    let _req_guard = req_lock.lock().await;
    let Json(mut patch) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    if let Some(ref title) = patch.title
        && (title.trim().is_empty() || title.trim().len() > 300)
    {
        return Err(ApiError::BadRequest(
            "requirement title must be 1..=300 non-empty characters".into(),
        ));
    }
    if let Some(ref desc) = patch.description
        && desc.trim().len() > 65_536
    {
        return Err(ApiError::BadRequest(
            "requirement description exceeds 65536 bytes".into(),
        ));
    }
    if let Some(ref labels) = patch.labels {
        patch.labels = Some(normalize_requirement_labels(labels)?);
    }
    if let Some(Some(ref wf_id)) = patch.preferred_workflow_id {
        let trimmed = wf_id.trim();
        if !trimmed.is_empty() {
            validate_safe_id(trimmed, "preferred_workflow_id")?;
        }
    }
    if let Some(Some(ref hid)) = patch.preferred_harness_id {
        let trimmed = hid.trim();
        if !trimmed.is_empty() {
            validate_safe_id(trimmed, "preferred_harness_id")?;
        }
    }

    let updated = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let existing = store
            .get_requirement(&requirement_id)?
            .ok_or_else(|| ApiError::NotFound(format!("requirement `{requirement_id}`")))?;
        if let Some(ref raw_repos) = patch.target_repo_ids {
            let proj_repos: Vec<Repository> = store
                .list_repositories()?
                .into_iter()
                .filter(|r| r.project_id == existing.project_id)
                .collect();
            let mut resolved = Vec::with_capacity(raw_repos.len());
            for sel in raw_repos {
                let found = proj_repos
                    .iter()
                    .find(|r| r.id == *sel || r.slug == *sel)
                    .ok_or_else(|| {
                        ApiError::BadRequest(format!(
                            "repository `{sel}` not found in project `{}`",
                            existing.project_id
                        ))
                    })?;
                if !resolved.contains(&found.id) {
                    resolved.push(found.id.clone());
                }
            }
            patch.target_repo_ids = Some(resolved);
        }
        if let Some(Some(ref hid)) = patch.preferred_harness_id {
            let trimmed = hid.trim();
            if !trimmed.is_empty()
                && trimmed != DEFAULT_HARNESS_ID
                && store.get_harness_profile(trimmed)?.is_none()
            {
                return Err(ApiError::BadRequest(format!(
                    "unknown preferred_harness_id `{trimmed}`"
                )));
            }
        }
        store.patch_queued_requirement(&requirement_id, &patch)?
    };

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "requirement_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(updated))
}

/// List the operator comments recorded for one Run (feedback `fb-37dc8f1d`).
async fn get_run_comments(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
) -> ApiResult<Json<ListRunCommentsResponse>> {
    validate_safe_id(&run_id, "run_id")?;
    let comments = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        if store.list_runs()?.iter().all(|r| r.id != run_id) {
            return Err(ApiError::NotFound(format!("run `{run_id}`")));
        }
        store.list_run_comments(Some(&run_id))?
    };
    Ok(Json(ListRunCommentsResponse { comments }))
}

/// Add an operator comment to a Run; later harness stages receive every comment in their prompt.
async fn post_run_comment(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
    Json(req): Json<CreateRunCommentRequest>,
) -> ApiResult<Json<RunComment>> {
    validate_safe_id(&run_id, "run_id")?;
    let body = req.body.trim();
    if body.is_empty() {
        return Err(ApiError::BadRequest(
            "comment body must not be empty".into(),
        ));
    }
    if body.chars().count() > FactoryStore::MAX_RUN_COMMENT_CHARS {
        return Err(ApiError::BadRequest(format!(
            "comment body exceeds {} characters",
            FactoryStore::MAX_RUN_COMMENT_CHARS
        )));
    }
    if body.starts_with("[steer:") || body.starts_with("[handback]") {
        return Err(ApiError::BadRequest(
            "prefixes `[steer:` and `[handback]` are reserved for system-recorded steering/handback audit entries".into(),
        ));
    }
    if let Some(ref attempt_id) = req.attempt_id
        && !attempt_id.trim().is_empty()
    {
        validate_safe_id(attempt_id.trim(), "attempt_id")?;
    }
    if let Some(ref stage_id) = req.stage_id
        && !stage_id.trim().is_empty()
    {
        validate_safe_id(stage_id.trim(), "stage_id")?;
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    let (requirement_id, stage_id, attempt_id) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let run = store
            .list_runs()?
            .into_iter()
            .find(|r| r.id == run_id)
            .ok_or_else(|| ApiError::NotFound(format!("run `{run_id}`")))?;
        let attempt: Option<StageAttempt> = match req.attempt_id.as_deref().map(str::trim) {
            Some(attempt_id) if !attempt_id.is_empty() => Some(
                store
                    .list_stage_attempts(Some(&run_id))?
                    .into_iter()
                    .find(|a| a.id == attempt_id)
                    .ok_or_else(|| {
                        ApiError::NotFound(format!(
                            "stage attempt `{attempt_id}` on run `{run_id}`"
                        ))
                    })?,
            ),
            _ => None,
        };
        let stage_id = match attempt.as_ref() {
            // When an attempt is bound, its stage ID is authoritative: an explicit but different
            // `stage_id` is rejected instead of silently mislabeling prompt provenance.
            Some(a) => match req
                .stage_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(explicit) if explicit != a.stage_id => {
                    return Err(ApiError::BadRequest(format!(
                        "stage_id `{explicit}` does not match stage attempt `{}` (stage `{}`)",
                        a.id, a.stage_id
                    )));
                }
                _ => Some(a.stage_id.clone()),
            },
            None => req
                .stage_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| Some(run.current_stage.clone())),
        };
        let attempt_id = attempt.as_ref().map(|a| a.id.clone());
        Ok::<_, ApiError>((run.requirement_id, stage_id, attempt_id))
    }?;

    let comment = RunComment {
        id: format!("rc-{}", Uuid::new_v4().simple()),
        run_id: run_id.clone(),
        requirement_id,
        stage_id,
        attempt_id,
        body: body.to_string(),
        created_at_ms: now_ms,
    };
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.insert_run_comment(&comment)?;
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "run_comment_created".into(),
        ts_ms: now_ms,
    });
    Ok(Json(comment))
}

/// Deliver a best-effort `Abort` command to EVERY live harness pane of a Run (workflow v2 may run
/// concurrent Change-scoped harnesses) and report dispatches/failures honestly.
async fn abort_live_harnesses(
    state: &AppState,
    run_id: &str,
    reason: &str,
    include_already_aborted: bool,
) -> (usize, Vec<String>) {
    if state.demo_mode {
        return (0, Vec::new());
    }
    let (live, uncontactable, enumeration_errors): (
        Vec<(String, MuxHandle)>,
        Vec<String>,
        Vec<String>,
    ) = match state.store.lock() {
        Ok(store) => match store.list_stage_attempts(Some(run_id)) {
            Ok(attempts) => {
                // A non-terminal attempt whose spawn was started (or admitted) but which never
                // persisted a mux handle may still hold a live process — report it explicitly
                // instead of silently dropping it from the abort fan-out.
                let (uncontactable, enumeration_errors) =
                    match store.list_started_spawn_attempt_ids(run_id) {
                        Ok(spawned) => (spawned, Vec::new()),
                        Err(e) => (
                            Vec::new(),
                            vec![format!(
                                "cannot enumerate ambiguous spawns for `{run_id}`: {e}"
                            )],
                        ),
                    };
                let live = attempts
                    .into_iter()
                    .filter(|a| {
                        // Post-commit sweeps must also re-reach attempts the closure just aborted
                        // (their pane may have finalized its handle after the first sweep).
                        if is_attempt_completed_or_terminal(a) {
                            include_already_aborted && a.status == StageAttemptStatus::Aborted
                        } else {
                            true
                        }
                    })
                    .filter_map(|a| a.mux_handle.map(|h| (a.id, h)))
                    .collect();
                (live, uncontactable, enumeration_errors)
            }
            Err(e) => {
                let msg = format!("cannot enumerate live attempts for `{run_id}`: {e}");
                tracing::warn!("{msg}");
                return (0, vec![msg]);
            }
        },
        Err(_) => {
            return (
                0,
                vec!["store mutex poisoned while enumerating live attempts".to_string()],
            );
        }
    };
    let mut dispatched = 0usize;
    let mut failures: Vec<String> = enumeration_errors;
    failures.extend(uncontactable.into_iter().map(|attempt_id| {
        format!(
            "attempt `{attempt_id}` had its spawn started but has no mux handle; it may still be running and could not be stopped"
        )
    }));
    for (attempt_id, handle) in live {
        match state
            .dispatch_inbox_command(
                &attempt_id,
                &handle,
                HarnessCommand::Abort {
                    reason: reason.to_string(),
                    close_run: true,
                },
            )
            .await
        {
            Ok(_) => dispatched += 1,
            Err(err) => {
                let msg = format!("abort dispatch to `{attempt_id}` failed: {err}");
                tracing::warn!("{msg}");
                failures.push(msg);
            }
        }
    }
    (dispatched, failures)
}

/// Validate an operator-supplied closure reason before ANY mutation happens.
///
/// Bounds the fully formatted comment (`"<label>: <reason>"`) so the stored comment can never be
/// rejected by the store after the closure already committed.
fn validate_close_reason(reason: Option<&str>, label: &str) -> ApiResult<Option<String>> {
    let Some(raw) = reason else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let budget = FactoryStore::MAX_RUN_COMMENT_CHARS - label.chars().count() - 2;
    if trimmed.chars().count() > budget {
        return Err(ApiError::BadRequest(format!(
            "reason exceeds {budget} characters (reserving room for the `{label}: ` prefix)"
        )));
    }
    Ok(Some(trimmed.to_string()))
}

/// Loopback-only: restore an archived Requirement that never started a Run.
async fn post_unarchive_requirement(
    State(state): State<Arc<AppState>>,
    Path(requirement_id): Path<String>,
) -> ApiResult<Json<UnarchiveRequirementResponse>> {
    validate_safe_id(&requirement_id, "requirement_id")?;
    let req_lock = state.requirement_lock(&requirement_id)?;
    let _req_guard = req_lock.lock().await;
    let requirement = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?
        .unarchive_queued_requirement_atomic(&requirement_id)?;
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "requirement_unarchived".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(UnarchiveRequirementResponse {
        ok: true,
        requirement,
    }))
}

/// Archive a Requirement on ANY human step (including a stable final `completed` Run) and, when its
/// Run is still live, stop every live harness and cancel that Run (feedback `fb-6fa47fc4`).
async fn post_archive_requirement(
    State(state): State<Arc<AppState>>,
    Path(requirement_id): Path<String>,
    payload: Option<Json<CloseRunRequest>>,
) -> ApiResult<Json<CloseRunResponse>> {
    validate_safe_id(&requirement_id, "requirement_id")?;
    let reason = validate_close_reason(
        payload.as_ref().and_then(|Json(p)| p.reason.as_deref()),
        "archived",
    )?;
    let req_lock = state.requirement_lock(&requirement_id)?;
    let _req_guard = req_lock.lock().await;

    // Resolve the target Run, then hold its Run lock so closure serializes against recovery,
    // gate advancement and in-flight harness launches.
    let target_run_id = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let requirement = store
            .get_requirement(&requirement_id)?
            .ok_or_else(|| ApiError::NotFound(format!("requirement `{requirement_id}`")))?;
        let latest = store
            .list_runs()?
            .into_iter()
            .filter(|r| r.requirement_id == requirement_id)
            .max_by_key(|r| (r.updated_at_ms, r.created_at_ms, r.id.clone()));
        // Reject before dispatching any live harness aborts.
        if requirement.ephemeral || latest.as_ref().is_some_and(|r| r.ephemeral) {
            return Err(factory_store::StoreError::EphemeralArchive.into());
        }
        latest.map(|r| r.id)
    };
    let _run_guard_owned;
    let _run_guard = match target_run_id.as_deref() {
        Some(run_id) => {
            _run_guard_owned = state.run_lock(run_id)?.lock_owned().await;
            Some(&_run_guard_owned)
        }
        None => None,
    };

    let (dispatched, archive_dispatch_failures) = match target_run_id.as_deref() {
        Some(run_id) => {
            abort_live_harnesses(
                &state,
                run_id,
                reason.as_deref().unwrap_or("operator_archive"),
                false,
            )
            .await
        }
        None => (0, Vec::new()),
    };

    let now_ms = chrono::Utc::now().timestamp_millis();
    let outcome = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let reason_arg = reason.as_deref().map(|r| ("archived", r));
        store.close_run_and_archive_requirement_with_reason(
            &requirement_id,
            target_run_id.as_deref(),
            reason_arg,
            now_ms,
        )?
    };
    // Post-commit sweep for harnesses that finalized their mux handle during closure.
    let mut archive_dispatch_failures = archive_dispatch_failures;
    if let Some(run_id) = outcome.run_id.as_deref() {
        let (late_dispatched, mut late_failures) = abort_live_harnesses(
            &state,
            run_id,
            reason.as_deref().unwrap_or("operator_archive"),
            true,
        )
        .await;
        if late_dispatched > 0 {
            tracing::info!(
                "post-archive sweep aborted {late_dispatched} late-finalized harness(es) for `{run_id}`"
            );
        }
        archive_dispatch_failures.append(&mut late_failures);
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "requirement_archived".into(),
        ts_ms: now_ms,
    });
    tracing::info!(
        "archived requirement `{requirement_id}` (run={:?}, dispatched_aborts={dispatched})",
        outcome.run_id
    );
    Ok(Json(CloseRunResponse {
        ok: true,
        run_id: outcome.run_id,
        requirement_id,
        requirement_status: RequirementStatus::Archived,
        cancelled_gates: outcome.cancelled_gates,
        aborted_attempts: outcome.aborted_attempts,
        run_cancelled: outcome.run_cancelled,
        dispatch_failures: archive_dispatch_failures,
    }))
}

/// Abort a Run from ANY step — including a human gate where no live Pi/mux handle exists
/// (feedback `fb-5d70e3ee`). Stops every live harness, then atomically cancels the Run and
/// archives its Requirement.
/// Mid-run `"Stack Next Change Now"` promotion (`POST /api/runs/{run_id}/stack-next`, Track 2C).
/// Upgrades active Plan `delivery_override_json` to `stacked`, promotes Queued successor Changes,
/// records an audit comment, and immediately dispatches Change N+1.
/// Loopback or operator (`demo_mode` rejected; serialized under `state.run_lock`).
async fn post_stack_next_run(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
) -> ApiResult<Json<PromoteRunToStackedResponse>> {
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "cannot promote stacked delivery while daemon is in demo mode".into(),
        ));
    }
    validate_safe_id(&run_id, "run_id")?;
    let run_lock = state.run_lock(&run_id)?;
    let _guard = run_lock.lock().await;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let resp = state
        .engine
        .promote_run_to_stacked_now(&state.store, &run_id, now_ms)
        .await?;
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "run_promoted_stacked".into(),
        ts_ms: now_ms,
    });
    Ok(Json(resp))
}

/// Toggle per-Run opt-in `"Auto-Merge Stack When Green"` (`PUT /api/runs/{run_id}/auto-merge`, Track 2C).
/// Loopback or operator (`demo_mode` rejected; serialized under `state.run_lock`).
async fn put_run_auto_merge(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
    Json(req): Json<UpdateRunAutoMergeRequest>,
) -> ApiResult<Json<UpdateRunAutoMergeResponse>> {
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "cannot toggle auto-merge while daemon is in demo mode".into(),
        ));
    }
    validate_safe_id(&run_id, "run_id")?;
    let run_lock = state.run_lock(&run_id)?;
    let _guard = run_lock.lock().await;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let run = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.update_run_auto_merge(&run_id, req.enabled, now_ms)?
    };
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: if req.enabled {
            "run_auto_merge_enabled".into()
        } else {
            "run_auto_merge_disabled".into()
        },
        ts_ms: now_ms,
    });
    let message = if req.enabled {
        format!(
            "Auto-Merge Stack When Green enabled for `{run_id}` (parent->child order; pauses on conflict, review, CI failure, or Human Takeover)."
        )
    } else {
        format!("Auto-Merge Stack When Green disabled for `{run_id}`.")
    };
    Ok(Json(UpdateRunAutoMergeResponse {
        ok: true,
        run,
        message,
    }))
}

async fn delete_run(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
) -> ApiResult<Json<DeleteRunResponse>> {
    validate_safe_id(&run_id, "run_id")?;
    // Same lock order as requirement archive/start. Keep the rows for retry if
    // the worker is unavailable or mux teardown cannot be proven safe.
    let req_id = db(&state)?
        .list_runs()?
        .into_iter()
        .find(|r| r.id == run_id)
        .ok_or_else(|| ApiError::NotFound(format!("run `{run_id}`")))?
        .requirement_id;
    let _req_guard = state.requirement_lock(&req_id)?.lock_owned().await;
    let _run_guard = state.run_lock(&run_id)?.lock_owned().await;
    let run = ensure_run_not_paused_for_takeover(&state, &run_id)?;
    if !run.ephemeral {
        return Err(ApiError::BadRequest(
            "only ephemeral runs can be deleted".into(),
        ));
    }
    if !matches!(
        run.status,
        RunStatus::Completed | RunStatus::Cancelled | RunStatus::Failed
    ) {
        return Err(ApiError::Conflict(
            "finish or abort the run before deleting it".into(),
        ));
    }
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "cannot delete worker resources in demo mode".into(),
        ));
    }
    state
        .engine
        .cleanup_ephemeral_run_resources(&state.store, &run)
        .await
        .map_err(|e| ApiError::Conflict(format!("run cleanup blocked: {e}")))?;
    ensure_run_not_paused_for_takeover(&state, &run_id)?;
    db(&state)?.delete_ephemeral_run_atomic(&run_id)?;
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "run_deleted".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(DeleteRunResponse { ok: true, run_id }))
}

/// Archive or restore a finished (terminal) Run in the Board DONE column (`POST /api/runs/{run_id}/archive`, PR 3 / #28).
/// Requires loopback or operator privileges.
async fn post_archive_run(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
    body: Option<Json<ArchiveRunRequest>>,
) -> ApiResult<Json<ArchiveRunResponse>> {
    validate_safe_id(&run_id, "run_id")?;
    let unarchive = body.map(|Json(b)| b.unarchive).unwrap_or(false);
    let now_ms = chrono::Utc::now().timestamp_millis();

    let run_lock = state.run_lock(&run_id)?;
    let _guard = run_lock.lock().await;

    let outcome = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.set_run_archived_at_atomic(
            &run_id,
            if unarchive { None } else { Some(now_ms) },
            now_ms,
        )?
    };

    let run = match outcome {
        factory_store::RunArchiveOutcome::Updated(run) => *run,
        factory_store::RunArchiveOutcome::NotFound => {
            return Err(ApiError::NotFound(format!("run `{run_id}` not found")));
        }
        factory_store::RunArchiveOutcome::NotTerminal { status } => {
            return Err(ApiError::Conflict(format!(
                "run `{run_id}` cannot be {} while active (status={status:?}); complete or abort it first",
                if unarchive { "restored" } else { "archived" }
            )));
        }
    };

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: if unarchive {
            "run_unarchived".into()
        } else {
            "run_archived".into()
        },
        ts_ms: now_ms,
    });

    Ok(Json(ArchiveRunResponse { ok: true, run }))
}

/// Shared per-run-locked abort helper used by BOTH `POST /api/runs/{id}/abort` and
/// `POST /api/runs/{id}/intervene` (`InterveneAction::Abort`) so both paths guarantee identical
/// cleanup (cancelling gates, retiring attempts, cancelling Changes/waits, closing the Requirement,
/// and running the post-commit late-spawn sweep — PR 0 P0 #7).
async fn abort_run_holding_lock(
    state: &Arc<AppState>,
    run_id: &str,
    reason: &str,
    reject_if_takeover: bool,
) -> ApiResult<CloseRunResponse> {
    let requirement_id = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let run = store
            .list_runs()?
            .into_iter()
            .find(|r| r.id == run_id)
            .ok_or_else(|| ApiError::NotFound(format!("run `{run_id}`")))?;
        if reject_if_takeover || run.ephemeral {
            let att_paused = store
                .list_stage_attempts(Some(run_id))?
                .iter()
                .any(|a| a.status == StageAttemptStatus::PausedForTakeover);
            let ch_paused = store
                .list_changes(Some(run_id), None)?
                .iter()
                .any(|c| c.status == ChangeStatus::PausedForTakeover);
            if run.status == RunStatus::PausedForTakeover || att_paused || ch_paused {
                return Err(ApiError::Conflict(format!(
                    "run `{run_id}` is paused for Human Takeover; release takeover before aborting via intervention"
                )));
            }
        }
        run.requirement_id
    };

    let (dispatched, dispatch_failures) = abort_live_harnesses(state, run_id, reason, false).await;

    let now_ms = chrono::Utc::now().timestamp_millis();
    let outcome = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.close_run_and_archive_requirement_with_reason(
            &requirement_id,
            Some(run_id),
            Some(("aborted", reason)),
            now_ms,
        )?
    };

    let (late_dispatched, mut late_failures) =
        abort_live_harnesses(state, run_id, reason, true).await;
    if late_dispatched > 0 {
        tracing::info!(
            "post-closure sweep aborted {late_dispatched} late-finalized harness(es) for `{run_id}`"
        );
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "run_aborted".into(),
        ts_ms: now_ms,
    });
    tracing::info!("aborted run `{run_id}` (dispatched_aborts={dispatched})");
    Ok(CloseRunResponse {
        ok: true,
        run_id: Some(run_id.to_string()),
        requirement_id,
        requirement_status: if outcome.ephemeral {
            RequirementStatus::Completed
        } else {
            RequirementStatus::Archived
        },
        cancelled_gates: outcome.cancelled_gates,
        aborted_attempts: outcome.aborted_attempts,
        run_cancelled: outcome.run_cancelled,
        dispatch_failures: {
            let mut all = dispatch_failures;
            all.append(&mut late_failures);
            all
        },
    })
}

async fn post_abort_run(
    State(state): State<Arc<AppState>>,
    token: Option<Extension<VerifiedToken>>,
    Path(run_id): Path<String>,
    payload: Option<Json<CloseRunRequest>>,
) -> ApiResult<Json<CloseRunResponse>> {
    validate_safe_id(&run_id, "run_id")?;
    let reason = validate_close_reason(
        payload.as_ref().and_then(|Json(p)| p.reason.as_deref()),
        "aborted",
    )?
    .unwrap_or_else(|| "operator_abort".to_string());

    let run_lock = state.run_lock(&run_id)?;
    let _run_guard = run_lock.lock().await;

    let resp = abort_run_holding_lock(&state, &run_id, &reason, token.is_some()).await?;
    Ok(Json(resp))
}

async fn post_intervene_run(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
    Extension(audit::AuditId(audit_id)): Extension<audit::AuditId>,
    payload: Result<Json<InterveneRunRequest>, JsonRejection>,
) -> ApiResult<(Extension<audit::ResolvedTarget>, Json<InterveneRunResponse>)> {
    validate_safe_id(&run_id, "run_id")?;
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Operator intervention is disabled in --demo mode.".into(),
        ));
    }

    let run_lock = state.run_lock(&run_id)?;
    let _run_guard = run_lock.lock().await;

    ensure_run_not_paused_for_takeover(&state, &run_id)?;
    let result = intervene_locked(&state, run_id, req, Some(&audit_id)).await?;
    Ok((
        Extension(audit::ResolvedTarget {
            attempt_id: result.attempt_id.clone(),
            gate_id: result.gate_id.clone(),
        }),
        result,
    ))
}

async fn intervene_locked(
    state: &Arc<AppState>,
    run_id: String,
    req: InterveneRunRequest,
    audit_id: Option<&str>,
) -> ApiResult<Json<InterveneRunResponse>> {
    let note = req.note.as_deref().map(str::trim).filter(|s| !s.is_empty());

    if let Some(id) = &req.change_id {
        validate_safe_id(id, "change_id")?;
        if req.action != InterveneAction::AcceptExternalMerge {
            return Err(ApiError::BadRequest(
                "change_id requires accept_external_merge".into(),
            ));
        }
    }

    // P0 #7 & P1 #5: Validate closure reason BEFORE dispatching any abort commands, route
    // through `abort_run_holding_lock` with takeover veto, and surface any dispatch warnings!
    if req.action == InterveneAction::Abort {
        let abort_reason = validate_close_reason(note, "aborted")?
            .unwrap_or_else(|| "operator_intervention_abort".to_string());
        let closed = abort_run_holding_lock(state, &run_id, &abort_reason, true).await?;
        let result = if closed.requirement_status == RequirementStatus::Completed {
            "Ephemeral run aborted"
        } else {
            "Run aborted and archived"
        };
        let message = if closed.dispatch_failures.is_empty() {
            format!("{result} cleanly by operator intervention")
        } else {
            format!(
                "{result}, with harness stop warning(s): {}",
                closed.dispatch_failures.join("; ")
            )
        };
        return Ok(Json(InterveneRunResponse {
            ok: true,
            run_id,
            action: InterveneAction::Abort,
            attempt_id: None,
            gate_id: None,
            message,
        }));
    }

    // P0 #5: For `ReingestAndAdvance`, read SHA-256 verified completion artifacts through the exact
    // same `watcher::read_verified_completion_artifacts` pipeline used by normal DAG completion!
    let (llm_arch, docs_diff, mem_props) = if req.action == InterveneAction::ReingestAndAdvance {
        let stuck = state
            .engine
            .find_current_stuck_attempt_for_run(&state.store, &run_id)?;
        crate::watcher::read_verified_completion_artifacts(state, &stuck.id)
            .await
            .map_err(|e| ApiError::BadRequest(e.to_string()))?
    } else {
        (None, None, None)
    };

    let resp = state
        .engine
        .intervene_run_audited(
            &state.store,
            &run_id,
            audit_id,
            req.action,
            req.change_id.as_deref(),
            note,
            llm_arch,
            docs_diff.as_deref(),
            mem_props.as_deref(),
        )
        .await
        .map_err(|err| match err {
            factory_engine::EngineError::InvalidState(msg)
                if req.action == InterveneAction::AcceptExternalMerge =>
            {
                ApiError::Conflict(msg)
            }
            other => ApiError::from(other),
        })?;

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "run_intervened".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(resp))
}

async fn post_start_queued_requirement(
    State(state): State<Arc<AppState>>,
    Path(requirement_id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult<Json<StartRequirementResponse>> {
    validate_safe_id(&requirement_id, "requirement_id")?;
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Starting live requirements is disabled in --demo mode.".into(),
        ));
    }
    // P1 #4: Serialize `start` against concurrent `start` and `patch` on the same Requirement!
    let req_lock = state.requirement_lock(&requirement_id)?;
    let _req_guard = req_lock.lock().await;

    let req: StartQueuedRequirementRequest = if body.iter().all(|b| b.is_ascii_whitespace()) {
        StartQueuedRequirementRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::BadRequest(format!("invalid JSON body: {e}")))?
    };

    // P1 #1 & P1 #8: Resolve workflow strictly against the active catalog from a single observed
    // `preferred_workflow_id` snapshot and pass that exact observed preference into the engine
    // so any concurrent preference mutation is rejected cleanly before start!
    let (resolved_workflow_yaml, expected_pref_for_engine) = if req.workflow_yaml.is_some() {
        (req.workflow_yaml.clone(), None)
    } else if let Some(ref wf_id) = req.workflow_id {
        let trimmed = wf_id.trim();
        if trimmed.is_empty() {
            return Err(ApiError::BadRequest("workflow_id must not be empty".into()));
        }
        let yaml = state
            .resolve_workflow_yaml_by_id(trimmed)
            .ok_or_else(|| ApiError::BadRequest(format!("unknown workflow `{trimmed}`")))?;
        (Some(yaml), None)
    } else {
        let (pref, proj_wf_id) = {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            let req_row = store.get_requirement(&requirement_id)?;
            let pref = req_row
                .as_ref()
                .and_then(|r| r.preferred_workflow_id.clone());
            let pwf = match req_row {
                Some(ref r) => store
                    .list_projects()?
                    .into_iter()
                    .find(|p| p.id == r.project_id)
                    .map(|p| p.workflow_id),
                None => None,
            };
            (pref, pwf)
        };
        if let Some(ref wf_id) = pref {
            let trimmed = wf_id.trim();
            let yaml = state.resolve_workflow_yaml_by_id(trimmed).ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "preferred workflow `{trimmed}` on requirement `{requirement_id}` is not available in the active workflow catalog"
                ))
            })?;
            (Some(yaml), Some(pref))
        } else {
            let resolved_project_yaml = match proj_wf_id.as_deref().map(str::trim) {
                None | Some("") | Some("default-sdlc-v1") => {
                    state.resolve_workflow_yaml_by_id("feature-sdlc-v2")
                }
                Some(wf_id) => {
                    let yaml = state.resolve_workflow_yaml_by_id(wf_id).ok_or_else(|| {
                        ApiError::BadRequest(format!(
                            "configured default workflow `{wf_id}` for requirement `{requirement_id}`'s project is not available in the active workflow catalog"
                        ))
                    })?;
                    Some(yaml)
                }
            };
            (resolved_project_yaml, Some(None))
        }
    };

    let started = state
        .engine
        .start_queued_requirement_checked(
            &state.store,
            &requirement_id,
            &req,
            resolved_workflow_yaml,
            expected_pref_for_engine,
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

async fn post_promote_feedback(
    State(state): State<Arc<AppState>>,
    Path(feedback_id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult<Json<PromoteFeedbackResponse>> {
    validate_safe_id(&feedback_id, "feedback_id")?;
    let req: PromoteFeedbackRequest = if body.iter().all(|b| b.is_ascii_whitespace()) {
        PromoteFeedbackRequest {
            project_id: None,
            target_repo_ids: vec![],
            work_kind: None,
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
        }
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError::BadRequest(format!("invalid JSON body: {e}")))?
    };
    let now_ms = chrono::Utc::now().timestamp_millis();
    let (feedback, requirement, deduped) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let fb = store
            .list_feedback()?
            .into_iter()
            .find(|f| f.id == feedback_id)
            .ok_or_else(|| ApiError::NotFound(format!("feedback_item `{feedback_id}`")))?;
        let project_sel = req.project_id.or(fb.project_id.clone()).ok_or_else(|| {
            ApiError::BadRequest(
                "project_id is required to promote a feedback item that has no associated project"
                    .into(),
            )
        })?;
        let mut labels = req.labels;
        labels.push("feedback".into());
        let inferred_kind = req.work_kind.or(match fb.kind {
            FeedbackKind::Bug => Some(RequirementWorkKind::Bug),
            FeedbackKind::Feature => Some(RequirementWorkKind::Feature),
            FeedbackKind::Idea | FeedbackKind::Polish => Some(RequirementWorkKind::Improvement),
        });
        let create_req = CreateRequirementRequest {
            project_id: project_sel,
            title: fb.title.clone(),
            description: if fb.notes.trim().is_empty() {
                format!("Promoted from feedback `{}` (route `{}`).", fb.id, fb.route)
            } else {
                fb.notes.clone()
            },
            target_repo_ids: req.target_repo_ids,
            work_kind: inferred_kind,
            priority: req.priority,
            labels,
            preferred_workflow_id: req.preferred_workflow_id,
            preferred_harness_id: None,
            external_ref: Some(ExternalRequirementRef {
                source_plugin: "feedback".into(),
                external_id: fb.id.clone(),
                external_key: Some(fb.id.clone()),
                external_url: None,
            }),
            external_metadata_json: None,
            preferred_workflow_params: None,
        };
        let (candidate, _has_work_kind) =
            build_queued_requirement_from_request(&store, create_req, now_ms)?;
        store.promote_feedback_to_requirement_atomic(&feedback_id, &candidate)?
    };
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "feedback_promoted".into(),
        ts_ms: now_ms,
    });
    Ok(Json(PromoteFeedbackResponse {
        ok: true,
        feedback,
        requirement,
        deduped,
    }))
}

/// Untruncated structured concurrency report for a Run's latest Draft/Active Plan (P1 #9).
/// Never subject to the 256 KiB text-artifact reader cap; findings are sorted `Blocker` first!
async fn get_run_concurrency_report(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
) -> ApiResult<Json<PlanConcurrencyReport>> {
    validate_safe_id(&run_id, "run_id")?;
    let report = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let run = store
            .list_runs()?
            .into_iter()
            .find(|r| r.id == run_id)
            .ok_or_else(|| ApiError::NotFound(format!("run `{run_id}`")))?;
        let plan_row = store
            .list_plans(Some(&run_id))?
            .into_iter()
            .rev()
            .find(|p| p.status == PlanStatus::Draft || p.status == PlanStatus::Active)
            .ok_or_else(|| {
                ApiError::NotFound(format!("draft or active plan for run `{run_id}`"))
            })?;
        let plan_spec = factory_engine::parse_and_validate_plan_yaml(&plan_row.plan_yaml)?;
        let req_row = store
            .get_requirement(&run.requirement_id)?
            .ok_or_else(|| ApiError::NotFound(format!("requirement `{}`", run.requirement_id)))?;
        let project = store
            .list_projects()?
            .into_iter()
            .find(|p| p.id == req_row.project_id);
        let repos: Vec<Repository> = store
            .list_repositories()?
            .into_iter()
            .filter(|r| r.project_id == req_row.project_id)
            .collect();
        let topo = project.as_ref().and_then(|p| {
            let root = StdPath::new(&p.memory_root);
            if root.is_dir() {
                factory_memory::MemoryRepository::open(root)
                    .ok()
                    .and_then(|m| factory_memory::TopologyConfig::load_from_repo(&m, &p.slug).ok())
                    .flatten()
            } else {
                None
            }
        });
        let wf = factory_engine::parse_and_validate_workflow_v2(&run.workflow_yaml).ok();
        let cl = wf
            .as_ref()
            .and_then(|w| w.stages.iter().find(|s| s.kind == StageKind::ChangeLoop));
        let max_cap = cl.and_then(|s| s.max_concurrent_changes);
        let exec_mode = cl
            .and_then(|s| s.execution)
            .unwrap_or(ChangeExecutionMode::Sequential);
        factory_engine::analyze_plan_concurrency(
            &plan_spec,
            &repos,
            topo.as_ref(),
            max_cap,
            exec_mode,
        )
    };
    Ok(Json(report))
}

#[derive(Debug, Deserialize)]
struct AnalyzeRunPlanRequest {
    plan_yaml: String,
}

/// Pure live concurrency re-analysis endpoint for edited `plan.yaml` inside `plan_signoff` (P1 #10).
async fn post_analyze_run_plan(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
    payload: Result<Json<AnalyzeRunPlanRequest>, JsonRejection>,
) -> ApiResult<Json<PlanConcurrencyReport>> {
    validate_safe_id(&run_id, "run_id")?;
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let plan_spec = factory_engine::parse_and_validate_plan_yaml(&req.plan_yaml)?;
    let report = {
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
            .get_requirement(&run.requirement_id)?
            .ok_or_else(|| ApiError::NotFound(format!("requirement `{}`", run.requirement_id)))?;
        let project = store
            .list_projects()?
            .into_iter()
            .find(|p| p.id == req_row.project_id);
        let repos: Vec<Repository> = store
            .list_repositories()?
            .into_iter()
            .filter(|r| r.project_id == req_row.project_id)
            .collect();
        let topo = project.as_ref().and_then(|p| {
            let root = StdPath::new(&p.memory_root);
            if root.is_dir() {
                factory_memory::MemoryRepository::open(root)
                    .ok()
                    .and_then(|m| factory_memory::TopologyConfig::load_from_repo(&m, &p.slug).ok())
                    .flatten()
            } else {
                None
            }
        });
        let wf = factory_engine::parse_and_validate_workflow_v2(&run.workflow_yaml).ok();
        let cl = wf
            .as_ref()
            .and_then(|w| w.stages.iter().find(|s| s.kind == StageKind::ChangeLoop));
        let max_cap = cl.and_then(|s| s.max_concurrent_changes);
        let exec_mode = cl
            .and_then(|s| s.execution)
            .unwrap_or(ChangeExecutionMode::Sequential);
        factory_engine::analyze_plan_concurrency(
            &plan_spec,
            &repos,
            topo.as_ref(),
            max_cap,
            exec_mode,
        )
    };
    Ok(Json(report))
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

    verified_content(&state, artifact, false).await
}

async fn verified_content(
    state: &AppState,
    artifact: ArtifactRecord,
    reject_truncated: bool,
) -> ApiResult<Json<ArtifactContentResponse>> {
    // P0 #3 & #5: Shared bounded, symlink-safe, SHA-256 verified artifact read helper!
    let (bytes, truncated) = state
        .read_verified_artifact(&artifact, MAX_ARTIFACT_READ_BYTES, reject_truncated)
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

async fn post_upsert_memory_doc(
    State(state): State<Arc<AppState>>,
    Json(req): Json<UpsertMemoryDocRequest>,
) -> ApiResult<Json<MemoryDocActionResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Creating or editing Factory Memory notes is disabled in --demo mode.".into(),
        ));
    }
    let _sync_read = state.memory_sync_lock.read().await;
    let doc = save_memory_doc(&state, &req).await?;
    Ok(Json(MemoryDocActionResponse { ok: true, doc }))
}

// Caller holds memory_sync_lock (shared for CRUD, exclusive for apply).
async fn save_memory_doc(state: &AppState, req: &UpsertMemoryDocRequest) -> ApiResult<MemoryDoc> {
    let (mem_root, target_slug, scope_owner_id, canonical_rel_path) =
        state.resolve_manual_memory_doc_target(req)?;

    // Ensure `mem_root` exists if this is the very first manual note — checking `symlink_metadata`
    // first so a dangling symlink at `mem_root` is never followed by `create_dir_all`!
    match std::fs::symlink_metadata(&mem_root) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(ApiError::BadRequest(format!(
                "refusing to write into symlinked memory_root `{mem_root}`"
            )));
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(&mem_root).map_err(|e| {
                ApiError::Internal(format!("failed to create memory_root `{mem_root}`: {e}"))
            })?;
        }
        Err(err) => {
            return Err(ApiError::Internal(format!(
                "failed to inspect memory_root `{mem_root}`: {err}"
            )));
        }
    }
    let mem_repo = MemoryRepository::open(&mem_root)?;
    let canonical_root = mem_repo.root().to_path_buf();
    let target_key = canonical_memory_target_key(
        &canonical_root,
        req.layer,
        &target_slug,
        &canonical_rel_path,
    );
    let target_lock = state.memory_target_lock(&target_key)?;
    let _target_guard = target_lock.lock().await;

    let mut doc = factory_memory::write_memory_doc_direct(
        &mem_repo,
        req.layer,
        &target_slug,
        &scope_owner_id,
        &canonical_rel_path,
        &req.content,
        req.overwrite,
    )?;
    doc.scope_id = scope_owner_id.clone();
    doc.id = canonical_memory_doc_id(&canonical_root, &scope_owner_id, doc.layer, &doc.rel_path);

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.upsert_memory_doc(&doc)?;
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "memory_doc_saved".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(doc)
}

async fn delete_memory_doc_route(
    State(state): State<Arc<AppState>>,
    Path(doc_id): Path<String>,
) -> ApiResult<Json<DeleteMemoryDocResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Deleting Factory Memory notes is disabled in --demo mode.".into(),
        ));
    }
    validate_safe_id(&doc_id, "memory_doc_id")?;
    let _sync_read = state.memory_sync_lock.read().await;

    let doc = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .list_memory_docs()?
            .into_iter()
            .find(|d| d.id == doc_id)
            .ok_or_else(|| ApiError::NotFound(format!("memory_doc `{doc_id}`")))?
    };

    remove_memory_doc(&state, &doc).await?;
    Ok(Json(DeleteMemoryDocResponse {
        ok: true,
        deleted_id: doc.id,
        rel_path: doc.rel_path,
    }))
}

async fn remove_memory_doc(state: &AppState, doc: &MemoryDoc) -> ApiResult<()> {
    let (mem_root, target_slug) = state.resolve_existing_memory_doc_location(doc)?;
    let mem_repo = MemoryRepository::open(&mem_root)?;
    let canonical_root = mem_repo.root().to_path_buf();
    let target_key =
        canonical_memory_target_key(&canonical_root, doc.layer, &target_slug, &doc.rel_path);
    let target_lock = state.memory_target_lock(&target_key)?;
    let _target_guard = target_lock.lock().await;

    let _ = factory_memory::delete_memory_doc_direct(
        &mem_repo,
        doc.layer,
        &target_slug,
        &doc.rel_path,
    )?;
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.delete_memory_doc(&doc.id)?;
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "memory_doc_deleted".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(())
}

fn apply_subpath(doc: &MemoryDoc) -> ApiResult<&str> {
    let prefix = match doc.layer {
        MemoryLayer::ProjectTemplate => format!("templates/projects/{}/", doc.scope_id),
        MemoryLayer::Project => {
            let slug = doc.rel_path.split('/').nth(1).unwrap_or_default();
            validate_safe_id(slug, "project.slug")?;
            format!("projects/{slug}/")
        }
        _ => {
            return Err(ApiError::BadRequest(
                "expected a project or template note".into(),
            ));
        }
    };
    doc.rel_path
        .strip_prefix(&prefix)
        .ok_or_else(|| ApiError::BadRequest("invalid source path".into()))
}

enum ApplyTarget<'a> {
    Project(&'a Project),
    Template(&'a str),
}

enum FileApplication {
    Written { doc: MemoryDoc, replaced: bool },
    InSync(MemoryDoc),
    Conflict(String),
}

// The exclusive sync guard covers the fresh disk snapshot, SHA comparison, and all writes.
// Only allow replacement of the exact scanned document, never a new/unindexed file.
async fn apply_file(
    state: &AppState,
    docs: &[MemoryDoc],
    source: &MemoryDoc,
    target: ApplyTarget<'_>,
    policy: MemoryApplyConflictPolicy,
) -> ApiResult<FileApplication> {
    let subpath = apply_subpath(source)?;
    let (layer, scope, path) = match target {
        ApplyTarget::Project(p) => (
            MemoryLayer::Project,
            p.id.as_str(),
            format!("projects/{}/{subpath}", p.slug),
        ),
        ApplyTarget::Template(template) => (
            MemoryLayer::ProjectTemplate,
            template,
            format!("templates/projects/{template}/{subpath}"),
        ),
    };
    let existing = docs
        .iter()
        .find(|d| d.layer == layer && d.scope_id == scope && d.rel_path == path);
    if let Some(doc) = existing {
        if doc.content_sha256 == source.content_sha256
            || (!source.body.ends_with('\n')
                && doc.content_sha256
                    == factory_memory::sha256_hex(format!("{}\n", source.body).as_bytes()))
        {
            return Ok(FileApplication::InSync(doc.clone()));
        }
        if policy == MemoryApplyConflictPolicy::Skip {
            return Ok(FileApplication::Conflict(path));
        }
    }
    let saved = save_memory_doc(
        state,
        &UpsertMemoryDocRequest {
            layer,
            scope_id: scope.into(),
            rel_path: path,
            content: source.body.clone(),
            doc_id: existing.map(|d| d.id.clone()),
            overwrite: existing.is_some(),
            project_id: None,
        },
    )
    .await?;
    Ok(FileApplication::Written {
        doc: saved,
        replaced: existing.is_some(),
    })
}

async fn post_apply_memory(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ApplyMemoryToProjectsRequest>,
) -> ApiResult<Json<ApplyMemoryToProjectsResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Applying memory is disabled in --demo mode".into(),
        ));
    }
    let _sync = state.memory_sync_lock.write().await;
    let (projects, repos) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        (store.list_projects()?, store.list_repositories()?)
    };
    let roster = matches!(req.source, MemoryApplySource::ProjectTemplate { .. })
        && req.mode == MemoryApplyMode::Link;
    if !roster && req.project_ids.is_empty() {
        return Err(ApiError::BadRequest("select at least one project".into()));
    }
    for id in &req.project_ids {
        validate_safe_id(id, "project_id")?;
        if !projects.iter().any(|p| p.id == *id) {
            return Err(ApiError::BadRequest(format!("unknown project `{id}`")));
        }
    }
    let mut result = ApplyMemoryToProjectsResponse {
        ok: true,
        ..Default::default()
    };
    // Read disk, not the possibly stale SQLite preview (including edits outside the daemon).
    let docs = state.scan_prospective_memory_docs(&projects, &repos)?;
    // Refresh skipped files and source packs too, so the next stage sees the exact
    // content used for conflict detection. Individual writes update this index below.
    let refresh_index = || -> ApiResult<()> {
        state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?
            .replace_synced_memory_docs(&docs)?;
        Ok(())
    };
    let mut sources = Vec::new();
    let mut delete_after_link = None;
    match &req.source {
        MemoryApplySource::ProjectTemplate {
            template_slug,
            doc_id,
        } => {
            validate_safe_id(template_slug, "template_slug")?;
            sources.extend(docs.iter().filter(|d| {
                d.layer == MemoryLayer::ProjectTemplate && &d.scope_id == template_slug
            }));
            if let Some(id) = doc_id {
                validate_safe_id(id, "doc_id")?;
                if !sources.iter().any(|d| &d.id == id) {
                    return Err(ApiError::BadRequest(
                        "doc_id does not belong to template".into(),
                    ));
                }
                if !roster {
                    sources.retain(|d| &d.id == id);
                }
            }
            if sources.is_empty() {
                return Err(ApiError::NotFound(format!("template `{template_slug}`")));
            }
            result.effective_template_slug = Some(template_slug.clone());
            refresh_index()?;
        }
        MemoryApplySource::ProjectDoc {
            doc_id,
            template_slug,
            delete_source,
        } => {
            validate_safe_id(doc_id, "doc_id")?;
            let doc = docs
                .iter()
                .find(|d| &d.id == doc_id && d.layer == MemoryLayer::Project)
                .ok_or_else(|| ApiError::NotFound(format!("project note `{doc_id}`")))?;
            if req.mode == MemoryApplyMode::Copy {
                refresh_index()?;
                sources.push(doc);
            } else {
                let slug = template_slug.as_deref().unwrap_or_default();
                validate_safe_id(slug, "template_slug")?;
                result.effective_template_slug = Some(slug.into());
                refresh_index()?;
                let promotion = apply_file(
                    &state,
                    &docs,
                    doc,
                    ApplyTarget::Template(slug),
                    req.conflict_policy,
                )
                .await?;
                let already_in_sync = matches!(promotion, FileApplication::InSync(_));
                result.promoted_doc = Some(match promotion {
                    FileApplication::Conflict(path) => {
                        result.ok = false;
                        result.warnings.push(format!("Promotion skipped: conflict at {path}. No subscriptions changed; source retained."));
                        state.broadcast(DaemonSseEvent::StateUpdated {
                            reason: "memory_refreshed".into(),
                            ts_ms: chrono::Utc::now().timestamp_millis(),
                        });
                        return Ok(Json(result));
                    }
                    FileApplication::InSync(existing) => existing,
                    FileApplication::Written { doc: promoted, .. } => promoted,
                });
                if *delete_source {
                    // Promotion is additive: unselected projects keep existing subscriptions.
                    let source_subscribed = req.project_ids.contains(&doc.scope_id)
                        || projects.iter().any(|p| {
                            p.id == doc.scope_id && p.memory_templates.iter().any(|s| s == slug)
                        });
                    if !source_subscribed {
                        result.warnings.push(format!(
                            "Source retained: source project is not subscribed to template `{slug}`"
                        ));
                    } else if doc.source_kind != MemorySourceKind::FactoryRepo || already_in_sync {
                        result
                            .warnings
                            .push("Source retained: read-only or template already in sync".into());
                    } else {
                        delete_after_link = Some(doc);
                    }
                }
                sources.extend(
                    docs.iter()
                        .filter(|d| d.layer == MemoryLayer::ProjectTemplate && d.scope_id == slug),
                );
                sources.push(doc);
            }
        }
    }
    sources.sort_by_key(|d| &d.rel_path);
    let subpaths = sources
        .iter()
        .map(|d| apply_subpath(d))
        .collect::<ApiResult<std::collections::BTreeSet<_>>>()?;
    let mut updates = Vec::new();
    for p in &projects {
        let selected = req.project_ids.contains(&p.id);
        if !roster && !selected {
            continue;
        }
        let mut outcome = ApplyMemoryProjectOutcome {
            project_id: p.id.clone(),
            project_slug: p.slug.clone(),
            ..Default::default()
        };
        match req.mode {
            MemoryApplyMode::Copy => {
                for source in &sources {
                    match apply_file(
                        &state,
                        &docs,
                        source,
                        ApplyTarget::Project(p),
                        req.conflict_policy,
                    )
                    .await?
                    {
                        FileApplication::Written {
                            doc,
                            replaced: true,
                        } => outcome.overwritten_paths.push(doc.rel_path),
                        FileApplication::Written {
                            doc,
                            replaced: false,
                        } => outcome.copied_paths.push(doc.rel_path),
                        FileApplication::InSync(doc) => {
                            outcome.skipped_in_sync_paths.push(doc.rel_path)
                        }
                        FileApplication::Conflict(path) => {
                            outcome.skipped_conflict_paths.push(path)
                        }
                    }
                }
            }
            MemoryApplyMode::Link => {
                let slug = result
                    .effective_template_slug
                    .as_ref()
                    .expect("validated link source");
                let mut next = p.memory_templates.clone();
                outcome.link_change = Some(match (next.contains(slug), selected) {
                    (true, false) => {
                        next.retain(|s| s != slug);
                        MemoryLinkChange::Unlinked
                    }
                    (false, true) => {
                        next.push(slug.clone());
                        MemoryLinkChange::Linked
                    }
                    _ => MemoryLinkChange::Unchanged,
                });
                if next != p.memory_templates {
                    updates.push((p.id.clone(), next));
                }
                if selected {
                    for local in docs
                        .iter()
                        .filter(|d| d.layer == MemoryLayer::Project && d.scope_id == p.id)
                    {
                        if delete_after_link != Some(local)
                            && subpaths.contains(apply_subpath(local)?)
                        {
                            outcome.warnings.push(format!(
                                "Possible duplicate rule: {} also exists in template `{slug}`",
                                local.rel_path
                            ));
                        }
                    }
                }
            }
        }
        result.outcomes.push(outcome);
    }
    if !updates.is_empty() {
        state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?
            .update_project_memory_templates_bulk(&updates)?;
    }
    if let Some(doc) = delete_after_link {
        // A local editor need not respect the daemon lock. Keep the source if either
        // side changed while the subscription transaction was being committed.
        let current = state.scan_prospective_memory_docs(&projects, &repos)?;
        let unchanged = |expected: &MemoryDoc| {
            current
                .iter()
                .any(|d| d.id == expected.id && d.content_sha256 == expected.content_sha256)
        };
        if unchanged(doc) && result.promoted_doc.as_ref().is_some_and(unchanged) {
            remove_memory_doc(&state, doc).await?;
            result.source_deleted = true;
        } else {
            result
                .warnings
                .push("Source retained: files changed during promotion".into());
        }
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "memory_applied".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(result))
}

async fn post_accept_memory_proposal(
    State(state): State<Arc<AppState>>,
    Path(proposal_id): Path<String>,
) -> ApiResult<Json<MemoryProposalDecisionResponse>> {
    validate_safe_id(&proposal_id, "proposal_id")?;

    // P0 #4: Serialize concurrent Accept vs. Reject decisions on this proposal!
    let prop_lock = state.proposal_lock(&proposal_id)?;
    let _prop_guard = prop_lock.lock().await;

    // Coordinate against full memory synchronization & memory_root edits BEFORE resolving project
    // target context so a concurrent settings update can never shift the target root mid-promotion!
    let _sync_read = state.memory_sync_lock.read().await;

    let (proposal, project_memory_root, target_slug, scope_owner_id, effective_target_path) = {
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
        let (mem_root, slug, owner_id, effective_target_path) = state
            .resolve_memory_target_context(
                &proposal.run_id,
                proposal.target_layer,
                &proposal.scope_id,
                &proposal.target_path,
            )?;
        (proposal, mem_root, slug, owner_id, effective_target_path)
    };

    let mut accepted = proposal.clone();
    accepted.target_path = effective_target_path.clone();
    accepted.status = MemoryProposalStatus::Accepted;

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
            &effective_target_path,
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

async fn post_create_persona(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<ResolvedPersona>, JsonRejection>,
) -> ApiResult<Json<PersonaActionResponse>> {
    let Json(payload) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let persona =
        crate::config_dir::validate_and_normalize_persona(payload).map_err(ApiError::BadRequest)?;

    // P1 #3 & #5: Hold both `persona_crud_lock` and `store` lock across SQLite + YAML write-through
    // + rollback so no concurrent store consumer can observe a transient insert and every rollback
    // outcome is checked explicitly.
    let _crud_guard = state
        .persona_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("persona_crud_lock poisoned".into()))?;
    let cfg_dir = if state.demo_mode {
        None
    } else {
        state.active_config_dir()
    };
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;

    // Check target path collision AND reject same-ID files added on disk after startup BEFORE mutating SQLite!
    if let Some(ref dir) = cfg_dir {
        let (target_path, existed) = crate::config_dir::resolve_persona_file_path(dir, &persona.id)
            .map_err(ApiError::Conflict)?;
        if existed {
            return Err(ApiError::Conflict(format!(
                "persona `{}` already exists on disk at `{}` — restart the daemon to sync it or update/remove that file first",
                persona.id,
                target_path.display()
            )));
        }
    }

    let inserted = store.insert_persona_if_absent(&persona)?;
    if !inserted {
        return Err(ApiError::Conflict(format!(
            "persona `{}` already exists",
            persona.id
        )));
    }
    if let Some(dir) = cfg_dir
        && let Err(err) = crate::config_dir::create_persona_file_exclusive(&dir, &persona)
    {
        let empty_protected = std::collections::BTreeSet::new();
        let rollback_err =
            match store.delete_persona_with_protected_ids(&persona.id, &empty_protected) {
                Ok(PersonaDeleteOutcome::Deleted) => None,
                Ok(other) => Some(format!("unexpected rollback outcome: {other:?}")),
                Err(e) => Some(e.to_string()),
            };
        return match (err, rollback_err) {
            (crate::config_dir::CreatePersonaFileError::Conflict(msg), None) => {
                Err(ApiError::Conflict(msg))
            }
            (crate::config_dir::CreatePersonaFileError::Conflict(msg), Some(rb)) => {
                Err(ApiError::Internal(format!(
                    "persona `{}` conflicted on disk ({msg}); DB rollback also failed ({rb})",
                    persona.id
                )))
            }
            (crate::config_dir::CreatePersonaFileError::Io(msg), None) => {
                Err(ApiError::Internal(format!(
                    "failed to persist persona `{}` YAML to config directory: {msg}",
                    persona.id
                )))
            }
            (crate::config_dir::CreatePersonaFileError::Io(msg), Some(rb)) => {
                Err(ApiError::Internal(format!(
                    "failed to persist persona `{}` YAML to config directory ({msg}); DB rollback also failed ({rb})",
                    persona.id
                )))
            }
        };
    }
    drop(store);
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
    let persona =
        crate::config_dir::validate_and_normalize_persona(payload).map_err(ApiError::BadRequest)?;
    if persona.id != persona_id {
        return Err(ApiError::BadRequest(format!(
            "path persona id `{persona_id}` does not match body id `{}`",
            persona.id
        )));
    }

    let _crud_guard = state
        .persona_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("persona_crud_lock poisoned".into()))?;
    let cfg_dir = if state.demo_mode {
        None
    } else {
        state.active_config_dir()
    };
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;

    if let Some(ref dir) = cfg_dir {
        crate::config_dir::resolve_persona_file_path(dir, &persona.id)
            .map_err(ApiError::Conflict)?;
    }

    let previous = store.get_persona(&persona_id)?;
    let updated = store.update_persona_if_exists(&persona)?;
    if !updated {
        return Err(ApiError::NotFound(format!("persona `{persona_id}`")));
    }
    if let Some(dir) = cfg_dir
        && let Err(err) = crate::config_dir::write_persona_file_atomic(&dir, &persona)
    {
        let rollback_err = match previous {
            Some(prev) => store.upsert_persona(&prev).err().map(|e| e.to_string()),
            None => Some("missing previous persona snapshot for rollback".into()),
        };
        let detail = match rollback_err {
            Some(rb) => format!(
                "failed to sync updated persona `{}` YAML to config directory ({err}); DB rollback also failed ({rb})",
                persona.id
            ),
            None => format!(
                "failed to sync updated persona `{}` YAML to config directory: {err}",
                persona.id
            ),
        };
        return Err(ApiError::Internal(detail));
    }
    drop(store);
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

    let _crud_guard = state
        .persona_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("persona_crud_lock poisoned".into()))?;

    let protected_ids = state.referenced_workflow_persona_ids();
    let cfg_dir = if state.demo_mode {
        None
    } else {
        state.active_config_dir()
    };

    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    let previous_row = store.get_persona(&persona_id)?;
    let outcome = match protected_ids {
        Some(ref ids) => store.delete_persona_with_protected_ids(&persona_id, ids)?,
        None => store.delete_persona_if_unreferenced(&persona_id)?,
    };
    match outcome {
        PersonaDeleteOutcome::Deleted => {
            if let Some(dir) = cfg_dir {
                match crate::config_dir::stage_remove_persona_file(&dir, &persona_id) {
                    Ok(Some((_, staged))) => {
                        crate::config_dir::finalize_staged_removal(&staged);
                    }
                    Ok(None) => {}
                    Err(err) => {
                        let rollback_err = match previous_row {
                            Some(prev) => store.upsert_persona(&prev).err().map(|e| e.to_string()),
                            None => Some("missing previous persona snapshot for rollback".into()),
                        };
                        let detail = match rollback_err {
                            Some(rb) => format!(
                                "failed to remove persona `{persona_id}` YAML from config directory ({err}); DB rollback also failed ({rb})"
                            ),
                            None => format!(
                                "failed to remove persona `{persona_id}` YAML from config directory: {err}"
                            ),
                        };
                        return Err(ApiError::Internal(detail));
                    }
                }
            }
            drop(store);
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

const LOCAL_GIT_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn normalize_git_branch_name(repo_slug: &str, branch: &str) -> ApiResult<String> {
    factory_domain::normalize_default_branch_name(branch)
        .map_err(|reason| ApiError::BadRequest(format!("repository `{repo_slug}` {reason}")))
}

async fn run_local_git(repo_dir: &StdPath, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(repo_dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    match tokio::time::timeout(LOCAL_GIT_PROBE_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(err)) => Err(format!(
            "failed to run git probe in `{}`: {err}",
            repo_dir.display()
        )),
        Err(_) => Err(format!(
            "git probe timed out after {}s in `{}`",
            LOCAL_GIT_PROBE_TIMEOUT.as_secs(),
            repo_dir.display()
        )),
    }
}

async fn run_local_git_explicit_dir(
    git_dir: &StdPath,
    args: &[&str],
) -> Result<std::process::Output, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("--git-dir")
        .arg(git_dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    match tokio::time::timeout(LOCAL_GIT_PROBE_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(err)) => Err(format!(
            "failed to run bare git probe in `{}`: {err}",
            git_dir.display()
        )),
        Err(_) => Err(format!(
            "bare git probe timed out after {}s in `{}`",
            LOCAL_GIT_PROBE_TIMEOUT.as_secs(),
            git_dir.display()
        )),
    }
}

async fn run_local_git_no_ancestor(
    canonical_repo_dir: &StdPath,
    args: &[&str],
) -> Result<std::process::Output, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(canonical_repo_dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    if let Some(parent) = canonical_repo_dir.parent() {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    match tokio::time::timeout(LOCAL_GIT_PROBE_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(err)) => Err(format!(
            "failed to run local git probe in `{}`: {err}",
            canonical_repo_dir.display()
        )),
        Err(_) => Err(format!(
            "local git probe timed out after {}s in `{}`",
            LOCAL_GIT_PROBE_TIMEOUT.as_secs(),
            canonical_repo_dir.display()
        )),
    }
}

/// Returns `Ok(true)` only when `repo_dir` itself is a Git repository root (normal checkout,
/// worktree, or bare repo) — strictly blocking ancestor `.git` discovery (including nested
/// directories containing an empty `.git/` inside an enclosing checkout!) while propagating probe
/// failures on existing checkouts and malformed bare repositories.
async fn is_local_git_repo_root(repo_dir: &StdPath) -> ApiResult<bool> {
    if !repo_dir.is_dir() {
        return Ok(false);
    }
    let canonical_repo = std::fs::canonicalize(repo_dir).map_err(|e| {
        ApiError::BadRequest(format!(
            "repository path `{}` could not be canonicalized: {e}",
            repo_dir.display()
        ))
    })?;
    if canonical_repo.join(".git").exists() {
        let out = run_local_git_no_ancestor(&canonical_repo, &["rev-parse", "--show-toplevel"])
            .await
            .map_err(ApiError::Internal)?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(ApiError::BadRequest(format!(
                "repository path `{}` has a `.git` entry that is not a valid git repository: {stderr}",
                repo_dir.display()
            )));
        }
        let toplevel = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let matches_root = !toplevel.is_empty()
            && std::fs::canonicalize(&toplevel)
                .map(|p| p == canonical_repo)
                .unwrap_or(false);
        if !matches_root {
            return Err(ApiError::BadRequest(format!(
                "repository path `{}` has a `.git` entry that does not belong to a git repository rooted at that directory",
                repo_dir.display()
            )));
        }
        return Ok(true);
    }
    let looks_like_bare = repo_dir.join("HEAD").is_file() && repo_dir.join("objects").is_dir();
    if !looks_like_bare {
        return Ok(false);
    }
    // Probe with explicit `--git-dir` (disabling ancestor-repository discovery!) so a malformed
    // bare-looking directory nested inside another Git checkout can never silently match its parent.
    let out = run_local_git_explicit_dir(repo_dir, &["rev-parse", "--is-bare-repository"])
        .await
        .map_err(ApiError::Internal)?;
    if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "true" {
        Ok(true)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(ApiError::BadRequest(format!(
            "repository path `{}` appears to be a bare git repository that failed validation: {stderr}",
            repo_dir.display()
        )))
    }
}

/// Detect the default branch of a local Git repository without misidentifying a feature branch:
/// 1. `refs/remotes/origin/HEAD` (strip `origin/`) — always authoritative when present
/// 2. Existing local `refs/heads/main` or `refs/heads/master`
/// 3. Fallback to `git symbolic-ref --short HEAD`
async fn detect_local_git_default_branch(repo_dir: &StdPath) -> ApiResult<Option<String>> {
    if !is_local_git_repo_root(repo_dir).await? {
        return Ok(None);
    }
    let origin_head = run_local_git(
        repo_dir,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .await
    .map_err(ApiError::Internal)?;
    if origin_head.status.success() {
        let raw = String::from_utf8_lossy(&origin_head.stdout)
            .trim()
            .to_string();
        let stripped = raw.strip_prefix("origin/").unwrap_or(&raw).trim();
        if !stripped.is_empty() {
            return Ok(Some(stripped.to_string()));
        }
    }
    for candidate in ["main", "master"] {
        let ref_name = format!("refs/heads/{candidate}");
        let out = run_local_git(repo_dir, &["show-ref", "--verify", "--quiet", &ref_name])
            .await
            .map_err(ApiError::Internal)?;
        if out.status.success() {
            return Ok(Some(candidate.to_string()));
        }
    }
    let out = run_local_git(repo_dir, &["symbolic-ref", "--short", "HEAD"])
        .await
        .map_err(ApiError::Internal)?;
    if !out.status.success() {
        return Ok(None);
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if branch.is_empty() {
        Ok(None)
    } else {
        Ok(Some(branch))
    }
}

/// When `repo_dir` is an existing local Git repository root, verify that `default_branch`
/// normalizes to a valid local branch name AND resolves to a real commit under `refs/heads/` —
/// rejecting qualified tag/remote refs, unborn (zero-commit) repos, missing local tracking
/// branches for `origin/<default_branch>`, and branch mismatches (e.g. `main` vs `master`)
/// up front with an actionable 400 Bad Request.
async fn validate_local_git_default_branch(
    repo_slug: &str,
    repo_dir: &StdPath,
    default_branch: &str,
) -> ApiResult<String> {
    let branch = normalize_git_branch_name(repo_slug, default_branch)?;
    if !is_local_git_repo_root(repo_dir).await? {
        return Ok(branch);
    }
    let branch_commit_spec = format!("refs/heads/{branch}^{{commit}}");
    let base_out = run_local_git(
        repo_dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &branch_commit_spec,
        ],
    )
    .await
    .map_err(ApiError::Internal)?;
    if base_out.status.success() {
        return Ok(branch);
    }

    let remote_spec = format!("refs/remotes/origin/{branch}^{{commit}}");
    let remote_out = run_local_git(
        repo_dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &remote_spec,
        ],
    )
    .await
    .map_err(ApiError::Internal)?;
    if remote_out.status.success() {
        return Err(ApiError::BadRequest(format!(
            "repository `{repo_slug}` at `{}` has remote default branch `origin/{branch}` but no local branch `{branch}`; create it first (e.g. git -C '{}' branch {branch} origin/{branch})",
            repo_dir.display(),
            repo_dir.display()
        )));
    }

    let head_out = run_local_git(
        repo_dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            "HEAD^{commit}",
        ],
    )
    .await
    .map_err(ApiError::Internal)?;
    if !head_out.status.success() {
        return Err(ApiError::BadRequest(format!(
            "repository `{repo_slug}` at `{}` has no commits yet (unborn HEAD); create an initial commit on `{branch}` before registering it",
            repo_dir.display()
        )));
    }

    match detect_local_git_default_branch(repo_dir).await? {
        Some(detected) if detected != branch => Err(ApiError::BadRequest(format!(
            "repository `{repo_slug}` at `{}` does not have branch or commit `{branch}` (detected default branch: `{detected}`)",
            repo_dir.display()
        ))),
        _ => Err(ApiError::BadRequest(format!(
            "repository `{repo_slug}` at `{}` does not have branch or commit `{branch}`",
            repo_dir.display()
        ))),
    }
}

// ---- Multi-Harness Profiles, Model Catalog & Node Harness Bindings ----

async fn get_settings(State(state): State<Arc<AppState>>) -> ApiResult<Json<FactorySettings>> {
    let default_harness_id = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.get_global_default_harness()?
    };
    Ok(Json(FactorySettings { default_harness_id }))
}

async fn put_default_harness(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<UpdateDefaultHarnessRequest>, JsonRejection>,
) -> ApiResult<Json<UpdateDefaultHarnessResponse>> {
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let clean = req.default_harness_id.trim();
    validate_safe_id(clean, "default_harness_id")?;

    let _crud_guard = state
        .harness_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("harness_crud_lock mutex poisoned".into()))?;
    let cfg_dir = state.active_config_dir();

    // Hold the store mutex across SQLite update + config.yaml write-through + compensation so no
    // concurrent snapshot or run start can ever observe a transient default from a failing PUT!
    let updated = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let previous = store.get_global_default_harness()?;
        let next = store
            .set_global_default_harness(clean)
            .map_err(|err| match err {
                factory_store::StoreError::CorruptRecord(msg) => ApiError::BadRequest(msg),
                other => other.into(),
            })?;
        if let Some(ref dir) = cfg_dir
            && let Err(err) = crate::config_dir::write_manifest_default_harness(dir, &next)
        {
            if let Err(rb_err) = store.set_global_default_harness(&previous) {
                return Err(ApiError::Internal(format!(
                    "failed to persist default_harness_id to config.yaml ({err}) AND failed to roll back SQLite to `{previous}` ({rb_err})"
                )));
            }
            return Err(ApiError::Internal(format!(
                "failed to persist default_harness_id to config.yaml: {err}"
            )));
        }
        next
    };

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "default_harness_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(UpdateDefaultHarnessResponse {
        ok: true,
        default_harness_id: updated,
    }))
}

fn harness_config_base_dir(state: &AppState) -> std::path::PathBuf {
    state
        .live_data_root()
        .or_else(|| state.work_root.parent().map(StdPath::to_path_buf))
        .unwrap_or_else(|| state.work_root.clone())
}

fn demo_catalog_for_profile(profile: &HarnessProfile) -> HarnessCatalogSnapshot {
    let models = match profile.kind {
        HarnessKind::Pi => vec![
            HarnessModelInfo {
                provider: "anthropic".into(),
                id: "claude-sonnet-4-6".into(),
                qualified_id: "anthropic/claude-sonnet-4-6".into(),
                name: "Claude Sonnet 4.6".into(),
                source: HarnessModelSource::Builtin,
                reasoning: true,
                context_window: Some(200_000),
                max_tokens: Some(64_000),
                cost_input_per_m: Some(3.0),
                cost_output_per_m: Some(15.0),
                base_url_host: Some("api.anthropic.com".into()),
                curated: true,
            },
            HarnessModelInfo {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                qualified_id: "openai/gpt-6.3-astra".into(),
                name: "GPT-6.3 Astra".into(),
                source: HarnessModelSource::Builtin,
                reasoning: true,
                context_window: Some(272_000),
                max_tokens: Some(128_000),
                cost_input_per_m: Some(8.0),
                cost_output_per_m: Some(40.0),
                base_url_host: Some("api.openai.com".into()),
                curated: true,
            },
        ],
        _ => vec![HarnessModelInfo {
            provider: "openai".into(),
            id: "gpt-6.3-astra".into(),
            qualified_id: "openai/gpt-6.3-astra".into(),
            name: "GPT-6.3 Astra".into(),
            source: HarnessModelSource::Custom,
            reasoning: true,
            context_window: Some(272_000),
            max_tokens: Some(128_000),
            cost_input_per_m: Some(8.0),
            cost_output_per_m: Some(40.0),
            base_url_host: None,
            curated: true,
        }],
    };
    HarnessCatalogSnapshot {
        harness_id: profile.id.clone(),
        agent_dir: "~/.aifragments-factory/demo".into(),
        models_json_exists: true,
        models_store_exists: true,
        last_modified_ms: Some(chrono::Utc::now().timestamp_millis()),
        models,
        warnings: vec![],
    }
}

async fn get_harnesses(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<HarnessProfile>>> {
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    Ok(Json(store.list_harness_profiles()?))
}

async fn post_create_harness(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<HarnessProfile>, JsonRejection>,
) -> ApiResult<Json<HarnessProfileActionResponse>> {
    let Json(payload) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let mut profile =
        validate_and_normalize_harness_profile(payload).map_err(ApiError::BadRequest)?;
    if profile.id != DEFAULT_HARNESS_ID {
        profile.builtin = false;
    }

    let _crud_guard = state
        .harness_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("harness_crud_lock poisoned".into()))?;
    let cfg_dir = if state.demo_mode {
        None
    } else {
        state.live_data_root()
    };

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        if let Some(ref dir) = cfg_dir {
            let (target, existed) = crate::config_dir::resolve_harness_file_path(dir, &profile.id)
                .map_err(ApiError::Conflict)?;
            if existed {
                return Err(ApiError::Conflict(format!(
                    "harness profile `{}` already exists on disk at `{}`",
                    profile.id,
                    target.display()
                )));
            }
        }
        let inserted = store.insert_harness_profile_if_absent(&profile)?;
        if !inserted {
            return Err(ApiError::Conflict(format!(
                "harness profile `{}` already exists",
                profile.id
            )));
        }
        if let Some(dir) = cfg_dir
            && let Err(err) = crate::config_dir::write_harness_profile_yaml(&dir, &profile)
        {
            let _ = store.delete_harness_profile_if_unreferenced(&profile.id);
            return Err(ApiError::Internal(format!(
                "failed to write harness YAML for `{}`: {err}",
                profile.id
            )));
        }
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_created".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(HarnessProfileActionResponse {
        ok: true,
        harness: profile,
    }))
}

async fn post_import_harness(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<ImportHarnessProfileRequest>, JsonRejection>,
) -> ApiResult<Json<HarnessProfileActionResponse>> {
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    if req.yaml.trim().is_empty() || req.yaml.len() > 128 * 1024 {
        return Err(ApiError::BadRequest(
            "harness YAML must be 1..=131072 bytes".into(),
        ));
    }
    let parsed: HarnessProfile = serde_yaml::from_str(&req.yaml)
        .map_err(|e| ApiError::BadRequest(format!("invalid harness YAML/JSON: {e}")))?;
    let mut profile =
        validate_and_normalize_harness_profile(parsed).map_err(ApiError::BadRequest)?;
    if profile.id != DEFAULT_HARNESS_ID {
        profile.builtin = false;
    }

    let _crud_guard = state
        .harness_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("harness_crud_lock poisoned".into()))?;
    let cfg_dir = if state.demo_mode {
        None
    } else {
        state.live_data_root()
    };

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let existing = store.get_harness_profile(&profile.id)?;
        if existing.is_some() && !req.overwrite {
            return Err(ApiError::Conflict(format!(
                "harness profile `{}` already exists (pass overwrite=true to replace)",
                profile.id
            )));
        }
        store
            .check_harness_kind_change_allowed(&profile)
            .map_err(|err| match err {
                factory_store::StoreError::CorruptRecord(msg) => ApiError::BadRequest(msg),
                factory_store::StoreError::TransitionConflict(msg) => ApiError::Conflict(msg),
                other => other.into(),
            })?;
        store.upsert_harness_profile(&profile)?;
        if let Some(dir) = cfg_dir
            && let Err(err) = crate::config_dir::write_harness_profile_yaml(&dir, &profile)
        {
            if let Some(prev) = existing {
                let _ = store.upsert_harness_profile(&prev);
            } else {
                let _ = store.delete_harness_profile_if_unreferenced(&profile.id);
            }
            return Err(ApiError::Internal(format!(
                "failed to persist imported harness `{}` YAML: {err}",
                profile.id
            )));
        }
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_imported".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(HarnessProfileActionResponse {
        ok: true,
        harness: profile,
    }))
}

async fn put_update_harness(
    State(state): State<Arc<AppState>>,
    Path(harness_id): Path<String>,
    payload: Result<Json<HarnessProfile>, JsonRejection>,
) -> ApiResult<Json<HarnessProfileActionResponse>> {
    validate_safe_id(&harness_id, "harness_id")?;
    let Json(payload) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let mut profile =
        validate_and_normalize_harness_profile(payload).map_err(ApiError::BadRequest)?;
    if profile.id != harness_id {
        return Err(ApiError::BadRequest(format!(
            "harness id in path (`{harness_id}`) must match body (`{}`)",
            profile.id
        )));
    }
    if profile.id != DEFAULT_HARNESS_ID {
        profile.builtin = false;
    }

    let _crud_guard = state
        .harness_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("harness_crud_lock poisoned".into()))?;
    let cfg_dir = if state.demo_mode {
        None
    } else {
        state.live_data_root()
    };

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let previous = store.get_harness_profile(&harness_id)?;
        store
            .check_harness_kind_change_allowed(&profile)
            .map_err(|err| match err {
                factory_store::StoreError::CorruptRecord(msg) => ApiError::BadRequest(msg),
                factory_store::StoreError::TransitionConflict(msg) => ApiError::Conflict(msg),
                other => other.into(),
            })?;
        let updated = store.update_harness_profile_if_exists(&profile)?;
        if !updated {
            return Err(ApiError::NotFound(format!(
                "harness profile `{harness_id}`"
            )));
        }
        if let Some(dir) = cfg_dir
            && let Err(err) = crate::config_dir::write_harness_profile_yaml(&dir, &profile)
        {
            if let Some(prev) = previous {
                let _ = store.upsert_harness_profile(&prev);
            }
            return Err(ApiError::Internal(format!(
                "failed to sync updated harness `{}` YAML: {err}",
                profile.id
            )));
        }
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(HarnessProfileActionResponse {
        ok: true,
        harness: profile,
    }))
}

async fn delete_harness(
    State(state): State<Arc<AppState>>,
    Path(harness_id): Path<String>,
) -> ApiResult<Json<DeleteHarnessProfileResponse>> {
    validate_safe_id(&harness_id, "harness_id")?;
    let _crud_guard = state
        .harness_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("harness_crud_lock poisoned".into()))?;
    let cfg_dir = if state.demo_mode {
        None
    } else {
        state.live_data_root()
    };

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let previous = store.get_harness_profile(&harness_id)?;
        let previous_nodes: Vec<Node> = store
            .list_nodes()?
            .into_iter()
            .filter(|n| n.provided_harnesses.iter().any(|h| h == &harness_id))
            .collect();
        match store.delete_harness_profile_if_unreferenced(&harness_id)? {
            HarnessProfileDeleteOutcome::Deleted => {}
            HarnessProfileDeleteOutcome::NotFound => {
                return Err(ApiError::NotFound(format!(
                    "harness profile `{harness_id}`"
                )));
            }
            HarnessProfileDeleteOutcome::BuiltInProtected => {
                return Err(ApiError::Conflict(format!(
                    "built-in harness profile `{harness_id}` cannot be deleted"
                )));
            }
            HarnessProfileDeleteOutcome::ReferencedByGlobalDefault => {
                return Err(ApiError::Conflict(format!(
                    "cannot delete harness profile `{harness_id}`: it is currently the Global Factory Default harness (switch the default first)"
                )));
            }
            HarnessProfileDeleteOutcome::ReferencedByProjects { project_ids } => {
                return Err(ApiError::Conflict(format!(
                    "cannot delete harness profile `{harness_id}`: set as default harness on project(s): {}",
                    project_ids.join(", ")
                )));
            }
            HarnessProfileDeleteOutcome::ReferencedByActiveRuns { run_ids } => {
                return Err(ApiError::Conflict(format!(
                    "cannot delete harness profile `{harness_id}`: actively used by run(s): {}",
                    run_ids.join(", ")
                )));
            }
            HarnessProfileDeleteOutcome::SoleHarnessOnNodes { node_ids } => {
                return Err(ApiError::Conflict(format!(
                    "cannot delete harness profile `{harness_id}`: it is the sole advertised harness on node(s): {} (reconfigure those nodes first)",
                    node_ids.join(", ")
                )));
            }
            HarnessProfileDeleteOutcome::SoleHarnessOnNodeGroups { group_ids } => {
                return Err(ApiError::Conflict(format!(
                    "cannot delete harness profile `{harness_id}`: it is the sole advertised harness on node group(s): {} (reconfigure those groups first)",
                    group_ids.join(", ")
                )));
            }
        }
        if let Some(dir) = cfg_dir
            && let Err(err) = crate::config_dir::remove_harness_profile_yaml(&dir, &harness_id)
        {
            // Restore BOTH the profile AND all affected multi-harness node bindings!
            if let Some(prev) = previous {
                let _ = store.upsert_harness_profile(&prev);
            }
            for node in previous_nodes {
                let _ = store.upsert_node(&node);
            }
            return Err(ApiError::Internal(format!(
                "failed to remove harness YAML for `{harness_id}`: {err}"
            )));
        }
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_deleted".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(DeleteHarnessProfileResponse {
        ok: true,
        id: harness_id,
    }))
}

async fn get_export_harness_yaml(
    State(state): State<Arc<AppState>>,
    Path(harness_id): Path<String>,
) -> ApiResult<Response> {
    validate_safe_id(&harness_id, "harness_id")?;
    let profile = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .get_harness_profile(&harness_id)?
            .ok_or_else(|| ApiError::NotFound(format!("harness profile `{harness_id}`")))?
    };
    let yaml = serde_yaml::to_string(&profile)
        .map_err(|e| ApiError::Internal(format!("failed to serialize harness YAML: {e}")))?;
    Ok(([(header::CONTENT_TYPE, "text/yaml; charset=utf-8")], yaml).into_response())
}

async fn get_harness_models(
    State(state): State<Arc<AppState>>,
    Path(harness_id): Path<String>,
) -> ApiResult<Json<HarnessCatalogSnapshot>> {
    validate_safe_id(&harness_id, "harness_id")?;
    let profile = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .get_harness_profile(&harness_id)?
            .ok_or_else(|| ApiError::NotFound(format!("harness profile `{harness_id}`")))?
    };
    if state.demo_mode {
        return Ok(Json(demo_catalog_for_profile(&profile)));
    }
    let base_dir = harness_config_base_dir(&state);
    let agent_dir = factory_harness::resolve_profile_agent_dir(&profile, &base_dir);
    let catalog = tokio::task::spawn_blocking(move || {
        factory_harness::read_pi_model_catalog(&profile, &agent_dir)
    })
    .await
    .map_err(|e| ApiError::Internal(format!("catalog read task failed: {e}")))?;
    Ok(Json(catalog))
}

async fn post_refresh_harness_catalog(
    State(state): State<Arc<AppState>>,
    Path(harness_id): Path<String>,
    payload: Option<Json<RefreshHarnessCatalogRequest>>,
) -> ApiResult<Json<RefreshHarnessCatalogResponse>> {
    validate_safe_id(&harness_id, "harness_id")?;
    let req = payload.map(|Json(p)| p).unwrap_or_default();
    for arg in &req.args {
        let lower = arg.trim().to_ascii_lowercase();
        if arg.len() > 400
            || arg.chars().any(|c| c.is_control())
            || factory_domain::looks_like_secret_value(arg)
            || lower.starts_with("--api-key")
            || lower.starts_with("--token")
            || lower.starts_with("--secret")
            || lower.starts_with("--password")
        {
            return Err(ApiError::BadRequest(
                "invalid or secret-bearing argument in refresh request".into(),
            ));
        }
    }

    let profile = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .get_harness_profile(&harness_id)?
            .ok_or_else(|| ApiError::NotFound(format!("harness profile `{harness_id}`")))?
    };
    if state.demo_mode {
        let catalog = demo_catalog_for_profile(&profile);
        return Ok(Json(RefreshHarnessCatalogResponse {
            ok: true,
            harness_id,
            dry_run: req.dry_run,
            changed: false,
            exit_code: 0,
            added: vec![],
            removed: vec![],
            notices: vec!["Simulated catalog refresh in --demo mode.".into()],
            stdout: String::new(),
            stderr: String::new(),
            catalog,
        }));
    }

    let refresh = profile.catalog_refresh.as_ref().ok_or_else(|| {
        ApiError::BadRequest(format!(
            "harness profile `{harness_id}` has no `catalog_refresh` command configured"
        ))
    })?;

    let base_dir = harness_config_base_dir(&state);
    let agent_dir = factory_harness::resolve_profile_agent_dir(&profile, &base_dir);
    std::fs::create_dir_all(&agent_dir).map_err(|e| {
        ApiError::Internal(format!(
            "failed to create managed agent dir `{}`: {e}",
            agent_dir.display()
        ))
    })?;

    let program = factory_harness::expand_tilde_path(&refresh.command[0]);
    let mut cmd = tokio::process::Command::new(&program);
    for arg in &refresh.command[1..] {
        let expanded = if arg.starts_with("~/") {
            factory_harness::expand_tilde_path(arg)
                .to_string_lossy()
                .into_owned()
        } else {
            arg.clone()
        };
        cmd.arg(expanded);
    }
    // P1 #13: Follow the documented API contract strictly — non-empty `req.args` overrides
    // `refresh.default_args` preserving exact caller order & repeated tokens!
    let trailing: Vec<String> = if req.args.is_empty() {
        refresh.default_args.clone()
    } else {
        req.args.clone()
    };
    for a in &trailing {
        cmd.arg(a);
    }
    if req.dry_run && !trailing.iter().any(|a| a == "--dry-run") {
        cmd.arg("--dry-run");
    }
    cmd.env("PI_CODING_AGENT_DIR", &agent_dir)
        .kill_on_drop(true);

    let timeout = std::time::Duration::from_secs(u64::from(refresh.timeout_secs));
    let out = match tokio::time::timeout(timeout, cmd.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(err)) => {
            return Err(ApiError::Internal(format!(
                "failed to spawn catalog refresh `{}`: {err}",
                program.display()
            )));
        }
        Err(_) => {
            return Err(ApiError::Internal(format!(
                "catalog refresh for `{harness_id}` timed out after {}s",
                refresh.timeout_secs
            )));
        }
    };

    let exit_code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();

    let mut changed = false;
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut notices = Vec::new();
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
        changed = parsed
            .get("changed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if let Some(arr) = parsed.get("added").and_then(|v| v.as_array()) {
            added = arr
                .iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect();
        }
        if let Some(arr) = parsed.get("removed").and_then(|v| v.as_array()) {
            removed = arr
                .iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect();
        }
        if let Some(arr) = parsed.get("notices").and_then(|v| v.as_array()) {
            notices = arr
                .iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect();
        }
    }

    let profile_for_read = profile.clone();
    let agent_for_read = agent_dir.clone();
    let catalog = tokio::task::spawn_blocking(move || {
        factory_harness::read_pi_model_catalog(&profile_for_read, &agent_for_read)
    })
    .await
    .map_err(|e| ApiError::Internal(format!("catalog read task failed: {e}")))?;

    if !req.dry_run && out.status.success() {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "harness_catalog_refreshed".into(),
            ts_ms: chrono::Utc::now().timestamp_millis(),
        });
    }

    Ok(Json(RefreshHarnessCatalogResponse {
        ok: out.status.success(),
        harness_id,
        dry_run: req.dry_run,
        changed,
        exit_code,
        added,
        removed,
        notices,
        stdout,
        stderr,
        catalog,
    }))
}

async fn post_copy_host_catalog(
    State(state): State<Arc<AppState>>,
    Path(harness_id): Path<String>,
) -> ApiResult<Json<CopyHostCatalogResponse>> {
    validate_safe_id(&harness_id, "harness_id")?;
    let profile = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .get_harness_profile(&harness_id)?
            .ok_or_else(|| ApiError::NotFound(format!("harness profile `{harness_id}`")))?
    };
    if state.demo_mode {
        return Ok(Json(CopyHostCatalogResponse {
            ok: true,
            harness_id,
            copied_files: vec!["models.json".into()],
            catalog: demo_catalog_for_profile(&profile),
        }));
    }
    if profile.agent_dir_mode != HarnessAgentDirMode::FactoryManaged {
        return Err(ApiError::BadRequest(format!(
            "harness profile `{harness_id}` uses host_symlink mode and already reads host models.json directly"
        )));
    }
    let host_dir = factory_harness::resolve_host_pi_agent_dir().ok_or_else(|| {
        ApiError::BadRequest("could not locate host Pi agent directory (~/.pi/agent)".into())
    })?;
    let src_models = host_dir.join("models.json");
    // P1 #8: Refuse symlinks on host `models.json` (prevents aliasing `auth.json`!) and verify
    // the file is a valid regular JSON model catalog before copying with private 0600 permissions.
    let src_meta = std::fs::symlink_metadata(&src_models).map_err(|_| {
        ApiError::NotFound(format!(
            "host catalog `{}` does not exist",
            src_models.display()
        ))
    })?;
    if src_meta.file_type().is_symlink() || !src_meta.is_file() {
        return Err(ApiError::BadRequest(format!(
            "host catalog `{}` must be a regular non-symlink file",
            src_models.display()
        )));
    }
    let bytes = std::fs::read(&src_models)
        .map_err(|e| ApiError::Internal(format!("failed to read host models.json: {e}")))?;
    let parsed_cat: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::BadRequest(format!("host models.json is not valid JSON: {e}")))?;
    if parsed_cat
        .get("providers")
        .and_then(|v| v.as_object())
        .is_none()
    {
        return Err(ApiError::BadRequest(
            "host models.json must contain a top-level `providers` object".into(),
        ));
    }

    let base_dir = harness_config_base_dir(&state);
    let managed_dir = factory_harness::resolve_profile_agent_dir(&profile, &base_dir);
    std::fs::create_dir_all(&managed_dir).map_err(|e| {
        ApiError::Internal(format!(
            "failed to create managed agent dir `{}`: {e}",
            managed_dir.display()
        ))
    })?;

    // Write exclusively with restrictive 0600 permissions and clean up temp on failure.
    let dst = managed_dir.join("models.json");
    let tmp = managed_dir.join(format!(".models.json.tmp-{}", Uuid::new_v4().simple()));
    let write_res: std::io::Result<()> = (|| {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(ApiError::Internal(format!(
            "failed to write temp models.json: {err}"
        )));
    }
    if let Err(err) = std::fs::rename(&tmp, &dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(ApiError::Internal(format!(
            "failed to commit managed models.json: {err}"
        )));
    }

    let profile_for_read = profile.clone();
    let catalog = tokio::task::spawn_blocking(move || {
        factory_harness::read_pi_model_catalog(&profile_for_read, &managed_dir)
    })
    .await
    .map_err(|e| ApiError::Internal(format!("catalog read task failed: {e}")))?;

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_catalog_copied".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(CopyHostCatalogResponse {
        ok: true,
        harness_id,
        copied_files: vec!["models.json".into()],
        catalog,
    }))
}

async fn put_node_harnesses(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<String>,
    payload: Result<Json<UpdateNodeHarnessesRequest>, JsonRejection>,
) -> ApiResult<Json<UpdateNodeHarnessesResponse>> {
    validate_safe_id(&node_id, "node_id")?;
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;

    let mut normalized = Vec::with_capacity(req.provided_harnesses.len());
    for raw in &req.provided_harnesses {
        let hid = raw.trim();
        if hid.is_empty() {
            continue;
        }
        validate_safe_id(hid, "provided_harnesses[]")?;
        if !normalized.iter().any(|e| e == hid) {
            normalized.push(hid.to_string());
        }
    }

    let updated = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let known = store.list_harness_profiles()?;
        for hid in &normalized {
            if hid != DEFAULT_HARNESS_ID && !known.iter().any(|p| p.id == *hid) {
                return Err(ApiError::BadRequest(format!(
                    "unknown harness profile `{hid}`"
                )));
            }
        }
        store.update_node_provided_harnesses(&node_id, &normalized)?
    };

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "node_harnesses_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(UpdateNodeHarnessesResponse {
        ok: true,
        node: updated,
    }))
}

async fn put_node_paths(
    State(state): State<Arc<AppState>>,
    Path(node_id): Path<String>,
    payload: Result<Json<UpdateNodePathsRequest>, JsonRejection>,
) -> ApiResult<Json<UpdateNodePathsResponse>> {
    validate_safe_id(&node_id, "node_id")?;
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;

    // Validate operator-supplied paths up front so invalid paths return 400 Bad Request (not 500)!
    let validated_work_root = match req.work_root {
        Some(opt) => Some(
            normalize_optional_node_path(opt, "node.work_root").map_err(ApiError::BadRequest)?,
        ),
        None => None,
    };
    let validated_projects_root = match req.projects_root {
        Some(opt) => Some(
            normalize_optional_node_path(opt, "node.projects_root")
                .map_err(ApiError::BadRequest)?,
        ),
        None => None,
    };

    let default_wr = state.work_root.to_string_lossy().into_owned();
    let (updated, effective_paths) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let node =
            store.update_node_paths(&node_id, validated_work_root, validated_projects_root)?;
        let groups = store.list_node_groups()?;
        let eff = resolve_effective_node_paths(&node, &groups, &default_wr)
            .map_err(ApiError::Conflict)?;
        (node, eff)
    };

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "node_paths_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(UpdateNodePathsResponse {
        ok: true,
        node: updated,
        effective_paths,
    }))
}

async fn get_node_groups(State(state): State<Arc<AppState>>) -> ApiResult<Json<Vec<NodeGroup>>> {
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    Ok(Json(store.list_node_groups()?))
}

fn validate_node_group_refs(store: &FactoryStore, group: &NodeGroup) -> ApiResult<()> {
    let nodes = store.list_nodes()?;
    for nid in &group.node_ids {
        if !nodes.iter().any(|n| &n.id == nid) {
            return Err(ApiError::BadRequest(format!(
                "unknown node `{}` in node_group.node_ids",
                nid.as_str()
            )));
        }
    }
    let profiles = store.list_harness_profiles()?;
    for hid in &group.provided_harnesses {
        if hid != DEFAULT_HARNESS_ID && !profiles.iter().any(|p| &p.id == hid) {
            return Err(ApiError::BadRequest(format!(
                "unknown harness profile `{hid}` in node_group.provided_harnesses"
            )));
        }
    }
    Ok(())
}

async fn post_create_node_group(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<NodeGroup>, JsonRejection>,
) -> ApiResult<Json<NodeGroupActionResponse>> {
    let Json(raw) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let group = validate_and_normalize_node_group(raw).map_err(ApiError::BadRequest)?;
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        if store.get_node_group(&group.id)?.is_some() {
            return Err(ApiError::Conflict(format!(
                "node group `{}` already exists",
                group.id
            )));
        }
        validate_node_group_refs(&store, &group)?;
        store.upsert_node_group(&group)?;
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "node_group_created".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(NodeGroupActionResponse {
        ok: true,
        node_group: group,
    }))
}

async fn put_update_node_group(
    State(state): State<Arc<AppState>>,
    Path(group_id): Path<String>,
    payload: Result<Json<NodeGroup>, JsonRejection>,
) -> ApiResult<Json<NodeGroupActionResponse>> {
    validate_safe_id(&group_id, "group_id")?;
    let Json(raw) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let group = validate_and_normalize_node_group(raw).map_err(ApiError::BadRequest)?;
    if group.id != group_id {
        return Err(ApiError::BadRequest(format!(
            "node_group id in path (`{group_id}`) must match body (`{}`)",
            group.id
        )));
    }
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        if store.get_node_group(&group_id)?.is_none() {
            return Err(ApiError::NotFound(format!("node group `{group_id}`")));
        }
        validate_node_group_refs(&store, &group)?;
        store.upsert_node_group(&group)?;
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "node_group_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(NodeGroupActionResponse {
        ok: true,
        node_group: group,
    }))
}

async fn delete_node_group(
    State(state): State<Arc<AppState>>,
    Path(group_id): Path<String>,
) -> ApiResult<Json<DeleteNodeGroupResponse>> {
    validate_safe_id(&group_id, "group_id")?;
    let deleted = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .delete_node_group(&group_id)
            .map_err(|err| match err {
                factory_store::StoreError::TransitionConflict(msg) => ApiError::Conflict(msg),
                other => other.into(),
            })?
    };
    if !deleted {
        return Err(ApiError::NotFound(format!("node group `{group_id}`")));
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "node_group_deleted".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(DeleteNodeGroupResponse {
        ok: true,
        id: group_id,
    }))
}

async fn get_harness_rules(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<HarnessFallbackRule>>> {
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    Ok(Json(store.list_harness_fallback_rules()?))
}

fn validate_harness_rule_refs(store: &FactoryStore, rule: &HarnessFallbackRule) -> ApiResult<()> {
    if rule.persona_id != "*" && store.get_persona(&rule.persona_id)?.is_none() {
        return Err(ApiError::BadRequest(format!(
            "unknown persona `{}` in harness_fallback_rule",
            rule.persona_id
        )));
    }
    let profiles = store.list_harness_profiles()?;
    let find_prof = |hid: &str| {
        profiles.iter().find(|p| p.id == hid).cloned().or_else(|| {
            if hid == DEFAULT_HARNESS_ID {
                Some(builtin_pi_plain_profile())
            } else {
                None
            }
        })
    };
    if let Some(ref from_h) = rule.from_harness_id
        && find_prof(from_h).is_none()
    {
        return Err(ApiError::BadRequest(format!(
            "unknown from_harness_id `{from_h}` in harness_fallback_rule"
        )));
    }
    for target in &rule.target_harness_ids {
        let Some(prof) = find_prof(target) else {
            return Err(ApiError::BadRequest(format!(
                "unknown target harness `{target}` in harness_fallback_rule"
            )));
        };
        if prof.kind != HarnessKind::Pi {
            return Err(ApiError::BadRequest(format!(
                "target harness `{target}` uses non-Pi kind `{:?}` which cannot execute workflow stages",
                prof.kind
            )));
        }
    }
    Ok(())
}

async fn post_create_harness_rule(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<HarnessFallbackRule>, JsonRejection>,
) -> ApiResult<Json<HarnessFallbackRuleActionResponse>> {
    let Json(raw) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let rule = validate_and_normalize_harness_fallback_rule(raw).map_err(ApiError::BadRequest)?;
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        if store.get_harness_fallback_rule(&rule.id)?.is_some() {
            return Err(ApiError::Conflict(format!(
                "harness fallback rule `{}` already exists",
                rule.id
            )));
        }
        validate_harness_rule_refs(&store, &rule)?;
        store.upsert_harness_fallback_rule(&rule)?;
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_rule_created".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(HarnessFallbackRuleActionResponse { ok: true, rule }))
}

async fn put_update_harness_rule(
    State(state): State<Arc<AppState>>,
    Path(rule_id): Path<String>,
    payload: Result<Json<HarnessFallbackRule>, JsonRejection>,
) -> ApiResult<Json<HarnessFallbackRuleActionResponse>> {
    validate_safe_id(&rule_id, "rule_id")?;
    let Json(raw) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let rule = validate_and_normalize_harness_fallback_rule(raw).map_err(ApiError::BadRequest)?;
    if rule.id != rule_id {
        return Err(ApiError::BadRequest(format!(
            "rule id in path (`{rule_id}`) must match body (`{}`)",
            rule.id
        )));
    }
    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        if store.get_harness_fallback_rule(&rule_id)?.is_none() {
            return Err(ApiError::NotFound(format!(
                "harness fallback rule `{rule_id}`"
            )));
        }
        validate_harness_rule_refs(&store, &rule)?;
        store.upsert_harness_fallback_rule(&rule)?;
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_rule_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(HarnessFallbackRuleActionResponse { ok: true, rule }))
}

async fn delete_harness_rule(
    State(state): State<Arc<AppState>>,
    Path(rule_id): Path<String>,
) -> ApiResult<Json<DeleteHarnessFallbackRuleResponse>> {
    validate_safe_id(&rule_id, "rule_id")?;
    let deleted = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.delete_harness_fallback_rule(&rule_id)?
    };
    if !deleted {
        return Err(ApiError::NotFound(format!(
            "harness fallback rule `{rule_id}`"
        )));
    }
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_rule_deleted".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(DeleteHarnessFallbackRuleResponse {
        ok: true,
        id: rule_id,
    }))
}

async fn get_harness_types(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<HarnessTypeConfig>>> {
    let store = state
        .store
        .lock()
        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
    Ok(Json(store.list_harness_types()?))
}

async fn put_update_harness_type(
    State(state): State<Arc<AppState>>,
    Path(kind_raw): Path<String>,
    payload: Result<Json<HarnessTypeConfig>, JsonRejection>,
) -> ApiResult<Json<HarnessTypeActionResponse>> {
    let kind = HarnessKind::parse_slug(&kind_raw)
        .ok_or_else(|| ApiError::BadRequest(format!("unknown harness kind `{kind_raw}`")))?;
    let Json(payload) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    if payload.kind != kind {
        return Err(ApiError::BadRequest(format!(
            "harness kind in path (`{}`) must match body (`{}`)",
            kind.slug(),
            payload.kind.slug()
        )));
    }
    let cfg = validate_and_normalize_harness_type_config(payload).map_err(ApiError::BadRequest)?;

    let _crud_guard = state
        .harness_crud_lock
        .lock()
        .map_err(|_| ApiError::Internal("harness_crud_lock poisoned".into()))?;
    let cfg_dir = if state.demo_mode {
        None
    } else {
        state.live_data_root()
    };

    {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let previous = store.get_harness_type(kind)?;
        store.upsert_harness_type(&cfg)?;
        if let Some(dir) = cfg_dir
            && let Err(err) = crate::config_dir::write_harness_type_yaml(&dir, &cfg)
        {
            let _ = store.upsert_harness_type(&previous);
            return Err(ApiError::Internal(format!(
                "failed to persist harness-type `{}` YAML: {err}",
                kind.slug()
            )));
        }
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_type_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(HarnessTypeActionResponse {
        ok: true,
        harness_type: cfg,
    }))
}

async fn put_project_harness(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
    payload: Result<Json<UpdateProjectHarnessRequest>, JsonRejection>,
) -> ApiResult<Json<UpdateProjectHarnessResponse>> {
    validate_safe_id(&project_id, "project_id")?;
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let normalized = req
        .default_harness_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref hid) = normalized {
        validate_safe_id(hid, "default_harness_id")?;
    }

    let updated = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        if let Some(ref hid) = normalized
            && hid != DEFAULT_HARNESS_ID
            && store.get_harness_profile(hid)?.is_none()
        {
            return Err(ApiError::BadRequest(format!(
                "unknown harness profile `{hid}`"
            )));
        }
        store
            .update_project_default_harness(&project_id, normalized.as_deref())
            .map_err(|err| match err {
                factory_store::StoreError::CorruptRecord(msg)
                | factory_store::StoreError::TransitionConflict(msg) => ApiError::BadRequest(msg),
                other => other.into(),
            })?
    };

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "project_harness_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(UpdateProjectHarnessResponse {
        ok: true,
        project: updated,
    }))
}

/// Delete a Project and its SQLite-owned records (`DELETE /api/projects/{id}`, Track 1A / `fb-047ebbda`).
/// Requires loopback or admin; refuses `409 Conflict` if any non-terminal Runs exist,
/// and NEVER deletes or modifies user source git repositories on disk.
async fn delete_project(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<DeleteProjectResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Deleting projects is disabled in --demo mode.".into(),
        ));
    }
    validate_safe_id(&project_id, "project_id")?;
    let _sync_write = state.memory_sync_lock.write().await;

    // P1 #3: Scope surviving ownership STRICTLY to the deleted project's canonical `memory_root`,
    // pre-check eligibility, and write `.factory-retired` tombstones fallibly BEFORE committing
    // SQLite deletion (rolling back any newly created tombstones if SQLite deletion fails/conflicts)!
    let canonical_root_key = |raw: &str| -> std::path::PathBuf {
        let p = std::path::PathBuf::from(raw);
        std::fs::canonicalize(&p).unwrap_or(p)
    };
    let (
        pre_project,
        pre_repo_slugs,
        same_root_surviving_proj_slugs,
        same_root_surviving_repo_slugs,
    ) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let projects = store.list_projects()?;
        let Some(target) = projects.iter().find(|p| p.id == project_id).cloned() else {
            return Err(ApiError::NotFound(format!(
                "project `{project_id}` not found"
            )));
        };
        let target_reqs: std::collections::BTreeSet<String> = store
            .list_requirements()?
            .into_iter()
            .filter(|r| r.project_id == project_id)
            .map(|r| r.id)
            .collect();
        let active_run_ids: Vec<String> = store
            .list_runs()?
            .into_iter()
            .filter(|r| {
                target_reqs.contains(&r.requirement_id)
                    && !matches!(
                        r.status,
                        RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
                    )
            })
            .map(|r| r.id)
            .collect();
        if !active_run_ids.is_empty() {
            return Err(ApiError::Conflict(format!(
                "project `{project_id}` cannot be deleted while {} active run(s) remain ({}); abort or complete them first",
                active_run_ids.len(),
                active_run_ids.join(", ")
            )));
        }

        let target_root_key = canonical_root_key(&target.memory_root);
        let same_root_other_proj_ids: std::collections::BTreeSet<String> = projects
            .iter()
            .filter(|p| p.id != project_id && canonical_root_key(&p.memory_root) == target_root_key)
            .map(|p| p.id.clone())
            .collect();
        let same_root_other_proj_slugs: std::collections::BTreeSet<String> = projects
            .iter()
            .filter(|p| same_root_other_proj_ids.contains(&p.id))
            .map(|p| p.slug.clone())
            .collect();
        let repos = store.list_repositories()?;
        let target_repo_slugs: Vec<String> = repos
            .iter()
            .filter(|r| r.project_id == project_id)
            .map(|r| r.slug.clone())
            .collect();
        let same_root_other_repo_slugs: std::collections::BTreeSet<String> = repos
            .iter()
            .filter(|r| same_root_other_proj_ids.contains(&r.project_id))
            .map(|r| r.slug.clone())
            .collect();
        (
            target,
            target_repo_slugs,
            same_root_other_proj_slugs,
            same_root_other_repo_slugs,
        )
    };

    // Prepare non-destructive `.factory-retired` tombstones BEFORE committing SQLite deletion so
    // any filesystem error aborts cleanly without leaving an unowned directory blocking strict scans!
    let mem_root = std::path::PathBuf::from(&pre_project.memory_root);
    let now_ms = chrono::Utc::now().timestamp_millis();
    // Track `(marker_path, previous_bytes)` so rollback removes newly created markers AND restores
    // any overwritten existing markers byte-for-byte (P1 #3b & #3c)!
    let mut staged_tombstones: Vec<(std::path::PathBuf, Option<Vec<u8>>)> = Vec::new();
    let rollback_tombstones = |entries: &mut Vec<(std::path::PathBuf, Option<Vec<u8>>)>| {
        for (p, prev) in entries.drain(..).rev() {
            match prev {
                Some(bytes) => {
                    let _ = crate::config_dir::write_file_atomic(&p, &bytes);
                }
                None => {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    };
    let mut stage_tombstone = |dir: std::path::PathBuf,
                               scope_kind: &'static str|
     -> Result<(), ApiError> {
        let meta = match std::fs::symlink_metadata(&dir) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                rollback_tombstones(&mut staged_tombstones);
                return Err(ApiError::Internal(format!(
                    "failed inspecting memory scope directory `{}`: {err}",
                    dir.display()
                )));
            }
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Ok(());
        }
        let marker_path = dir.join(factory_memory::RETIRED_MEMORY_SCOPE_MARKER);
        let prev_bytes: Option<Vec<u8>> = match std::fs::symlink_metadata(&marker_path) {
            Ok(m) => {
                if m.file_type().is_symlink() || !m.is_file() {
                    rollback_tombstones(&mut staged_tombstones);
                    return Err(ApiError::Internal(format!(
                        "retired memory tombstone `{}` is not a regular file",
                        marker_path.display()
                    )));
                }
                // Fail closed on unreadable existing markers (e.g. 0o200) so we NEVER
                // downgrade an unreadable `project_qualified` marker and can restore bytes on rollback!
                let bytes = match std::fs::read(&marker_path) {
                    Ok(b) => b,
                    Err(err) => {
                        rollback_tombstones(&mut staged_tombstones);
                        return Err(ApiError::Internal(format!(
                            "failed reading existing retired memory tombstone `{}`: {err}",
                            marker_path.display()
                        )));
                    }
                };
                if scope_kind == "legacy_repo"
                    && serde_json::from_slice::<serde_json::Value>(&bytes)
                        .ok()
                        .and_then(|v| {
                            v.get("scope_kind")
                                .and_then(|k| k.as_str())
                                .map(|k| k == "project_qualified")
                        })
                        .unwrap_or(false)
                {
                    return Ok(());
                }
                Some(bytes)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                rollback_tombstones(&mut staged_tombstones);
                return Err(ApiError::Internal(format!(
                    "failed inspecting retired memory tombstone `{}`: {err}",
                    marker_path.display()
                )));
            }
        };
        let marker_body = serde_json::json!({
            "scope_kind": scope_kind,
            "retired_project_id": pre_project.id,
            "retired_project_slug": pre_project.slug,
            "retired_at_ms": now_ms,
        })
        .to_string();
        if let Err(err) = crate::config_dir::write_file_atomic(&marker_path, marker_body.as_bytes())
        {
            rollback_tombstones(&mut staged_tombstones);
            return Err(ApiError::Internal(format!(
                "failed writing retired memory tombstone at `{}`: {err}",
                marker_path.display()
            )));
        }
        staged_tombstones.push((marker_path, prev_bytes));
        Ok(())
    };

    if !same_root_surviving_proj_slugs.contains(&pre_project.slug) {
        stage_tombstone(mem_root.join("projects").join(&pre_project.slug), "project")?;
        // Mark `repos/<proj_slug>/` specifically as `project_qualified` so an unrelated surviving
        // repository whose slug equals `pre_project.slug` can NEVER recursively adopt it!
        stage_tombstone(
            mem_root.join("repos").join(&pre_project.slug),
            "project_qualified",
        )?;
    }
    for rslug in &pre_repo_slugs {
        if !same_root_surviving_repo_slugs.contains(rslug)
            && !same_root_surviving_proj_slugs.contains(rslug)
            && rslug != &pre_project.slug
        {
            stage_tombstone(mem_root.join("repos").join(rslug), "legacy_repo")?;
        }
    }

    let outcome = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.delete_project_atomic(&project_id)
    };

    match outcome {
        Ok(factory_store::ProjectDeleteOutcome::Deleted {
            deleted_repositories,
            deleted_requirements,
            deleted_runs,
        }) => {
            state.broadcast(DaemonSseEvent::StateUpdated {
                reason: "project_deleted".into(),
                ts_ms: chrono::Utc::now().timestamp_millis(),
            });
            Ok(Json(DeleteProjectResponse {
                ok: true,
                project_id,
                deleted_repositories,
                deleted_requirements,
                deleted_runs,
            }))
        }
        other => {
            rollback_tombstones(&mut staged_tombstones);
            match other? {
                factory_store::ProjectDeleteOutcome::NotFound => Err(ApiError::NotFound(format!(
                    "project `{project_id}` not found"
                ))),
                factory_store::ProjectDeleteOutcome::HasActiveRuns { run_ids } => {
                    Err(ApiError::Conflict(format!(
                        "project `{project_id}` cannot be deleted while {} active run(s) remain ({}); abort or complete them first",
                        run_ids.len(),
                        run_ids.join(", ")
                    )))
                }
                factory_store::ProjectDeleteOutcome::Deleted { .. } => unreachable!(),
            }
        }
    }
}

async fn put_update_project(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
    payload: Result<Json<UpdateProjectRequest>, JsonRejection>,
) -> ApiResult<Json<UpdateProjectResponse>> {
    validate_safe_id(&project_id, "project_id")?;
    let Json(mut req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    // Do not accept bindings before the route can validate plugin and project references.
    if req.tracker_link.is_some() {
        return Err(ApiError::BadRequest(
            "tracker link updates are not supported yet".into(),
        ));
    }
    if let Some(slugs) = &req.memory_templates {
        req.memory_templates = Some(normalize_templates(slugs)?);
    }

    if let Some(ref raw_wf) = req.workflow_id {
        let wf = raw_wf.trim();
        validate_safe_id(wf, "workflow_id")?;
        let known_wf = wf == "default-sdlc-v1" || state.resolve_workflow_yaml_by_id(wf).is_some();
        if !known_wf {
            return Err(ApiError::BadRequest(format!("unknown workflow_id `{wf}`")));
        }
    }

    let _mem_guard = if req.memory_root.is_some() || req.memory_templates.is_some() {
        Some(state.memory_sync_lock.write().await)
    } else {
        None
    };

    let prospective_docs = if let Some(ref raw_mem) = req.memory_root {
        let mem = raw_mem.trim();
        if mem.is_empty()
            || !StdPath::new(mem).is_absolute()
            || StdPath::new(mem)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(ApiError::BadRequest(
                "memory_root must be an absolute path without `..` traversal".into(),
            ));
        }
        if state.demo_mode {
            None
        } else {
            let (all_projects, all_repos, prev_root) = {
                let store = state
                    .store
                    .lock()
                    .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                let mut all_projects = store.list_projects()?;
                let all_repos = store.list_repositories()?;
                let target = all_projects
                    .iter_mut()
                    .find(|p| p.id == project_id)
                    .ok_or_else(|| ApiError::NotFound(format!("project `{project_id}`")))?;
                let prev_root = std::path::PathBuf::from(&target.memory_root);
                target.memory_root = mem.to_string();
                (all_projects, all_repos, prev_root)
            };
            // Pre-scan the COMPLETE prospective memory state (all disjoint roots including this
            // project's previous custom root + all indexed repositories) BEFORE touching SQLite,
            // then commit settings + FTS5 docs atomically!
            Some(state.scan_prospective_memory_docs_with_extra_disjoint(
                &all_projects,
                &all_repos,
                &[prev_root],
            )?)
        }
    } else {
        None
    };

    // P1 #5: Serialize binding validation + persistence under `plugin_crud_lock` (consistent lock
    // order `plugin_crud_lock -> store`) so concurrent plugin deletion/kind-change cannot race!
    let updated = {
        let _plugin_lock = if req.pr_plugin_id.is_some() {
            Some(
                state
                    .plugin_crud_lock
                    .lock()
                    .map_err(|_| ApiError::Internal("plugin_crud_lock poisoned".into()))?,
            )
        } else {
            None
        };
        if let Some(Some(ref pid)) = req.pr_plugin_id {
            let trimmed = pid.trim();
            if !trimmed.is_empty() {
                validate_safe_id(trimmed, "pr_plugin_id")?;
                let reg = state.engine.pr_plugin_registry_snapshot();
                if reg.get(trimmed).is_none() {
                    return Err(ApiError::BadRequest(format!(
                        "unknown PR plugin profile `{trimmed}` (configure it under ~/.aifragments-factory/plugins/*.yaml first)"
                    )));
                }
            }
        }

        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .update_project_settings_with_memory_docs(
                &project_id,
                &req,
                prospective_docs.as_deref(),
            )
            .map_err(|err| match err {
                factory_store::StoreError::CorruptRecord(msg) => ApiError::BadRequest(msg),
                factory_store::StoreError::TransitionConflict(msg) => ApiError::Conflict(msg),
                other => other.into(),
            })?
    };

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "project_settings_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(UpdateProjectResponse {
        ok: true,
        project: updated,
    }))
}

async fn put_update_repository_settings(
    State(state): State<Arc<AppState>>,
    Path((project_id, repo_id)): Path<(String, String)>,
    payload: Result<Json<UpdateRepositorySettingsRequest>, JsonRejection>,
) -> ApiResult<Json<UpdateRepositorySettingsResponse>> {
    validate_safe_id(&project_id, "project_id")?;
    validate_safe_id(&repo_id, "repo_id")?;
    let Json(mut req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;

    let affects_memory = req.default_branch.is_some() || req.in_repo_memory_paths.is_some();
    let _mem_guard = if affects_memory {
        Some(state.memory_sync_lock.write().await)
    } else {
        None
    };

    let existing = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .list_repositories()?
            .into_iter()
            .find(|r| r.id == repo_id && r.project_id == project_id)
            .ok_or_else(|| {
                ApiError::NotFound(format!("repository `{repo_id}` in project `{project_id}`"))
            })?
    };

    // For configured local checkouts (non-URL-only repos), reject unavailable/missing checkout
    // directories BEFORE committing memory-affecting settings (`default_branch` or `in_repo_memory_paths`)!
    let has_local_checkout = !existing.local_path.trim().is_empty();
    if affects_memory && has_local_checkout && !StdPath::new(&existing.local_path).is_dir() {
        return Err(ApiError::BadRequest(format!(
            "repository `{}` local checkout `{}` does not exist or is not a directory",
            existing.slug, existing.local_path
        )));
    }

    if let Some(ref raw_branch) = req.default_branch {
        if has_local_checkout && !is_local_git_repo_root(StdPath::new(&existing.local_path)).await?
        {
            return Err(ApiError::BadRequest(format!(
                "repository `{}` local checkout `{}` is not a git repository root",
                existing.slug, existing.local_path
            )));
        }
        let validated_branch = validate_local_git_default_branch(
            &existing.slug,
            StdPath::new(&existing.local_path),
            raw_branch,
        )
        .await?;
        req.default_branch = Some(validated_branch);
    }

    let normalized_candidate_paths: Option<Vec<String>> = if let Some(ref raw_paths) =
        req.in_repo_memory_paths
    {
        let mut deduped = Vec::with_capacity(raw_paths.len());
        for p in raw_paths {
            let s = p.trim();
            if s.is_empty() {
                continue;
            }
            let norm = s.trim_end_matches(['/', '\\']);
            if norm.is_empty()
                || norm.len() > 300
                || norm.starts_with('/')
                || norm.starts_with('\\')
                || norm.chars().any(|c| c.is_control())
                || norm
                    .split(['/', '\\'])
                    .any(|seg| seg == "." || seg == ".." || seg.is_empty())
            {
                return Err(ApiError::BadRequest(format!(
                    "in_repo_memory_paths entry `{s}` must be a clean relative path without `.` or `..`"
                )));
            }
            if !deduped.iter().any(|e| e == norm) {
                deduped.push(norm.to_string());
            }
        }
        Some(deduped)
    } else {
        None
    };
    if let Some(norm_paths) = normalized_candidate_paths {
        req.in_repo_memory_paths = Some(norm_paths);
    }

    // Pre-scan the COMPLETE prospective memory state (all disjoint roots + ALL indexed
    // repositories, with this repository's updated branch/paths applied) BEFORE committing SQLite,
    // then publish settings + FTS5 docs atomically in ONE SQLite write transaction!
    let prospective_docs = if affects_memory && !state.demo_mode {
        let (all_projects, mut all_repos) = {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            (store.list_projects()?, store.list_repositories()?)
        };
        let target = all_repos
            .iter_mut()
            .find(|r| r.id == repo_id && r.project_id == project_id)
            .ok_or_else(|| {
                ApiError::NotFound(format!("repository `{repo_id}` in project `{project_id}`"))
            })?;
        if let Some(ref b) = req.default_branch {
            target.default_branch = b.clone();
        }
        if let Some(ref p) = req.in_repo_memory_paths {
            target.in_repo_memory_paths = p.clone();
        }
        Some(state.scan_prospective_memory_docs(&all_projects, &all_repos)?)
    } else {
        None
    };

    // P1 #5: Serialize repository binding validation + persistence under `plugin_crud_lock`!
    let updated = {
        let _plugin_lock = if req.pr_plugin_id.is_some() {
            Some(
                state
                    .plugin_crud_lock
                    .lock()
                    .map_err(|_| ApiError::Internal("plugin_crud_lock poisoned".into()))?,
            )
        } else {
            None
        };
        if let Some(Some(ref pid)) = req.pr_plugin_id {
            let trimmed = pid.trim();
            if !trimmed.is_empty() {
                validate_safe_id(trimmed, "pr_plugin_id")?;
                let reg = state.engine.pr_plugin_registry_snapshot();
                if reg.get(trimmed).is_none() {
                    return Err(ApiError::BadRequest(format!(
                        "unknown PR plugin profile `{trimmed}` (configure it under ~/.aifragments-factory/plugins/*.yaml first)"
                    )));
                }
            }
        }

        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .update_repository_settings_with_memory_docs(
                &project_id,
                &repo_id,
                &req,
                prospective_docs.as_deref(),
            )
            .map_err(|err| match err {
                factory_store::StoreError::CorruptRecord(msg) => ApiError::BadRequest(msg),
                factory_store::StoreError::TransitionConflict(msg) => ApiError::Conflict(msg),
                other => other.into(),
            })?
    };

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "repository_settings_updated".into(),
        ts_ms: chrono::Utc::now().timestamp_millis(),
    });
    Ok(Json(UpdateRepositorySettingsResponse {
        ok: true,
        repository: updated,
    }))
}

async fn get_harness_tests(
    State(state): State<Arc<AppState>>,
) -> ApiResult<Json<ListHarnessTestsResponse>> {
    let sessions = state.reconcile_harness_tests().await?;
    Ok(Json(ListHarnessTestsResponse { sessions }))
}

/// Resolve whether persisted Project policy permits `--approve` (`trust_project_pi`) for `cwd`.
///
/// Scratch workspaces and directories outside registered repositories ALWAYS return `false`.
/// When `cwd` equals or is nested inside one or more registered repositories, EVERY matching
/// owning project must explicitly enable `trust_project_pi`.
fn resolve_project_trust_policy_for_cwd(store: &FactoryStore, cwd: &StdPath) -> ApiResult<bool> {
    let Ok(canonical_cwd) = std::fs::canonicalize(cwd) else {
        return Ok(false);
    };
    let projects: std::collections::BTreeMap<String, Project> = store
        .list_projects()?
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();
    let repos = store.list_repositories()?;
    let mut matched_project_ids = std::collections::BTreeSet::new();
    for repo in repos {
        if let Ok(canonical_repo) = std::fs::canonicalize(&repo.local_path)
            && canonical_cwd.starts_with(&canonical_repo)
        {
            matched_project_ids.insert(repo.project_id);
        }
    }
    if matched_project_ids.is_empty() {
        return Ok(false);
    }
    Ok(matched_project_ids
        .iter()
        .all(|pid| projects.get(pid).is_some_and(|p| p.trust_project_pi)))
}

fn structured_takeover_blocks_teardown(tier: HarnessTier, stage_dir: &StdPath) -> Option<String> {
    if tier != HarnessTier::Structured {
        return None;
    }
    match read_pi_bridge_takeover_state(stage_dir) {
        Ok(false) => None,
        Ok(true) => Some("human takeover is active in Rex".into()),
        Err(err) => Some(format!("bridge takeover cursor unreadable/corrupt: {err}")),
    }
}

async fn post_start_harness_test(
    State(state): State<Arc<AppState>>,
    payload: Result<Json<StartHarnessTestRequest>, JsonRejection>,
) -> ApiResult<Json<StartHarnessTestResponse>> {
    if state.demo_mode {
        return Err(ApiError::BadRequest(
            "Live harness tests are disabled in --demo mode. Restart factoryd without --demo to launch real Rex harness sessions."
                .into(),
        ));
    }
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let harness_id = req.harness_id.trim();
    let node_id = req.node_id.trim();
    let persona_id = req.persona_id.trim();
    validate_safe_id(harness_id, "harness_id")?;
    validate_safe_id(node_id, "node_id")?;
    validate_safe_id(persona_id, "persona_id")?;

    let now_ms = chrono::Utc::now().timestamp_millis();
    let short_id = Uuid::new_v4().simple().to_string()[..8].to_string();
    let test_id = format!("htest-{short_id}");
    let test_root = state.harness_test_dir(&test_id)?;
    let stage_dir = test_root.join("stage");

    // Validate optional `cwd` BEFORE touching the filesystem so rejected requests create zero directories.
    let (cwd, scratch_workspace) = match req.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        Some(raw_cwd) => {
            if raw_cwd.chars().any(|c| c.is_control()) {
                return Err(ApiError::BadRequest(
                    "cwd must not contain control characters".into(),
                ));
            }
            let p = StdPath::new(raw_cwd);
            if !p.is_absolute() {
                return Err(ApiError::BadRequest("cwd must be an absolute path".into()));
            }
            if p.components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return Err(ApiError::BadRequest(
                    "cwd must not contain `..` path traversal components".into(),
                ));
            }
            if !p.is_dir() {
                return Err(ApiError::BadRequest(format!(
                    "cwd `{raw_cwd}` does not exist or is not a directory"
                )));
            }
            (raw_cwd.to_string(), false)
        }
        None => {
            let scratch_cwd = test_root.join("workspace");
            (scratch_cwd.to_string_lossy().into_owned(), true)
        }
    };

    let (node, profile, type_cfg, persona, eff_persona, project_allows_trust) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let node = store
            .list_nodes()?
            .into_iter()
            .find(|n| n.id.0 == node_id)
            .ok_or_else(|| ApiError::NotFound(format!("node `{node_id}`")))?;
        if node.id != *state.transport.node_id() {
            return Err(ApiError::BadRequest(format!(
                "node `{node_id}` is not the active local transport node (`{}`); remote SSH harness tests are not yet supported on this daemon",
                state.transport.node_id().0
            )));
        }
        let mut profile = match store.get_harness_profile(harness_id)? {
            Some(p) => p,
            None if harness_id == DEFAULT_HARNESS_ID => builtin_pi_plain_profile(),
            None => {
                return Err(ApiError::NotFound(format!(
                    "harness profile `{harness_id}`"
                )));
            }
        };
        if !node.provided_harnesses.is_empty()
            && !node.provided_harnesses.iter().any(|h| h == &profile.id)
        {
            return Err(ApiError::BadRequest(format!(
                "node `{node_id}` does not provide harness `{harness_id}`"
            )));
        }
        let persona = store
            .list_personas()?
            .into_iter()
            .find(|p| p.id == persona_id)
            .ok_or_else(|| ApiError::NotFound(format!("persona `{persona_id}`")))?;
        if profile.agent_dir_mode == HarnessAgentDirMode::FactoryManaged {
            let base_dir = harness_config_base_dir(&state);
            let managed_dir = factory_harness::resolve_profile_agent_dir(&profile, &base_dir);
            profile.managed_agent_dir = Some(managed_dir.to_string_lossy().into_owned());
        }
        let type_cfg = store.get_harness_type(profile.kind)?;
        let mut eff = persona.clone();
        eff.models = profile.effective_models_for_persona(&persona).to_vec();
        if profile.kind == HarnessKind::Pi && eff.models.is_empty() {
            return Err(ApiError::BadRequest(format!(
                "persona `{}` has no models configured on harness `{}`",
                persona.id, profile.id
            )));
        }
        if profile.binary.trim().is_empty() {
            return Err(ApiError::BadRequest(format!(
                "harness profile `{}` has an empty binary path",
                profile.id
            )));
        }
        let allows_trust = if scratch_workspace {
            false
        } else {
            resolve_project_trust_policy_for_cwd(&store, StdPath::new(&cwd))?
        };
        (node, profile, type_cfg, persona, eff, allows_trust)
    };

    // Enforce persisted Project policy: never allow `--approve` unless the owning registered
    // Project explicitly opted into `trust_project_pi: true`.
    if req.trust_project_pi == Some(true) && !project_allows_trust {
        return Err(ApiError::BadRequest(
            "trust_project_pi (--approve) is only permitted for repositories belonging to a registered Project with trust_project_pi enabled"
                .into(),
        ));
    }
    let trust_project_pi = project_allows_trust && req.trust_project_pi.unwrap_or(false);

    let workspace = RequirementWorkspace::new(
        test_root.to_string_lossy(),
        vec![RepoWorktree {
            repo_id: format!("harness-test-{short_id}"),
            slug: "workspace".into(),
            path: cwd.clone(),
            branch: "HEAD".into(),
            base_ref: "main".into(),
        }],
    )
    .map_err(|e| ApiError::BadRequest(e.to_string()))?;

    let initial_prompt = req
        .prompt
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let session_label = format!("factory-test-{}-{short_id}", slugify(&profile.id));
    let window_label = format!("test-{}", slugify(&persona.id));

    // Stage immutable persona resources BEFORE creating per-test directories, and NEVER write
    // the interactive operator prompt into shared content-addressed Execution Bundles (it lives
    // strictly inside per-test `stage/stage-prompt.md` which is deleted on Stop).
    let has_bundle_resources = !eff_persona.skills.is_empty()
        || eff_persona
            .extensions
            .iter()
            .any(|e| e != "factory-bridge.ts");
    let bundle_dir = if profile.kind == HarnessKind::Pi && has_bundle_resources {
        let builder = BundleBuilder::new(state.work_root.clone(), state.active_config_dir());
        let published = builder
            .build_and_publish(
                state.transport.as_ref(),
                &eff_persona,
                "",
                "harness-test",
                "",
            )
            .await
            .map_err(|e| ApiError::BadRequest(format!("failed to stage persona bundle: {e}")))?;
        published.remote_dir
    } else {
        state.work_root.join("bundles").join("harness-test")
    };

    let launch_cfg = StageLaunchConfig {
        stage_run_id: test_id.clone(),
        workspace,
        bundle_dir: bundle_dir.to_string_lossy().into_owned(),
        stage_dir: stage_dir.to_string_lossy().into_owned(),
        session_id: format!("htest-{short_id}"),
        persona: eff_persona.clone(),
        initial_prompt: initial_prompt.clone(),
        budget_cap_usd: None,
        trust_project_pi,
        harness_profile: Some(profile.clone()),
        harness_type_config: Some(type_cfg.clone()),
        memory_skills: vec![],
        allowed_transitions: vec![],
    };

    let effective_caps =
        resolve_effective_harness_capabilities(Some(&type_cfg), &profile, &eff_persona);

    struct SpawnedHarnessTest {
        tier: HarnessTier,
        mcp_enabled: bool,
        mcp_servers: Vec<String>,
        extensions: Vec<String>,
        skills: Vec<String>,
        mux_handle: MuxHandle,
        pty_adapter: Option<GenericPtyHarnessAdapter>,
    }

    enum SpawnFailure {
        /// Clean failure (no surviving Rex session; safe to delete `test_root`).
        Clean(ApiError),
        /// `ensure_session` succeeded, `spawn_block` failed, AND `kill_session` ALSO failed —
        /// we must preserve `test_root` and persist a recoverable ownership entry so the operator
        /// can retry Stop instead of abandoning an untracked Rex session!
        OrphanedSession {
            rex_session_id: String,
            tier: HarnessTier,
            takeover_active: bool,
            err: ApiError,
        },
    }

    // Every fallible step starting from per-test directory creation is inside the cleanup guard
    // so failed launches never leak untracked `harness-tests/htest-*` directories or Rex sessions.
    let spawn_result: Result<SpawnedHarnessTest, SpawnFailure> = async {
        if scratch_workspace {
            state
                .transport
                .ensure_dir(StdPath::new(&cwd))
                .await
                .map_err(|e| SpawnFailure::Clean(e.into()))?;
        }

        let (tier, prepared, spawn_spec, pty_adapter) = if profile.kind == HarnessKind::Pi {
            let prepared = state
                .harness
                .prepare_env(state.transport.as_ref(), &launch_cfg, "")
                .await
                .map_err(|e| SpawnFailure::Clean(e.into()))?;
            let spawn_spec = state
                .harness
                .build_spawn_spec(&launch_cfg, &prepared, &session_label, &window_label)
                .map_err(|e| SpawnFailure::Clean(e.into()))?;
            (HarnessTier::Structured, prepared, spawn_spec, None)
        } else {
            let pty = GenericPtyHarnessAdapter::new(profile.binary.clone(), Vec::new());
            let prepared = pty
                .prepare_env(state.transport.as_ref(), &launch_cfg, "")
                .await
                .map_err(|e| SpawnFailure::Clean(e.into()))?;
            let spawn_spec = pty
                .build_spawn_spec(&launch_cfg, &prepared, &session_label, &window_label)
                .map_err(|e| SpawnFailure::Clean(e.into()))?;
            (HarnessTier::PtyFallback, prepared, spawn_spec, Some(pty))
        };

        let rex_session_id = state
            .mux
            .ensure_session(&session_label, &cwd)
            .await
            .map_err(|e| SpawnFailure::Clean(e.into()))?;
        let mux_handle = match state.mux.spawn_block(&rex_session_id, spawn_spec).await {
            Ok(h) => h,
            Err(spawn_err) => {
                // Human Agency Always Wins: before rolling back a Rex session after a post-launch
                // spawn error (e.g. response decode failure), verify takeover is NOT active/unverifiable.
                if let Some(reason) = structured_takeover_blocks_teardown(tier, &stage_dir) {
                    return Err(SpawnFailure::OrphanedSession {
                        rex_session_id,
                        tier,
                        takeover_active: true,
                        err: ApiError::Conflict(format!(
                            "spawn returned an error ({spawn_err}), but rollback was halted because {reason}; preserved recoverable session and stage files"
                        )),
                    });
                }
                if let Err(kill_err) = state.mux.kill_session(&rex_session_id).await {
                    return Err(SpawnFailure::OrphanedSession {
                        rex_session_id,
                        tier,
                        takeover_active: false,
                        err: ApiError::Internal(format!(
                            "failed to spawn Rex block ({spawn_err}) and failed to roll back Rex session ({kill_err}); preserved recoverable test record for Stop retry"
                        )),
                    });
                }
                return Err(SpawnFailure::Clean(spawn_err.into()));
            }
        };

        let (mcp_servers, extensions, skills) = if tier == HarnessTier::Structured {
            let mut exts = effective_caps.extra_extensions.clone();
            for ext in &eff_persona.extensions {
                if ext != "factory-bridge.ts" && !exts.iter().any(|e| e == ext) {
                    exts.push(ext.clone());
                }
            }
            let mut sks = effective_caps.extra_skills.clone();
            for skill in &eff_persona.skills {
                if !sks.iter().any(|s| s == skill) {
                    sks.push(skill.clone());
                }
            }
            let mcps = effective_caps
                .mcp_allowlist
                .servers
                .iter()
                .map(|s| s.name.clone())
                .collect();
            (mcps, exts, sks)
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };

        Ok(SpawnedHarnessTest {
            tier,
            mcp_enabled: prepared.mcp_enabled,
            mcp_servers,
            extensions,
            skills,
            mux_handle,
            pty_adapter,
        })
    }
    .await;

    let SpawnedHarnessTest {
        tier,
        mcp_enabled,
        mcp_servers,
        extensions,
        skills,
        mux_handle,
        pty_adapter,
    } = match spawn_result {
        Ok(val) => val,
        Err(SpawnFailure::Clean(err)) => {
            if test_root.starts_with(state.harness_tests_root()) && test_root.exists() {
                let _ = tokio::fs::remove_dir_all(&test_root).await;
            }
            return Err(err);
        }
        Err(SpawnFailure::OrphanedSession {
            rex_session_id,
            tier,
            takeover_active,
            err,
        }) => {
            let orphan_handle = MuxHandle {
                node_id: node.id.clone(),
                mux_kind: state.mux.kind(),
                session_id: rex_session_id.clone(),
                session_label: session_label.clone(),
                window_id: String::new(),
                block_id: String::new(),
            };
            let orphan_record = HarnessTestSession {
                id: test_id.clone(),
                harness_id: profile.id.clone(),
                harness_name: profile.name.clone(),
                harness_kind: profile.kind,
                tier,
                node_id: node.id,
                persona_id: persona.id.clone(),
                persona_name: persona.name.clone(),
                cwd,
                stage_dir: stage_dir.to_string_lossy().into_owned(),
                scratch_workspace,
                mux_handle: orphan_handle,
                manual_focus_command: "rex ls".into(),
                primary_model: None,
                model_chain: Vec::new(),
                agent_dir_mode: profile.agent_dir_mode,
                mcp_enabled: false,
                mcp_servers: Vec::new(),
                extensions: Vec::new(),
                skills: Vec::new(),
                status: HarnessTestStatus::Missing,
                exit_code: None,
                takeover_active,
                started_at_ms: now_ms,
                ended_at_ms: Some(now_ms),
            };
            if let Err(reg_err) = state.insert_harness_test(orphan_record) {
                tracing::warn!(
                    "failed to persist orphaned harness test `{test_id}` (rex session `{rex_session_id}`): {reg_err}"
                );
            } else {
                state.broadcast(DaemonSseEvent::StateUpdated {
                    reason: "harness_test_started".into(),
                    ts_ms: now_ms,
                });
            }
            return Err(err);
        }
    };

    // Report model metadata honestly: only Tier-1 Pi injects `--model` / fallback chains;
    // Tier-2 GenericPtyHarnessAdapter spawns the configured binary directly without model flags.
    let (primary_model, model_chain) = if tier == HarnessTier::Structured {
        (
            eff_persona.primary_model().map(|m| m.qualified_id()),
            eff_persona
                .models
                .iter()
                .map(|m| m.qualified_id())
                .collect(),
        )
    } else {
        (None, Vec::new())
    };

    let manual_focus_command = format!(
        "rex focus -s {} {}",
        mux_handle.session_id, mux_handle.block_id
    );
    let session = HarnessTestSession {
        id: test_id.clone(),
        harness_id: profile.id.clone(),
        harness_name: profile.name.clone(),
        harness_kind: profile.kind,
        tier,
        node_id: node.id,
        persona_id: persona.id.clone(),
        persona_name: persona.name.clone(),
        cwd,
        stage_dir: stage_dir.to_string_lossy().into_owned(),
        scratch_workspace,
        mux_handle: mux_handle.clone(),
        manual_focus_command,
        primary_model,
        model_chain,
        agent_dir_mode: profile.agent_dir_mode,
        mcp_enabled,
        mcp_servers,
        extensions,
        skills,
        status: HarnessTestStatus::Running,
        exit_code: None,
        takeover_active: false,
        started_at_ms: now_ms,
        ended_at_ms: None,
    };

    // Durably register & persist ownership IMMEDIATELY after spawn_block succeeds.
    // If persistence fails, roll back the spawned Rex session ONLY when human takeover is not active!
    if let Err(reg_err) = state.insert_harness_test(session.clone()) {
        if let Some(reason) = structured_takeover_blocks_teardown(tier, &stage_dir) {
            return Err(ApiError::Conflict(format!(
                "failed to durably persist harness test `{test_id}` ({reg_err}), and rollback was halted because {reason} (rex session `{}` preserved)",
                mux_handle.session_id
            )));
        }
        let block_killed = state.mux.kill_block(&mux_handle).await.is_ok();
        let session_killed = state.mux.kill_session(&mux_handle.session_id).await.is_ok();
        if session_killed && test_root.starts_with(state.harness_tests_root()) && test_root.exists()
        {
            let _ = tokio::fs::remove_dir_all(&test_root).await;
        }
        return Err(ApiError::Internal(format!(
            "failed to durably persist harness test `{test_id}` ({reg_err}); rollback kill_block={block_killed}, kill_session={session_killed} (rex session `{}`)",
            mux_handle.session_id
        )));
    }

    let mut warning = None;
    if let Some(pty) = pty_adapter
        && !initial_prompt.is_empty()
        && let Err(err) = pty
            .dispatch_initial_prompt(state.mux.as_ref(), &mux_handle, &launch_cfg, "")
            .await
    {
        tracing::warn!("harness test `{test_id}` failed to dispatch optional PTY prompt: {err}");
        warning = Some(format!(
            "Session started in Rex, but the optional initial prompt could not be delivered: {err}"
        ));
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_test_started".into(),
        ts_ms: now_ms,
    });

    Ok(Json(StartHarnessTestResponse {
        ok: true,
        session,
        warning,
    }))
}

async fn post_focus_harness_test_rex(
    State(state): State<Arc<AppState>>,
    Path(test_id): Path<String>,
    body: Option<Json<FocusRexRequest>>,
) -> ApiResult<Json<FocusOutcome>> {
    validate_safe_id(&test_id, "test_id")?;
    let session = state
        .get_harness_test(&test_id)?
        .ok_or_else(|| ApiError::NotFound(format!("harness test `{test_id}`")))?;

    if state.demo_mode {
        return Ok(Json(FocusOutcome::ManualHint {
            reason: "Demo mode does not connect to a live Rex client.".into(),
            cli_command: session.manual_focus_command,
        }));
    }
    if session.status == HarnessTestStatus::Stopped {
        return Err(ApiError::BadRequest(format!(
            "harness test `{test_id}` has already been stopped"
        )));
    }
    if session.mux_handle.block_id.is_empty() {
        return Err(ApiError::BadRequest(format!(
            "harness test `{test_id}` has no active Rex block to focus (use Stop & Clean Up)"
        )));
    }

    let client_id = body.and_then(|Json(r)| r.client_id);
    let outcome = state
        .mux
        .focus_client(client_id.as_deref(), &session.mux_handle)
        .await?;
    Ok(Json(outcome))
}

async fn post_handback_harness_test(
    State(state): State<Arc<AppState>>,
    Path(test_id): Path<String>,
    body: Option<Json<HandbackRequest>>,
) -> ApiResult<Json<CommandAck>> {
    validate_safe_id(&test_id, "test_id")?;
    // Serialize Handback with Stop so Handback can NEVER recreate `stage/inbox.jsonl` after Stop cleans up!
    let lock = state.harness_test_lock(&test_id)?;
    let _guard = lock.lock().await;

    let session = state
        .get_harness_test(&test_id)?
        .ok_or_else(|| ApiError::NotFound(format!("harness test `{test_id}`")))?;

    if session.status == HarnessTestStatus::Stopped {
        return Err(ApiError::BadRequest(format!(
            "harness test `{test_id}` has already been stopped"
        )));
    }
    if session.tier != HarnessTier::Structured {
        return Err(ApiError::BadRequest(format!(
            "harness test `{test_id}` uses PTY fallback without a structured Pi bridge takeover lease"
        )));
    }
    let stage_dir_path = StdPath::new(&session.stage_dir);
    if !stage_dir_path.is_dir() {
        return Err(ApiError::Conflict(format!(
            "stage directory for harness test `{test_id}` no longer exists; refusing to recreate cleaned-up mailbox"
        )));
    }

    let note = body.and_then(|Json(r)| r.note);
    let now_ms = chrono::Utc::now().timestamp_millis();
    let seq = state
        .dispatch_harness_test_inbox_command(
            &test_id,
            stage_dir_path,
            &session.mux_handle,
            HarnessCommand::ResumeTakeover { note },
        )
        .await?;

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_test_handback".into(),
        ts_ms: now_ms,
    });

    Ok(Json(CommandAck {
        ok: true,
        seq,
        dispatch_failures: Vec::new(),
    }))
}

async fn post_stop_harness_test(
    State(state): State<Arc<AppState>>,
    Path(test_id): Path<String>,
) -> ApiResult<Json<StopHarnessTestResponse>> {
    validate_safe_id(&test_id, "test_id")?;
    let lock = state.harness_test_lock(&test_id)?;
    let _stop_guard = lock.lock().await;

    let session = state
        .get_harness_test(&test_id)?
        .ok_or_else(|| ApiError::NotFound(format!("harness test `{test_id}`")))?;

    if session.status == HarnessTestStatus::Stopped {
        return Ok(Json(StopHarnessTestResponse { ok: true, session }));
    }

    if !state.demo_mode {
        // Human Agency Always Wins (AGENTS.md §1 & RFC-002): for Tier-1 Pi sessions (including
        // recoverable orphans whose `block_id` is empty/unknown!), verify strict bridge takeover
        // state (fail closed if cursor is unreadable/incomplete/corrupt) BEFORE terminating Rex
        // or deleting stage files!
        if session.tier == HarnessTier::Structured {
            let block_alive = if session.mux_handle.block_id.is_empty() {
                // Unknown block ID does not prove no Pi process started; fail closed.
                true
            } else {
                match state.mux.block_status(&session.mux_handle).await {
                    Ok(BlockStatus::Exited { .. } | BlockStatus::Missing) => false,
                    Ok(BlockStatus::Running) | Err(_) => true,
                }
            };
            if block_alive {
                match read_pi_bridge_takeover_state(StdPath::new(&session.stage_dir)) {
                    Ok(false) => {}
                    Ok(true) => {
                        let _ = state.update_harness_test_takeover_if_not_stopped(&test_id, true);
                        return Err(ApiError::Conflict(format!(
                            "human takeover is active in Rex on harness test `{test_id}`; hand back explicitly before stopping"
                        )));
                    }
                    Err(cursor_err) => {
                        let _ = state.update_harness_test_takeover_if_not_stopped(&test_id, true);
                        return Err(ApiError::Conflict(format!(
                            "cannot verify Pi bridge takeover state for harness test `{test_id}` (failing closed): {cursor_err}"
                        )));
                    }
                }
            }
        }

        if !session.mux_handle.block_id.is_empty()
            && let Err(kill_err) = state.mux.kill_block(&session.mux_handle).await
        {
            match state.mux.block_status(&session.mux_handle).await {
                Ok(BlockStatus::Missing | BlockStatus::Exited { .. }) => {
                    tracing::debug!(
                        "harness test `{test_id}` kill_block returned error but block already absent/exited: {kill_err}"
                    );
                }
                Ok(BlockStatus::Running) | Err(_) => {
                    return Err(ApiError::Internal(format!(
                        "failed to terminate Rex block for harness test `{test_id}` (retry stop; scratch directory preserved): {kill_err}"
                    )));
                }
            }
        }

        // Session-level confirmation: NEVER treat `BlockStatus::Missing` as proof that the Rex
        // session itself is gone (`RexAdapter::kill_session` returns Ok on explicit session-not-found).
        if let Err(kill_err) = state.mux.kill_session(&session.mux_handle.session_id).await {
            return Err(ApiError::Internal(format!(
                "failed to terminate Rex session for harness test `{test_id}` (retry stop; scratch directory preserved): {kill_err}"
            )));
        }
    }

    let test_root = state.harness_test_dir(&test_id)?;
    if test_root.starts_with(state.harness_tests_root())
        && test_root.exists()
        && let Err(err) = tokio::fs::remove_dir_all(&test_root).await
        && err.kind() != std::io::ErrorKind::NotFound
    {
        return Err(ApiError::Internal(format!(
            "failed to remove harness test directory `{}` (retry stop): {err}",
            test_root.display()
        )));
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    let updated = state
        .update_harness_test_status(
            &test_id,
            HarnessTestStatus::Stopped,
            session.exit_code,
            Some(now_ms),
        )?
        .unwrap_or(session);

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "harness_test_stopped".into(),
        ts_ms: now_ms,
    });

    Ok(Json(StopHarnessTestResponse {
        ok: true,
        session: updated,
    }))
}

// ---- Track 2A: PR Registry (#32), Scan / Poll Now & Head-SHA-Pinned Active Merge ----

#[derive(Debug, Default, Deserialize)]
struct ListPrsQuery {
    project_id: Option<String>,
    state: Option<String>,
    #[serde(default)]
    include_superseded: bool,
}

async fn get_prs(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListPrsQuery>,
) -> ApiResult<Json<ListPrsResponse>> {
    if let Some(ref pid) = query.project_id
        && !pid.trim().is_empty()
    {
        validate_safe_id(pid.trim(), "project_id")?;
    }
    let filter_state: Option<ChangePrState> = match query.state.as_deref().map(str::trim) {
        None | Some("") | Some("all") => None,
        Some(raw) => Some(
            serde_json::from_str::<ChangePrState>(&format!("\"{raw}\""))
                .map_err(|_| ApiError::BadRequest(format!("unknown PR state filter `{raw}`")))?,
        ),
    };

    let (pr_plugin_id, pr_plugin_active) = match state.engine.pr_plugin_info() {
        Some(rec) => (Some(rec.id), state.engine.has_any_pr_plugin()),
        None => (None, false),
    };

    let entries = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let projects = store.list_projects()?;
        let repos = store.list_repositories()?;
        let requirements = store.list_requirements()?;
        let runs = store.list_runs()?;
        let plans = store.list_plans(None)?;
        let changes = store.list_changes(None, None)?;
        let all_prs = store.list_change_repo_prs(None)?;

        let mut active_plan_by_run: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        for run in &runs {
            let mut r_plans: Vec<&Plan> = plans.iter().filter(|p| p.run_id == run.id).collect();
            r_plans.sort_by_key(|a| std::cmp::Reverse(a.version));
            // Match `FactoryStore::get_active_plan` strictly (`PlanStatus::Active` only — never falling back to superseded plans!).
            if let Some(ap) = r_plans.iter().find(|p| p.status == PlanStatus::Active) {
                active_plan_by_run.insert(run.id.clone(), ap.id.clone());
            }
        }

        let mut out = Vec::new();
        for pr in &all_prs {
            let is_active_plan =
                active_plan_by_run.get(&pr.run_id).map(String::as_str) == Some(pr.plan_id.as_str());
            if !query.include_superseded && !is_active_plan {
                continue;
            }
            if let Some(want_state) = filter_state
                && pr.state != want_state
            {
                continue;
            }
            let Some(run) = runs.iter().find(|r| r.id == pr.run_id) else {
                continue;
            };
            let req = requirements.iter().find(|r| r.id == run.requirement_id);
            let proj = req.and_then(|rq| projects.iter().find(|p| p.id == rq.project_id));
            let project_id = proj
                .map(|p| p.id.clone())
                .or_else(|| req.map(|rq| rq.project_id.clone()))
                .unwrap_or_default();
            if let Some(ref want_pid) = query.project_id
                && !want_pid.trim().is_empty()
                && project_id != want_pid.trim()
            {
                continue;
            }
            let project_name = proj
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "Unknown project".to_string());
            let change = changes.iter().find(|c| c.id == pr.change_id);
            let plan = plans.iter().find(|p| p.id == pr.plan_id);
            let repo = repos.iter().find(|r| r.id == pr.repo_id);
            let default_merge_mode =
                factory_engine::parse_and_validate_workflow_v2(&run.workflow_yaml)
                    .ok()
                    .map(|wf| wf.delivery.merge_mode)
                    .unwrap_or(MergeMode::Squash);

            let parent_pr = pr.parent_change_id.as_deref().and_then(|parent_cid| {
                all_prs.iter().find(|other| {
                    other.plan_id == pr.plan_id
                        && other.change_id == parent_cid
                        && other.repo_id == pr.repo_id
                })
            });

            out.push(PrRegistryEntry {
                pr: pr.clone(),
                project_id,
                project_name,
                run_title: req
                    .map(|r| r.title.clone())
                    .unwrap_or_else(|| run.id.clone()),
                run_status: run.status,
                change_title: change
                    .map(|c| c.title.clone())
                    .unwrap_or_else(|| pr.change_id.clone()),
                change_slug: change
                    .map(|c| c.slug.clone())
                    .unwrap_or_else(|| pr.change_id.clone()),
                change_status: change.map(|c| c.status).unwrap_or(ChangeStatus::Queued),
                plan_version: plan.map(|p| p.version).unwrap_or(1),
                is_active_plan,
                default_merge_mode,
                repo_approval_policy: repo.map(|r| r.approval_policy).unwrap_or_default(),
                parent_pr_id: parent_pr.map(|p| p.id.clone()),
                parent_pr_number: parent_pr.and_then(|p| p.pr_number),
                parent_pr_state: parent_pr.map(|p| p.state),
            });
        }
        out
    };

    Ok(Json(ListPrsResponse {
        prs: entries,
        pr_plugin_active,
        pr_plugin_id,
    }))
}

async fn post_poll_single_pr(
    State(state): State<Arc<AppState>>,
    Path(pr_id): Path<String>,
) -> ApiResult<Json<PollPrResponse>> {
    validate_safe_id(&pr_id, "pr_id")?;
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "live PR polling is disabled in daemon demo mode".into(),
        ));
    }
    let run_id = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .get_change_repo_pr(&pr_id)?
            .ok_or_else(|| ApiError::NotFound(format!("PR `{pr_id}`")))?
            .run_id
    };

    let run_lock = state.run_lock(&run_id)?;
    let _run_guard = run_lock.lock().await;
    let now_ms = chrono::Utc::now().timestamp_millis();

    let result = state
        .engine
        .poll_single_pr_now(&state.store, &pr_id, now_ms)
        .await;

    // Broadcast even on poll failure so `last_poll_error` & `last_polled_at_ms` appear in the UI!
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "pr_polled".into(),
        ts_ms: now_ms,
    });

    let (pr, advanced) = result.map_err(|err| match err {
        factory_engine::EngineError::NotFound { entity, id } => {
            ApiError::NotFound(format!("{entity} `{id}`"))
        }
        factory_engine::EngineError::InvalidState(msg) => ApiError::Conflict(msg),
        other => ApiError::Internal(other.to_string()),
    })?;

    Ok(Json(PollPrResponse {
        ok: true,
        polled_count: 1,
        advanced_runs: u32::from(advanced),
        prs: vec![pr],
        errors: Vec::new(),
    }))
}

async fn post_poll_prs(
    State(state): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> ApiResult<Json<PollPrResponse>> {
    let req: PollPrRequest = if body.iter().all(|b| b.is_ascii_whitespace()) {
        PollPrRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|err| ApiError::BadRequest(format!("invalid PollPrRequest JSON: {err}")))?
    };
    if let Some(ref pid) = req.project_id
        && !pid.trim().is_empty()
    {
        validate_safe_id(pid.trim(), "project_id")?;
    }
    if let Some(ref rid) = req.run_id
        && !rid.trim().is_empty()
    {
        validate_safe_id(rid.trim(), "run_id")?;
    }
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "live PR polling is disabled in daemon demo mode".into(),
        ));
    }
    if !state.engine.has_any_pr_plugin() {
        return Err(ApiError::Conflict(
            "no PR sensor plugin is configured (add ~/.aifragments-factory/plugins/*.yaml or pass --pr-plugin)".into(),
        ));
    }

    // Group open active-plan PRs strictly by `run_id` so each Run lock is acquired ONCE
    // and multi-repo PRs sharing a single active `ExternalWait` are polled ONCE (P1 #6)!
    let targets_by_run: std::collections::BTreeMap<String, Vec<String>> = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let requirements = store.list_requirements()?;
        let runs = store.list_runs()?;
        let plans = store.list_plans(None)?;
        let all_prs = store.list_change_repo_prs(None)?;

        let mut active_plan_by_run: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        for run in &runs {
            let mut r_plans: Vec<&Plan> = plans.iter().filter(|p| p.run_id == run.id).collect();
            r_plans.sort_by_key(|a| std::cmp::Reverse(a.version));
            if let Some(ap) = r_plans.iter().find(|p| p.status == PlanStatus::Active) {
                active_plan_by_run.insert(run.id.clone(), ap.id.clone());
            }
        }

        // Phase D2 #10: Include ALL open PRs PLUS locally superseded numbered PRs (which local
        // plan supersession marked `ClosedWithoutMerge` without provider confirmation) so live
        // remote state syncs truthfully without triggering transitions on non-active/cancelled runs.
        let superseded_plan_ids: std::collections::BTreeSet<String> = plans
            .iter()
            .filter(|p| p.status == PlanStatus::Superseded)
            .map(|p| p.id.clone())
            .collect();
        let mut grouped: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for pr in all_prs {
            if pr.pr_number.is_none() || pr.state == ChangePrState::Merged {
                continue;
            }
            let is_locally_superseded_unconfirmed = pr.state == ChangePrState::ClosedWithoutMerge
                && pr.merge_commit_sha.is_none()
                && superseded_plan_ids.contains(&pr.plan_id);
            if pr.state == ChangePrState::ClosedWithoutMerge && !is_locally_superseded_unconfirmed {
                continue;
            }
            let _ = &active_plan_by_run;
            if let Some(ref want_rid) = req.run_id
                && !want_rid.trim().is_empty()
                && pr.run_id != want_rid.trim()
            {
                continue;
            }
            if let Some(ref want_pid) = req.project_id
                && !want_pid.trim().is_empty()
            {
                let proj_id = runs
                    .iter()
                    .find(|r| r.id == pr.run_id)
                    .and_then(|r| requirements.iter().find(|rq| rq.id == r.requirement_id))
                    .map(|rq| rq.project_id.as_str());
                if proj_id != Some(want_pid.trim()) {
                    continue;
                }
            }
            grouped.entry(pr.run_id).or_default().push(pr.id);
        }
        grouped
    };

    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut polled_prs = Vec::new();
    let mut advanced_run_ids = std::collections::BTreeSet::new();
    let mut errors = Vec::new();

    for (run_id, pr_ids) in targets_by_run {
        let run_lock = state.run_lock(&run_id)?;
        let _run_guard = run_lock.lock().await;

        let (wait_groups, direct_pr_ids) = {
            let store = state
                .store
                .lock()
                .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
            let advanceable = store.is_run_advanceable(&run_id)?;
            let pending_waits = if advanceable {
                store.list_external_waits(Some(&run_id), true)?
            } else {
                Vec::new()
            };
            let attempts = store.list_stage_attempts(Some(&run_id))?;
            let mut wait_to_prs: std::collections::BTreeMap<String, Vec<String>> =
                std::collections::BTreeMap::new();
            let mut direct = Vec::new();
            for pr_id in pr_ids {
                let Some(pr) = store.get_change_repo_pr(&pr_id)? else {
                    continue;
                };
                let matched_wait = pending_waits.iter().find(|w| {
                    w.status == ExternalWaitStatus::Pending
                        && w.consumed_at_ms.is_none()
                        && attempts.iter().any(|a| {
                            a.id == w.attempt_id
                                && a.stage_kind == StageKind::Wait
                                && a.status == StageAttemptStatus::WaitingForExternal
                                && a.change_id.as_deref() == Some(pr.change_id.as_str())
                        })
                });
                if let Some(w) = matched_wait {
                    wait_to_prs.entry(w.id.clone()).or_default().push(pr_id);
                } else {
                    direct.push(pr_id);
                }
            }
            (wait_to_prs, direct)
        };

        for (wait_id, group_pr_ids) in wait_groups {
            match state
                .engine
                .poll_specific_external_wait_now(&state.store, &run_id, &wait_id, now_ms)
                .await
            {
                Ok(outcome) => {
                    if matches!(
                        outcome,
                        factory_engine::SensorEvaluationOutcome::TransitionTriggered { .. }
                    ) {
                        advanced_run_ids.insert(run_id.clone());
                    }
                    let store = state
                        .store
                        .lock()
                        .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
                    for pid in group_pr_ids {
                        if let Ok(Some(refreshed)) = store.get_change_repo_pr(&pid) {
                            polled_prs.push(refreshed);
                        }
                    }
                }
                Err(err) => {
                    errors.push(format!("{wait_id}: {err}"));
                }
            }
        }

        for pr_id in direct_pr_ids {
            match state
                .engine
                .poll_single_pr_now(&state.store, &pr_id, now_ms)
                .await
            {
                Ok((pr, advanced)) => {
                    if advanced {
                        advanced_run_ids.insert(run_id.clone());
                    }
                    polled_prs.push(pr);
                }
                Err(err) => {
                    errors.push(format!("{pr_id}: {err}"));
                }
            }
        }
    }

    if !polled_prs.is_empty() || !errors.is_empty() {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "prs_polled".into(),
            ts_ms: now_ms,
        });
    }

    Ok(Json(PollPrResponse {
        ok: errors.is_empty(),
        polled_count: polled_prs.len() as u32,
        advanced_runs: advanced_run_ids.len() as u32,
        prs: polled_prs,
        errors,
    }))
}

async fn post_merge_pr(
    State(state): State<Arc<AppState>>,
    Path(pr_id): Path<String>,
    payload: Result<Json<MergePrRequest>, JsonRejection>,
) -> ApiResult<Json<MergePrResponse>> {
    validate_safe_id(&pr_id, "pr_id")?;
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "live PR Active Merge is disabled in daemon demo mode".into(),
        ));
    }
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    if req.expected_head_sha.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "expected_head_sha must be a non-empty commit SHA".into(),
        ));
    }

    let run_id = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .get_change_repo_pr(&pr_id)?
            .ok_or_else(|| ApiError::NotFound(format!("PR `{pr_id}`")))?
            .run_id
    };

    let run_lock = state.run_lock(&run_id)?;
    let _run_guard = run_lock.lock().await;
    let now_ms = chrono::Utc::now().timestamp_millis();

    let result = state
        .engine
        .active_merge_pr_with_message(
            &state.store,
            &pr_id,
            &req.expected_head_sha,
            req.merge_mode,
            req.commit_title.as_deref(),
            req.commit_message.as_deref(),
            now_ms,
        )
        .await;

    // Broadcast even on 409 conflict (e.g. head SHA drift) because the pre-merge live poll
    // refreshed PR metadata (`remote_head_sha`, `checks_summary`, `state`)!
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: if result.is_ok() {
            "pr_merged".into()
        } else {
            "pr_polled".into()
        },
        ts_ms: now_ms,
    });

    let resp = result.map_err(|err| match err {
        factory_engine::EngineError::NotFound { entity, id } => {
            ApiError::NotFound(format!("{entity} `{id}`"))
        }
        factory_engine::EngineError::InvalidState(msg) => ApiError::Conflict(msg),
        other => ApiError::Internal(other.to_string()),
    })?;

    Ok(Json(resp))
}

async fn post_hide_pr(
    State(state): State<Arc<AppState>>,
    Path(pr_id): Path<String>,
    payload: Result<Json<HidePrRequest>, JsonRejection>,
) -> ApiResult<Json<HidePrResponse>> {
    validate_safe_id(&pr_id, "pr_id")?;
    let Json(req) = payload.map_err(|rej| ApiError::BadRequest(rej.body_text()))?;
    let run_id = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store
            .get_change_repo_pr(&pr_id)?
            .ok_or_else(|| ApiError::NotFound(format!("PR `{pr_id}`")))?
            .run_id
    };
    let run_lock = state.run_lock(&run_id)?;
    let _run_guard = run_lock.lock().await;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let hidden_at = if req.hidden { Some(now_ms) } else { None };
    let pr = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        store.set_change_repo_pr_hidden(&pr_id, hidden_at, now_ms)?
    };
    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: if req.hidden {
            "pr_hidden"
        } else {
            "pr_unhidden"
        }
        .into(),
        ts_ms: now_ms,
    });
    Ok(Json(HidePrResponse { ok: true, pr }))
}

async fn post_poll_run_prs(
    State(state): State<Arc<AppState>>,
    Path(run_id): Path<String>,
) -> ApiResult<Json<PollPrResponse>> {
    validate_safe_id(&run_id, "run_id")?;
    if state.demo_mode {
        return Err(ApiError::Conflict(
            "live PR polling is disabled in daemon demo mode".into(),
        ));
    }
    let run_lock = state.run_lock(&run_id)?;
    let _run_guard = run_lock.lock().await;
    ensure_run_not_paused_for_takeover(&state, &run_id)?;
    if !state.engine.has_any_pr_plugin() {
        return Err(ApiError::Conflict(
            "no PR sensor plugin is configured (add ~/.aifragments-factory/plugins/*.yaml or pass --pr-plugin)".into(),
        ));
    }
    let now_ms = chrono::Utc::now().timestamp_millis();

    let (wait_groups, direct_pr_ids) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let advanceable = store.is_run_advanceable(&run_id)?;
        let pending_waits = if advanceable {
            store.list_external_waits(Some(&run_id), true)?
        } else {
            Vec::new()
        };
        let attempts = store.list_stage_attempts(Some(&run_id))?;
        let prs: Vec<ChangeRepoPr> = store
            .list_change_repo_prs(None)?
            .into_iter()
            .filter(|pr| {
                pr.run_id == run_id
                    && pr.pr_number.is_some()
                    && !matches!(
                        pr.state,
                        ChangePrState::Merged | ChangePrState::ClosedWithoutMerge
                    )
            })
            .collect();

        let mut wait_to_prs: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        let mut direct = Vec::new();
        for pr in prs {
            let matching_wait = pending_waits.iter().find(|w| {
                w.status == ExternalWaitStatus::Pending
                    && w.consumed_at_ms.is_none()
                    && attempts.iter().any(|a| {
                        a.id == w.attempt_id
                            && a.stage_kind == StageKind::Wait
                            && a.status == StageAttemptStatus::WaitingForExternal
                            && a.change_id.as_deref() == Some(pr.change_id.as_str())
                    })
            });
            if let Some(w) = matching_wait {
                wait_to_prs.entry(w.id.clone()).or_default().push(pr.id);
            } else {
                direct.push(pr.id);
            }
        }
        (wait_to_prs, direct)
    };

    let mut polled_prs = Vec::new();
    let mut advanced = false;
    let mut errors = Vec::new();

    for (wait_id, pr_ids) in wait_groups {
        match state
            .engine
            .poll_specific_external_wait_now(&state.store, &run_id, &wait_id, now_ms)
            .await
        {
            Ok(outcome) => {
                if matches!(
                    outcome,
                    factory_engine::SensorEvaluationOutcome::TransitionTriggered { .. }
                ) {
                    advanced = true;
                }
                if let Ok(store) = state.store.lock() {
                    for pid in pr_ids {
                        if let Ok(Some(refreshed)) = store.get_change_repo_pr(&pid) {
                            polled_prs.push(refreshed);
                        }
                    }
                }
            }
            Err(err) => errors.push(format!("wait `{wait_id}`: {err}")),
        }
    }

    for pr_id in direct_pr_ids {
        match state
            .engine
            .poll_single_pr_now(&state.store, &pr_id, now_ms)
            .await
        {
            Ok((pr, adv)) => {
                if adv {
                    advanced = true;
                }
                polled_prs.push(pr);
            }
            Err(err) => errors.push(format!("PR `{pr_id}`: {err}")),
        }
    }

    state.broadcast(DaemonSseEvent::StateUpdated {
        reason: "pr_polled".into(),
        ts_ms: now_ms,
    });

    Ok(Json(PollPrResponse {
        ok: errors.is_empty(),
        polled_count: polled_prs.len() as u32,
        advanced_runs: u32::from(advanced),
        prs: polled_prs,
        errors,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct EffectiveDeliveryQuery {
    workflow_delivery_mode: Option<String>,
}

async fn get_project_effective_delivery(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
    Query(query): Query<EffectiveDeliveryQuery>,
) -> ApiResult<Json<ResolveEffectiveDeliveryResponse>> {
    validate_safe_id(&project_id, "project_id")?;
    let wf_override: Option<RepositoryDeliveryMode> =
        match query.workflow_delivery_mode.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(raw) => Some(
                serde_json::from_str::<RepositoryDeliveryMode>(&format!("\"{raw}\"")).map_err(
                    |_| ApiError::BadRequest(format!("invalid workflow_delivery_mode `{raw}`")),
                )?,
            ),
        };
    let resp = state
        .engine
        .resolve_effective_delivery_for_project(&state.store, &project_id, wf_override)
        .await
        .map_err(|err| match err {
            factory_engine::EngineError::NotFound { entity, id } => {
                ApiError::NotFound(format!("{entity} `{id}`"))
            }
            factory_engine::EngineError::InvalidState(msg) => ApiError::Conflict(msg),
            other => ApiError::Internal(other.to_string()),
        })?;
    Ok(Json(resp))
}

fn resolve_local_node_for_project_ops(
    store: &factory_store::FactoryStore,
    default_work_root: &str,
) -> ApiResult<(Node, Vec<NodeProjectRoot>, Vec<NodeRepoOverride>)> {
    let mut node = store
        .list_nodes()?
        .into_iter()
        .find(|n| n.id == NodeId::local())
        .unwrap_or(Node {
            id: NodeId::local(),
            label: "local".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: String::new(),
            projects_root: None,
            max_concurrent_stages: None,
            provided_harnesses: Vec::new(),
            health: NodeHealth {
                status: NodeStatus::Online,
                message: None,
                git_available: true,
                mux_available: true,
                harness_available: true,
                checked_at_ms: chrono::Utc::now().timestamp_millis(),
            },
        });
    let groups = store.list_node_groups()?;
    let eff = resolve_effective_node_paths(&node, &groups, default_work_root)
        .map_err(ApiError::Conflict)?;
    node.work_root = if let Some(rest) = eff.work_root.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        std::path::PathBuf::from(home)
            .join(rest)
            .to_string_lossy()
            .into_owned()
    } else {
        eff.work_root
    };
    node.projects_root = eff.projects_root;
    Ok((
        node,
        store.list_node_project_roots()?,
        store.list_node_repo_overrides()?,
    ))
}

/// Phase D3 #23: Read bounded `README.md` content for all repositories in a project via
/// containment-checked `NodeTransport` reads (or `git show HEAD:README.md` for bare mirrors).
async fn get_project_readme(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
) -> ApiResult<Json<ProjectReadmeResponse>> {
    const MAX_README_BYTES: usize = 256 * 1024;
    validate_safe_id(&project_id, "project_id")?;

    let (project, repos, node_rec, proj_roots, repo_overrides) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let project = store
            .list_projects()?
            .into_iter()
            .find(|p| p.id == project_id)
            .ok_or_else(|| ApiError::NotFound(format!("project `{project_id}`")))?;
        let repos: Vec<Repository> = store
            .list_repositories()?
            .into_iter()
            .filter(|r| r.project_id == project.id)
            .collect();
        let default_wr = state.work_root.to_string_lossy().into_owned();
        let (node_rec, proj_roots, repo_overrides) =
            resolve_local_node_for_project_ops(&store, &default_wr)?;
        (project, repos, node_rec, proj_roots, repo_overrides)
    };

    if state.demo_mode {
        let demo_readmes = repos
            .into_iter()
            .map(|r| ProjectReadmeEntry {
                repo_id: r.id,
                repo_slug: r.slug.clone(),
                filename: "README.md".into(),
                content: format!(
                    "# {} ({})\n\nDemo project README preview.\n\n- Default branch: `{}`\n- Arch role: `{}`\n",
                    project.name, r.slug, r.default_branch, r.arch_role
                ),
                truncated: false,
            })
            .collect();
        return Ok(Json(ProjectReadmeResponse {
            project_id: project.id,
            project_name: project.name,
            readmes: demo_readmes,
        }));
    }

    let mut readmes = Vec::new();
    for repo in repos {
        let Ok(resolved) = factory_engine::NodeRepoResolver::resolve(
            &node_rec,
            &project,
            &repo,
            &proj_roots,
            &repo_overrides,
        ) else {
            continue;
        };
        let repo_dir = StdPath::new(&resolved.git_dir);
        let mut found = None;
        if !resolved.is_managed_mirror {
            for candidate in ["README.md", "readme.md", "README.MD", "README"] {
                if let Ok(Some((bytes, truncated))) = state
                    .transport
                    .read_bounded_contained_file(repo_dir, candidate, MAX_README_BYTES)
                    .await
                {
                    found = Some((
                        candidate.to_string(),
                        String::from_utf8_lossy(&bytes).into_owned(),
                        truncated,
                    ));
                    break;
                }
            }
        } else if StdPath::new(&resolved.git_dir).join("HEAD").exists() {
            // Immutable OID-pinned bounded bare-mirror read (Phase D3 P1 #8): resolve the ref to
            // an immutable Git object ID ONCE, then verify `blob` type, `<= 256 KiB` size, and
            // read content strictly by that pinned OID so concurrent mirror refreshes can never
            // swap in an oversized blob!
            for candidate in ["README.md", "readme.md", "README.MD", "README"] {
                let spec = format!("{}:{candidate}", resolved.base_ref);
                let Ok(oid_out) = state
                    .transport
                    .exec(
                        &[
                            "git".into(),
                            "-C".into(),
                            resolved.git_dir.clone(),
                            "rev-parse".into(),
                            "--verify".into(),
                            "--quiet".into(),
                            spec,
                        ],
                        None,
                        std::time::Duration::from_secs(10),
                    )
                    .await
                else {
                    continue;
                };
                let oid = oid_out.stdout.trim().to_string();
                if oid_out.exit_code != 0 || oid.is_empty() {
                    continue;
                }
                let Ok(type_out) = state
                    .transport
                    .exec(
                        &[
                            "git".into(),
                            "-C".into(),
                            resolved.git_dir.clone(),
                            "cat-file".into(),
                            "-t".into(),
                            oid.clone(),
                        ],
                        None,
                        std::time::Duration::from_secs(10),
                    )
                    .await
                else {
                    continue;
                };
                if type_out.exit_code != 0 || type_out.stdout.trim() != "blob" {
                    continue;
                }
                let Ok(size_out) = state
                    .transport
                    .exec(
                        &[
                            "git".into(),
                            "-C".into(),
                            resolved.git_dir.clone(),
                            "cat-file".into(),
                            "-s".into(),
                            oid.clone(),
                        ],
                        None,
                        std::time::Duration::from_secs(10),
                    )
                    .await
                else {
                    continue;
                };
                let Ok(blob_bytes) = size_out.stdout.trim().parse::<usize>() else {
                    continue;
                };
                if blob_bytes > MAX_README_BYTES {
                    found = Some((
                        candidate.to_string(),
                        format!(
                            "*{candidate} in `{}` is {} bytes (exceeds the 256 KiB preview limit).*",
                            repo.slug, blob_bytes
                        ),
                        true,
                    ));
                    break;
                }
                if let Ok(out) = state
                    .transport
                    .exec(
                        &[
                            "git".into(),
                            "-C".into(),
                            resolved.git_dir.clone(),
                            "cat-file".into(),
                            "blob".into(),
                            oid,
                        ],
                        None,
                        std::time::Duration::from_secs(10),
                    )
                    .await
                    && out.exit_code == 0
                {
                    found = Some((candidate.to_string(), out.stdout, false));
                    break;
                }
            }
        }
        if let Some((filename, content, truncated)) = found {
            readmes.push(ProjectReadmeEntry {
                repo_id: repo.id,
                repo_slug: repo.slug,
                filename,
                content,
                truncated,
            });
        }
    }

    Ok(Json(ProjectReadmeResponse {
        project_id: project.id,
        project_name: project.name,
        readmes,
    }))
}

fn validate_safe_test_git_ref(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err("git_ref must be 1..=200 characters".into());
    }
    if trimmed.starts_with('-') || trimmed.contains("..") || trimmed.contains("@{") {
        return Err("git_ref must not start with '-' or contain '..' / '@{'".into());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '^' | '~'))
    {
        return Err(
            "git_ref contains unsupported characters (allowed: A-Z, a-z, 0-9, . _ - / ^ ~)".into(),
        );
    }
    Ok(trimmed.to_string())
}

fn shell_quote_single(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Phase D3 #21 & #22: Create an isolated detached scratch worktree under `<effective_work_root>/tmp/`
/// for testing a Project's default branch OR a completed Story's merged commit — NEVER mutating
/// user-owned source checkouts — and optionally launch a Rex terminal pane inside it.
async fn post_project_test_this(
    State(state): State<Arc<AppState>>,
    Path(project_id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult<Json<TestThisResponse>> {
    validate_safe_id(&project_id, "project_id")?;
    let req: TestThisRequest = if body.iter().all(|b| b.is_ascii_whitespace()) {
        TestThisRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|err| ApiError::BadRequest(format!("invalid TestThisRequest JSON: {err}")))?
    };
    if let Some(ref rid) = req.repo_id
        && !rid.trim().is_empty()
    {
        validate_safe_id(rid.trim(), "repo_id")?;
    }
    if let Some(ref run_id) = req.run_id
        && !run_id.trim().is_empty()
    {
        validate_safe_id(run_id.trim(), "run_id")?;
    }
    let explicit_ref = match req
        .git_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(r) => Some(validate_safe_test_git_ref(r).map_err(ApiError::BadRequest)?),
        None => None,
    };

    let (project, target_repos, run_merge_refs, node_rec, proj_roots, repo_overrides) = {
        let store = state
            .store
            .lock()
            .map_err(|_| ApiError::Internal("store mutex poisoned".into()))?;
        let project = store
            .list_projects()?
            .into_iter()
            .find(|p| p.id == project_id)
            .ok_or_else(|| ApiError::NotFound(format!("project `{project_id}`")))?;
        let all_repos: Vec<Repository> = store
            .list_repositories()?
            .into_iter()
            .filter(|r| r.project_id == project.id)
            .collect();

        let mut run_merge_refs: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        let mut run_repo_filter: Option<std::collections::BTreeSet<String>> = None;
        if let Some(ref rid) = req.run_id
            && !rid.trim().is_empty()
        {
            let run_id_clean = rid.trim();
            let run = store
                .list_runs()?
                .into_iter()
                .find(|r| r.id == run_id_clean)
                .ok_or_else(|| ApiError::NotFound(format!("run `{run_id_clean}`")))?;
            let req_rec = store
                .list_requirements()?
                .into_iter()
                .find(|rq| rq.id == run.requirement_id);
            if req_rec.as_ref().map(|r| r.project_id.as_str()) != Some(project.id.as_str()) {
                return Err(ApiError::BadRequest(format!(
                    "run `{run_id_clean}` does not belong to project `{project_id}`"
                )));
            }
            let rids: std::collections::BTreeSet<String> = run
                .workspace
                .repos
                .iter()
                .map(|w| w.repo_id.clone())
                .collect();
            if !rids.is_empty() {
                run_repo_filter = Some(rids);
            }
            // Deterministic Done-Story revision selection (Phase D3 P1 #3):
            // Require an explicit Active or non-superseded Plan (NEVER admitting superseded plans!)
            // and restrict to `Merged` PRs with a confirmed `merge_commit_sha`, ordered by actual
            // `Change.merged_at_ms` (NEVER `pr.updated_at_ms`, which Hide/Unhide mutates!).
            let plans_for_run = store.list_plans(Some(run_id_clean))?;
            let target_plan_id = plans_for_run
                .iter()
                .filter(|p| p.status == PlanStatus::Active)
                .max_by_key(|p| p.version)
                .or_else(|| {
                    plans_for_run
                        .iter()
                        .filter(|p| p.status != PlanStatus::Superseded)
                        .max_by_key(|p| p.version)
                })
                .map(|p| p.id.clone());
            if let Some(ref pid) = target_plan_id {
                let changes_by_id: std::collections::BTreeMap<String, Change> = store
                    .list_changes(Some(run_id_clean), Some(pid.as_str()))?
                    .into_iter()
                    .map(|c| (c.id.clone(), c))
                    .collect();
                let mut merged_prs: Vec<(i64, ChangeRepoPr)> = store
                    .list_change_repo_prs(None)?
                    .into_iter()
                    .filter(|p| {
                        p.run_id == run_id_clean
                            && p.plan_id == *pid
                            && p.state == ChangePrState::Merged
                            && p.merge_commit_sha
                                .as_deref()
                                .is_some_and(|s| !s.trim().is_empty())
                    })
                    .map(|p| {
                        let merged_ts = changes_by_id
                            .get(&p.change_id)
                            .and_then(|c| c.merged_at_ms)
                            .unwrap_or(0);
                        (merged_ts, p)
                    })
                    .collect();
                merged_prs.sort_by(|a, b| {
                    b.0.cmp(&a.0)
                        .then_with(|| b.1.merge_order.cmp(&a.1.merge_order))
                });
                for (_, pr) in merged_prs {
                    if !run_merge_refs.contains_key(&pr.repo_id)
                        && let Some(sha) = pr
                            .merge_commit_sha
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        && let Ok(clean) = validate_safe_test_git_ref(sha)
                    {
                        run_merge_refs.insert(pr.repo_id.clone(), clean);
                    }
                }
            }
        }

        let repos: Vec<Repository> = all_repos
            .into_iter()
            .filter(|r| {
                if let Some(ref want_repo) = req.repo_id
                    && !want_repo.trim().is_empty()
                {
                    return r.id == want_repo.trim() || r.slug == want_repo.trim();
                }
                if let Some(ref run_rids) = run_repo_filter {
                    return run_rids.contains(&r.id);
                }
                true
            })
            .collect();
        if repos.is_empty() {
            return Err(ApiError::NotFound(
                "no matching repositories found in project".into(),
            ));
        }

        let default_wr = state.work_root.to_string_lossy().into_owned();
        let (node_rec, proj_roots, repo_overrides) =
            resolve_local_node_for_project_ops(&store, &default_wr)?;
        (
            project,
            repos,
            run_merge_refs,
            node_rec,
            proj_roots,
            repo_overrides,
        )
    };

    let want_rex = req.launch_rex.unwrap_or(true);
    let tmp_root = std::path::PathBuf::from(&node_rec.work_root).join("tmp");
    let short_tag = &Uuid::new_v4().simple().to_string()[..8];
    let mut entries = Vec::new();

    if state.demo_mode {
        for repo in target_repos {
            let target_ref = explicit_ref
                .clone()
                .or_else(|| run_merge_refs.get(&repo.id).cloned())
                .unwrap_or_else(|| repo.default_branch.clone());
            let scratch = tmp_root
                .join(format!("test-{}-{}-{short_tag}", project.slug, repo.slug))
                .to_string_lossy()
                .into_owned();
            entries.push(TestThisWorktreeEntry {
                repo_id: repo.id,
                repo_slug: repo.slug,
                git_ref: target_ref,
                fish_cd_cmd: format!("cd {}", shell_quote_single(&scratch)),
                cleanup_cmd: String::new(),
                scratch_path: scratch,
                mux_handle: None,
                manual_focus_command: None,
                fallback_note: Some("Demo preview only — no filesystem worktree created.".into()),
            });
        }
        return Ok(Json(TestThisResponse {
            ok: true,
            project_id: project.id,
            entries,
        }));
    }

    // Physical containment check (Phase D3 P1 #2): verify `<work_root>/tmp` physically resides
    // beneath canonicalized `<work_root>` (refusing symlinked escapes!).
    let work_root_path = std::path::PathBuf::from(&node_rec.work_root);
    state
        .transport
        .ensure_dir(&work_root_path)
        .await
        .map_err(|e| {
            ApiError::Internal(format!(
                "failed to create work_root `{}`: {e}",
                work_root_path.display()
            ))
        })?;
    if std::fs::symlink_metadata(&tmp_root)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err(ApiError::Conflict(format!(
            "refusing scratch worktree: `{}` is a symlink",
            tmp_root.display()
        )));
    }
    state.transport.ensure_dir(&tmp_root).await.map_err(|e| {
        ApiError::Internal(format!(
            "failed to create scratch tmp dir `{}`: {e}",
            tmp_root.display()
        ))
    })?;
    let canonical_work_root = std::fs::canonicalize(&work_root_path).map_err(|e| {
        ApiError::Internal(format!(
            "failed to canonicalize work_root `{}`: {e}",
            work_root_path.display()
        ))
    })?;
    let canonical_tmp_root = std::fs::canonicalize(&tmp_root).map_err(|e| {
        ApiError::Internal(format!(
            "failed to canonicalize scratch tmp dir `{}`: {e}",
            tmp_root.display()
        ))
    })?;
    if !canonical_tmp_root.starts_with(&canonical_work_root) {
        return Err(ApiError::Conflict(format!(
            "refusing scratch worktree: `{}` escapes canonical work_root `{}`",
            canonical_tmp_root.display(),
            canonical_work_root.display()
        )));
    }

    // Preflight ALL target repos BEFORE creating any worktree (failure-atomic multi-repo setup!).
    struct PreparedTestTarget {
        repo: Repository,
        git_dir: String,
        effective_ref: String,
        scratch_path: String,
        fallback_note: Option<String>,
    }
    let mut prepared: Vec<PreparedTestTarget> = Vec::with_capacity(target_repos.len());
    for repo in target_repos {
        let resolved = factory_engine::NodeRepoResolver::resolve(
            &node_rec,
            &project,
            &repo,
            &proj_roots,
            &repo_overrides,
        )
        .map_err(|e| ApiError::Conflict(e.to_string()))?;
        if resolved.is_managed_mirror {
            factory_engine::NodeRepoResolver::ensure_mirror_ready(
                state.transport.as_ref(),
                &resolved,
                None,
            )
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        }
        let is_run_scoped_request = req
            .run_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());
        let run_merged_sha = run_merge_refs.get(&repo.id).cloned();
        let (requested_ref, missing_merge_note) = if let Some(ref exp) = explicit_ref {
            (exp.clone(), None)
        } else if let Some(sha) = run_merged_sha {
            (sha, None)
        } else if is_run_scoped_request {
            (
                resolved.base_ref.clone(),
                Some(format!(
                    "No confirmed merged commit SHA recorded for this Story; checked out `{}` instead.",
                    resolved.base_ref
                )),
            )
        } else {
            (resolved.base_ref.clone(), None)
        };
        let safe_ref = validate_safe_test_git_ref(&requested_ref).map_err(ApiError::BadRequest)?;

        // Verify the requested commit exists locally; ONLY fall back to default branch when a
        // run-derived merge SHA isn't fetched yet — AND verify the fallback commit exists too!
        let verify_out = state
            .transport
            .exec(
                &[
                    "git".into(),
                    "-C".into(),
                    resolved.git_dir.clone(),
                    "rev-parse".into(),
                    "--verify".into(),
                    "--quiet".into(),
                    format!("{safe_ref}^{{commit}}"),
                ],
                None,
                std::time::Duration::from_secs(10),
            )
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        let (effective_ref, fallback_note) = if verify_out.exit_code == 0 {
            (safe_ref, missing_merge_note)
        } else if explicit_ref.is_none() && safe_ref != resolved.base_ref {
            let fb_verify = state
                .transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        resolved.git_dir.clone(),
                        "rev-parse".into(),
                        "--verify".into(),
                        "--quiet".into(),
                        format!("{}^{{commit}}", resolved.base_ref),
                    ],
                    None,
                    std::time::Duration::from_secs(10),
                )
                .await
                .map_err(|e| ApiError::Internal(e.to_string()))?;
            if fb_verify.exit_code != 0 {
                return Err(ApiError::Conflict(format!(
                    "neither merged commit `{safe_ref}` nor default branch `{}` exists in repository `{}`",
                    resolved.base_ref, repo.slug
                )));
            }
            (
                resolved.base_ref.clone(),
                Some(format!(
                    "Merged commit `{safe_ref}` is not fetched locally; checked out `{}` instead.",
                    resolved.base_ref
                )),
            )
        } else {
            return Err(ApiError::Conflict(format!(
                "git ref `{safe_ref}` does not exist in repository `{}`",
                repo.slug
            )));
        };

        let scratch_dir =
            canonical_tmp_root.join(format!("test-{}-{}-{short_tag}", project.slug, repo.slug));
        if scratch_dir.exists() {
            return Err(ApiError::Conflict(format!(
                "scratch worktree path `{}` already exists",
                scratch_dir.display()
            )));
        }
        prepared.push(PreparedTestTarget {
            repo,
            git_dir: resolved.git_dir,
            effective_ref,
            scratch_path: scratch_dir.to_string_lossy().into_owned(),
            fallback_note,
        });
    }

    // Create ALL detached scratch worktrees atomically — rolling back every newly created
    // worktree on failure BEFORE spawning any Rex terminal panes!
    let mut created_worktrees: Vec<(String, String)> = Vec::new();
    for item in &prepared {
        let wt_out = state
            .transport
            .exec(
                &[
                    "git".into(),
                    "-C".into(),
                    item.git_dir.clone(),
                    "worktree".into(),
                    "add".into(),
                    "--detach".into(),
                    item.scratch_path.clone(),
                    item.effective_ref.clone(),
                ],
                None,
                std::time::Duration::from_secs(30),
            )
            .await;

        let failed_msg = match wt_out {
            Ok(out) if out.exit_code == 0 => {
                created_worktrees.push((item.git_dir.clone(), item.scratch_path.clone()));
                None
            }
            Ok(out) => {
                if StdPath::new(&item.scratch_path).exists() {
                    created_worktrees.push((item.git_dir.clone(), item.scratch_path.clone()));
                }
                Some(format!(
                    "failed to create isolated scratch worktree for `{}` at `{}`: {}",
                    item.repo.slug,
                    item.effective_ref,
                    out.stderr.trim()
                ))
            }
            Err(err) => {
                if StdPath::new(&item.scratch_path).exists() {
                    created_worktrees.push((item.git_dir.clone(), item.scratch_path.clone()));
                }
                Some(format!(
                    "transport error creating scratch worktree for `{}`: {err}",
                    item.repo.slug
                ))
            }
        };

        if let Some(msg) = failed_msg {
            let mut rollback_errs = Vec::new();
            for (gd, sp) in created_worktrees.iter().rev() {
                let rm = state
                    .transport
                    .exec(
                        &[
                            "git".into(),
                            "-C".into(),
                            gd.clone(),
                            "worktree".into(),
                            "remove".into(),
                            "--force".into(),
                            sp.clone(),
                        ],
                        None,
                        std::time::Duration::from_secs(15),
                    )
                    .await;
                let git_rm_ok = matches!(rm, Ok(ref o) if o.exit_code == 0);
                if !git_rm_ok {
                    let git_err = match rm {
                        Ok(ref o) => o.stderr.trim().to_string(),
                        Err(ref e) => e.to_string(),
                    };
                    let fs_note = match std::fs::remove_dir_all(sp) {
                        Ok(()) => {
                            let _ = state
                                .transport
                                .exec(
                                    &[
                                        "git".into(),
                                        "-C".into(),
                                        gd.clone(),
                                        "worktree".into(),
                                        "prune".into(),
                                    ],
                                    None,
                                    std::time::Duration::from_secs(10),
                                )
                                .await;
                            "dir removed; git worktree remove failed (verify `git worktree list`)"
                                .to_string()
                        }
                        Err(e) => format!("dir removal also failed: {e}"),
                    };
                    rollback_errs.push(format!("{sp}: {git_err} ({fs_note})"));
                }
            }
            let detail = if rollback_errs.is_empty() {
                msg
            } else {
                format!("{msg} (incomplete rollback: {})", rollback_errs.join("; "))
            };
            return Err(ApiError::Conflict(detail));
        }
    }

    // All scratch worktrees succeeded — NOW spawn optional Rex shell panes!
    for item in prepared {
        let mut mux_handle = None;
        let mut manual_focus_command = None;
        if want_rex {
            let sess_label = format!("test-{}", project.slug);
            if let Ok(sess_id) = state
                .mux
                .ensure_session(&sess_label, &item.scratch_path)
                .await
            {
                let shell_cmd = std::env::var("SHELL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "/bin/sh".into());
                if let Ok(handle) = state
                    .mux
                    .spawn_block(
                        &sess_id,
                        SpawnSpec {
                            session_label: sess_label.clone(),
                            window_label: format!("test-{}", item.repo.slug),
                            block_label: format!("test-{}", item.repo.slug),
                            cwd: item.scratch_path.clone(),
                            command: vec![shell_cmd],
                            env: std::collections::BTreeMap::new(),
                            keep_open: true,
                        },
                    )
                    .await
                {
                    // Match `RexMuxAdapter::manual_focus_command` (`rex focus -s <session> <block>`)!
                    manual_focus_command = Some(format!(
                        "rex focus -s {} {}",
                        shell_quote_single(&handle.session_id),
                        shell_quote_single(&handle.block_id)
                    ));
                    mux_handle = Some(handle);
                }
            }
        }

        // Non-forced `git worktree remove` preserves Git's dirty-worktree protection!
        let cleanup_cmd = format!(
            "git -C {} worktree remove {}",
            shell_quote_single(&item.git_dir),
            shell_quote_single(&item.scratch_path)
        );
        entries.push(TestThisWorktreeEntry {
            repo_id: item.repo.id,
            repo_slug: item.repo.slug,
            git_ref: item.effective_ref,
            fish_cd_cmd: format!("cd {}", shell_quote_single(&item.scratch_path)),
            cleanup_cmd,
            scratch_path: item.scratch_path,
            mux_handle,
            manual_focus_command,
            fallback_note: item.fallback_note,
        });
    }

    Ok(Json(TestThisResponse {
        ok: true,
        project_id: project.id,
        entries,
    }))
}

#[cfg(test)]
mod unarchive_requirement_tests {
    use super::*;
    use axum::{body::Body, http::StatusCode};
    use factory_store::auth::AuthStore;
    use tower::ServiceExt;

    #[tokio::test]
    async fn only_loopback_can_restore_standalone_archived_requirements_once() {
        let store = FactoryStore::open_in_memory().unwrap();
        factory_store::demo::seed_demo(&store).unwrap();
        let mut backed = store
            .get_requirement("req-atlas-checkout")
            .unwrap()
            .unwrap();
        backed.status = RequirementStatus::Archived;
        store.upsert_requirement(&backed).unwrap();
        let mut standalone = Requirement {
            ephemeral: false,
            id: "req-standalone".into(),
            slug: "standalone".into(),
            external_ref: None,
            ..backed.clone()
        };
        store.upsert_requirement(&standalone).unwrap();
        let state = AppState::new(
            store,
            Arc::new(factory_transport::LocalTransport::local()),
            Arc::new(factory_mux::RexAdapter::local()),
            Arc::new(factory_harness::PiHarnessAdapter::new()),
            std::env::temp_dir().join("factory-unarchive-test"),
            true,
        );
        let auth = AuthStore::open_in_memory().unwrap();
        let token = auth
            .create_token("ci", &[TokenScope::Read, TokenScope::IntakeWrite], 1)
            .unwrap();
        state.set_auth_store(auth);
        let app = crate::build_app(state.clone());
        let mut events = state.events_tx.subscribe();
        let post = |id: &str| Request::post(format!("/api/requirements/{id}/unarchive"));
        let denied = post(&standalone.id)
            .header("authorization", format!("Bearer {}", token.plaintext_token))
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.clone().oneshot(denied).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let restore = |id: &str| app.clone().oneshot(post(id).body(Body::empty()).unwrap());
        assert_eq!(
            restore("missing").await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            restore(&backed.id).await.unwrap().status(),
            StatusCode::CONFLICT
        );
        assert!(events.try_recv().is_err());

        let response = restore(&standalone.id).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let result: UnarchiveRequirementResponse = serde_json::from_slice(&body).unwrap();
        standalone.status = RequirementStatus::Queued;
        assert!(result.ok);
        assert_eq!(result.requirement, standalone);
        assert!(
            matches!(events.try_recv().unwrap(), DaemonSseEvent::StateUpdated { reason, .. } if reason == "requirement_unarchived")
        );
        assert_eq!(
            restore(&standalone.id).await.unwrap().status(),
            StatusCode::CONFLICT
        );
        assert!(events.try_recv().is_err());
        let store = state.store.lock().unwrap();
        assert_eq!(store.get_requirement(&backed.id).unwrap(), Some(backed));
        assert_eq!(
            store.get_requirement(&standalone.id).unwrap(),
            Some(standalone)
        );
    }
}
