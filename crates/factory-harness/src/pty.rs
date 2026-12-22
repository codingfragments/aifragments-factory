use std::collections::BTreeMap;
use std::path::Path;

use async_trait::async_trait;
use factory_domain::{
    CaptureFormat, HarnessCommand, HarnessCommandEnvelope, HarnessEvent, HarnessTier, MuxHandle,
    SpawnSpec, StageLaunchConfig, StageVerdict,
};
use factory_mux::{BlockStatus, MultiplexerAdapter};
use factory_transport::NodeTransport;

use crate::{HarnessAdapter, HarnessError, HarnessResult, PreparedLaunch};

/// Tier-2 `HarnessAdapter` fallback driving any interactive CLI agent via
/// `MultiplexerAdapter::send_input` / `send_key` / `capture` (RFC-002).
pub struct GenericPtyHarnessAdapter {
    binary: String,
    base_args: Vec<String>,
    completion_sentinel: String,
}

impl GenericPtyHarnessAdapter {
    pub fn new(binary: impl Into<String>, base_args: Vec<String>) -> Self {
        Self {
            binary: binary.into(),
            base_args,
            completion_sentinel: "__FACTORY_STAGE_DONE__".to_string(),
        }
    }

    pub fn completion_sentinel(&self) -> &str {
        &self.completion_sentinel
    }

    /// Detect whether captured PTY scrollback contains the stage completion sentinel on its own line.
    pub fn screen_contains_sentinel(&self, screen_text: &str) -> bool {
        screen_text
            .lines()
            .any(|line| line.trim() == self.completion_sentinel)
    }

    /// Format the complete PTY task prompt (Persona + Memory + Initial Task + Completion Sentinel).
    pub fn format_prompt(&self, cfg: &StageLaunchConfig, memory_slice_markdown: &str) -> String {
        let mut out = String::new();
        out.push_str("# Persona\n");
        out.push_str(&cfg.persona.system_instructions);
        out.push_str("\n\n");
        if !memory_slice_markdown.trim().is_empty() {
            out.push_str("# Memory\n");
            out.push_str(memory_slice_markdown);
            out.push_str("\n\n");
        }
        out.push_str("# Task\n");
        out.push_str(&cfg.initial_prompt);
        out.push_str("\n\nWhen finished, print `");
        out.push_str(&self.completion_sentinel);
        out.push_str("` on its own line.\n");
        out
    }

    /// Deliver the prepared task prompt into the live PTY after `spawn_block`.
    pub async fn dispatch_initial_prompt(
        &self,
        mux: &dyn MultiplexerAdapter,
        handle: &MuxHandle,
        cfg: &StageLaunchConfig,
        memory_slice_markdown: &str,
    ) -> HarnessResult<()> {
        let prompt = self.format_prompt(cfg, memory_slice_markdown);
        mux.send_input(handle, &prompt, true).await?;
        Ok(())
    }

    /// Observe PTY scrollback and block lifecycle to emit normalized coarse `HarnessEvent`s.
    pub async fn poll_status_events(
        &self,
        mux: &dyn MultiplexerAdapter,
        handle: &MuxHandle,
        ts_ms: i64,
    ) -> HarnessResult<Vec<HarnessEvent>> {
        let status = mux.block_status(handle).await?;
        let mut events = Vec::new();
        match status {
            BlockStatus::Running => {
                let text = mux.capture(handle, CaptureFormat::Text, true).await?;
                if self.screen_contains_sentinel(&text) {
                    events.push(HarnessEvent::StageCompleted {
                        verdict: StageVerdict::Pass,
                        transition: None,
                        summary: "PTY completion sentinel detected".into(),
                        ts_ms,
                    });
                }
            }
            BlockStatus::Exited { exit_code } => {
                let text = mux
                    .capture(handle, CaptureFormat::Text, true)
                    .await
                    .unwrap_or_default();
                if self.screen_contains_sentinel(&text) || exit_code == Some(0) {
                    events.push(HarnessEvent::StageCompleted {
                        verdict: StageVerdict::Pass,
                        transition: None,
                        summary: format!("PTY process exited cleanly (code={exit_code:?})"),
                        ts_ms,
                    });
                } else {
                    events.push(HarnessEvent::Error {
                        code: "pty_process_exited".into(),
                        message: format!("PTY process exited unexpectedly (code={exit_code:?})"),
                        retryable: false,
                        ts_ms,
                    });
                }
            }
            BlockStatus::Missing => {
                events.push(HarnessEvent::Error {
                    code: "pty_block_missing".into(),
                    message: "Multiplexer block disappeared before stage completion".into(),
                    retryable: false,
                    ts_ms,
                });
            }
        }
        Ok(events)
    }
}

