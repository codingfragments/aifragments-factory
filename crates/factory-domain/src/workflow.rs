use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::harness::MuxHandle;
use crate::ids::NodeId;
use crate::workspace::{PrSetEntry, RequirementWorkspace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RunStatus {
    Queued,
    Running,
    WaitingForHuman,
    PausedForTakeover,
    NeedsIntervention,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StageAttemptStatus {
    Queued,
    Running,
    WaitingForHuman,
    PausedForTakeover,
    NeedsIntervention,
    Succeeded,
    Failed,
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StageVerdict {
    Pass,
    BacktrackImplement,
    BacktrackPlan,
    NeedsHuman,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GateAfterMode {
    Interactive,
    PrSignoff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GateAfterSpec {
    pub mode: GateAfterMode,
    pub on_revise: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkflowStageSpec {
    pub id: String,
    pub persona: String,
    pub outputs: Vec<String>,
    pub checks: Vec<String>,
    pub max_retries: u32,
    pub next: Option<String>,
    pub on_fail: Option<String>,
    pub on_fail_implement: Option<String>,
    pub on_fail_plan: Option<String>,
    pub gate_after: Option<GateAfterSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkflowSpec {
    pub id: String,
    pub stages: Vec<WorkflowStageSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Run {
    pub id: String,
    pub requirement_id: String,
    pub workflow_id: String,
    pub workflow_yaml: String,
    pub status: RunStatus,
    pub current_stage: String,
    pub workspace: RequirementWorkspace,
    pub pr_set: Vec<PrSetEntry>,
    #[ts(type = "number")]
    pub created_at_ms: i64,
    #[ts(type = "number")]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageAttempt {
    pub id: String,
    pub run_id: String,
    pub stage_id: String,
    pub attempt_no: u32,
    pub parent_attempt_id: Option<String>,
    pub transition_reason: Option<String>,
    pub node_id: NodeId,
    pub persona_id: String,
    pub mux_handle: Option<MuxHandle>,
    #[ts(type = "number")]
    pub last_event_offset: u64,
    pub status: StageAttemptStatus,
    pub verdict: Option<StageVerdict>,
    #[ts(type = "number")]
    pub started_at_ms: i64,
    #[ts(type = "number | null")]
    pub ended_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArtifactRecord {
    pub id: String,
    pub attempt_id: String,
    pub name: String,
    pub sha256: String,
    pub rel_path: String,
    pub mime_type: String,
    #[ts(type = "number")]
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RunTelemetrySummary {
    pub run_id: String,
    #[ts(type = "number")]
    pub total_input_tokens: u64,
    #[ts(type = "number")]
    pub total_output_tokens: u64,
    #[ts(type = "number")]
    pub total_cache_read_tokens: u64,
    pub total_cost_usd: f64,
    pub model_failover_count: u32,
    pub retry_count: u32,
    #[ts(type = "number")]
    pub duration_ms: i64,
}
