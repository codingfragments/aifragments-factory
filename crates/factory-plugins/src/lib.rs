//! Vendor-neutral out-of-process JSON-RPC 2.0 stdio plugin host (RFC-004 §6.1).
//!
//! Core crates (`crates/factory-*`) NEVER depend on GitHub, Linear, Datadog, or any single vendor.
//! External PR sensors and PR operations (`pr.poll`, `pr.retarget_base`, `pr.merge`) attach cleanly
//! behind `PrSensorPlugin` via `JsonRpcStdioPrPlugin`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use factory_domain::{
    ChangePrState, ExternalEvent, MergeMode, PluginEnvValueKind, PrChecksSummary, PrMergeableState,
    PrReviewStatus, RemoteRepoCandidate, RequirementPriority, TrackerDiscoverRequest,
    TrackerDiscoverResponse, classify_plugin_env_value, is_sensitive_env_key,
    is_tracker_secret_key, validate_credential_free_git_url, validate_tracker_config,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

pub mod env_resolver;
pub mod registry;

pub use env_resolver::PluginEnvResolver;
pub use registry::{PrPluginRegistry, RegisteredPrPlugin};

/// Maximum JSON-RPC stdout response payload accepted from an external plugin (1 MiB).
pub const MAX_PLUGIN_RESPONSE_BYTES: usize = 1024 * 1024;
/// Default per-call timeout covering stdin delivery, streaming output drain, and process exit.
pub const DEFAULT_PLUGIN_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum PluginError {
    #[error("plugin I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("plugin `{plugin_id}` timed out after {timeout_ms} ms")]
    Timeout { plugin_id: String, timeout_ms: u64 },

    #[error("plugin `{plugin_id}` exited with status {code:?}: {stderr}")]
    ProcessFailed {
        plugin_id: String,
        code: Option<i32>,
        stderr: String,
    },

    #[error("plugin `{plugin_id}` response exceeded {max_bytes} byte limit")]
    ResponseTooLarge { plugin_id: String, max_bytes: usize },

    #[error("plugin `{plugin_id}` returned invalid JSON-RPC payload: {reason}")]
    Protocol { plugin_id: String, reason: String },

    #[error("plugin `{plugin_id}` JSON-RPC error {code}: {message}")]
    RpcError {
        plugin_id: String,
        code: i64,
        message: String,
    },
}

pub type PluginResult<T> = Result<T, PluginError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrPollRequest {
    pub change_id: String,
    pub repo_id: String,
    pub repo_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_repo_path: Option<String>,
    pub pr_number: u32,
    pub cursor_json: String,
    #[serde(default)]
    pub config: serde_json::Value,
}

impl PrPollRequest {
    /// Keep the managed worktree as the primary path. Coordinator-local checkouts
    /// are not valid fallback paths for remote nodes (RFC-006).
    pub fn for_pr(
        pr: &factory_domain::ChangeRepoPr,
        repo: Option<&factory_domain::Repository>,
        repo_path: String,
        pr_number: u32,
        is_local_node: bool,
    ) -> Self {
        Self {
            change_id: pr.change_id.clone(),
            repo_id: pr.repo_id.clone(),
            repo_path,
            pr_url: pr.pr_url.clone(),
            git_url: repo.and_then(|r| r.git_url.clone()),
            fallback_repo_path: repo
                .filter(|r| is_local_node && !r.local_path.trim().is_empty())
                .map(|r| r.local_path.clone()),
            pr_number,
            cursor_json: pr.cursor_json.clone(),
            config: serde_json::json!({}),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrPollResponse {
    #[serde(default)]
    pub events: Vec<ExternalEvent>,
    pub next_cursor_json: String,
    #[serde(default)]
    pub live_head_sha: Option<String>,
    #[serde(default)]
    pub live_base_branch: Option<String>,
    #[serde(default)]
    pub live_state: Option<ChangePrState>,
    #[serde(default)]
    pub approved_and_green_for_head_and_base: bool,
    /// Optional human-readable PR title (Track 2A, vendor-neutral).
    #[serde(default)]
    pub pr_title: Option<String>,
    /// Optional normalized CI check counts (Track 2A, vendor-neutral).
    #[serde(default)]
    pub checks_summary: Option<PrChecksSummary>,
    #[serde(default)]
    pub mergeable_state: Option<PrMergeableState>,
    /// Optional boolean indicating all observed CI checks are green with zero pending/failed checks.
    #[serde(default)]
    pub checks_green: Option<bool>,
    /// Optional normalized review decision status for per-repo Active Merge policy evaluation.
    #[serde(default)]
    pub review_status: Option<PrReviewStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrRetargetBaseRequest {
    pub repo_path: String,
    pub pr_number: u32,
    pub new_base_branch: String,
    #[serde(default)]
    pub config: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PrRetargetBaseResponse {
    ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrMergeRequest {
    pub repo_path: String,
    pub pr_number: u32,
    pub merge_mode: MergeMode,
    pub expected_head_sha: String,
    /// Optional custom merge/squash commit subject (Phase D2 #16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_title: Option<String>,
    /// Optional custom merge/squash commit body (Phase D2 #16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_message: Option<String>,
    #[serde(default)]
    pub config: serde_json::Value,
}

/// Optional vendor-neutral PR comment request (`pr.comment`, Phase D2 #11).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrCommentRequest {
    pub repo_path: String,
    pub pr_number: u32,
    pub body: String,
    #[serde(default)]
    pub config: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrCommentResponse {
    pub commented: bool,
    #[serde(default)]
    pub comment_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrMergeResponse {
    pub merged: bool,
    #[serde(default)]
    pub already_merged_externally: bool,
    /// True when the remote queued/deferred the merge rather than confirming final integration (P1 #12).
    #[serde(default)]
    pub pending: bool,
    #[serde(default)]
    pub merge_commit_sha: Option<String>,
    #[serde(default)]
    pub merged_into_branch: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
}

/// Result of a read-only `plugin.health` / authentication probe (Phase D6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginHealthCheck {
    pub ok: bool,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub identity: Option<String>,
    pub message: String,
}

/// Vendor-neutral external PR sensor & operations contract (RFC-004 §6.1).
#[async_trait]
pub trait PrSensorPlugin: Send + Sync {
    fn plugin_id(&self) -> &str;

    /// Optional human-readable command/path summary for Hub → Plugins visibility (never secrets).
    fn program_display(&self) -> Option<String> {
        None
    }

    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse>;

    async fn retarget_base(&self, req: &PrRetargetBaseRequest) -> PluginResult<()>;

    async fn merge_pr(&self, req: &PrMergeRequest) -> PluginResult<PrMergeResponse>;

    /// Optional vendor-neutral `pr.comment` capability (Phase D2 #11). Plugins that do not
    /// implement it return `Ok(PrCommentResponse { commented: false, comment_url: None })`.
    async fn post_pr_comment(&self, _req: &PrCommentRequest) -> PluginResult<PrCommentResponse> {
        Ok(PrCommentResponse {
            commented: false,
            comment_url: None,
        })
    }

    /// Optional read-only `plugin.health` check verifying credentials & binary reachability (Phase D6).
    async fn health_check(&self, _force_refresh_env: bool) -> PluginResult<PluginHealthCheck> {
        Ok(PluginHealthCheck {
            ok: true,
            capabilities: vec![
                "pr.poll".into(),
                "pr.retarget_base".into(),
                "pr.merge".into(),
                "pr.comment".into(),
            ],
            identity: None,
            message: format!("Plugin `{}` is registered and active.", self.plugin_id()),
        })
    }

    /// Optional read-only remote repository listing/autocomplete (`pr.list_repos`).
    async fn list_repos(
        &self,
        _query: Option<&str>,
        _limit: u32,
    ) -> PluginResult<RemoteRepoListResult> {
        Ok(RemoteRepoListResult {
            supported: false,
            repos: vec![],
            message: Some(format!(
                "Plugin `{}` does not implement `pr.list_repos`.",
                self.plugin_id()
            )),
        })
    }
}

/// Request payload for optional `pr.list_repos` RPC (vendor-neutral remote repo autocomplete).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrListReposRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    pub limit: u32,
}

/// Raw JSON-RPC response payload from `pr.list_repos`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrListReposRpcResponse {
    #[serde(default)]
    pub repos: Vec<RemoteRepoCandidate>,
    #[serde(default)]
    pub message: Option<String>,
}

/// Normalized result of `PrSensorPlugin::list_repos`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRepoListResult {
    pub supported: bool,
    pub repos: Vec<RemoteRepoCandidate>,
    pub message: Option<String>,
}

fn sanitize_remote_repo_candidate(mut c: RemoteRepoCandidate) -> Option<RemoteRepoCandidate> {
    c.full_name = c.full_name.trim().to_string();
    c.slug = c.slug.trim().to_string();
    if c.full_name.is_empty() || c.slug.is_empty() {
        return None;
    }
    c.default_branch = if c.default_branch.trim().is_empty() {
        "main".into()
    } else {
        c.default_branch.trim().to_string()
    };
    // Drop any URL carrying embedded credentials before surfacing to the Web UI / CLI!
    c.clone_url = c
        .clone_url
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty() && validate_credential_free_git_url(u).is_ok());
    c.ssh_url = c
        .ssh_url
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty() && validate_credential_free_git_url(u).is_ok());
    if c.clone_url.is_none() && c.ssh_url.is_none() {
        return None;
    }
    c.description = c
        .description
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty());
    Some(c)
}

