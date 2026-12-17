//! Vendor-neutral out-of-process JSON-RPC 2.0 stdio plugin host (RFC-004 §6.1).
//!
//! Core crates (`crates/factory-*`) NEVER depend on GitHub, Linear, Datadog, or any single vendor.
//! External PR sensors and PR operations (`pr.poll`, `pr.retarget_base`, `pr.merge`) attach cleanly
//! behind `PrSensorPlugin` via `JsonRpcStdioPrPlugin`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use factory_domain::{ChangePrState, ExternalEvent, MergeMode};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// Maximum JSON-RPC stdout response payload accepted from an external plugin (1 MiB).
pub const MAX_PLUGIN_RESPONSE_BYTES: usize = 1024 * 1024;
/// Default per-call timeout for out-of-process plugin invocations.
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
    pub pr_number: u32,
    pub cursor_json: String,
    #[serde(default)]
    pub config: serde_json::Value,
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
pub struct PrMergeRequest {
    pub repo_path: String,
    pub pr_number: u32,
    pub merge_mode: MergeMode,
    pub expected_head_sha: String,
    #[serde(default)]
    pub config: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrMergeResponse {
    pub merged: bool,
    pub already_merged_externally: bool,
    #[serde(default)]
    pub merge_commit_sha: Option<String>,
}

/// Vendor-neutral external PR sensor & operations contract (RFC-004 §6.1).
#[async_trait]
pub trait PrSensorPlugin: Send + Sync {
    fn plugin_id(&self) -> &str;

    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse>;

    async fn retarget_base(&self, req: &PrRetargetBaseRequest) -> PluginResult<()>;

    async fn merge_pr(&self, req: &PrMergeRequest) -> PluginResult<PrMergeResponse>;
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

/// Out-of-process JSON-RPC 2.0 stdio plugin client (one bounded request/response per invocation).
#[derive(Debug)]
pub struct JsonRpcStdioPrPlugin {
    plugin_id: String,
    program: PathBuf,
    args: Vec<String>,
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
            timeout: DEFAULT_PLUGIN_TIMEOUT,
            next_id: AtomicU64::new(1),
        }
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
        let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = serde_json::to_vec(&JsonRpcRequest {
            jsonrpc: "2.0",
            id: req_id,
            method,
            params,
        })
        .map_err(|e| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: e.to_string(),
        })?;

        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(&payload).await?;
            stdin.write_all(b"\n").await?;
            stdin.shutdown().await?;
        }

        let mut stdout = child.stdout.take().ok_or_else(|| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: "plugin stdout pipe unavailable".into(),
        })?;
        let mut stderr = child.stderr.take().ok_or_else(|| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: "plugin stderr pipe unavailable".into(),
        })?;

        let plugin_id = self.plugin_id.clone();
        let wait_fut = async {
            let mut out_buf = Vec::new();
            let mut err_buf = Vec::new();
            let max_plus_one = (MAX_PLUGIN_RESPONSE_BYTES as u64).saturating_add(1);
            let read_out = async {
                (&mut stdout)
                    .take(max_plus_one)
                    .read_to_end(&mut out_buf)
                    .await
            };
            let read_err = async {
                (&mut stderr)
                    .take(64 * 1024)
                    .read_to_end(&mut err_buf)
                    .await
            };
            let (r_out, r_err, status) = tokio::join!(read_out, read_err, child.wait());
            r_out?;
            r_err?;
            let status = status?;
            Ok::<_, PluginError>((status, out_buf, err_buf))
        };

        let (status, out_buf, err_buf) = match tokio::time::timeout(self.timeout, wait_fut).await {
            Ok(res) => res?,
            Err(_) => {
                let _ = child.kill().await;
                return Err(PluginError::Timeout {
                    plugin_id,
                    timeout_ms: self.timeout.as_millis() as u64,
                });
            }
        };

        if out_buf.len() > MAX_PLUGIN_RESPONSE_BYTES {
            return Err(PluginError::ResponseTooLarge {
                plugin_id: self.plugin_id.clone(),
                max_bytes: MAX_PLUGIN_RESPONSE_BYTES,
            });
        }
        if !status.success() {
            return Err(PluginError::ProcessFailed {
                plugin_id: self.plugin_id.clone(),
                code: status.code(),
                stderr: String::from_utf8_lossy(&err_buf).trim().to_string(),
            });
        }

        let rpc: JsonRpcResponse =
            serde_json::from_slice(&out_buf).map_err(|e| PluginError::Protocol {
                plugin_id: self.plugin_id.clone(),
                reason: format!("malformed JSON-RPC response: {e}"),
            })?;
        if rpc.jsonrpc != "2.0" || rpc.id != Some(req_id) {
            return Err(PluginError::Protocol {
                plugin_id: self.plugin_id.clone(),
                reason: format!(
                    "mismatched JSON-RPC envelope (jsonrpc={}, id={:?}, expected={req_id})",
                    rpc.jsonrpc, rpc.id
                ),
            });
        }
        if let Some(err) = rpc.error {
            return Err(PluginError::RpcError {
                plugin_id: self.plugin_id.clone(),
                code: err.code,
                message: err.message,
            });
        }
        let result_val = rpc.result.ok_or_else(|| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: "JSON-RPC response missing both result and error".into(),
        })?;
        serde_json::from_value(result_val).map_err(|e| PluginError::Protocol {
            plugin_id: self.plugin_id.clone(),
            reason: format!("failed decoding method `{method}` result: {e}"),
        })
    }
}

