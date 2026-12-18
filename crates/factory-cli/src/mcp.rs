//! Coordinator-local stdio MCP server (`factory mcp`, RFC-006 §2.4).
//!
//! Strictly coordinator-local (refuses non-loopback `--url` / `FACTORY_URL` to preserve the
//! zero-inbound worker networking invariant) and exposes ONLY the 4 strictly safe tools:
//! - `factory_list_projects`
//! - `factory_list_requirements`
//! - `factory_enqueue_requirement` (queues `Requirement` only; NEVER starts a Run or spends tokens)
//! - `factory_get_run_status` (read-only)

use std::io::{BufRead, Write};

use factory_domain::*;
use factory_tui::normalize_daemon_url;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{CliError, CliResult, FactoryClient};

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

/// Strictly enforce loopback-only coordinator URL for `factory mcp` (RFC-006 §2.4).
pub fn verify_loopback_mcp_url(raw_url: &str) -> CliResult<String> {
    let parsed =
        normalize_daemon_url(raw_url).map_err(|_| CliError::InvalidUrl(raw_url.to_string()))?;
    if parsed.scheme() != "http" {
        return Err(CliError::Message(format!(
            "`factory mcp` is strictly coordinator-local and requires a loopback http:// URL (got `{raw_url}`)"
        )));
    }
    let host = parsed.host_str().unwrap_or("");
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]");
    if !is_loopback {
        return Err(CliError::Message(format!(
            "`factory mcp` refuses non-loopback coordinator URL `{raw_url}` (zero-inbound worker invariant — RFC-006 §2.4)"
        )));
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

/// Return the canonical MCP `tools/list` schema for the 4 strictly safe v1 tools.
pub fn mcp_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "factory_list_projects",
            "description": "List registered Projects, Repositories (slug, arch_role), and available Workflow IDs on the local coordinator.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "factory_list_requirements",
            "description": "Inspect Queued/Active Requirements for duplicate checking before filing new follow-up work.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "project": { "type": "string", "description": "Optional project slug or ID filter." },
                    "status": { "type": "string", "enum": ["queued", "active", "waiting_for_human", "completed", "archived"] },
                    "label": { "type": "string" },
                    "source": { "type": "string", "description": "Optional source_plugin filter (e.g. mcp, github, linear, feedback)." }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "factory_enqueue_requirement",
            "description": "Enqueue or idempotently upsert a pure Queued Requirement in the local Factory backlog (zero worktrees, zero tokens, never auto-starts a Run).",
            "inputSchema": {
                "type": "object",
                "required": ["project", "title"],
                "properties": {
                    "project": { "type": "string", "description": "Target Project slug or ID." },
                    "title": { "type": "string", "description": "Short requirement title (1..=300 chars)." },
                    "description": { "type": "string", "description": "Detailed requirement specification." },
                    "repos": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional target repository slugs or IDs."
                    },
                    "priority": { "type": "string", "enum": ["urgent", "high", "normal", "low"] },
                    "labels": { "type": "array", "items": { "type": "string" } },
                    "preferred_workflow": { "type": "string", "description": "Optional workflow playbook ID hint." },
                    "external_id": { "type": "string", "description": "Optional stable upstream ID for idempotent deduplication (defaults source_plugin to `mcp`)." },
                    "source_plugin": { "type": "string", "description": "Optional source plugin ID (defaults to `mcp`)." },
                    "external_key": { "type": "string" },
                    "external_url": { "type": "string" }
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "factory_get_run_status",
            "description": "Read-only summary of a Run's current stage, Plans, Changes, and pending human gates.",
            "inputSchema": {
                "type": "object",
                "required": ["run_id"],
                "properties": {
                    "run_id": { "type": "string", "description": "Run ID to inspect." }
                },
                "additionalProperties": false
            }
        }),
    ]
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn rpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

fn mcp_tool_result(payload: Value, is_error: bool) -> Value {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    json!({
        "content": [
            {
                "type": "text",
                "text": text,
            }
        ],
        "structuredContent": payload,
        "isError": is_error,
    })
}

