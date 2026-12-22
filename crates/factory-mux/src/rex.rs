use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use factory_domain::{
    CaptureFormat, FocusOutcome, MuxClientInfo, MuxHandle, MuxKind, NodeId, SpawnSpec,
};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::{BlockStatus, MultiplexerAdapter, MuxError, MuxHealth, MuxResult};

/// Strict allowlist of non-secret environment variable keys permitted via Rex `--env`
/// (Rex persists `--env` metadata with terminal state; zero vendor-specific rules in core).
pub const ALLOWED_MUX_ENV_KEYS: &[&str] = &["FACTORY_STAGE_DIR"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[async_trait]
pub trait RexRunner: Send + Sync {
    async fn run(
        &self,
        binary: &str,
        args: &[String],
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> MuxResult<RunnerOutput>;
}

pub struct TokioRexRunner;

#[async_trait]
impl RexRunner for TokioRexRunner {
    async fn run(
        &self,
        binary: &str,
        args: &[String],
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> MuxResult<RunnerOutput> {
        let mut cmd = Command::new(binary);
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        let mut child = cmd.spawn()?;
        let stdin_owned = stdin.map(|b| b.to_vec());

        // Cover stdin delivery AND stdout/stderr draining inside ONE timeout.
        let interaction = async move {
            let mut stdin_handle = child.stdin.take();
            let write_fut = async move {
                if let (Some(bytes), Some(mut child_stdin)) = (stdin_owned, stdin_handle.take()) {
                    if let Err(err) = child_stdin.write_all(&bytes).await
                        && err.kind() != std::io::ErrorKind::BrokenPipe
                    {
                        return Err(err);
                    }
                    let _ = child_stdin.shutdown().await;
                }
                Ok::<(), std::io::Error>(())
            };
            let wait_fut = child.wait_with_output();
            let (write_res, wait_res) = tokio::join!(write_fut, wait_fut);
            let output = wait_res?;
            write_res?;
            Ok::<std::process::Output, std::io::Error>(output)
        };

        let out = tokio::time::timeout(timeout, interaction)
            .await
            .map_err(|_| MuxError::Timeout {
                command: format!("{binary} {}", redact_args_for_diagnostics(args)),
                timeout_ms: timeout.as_millis() as u64,
            })??;

        Ok(RunnerOutput {
            exit_code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

/// Redact `--env` values and everything after `--` in error diagnostics so values never leak.
pub fn redact_args_for_diagnostics(args: &[String]) -> String {
    let mut out = Vec::with_capacity(args.len());
    let mut after_env = false;
    let mut after_dashdash = false;
    for arg in args {
        if after_dashdash {
            out.push("<arg>".to_string());
            continue;
        }
        if arg == "--" {
            after_dashdash = true;
            out.push("--".to_string());
            continue;
        }
        if after_env {
            after_env = false;
            if let Some((k, _)) = arg.split_once('=') {
                out.push(format!("{k}=<redacted>"));
            } else {
                out.push("<redacted>".to_string());
            }
            continue;
        }
        if arg == "--env" {
            after_env = true;
            out.push(arg.clone());
            continue;
        }
        if let Some(rest) = arg.strip_prefix("--env=") {
            if let Some((k, _)) = rest.split_once('=') {
                out.push(format!("--env={k}=<redacted>"));
            } else {
                out.push("--env=<redacted>".to_string());
            }
            continue;
        }
        out.push(arg.clone());
    }
    out.join(" ")
}

/// Primary `MultiplexerAdapter` backed by the `rex` CLI (local or `-S ssh://HOST`).
pub struct RexAdapter {
    node_id: NodeId,
    binary: String,
    server: Option<String>,
    timeout: Duration,
    runner: Arc<dyn RexRunner>,
}

impl RexAdapter {
    pub fn local() -> Self {
        Self::new(NodeId::local(), None, Arc::new(TokioRexRunner))
    }

    pub fn new(node_id: NodeId, server: Option<String>, runner: Arc<dyn RexRunner>) -> Self {
        Self {
            node_id,
            binary: "rex".to_string(),
            server,
            timeout: Duration::from_secs(10),
            runner,
        }
    }

    pub fn with_binary(mut self, binary: impl Into<String>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn base_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(server) = &self.server {
            args.push("-S".to_string());
            args.push(server.clone());
        }
        args.push("--timeout".to_string());
        args.push(format!("{}s", self.timeout.as_secs().max(1)));
        args
    }

    async fn exec_rex(
        &self,
        sub_args: Vec<String>,
        stdin: Option<&[u8]>,
    ) -> MuxResult<RunnerOutput> {
        let mut args = self.base_args();
        args.extend(sub_args);
        self.runner
            .run(&self.binary, &args, stdin, self.timeout)
            .await
    }

    async fn exec_rex_ok(&self, sub_args: Vec<String>, stdin: Option<&[u8]>) -> MuxResult<String> {
        let cmd_desc = format!("{} {}", self.binary, redact_args_for_diagnostics(&sub_args));
        let out = self.exec_rex(sub_args, stdin).await?;
        if out.exit_code != 0 {
            return Err(MuxError::CommandFailed {
                command: cmd_desc,
                exit_code: out.exit_code,
                stderr: out.stderr.trim().to_string(),
            });
        }
        Ok(out.stdout)
    }

    fn manual_focus_command(&self, handle: &MuxHandle) -> String {
        if let Some(server) = &self.server {
            format!(
                "rex -S {server} focus -s {} {}",
                handle.session_id, handle.block_id
            )
        } else {
            format!("rex focus -s {} {}", handle.session_id, handle.block_id)
        }
    }
}

/// Strictly allow only explicitly permitted non-secret env keys via Rex `--env`.
pub fn validate_non_secret_env(env: &BTreeMap<String, String>) -> MuxResult<()> {
    for key in env.keys() {
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || key.as_bytes()[0].is_ascii_digit()
        {
            return Err(MuxError::InvalidEnvKey { key: key.clone() });
        }
        if !ALLOWED_MUX_ENV_KEYS.contains(&key.as_str()) {
            return Err(MuxError::ForbiddenSecretEnv { key: key.clone() });
        }
    }
    Ok(())
}

// ---- Rex JSON response shapes (verified against Rex 1.0.2) ----

#[derive(Debug, Deserialize)]
struct RexWhoami {
    rex_version: Option<String>,
    endpoint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RexSessionList {
    #[serde(default)]
    sessions: Vec<RexSessionSummary>,
}

#[derive(Debug, Deserialize)]
struct RexSessionSummary {
    session_id: String,
    #[serde(default)]
    label: String,
}

#[derive(Debug, Deserialize)]
struct RexNewSession {
    session_id: String,
}

#[derive(Debug, Deserialize)]
struct RexWindowNew {
    window_id: String,
    #[serde(default)]
    block_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RexBlockProcess {
    last_exit: Option<RexExitInfo>,
}

#[derive(Debug, Deserialize)]
struct RexExitInfo {
    exit_code: i32,
}

#[derive(Debug, Deserialize)]
struct RexClientList {
    #[serde(default)]
    clients: Vec<RexClientEntry>,
}

#[derive(Debug, Deserialize)]
struct RexClientEntry {
    client_id: String,
    #[serde(default)]
    connection_state: String,
    info: Option<RexClientInfo>,
}

#[derive(Debug, Deserialize)]
struct RexClientInfo {
    kind: Option<String>,
    platform: Option<String>,
    label: Option<String>,
}

fn stderr_indicates_not_found(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    let rex_target_missing = (lower.contains("block target")
        || lower.contains("session target")
        || lower.contains("window target"))
        && lower.contains("not found");
    rex_target_missing
        || lower.contains("no such block")
        || lower.contains("no such session")
        || lower.contains("unknown block")
        || lower.contains("unknown session")
}

fn stderr_indicates_session_not_found(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    (lower.contains("session target") && lower.contains("not found"))
        || lower.contains("no such session")
        || lower.contains("unknown session")
}

#[async_trait]
impl MultiplexerAdapter for RexAdapter {
    fn kind(&self) -> MuxKind {
        MuxKind::Rex
    }

    async fn check_available(&self) -> MuxResult<MuxHealth> {
        match self
            .exec_rex(vec!["whoami".into(), "--json".into()], None)
            .await
        {
            Ok(out) if out.exit_code == 0 => {
                let parsed: RexWhoami =
                    serde_json::from_str(&out.stdout).map_err(|e| MuxError::InvalidJson {
                        command: "rex whoami --json".into(),
                        message: e.to_string(),
                    })?;
                Ok(MuxHealth {
                    kind: MuxKind::Rex,
                    available: true,
                    version: parsed.rex_version,
                    message: parsed.endpoint,
                })
            }
            Ok(out) => Ok(MuxHealth {
                kind: MuxKind::Rex,
                available: false,
                version: None,
                message: Some(out.stderr.trim().to_string()),
            }),
            Err(MuxError::Io(err)) => Ok(MuxHealth {
                kind: MuxKind::Rex,
                available: false,
                version: None,
                message: Some(err.to_string()),
            }),
            Err(err) => Err(err),
        }
    }

    async fn ensure_session(&self, label: &str, cwd: &str) -> MuxResult<String> {
        let ls_stdout = self
            .exec_rex_ok(vec!["ls".into(), "--json".into()], None)
            .await?;
        let ls: RexSessionList =
            serde_json::from_str(&ls_stdout).map_err(|e| MuxError::InvalidJson {
                command: "rex ls --json".into(),
                message: e.to_string(),
            })?;

        if let Some(existing) = ls.sessions.into_iter().find(|s| s.label == label) {
            return Ok(existing.session_id);
        }

        let new_stdout = self
            .exec_rex_ok(
                vec![
                    "new".into(),
                    label.to_string(),
                    "-c".into(),
                    cwd.to_string(),
                    "--json".into(),
                ],
                None,
            )
            .await?;
        let created: RexNewSession =
            serde_json::from_str(&new_stdout).map_err(|e| MuxError::InvalidJson {
                command: "rex new --json".into(),
                message: e.to_string(),
            })?;
        Ok(created.session_id)
    }

    async fn spawn_block(&self, session_id: &str, spec: SpawnSpec) -> MuxResult<MuxHandle> {
        if spec.command.is_empty() {
            return Err(MuxError::EmptyCommand);
        }
        validate_non_secret_env(&spec.env)?;

        let mut args = vec![
            "window".into(),
            "new".into(),
            spec.window_label.clone(),
            "-s".into(),
            session_id.to_string(),
            "-c".into(),
            spec.cwd.clone(),
            "--focus=false".into(),
            "--json".into(),
        ];
        if spec.keep_open {
            args.push("--keep-open".into());
        }
        for (k, v) in &spec.env {
            args.push("--env".into());
            args.push(format!("{k}={v}"));
        }
        args.push("--".into());
        args.extend(spec.command.iter().cloned());

        let stdout = self.exec_rex_ok(args, None).await?;
        let created: RexWindowNew =
            serde_json::from_str(&stdout).map_err(|e| MuxError::InvalidJson {
                command: "rex window new --json".into(),
                message: e.to_string(),
            })?;
        let block_id =
            created
                .block_ids
                .into_iter()
                .next()
                .ok_or_else(|| MuxError::InvalidJson {
                    command: "rex window new --json".into(),
                    message: "missing block_ids[0] in rex window new output".into(),
                })?;

        Ok(MuxHandle {
            node_id: self.node_id.clone(),
            mux_kind: MuxKind::Rex,
            session_id: session_id.to_string(),
            window_id: created.window_id,
            block_id,
            session_label: spec.session_label,
        })
    }

    /// Inspect live vs. retained-exited vs. missing block status using Rex 1.0.2's
    /// `rex block call process -b <BLOCK> -s <SESSION>` method.
    ///
    /// - `last_exit: null` -> `BlockStatus::Running`
    /// - `last_exit: { exit_code }` -> `BlockStatus::Exited { exit_code: Some(exit_code) }`
    /// - Confirmed `not found` stderr -> `BlockStatus::Missing`
    /// - Server/connectivity failures -> propagated as `Err(MuxError::CommandFailed)`
    async fn block_status(&self, handle: &MuxHandle) -> MuxResult<BlockStatus> {
        let sub_args = vec![
            "block".into(),
            "call".into(),
            "process".into(),
            "-s".into(),
            handle.session_id.clone(),
            "-b".into(),
            handle.block_id.clone(),
        ];
        let out = self.exec_rex(sub_args, None).await?;

        if out.exit_code != 0 {
            if stderr_indicates_not_found(&out.stderr) {
                return Ok(BlockStatus::Missing);
            }
            return Err(MuxError::CommandFailed {
                command: "rex block call process".into(),
                exit_code: out.exit_code,
                stderr: out.stderr.trim().to_string(),
            });
        }

        let proc_info: RexBlockProcess =
            serde_json::from_str(&out.stdout).map_err(|e| MuxError::InvalidJson {
                command: "rex block call process".into(),
                message: e.to_string(),
            })?;
        match proc_info.last_exit {
            Some(exit) => Ok(BlockStatus::Exited {
                exit_code: Some(exit.exit_code),
            }),
            None => Ok(BlockStatus::Running),
        }
    }

    async fn capture(
        &self,
        handle: &MuxHandle,
        format: CaptureFormat,
        trim: bool,
    ) -> MuxResult<String> {
        let fmt = match format {
            CaptureFormat::Text => "text",
            CaptureFormat::Vt => "vt",
            CaptureFormat::Html => "html",
        };
        let mut args = vec![
            "capture".into(),
            "-s".into(),
            handle.session_id.clone(),
            "-b".into(),
            handle.block_id.clone(),
            format!("--format={fmt}"),
        ];
        if trim {
            args.push("--trim".into());
        }
        self.exec_rex_ok(args, None).await
    }

    async fn send_input(&self, handle: &MuxHandle, text: &str, submit: bool) -> MuxResult<()> {
        let mut args = vec![
            "send".into(),
            "-s".into(),
            handle.session_id.clone(),
            "-b".into(),
            handle.block_id.clone(),
        ];
        if submit {
            args.push("--submit".into());
        }
        self.exec_rex_ok(args, Some(text.as_bytes())).await?;
        Ok(())
    }

    async fn send_key(&self, handle: &MuxHandle, key: &str) -> MuxResult<()> {
        self.exec_rex_ok(
            vec![
                "send-key".into(),
                "-s".into(),
                handle.session_id.clone(),
                "-b".into(),
                handle.block_id.clone(),
                key.to_string(),
            ],
            None,
        )
        .await?;
        Ok(())
    }

    async fn kill_block(&self, handle: &MuxHandle) -> MuxResult<()> {
        self.exec_rex_ok(
            vec![
                "block".into(),
                "close".into(),
                "-s".into(),
                handle.session_id.clone(),
                handle.block_id.clone(),
            ],
            None,
        )
        .await?;
        Ok(())
    }

    async fn kill_session(&self, session_id: &str) -> MuxResult<()> {
        let out = self
            .exec_rex(vec!["kill".into(), session_id.to_string()], None)
            .await?;
        if out.exit_code == 0 || stderr_indicates_session_not_found(&out.stderr) {
            return Ok(());
        }
        Err(MuxError::CommandFailed {
            command: format!("rex kill {session_id}"),
            exit_code: out.exit_code,
            stderr: out.stderr,
        })
    }

    async fn list_clients(&self) -> MuxResult<Vec<MuxClientInfo>> {
        let stdout = self
            .exec_rex_ok(vec!["client".into(), "ls".into(), "--json".into()], None)
            .await?;
        let parsed: RexClientList =
            serde_json::from_str(&stdout).map_err(|e| MuxError::InvalidJson {
                command: "rex client ls --json".into(),
                message: e.to_string(),
            })?;
        let apps = parsed
            .clients
            .into_iter()
            .filter(|c| {
                c.connection_state == "connected"
                    && c.info.as_ref().and_then(|i| i.kind.as_deref()) == Some("app")
            })
            .map(|c| {
                let info = c.info;
                MuxClientInfo {
                    id: c.client_id,
                    label: info.as_ref().and_then(|i| i.label.clone()),
                    platform: info.as_ref().and_then(|i| i.platform.clone()),
                }
            })
            .collect();
        Ok(apps)
    }

    async fn focus_client(
        &self,
        client_id: Option<&str>,
        handle: &MuxHandle,
    ) -> MuxResult<FocusOutcome> {
        let target_client = match client_id {
            Some(explicit) => explicit.to_string(),
            None => {
                let clients = self.list_clients().await?;
                match clients.as_slice() {
                    [only] => only.id.clone(),
                    [] => {
                        return Ok(FocusOutcome::ManualHint {
                            reason: "No connected Rex app client found.".into(),
                            cli_command: self.manual_focus_command(handle),
                        });
                    }
                    many => {
                        let names: Vec<String> = many
                            .iter()
                            .map(|c| c.label.clone().unwrap_or_else(|| c.id.clone()))
                            .collect();
                        return Ok(FocusOutcome::ManualHint {
                            reason: format!(
                                "Multiple Rex clients connected ({}); specify a target client.",
                                names.join(", ")
                            ),
                            cli_command: self.manual_focus_command(handle),
                        });
                    }
                }
            }
        };

        let select_out = self
            .exec_rex(
                vec![
                    "-C".into(),
                    target_client.clone(),
                    "do".into(),
                    "session.select".into(),
                    format!("session_id={}", handle.session_id),
                    format!("window_id={}", handle.window_id),
                ],
                None,
            )
            .await?;

        if select_out.exit_code != 0 {
            let msg = select_out.stderr.trim();
            return Ok(FocusOutcome::ManualHint {
                reason: if msg.is_empty() {
                    "Rex client refused session.select (check Remote Control setting in Rex.app)."
                        .into()
                } else {
                    msg.to_string()
                },
                cli_command: self.manual_focus_command(handle),
            });
        }

        // Verify the final block focus succeeded; never falsely report Focused on failure (P1-7).
        match self
            .exec_rex(
                vec![
                    "focus".into(),
                    "-s".into(),
                    handle.session_id.clone(),
                    handle.block_id.clone(),
                ],
                None,
            )
            .await
        {
            Ok(focus_out) if focus_out.exit_code == 0 => Ok(FocusOutcome::Focused {
                client_id: target_client,
            }),
            Ok(focus_out) => {
                let msg = focus_out.stderr.trim();
                Ok(FocusOutcome::ManualHint {
                    reason: if msg.is_empty() {
                        format!(
                            "Rex selected session but failed to focus block (exit {}).",
                            focus_out.exit_code
                        )
                    } else {
                        msg.to_string()
                    },
                    cli_command: self.manual_focus_command(handle),
                })
            }
            Err(err) => Ok(FocusOutcome::ManualHint {
                reason: format!("Rex selected session but block focus failed: {err}"),
                cli_command: self.manual_focus_command(handle),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    #[derive(Debug)]
    struct RecordedCall {
        args: Vec<String>,
        stdin: Option<Vec<u8>>,
    }

    struct MockRunner {
        responses: Mutex<VecDeque<RunnerOutput>>,
        calls: Mutex<Vec<RecordedCall>>,
    }

    impl MockRunner {
        fn with_responses(resps: Vec<RunnerOutput>) -> Arc<Self> {
            Arc::new(Self {
                responses: Mutex::new(VecDeque::from(resps)),
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl RexRunner for MockRunner {
        async fn run(
            &self,
            _binary: &str,
            args: &[String],
            stdin: Option<&[u8]>,
            _timeout: Duration,
        ) -> MuxResult<RunnerOutput> {
            self.calls.lock().unwrap().push(RecordedCall {
                args: args.to_vec(),
                stdin: stdin.map(|b| b.to_vec()),
            });
            let next = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected mock call");
            Ok(next)
        }
    }

    fn ok_out(stdout: &str) -> RunnerOutput {
        RunnerOutput {
            exit_code: 0,
            stdout: stdout.to_string(),
            stderr: String::new(),
        }
    }

    #[test]
    fn allowlist_env_guard_blocks_all_unapproved_vars_and_redacts_diagnostics() {
        let mut safe = BTreeMap::new();
        safe.insert("FACTORY_STAGE_DIR".into(), "/work/stages/s1".into());
        assert!(validate_non_secret_env(&safe).is_ok());

        for disallowed in [
            "CUSTOM_CREDENTIAL_FILE",
            "DATABASE_URL",
            "API_KEY",
            "SOME_RANDOM_VAR",
        ] {
            let mut m = BTreeMap::new();
            m.insert(disallowed.into(), "val".into());
            assert!(
                matches!(
                    validate_non_secret_env(&m),
                    Err(MuxError::ForbiddenSecretEnv { .. })
                ),
                "expected {disallowed} to be rejected by strict allowlist"
            );
        }

        let redacted = redact_args_for_diagnostics(&[
            "window".into(),
            "new".into(),
            "--env".into(),
            "FACTORY_STAGE_DIR=/secret/path".into(),
            "--".into(),
            "pi".into(),
            "--api-key".into(),
            "supersecret".into(),
        ]);
        assert!(!redacted.contains("/secret/path"));
        assert!(!redacted.contains("supersecret"));
        assert!(redacted.contains("FACTORY_STAGE_DIR=<redacted>"));
    }

    #[tokio::test]
    async fn block_status_distinguishes_running_exited_missing_and_connectivity_errors() {
        let runner = MockRunner::with_responses(vec![
            // Verified Rex 1.0.2 running fixture
            ok_out(r#"{"last_exit":null,"child":{"pid":66908,"name":"pi"},"home":"/tmp"}"#),
            // Verified Rex 1.0.2 --keep-open exited fixture
            ok_out(r#"{"last_exit":{"exit_code":7,"error":"exit status 7"},"home":"/tmp"}"#),
            // Verified Rex 1.0.2 missing block fixture
            RunnerOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: r#"Error: block target "block:3" not found"#.into(),
            },
            // Connectivity / SSH failure MUST NOT be misclassified as Missing
            RunnerOutput {
                exit_code: 255,
                stdout: String::new(),
                stderr: "ssh: connect to host devbox port 22: Connection timed out".into(),
            },
            // Generic "not found" (e.g. missing remote binary) MUST NOT be misclassified as Missing block
            RunnerOutput {
                exit_code: 127,
                stdout: String::new(),
                stderr: "sh: rex: command not found".into(),
            },
        ]);
        let adapter = RexAdapter::new(NodeId::local(), None, runner);
        let handle = MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: "session:1".into(),
            window_id: "window:2".into(),
            block_id: "block:3".into(),
            session_label: "s".into(),
        };

        assert_eq!(
            adapter.block_status(&handle).await.unwrap(),
            BlockStatus::Running
        );
        assert_eq!(
            adapter.block_status(&handle).await.unwrap(),
            BlockStatus::Exited { exit_code: Some(7) }
        );
        assert_eq!(
            adapter.block_status(&handle).await.unwrap(),
            BlockStatus::Missing
        );
        assert!(matches!(
            adapter.block_status(&handle).await,
            Err(MuxError::CommandFailed { exit_code: 255, .. })
        ));
        assert!(matches!(
            adapter.block_status(&handle).await,
            Err(MuxError::CommandFailed { exit_code: 127, .. })
        ));
    }

    #[tokio::test]
    async fn focus_client_returns_manual_hint_when_block_focus_fails_after_session_select() {
        let client_ls_json = r#"{
            "clients": [
                {
                    "client_id": "client:mac-1",
                    "connection_state": "connected",
                    "info": { "kind": "app", "platform": "macos", "label": "macbook" }
                }
            ]
        }"#;
        let runner = MockRunner::with_responses(vec![
            ok_out(client_ls_json),
            ok_out(""), // session.select succeeds
            RunnerOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: "Error: block target \"block:3\" not found".into(),
            },
        ]);
        let adapter = RexAdapter::new(NodeId::local(), None, runner);
        let handle = MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: "session:1".into(),
            window_id: "window:2".into(),
            block_id: "block:3".into(),
            session_label: "s".into(),
        };

        let outcome = adapter.focus_client(None, &handle).await.unwrap();
        assert!(matches!(outcome, FocusOutcome::ManualHint { .. }));
    }

    #[tokio::test]
    async fn spawn_block_uses_focus_false_and_parses_ids() {
        let runner = MockRunner::with_responses(vec![
            ok_out(r#"{"sessions":[]}"#),
            ok_out(r#"{"session_id":"session:01"}"#),
            ok_out(r#"{"window_id":"window:02","block_ids":["block:03"]}"#),
        ]);
        let adapter = RexAdapter::new(NodeId::local(), None, runner.clone());

        let sid = adapter.ensure_session("proj-req-1", "/work").await.unwrap();
        assert_eq!(sid, "session:01");

        let mut env = BTreeMap::new();
        env.insert("FACTORY_STAGE_DIR".into(), "/work/stages/s1".into());
        let handle = adapter
            .spawn_block(
                &sid,
                SpawnSpec {
                    session_label: "proj-req-1".into(),
                    window_label: "02-plan".into(),
                    block_label: "pi".into(),
                    cwd: "/work".into(),
                    command: vec!["pi".into(), "--no-approve".into()],
                    env,
                    keep_open: true,
                },
            )
            .await
            .unwrap();

        assert_eq!(handle.session_id, "session:01");
        assert_eq!(handle.window_id, "window:02");
        assert_eq!(handle.block_id, "block:03");

        let calls = runner.calls.lock().unwrap();
        assert!(calls[2].args.contains(&"--focus=false".to_string()));
        assert!(calls[2].args.contains(&"--keep-open".to_string()));
        assert!(
            calls[2]
                .args
                .contains(&"FACTORY_STAGE_DIR=/work/stages/s1".to_string())
        );
    }

    #[tokio::test]
    async fn tokio_runner_honors_timeout_with_unread_large_stdin() {
        let runner = TokioRexRunner;
        let big = vec![b'z'; 256 * 1024];
        let err = runner
            .run(
                "sleep",
                &["5".into()],
                Some(&big),
                Duration::from_millis(120),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, MuxError::Timeout { .. }));
    }

    #[tokio::test]
    async fn send_input_pipes_via_stdin_and_kill_block_uses_block_close() {
        let runner = MockRunner::with_responses(vec![ok_out(""), ok_out("")]);
        let adapter = RexAdapter::new(NodeId::local(), None, runner.clone());
        let handle = MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: "session:1".into(),
            window_id: "window:2".into(),
            block_id: "block:3".into(),
            session_label: "s".into(),
        };

        adapter
            .send_input(&handle, "--weird-flag", true)
            .await
            .unwrap();
        adapter.kill_block(&handle).await.unwrap();

        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls[0].stdin.as_deref(), Some(b"--weird-flag".as_slice()));
        assert!(calls[0].args.contains(&"--submit".to_string()));
        assert!(calls[1].args.contains(&"close".to_string()));
    }

    #[tokio::test]
    async fn kill_session_treats_explicit_session_not_found_as_absent_but_propagates_other_errors()
    {
        let runner = MockRunner::with_responses(vec![
            RunnerOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: "error: session target `sess-gone` not found".into(),
            },
            RunnerOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: "error: block target `blk-1` not found".into(),
            },
            RunnerOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: "error: failed to connect to rex daemon".into(),
            },
        ]);
        let adapter = RexAdapter::new(NodeId::local(), None, runner);

        adapter.kill_session("sess-gone").await.unwrap();
        assert!(adapter.kill_session("sess-block-only").await.is_err());
        assert!(adapter.kill_session("sess-conn-err").await.is_err());
    }
}
