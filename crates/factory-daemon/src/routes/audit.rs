use super::*;
use axum::{RequestExt, extract::MatchedPath};
use serde_json::Value;

#[derive(Clone)]
pub(super) struct AuditId(pub String);

/// Resolved by the handler under the run lock for actions with implicit targets.
#[derive(Clone)]
pub(super) struct ResolvedTarget {
    pub attempt_id: Option<String>,
    pub gate_id: Option<String>,
}

/// Wrap handler extraction as well as execution, so validation and scope failures
/// are visible. Never persist headers, gate responses or opaque request bodies.
pub(super) async fn dispatch(
    state: &AppState,
    mut req: Request,
    next: Next,
    rejection: Option<ApiError>,
) -> ApiResult<Response> {
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map_or("", |p| p.as_str());
    let action = match (req.method(), route) {
        (&Method::POST, "/api/runs/{run_id}/unblock") => "unblock",
        (&Method::POST, "/api/runs/{run_id}/intervene") => "intervene",
        (&Method::POST, "/api/runs/{run_id}/poll-pr") => "poll-pr",
        (&Method::POST, "/api/runs/{run_id}/abort") => "abort",
        (&Method::DELETE, "/api/runs/{run_id}") => "delete-run",
        (&Method::POST, "/api/gates/{gate_id}/resolve") => "resolve-gate",
        (&Method::POST, "/api/stages/{attempt_id}/steer") => "steer",
        (&Method::POST, "/api/stages/{attempt_id}/handback") => "handback",
        _ => {
            return match rejection {
                Some(err) => Err(err),
                None => Ok(next.run(req).await),
            };
        }
    };
    let target = req
        .extract_parts::<Path<String>>()
        .await
        .ok()
        .map(|Path(id)| id);
    let actor = req.extensions().get::<VerifiedToken>().cloned();
    let anonymous = if rejection.is_some() {
        "unverified"
    } else {
        "loopback"
    };
    let mut rejection = rejection;
    let mut payload = Value::Null;
    if rejection.is_none() || actor.is_some() {
        // Match Axum's default JSON extractor limit, then replay the exact bytes.
        match axum::body::to_bytes(std::mem::take(req.body_mut()), 2 * 1024 * 1024).await {
            Ok(bytes) => {
                payload = serde_json::from_slice(&bytes).unwrap_or_default();
                *req.body_mut() = bytes.into();
            }
            Err(_) => {
                rejection.get_or_insert(ApiError::BadRequest(
                    "invalid or oversized request body".into(),
                ));
            }
        }
    }
    let text = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(4096).collect::<String>())
    };
    let mut entry = OperatorAuditEntry {
        id: Uuid::new_v4().to_string(),
        actor_token_id: actor.as_ref().map(|t| t.id.clone()),
        actor_label: actor
            .as_ref()
            .map_or_else(|| anonymous.into(), |t| t.label.clone()),
        actor_scope: actor.as_ref().map_or_else(
            || anonymous.into(),
            |t| {
                t.scopes
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            },
        ),
        action: action.into(),
        run_id: None,
        attempt_id: None,
        gate_id: None,
        wait_id: None,
        reason: text(&payload["reason"]),
        outcome: "pending".into(),
        details_json: "{}".into(),
        created_at_ms: chrono::Utc::now().timestamp_millis(),
    };
    match action {
        "resolve-gate" => entry.gate_id = target,
        "steer" | "handback" => {
            entry.attempt_id = target;
            entry.reason =
                text(&payload[if action == "steer" { "message" } else { "note" }]).or(entry.reason);
        }
        _ => entry.run_id = target,
    }
    let sub = &payload["action"];
    if action == "unblock" {
        entry.attempt_id = text(&sub["attempt_id"]);
        entry.wait_id = text(&sub["wait_id"]);
        if let Some(kind) = text(&sub["kind"]) {
            entry.action = format!("unblock:{kind}");
        }
    } else if action == "intervene" {
        entry.reason = text(&payload["note"]).or(entry.reason);
        if let Some(kind) = text(sub) {
            entry.action = format!("intervene:{kind}");
        }
    }
    db(state)?.begin_operator_audit(&entry)?;
    req.extensions_mut().insert(AuditId(entry.id.clone()));
    let response = match rejection {
        Some(err) => err.into_response(),
        None => next.run(req).await,
    };
    let resolved = response.extensions().get::<ResolvedTarget>();
    db(state)?.finish_operator_audit(
        &entry.id,
        response.status().as_u16(),
        resolved.and_then(|r| r.attempt_id.as_deref()),
        resolved.and_then(|r| r.gate_id.as_deref()),
    )?;
    if response.status() != axum::http::StatusCode::UNAUTHORIZED {
        state.broadcast(DaemonSseEvent::StateUpdated {
            reason: "operator_audit".into(),
            ts_ms: chrono::Utc::now().timestamp_millis(),
        });
    }
    Ok(response)
}