#[async_trait]
impl HarnessAdapter for GenericPtyHarnessAdapter {
    fn id(&self) -> &'static str {
        "generic-pty"
    }

    fn tier(&self) -> HarnessTier {
        HarnessTier::PtyFallback
    }

    async fn prepare_env(
        &self,
        transport: &dyn NodeTransport,
        cfg: &StageLaunchConfig,
        memory_slice_markdown: &str,
    ) -> HarnessResult<PreparedLaunch> {
        cfg.workspace.validate()?;
        let stage_dir = Path::new(&cfg.stage_dir);
        transport.ensure_dir(stage_dir).await?;
        let prompt_path = stage_dir.join("pty-prompt.md");
        let combined = self.format_prompt(cfg, memory_slice_markdown);
        transport
            .write_file_atomic(&prompt_path, combined.as_bytes())
            .await?;

        Ok(PreparedLaunch {
            agent_dir: cfg.stage_dir.clone(),
            session_dir: cfg.stage_dir.clone(),
            system_prompt_file: prompt_path.to_string_lossy().into_owned(),
            mcp_enabled: false,
            bridge_extension_path: String::new(),
        })
    }

    fn build_spawn_spec(
        &self,
        cfg: &StageLaunchConfig,
        _prepared: &PreparedLaunch,
        session_label: &str,
        window_label: &str,
    ) -> HarnessResult<SpawnSpec> {
        cfg.workspace.validate()?;
        let mut command = vec![self.binary.clone()];
        command.extend(self.base_args.iter().cloned());
        Ok(SpawnSpec {
            session_label: session_label.to_string(),
            window_label: window_label.to_string(),
            block_label: format!("pty-{}", cfg.persona.id),
            cwd: cfg.workspace.active_cwd.clone(),
            command,
            env: BTreeMap::new(),
            keep_open: true,
        })
    }

    async fn send_command(
        &self,
        _transport: &dyn NodeTransport,
        mux: &dyn MultiplexerAdapter,
        handle: &MuxHandle,
        _stage_dir: &Path,
        envelope: &HarnessCommandEnvelope,
    ) -> HarnessResult<()> {
        if !envelope.has_valid_seq() {
            return Err(HarnessError::InvalidCommandSeq { seq: envelope.seq });
        }
        match &envelope.command {
            HarnessCommand::Steer { message } | HarnessCommand::FollowUp { message } => {
                mux.send_input(handle, message, true).await?;
                Ok(())
            }
            HarnessCommand::Abort { .. } => {
                mux.send_key(handle, "ctrl+c").await?;
                Ok(())
            }
            HarnessCommand::Shutdown => {
                mux.kill_block(handle).await?;
                Ok(())
            }
            HarnessCommand::SetModel { .. } => Err(HarnessError::UnsupportedInPtyMode("set_model")),
            HarnessCommand::ResumeTakeover { .. } => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use factory_domain::*;
    use factory_mux::RexAdapter;
    use factory_mux::rex::RunnerOutput;
    use factory_transport::LocalTransport;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    struct SeqRunner {
        outputs: Mutex<VecDeque<RunnerOutput>>,
        sent_stdins: Mutex<Vec<String>>,
    }

    impl SeqRunner {
        fn new(outputs: Vec<RunnerOutput>) -> Arc<Self> {
            Arc::new(Self {
                outputs: Mutex::new(VecDeque::from(outputs)),
                sent_stdins: Mutex::new(Vec::new()),
            })
        }
    }

    #[async_trait]
    impl factory_mux::RexRunner for SeqRunner {
        async fn run(
            &self,
            _binary: &str,
            _args: &[String],
            stdin: Option<&[u8]>,
            _timeout: std::time::Duration,
        ) -> factory_mux::MuxResult<RunnerOutput> {
            if let Some(bytes) = stdin {
                self.sent_stdins
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(bytes).into_owned());
            }
            Ok(self
                .outputs
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(RunnerOutput {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                }))
        }
    }

    #[tokio::test]
    async fn pty_fallback_includes_initial_prompt_dispatches_and_polls_lifecycle_events() {
        let tmp = std::env::temp_dir().join(format!("aifragments-pty-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let adapter = GenericPtyHarnessAdapter::new("codex", vec!["--quiet".into()]);
        let ws = RequirementWorkspace::new(
            tmp.join("w").to_string_lossy(),
            vec![RepoWorktree {
                repo_id: "r1".into(),
                slug: "repo".into(),
                path: tmp.join("w/repos/repo").to_string_lossy().into(),
                branch: "factory/t".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap();
        let cfg = StageLaunchConfig {
            stage_run_id: "st-pty-1".into(),
            workspace: ws,
            bundle_dir: tmp.join("bundle").to_string_lossy().into(),
            stage_dir: tmp.join("stage").to_string_lossy().into(),
            session_id: "sess-pty".into(),
            persona: ResolvedPersona {
                id: "impl".into(),
                name: "Impl".into(),
                role: "Code".into(),
                system_instructions: "Follow rules.".into(),
                models: vec![],
                max_transient_errors_before_failover: 1,
                stage_budget_cap_usd: None,
                skills: vec![],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
                default_harness_id: DEFAULT_HARNESS_ID.into(),
                harness_priority: vec![],
                harness_model_overrides: Default::default(),
            },
            initial_prompt: "Implement the retry backoff helper.".into(),
            budget_cap_usd: None,
            trust_project_pi: false,
            harness_profile: None,
        };

        let transport = LocalTransport::local();
        let prepared = adapter
            .prepare_env(&transport, &cfg, "Layer 0 memory")
            .await
            .unwrap();
        let prompt_file = std::fs::read_to_string(&prepared.system_prompt_file).unwrap();
        assert!(prompt_file.contains("Implement the retry backoff helper."));
        assert!(prompt_file.contains("__FACTORY_STAGE_DONE__"));

        let runner = SeqRunner::new(vec![
            // dispatch_initial_prompt -> send_input
            RunnerOutput {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            },
            // poll_status_events #1: running + sentinel on screen
            RunnerOutput {
                exit_code: 0,
                stdout: r#"{"last_exit":null}"#.into(),
                stderr: String::new(),
            },
            RunnerOutput {
                exit_code: 0,
                stdout: "All tests pass\n__FACTORY_STAGE_DONE__\n".into(),
                stderr: String::new(),
            },
            // poll_status_events #2: crashed exit_code=2 without sentinel
            RunnerOutput {
                exit_code: 0,
                stdout: r#"{"last_exit":{"exit_code":2}}"#.into(),
                stderr: String::new(),
            },
            RunnerOutput {
                exit_code: 0,
                stdout: "panic: boom\n".into(),
                stderr: String::new(),
            },
        ]);
        let mux = RexAdapter::new(NodeId::local(), None, runner.clone());
        let handle = MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: "s1".into(),
            window_id: "w1".into(),
            block_id: "b1".into(),
            session_label: "lbl".into(),
        };

        adapter
            .dispatch_initial_prompt(&mux, &handle, &cfg, "Layer 0 memory")
            .await
            .unwrap();
        assert!(
            runner.sent_stdins.lock().unwrap()[0].contains("Implement the retry backoff helper.")
        );

        let evts1 = adapter
            .poll_status_events(&mux, &handle, 100)
            .await
            .unwrap();
        assert!(matches!(
            evts1.as_slice(),
            [HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                ..
            }]
        ));

        let evts2 = adapter
            .poll_status_events(&mux, &handle, 200)
            .await
            .unwrap();
        assert!(matches!(
            evts2.as_slice(),
            [HarnessEvent::Error {
                code,
                retryable: false,
                ..
            }] if code == "pty_process_exited"
        ));

        let unsupported = HarnessCommandEnvelope {
            seq: 2,
            cmd_id: "c2".into(),
            command: HarnessCommand::SetModel {
                provider: "openai".into(),
                model_id: "gpt-6.3-astra".into(),
                reason: "override".into(),
            },
        };
        assert!(matches!(
            adapter
                .send_command(&transport, &mux, &handle, Path::new("/tmp"), &unsupported)
                .await,
            Err(HarnessError::UnsupportedInPtyMode("set_model"))
        ));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