#[derive(Debug, Serialize)]
struct JsonRpcRequest<'a, P: Serialize> {
    jsonrpc: &'static str,
    id: u64,
    method: &'a str,
    params: &'a P,
}

#[derive(Debug, Deserialize)]
struct JsonRpcResponse {
    jsonrpc: String,
    id: Option<u64>,
    result: Option<serde_json::Value>,
    error: Option<JsonRpcErrorObj>,
}

#[derive(Debug, Deserialize)]
struct JsonRpcErrorObj {
    code: i64,
    message: String,
}

/// Out-of-process JSON-RPC 2.0 stdio plugin client with a unified deadline covering
/// stdin delivery, concurrent stdout/stderr draining, immediate overflow kill, and exit wait (P1 #10),
/// plus lazy secret-safe child-process environment resolution (`!command` / `env:VAR` — Phase D6).
#[derive(Debug)]
pub struct JsonRpcStdioPrPlugin {
    plugin_id: String,
    program: PathBuf,
    args: Vec<String>,
    env_specs: BTreeMap<String, String>,
    env_resolver: Arc<PluginEnvResolver>,
    timeout: Duration,
    next_id: AtomicU64,
}

impl JsonRpcStdioPrPlugin {
    pub fn new(
        plugin_id: impl Into<String>,
        program: impl Into<PathBuf>,
        args: Vec<String>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            program: program.into(),
            args,
            env_specs: BTreeMap::new(),
            env_resolver: Arc::new(PluginEnvResolver::new()),
            timeout: DEFAULT_PLUGIN_TIMEOUT,
            next_id: AtomicU64::new(1),
        }
    }

    pub fn with_env_specs(
        mut self,
        env_specs: BTreeMap<String, String>,
        env_resolver: Arc<PluginEnvResolver>,
    ) -> Self {
        self.env_specs = env_specs;
        self.env_resolver = env_resolver;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    async fn call<P: Serialize, R: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        params: &P,
    ) -> PluginResult<R> {
        self.call_with_refresh(method, params, false).await
    }

    async fn call_with_refresh<P: Serialize, R: for<'de> Deserialize<'de>>(
        &self,
        method: &str,
        params: &P,
        force_refresh_env: bool,
    ) -> PluginResult<R> {
        let resolved_env = if self.env_specs.is_empty() {
            BTreeMap::new()
        } else {
            self.env_resolver
                .resolve_all(&self.plugin_id, &self.env_specs, force_refresh_env)
                .await?
        };

        let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut payload = serde_json::to_vec(&JsonRpcRequest {
            jsonrpc: "2.0",
            id: req_id,
            method,
            params,
        })
        .map_err(|e| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: e.to_string(),
        })?;
        payload.push(b'\n');

        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Inject resolved `!command` / `env:VAR` secrets STRICTLY into child process env (never argv)!
        if !resolved_env.is_empty() {
            cmd.envs(&resolved_env);
        }
        let mut child = cmd.spawn()?;

        let mut stdin = child.stdin.take().ok_or_else(|| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: "plugin stdin pipe unavailable".into(),
        })?;
        let mut stdout = child.stdout.take().ok_or_else(|| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: "plugin stdout pipe unavailable".into(),
        })?;
        let mut stderr = child.stderr.take().ok_or_else(|| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: "plugin stderr pipe unavailable".into(),
        })?;

        let plugin_id = self.plugin_id.clone();

        // P1 #10 & P1 #6: Stdin delivery, concurrent stdout/stderr draining, immediate short-circuit
        // kill on stdout overflow (never waiting for peer pipes to close), and process reap ALL run
        // inside ONE unified timeout!
        let run_fut = async {
            let write_task = tokio::spawn(async move {
                let _ = stdin.write_all(&payload).await;
                let _ = stdin.shutdown().await;
            });

            let stderr_task = tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    match stderr.read(&mut chunk).await {
                        Ok(0) => break,
                        Ok(n) => {
                            let cap = 64 * 1024usize.saturating_sub(buf.len());
                            if cap > 0 {
                                buf.extend_from_slice(&chunk[..n.min(cap)]);
                            }
                        }
                        Err(e) => return Err(e),
                    }
                }
                Ok::<_, std::io::Error>(buf)
            });

            let mut out_buf = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                let n = stdout.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                if out_buf.len().saturating_add(n) > MAX_PLUGIN_RESPONSE_BYTES {
                    // Short-circuit immediately: kill & reap child, abort helper tasks!
                    write_task.abort();
                    stderr_task.abort();
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(PluginError::ResponseTooLarge {
                        plugin_id: plugin_id.clone(),
                        max_bytes: MAX_PLUGIN_RESPONSE_BYTES,
                    });
                }
                out_buf.extend_from_slice(&chunk[..n]);
            }

            let _ = write_task.await;
            let err_buf = stderr_task.await.map_err(|e| PluginError::Protocol {
                plugin_id: plugin_id.clone(),
                reason: format!("stderr reader task failed: {e}"),
            })??;
            let status = child.wait().await?;
            Ok((status, out_buf, err_buf))
        };

        let (status, out_buf, err_buf) = match tokio::time::timeout(self.timeout, run_fut).await {
            Ok(res) => res?,
            Err(_) => {
                return Err(PluginError::Timeout {
                    plugin_id: self.plugin_id.clone(),
                    timeout_ms: self.timeout.as_millis() as u64,
                });
            }
        };

        // Collect ALL non-empty resolved secret values (`!command`, `env:VAR`, or sensitive keys)
        // with NO minimum length threshold, and track `has_secret_env` independently so stderr is
        // always suppressed for credential-bearing plugins (Phase D6 P0)!
        let mut has_secret_env = false;
        let mut secret_values: Vec<String> = Vec::new();
        for (k, v) in &resolved_env {
            let raw_spec = self.env_specs.get(k).map(String::as_str).unwrap_or("");
            let is_secret = matches!(
                classify_plugin_env_value(raw_spec),
                PluginEnvValueKind::Command | PluginEnvValueKind::EnvPassthrough
            ) || is_sensitive_env_key(k);
            if is_secret {
                has_secret_env = true;
                if !v.is_empty() {
                    secret_values.push(v.clone());
                }
            }
        }
        // Sort longest secrets first so overlapping substrings scrub deterministically!
        secret_values.sort_by_key(|s| std::cmp::Reverse(s.len()));

        if !status.success() {
            let raw_stderr = String::from_utf8_lossy(&err_buf).trim().to_string();
            let safe_stderr = if has_secret_env {
                // Never propagate raw stderr from credential-bearing plugin runs!
                "(stderr redacted for credential-bearing plugin)".to_string()
            } else {
                scrub_secrets_from_str(&raw_stderr, &secret_values)
            };
            return Err(PluginError::ProcessFailed {
                plugin_id: self.plugin_id.clone(),
                code: status.code(),
                stderr: safe_stderr,
            });
        }

        let rpc: JsonRpcResponse =
            serde_json::from_slice(&out_buf).map_err(|e| PluginError::Protocol {
                plugin_id: self.plugin_id.clone(),
                reason: scrub_secrets_from_str(
                    &format!("malformed JSON-RPC response: {e}"),
                    &secret_values,
                ),
            })?;
        if rpc.jsonrpc != "2.0" || rpc.id != Some(req_id) {
            return Err(PluginError::Protocol {
                plugin_id: self.plugin_id.clone(),
                reason: format!(
                    "mismatched JSON-RPC envelope (jsonrpc={}, id={:?}, expected={req_id})",
                    scrub_secrets_from_str(&rpc.jsonrpc, &secret_values),
                    rpc.id
                ),
            });
        }
        // P2 #1: Reject malformed JSON-RPC envelopes carrying BOTH result and error!
        if rpc.result.is_some() && rpc.error.is_some() {
            return Err(PluginError::Protocol {
                plugin_id: self.plugin_id.clone(),
                reason: "JSON-RPC response must not contain both `result` and `error`".into(),
            });
        }
        if let Some(err) = rpc.error {
            return Err(PluginError::RpcError {
                plugin_id: self.plugin_id.clone(),
                code: err.code,
                message: scrub_secrets_from_str(&err.message, &secret_values),
            });
        }
        let mut result_val = rpc.result.ok_or_else(|| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: "JSON-RPC response missing both result and error".into(),
        })?;
        // Recursively scrub BOTH JSON values AND object keys before deserializing (failing closed
        // if scrubbing an object key would create a colliding/ambiguous key)!
        if !secret_values.is_empty() {
            scrub_secrets_in_json(&mut result_val, &secret_values).map_err(|reason| {
                PluginError::Protocol {
                    plugin_id: self.plugin_id.clone(),
                    reason,
                }
            })?;
        }
        serde_json::from_value(result_val).map_err(|e| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: scrub_secrets_from_str(
                &format!("failed decoding method `{method}` result: {e}"),
                &secret_values,
            ),
        })
    }
}

