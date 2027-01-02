//! Coordinator-local stdio MCP server (`factory mcp`, RFC-006 §2.4).
//!
//! Strictly coordinator-local (refuses non-loopback `--url` / `FACTORY_URL` to preserve the
//! zero-inbound worker networking invariant). All operations go through Coordinator HTTP.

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

#[derive(Debug, Clone, Copy, Default, clap::Args)]
pub struct McpOptions {
    /// Hide and reject writes, including backlog intake.
    #[arg(long)]
    read_only: bool,
    /// Permit operator calls without a bearer on a trusted loopback Coordinator.
    #[arg(long, conflicts_with = "read_only")]
    allow_unauthenticated_mutations: bool,
}

#[derive(PartialEq)]
enum Access {
    Read,
    Intake,
    Operator,
}

fn access(name: &str) -> Access {
    match name {
        "factory_list_projects"
        | "factory_list_requirements"
        | "factory_get_run_status"
        | "list_runs"
        | "get_run_diagnostics"
        | "list_pending_gates"
        | "list_external_waits"
        | "get_pr_ledger"
        | "read_stage_artifact"
        | "get_node_health" => Access::Read,
        "factory_enqueue_requirement" | "queue_requirement" => Access::Intake,
        _ => Access::Operator,
    }
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"name":name,"description":description,"inputSchema":{
        "type":"object","additionalProperties":false,"properties":properties,"required":required
    }})
}

static TOOLS: std::sync::LazyLock<Vec<Value>> = std::sync::LazyLock::new(mcp_tool_definitions);

pub fn mcp_tool_definitions() -> Vec<Value> {
    let mut tools = vec![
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
                    "work_kind": {
                        "type": "string",
                        "enum": ["story", "feature", "improvement", "bug", "refactor", "spike", "docs"],
                        "description": "Optional work type (inferred from labels when omitted)."
                    },
                    "priority": { "type": "string", "enum": ["urgent", "high", "normal", "low"] },
                    "labels": { "type": "array", "items": { "type": "string" } },
                    "preferred_workflow": { "type": "string", "description": "Optional workflow playbook ID hint." },
                    "external_ref": {
                        "type": "object",
                        "description": "Optional structured external reference for idempotent deduplication (RFC-006 §2.4).",
                        "required": ["external_id"],
                        "properties": {
                            "source_plugin": { "type": "string", "description": "Defaults to `mcp`." },
                            "external_id": { "type": "string" },
                            "external_key": { "type": "string" },
                            "external_url": { "type": "string" }
                        },
                        "additionalProperties": false
                    },
                    "external_id": { "type": "string", "description": "Optional shorthand external ID (alias for external_ref.external_id)." },
                    "source_plugin": { "type": "string", "description": "Optional shorthand source plugin (defaults to `mcp`)." },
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
    ];
    let mut queue = tools
        .iter()
        .find(|t| t["name"] == "factory_enqueue_requirement")
        .unwrap()
        .clone();
    queue["name"] = json!("queue_requirement");
    let id = json!({"type":"string","pattern":"^[A-Za-z0-9_-]{1,128}$"});
    let text = json!({"type":"string","minLength":1});
    let run = json!({"run_id":id});
    tools.extend([
        tool("list_runs", "List Coordinator Runs.", json!({}), &[]),
        tool("get_run_diagnostics", "Inspect attempts, waits, gates, PR events, artifacts and audit history.", run.clone(), &["run_id"]),
        tool("list_pending_gates", "List gates awaiting human input.", run.clone(), &[]),
        tool("list_external_waits", "Inspect external sensor waits.", json!({"run_id":id,"pending_only":{"type":"boolean"}}), &[]),
        tool("get_pr_ledger", "Read PR events, newest first.", json!({"run_id":id,"repo_id":id,"pr_number":{"type":"integer","minimum":1},"limit":{"type":"integer","minimum":1,"maximum":2000}}), &[]),
        tool("read_stage_artifact", "Read a registered SHA-256 verified text artifact.", json!({"attempt_id":id,"name":text}), &["attempt_id","name"]),
        tool("get_node_health", "Read stored node health.", json!({}), &[]),
        tool("intervene_run", "Recover or escalate a stuck Run.", json!({"run_id":id,"action":{"type":"string","enum":["reingest","retry_stage","escalate"]},"reason":text}), &["run_id","action"]),
        tool("poll_run_pr", "Re-poll PRs for a Run.", run, &["run_id"]),
        tool("resolve_gate", "Submit a gate-specific response.", json!({"gate_id":id,"response":{"type":"object"}}), &["gate_id","response"]),
        tool("steer_stage", "Send instructions to an attempt.", json!({"attempt_id":id,"message":text,"mode":{"type":"string","enum":["steer","follow_up"]}}), &["attempt_id","message"]),
        tool("abort_run", "Abort and archive the Run unless under takeover.", json!({"run_id":id,"reason":text}), &["run_id"]),
        queue,
    ]);
    tools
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
async fn handle_with_options(
    client: &FactoryClient,
    line: &str,
    options: McpOptions,
) -> Option<Value> {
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
        "tools/list" => {
            let tools: Vec<_> = TOOLS
                .iter()
                .filter(|t| {
                    !options.read_only || access(t["name"].as_str().unwrap()) == Access::Read
                })
                .collect();
            Some(rpc_ok(id, json!({"tools":tools})))
        }
        "tools/call" => {
            let Some(name) = req.params.get("name").and_then(Value::as_str) else {
                return Some(rpc_err(id, -32602, "tools/call missing required `name`"));
            };
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match execute_mcp_tool(client, name, &args, options).await {
                Ok(val) => Some(rpc_ok(id, mcp_tool_result(val, false))),
                Err(msg) => Some(rpc_ok(id, mcp_tool_result(json!({ "error": msg }), true))),
            }
        }
        other => Some(rpc_err(id, -32601, format!("method not found: `{other}`"))),
    }
}