#[async_trait]
impl PrSensorPlugin for JsonRpcStdioPrPlugin {
    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        self.call("pr.poll", req).await
    }

    async fn retarget_base(&self, req: &PrRetargetBaseRequest) -> PluginResult<()> {
        let _: serde_json::Value = self.call("pr.retarget_base", req).await?;
        Ok(())
    }

    async fn merge_pr(&self, req: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        self.call("pr.merge", req).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn json_rpc_stdio_plugin_roundtrip_and_error_handling() {
        // Portable POSIX sh mock plugin speaking JSON-RPC 2.0 stdio!
        let script = r#"
read line
id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
case "$line" in
  *'"method":"pr.poll"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"events":[],"next_cursor_json":"{}","live_head_sha":"abc123","live_base_branch":"main","live_state":"approved","approved_and_green_for_head_and_base":true}}\n' "$id"
    ;;
  *'"method":"pr.retarget_base"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"ok":true}}\n' "$id"
    ;;
  *'"method":"pr.merge"'*)
    printf '{"jsonrpc":"2.0","id":%s,"result":{"merged":true,"already_merged_externally":false,"merge_commit_sha":"deadbeef"}}\n' "$id"
    ;;
  *)
    printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$id"
    ;;
esac
"#;
        let plugin = JsonRpcStdioPrPlugin::new("mock-pr", "sh", vec!["-c".into(), script.into()]);

        let poll = plugin
            .poll_pr(&PrPollRequest {
                change_id: "ch-1".into(),
                repo_id: "repo-1".into(),
                repo_path: "/tmp".into(),
                pr_number: 42,
                cursor_json: "{}".into(),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert_eq!(poll.live_head_sha.as_deref(), Some("abc123"));
        assert!(poll.approved_and_green_for_head_and_base);

        plugin
            .retarget_base(&PrRetargetBaseRequest {
                repo_path: "/tmp".into(),
                pr_number: 42,
                new_base_branch: "main".into(),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();

        let merged = plugin
            .merge_pr(&PrMergeRequest {
                repo_path: "/tmp".into(),
                pr_number: 42,
                merge_mode: MergeMode::Squash,
                expected_head_sha: "abc123".into(),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(merged.merged);
        assert_eq!(merged.merge_commit_sha.as_deref(), Some("deadbeef"));
    }
}