fn scrub_secrets_from_str(input: &str, secrets: &[String]) -> String {
    if secrets.is_empty() || input.is_empty() {
        return input.to_string();
    }
    let mut out = input.to_string();
    for secret in secrets {
        if !secret.is_empty() && out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "[REDACTED_SECRET]");
        }
    }
    out
}

fn scrub_secrets_in_json(value: &mut serde_json::Value, secrets: &[String]) -> Result<(), String> {
    match value {
        serde_json::Value::String(s) => {
            *s = scrub_secrets_from_str(s, secrets);
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                scrub_secrets_in_json(item, secrets)?;
            }
        }
        serde_json::Value::Object(map) => {
            let old = std::mem::take(map);
            let mut clean = serde_json::Map::with_capacity(old.len());
            for (k, mut val) in old {
                let clean_k = scrub_secrets_from_str(&k, secrets);
                scrub_secrets_in_json(&mut val, secrets)?;
                if clean.contains_key(&clean_k) {
                    return Err(
                        "plugin response JSON object key contained resolved secret causing key collision"
                            .to_string(),
                    );
                }
                clean.insert(clean_k, val);
            }
            *map = clean;
        }
        _ => {}
    }
    Ok(())
}

#[async_trait]
impl PrSensorPlugin for JsonRpcStdioPrPlugin {
    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    fn program_display(&self) -> Option<String> {
        // Expose ONLY the executable path (never arbitrary argv which may carry config/flags!).
        Some(self.program.display().to_string())
    }

    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        self.call("pr.poll", req).await
    }

    async fn retarget_base(&self, req: &PrRetargetBaseRequest) -> PluginResult<()> {
        let resp: PrRetargetBaseResponse = self.call("pr.retarget_base", req).await?;
        if !resp.ok {
            return Err(PluginError::Protocol {
                plugin_id: self.plugin_id.clone(),
                reason: "pr.retarget_base returned ok=false".into(),
            });
        }
        Ok(())
    }

    async fn merge_pr(&self, req: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        self.call("pr.merge", req).await
    }

    async fn post_pr_comment(&self, req: &PrCommentRequest) -> PluginResult<PrCommentResponse> {
        match self.call("pr.comment", req).await {
            Ok(resp) => Ok(resp),
            Err(PluginError::RpcError { code: -32601, .. }) => Ok(PrCommentResponse {
                commented: false,
                comment_url: None,
            }),
            Err(err) => Err(err),
        }
    }

    async fn health_check(&self, force_refresh_env: bool) -> PluginResult<PluginHealthCheck> {
        let empty = serde_json::json!({});
        match self
            .call_with_refresh::<_, PluginHealthCheck>("plugin.health", &empty, force_refresh_env)
            .await
        {
            Ok(resp) => Ok(resp),
            Err(PluginError::RpcError { code: -32601, .. }) => Ok(PluginHealthCheck {
                ok: true,
                capabilities: vec![
                    "pr.poll".into(),
                    "pr.retarget_base".into(),
                    "pr.merge".into(),
                    "pr.comment".into(),
                ],
                identity: None,
                message: "Plugin binary reachable and env resolved (legacy protocol without plugin.health)".into(),
            }),
            Err(err) => Err(err),
        }
    }

    async fn list_repos(
        &self,
        query: Option<&str>,
        limit: u32,
    ) -> PluginResult<RemoteRepoListResult> {
        let clamped_limit = limit.clamp(1, 50);
        let clean_query = query
            .map(|q| {
                q.chars()
                    .filter(|c| !c.is_control())
                    .take(128)
                    .collect::<String>()
            })
            .map(|q| q.trim().to_string())
            .filter(|q| !q.is_empty());
        let req = PrListReposRequest {
            query: clean_query,
            limit: clamped_limit,
        };
        match self
            .call::<_, PrListReposRpcResponse>("pr.list_repos", &req)
            .await
        {
            Ok(resp) => {
                let repos = resp
                    .repos
                    .into_iter()
                    .filter_map(sanitize_remote_repo_candidate)
                    .take(clamped_limit as usize)
                    .collect();
                Ok(RemoteRepoListResult {
                    supported: true,
                    repos,
                    message: resp.message,
                })
            }
            Err(PluginError::RpcError { code: -32601, .. }) => Ok(RemoteRepoListResult {
                supported: false,
                repos: vec![],
                message: Some(format!(
                    "Plugin `{}` does not support `pr.list_repos`.",
                    self.plugin_id
                )),
            }),
            Err(err) => Err(err),
        }
    }
}