// The admin schemas are flat. Check them before constructing any URL or issuing a write.
fn validate_admin_args(schema: &Value, args: &Value) -> Result<(), String> {
    let fields = args.as_object().ok_or("arguments must be an object")?;
    for key in schema["required"].as_array().unwrap() {
        if !fields.contains_key(key.as_str().unwrap()) {
            return Err(format!("missing required argument {key}"));
        }
    }
    for (key, value) in fields {
        let spec = &schema["properties"][key];
        let valid = match spec["type"].as_str() {
            Some("string") => value.as_str().is_some_and(|s| {
                !s.trim().is_empty()
                    && (spec.get("pattern").is_none()
                        || factory_tui::validate_safe_path_id(s).is_ok())
                    && spec["enum"]
                        .as_array()
                        .is_none_or(|items| items.contains(value))
                    && (key != "name"
                        || (!matches!(s, "." | "..") && !s.contains(['/', '\\', '\0'])))
            }),
            Some("integer") => value
                .as_u64()
                .is_some_and(|n| n > 0 && n <= spec["maximum"].as_u64().unwrap_or(u32::MAX.into())),
            Some("boolean") => value.is_boolean(),
            Some("object") => value.is_object(),
            _ => false,
        };
        if !valid {
            return Err(format!("invalid or unknown argument `{key}`"));
        }
    }
    Ok(())
}

async fn admin_call(client: &FactoryClient, name: &str, args: &Value) -> CliResult<Value> {
    let field = |key: &str| args[key].as_str().unwrap_or_default();
    let run = field("run_id");
    Ok(match name {
        "list_runs" => json!({"runs": client.state().await?.runs}),
        "get_run_diagnostics" => json!(client.diagnose_run(run).await?),
        "list_pending_gates" => {
            let mut query = args.clone();
            query["pending_only"] = json!(true);
            json!({"gates":client.diagnostic_get::<Vec<GateRecord>>(&["api","gates"], &query).await?})
        }
        "list_external_waits" => {
            json!({"waits":client.diagnostic_get::<Vec<ExternalWait>>(&["api","external-waits"], args).await?})
        }
        "get_pr_ledger" => {
            json!({"events":client.diagnostic_get::<Vec<ExternalEventLedgerEntry>>(&["api","external-events"], args).await?})
        }
        "get_node_health" => {
            json!({"nodes":client.diagnostic_get::<Vec<NodeHealthEntry>>(&["api","nodes","health"], args).await?})
        }
        "read_stage_artifact" => json!(
            client
                .diagnostic_get::<ArtifactContentResponse>(
                    &[
                        "api",
                        "stages",
                        field("attempt_id"),
                        "artifacts",
                        field("name"),
                        "content"
                    ],
                    &json!({})
                )
                .await?
        ),
        "poll_run_pr" => json!(client.poll_run_prs(run).await?),
        "resolve_gate" => json!(
            client
                .resolve_gate(field("gate_id"), args["response"].clone())
                .await?
        ),
        "steer_stage" => {
            let mode = if field("mode") == "follow_up" {
                SteerMode::FollowUp
            } else {
                SteerMode::Steer
            };
            json!(
                client
                    .steer_stage(field("attempt_id"), mode, Some(field("message").into()))
                    .await?
            )
        }
        // Use intervention even for anonymous opt-in aborts: it always vetoes takeover.
        "intervene_run" | "abort_run" => {
            let action = match (name, field("action")) {
                ("abort_run", _) => InterveneAction::Abort,
                (_, "reingest") => InterveneAction::ReingestAndAdvance,
                (_, "retry_stage") => InterveneAction::RetryStage,
                (_, "escalate") => InterveneAction::Escalate,
                _ => return Err(CliError::Message("invalid intervention".into())),
            };
            json!(
                client
                    .intervene_run(run, action, args["reason"].as_str().map(String::from))
                    .await?
            )
        }
        _ => return Err(CliError::Message("unknown admin tool".into())),
    })
}

