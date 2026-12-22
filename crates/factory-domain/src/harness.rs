use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::gates::GateType;
use crate::ids::{MAX_SAFE_JS_INT, MuxKind, NodeId};
use crate::persona::ResolvedPersona;
use crate::workflow::StageVerdict;
use crate::workspace::RequirementWorkspace;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ModelSwitchKind {
    AutomaticFailover,
    ManualOverride,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MuxHandle {
    pub node_id: NodeId,
    pub mux_kind: MuxKind,
    pub session_id: String,
    pub window_id: String,
    pub block_id: String,
    pub session_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpawnSpec {
    pub session_label: String,
    pub window_label: String,
    pub block_label: String,
    pub cwd: String,
    pub command: Vec<String>,
    /// Strictly non-secret environment variables (Rex persists `--env` metadata).
    pub env: BTreeMap<String, String>,
    pub keep_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MuxClientInfo {
    pub id: String,
    pub label: Option<String>,
    pub platform: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[ts(export)]
pub enum FocusOutcome {
    Focused { client_id: String },
    ManualHint { reason: String, cli_command: String },
    AttachCommand { cli_command: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageLaunchConfig {
    pub stage_run_id: String,
    pub workspace: RequirementWorkspace,
    pub bundle_dir: String,
    pub stage_dir: String,
    pub session_id: String,
    pub persona: ResolvedPersona,
    pub initial_prompt: String,
    pub budget_cap_usd: Option<f64>,
    /// Defaults to `false` (`--no-approve`) for repo trust safety.
    #[serde(default)]
    pub trust_project_pi: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum HarnessEvent {
    SessionStarted {
        harness: String,
        session_id: String,
        model: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    AgentStarted {
        #[ts(type = "number")]
        ts_ms: i64,
    },
    TurnEnded {
        turn_index: u32,
        model: String,
        #[ts(type = "number")]
        input_tokens: u64,
        #[ts(type = "number")]
        output_tokens: u64,
        #[ts(type = "number")]
        cache_read_tokens: u64,
        cost_usd: Option<f64>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    ToolStarted {
        tool_name: String,
        call_id: String,
        summary: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    ToolEnded {
        tool_name: String,
        call_id: String,
        is_error: bool,
        #[ts(type = "number")]
        duration_ms: u64,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    ModelSwitched {
        from_model: String,
        to_model: String,
        switch_kind: ModelSwitchKind,
        reason: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    HumanPromptOpened {
        source: String,
        title: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    HumanPromptClosed {
        source: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    HumanTakeoverStarted {
        trigger: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    HumanTakeoverReleased {
        note: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    GateRequested {
        gate_id: String,
        gate_type: GateType,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    GateResolved {
        gate_id: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    ArtifactEmitted {
        name: String,
        rel_path: String,
        sha256: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    AgentSettled {
        aborted: bool,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    StageCompleted {
        verdict: StageVerdict,
        /// Optional explicit v2 transition key (e.g. "pass", "re_discover", "plan_broken", "conflict", "fail").
        /// When omitted (legacy v1 bridge), mapped deterministically from `verdict` (RFC-004 §4.1).
        #[serde(default)]
        transition: Option<String>,
        summary: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    SessionEnded {
        #[ts(type = "number")]
        ts_ms: i64,
    },
    Error {
        code: String,
        message: String,
        retryable: bool,
        #[ts(type = "number")]
        ts_ms: i64,
    },
}

impl HarnessEvent {
    /// Resolve the durable v2 transition key for a `StageCompleted` verdict + optional explicit key.
    /// Explicitly supplied blank keys (`Some("   ")`) are REJECTED rather than silently falling back (RFC-004 §4.1).
    pub fn resolve_stage_transition(
        verdict: StageVerdict,
        explicit: Option<&str>,
    ) -> Result<String, &'static str> {
        if let Some(raw) = explicit {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("explicit stage transition key must not be blank");
            }
            return Ok(trimmed.to_string());
        }
        Ok(match verdict {
            StageVerdict::Pass => "pass".to_string(),
            StageVerdict::BacktrackImplement => "backtrack_implement".to_string(),
            StageVerdict::BacktrackPlan => "backtrack_plan".to_string(),
            StageVerdict::NeedsHuman => "$needs_intervention".to_string(),
        })
    }

    pub fn ts_ms(&self) -> i64 {
        match self {
            Self::SessionStarted { ts_ms, .. }
            | Self::AgentStarted { ts_ms }
            | Self::TurnEnded { ts_ms, .. }
            | Self::ToolStarted { ts_ms, .. }
            | Self::ToolEnded { ts_ms, .. }
            | Self::ModelSwitched { ts_ms, .. }
            | Self::HumanPromptOpened { ts_ms, .. }
            | Self::HumanPromptClosed { ts_ms, .. }
            | Self::HumanTakeoverStarted { ts_ms, .. }
            | Self::HumanTakeoverReleased { ts_ms, .. }
            | Self::GateRequested { ts_ms, .. }
            | Self::GateResolved { ts_ms, .. }
            | Self::ArtifactEmitted { ts_ms, .. }
            | Self::AgentSettled { ts_ms, .. }
            | Self::StageCompleted { ts_ms, .. }
            | Self::SessionEnded { ts_ms }
            | Self::Error { ts_ms, .. } => *ts_ms,
        }
    }
}

/// Command appended to `<stage_dir>/inbox.jsonl` with monotonic `seq` and unique `cmd_id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessCommandEnvelope {
    #[ts(type = "number")]
    pub seq: u64,
    pub cmd_id: String,
    #[serde(flatten)]
    pub command: HarnessCommand,
}

impl HarnessCommandEnvelope {
    /// Returns true if `seq` is positive and fits losslessly in a JS/TS `number` (`<= 2^53 - 1`).
    pub fn has_valid_seq(&self) -> bool {
        self.seq >= 1 && self.seq <= MAX_SAFE_JS_INT
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum HarnessCommand {
    Steer {
        message: String,
    },
    FollowUp {
        message: String,
    },
    SetModel {
        provider: String,
        model_id: String,
        reason: String,
    },
    Abort {
        reason: String,
        /// `true` = permanent Run closure (the harness must stay closed and never send another
        /// automated prompt, surviving restarts). `false` = cancel the current turn only.
        #[serde(default)]
        close_run: bool,
    },
    ResumeTakeover {
        note: Option<String>,
    },
    Shutdown,
}

/// Extract all complete LF-terminated (`0x0A`) lines from a raw byte buffer,
/// returning `(lines_without_trailing_crlf, bytes_consumed)`.
///
/// Invariant (RFC-001): `last_event_offset` MUST advance strictly by `bytes_consumed`
/// so partial/torn trailing JSONL writes are never dropped or corrupted.
pub fn extract_complete_lf_lines(buf: &[u8]) -> (Vec<&[u8]>, usize) {
    let mut lines = Vec::new();
    let mut start = 0usize;

    for (idx, &byte) in buf.iter().enumerate() {
        if byte == b'\n' {
            let mut end = idx;
            if end > start && buf[end - 1] == b'\r' {
                end -= 1;
            }
            lines.push(&buf[start..end]);
            start = idx + 1;
        }
    }

    (lines, start)
}
