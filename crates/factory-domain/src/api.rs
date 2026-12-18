use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::gates::GateType;
use crate::harness::{HarnessEvent, MuxHandle};
use crate::memory::{
    FeedbackKind, FeedbackStatus, MemoryAwarenessEvent, MemoryDoc, MemoryProposalStatus,
};
use crate::persona::ResolvedPersona;
use crate::workflow::{ArtifactRecord, WorkflowSpecV2};
use crate::workspace::{NodeHealth, Project, Repository, RequirementWorkspace};

/// Normalized SSE event pushed over `GET /api/events`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "event_type", rename_all = "snake_case")]
#[ts(export)]
pub enum DaemonSseEvent {
    HarnessEvent {
        run_id: String,
        attempt_id: String,
        event: HarnessEvent,
    },
    GatePending {
        run_id: String,
        attempt_id: String,
        gate_id: String,
        gate_type: GateType,
    },
    GateResolved {
        run_id: String,
        gate_id: String,
    },
    StateUpdated {
        reason: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HealthResponse {
    pub ok: bool,
    pub version: String,
    pub demo_mode: bool,
    pub local_node: NodeHealth,
    /// Active initialized local config directory served by this daemon, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub config_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LaunchStageRequest {
    #[serde(default)]
    pub project_name: Option<String>,
    pub repo_path: String,
    pub title: String,
    pub prompt: String,
    #[serde(default)]
    pub stage_id: Option<String>,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub trust_project_pi: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LaunchStageResponse {
    pub run_id: String,
    pub attempt_id: String,
    pub mux_handle: MuxHandle,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SteerMode {
    #[default]
    Steer,
    FollowUp,
    Abort,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SteerStageRequest {
    #[serde(default)]
    pub mode: SteerMode,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HandbackRequest {
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FocusRexRequest {
    #[serde(default)]
    pub client_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CommandAck {
    pub ok: bool,
    #[ts(type = "number")]
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ResolveGateRequest {
    pub response: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ResolveGateResponse {
    pub ok: bool,
    pub gate_id: String,
    pub delivered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateFeedbackRequest {
    pub kind: FeedbackKind,
    pub title: String,
    #[serde(default)]
    pub notes: String,
    pub route: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub stage_id: Option<String>,
    #[serde(default)]
    pub screenshot_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateFeedbackStatusRequest {
    pub status: FeedbackStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateFeedbackStatusResponse {
    pub ok: bool,
    pub id: String,
}

// ---- M1a Factory Loop Contracts ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateRepositoryInput {
    pub slug: String,
    pub local_path: String,
    pub default_branch: String,
    #[serde(default)]
    pub arch_role: String,
    #[serde(default)]
    pub in_repo_memory_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateProjectRequest {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub memory_root: Option<String>,
    #[serde(default)]
    pub trust_project_pi: bool,
    #[serde(default)]
    pub strict_arch_blocking: bool,
    pub repositories: Vec<CreateRepositoryInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateProjectResponse {
    pub project: Project,
    pub repositories: Vec<Repository>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StartRequirementRequest {
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub target_repo_ids: Vec<String>,
    #[serde(default)]
    pub workflow_yaml: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StartRequirementResponse {
    pub requirement_id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub bundle_hash: String,
    pub workspace: RequirementWorkspace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArtifactContentResponse {
    pub artifact: ArtifactRecord,
    pub content: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryProposalDecisionResponse {
    pub ok: bool,
    pub proposal_id: String,
    pub status: MemoryProposalStatus,
    pub updated_doc: Option<MemoryDoc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemorySearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemorySearchResponse {
    pub query: String,
    pub results: Vec<MemoryDoc>,
}

// ---- RFC-004 Workflow Catalog & Awareness Feed Contracts ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkflowCatalogResponse {
    pub workflows: Vec<WorkflowSpecV2>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryAwarenessActionResponse {
    pub ok: bool,
    pub event: MemoryAwarenessEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PersonaActionResponse {
    pub ok: bool,
    pub persona: ResolvedPersona,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeletePersonaResponse {
    pub ok: bool,
    pub id: String,
}