async fn execute_mcp_tool(
    client: &FactoryClient,
    name: &str,
    args: &Value,
    options: McpOptions,
) -> Result<Value, String> {
    if options.read_only && access(name) != Access::Read {
        return Err("mutation disabled by --read-only".into());
    }
    let definition = TOOLS
        .iter()
        .find(|t| t["name"] == name)
        .ok_or_else(|| format!("unknown tool `{name}`"))?;
    if access(name) == Access::Operator
        && !client.has_bearer
        && !options.allow_unauthenticated_mutations
    {
        return Err(
            "operator tool requires a bearer credential (--token-file or FACTORY_TOKEN)".into(),
        );
    }
    if !name.starts_with("factory_") && name != "queue_requirement" {
        validate_admin_args(&definition["inputSchema"], args)?;
        return admin_call(client, name, args)
            .await
            .map_err(|e| e.to_string());
    }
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
            #[derive(Debug, Default, Deserialize)]
            #[serde(deny_unknown_fields)]
            struct ListReqArgs {
                #[serde(default)]
                project: Option<String>,
                #[serde(default)]
                status: Option<String>,
                #[serde(default)]
                label: Option<String>,
                #[serde(default)]
                source: Option<String>,
            }
            let parsed: ListReqArgs = serde_json::from_value(args.clone())
                .map_err(|e| format!("invalid arguments for `factory_list_requirements`: {e}"))?;
            let resp = client
                .list_requirements(
                    parsed.project.as_deref(),
                    parsed.status.as_deref(),
                    parsed.label.as_deref(),
                    parsed.source.as_deref(),
                )
                .await
                .map_err(|e| e.to_string())?;
            serde_json::to_value(&resp).map_err(|e| e.to_string())
        }
        "factory_enqueue_requirement" | "queue_requirement" => {
            #[derive(Debug, Deserialize)]
            #[serde(deny_unknown_fields)]
            struct McpExternalRefInput {
                #[serde(default)]
                source_plugin: Option<String>,
                external_id: String,
                #[serde(default)]
                external_key: Option<String>,
                #[serde(default)]
                external_url: Option<String>,
            }
            #[derive(Debug, Deserialize)]
            #[serde(deny_unknown_fields)]
            struct McpEnqueueArgs {
                project: String,
                title: String,
                #[serde(default)]
                description: String,
                #[serde(default)]
                repos: Vec<String>,
                #[serde(default)]
                work_kind: Option<RequirementWorkKind>,
                #[serde(default)]
                priority: RequirementPriority,
                #[serde(default)]
                labels: Vec<String>,
                #[serde(default)]
                preferred_workflow: Option<String>,
                #[serde(default)]
                external_ref: Option<McpExternalRefInput>,
                #[serde(default)]
                external_id: Option<String>,
                #[serde(default)]
                source_plugin: Option<String>,
                #[serde(default)]
                external_key: Option<String>,
                #[serde(default)]
                external_url: Option<String>,
            }
            let parsed: McpEnqueueArgs = serde_json::from_value(args.clone())
                .map_err(|e| format!("invalid arguments for `factory_enqueue_requirement`: {e}"))?;
            let external_ref = if let Some(er) = parsed.external_ref {
                Some(ExternalRequirementRef {
                    source_plugin: er.source_plugin.unwrap_or_else(|| "mcp".to_string()),
                    external_id: er.external_id,
                    external_key: er.external_key,
                    external_url: er.external_url,
                })
            } else {
                parsed.external_id.map(|ext_id| ExternalRequirementRef {
                    source_plugin: parsed.source_plugin.unwrap_or_else(|| "mcp".to_string()),
                    external_id: ext_id,
                    external_key: parsed.external_key,
                    external_url: parsed.external_url,
                })
            };

            let resp = client
                .create_requirement(&CreateRequirementRequest {
                    project_id: parsed.project,
                    title: parsed.title,
                    description: parsed.description,
                    target_repo_ids: parsed.repos,
                    work_kind: parsed.work_kind,
                    priority: parsed.priority,
                    labels: parsed.labels,
                    preferred_workflow_id: parsed.preferred_workflow,
                    preferred_harness_id: None,
                    external_ref,
                    external_metadata_json: None,
                    preferred_workflow_params: None,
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
/// Strictly disables HTTP redirects so a loopback listener cannot bounce requests off-host (P1 #6).
pub async fn run_stdio_mcp_server(raw_url: &str, options: McpOptions) -> CliResult<()> {
    let loopback_url = verify_loopback_mcp_url(raw_url)?;
    let client = FactoryClient::new_no_redirects(&loopback_url)?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let line = line_res.map_err(|e| CliError::Message(format!("stdin read error: {e}")))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = handle_with_options(&client, trimmed, options).await {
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

    async fn handle_mcp_request_line(client: &FactoryClient, line: &str) -> Option<Value> {
        handle_with_options(client, line, McpOptions::default()).await
    }

    #[test]
    fn mcp_refuses_non_loopback_urls_and_preserves_v1_tools() {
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
            names[..4],
            vec![
                "factory_list_projects",
                "factory_list_requirements",
                "factory_enqueue_requirement",
                "factory_get_run_status",
            ]
        );
    }

    async fn call(
        client: &FactoryClient,
        options: McpOptions,
        name: &str,
        args: Value,
        error: bool,
    ) -> Value {
        let line = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":name,"arguments":args}});
        let reply = handle_with_options(client, &line.to_string(), options)
            .await
            .unwrap();
        assert_eq!(reply["id"], 7);
        let result = &reply["result"];
        assert_eq!(
            result["isError"], error,
            "{name}: {}",
            result["structuredContent"]["error"]
        );
        result["structuredContent"].clone()
    }

    #[tokio::test]
    async fn admin_protocol_over_loopback_enforces_scopes_takeover_and_audit() {
        const RUN: &str = "run-atlas-stacked-v2";
        let dir = std::env::temp_dir().join(format!("factory-admin-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let store = FactoryStore::open_in_memory().unwrap();
        factory_store::demo::seed_demo(&store).unwrap();
        let state = factory_daemon::AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            dir.clone(),
            false,
        );
        let artifacts = state
            .stage_dir("att-gw-sdk-mv-1")
            .unwrap()
            .join("artifacts");
        std::fs::create_dir_all(&artifacts).unwrap();
        std::fs::write(artifacts.join("merge-verify.md"), b"4").unwrap();
        let auth = AuthStore::open_in_memory().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let scoped = |scope, label: &str| {
            let file = dir.join(label);
            let token = auth.create_token(label, &[scope], 10).unwrap();
            std::fs::write(&file, token.plaintext_token).unwrap();
            crate::client::TOKEN_FILE.sync_scope(file.clone(), || {
                let client = FactoryClient::new_no_redirects(&url).unwrap();
                std::fs::remove_file(file).unwrap();
                client
            })
        };
        let reader = scoped(TokenScope::ReadOnly, "reader");
        let intake = scoped(TokenScope::Intake, "intake");
        let operator = scoped(TokenScope::Operator, "on-call");
        let anonymous = FactoryClient::new_no_redirects(&url).unwrap();
        state.set_auth_store(auth);
        state.set_require_peer_connect_info(true);
        let app = factory_daemon::build_app(state.clone());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let normal = McpOptions::default();
        let ro = McpOptions {
            read_only: true,
            ..normal
        };
        let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        for (opts, count) in [(normal, 17), (ro, 10)] {
            let reply = handle_with_options(&operator, list, opts).await.unwrap();
            let tools = reply["result"]["tools"].as_array().unwrap();
            assert_eq!(tools.len(), count);
            for tool in tools {
                assert_eq!(tool["inputSchema"]["type"], "object");
                assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            }
            let intervention = tools.iter().find(|t| t["name"] == "intervene_run");
            if opts.read_only {
                assert!(intervention.is_none());
            } else {
                assert_eq!(
                    intervention.unwrap()["inputSchema"]["properties"]["action"]["enum"],
                    json!(["reingest", "retry_stage", "escalate"])
                );
            }
        }
        let run = json!({"run_id":RUN});
        for (tool, args, key) in [
            ("list_runs", json!({}), "runs"),
            ("list_pending_gates", run.clone(), "gates"),
            (
                "list_external_waits",
                json!({"run_id":RUN,"pending_only":true}),
                "waits",
            ),
            (
                "get_pr_ledger",
                json!({"run_id":RUN,"repo_id":"repo-atlas-sdk","pr_number":102,"limit":1}),
                "events",
            ),
            ("get_node_health", json!({}), "nodes"),
        ] {
            let payload = call(&reader, ro, tool, args, false).await;
            assert!(payload[key].is_array());
            if key != "events" {
                assert!(!payload[key].as_array().unwrap().is_empty());
            }
        }
        let artifact = json!({"attempt_id":"att-gw-sdk-mv-1","name":"merge-verify.md"});
        assert_eq!(
            call(&reader, ro, "read_stage_artifact", artifact, false).await["content"],
            "4"
        );
        assert_eq!(
            call(&reader, ro, "get_run_diagnostics", run.clone(), false).await["run"]["id"],
            RUN
        );
        let action = json!({"run_id":RUN,"action":"escalate","reason":"stalled"});
        for (name, args) in [
            ("intervene_run", action.clone()),
            ("abort_run", run.clone()),
            ("poll_run_pr", run.clone()),
            ("resolve_gate", json!({"gate_id":"gate","response":{}})),
            (
                "steer_stage",
                json!({"attempt_id":"attempt","message":"stop"}),
            ),
        ] {
            assert!(
                call(&anonymous, normal, name, args.clone(), true)
                    .await
                    .to_string()
                    .contains("bearer")
            );
            assert!(
                call(&operator, ro, name, args.clone(), true)
                    .await
                    .to_string()
                    .contains("read-only")
            );
            for client in [&reader, &intake] {
                assert!(
                    call(client, normal, name, args.clone(), true)
                        .await
                        .to_string()
                        .contains("HTTP 403")
                );
            }
        }
        for name in ["queue_requirement", "factory_enqueue_requirement"] {
            assert!(
                call(&operator, ro, name, json!({}), true)
                    .await
                    .to_string()
                    .contains("read-only")
            );
        }
        for (name, args) in [
            ("intervene_run", json!({"run_id":RUN,"action":"abort"})),
            (
                "read_stage_artifact",
                json!({"attempt_id":"attempt","name":"../file"}),
            ),
            ("get_run_diagnostics", json!({"run_id":"../state"})),
            ("list_runs", json!({"unexpected":true})),
        ] {
            assert!(
                call(&operator, normal, name, args, true)
                    .await
                    .to_string()
                    .contains("argument")
            );
        }
        call(&operator, normal, "intervene_run", action.clone(), false).await;
        let diag = call(&reader, ro, "get_run_diagnostics", run.clone(), false).await;
        let entry = diag["operator_audit_log"]
            .as_array()
            .unwrap()
            .last()
            .unwrap();
        assert_eq!(entry["actor_label"], "on-call");
        assert_eq!(entry["reason"], "stalled");
        assert_eq!(entry["outcome"], "success");
        {
            let store = state.store.lock().unwrap();
            let mut row = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == RUN)
                .unwrap();
            row.status = RunStatus::PausedForTakeover;
            store.upsert_run(&row).unwrap();
        }
        for (name, args) in [
            ("intervene_run", action),
            ("abort_run", run.clone()),
            ("poll_run_pr", run.clone()),
        ] {
            assert!(
                call(&operator, normal, name, args, true)
                    .await
                    .to_string()
                    .contains("HTTP 409")
            );
        }
        let opt_in = McpOptions {
            allow_unauthenticated_mutations: true,
            ..normal
        };
        assert!(
            call(&anonymous, opt_in, "abort_run", run, true)
                .await
                .to_string()
                .contains("HTTP 409")
        );
        server.abort();
        std::fs::remove_dir_all(dir).unwrap();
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
                    pr_auto_reply: true,
                    default_harness_id: None,
                    pr_plugin_id: None,
                    created_at_ms: 1,
                    memory_templates: Vec::new(),
                    tracker_link: None,
                    workflow_param_defaults: Default::default(),
                },
                &[Repository {
                    id: "repo-api".into(),
                    project_id: "proj-atlas".into(),
                    slug: "api".into(),
                    git_url: None,
                    rel_path: None,
                    local_path: dir.join("api").to_string_lossy().into_owned(),
                    default_branch: "main".into(),
                    arch_role: "api".into(),
                    in_repo_memory_paths: vec![],
                    approval_policy: Default::default(),
                    delivery_mode: Default::default(),
                    pr_plugin_id: None,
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
        state.set_require_peer_connect_info(true);
        let app_for_remote_test = factory_daemon::build_app(state.clone());
        let app = factory_daemon::build_app(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await;
        });

        // P0 #1: Non-loopback peer WITHOUT Authorization header MUST receive 401 Unauthorized,
        // and missing ConnectInfo when `require_peer_connect_info = true` MUST also fail closed (401)!
        {
            use axum::body::Body;
            use axum::extract::ConnectInfo;
            use std::net::SocketAddr;
            use tower::ServiceExt;

            let mut remote_req = axum::http::Request::get("/api/requirements")
                .body(Body::empty())
                .unwrap();
            let remote_addr: SocketAddr = "203.0.113.10:50000".parse().unwrap();
            remote_req.extensions_mut().insert(ConnectInfo(remote_addr));
            let remote_resp = app_for_remote_test
                .clone()
                .oneshot(remote_req)
                .await
                .unwrap();
            assert_eq!(remote_resp.status().as_u16(), 401);

            let missing_peer_req = axum::http::Request::get("/api/requirements")
                .body(Body::empty())
                .unwrap();
            let missing_peer_resp = app_for_remote_test
                .clone()
                .oneshot(missing_peer_req)
                .await
                .unwrap();
            assert_eq!(missing_peer_resp.status().as_u16(), 401);

            // Remote peer WITH valid read token succeeds (200)!
            let mut remote_authed = axum::http::Request::get("/api/requirements")
                .header(
                    "Authorization",
                    format!("Bearer {}", intake_and_read.plaintext_token),
                )
                .body(Body::empty())
                .unwrap();
            remote_authed
                .extensions_mut()
                .insert(ConnectInfo(remote_addr));
            let remote_authed_resp = app_for_remote_test.oneshot(remote_authed).await.unwrap();
            assert_eq!(remote_authed_resp.status().as_u16(), 200);
        }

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

        let queued = call(&client, McpOptions::default(), "queue_requirement", json!({
            "project":"atlas", "title":"Add rate limiting middleware", "external_id":"mcp-followup-42"
        }), false).await;
        assert_eq!(queued["requirement_id"], req_id);
        assert_eq!(queued["deduped"], true);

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
                    work_kind: Default::default(),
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

        // P0 #2: Scoped `intake:write` token CANNOT pass `force_update_non_queued=true` on import (403)!
        let force_denied = raw_http
            .post(format!("{base_url}/api/requirements/import"))
            .header(
                "Authorization",
                format!("Bearer {}", intake_only.plaintext_token),
            )
            .json(&json!({
                "force_update_non_queued": true,
                "items": [{
                    "project_id": "atlas",
                    "title": "Forced override",
                    "description": "must fail",
                    "external_ref": {
                        "source_plugin": "mcp",
                        "external_id": "mcp-followup-42"
                    }
                }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(force_denied.status().as_u16(), 403);

        // P2 #10: Structured `external_ref` object in MCP enqueue deduplicates & invalid types fail loudly!
        let structured_enq = handle_mcp_request_line(
            &client,
            &json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "factory_enqueue_requirement",
                    "arguments": {
                        "project": "atlas",
                        "title": "Structured ref update",
                        "external_ref": {
                            "external_id": "mcp-followup-42",
                            "external_key": "MCP-42"
                        }
                    }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
        assert_eq!(structured_enq["result"]["isError"], false);
        assert_eq!(
            structured_enq["result"]["structuredContent"]["deduped"],
            true
        );
        assert_eq!(
            structured_enq["result"]["structuredContent"]["requirement_id"],
            req_id
        );

        let bad_mcp_args = handle_mcp_request_line(
            &client,
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "factory_enqueue_requirement",
                    "arguments": {
                        "project": "atlas",
                        "title": "Bad labels",
                        "labels": [123]
                    }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
        assert_eq!(bad_mcp_args["result"]["isError"], true);

        // P2 #11: PATCH double-option distinguishes omitted vs JSON `null` clearing `preferred_workflow_id`!
        let set_pref = raw_http
            .patch(format!("{base_url}/api/requirements/{req_id}"))
            .json(&json!({ "preferred_workflow_id": "nonexistent-wf" }))
            .send()
            .await
            .unwrap();
        assert_eq!(set_pref.status().as_u16(), 200);
        let req_with_pref: Requirement = set_pref.json().await.unwrap();
        assert_eq!(
            req_with_pref.preferred_workflow_id.as_deref(),
            Some("nonexistent-wf")
        );

        // P1 #8: Unknown `preferred_workflow_id` fails with 400 instead of silently falling back!
        let bad_pref_start = raw_http
            .post(format!("{base_url}/api/requirements/{req_id}/start"))
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_pref_start.status().as_u16(), 400);

        // P2 #7: Typed Rust `FactoryClient::patch_requirement` preserves omitted `preferred_workflow_id`
        // (`skip_serializing_if = "Option::is_none"`), clears on `Some(None)`, and sets on `Some(Some(...))`!
        let typed_omit = client
            .patch_requirement(
                &req_id,
                &PatchRequirementRequest {
                    priority: Some(RequirementPriority::Urgent),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            typed_omit.preferred_workflow_id.as_deref(),
            Some("nonexistent-wf")
        );
        let typed_clear = client
            .patch_requirement(
                &req_id,
                &PatchRequirementRequest {
                    preferred_workflow_id: Some(None),
                    preferred_harness_id: None,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(typed_clear.preferred_workflow_id, None);

        // P2 #9: Deterministic loopback-to-loopback 302 redirect test verifying target receives ZERO hits!
        let target_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_clone = target_hits.clone();
        let target_app = axum::Router::new().route(
            "/api/requirements",
            axum::routing::get(move || {
                let hits = hits_clone.clone();
                async move {
                    hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    axum::Json(json!({ "requirements": [] }))
                }
            }),
        );
        let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_url = format!(
            "http://{}/api/requirements",
            target_listener.local_addr().unwrap()
        );
        let target_srv = tokio::spawn(async move {
            let _ = axum::serve(target_listener, target_app).await;
        });

        let target_url_for_redir = target_url.clone();
        let redirect_app = axum::Router::new().route(
            "/api/requirements",
            axum::routing::get(move || {
                let loc = target_url_for_redir.clone();
                async move {
                    (
                        axum::http::StatusCode::FOUND,
                        [(axum::http::header::LOCATION, loc)],
                    )
                }
            }),
        );
        let redir_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let redir_url = format!("http://{}", redir_listener.local_addr().unwrap());
        let redir_srv = tokio::spawn(async move {
            let _ = axum::serve(redir_listener, redirect_app).await;
        });
        let mcp_client = FactoryClient::new_no_redirects(&redir_url).unwrap();
        assert!(
            mcp_client
                .list_requirements(None, None, None, None)
                .await
                .is_err()
        );
        assert_eq!(target_hits.load(std::sync::atomic::Ordering::SeqCst), 0);
        redir_srv.abort();
        target_srv.abort();

        // P1 #4: State DB & Auth DB alias rejection (exact, symlink, AND hard-link inode match)!
        let state_f = dir.join("alias-state.db");
        std::fs::write(&state_f, b"dummy").unwrap();
        assert!(
            factory_daemon::cli::ensure_distinct_state_and_auth_paths(&state_f, &state_f).is_err()
        );
        #[cfg(unix)]
        {
            let hard_f = dir.join("alias-auth-hard.db");
            std::fs::hard_link(&state_f, &hard_f).unwrap();
            assert!(
                factory_daemon::cli::ensure_distinct_state_and_auth_paths(&state_f, &hard_f)
                    .is_err()
            );
            let sym_f = dir.join("alias-auth-sym.db");
            std::os::unix::fs::symlink(&state_f, &sym_f).unwrap();
            assert!(
                factory_daemon::cli::ensure_distinct_state_and_auth_paths(&state_f, &sym_f)
                    .is_err()
            );
        }
        assert!(
            factory_daemon::cli::ensure_distinct_state_and_auth_paths(
                &dir.join("state.db"),
                &dir.join("auth.db")
            )
            .is_ok()
        );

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
