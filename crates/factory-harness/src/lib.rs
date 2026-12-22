pub mod catalog;
pub mod error;
pub mod pi;
pub mod pty;

use std::path::Path;

use async_trait::async_trait;
use factory_domain::{
    HarnessCommandEnvelope, HarnessEvent, HarnessTier, MuxHandle, SpawnSpec, StageLaunchConfig,
    extract_complete_lf_lines,
};
use factory_mux::MultiplexerAdapter;
use factory_transport::NodeTransport;

pub use catalog::{
    expand_tilde_path, read_pi_model_catalog, resolve_host_pi_agent_dir, resolve_profile_agent_dir,
    resolve_profile_root_dir,
};
pub use error::{HarnessError, HarnessResult};
pub use pi::{FallbackRateSpec, PI_BRIDGE_SOURCE, PiHarnessAdapter};
pub use pty::GenericPtyHarnessAdapter;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedLaunch {
    pub agent_dir: String,
    pub session_dir: String,
    pub system_prompt_file: String,
    pub mcp_enabled: bool,
    pub bridge_extension_path: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecodedEventBatch {
    pub events: Vec<HarnessEvent>,
    pub consumed_bytes: usize,
    pub malformed_lines: Vec<String>,
}

/// Two-tier coding-agent harness seam (RFC-002).
///
/// - Tier 1 (`PiHarnessAdapter`): Always-Interactive Pi inside Rex + `factory-bridge.ts`
/// - Tier 2 (`GenericPtyHarnessAdapter`): Multiplexer PTY capture/send fallback
#[async_trait]
pub trait HarnessAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn tier(&self) -> HarnessTier;

    async fn prepare_env(
        &self,
        transport: &dyn NodeTransport,
        cfg: &StageLaunchConfig,
        memory_slice_markdown: &str,
    ) -> HarnessResult<PreparedLaunch>;

    fn build_spawn_spec(
        &self,
        cfg: &StageLaunchConfig,
        prepared: &PreparedLaunch,
        session_label: &str,
        window_label: &str,
    ) -> HarnessResult<SpawnSpec>;

    async fn send_command(
        &self,
        transport: &dyn NodeTransport,
        mux: &dyn MultiplexerAdapter,
        handle: &MuxHandle,
        stage_dir: &Path,
        envelope: &HarnessCommandEnvelope,
    ) -> HarnessResult<()>;

    fn decode_events(&self, raw_bytes: &[u8]) -> DecodedEventBatch {
        decode_lf_harness_events(raw_bytes)
    }
}

/// Strictly decode complete LF-terminated JSONL lines into `HarnessEvent`s.
/// Partial trailing lines are NOT consumed; malformed complete lines are reported
/// in `malformed_lines` so a single corrupt record never stalls event tailing.
pub fn decode_lf_harness_events(raw_bytes: &[u8]) -> DecodedEventBatch {
    let (lines, consumed_bytes) = extract_complete_lf_lines(raw_bytes);
    let mut events = Vec::new();
    let mut malformed_lines = Vec::new();

    for line in lines {
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        match serde_json::from_slice::<HarnessEvent>(line) {
            Ok(evt) => events.push(evt),
            Err(_) => malformed_lines.push(String::from_utf8_lossy(line).into_owned()),
        }
    }

    DecodedEventBatch {
        events,
        consumed_bytes,
        malformed_lines,
    }
}

/// Ensure a relative resource name (skill/extension) cannot escape its bundle directory.
pub(crate) fn validate_safe_rel_path(rel: &str) -> HarnessResult<()> {
    if rel.trim().is_empty() || rel.starts_with('/') || rel.starts_with('\\') {
        return Err(HarnessError::InvalidResourcePath(rel.to_string()));
    }
    for seg in rel.split(['/', '\\']) {
        if seg == ".." || seg == "." || seg.is_empty() {
            return Err(HarnessError::InvalidResourcePath(rel.to_string()));
        }
    }
    Ok(())
}