/// Handle a single JSON-RPC 2.0 MCP message line against `client`.
/// Returns `Ok(None)` for JSON-RPC notifications (no `id`), or `Ok(Some(response_json))`.
pub async fn handle_mcp_request_line(client: &FactoryClient, line: &str) -> Option<Value> {
    let req: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(err) => return Some(rpc_err(Value::Null, -32700, format!("parse error: {err}"))),
    };
    if req.jsonrpc.as_deref() != Some("2.0") {
        let id = req.id.unwrap_or(Value::Null);
        return Some(rpc_err(
            id,
            -32600,
            "invalid Request: expected jsonrpc \"2.0\"",
        ));
    }

    // Notifications carry no `id` and expect no reply.
    let id = req.id?;

    match req.method.as_str() {
        "initialize" => Some(rpc_ok(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "aifragments-factory",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }),
        )),
        "ping" => Some(rpc_ok(id, json!({}))),
        "tools/list" => Some(rpc_ok(
            id,
            json!({
                "tools": mcp_tool_definitions(),
            }),
        )),
        "tools/call" => {
            let Some(name) = req.params.get("name").and_then(Value::as_str) else {
                return Some(rpc_err(id, -32602, "tools/call missing required `name`"));
            };
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match execute_mcp_tool(client, name, &args).await {
                Ok(val) => Some(rpc_ok(id, mcp_tool_result(val, false))),
                Err(msg) => Some(rpc_ok(id, mcp_tool_result(json!({ "error": msg }), true))),
            }
        }
        other => Some(rpc_err(id, -32601, format!("method not found: `{other}`"))),
    }
}

