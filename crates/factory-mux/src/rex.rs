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
        if let Some(bytes) = stdin
            && let Some(mut child_stdin) = child.stdin.take()
        {
            child_stdin.write_all(bytes).await?;
            child_stdin.shutdown().await?;
        }

        let out = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| MuxError::Timeout {
                command: format!("{binary} {}", args.join(" ")),
                timeout_ms: timeout.as_millis() as u64,
            })??;

        Ok(RunnerOutput {
            exit_code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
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
        let cmd_desc = format!("{} {}", self.binary, sub_args.join(" "));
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

/// Reject environment variable keys that could leak credentials into Rex's persisted `--env` metadata.
pub fn validate_non_secret_env(env: &BTreeMap<String, String>) -> MuxResult<()> {
    const FORBIDDEN_SUBSTRINGS: &[&str] = &[
        "KEY",
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "AUTH",
        "COOKIE",
        "PRIVATE",
    ];
    const FORBIDDEN_PREFIXES: &[&str] = &[
        "OPENAI_",
        "ANTHROPIC_",
        "GOOGLE_API",
        "GEMINI_",
        "ELEVENLABS_",
        "DD_",
        "DATADOG_",
        "AWS_",
        "GH_",
        "GITHUB_",
    ];

    for key in env.keys() {
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || key.as_bytes()[0].is_ascii_digit()
        {
            return Err(MuxError::InvalidEnvKey { key: key.clone() });
        }
        let upper = key.to_ascii_uppercase();
        if FORBIDDEN_SUBSTRINGS.iter().any(|pat| upper.contains(pat))
            || FORBIDDEN_PREFIXES.iter().any(|pfx| upper.starts_with(pfx))
        {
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
struct RexBlockInspect {
    block: Option<RexBlockInfo>,
}

#[derive(Debug, Deserialize)]
struct RexBlockInfo {
    block_id: String,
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

    async fn block_status(&self, handle: &MuxHandle) -> MuxResult<BlockStatus> {
        let out = self
            .exec_rex(
                vec![
                    "block".into(),
                    "inspect".into(),
                    handle.block_id.clone(),
                    "-s".into(),
                    handle.session_id.clone(),
                    "--json".into(),
                ],
                None,
            )
            .await?;

        if out.exit_code != 0 {
            return Ok(BlockStatus::Missing);
        }
        let inspected: RexBlockInspect =
            serde_json::from_str(&out.stdout).map_err(|e| MuxError::InvalidJson {
                command: "rex block inspect --json".into(),
                message: e.to_string(),
            })?;
        match inspected.block {
            Some(b) if b.block_id == handle.block_id => Ok(BlockStatus::Running),
            _ => Ok(BlockStatus::Missing),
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
        // Pipe text via stdin so leading dashes or shell metacharacters never break parsing.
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
        self.exec_rex_ok(vec!["kill".into(), session_id.to_string()], None)
            .await?;
        Ok(())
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

        // Switch client app to the session & window, then focus the exact block.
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

        let _ = self
            .exec_rex(
                vec![
                    "focus".into(),
                    "-s".into(),
                    handle.session_id.clone(),
                    handle.block_id.clone(),
                ],
                None,
            )
            .await;

        Ok(FocusOutcome::Focused {
            client_id: target_client,
        })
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
    fn secret_env_guard_blocks_credentials_and_allows_non_secret_paths() {
        let mut safe = BTreeMap::new();
        safe.insert("FACTORY_STAGE_DIR".into(), "/work/stages/s1".into());
        assert!(validate_non_secret_env(&safe).is_ok());

        for bad_key in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "DD_API_KEY",
            "MY_SECRET",
            "GITHUB_TOKEN",
            "DB_PASSWORD",
        ] {
            let mut m = BTreeMap::new();
            m.insert(bad_key.into(), "val".into());
            assert!(
                matches!(
                    validate_non_secret_env(&m),
                    Err(MuxError::ForbiddenSecretEnv { .. })
                ),
                "expected {bad_key} to be rejected"
            );
        }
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
    async fn focus_client_filters_app_clients_and_degrades_gracefully_on_refusal() {
        let client_ls_json = r#"{
            "clients": [
                {
                    "client_id": "client:bg-peer",
                    "connection_state": "connected"
                },
                {
                    "client_id": "client:mac-1",
                    "connection_state": "connected",
                    "info": { "kind": "app", "platform": "macos", "label": "macbook" }
                }
            ]
        }"#;
        let runner = MockRunner::with_responses(vec![
            ok_out(client_ls_json),
            RunnerOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: "Remote Control is disabled in Rex.app".into(),
            },
        ]);
        let adapter = RexAdapter::new(
            NodeId::from("devbox"),
            Some("ssh://devbox".into()),
            runner.clone(),
        );
        let handle = MuxHandle {
            node_id: NodeId::from("devbox"),
            mux_kind: MuxKind::Rex,
            session_id: "session:1".into(),
            window_id: "window:2".into(),
            block_id: "block:3".into(),
            session_label: "s".into(),
        };

        let outcome = adapter.focus_client(None, &handle).await.unwrap();
        match outcome {
            FocusOutcome::ManualHint {
                reason,
                cli_command,
            } => {
                assert!(reason.contains("Remote Control"));
                assert_eq!(
                    cli_command,
                    "rex -S ssh://devbox focus -s session:1 block:3"
                );
            }
            other => panic!("expected ManualHint, got {other:?}"),
        }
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
    async fn ensure_session_reuses_existing_and_focus_client_succeeds() {
        let runner = MockRunner::with_responses(vec![
            ok_out(r#"{"sessions":[{"session_id":"session:existing","label":"proj-req-1"}]}"#),
            ok_out(
                r#"{"clients":[{"client_id":"client:mac","connection_state":"connected","info":{"kind":"app","platform":"macos","label":"macbook"}}]}"#,
            ),
            ok_out(""),
            ok_out(""),
            ok_out(r#"{"block":{"block_id":"block:3"}}"#),
            RunnerOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: "not found".into(),
            },
        ]);
        let adapter = RexAdapter::new(NodeId::local(), None, runner.clone());

        let sid = adapter.ensure_session("proj-req-1", "/work").await.unwrap();
        assert_eq!(sid, "session:existing");

        let handle = MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: sid,
            window_id: "window:2".into(),
            block_id: "block:3".into(),
            session_label: "proj-req-1".into(),
        };

        let outcome = adapter.focus_client(None, &handle).await.unwrap();
        assert_eq!(
            outcome,
            FocusOutcome::Focused {
                client_id: "client:mac".into()
            }
        );

        assert_eq!(
            adapter.block_status(&handle).await.unwrap(),
            BlockStatus::Running
        );
        assert_eq!(
            adapter.block_status(&handle).await.unwrap(),
            BlockStatus::Missing
        );
    }
}