// ---- RFC-006 Phase 4/5: Vendor-Neutral External Issue Tracker Plugin Seam ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackerPollIssuesRequest {
    #[serde(default)]
    pub cursor_json: String,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub config: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackerIssueItem {
    pub external_id: String,
    pub external_key: String,
    #[serde(default)]
    pub external_url: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub priority: Option<RequirementPriority>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub target_repo_slugs: Vec<String>,
    #[serde(default)]
    pub preferred_workflow_id: Option<String>,
    #[serde(default)]
    pub metadata_json: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackerPollIssuesResponse {
    /// Explicit issue list required in every successful poll response (never silently defaulted
    /// to empty on malformed payloads — P1 #6).
    pub issues: Vec<TrackerIssueItem>,
    #[serde(default)]
    pub next_cursor_json: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackerCommentPrLinkRequest {
    pub external_id: String,
    pub external_key: String,
    pub pr_url: String,
    #[serde(default)]
    pub pr_number: Option<u32>,
    #[serde(default)]
    pub repo_slug: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub change_slug: Option<String>,
    #[serde(default)]
    pub config: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerCommentPrLinkResponse {
    pub commented: bool,
    #[serde(default)]
    pub already_linked: bool,
    #[serde(default)]
    pub comment_url: Option<String>,
}

fn unsupported_discovery() -> TrackerDiscoverResponse {
    TrackerDiscoverResponse {
        supported: false,
        fields: vec![],
        message: Some("This tracker does not support discovery. Use raw JSON filters.".into()),
    }
}

fn sanitize_discovery(mut response: TrackerDiscoverResponse) -> TrackerDiscoverResponse {
    fn text(s: &str) -> String {
        s.chars()
            .filter(|c| !c.is_control())
            .take(512)
            .collect::<String>()
            .trim()
            .to_owned()
    }
    fn safe_key(key: &str) -> bool {
        !key.is_empty()
            && key.len() <= 128
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            && !matches!(key, "__proto__" | "prototype" | "constructor")
            && !is_tracker_secret_key(key)
    }
    response.message = response.message.as_deref().map(text);
    if !response.supported {
        response.fields.clear();
        return response;
    }
    response.fields.truncate(32);
    let mut keys = std::collections::BTreeSet::new();
    response.fields.retain_mut(|field| {
        field.label = text(&field.label);
        if field.label.is_empty()
            || !safe_key(&field.key)
            || field.depends_on.len() > 32
            || field
                .depends_on
                .iter()
                .any(|key| !safe_key(key) || key == &field.key)
            || !keys.insert(field.key.clone())
        {
            return false;
        }
        field.placeholder = field.placeholder.as_deref().map(text);
        field.options.truncate(500);
        let mut values = std::collections::BTreeSet::new();
        field.options.retain_mut(|option| {
            // Never silently rewrite a filter value into a different upstream identifier.
            option.label = text(&option.label);
            option.description = option.description.as_deref().map(text);
            !option.label.is_empty()
                && !option.value.trim().is_empty()
                && option.value.len() <= 1024
                && !option.value.chars().any(char::is_control)
                && values.insert(option.value.clone())
        });
        true
    });
    response
}

/// Vendor-neutral external issue tracker plugin contract (RFC-006 §2.5 & §6).
/// Implemented out-of-process over JSON-RPC 2.0 stdio by tracker plugins (e.g. GitHub Issues, Linear).
#[async_trait]
pub trait TrackerPlugin: Send + Sync {
    fn plugin_id(&self) -> &str;

    async fn discover(
        &self,
        _req: &TrackerDiscoverRequest,
    ) -> PluginResult<TrackerDiscoverResponse> {
        Ok(unsupported_discovery())
    }

    async fn poll_issues(
        &self,
        req: &TrackerPollIssuesRequest,
    ) -> PluginResult<TrackerPollIssuesResponse>;

    async fn comment_pr_link(
        &self,
        req: &TrackerCommentPrLinkRequest,
    ) -> PluginResult<TrackerCommentPrLinkResponse>;

    /// Optional read-only `plugin.health` check verifying tracker credentials & reachability (Phase D6).
    async fn health_check(&self, _force_refresh_env: bool) -> PluginResult<PluginHealthCheck> {
        Ok(PluginHealthCheck {
            ok: true,
            capabilities: vec![
                "tracker.poll_issues".into(),
                "tracker.comment_pr_link".into(),
            ],
            identity: None,
            message: format!("Tracker plugin `{}` is registered.", self.plugin_id()),
        })
    }
}

/// Out-of-process JSON-RPC 2.0 stdio tracker plugin client reusing the bounded stdio transport.
#[derive(Debug)]
pub struct JsonRpcStdioTrackerPlugin {
    inner: JsonRpcStdioPrPlugin,
}

impl JsonRpcStdioTrackerPlugin {
    pub fn new(
        plugin_id: impl Into<String>,
        program: impl Into<PathBuf>,
        args: Vec<String>,
    ) -> Self {
        Self {
            inner: JsonRpcStdioPrPlugin::new(plugin_id, program, args),
        }
    }

    pub fn with_env_specs(
        mut self,
        env_specs: BTreeMap<String, String>,
        env_resolver: Arc<PluginEnvResolver>,
    ) -> Self {
        self.inner = self.inner.with_env_specs(env_specs, env_resolver);
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.inner = self.inner.with_timeout(timeout);
        self
    }

    pub fn program(&self) -> &Path {
        self.inner.program()
    }
}

#[async_trait]
impl TrackerPlugin for JsonRpcStdioTrackerPlugin {
    fn plugin_id(&self) -> &str {
        self.inner.plugin_id()
    }

    async fn discover(
        &self,
        req: &TrackerDiscoverRequest,
    ) -> PluginResult<TrackerDiscoverResponse> {
        validate_tracker_config(&req.config).map_err(|reason| PluginError::Protocol {
            plugin_id: self.plugin_id().to_owned(),
            reason,
        })?;
        match self.inner.call("tracker.discover", req).await {
            Ok(response) => Ok(sanitize_discovery(response)),
            Err(PluginError::RpcError { code: -32601, .. }) => Ok(unsupported_discovery()),
            Err(err) => Err(err),
        }
    }

    async fn poll_issues(
        &self,
        req: &TrackerPollIssuesRequest,
    ) -> PluginResult<TrackerPollIssuesResponse> {
        self.inner.call("tracker.poll_issues", req).await
    }

    async fn comment_pr_link(
        &self,
        req: &TrackerCommentPrLinkRequest,
    ) -> PluginResult<TrackerCommentPrLinkResponse> {
        self.inner.call("tracker.comment_pr_link", req).await
    }

    async fn health_check(&self, force_refresh_env: bool) -> PluginResult<PluginHealthCheck> {
        let empty = serde_json::json!({});
        match self
            .inner
            .call_with_refresh::<_, PluginHealthCheck>("plugin.health", &empty, force_refresh_env)
            .await
        {
            Ok(resp) => Ok(resp),
            Err(PluginError::RpcError { code: -32601, .. }) => Ok(PluginHealthCheck {
                ok: true,
                capabilities: vec![
                    "tracker.poll_issues".into(),
                    "tracker.comment_pr_link".into(),
                ],
                identity: None,
                message:
                    "Tracker plugin binary reachable and env resolved (legacy protocol without plugin.health)"
                        .into(),
            }),
            Err(err) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn legacy_pr_poll_request_round_trips_without_repository_hints() {
        let legacy = serde_json::json!({
            "change_id": "c", "repo_id": "r", "repo_path": "/worktree",
            "pr_number": 42, "cursor_json": "{}", "config": {}
        });
        let request: PrPollRequest = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), legacy);
    }

    #[tokio::test]
    async fn json_rpc_stdio_plugin_validates_envelopes_timeouts_and_real_github_plugin_script() {
        // 1. Reject envelope containing BOTH result and error + reject `ok: false` retarget!
        let bad_script = r#"
read line
id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
case "$line" in
  *'"method":"pr.poll"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{},"error":{"code":-1,"message":"both"}}\n' "$id"
    ;;
  *'"method":"pr.retarget_base"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"ok":false}}\n' "$id"
    ;;
esac
"#;
        let bad_plugin =
            JsonRpcStdioPrPlugin::new("bad-pr", "sh", vec!["-c".into(), bad_script.into()]);
        assert!(matches!(
            bad_plugin
                .poll_pr(&PrPollRequest {
                    change_id: "c".into(),
                    repo_id: "r".into(),
                    repo_path: "/tmp".into(),
                    pr_url: None,
                    git_url: None,
                    fallback_repo_path: None,
                    pr_number: 1,
                    cursor_json: "{}".into(),
                    config: serde_json::json!({}),
                })
                .await,
            Err(PluginError::Protocol { .. })
        ));
        assert!(matches!(
            bad_plugin
                .retarget_base(&PrRetargetBaseRequest {
                    repo_path: "/tmp".into(),
                    pr_number: 1,
                    new_base_branch: "main".into(),
                    config: serde_json::json!({}),
                })
                .await,
            Err(PluginError::Protocol { .. })
        ));

        // 2. Timeout applies even when plugin refuses to read stdin!
        let stall_plugin =
            JsonRpcStdioPrPlugin::new("stall", "sh", vec!["-c".into(), "sleep 5".into()])
                .with_timeout(Duration::from_millis(80));
        assert!(matches!(
            stall_plugin
                .retarget_base(&PrRetargetBaseRequest {
                    repo_path: "/tmp".into(),
                    pr_number: 1,
                    new_base_branch: "main".into(),
                    config: serde_json::json!({}),
                })
                .await,
            Err(PluginError::Timeout { .. })
        ));

        // 3. Exercise the REAL shipped `plugins/factory-plugin-github/factory-plugin-github.mjs`
        //    against a stubbed `gh` executable in PATH covering:
        //    - MERGED PR with valid approval + checks -> approved_and_green_for_head_and_base = true (P0 #5!)
        //    - Inline review comments with real path & line (P1 #11!)
        //    - CANCELLED check NOT treated as green (P1 #11!)
        //    - Bounded cursor (zero recursive `prev` growth across polls — P1 #11!)
        //    - Pending/queued merge reported as `merged: false, pending: true` (P1 #12!)
        let tmp =
            std::env::temp_dir().join(format!("factory-gh-plugin-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let fake_gh = tmp.join("gh");
        let gh_script = r#"#!/bin/sh
case "$*" in
  *"pr view 101"*)
    printf '{"state":"MERGED","baseRefName":"main","headRefOid":"sha101","mergeCommit":{"oid":"merge101"},"mergedBy":{"login":"alice"},"reviewDecision":"APPROVED","reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci","status":"COMPLETED","conclusion":"SUCCESS"}]}\n'
    ;;
  *"pr view 102"*)
    printf '{"state":"OPEN","baseRefName":"main","headRefOid":"sha102","mergeCommit":null,"mergedBy":null,"reviewDecision":"APPROVED","reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci","status":"COMPLETED","conclusion":"CANCELLED"}]}\n'
    ;;
  *"pr view 103"*)
    printf '{"state":"OPEN","baseRefName":"main","headRefOid":"sha103","mergeCommit":null,"mergedBy":null,"reviewDecision":"APPROVED","reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci","status":"COMPLETED","conclusion":"SUCCESS"}]}\n'
    ;;
  *"pr view 104"*)
    printf '{"state":"MERGED","baseRefName":"main","headRefOid":"sha104","mergeCommit":{"oid":"merge104"},"mergedBy":{"login":"leika"},"reviewDecision":"","reviews":[],"comments":[],"statusCheckRollup":[{"name":"Proof","status":"COMPLETED","conclusion":"SKIPPED"}]}\n'
    ;;
  *"pr view 105"*)
    printf '{"state":"MERGED","baseRefName":"main","headRefOid":"sha105","mergeCommit":{"oid":"merge105"},"mergedBy":{"login":"leika"},"reviewDecision":"REVIEW_REQUIRED","reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci","status":"COMPLETED","conclusion":"SUCCESS"}]}\n'
    ;;
  *"pr view 106"*)
    printf '{"state":"OPEN","baseRefName":"main","headRefOid":"sha106","mergeCommit":null,"mergedBy":null,"reviewDecision":"","reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci","status":"COMPLETED","conclusion":"SUCCESS"}]}\n'
    ;;
  *"pr view 107"*)
    printf '{"state":"MERGED","baseRefName":"main","headRefOid":"sha107","mergeCommit":{"oid":"merge107"},"mergedBy":{"login":"leika"},"reviewDecision":null,"reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci","status":"COMPLETED","conclusion":"SUCCESS"}]}\n'
    ;;
  *"pr view 108"*)
    printf '{"state":"MERGED","baseRefName":"main","headRefOid":"sha108","mergeCommit":{"oid":"merge108"},"mergedBy":{"login":"leika"},"reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci","status":"COMPLETED","conclusion":"SUCCESS"}]}\n'
    ;;
  *"pr view 109"*)
    printf '{"state":"MERGED","baseRefName":"main","headRefOid":"sha109","mergeCommit":{"oid":"merge109"},"mergedBy":{"login":"leika"},"reviewDecision":"CHANGES_REQUESTED","reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci","status":"COMPLETED","conclusion":"SUCCESS"}]}\n'
    ;;
  *"pr view 110"*)
    printf '{"state":"MERGED","baseRefName":"main","headRefOid":"sha110","mergeCommit":{"oid":"merge110"},"mergedBy":{"login":"leika"},"reviewDecision":"","reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci","status":"COMPLETED","conclusion":"FAILURE"}]}\n'
    ;;
  *"api repos/:owner/:repo/pulls/102/comments"*)
    printf '[{"id":9001,"user":{"login":"bob"},"body":"Fix null check","path":"src/app.ts","line":17,"html_url":"https://github.com/org/repo/pull/102#discussion_r9001","created_at":"2026-01-01T00:00:00Z"},{"id":9002,"user":{"login":"factory-bot"},"body":"Factory pushed fix\\n\\n<!-- factory:bot-reply -->","path":"src/app.ts","line":17,"html_url":"https://github.com/org/repo/pull/102#discussion_r9002","created_at":"2026-01-01T00:01:00Z"}]\n'
    ;;
  *"api repos/:owner/:repo/pulls/"*"/comments"*)
    printf '[]\n'
    ;;
  *"pr comment 102"*)
    stdin_body="$(cat)"
    case "$stdin_body" in
      *"Factory picked up feedback."*"<!-- factory:bot-reply -->"*)
        printf 'https://github.com/org/repo/pull/102#issuecomment-555\n'
        exit 0
        ;;
      *)
        printf 'missing expected comment body or bot-reply marker\n' >&2
        exit 1
        ;;
    esac
    ;;
  *"pr edit 102 --base main"*)
    exit 0
    ;;
  *"pr merge 103"*)
    case "$*" in
      *"--subject Custom Title --body Custom Body"*) exit 0 ;;
      *)
        printf 'missing expected --subject/--body flags: %s\n' "$*" >&2
        exit 1
        ;;
    esac
    ;;
  *)
    printf '[]\n'
    ;;