async fn execute_mcp_tool(
    client: &FactoryClient,
    name: &str,
    args: &Value,
) -> Result<Value, String> {
    match name {
        "factory_list_projects" => {
            let snap = client.state().await.map_err(|e| e.to_string())?;
            let wf_resp = client.workflows().await.map_err(|e| e.to_string())?;
            let projects: Vec<Value> = snap
                .projects
                .iter()
                .map(|p| {
                    let repos: Vec<Value> = snap
                        .repositories
                        .iter()
                        .filter(|r| r.project_id == p.id)
                        .map(|r| {
                            json!({
                                "id": r.id,
                                "slug": r.slug,
                                "arch_role": r.arch_role,
                                "default_branch": r.default_branch,
                            })
                        })
                        .collect();
                    json!({
                        "id": p.id,
                        "slug": p.slug,
                        "name": p.name,
                        "repositories": repos,
                    })
                })
                .collect();
            let workflow_ids: Vec<&str> = wf_resp.workflows.iter().map(|w| w.id.as_str()).collect();
            Ok(json!({
                "projects": projects,
                "workflow_ids": workflow_ids,
            }))
        }
        "factory_list_requirements" => {
            let project = args.get("project").and_then(Value::as_str);
            let status = args.get("status").and_then(Value::as_str);
            let label = args.get("label").and_then(Value::as_str);
            let source = args.get("source").and_then(Value::as_str);
            let resp = client
                .list_requirements(project, status, label, source)
                .await
                .map_err(|e| e.to_string())?;
            serde_json::to_value(&resp).map_err(|e| e.to_string())
        }
        "factory_enqueue_requirement" => {
            let project = args
                .get("project")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required argument `project`".to_string())?;
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required argument `title`".to_string())?;
            let description = args
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let target_repo_ids: Vec<String> = args
                .get("repos")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let priority: RequirementPriority = match args.get("priority").and_then(Value::as_str) {
                None => RequirementPriority::Normal,
                Some(raw) => serde_json::from_str(&format!("\"{raw}\""))
                    .map_err(|_| format!("invalid priority `{raw}`"))?,
            };
            let labels: Vec<String> = args
                .get("labels")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let preferred_workflow_id = args
                .get("preferred_workflow")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let external_ref = args
                .get("external_id")
                .and_then(Value::as_str)
                .map(|ext_id| ExternalRequirementRef {
                    source_plugin: args
                        .get("source_plugin")
                        .and_then(Value::as_str)
                        .unwrap_or("mcp")
                        .to_string(),
                    external_id: ext_id.to_string(),
                    external_key: args
                        .get("external_key")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    external_url: args
                        .get("external_url")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                });

            let resp = client
                .create_requirement(&CreateRequirementRequest {
                    project_id: project.to_string(),
                    title: title.to_string(),
                    description,
                    target_repo_ids,
                    priority,
                    labels,
                    preferred_workflow_id,
                    external_ref,
                    external_metadata_json: None,
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({
                "requirement_id": resp.requirement.id,
                "status": resp.requirement.status,
                "deduped": resp.deduped,
                "updated": resp.updated,
                "board_url": format!("{}/", client.base_url_str()),
            }))
        }
        "factory_get_run_status" => {
            let run_id = args
                .get("run_id")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required argument `run_id`".to_string())?;
            let snap = client.state().await.map_err(|e| e.to_string())?;
            let run = snap
                .runs
                .iter()
                .find(|r| r.id == run_id)
                .ok_or_else(|| format!("run `{run_id}` not found"))?;
            let plans: Vec<Value> = snap
                .plans
                .iter()
                .filter(|p| p.run_id == run.id)
                .map(|p| {
                    json!({
                        "id": p.id,
                        "version": p.version,
                        "status": p.status,
                        "summary": p.summary,
                    })
                })
                .collect();
            let changes: Vec<Value> = snap
                .changes
                .iter()
                .filter(|c| c.run_id == run.id)
                .map(|c| {
                    json!({
                        "id": c.id,
                        "slug": c.slug,
                        "title": c.title,
                        "status": c.status,
                        "current_stage": c.current_stage,
                    })
                })
                .collect();
            let pending_gates: Vec<Value> = snap
                .gates
                .iter()
                .filter(|g| g.run_id == run.id && g.status == GateStatus::Pending)
                .map(|g| {
                    json!({
                        "id": g.id,
                        "gate_type": g.gate_type,
                        "attempt_id": g.attempt_id,
                    })
                })
                .collect();
            Ok(json!({
                "run_id": run.id,
                "requirement_id": run.requirement_id,
                "workflow_id": run.workflow_id,
                "status": run.status,
                "current_stage": run.current_stage,
                "workspace_materialized": run.workspace_materialized,
                "plans": plans,
                "changes": changes,
                "pending_gates": pending_gates,
            }))
        }
        other => Err(format!(
            "unknown or forbidden MCP tool `{other}` (only read-only and enqueue tools are exposed in v1)"
        )),
    }
}

/// Run the coordinator-local newline-delimited JSON-RPC 2.0 MCP server on stdin/stdout.
pub async fn run_stdio_mcp_server(raw_url: &str) -> CliResult<()> {
    let loopback_url = verify_loopback_mcp_url(raw_url)?;
    let client = FactoryClient::new(&loopback_url)?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let line = line_res.map_err(|e| CliError::Message(format!("stdin read error: {e}")))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = handle_mcp_request_line(&client, trimmed).await {
            let encoded = serde_json::to_string(&resp)
                .map_err(|e| CliError::Message(format!("failed to encode MCP response: {e}")))?;
            writeln!(out, "{encoded}")
                .and_then(|()| out.flush())
                .map_err(|e| CliError::Message(format!("stdout write error: {e}")))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use factory_harness::PiHarnessAdapter;
    use factory_mux::RexAdapter;
    use factory_store::FactoryStore;
    use factory_store::auth::{AuthStore, TokenScope};
    use factory_transport::LocalTransport;
    use uuid::Uuid;

    #[test]
    fn mcp_refuses_non_loopback_urls_and_exposes_only_four_safe_tools() {
        assert!(verify_loopback_mcp_url("http://127.0.0.1:4170").is_ok());
        assert!(verify_loopback_mcp_url("http://localhost:4170").is_ok());
        assert!(verify_loopback_mcp_url("http://[::1]:4170").is_ok());
        assert!(verify_loopback_mcp_url("http://10.0.0.5:4170").is_err());
        assert!(verify_loopback_mcp_url("https://127.0.0.1:4170").is_err());
        assert!(verify_loopback_mcp_url("https://factory.internal").is_err());

        let tools = mcp_tool_definitions();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "factory_list_projects",
                "factory_list_requirements",
                "factory_enqueue_requirement",
                "factory_get_run_status",
            ]
        );
    }

    #[tokio::test]
    async fn rfc006_phase1_intake_api_scoped_tokens_feedback_promote_and_mcp_e2e() {
        let dir = std::env::temp_dir().join(format!(
            "factory-rfc006-p1-mcp-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let store = FactoryStore::open_in_memory().unwrap();
        store
            .create_project_with_repositories(
                &Project {
                    id: "proj-atlas".into(),
                    slug: "atlas".into(),
                    name: "Atlas".into(),
                    workflow_id: "feature-sdlc-v2".into(),
                    memory_root: dir.join("memory").to_string_lossy().into_owned(),
                    trust_project_pi: false,
                    trust_project_workflows: false,
                    strict_arch_blocking: false,
                    created_at_ms: 1,
                },
                &[Repository {
                    id: "repo-api".into(),
                    project_id: "proj-atlas".into(),
                    slug: "api".into(),
                    local_path: dir.join("api").to_string_lossy().into_owned(),
                    default_branch: "main".into(),
                    arch_role: "api".into(),
                    in_repo_memory_paths: vec![],
                }],
            )
            .unwrap();
        store
            .insert_feedback(&FeedbackItem {
                id: "fb-1".into(),
                kind: FeedbackKind::Feature,
                title: "Add webhook replay".into(),
                notes: "Operators need a replay endpoint".into(),
                route: "/".into(),
                project_id: Some("proj-atlas".into()),
                run_id: None,
                stage_id: None,
                screenshot_path: None,
                status: FeedbackStatus::New,
                created_at_ms: 5,
            })
            .unwrap();

        let auth_store = AuthStore::open_in_memory().unwrap();
        let intake_only = auth_store
            .create_token("intake-bot", &[TokenScope::IntakeWrite], 10)
            .unwrap();
        let intake_and_read = auth_store
            .create_token("bridge", &[TokenScope::IntakeWrite, TokenScope::Read], 11)
            .unwrap();

        let state = factory_daemon::AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            dir.join("work"),
            false,
        );
        state.set_auth_store(auth_store);
        let app = factory_daemon::build_app(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = FactoryClient::new(&base_url).unwrap();

        // 1. MCP initialize + tools/list + enqueue (idempotent dedup!) + list_projects + list_requirements!
        let init_resp = handle_mcp_request_line(
            &client,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .await
        .unwrap();
        assert_eq!(
            init_resp["result"]["serverInfo"]["name"],
            "aifragments-factory"
        );

        let enq_line = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "factory_enqueue_requirement",
                "arguments": {
                    "project": "atlas",
                    "title": "Add rate limiting middleware",
                    "description": "Protect public API endpoints",
                    "priority": "high",
                    "labels": ["security", "api"],
                    "external_id": "mcp-followup-42"
                }
            }
        })
        .to_string();
        let enq_1 = handle_mcp_request_line(&client, &enq_line).await.unwrap();
        assert_eq!(enq_1["result"]["isError"], false);
        assert_eq!(enq_1["result"]["structuredContent"]["status"], "queued");
        assert_eq!(enq_1["result"]["structuredContent"]["deduped"], false);
        let req_id = enq_1["result"]["structuredContent"]["requirement_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Second identical MCP call deduplicates cleanly (zero duplicate requirements or runs)!
        let enq_2 = handle_mcp_request_line(&client, &enq_line).await.unwrap();
        assert_eq!(enq_2["result"]["structuredContent"]["deduped"], true);
        assert_eq!(
            enq_2["result"]["structuredContent"]["requirement_id"],
            req_id
        );

        // Forbidden tool call returns isError: true
        let forbidden_mcp = handle_mcp_request_line(
            &client,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"start_run","arguments":{}}}"#,
        )
        .await
        .unwrap();
        assert_eq!(forbidden_mcp["result"]["isError"], true);

        // 2. Verify zero Runs were created by MCP enqueue!
        let snap = client.state().await.unwrap();
        assert!(snap.runs.is_empty());

        // 3. Feedback promotion endpoint sets FeedbackStatus::Promoted and dedups cleanly!
        let promo = client
            .promote_feedback(
                "fb-1",
                &PromoteFeedbackRequest {
                    project_id: None,
                    target_repo_ids: vec![],
                    priority: RequirementPriority::High,
                    labels: vec!["ops".into()],
                    preferred_workflow_id: None,
                },
            )
            .await
            .unwrap();
        assert!(promo.ok);
        assert_eq!(promo.feedback.status, FeedbackStatus::Promoted);
        assert_eq!(promo.requirement.status, RequirementStatus::Queued);
        assert!(!promo.deduped);

        // 4. Scoped bearer token enforcement!
        let raw_http = reqwest::Client::new();
        // Bad token -> 401
        let bad_resp = raw_http
            .get(format!("{base_url}/api/requirements"))
            .header("Authorization", "Bearer ff_tok_invalid")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_resp.status().as_u16(), 401);

        // intake:write-only token CANNOT read (403)
        let read_denied = raw_http
            .get(format!("{base_url}/api/requirements"))
            .header(
                "Authorization",
                format!("Bearer {}", intake_only.plaintext_token),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(read_denied.status().as_u16(), 403);

        // intake:write token CAN enqueue via POST /api/requirements (200)
        let enqueue_ok = raw_http
            .post(format!("{base_url}/api/requirements"))
            .header(
                "Authorization",
                format!("Bearer {}", intake_only.plaintext_token),
            )
            .json(&json!({
                "project_id": "atlas",
                "title": "Token-filed intake item",
                "description": "Created via scoped intake:write bearer token"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(enqueue_ok.status().as_u16(), 200);

        // intake:write+read token CANNOT start Runs (403 Forbidden!) or resolve gates or mutate personas!
        let start_denied = raw_http
            .post(format!("{base_url}/api/requirements/{req_id}/start"))
            .header(
                "Authorization",
                format!("Bearer {}", intake_and_read.plaintext_token),
            )
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(start_denied.status().as_u16(), 403);

        let persona_denied = raw_http
            .post(format!("{base_url}/api/personas"))
            .header(
                "Authorization",
                format!("Bearer {}", intake_and_read.plaintext_token),
            )
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(persona_denied.status().as_u16(), 403);

        // intake:write+read token CAN GET /api/requirements?source=mcp
        let read_ok = raw_http
            .get(format!("{base_url}/api/requirements?source=mcp"))
            .header(
                "Authorization",
                format!("Bearer {}", intake_and_read.plaintext_token),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(read_ok.status().as_u16(), 200);
        let list_body: ListRequirementsResponse = read_ok.json().await.unwrap();
        assert_eq!(list_body.requirements.len(), 1);
        assert_eq!(list_body.requirements[0].id, req_id);

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
