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
struct PrRetargetBaseResponse {
    ok: bool,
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

/// Out-of-process JSON-RPC 2.0 stdio plugin client with a unified deadline covering
/// stdin delivery, concurrent stdout/stderr draining, immediate overflow kill, and exit wait (P1 #10).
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

        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;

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
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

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
  *"api repos/:owner/:repo/pulls/102/comments"*)
    printf '[{"id":9001,"user":{"login":"bob"},"body":"Fix null check","path":"src/app.ts","line":17,"created_at":"2026-01-01T00:00:00Z"}]\n'
    ;;
  *"api repos/:owner/:repo/pulls/"*"/comments"*)
    printf '[]\n'
    ;;
  *"pr edit 102 --base main"*)
    exit 0
    ;;
  *"pr merge 103"*)
    exit 0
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

        // P0 #5: MERGED PR with approved + SUCCESS checks reports approved_and_green_for_head_and_base = true!
        let p101 = gh_plugin
            .poll_pr(&PrPollRequest {
                change_id: "ch-1".into(),
                repo_id: "r1".into(),
                repo_path: tmp.to_string_lossy().into_owned(),
                pr_number: 101,
                cursor_json: "{}".into(),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(p101.approved_and_green_for_head_and_base);
        assert!(
            p101.events
                .iter()
                .any(|e| matches!(e, ExternalEvent::PrMerged { merged_into_branch, .. } if merged_into_branch == "main"))
        );
        assert!(!p101.next_cursor_json.contains("\"prev\""));

        // P1 #11: CANCELLED check is NOT green + inline review comment includes real `path` & `line`!
        let p102 = gh_plugin
            .poll_pr(&PrPollRequest {
                change_id: "ch-2".into(),
                repo_id: "r1".into(),
                repo_path: tmp.to_string_lossy().into_owned(),
                pr_number: 102,
                cursor_json: p101.next_cursor_json.clone(),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(
            !p102.approved_and_green_for_head_and_base,
            "CANCELLED check MUST NOT be classified as green"
        );
        assert!(p102.events.iter().any(|e| matches!(
            e,
            ExternalEvent::PrReviewComment { path: Some(p), line: Some(17), .. } if p == "src/app.ts"
        )));
        assert!(p102.next_cursor_json.len() < 200);

        // P1 #12: Queued/unconfirmed merge (still OPEN after `gh pr merge`) reports merged=false, pending=true!
        let m103 = gh_plugin
            .merge_pr(&PrMergeRequest {
                repo_path: tmp.to_string_lossy().into_owned(),
                pr_number: 103,
                merge_mode: MergeMode::Squash,
                expected_head_sha: "sha103".into(),
                config: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(!m103.merged);
        assert!(m103.pending);

        let _ = fs::remove_dir_all(&tmp);
    }
}