esac
"#;
        fs::write(&fake_gh, gh_script).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755)).unwrap();

        let plugin_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/factory-plugin-github/factory-plugin-github.mjs");
        let path_env = format!(
            "{}:{}",
            tmp.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let wrapper = format!(
            "PATH=\"{path_env}\" exec node \"{}\"",
            plugin_path.display()
        );
        let gh_plugin = JsonRpcStdioPrPlugin::new("github-real", "sh", vec!["-c".into(), wrapper]);

        let request = |pr_number| PrPollRequest {
            change_id: format!("ch-{}", pr_number - 100),
            repo_id: "r1".into(),
            repo_path: tmp.to_string_lossy().into_owned(),
            pr_url: None,
            git_url: None,
            fallback_repo_path: None,
            pr_number,
            cursor_json: "{}".into(),
            config: serde_json::json!({}),
        };
        // P0 #5: MERGED PR with approved + SUCCESS checks reports approved_and_green_for_head_and_base = true!
        let p101 = gh_plugin.poll_pr(&request(101)).await.unwrap();
        assert!(p101.approved_and_green_for_head_and_base);
        assert!(
            p101.events
                .iter()
                .any(|e| matches!(e, ExternalEvent::PrMerged { merged_into_branch, .. } if merged_into_branch == "main"))
        );
        assert!(!p101.next_cursor_json.contains("\"prev\""));

        // Solo/personal repo MERGED PR with empty reviewDecision + SKIPPED/green checks -> eligible!
        let p104 = gh_plugin.poll_pr(&request(104)).await.unwrap();
        assert!(
            p104.approved_and_green_for_head_and_base,
            "MERGED PR with empty reviewDecision and green/skipped checks must be eligible"
        );

        // MERGED PR with REVIEW_REQUIRED (admin bypass) -> STILL rejected!
        let p105 = gh_plugin.poll_pr(&request(105)).await.unwrap();
        assert!(
            !p105.approved_and_green_for_head_and_base,
            "MERGED PR with REVIEW_REQUIRED must NOT be treated as approved"
        );

        // OPEN PR with empty reviewDecision -> STILL NOT approved!
        let p106 = gh_plugin.poll_pr(&request(106)).await.unwrap();
        assert!(
            !p106.approved_and_green_for_head_and_base,
            "OPEN PR with empty reviewDecision must NOT emit approved_and_green"
        );

        // MERGED PR with explicit null reviewDecision + green checks -> eligible!
        let p107 = gh_plugin.poll_pr(&request(107)).await.unwrap();
        assert!(
            p107.approved_and_green_for_head_and_base,
            "MERGED PR with explicit null reviewDecision and green checks must be eligible"
        );

        // MERGED PR with OMITTED reviewDecision (malformed response) -> REJECTED!
        let p108 = gh_plugin.poll_pr(&request(108)).await.unwrap();
        assert!(
            !p108.approved_and_green_for_head_and_base,
            "MERGED PR with omitted reviewDecision field MUST NOT be treated as approved"
        );

        // MERGED PR with CHANGES_REQUESTED -> REJECTED!
        let p109 = gh_plugin.poll_pr(&request(109)).await.unwrap();
        assert!(
            !p109.approved_and_green_for_head_and_base,
            "MERGED PR with CHANGES_REQUESTED MUST NOT be treated as approved"
        );

        // MERGED PR with FAILURE check -> REJECTED!
        let p110 = gh_plugin.poll_pr(&request(110)).await.unwrap();
        assert!(
            !p110.approved_and_green_for_head_and_base,
            "MERGED PR with failing CI check MUST NOT be treated as approved"
        );

        // P1 security: `program_display` MUST expose ONLY executable path (NEVER arbitrary argv)!
        let secret_plugin = JsonRpcStdioPrPlugin::new(
            "pr-sensor",
            "/usr/local/bin/my-pr-plugin",
            vec!["--secret=DO_NOT_LEAK_TOKEN".into()],
        );
        let displayed = secret_plugin.program_display().unwrap_or_default();
        assert_eq!(displayed, "/usr/local/bin/my-pr-plugin");
        assert!(!displayed.contains("DO_NOT_LEAK_TOKEN"));

        // P1 #11: CANCELLED check is NOT green + inline review comment includes real `path` & `line`!
        let p102 = gh_plugin
            .poll_pr(&PrPollRequest {
                cursor_json: p101.next_cursor_json.clone(),
                ..request(102)
            })
            .await
            .unwrap();
        assert!(
            !p102.approved_and_green_for_head_and_base,
            "CANCELLED check MUST NOT be classified as green"
        );
        assert!(p102.events.iter().any(|e| matches!(
            e,
            ExternalEvent::PrReviewComment {
                path: Some(p),
                line: Some(17),
                comment_url: Some(u),
                ..
            } if p == "src/app.ts" && u == "https://github.com/org/repo/pull/102#discussion_r9001"
        )));
        // Self-loop guard (#11): bot comments tagged with `<!-- factory:bot-reply -->` are IGNORED!
        assert!(
            !p102.events.iter().any(|e| matches!(
                e,
                ExternalEvent::PrReviewComment { external_event_id, .. } if external_event_id == "inline_comment:9002"
            )),
            "pr.poll MUST ignore comments containing <!-- factory:bot-reply -->"
        );
        assert!(p102.next_cursor_json.len() < 200);

        // Phase D2 #11: `pr.comment` posts comment via `gh pr comment --body-file -` and returns URL!
        let comment_resp = gh_plugin
            .post_pr_comment(&PrCommentRequest {
                repo_path: tmp.to_string_lossy().into_owned(),
                pr_number: 102,
                body: "Factory picked up feedback.".into(),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(comment_resp.commented);
        assert_eq!(
            comment_resp.comment_url.as_deref(),
            Some("https://github.com/org/repo/pull/102#issuecomment-555")
        );

        // P1 #12 + Phase D2 #16: Queued/unconfirmed merge forwards `--subject` & `--body` cleanly!
        let m103 = gh_plugin
            .merge_pr(&PrMergeRequest {
                repo_path: tmp.to_string_lossy().into_owned(),
                pr_number: 103,
                merge_mode: MergeMode::Squash,
                expected_head_sha: "sha103".into(),
                commit_title: Some("Custom Title".into()),
                commit_message: Some("Custom Body".into()),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(!m103.merged);
        assert!(m103.pending);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn json_rpc_stdio_tracker_plugin_handles_poll_comment_and_malformed_envelope() {
        let tmp = std::env::temp_dir().join(format!(
            "factory-generic-tracker-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let state_file = tmp.join("linked.flag");
        let mock_plugin = tmp.join("mock-tracker.mjs");
        let script = format!(
            r#"import {{ existsSync, readFileSync, writeFileSync }} from 'node:fs';
const req = JSON.parse(readFileSync(0, 'utf8').trim());
if (req.method === 'tracker.discover' && req.params.config.scope) {{
  console.log(JSON.stringify({{ jsonrpc: '2.0', id: req.id, result: {{ supported: true, fields: [
    {{key:'api_key', label:'Unsafe', kind:'text'}},
    {{key:'states', label:' Sta\ntes ', kind:'multi_select', depends_on:['scope'],
      options:Array.from({{length:510}}, (_,i) => ({{value:String(i), label:req.params.config.scope}}))}}
  ]}} }}));
}} else if (req.method === 'tracker.poll_issues') {{
  if (req.params?.config?.emit_missing_issues) {{
    process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: req.id, result: {{ next_cursor_json: '{{"seq":9}}' }} }}) + '\n');
    process.exit(0);
  }}
  process.stdout.write(JSON.stringify({{
    jsonrpc: '2.0',
    id: req.id,
    result: {{
      issues: [{{
        external_id: 'mock:issue:42',
        external_key: 'PROJ-42',
        external_url: 'https://tracker.example.test/issues/PROJ-42',
        title: 'Support webhook DLQ',
        description: 'Implement DLQ replay.',
        priority: 'urgent',
        labels: ['intake'],
        target_repo_slugs: ['api'],
        metadata_json: {{ key: 'PROJ-42' }}
      }}],
      next_cursor_json: '{{"seq":42}}'
    }}
  }}) + '\n');
}} else if (req.method === 'tracker.comment_pr_link') {{
  const flag = {sf};
  if (existsSync(flag)) {{
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0',
      id: req.id,
      result: {{ commented: false, already_linked: true, comment_url: 'https://tracker.example.test/comments/1' }}
    }}) + '\n');
  }} else {{
    writeFileSync(flag, req.params.pr_url, 'utf8');
    process.stdout.write(JSON.stringify({{
      jsonrpc: '2.0',
      id: req.id,
      result: {{ commented: true, already_linked: false, comment_url: 'https://tracker.example.test/comments/1' }}
    }}) + '\n');
  }}
}} else {{
  process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: req.id, error: {{ code: -32601, message: 'unknown' }} }}) + '\n');
}}
"#,
            sf = serde_json::to_string(&state_file.to_string_lossy().into_owned()).unwrap()
        );
        fs::write(&mock_plugin, script).unwrap();

        let tracker = JsonRpcStdioTrackerPlugin::new(
            "mock-tracker",
            "node",
            vec![mock_plugin.to_string_lossy().into_owned()],
        );

        let discover = |config| TrackerDiscoverRequest { config };
        let legacy = tracker
            .discover(&discover(serde_json::json!({})))
            .await
            .unwrap();
        assert!(!legacy.supported && legacy.fields.is_empty());
        assert!(
            tracker
                .discover(&discover(serde_json::json!({"secret":"x"})))
                .await
                .is_err()
        );
        let schema = tracker
            .discover(&discover(serde_json::json!({"scope":"PROJ"})))
            .await
            .unwrap();
        assert!(schema.supported);
        assert_eq!(schema.fields.len(), 1);
        let field = &schema.fields[0];
        assert_eq!(field.label, "States");
        assert_eq!(field.depends_on, ["scope"]);
        assert_eq!(field.options.len(), 500);
        assert_eq!(field.options[0].label, "PROJ");

        let poll = tracker
            .poll_issues(&TrackerPollIssuesRequest {
                cursor_json: String::new(),
                limit: Some(10),
                config: serde_json::json!({ "scope": "PROJ" }),
            })
            .await
            .unwrap();
        assert_eq!(poll.issues.len(), 1);
        assert_eq!(poll.issues[0].external_id, "mock:issue:42");
        assert_eq!(poll.issues[0].external_key, "PROJ-42");
        assert_eq!(poll.issues[0].priority, Some(RequirementPriority::Urgent));
        assert_eq!(poll.next_cursor_json, r#"{"seq":42}"#);

        // Missing `issues` field in result MUST fail closed with `PluginError::Protocol` (P1 #6)!
        let malformed = tracker
            .poll_issues(&TrackerPollIssuesRequest {
                cursor_json: String::new(),
                limit: Some(10),
                config: serde_json::json!({ "emit_missing_issues": true }),
            })
            .await;
        assert!(matches!(malformed, Err(PluginError::Protocol { .. })));

        // First PR-link comment posts cleanly, second deduplicates
        let c1 = tracker
            .comment_pr_link(&TrackerCommentPrLinkRequest {
                external_id: "mock:issue:42".into(),
                external_key: "PROJ-42".into(),
                pr_url: "https://git.example.test/org/api/pull/77".into(),
                pr_number: Some(77),
                repo_slug: Some("api".into()),
                run_id: Some("run-1".into()),
                change_slug: Some("ch-1".into()),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(c1.commented);
        assert!(!c1.already_linked);

        let c2 = tracker
            .comment_pr_link(&TrackerCommentPrLinkRequest {
                external_id: "mock:issue:42".into(),
                external_key: "PROJ-42".into(),
                pr_url: "https://git.example.test/org/api/pull/77".into(),
                pr_number: Some(77),
                repo_slug: Some("api".into()),
                run_id: Some("run-1".into()),
                change_slug: Some("ch-1".into()),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(!c2.commented);
        assert!(c2.already_linked);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn scrubs_short_credentials_and_json_object_keys_across_success_and_error_paths() {
        let tmp = std::env::temp_dir().join(format!(
            "factory-short-sec-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let mock = tmp.join("short-sec.py");
        let script = r#"#!/usr/bin/env python3
import json, os, sys
req = json.loads(sys.stdin.read().strip())
tok = os.environ.get("GH_TOKEN", "")
mode = os.environ.get("TEST_MODE", "ok")
if mode == "stderr":
    sys.stderr.write(f"short stderr leak {tok}\n")
    sys.exit(2)
elif mode == "rpc_err":
    sys.stdout.write(json.dumps({
        "jsonrpc": "2.0",
        "id": req["id"],
        "error": {"code": -32000, "message": f"rpc leak {tok}"}
    }) + "\n")
elif mode == "key_leak":
    sys.stdout.write(json.dumps({
        "jsonrpc": "2.0",
        "id": req["id"],
        "result": {
            "issues": [{
                "external_id": "i-1",
                "external_key": "K-1",
                "external_url": "https://example.test/1",
                "title": "t",
                "description": "d",
                "priority": "normal",
                "labels": [],
                "target_repo_slugs": [],
                "metadata_json": { f"key_{tok}": f"val_{tok}" }
            }],
            "next_cursor_json": "{}"
        }
    }) + "\n")
elif mode == "key_collision":
    sys.stdout.write(json.dumps({
        "jsonrpc": "2.0",
        "id": req["id"],
        "result": {
            "issues": [{
                "external_id": "i-1",
                "external_key": "K-1",
                "external_url": "https://example.test/1",
                "title": "t",
                "description": "d",
                "priority": "normal",
                "labels": [],
                "target_repo_slugs": [],
                "metadata_json": { f"k_{tok}": "a", "k_[REDACTED_SECRET]": "b" }
            }],
            "next_cursor_json": "{}"
        }
    }) + "\n")
else:
    sys.stdout.write(json.dumps({
        "jsonrpc": "2.0",
        "id": req["id"],
        "result": {"ok": True, "capabilities": ["pr.poll"], "identity": f"u:{tok}", "message": f"m:{tok}"}
    }) + "\n")
"#;
        fs::write(&mock, script).unwrap();
        let resolver = Arc::new(PluginEnvResolver::new());

        // 1. Short 2-byte secret ("qZ") scrubbed from successful health response!
        let p_ok =
            JsonRpcStdioPrPlugin::new("short-ok", "python3", vec![mock.display().to_string()])
                .with_env_specs(
                    BTreeMap::from([("GH_TOKEN".into(), "!printf 'qZ'".into())]),
                    Arc::clone(&resolver),
                );
        let h = p_ok.health_check(true).await.unwrap();
        assert!(!h.message.contains("qZ") && h.message.contains("[REDACTED_SECRET]"));
        assert!(!h.identity.as_deref().unwrap_or("").contains("qZ"));

        // 2. Short 2-byte secret suppressed from stderr on process failure!
        let p_stderr =
            JsonRpcStdioPrPlugin::new("short-err", "python3", vec![mock.display().to_string()])
                .with_env_specs(
                    BTreeMap::from([
                        ("GH_TOKEN".into(), "!printf 'qZ'".into()),
                        ("TEST_MODE".into(), "stderr".into()),
                    ]),
                    Arc::clone(&resolver),
                );
        let err_s = p_stderr.health_check(true).await.unwrap_err().to_string();
        assert!(!err_s.contains("qZ") && err_s.contains("redacted"));

        // 3. Short 2-byte secret scrubbed from JSON-RPC error message!
        let p_rpc =
            JsonRpcStdioPrPlugin::new("short-rpc", "python3", vec![mock.display().to_string()])
                .with_env_specs(
                    BTreeMap::from([
                        ("GH_TOKEN".into(), "!printf 'qZ'".into()),
                        ("TEST_MODE".into(), "rpc_err".into()),
                    ]),
                    Arc::clone(&resolver),
                );
        let rpc_s = p_rpc.health_check(true).await.unwrap_err().to_string();
        assert!(!rpc_s.contains("qZ") && rpc_s.contains("[REDACTED_SECRET]"));

        // 4. Nested JSON object keys in tracker metadata scrubbed cleanly!
        let t_key =
            JsonRpcStdioTrackerPlugin::new("t-key", "python3", vec![mock.display().to_string()])
                .with_env_specs(
                    BTreeMap::from([
                        ("GH_TOKEN".into(), "!printf 'TOK_KEY_77'".into()),
                        ("TEST_MODE".into(), "key_leak".into()),
                    ]),
                    Arc::clone(&resolver),
                );
        let polled = t_key
            .poll_issues(&TrackerPollIssuesRequest {
                cursor_json: "{}".into(),
                limit: None,
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        let meta_s = serde_json::to_string(&polled.issues[0].metadata_json).unwrap();
        assert!(!meta_s.contains("TOK_KEY_77") && meta_s.contains("key_[REDACTED_SECRET]"));

        // 5. Key collision after scrubbing fails closed!
        let t_coll =
            JsonRpcStdioTrackerPlugin::new("t-coll", "python3", vec![mock.display().to_string()])
                .with_env_specs(
                    BTreeMap::from([
                        ("GH_TOKEN".into(), "!printf 'TOK_KEY_77'".into()),
                        ("TEST_MODE".into(), "key_collision".into()),
                    ]),
                    Arc::clone(&resolver),
                );
        let coll_err = t_coll
            .poll_issues(&TrackerPollIssuesRequest {
                cursor_json: "{}".into(),
                limit: None,
                config: serde_json::json!({}),
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(coll_err.contains("key collision"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
