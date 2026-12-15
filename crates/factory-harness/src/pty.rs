use std::collections::BTreeMap;
use std::path::Path;

use async_trait::async_trait;
use factory_domain::{
    HarnessCommand, HarnessCommandEnvelope, HarnessTier, MuxHandle, SpawnSpec, StageLaunchConfig,
};
use factory_mux::MultiplexerAdapter;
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

    /// Detect whether captured PTY scrollback contains the stage completion sentinel.
    pub fn screen_contains_sentinel(&self, screen_text: &str) -> bool {
        screen_text
            .lines()
            .any(|line| line.trim() == self.completion_sentinel)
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
        let combined = format!(
            "{}\n\n{}\n\nWhen finished, print `{}` on its own line.\n",
            cfg.persona.system_instructions, memory_slice_markdown, self.completion_sentinel
        );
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
    use factory_domain::{MuxKind, NodeId};
    use factory_mux::RexAdapter;
    use factory_transport::LocalTransport;
    use std::sync::Arc;

    struct NoopRunner;

    #[async_trait]
    impl factory_mux::RexRunner for NoopRunner {
        async fn run(
            &self,
            _binary: &str,
            _args: &[String],
            _stdin: Option<&[u8]>,
            _timeout: std::time::Duration,
        ) -> factory_mux::MuxResult<factory_mux::rex::RunnerOutput> {
            Ok(factory_mux::rex::RunnerOutput {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    #[tokio::test]
    async fn pty_fallback_detects_sentinel_and_routes_commands() {
        let adapter = GenericPtyHarnessAdapter::new("codex", vec!["--quiet".into()]);
        assert!(adapter.screen_contains_sentinel("done\n  __FACTORY_STAGE_DONE__  \n"));
        assert!(!adapter.screen_contains_sentinel("still working __FACTORY_STAGE_DONE__"));

        let transport = LocalTransport::local();
        let mux = RexAdapter::new(NodeId::local(), None, Arc::new(NoopRunner));
        let handle = MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: "s1".into(),
            window_id: "w1".into(),
            block_id: "b1".into(),
            session_label: "lbl".into(),
        };

        let steer = HarnessCommandEnvelope {
            seq: 1,
            cmd_id: "c1".into(),
            command: HarnessCommand::Steer {
                message: "check clippy".into(),
            },
        };
        adapter
            .send_command(&transport, &mux, &handle, Path::new("/tmp"), &steer)
            .await
            .unwrap();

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
    }
}
