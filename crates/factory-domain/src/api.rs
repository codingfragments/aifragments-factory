use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::gates::GateType;
use crate::harness::{
    HarnessAgentDirMode, HarnessCatalogSnapshot, HarnessEvent, HarnessFallbackRule, HarnessKind,
    HarnessProfile, HarnessTypeConfig, MuxHandle,
};
use crate::ids::{HarnessTier, NodeId};
use crate::memory::{
    FeedbackItem, FeedbackKind, FeedbackStatus, MemoryAwarenessEvent, MemoryDoc, MemoryLayer,
    MemoryProposalStatus,
};
use crate::persona::ResolvedPersona;
use crate::plan::{ChangePrState, ChangeRepoPr, ChangeStatus};
use crate::workflow::{
    ArtifactRecord, DeliveryConfig, DeliveryMode, MergeMode, RepositoryDeliveryMode, Run,
    RunStatus, WorkflowParamValue, WorkflowSpecV2,
};
use crate::workspace::{
    EffectiveNodePaths, ExternalRequirementRef, Node, NodeGroup, NodeHealth, Project,
    RepoApprovalPolicy, Repository, Requirement, RequirementPriority, RequirementStatus,
    RequirementWorkKind, RequirementWorkspace, RunComment,
};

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
    /// Live harness panes this command could not reach (surfaced, never silently dropped).
    #[serde(default)]
    pub dispatch_failures: Vec<String>,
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
    #[serde(default)]
    pub git_url: Option<String>,
    #[serde(default)]
    pub rel_path: Option<String>,
    #[serde(default)]
    pub local_path: String,
    pub default_branch: String,
    #[serde(default)]
    pub arch_role: String,
    #[serde(default)]
    pub in_repo_memory_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delivery_mode: Option<RepositoryDeliveryMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pr_plugin_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateProjectRequest {
    pub slug: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub memory_root: Option<String>,
    #[serde(default)]
    pub memory_templates: Vec<String>,
    #[serde(default)]
    pub trust_project_pi: bool,
    #[serde(default)]
    pub strict_arch_blocking: bool,
    #[serde(default)]
    pub default_harness_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pr_plugin_id: Option<String>,
    pub repositories: Vec<CreateRepositoryInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MemoryApplySource {
    /// Link the pack, or copy all its documents unless doc_id is supplied.
    ProjectTemplate {
        template_slug: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        doc_id: Option<String>,
    },
    ProjectDoc {
        doc_id: String,
        /// Destination pack, required for Link (promotion) only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        template_slug: Option<String>,
        #[serde(default)]
        delete_source: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum MemoryApplyMode {
    Link,
    Copy,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum MemoryApplyConflictPolicy {
    #[default]
    Skip,
    Overwrite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApplyMemoryToProjectsRequest {
    pub source: MemoryApplySource,
    pub mode: MemoryApplyMode,
    /// Complete desired roster for template Link; additive targets otherwise.
    pub project_ids: Vec<String>,
    #[serde(default)]
    pub conflict_policy: MemoryApplyConflictPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLinkChange {
    Linked,
    Unlinked,
    Unchanged,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApplyMemoryProjectOutcome {
    pub project_id: String,
    pub project_slug: String,
    pub link_change: Option<MemoryLinkChange>,
    pub copied_paths: Vec<String>,
    pub skipped_in_sync_paths: Vec<String>,
    pub skipped_conflict_paths: Vec<String>,
    pub overwritten_paths: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApplyMemoryToProjectsResponse {
    pub ok: bool,
    pub effective_template_slug: Option<String>,
    pub promoted_doc: Option<MemoryDoc>,
    pub outcomes: Vec<ApplyMemoryProjectOutcome>,
    pub source_deleted: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateProjectResponse {
    pub project: Project,
    pub repositories: Vec<Repository>,
}

/// Response for `DELETE /api/projects/{id}` (Track 1A / `fb-047ebbda`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeleteProjectResponse {
    pub ok: bool,
    pub project_id: String,
    pub deleted_repositories: u32,
    pub deleted_requirements: u32,
    pub deleted_runs: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StartRequirementRequest {
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub target_repo_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_kind: Option<RequirementWorkKind>,
    #[serde(default)]
    pub workflow_yaml: Option<String>,
    /// Optional explicit workflow playbook ID (`feature-sdlc-v2`, `default-sdlc-v1`, etc.).
    /// Distinguishes an explicit legacy `default-sdlc-v1` selection from omitting the workflow
    /// (which inherits the Project's configured `workflow_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_id: Option<String>,
    /// Optional named workflow preset applied ahead of `workflow_params` (Track 2B / `fb-0960371b`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_preset: Option<String>,
    /// Optional explicit Workflow v2 parameter overrides (merged over workflow defaults -> project defaults -> preset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_params: Option<BTreeMap<String, WorkflowParamValue>>,
    /// Optional per-Run harness override (defaults to Project default -> Factory Global Default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub harness_id: Option<String>,
    /// Optional explicit worker Node ID to pin this Run onto (mutually exclusive with `node_group_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub node_id: Option<String>,
    /// Optional NodeGroup ID from which to select and pin one compatible concrete Node for this Run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub node_group_id: Option<String>,
    /// Optional predecessor Run ID when creating a follow-up / Resubmit Run (PR 3 / #28).
    /// Must reference an existing Run in the same Project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_run_id: Option<String>,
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

// ---- RFC-006 Phase 1: Pure Queued Intake Backlog, Integration API & Feedback Promotion ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateRequirementRequest {
    /// Target Project ID or slug.
    pub project_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Optional target repository IDs or slugs; may be left empty while `Queued` and confirmed at Run start.
    #[serde(default)]
    pub target_repo_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_kind: Option<RequirementWorkKind>,
    #[serde(default)]
    pub priority: RequirementPriority,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub preferred_workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preferred_workflow_params: Option<BTreeMap<String, WorkflowParamValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preferred_harness_id: Option<String>,
    #[serde(default)]
    pub external_ref: Option<ExternalRequirementRef>,
    #[serde(default)]
    pub external_metadata_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateRequirementResponse {
    pub requirement: Requirement,
    pub deduped: bool,
    pub updated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportRequirementsRequest {
    pub items: Vec<CreateRequirementRequest>,
    /// Allow updating title/description/labels even if a matching external_ref is already non-Queued (default: false).
    #[serde(default)]
    pub force_update_non_queued: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportRequirementsResponse {
    pub created: usize,
    pub updated: usize,
    pub skipped: usize,
    pub items: Vec<CreateRequirementResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ListRequirementsResponse {
    pub requirements: Vec<Requirement>,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PatchRequirementRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target_repo_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_kind: Option<RequirementWorkKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub priority: Option<RequirementPriority>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub labels: Option<Vec<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    #[ts(optional)]
    pub preferred_workflow_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preferred_workflow_params: Option<BTreeMap<String, WorkflowParamValue>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    #[ts(optional)]
    pub preferred_harness_id: Option<Option<String>>,
    /// Set `Some(true)` to transition a `Queued` Requirement to `Archived`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub archive: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CreateRunCommentRequest {
    /// Comment body (1..=8192 characters, trimmed).
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stage_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub attempt_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ListRunCommentsResponse {
    pub comments: Vec<RunComment>,
}

/// Body for `POST /api/runs/{run_id}/archive` (PR 3 / #28).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArchiveRunRequest {
    /// When `false` (default), archives a terminal Run from the Board DONE column.
    /// When `true`, restores an archived Run back onto the Board DONE column.
    #[serde(default)]
    pub unarchive: bool,
}

/// Response for `POST /api/runs/{run_id}/archive` (PR 3 / #28).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArchiveRunResponse {
    pub ok: bool,
    pub run: Run,
}

/// Response for `DELETE /api/runs/{run_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeleteRunResponse {
    pub ok: bool,
    pub run_id: String,
}

/// Response for `POST /api/requirements/{id}/unarchive`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UnarchiveRequirementResponse {
    pub ok: bool,
    pub requirement: Requirement,
}

/// Body for `POST /api/runs/{run_id}/abort` and `POST /api/requirements/{id}/archive`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloseRunRequest {
    #[serde(default)]
    pub reason: Option<String>,
}

/// Result of archiving a Requirement (and, when still live, cancelling its Run).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CloseRunResponse {
    pub ok: bool,
    #[serde(default)]
    pub run_id: Option<String>,
    pub requirement_id: String,
    pub requirement_status: RequirementStatus,
    /// Pending gates cancelled by this call.
    #[ts(type = "number")]
    pub cancelled_gates: i64,
    /// Non-terminal stage attempts aborted by this call.
    #[ts(type = "number")]
    pub aborted_attempts: i64,
    /// True when the Run was transitioned to `cancelled` by this call.
    pub run_cancelled: bool,
    /// Live harness panes whose `Abort` dispatch failed (surfaced, never silently dropped).
    #[serde(default)]
    pub dispatch_failures: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StartQueuedRequirementRequest {
    #[serde(default)]
    pub target_repo_ids: Option<Vec<String>>,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub workflow_yaml: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_params: Option<BTreeMap<String, WorkflowParamValue>>,
    #[serde(default)]
    pub delivery_override: Option<DeliveryConfig>,
    #[serde(default)]
    pub skip_enqueue: bool,
    /// Optional per-Run harness override (overrides requirement preferred_harness_id / project / global default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub harness_id: Option<String>,
    /// Optional explicit worker Node ID to pin this Run onto (mutually exclusive with `node_group_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub node_id: Option<String>,
    /// Optional NodeGroup ID from which to select and pin one compatible concrete Node for this Run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub node_group_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PromoteFeedbackRequest {
    /// Target Project ID or slug (defaults to feedback item's `project_id` if omitted).
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub target_repo_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_kind: Option<RequirementWorkKind>,
    #[serde(default)]
    pub priority: RequirementPriority,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub preferred_workflow_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PromoteFeedbackResponse {
    pub ok: bool,
    pub feedback: FeedbackItem,
    pub requirement: Requirement,
    pub deduped: bool,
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

/// Request payload for `POST /api/memory/docs` — create or update a manual Factory Memory note
/// (or Memory-Injected Skill) directly in the operator's Git-backed `memory_root` and SQLite FTS5.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpsertMemoryDocRequest {
    /// Optional existing indexed `MemoryDoc.id` when editing an existing document in place
    /// (ensures exact canonical `memory_root` matching across custom roots & legacy repo layouts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub doc_id: Option<String>,
    /// Durable memory layer (`global` | `project` | `repository` | `workflow_type` | `persona`).
    pub layer: MemoryLayer,
    /// Canonical scope identifier: `"global"`, `project.id`/`project.slug`, `repo.id`/`repo.slug`,
    /// `workflow_family`, or `persona.id`.
    pub scope_id: String,
    /// Relative filename/subpath inside the scope (e.g. `invariants.md`, `skills/api-rules/SKILL.md`)
    /// OR canonical project-qualified path (e.g. `projects/todo/invariants.md`).
    pub rel_path: String,
    /// Full Markdown/YAML document body (non-empty, <= 256 KiB).
    pub content: String,
    /// Optional owning project ID/slug used to select a custom `memory_root` (when disambiguating
    /// a `repository` slug shared across projects or writing global/workflow/persona docs into a
    /// project's custom `memory_root`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    /// When `false` (create), fails with 409 Conflict if the file already exists; when `true`
    /// (edit), overwrites atomically in place.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryDocActionResponse {
    pub ok: bool,
    pub doc: MemoryDoc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeleteMemoryDocResponse {
    pub ok: bool,
    pub deleted_id: String,
    pub rel_path: String,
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

// ---- RFC-006 Phase 4/5 Vendor-Neutral External Tracker Sync Contracts ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export)]
pub struct PreviewProjectTrackerRequest {
    pub tracker_link: Option<crate::ProjectTrackerLink>,
    pub reset_cursor: bool,
}

impl Default for PreviewProjectTrackerRequest {
    fn default() -> Self {
        Self {
            tracker_link: None,
            reset_cursor: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SyncTrackerRequest {
    /// Target Project ID or slug.
    pub project_id: String,
    /// Omit to use the project's saved tracker link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub plugin_id: Option<String>,
    /// Plugin-specific opaque filter/config JSON (e.g., `repo`, `labels`, `milestone`, `assignee`, `state`).
    #[serde(default)]
    pub config: serde_json::Value,
    /// Optional explicit cap on issues fetched per sync poll.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Optional default target repo IDs/slugs applied to imported Requirements lacking plugin-supplied targets.
    #[serde(default)]
    pub target_repo_ids: Vec<String>,
    /// Optional default preferred workflow ID applied to imported Requirements.
    #[serde(default)]
    pub preferred_workflow_id: Option<String>,
    /// When true, fetches & previews issues without mutating SQLite or advancing the sync cursor.
    #[serde(default)]
    pub dry_run: bool,
    /// When true, ignores stored incremental sync cursor and performs a fresh bounded poll.
    #[serde(default)]
    pub reset_cursor: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SyncTrackerResponse {
    pub ok: bool,
    pub plugin_id: String,
    pub dry_run: bool,
    pub fetched: usize,
    pub created: usize,
    pub updated: usize,
    pub skipped: usize,
    pub next_cursor_json: String,
    pub items: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CommentTrackerPrLinkRequest {
    /// Safe credential-free HTTPS PR URL to link back on the external tracker issue.
    pub pr_url: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub change_slug: Option<String>,
    #[serde(default)]
    pub pr_number: Option<u32>,
    #[serde(default)]
    pub repo_slug: Option<String>,
    /// Optional plugin-specific config override (e.g., `repo_path` for local CLI execution).
    #[serde(default)]
    pub config: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CommentTrackerPrLinkResponse {
    pub ok: bool,
    pub plugin_id: String,
    pub commented: bool,
    pub already_linked: bool,
    #[serde(default)]
    pub comment_url: Option<String>,
}

// ---- Multi-Harness Profile & Model Catalog Contracts ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessProfileActionResponse {
    pub ok: bool,
    pub harness: HarnessProfile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeleteHarnessProfileResponse {
    pub ok: bool,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportHarnessProfileRequest {
    /// Complete HarnessProfile YAML (or JSON) document.
    pub yaml: String,
    /// When true, replaces an existing non-builtin profile with the same ID.
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RefreshHarnessCatalogRequest {
    /// When true, passes `--dry-run` (or previews without mutating `models.json`).
    #[serde(default)]
    pub dry_run: bool,
    /// Optional trailing arguments overriding `catalog_refresh.default_args` (e.g. a preset name).
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RefreshHarnessCatalogResponse {
    pub ok: bool,
    pub harness_id: String,
    pub dry_run: bool,
    pub changed: bool,
    pub exit_code: i32,
    #[serde(default)]
    pub added: Vec<String>,
    #[serde(default)]
    pub removed: Vec<String>,
    #[serde(default)]
    pub notices: Vec<String>,
    #[serde(default)]
    pub stdout: String,
    #[serde(default)]
    pub stderr: String,
    pub catalog: HarnessCatalogSnapshot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CopyHostCatalogResponse {
    pub ok: bool,
    pub harness_id: String,
    pub copied_files: Vec<String>,
    pub catalog: HarnessCatalogSnapshot,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateNodeHarnessesRequest {
    pub provided_harnesses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateNodeHarnessesResponse {
    pub ok: bool,
    pub node: Node,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateNodePathsRequest {
    /// `None` = unchanged; `Some(None)` or empty string = inherit NodeGroup / daemon default; `Some(Some(path))` = explicit per-node override.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    #[ts(optional)]
    pub work_root: Option<Option<String>>,
    /// `None` = unchanged; `Some(None)` or empty string = inherit NodeGroup / none; `Some(Some(path))` = explicit per-node override.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    #[ts(optional)]
    pub projects_root: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateNodePathsResponse {
    pub ok: bool,
    pub node: Node,
    pub effective_paths: EffectiveNodePaths,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessTypeActionResponse {
    pub ok: bool,
    pub harness_type: HarnessTypeConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateProjectHarnessRequest {
    pub default_harness_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateProjectHarnessResponse {
    pub ok: bool,
    pub project: Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum HarnessTestStatus {
    Running,
    Exited,
    Missing,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessTestSession {
    pub id: String,
    pub harness_id: String,
    pub harness_name: String,
    pub harness_kind: HarnessKind,
    pub tier: HarnessTier,
    pub node_id: NodeId,
    pub persona_id: String,
    pub persona_name: String,
    pub cwd: String,
    pub stage_dir: String,
    pub scratch_workspace: bool,
    pub mux_handle: MuxHandle,
    pub manual_focus_command: String,
    pub primary_model: Option<String>,
    #[serde(default)]
    pub model_chain: Vec<String>,
    pub agent_dir_mode: HarnessAgentDirMode,
    pub mcp_enabled: bool,
    #[serde(default)]
    pub mcp_servers: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    pub status: HarnessTestStatus,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub takeover_active: bool,
    #[ts(type = "number")]
    pub started_at_ms: i64,
    #[ts(type = "number | null")]
    pub ended_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StartHarnessTestRequest {
    pub harness_id: String,
    pub node_id: String,
    pub persona_id: String,
    /// Optional absolute working directory override; defaults to an isolated scratch dir under work_root.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Optional initial prompt sent on startup; omitted/blank starts an idle interactive session.
    #[serde(default)]
    pub prompt: Option<String>,
    /// Optional Pi project trust toggle (defaults to false / `--no-approve`).
    #[serde(default)]
    pub trust_project_pi: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StartHarnessTestResponse {
    pub ok: bool,
    pub session: HarnessTestSession,
    #[serde(default)]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ListHarnessTestsResponse {
    pub sessions: Vec<HarnessTestSession>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StopHarnessTestResponse {
    pub ok: bool,
    pub session: HarnessTestSession,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FactorySettings {
    pub default_harness_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateDefaultHarnessRequest {
    pub default_harness_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateDefaultHarnessResponse {
    pub ok: bool,
    pub default_harness_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NodeGroupActionResponse {
    pub ok: bool,
    pub node_group: NodeGroup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeleteNodeGroupResponse {
    pub ok: bool,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessFallbackRuleActionResponse {
    pub ok: bool,
    pub rule: HarnessFallbackRule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeleteHarnessFallbackRuleResponse {
    pub ok: bool,
    pub id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateProjectRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub memory_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub memory_templates: Option<Vec<String>>,
    /// Omit to preserve the current link; null clears it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    #[ts(optional)]
    pub tracker_link: Option<Option<crate::ProjectTrackerLink>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub trust_project_pi: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub trust_project_workflows: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub strict_arch_blocking: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pr_auto_reply: Option<bool>,
    /// `None` = unchanged; `Some(None)` = inherit Global Factory Default; `Some(Some(id))` = explicit Pi harness.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    #[ts(optional)]
    pub default_harness_id: Option<Option<String>>,
    /// `None` = unchanged; `Some(None)` = inherit auto-match/default; `Some(Some(id))` = explicit PR plugin profile (Phase D6).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    #[ts(optional)]
    pub pr_plugin_id: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_param_defaults: Option<BTreeMap<String, WorkflowParamValue>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateProjectResponse {
    pub ok: bool,
    pub project: Project,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateRepositorySettingsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub arch_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub in_repo_memory_paths: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub approval_policy: Option<RepoApprovalPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delivery_mode: Option<RepositoryDeliveryMode>,
    /// `None` = unchanged; `Some(None)` = inherit Project / auto-match; `Some(Some(id))` = explicit PR plugin profile (Phase D6).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    #[ts(optional)]
    pub pr_plugin_id: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateRepositorySettingsResponse {
    pub ok: bool,
    pub repository: Repository,
}

// ---- PR 0: NeedsIntervention Operator Recovery & Offside Factory-Controller Contracts ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum InterveneAction {
    /// Park the current attempt for explicit operator recovery.
    Escalate,
    /// Launch a fresh retry attempt of the stuck stage with optional operator instructions.
    RetryStage,
    /// Accept a verified external merge despite head drift and retry PR review.
    AcceptExternalMerge,
    /// Re-validate and re-ingest the stuck stage's artifacts on disk and advance the workflow.
    ReingestAndAdvance,
    /// Spawn an offside `factory-controller` recovery attempt to diagnose/repair the stuck stage.
    SpawnController,
    /// Cancel/abort the Run cleanly.
    Abort,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OperatorAuditEntry {
    pub id: String,
    pub actor_token_id: Option<String>,
    pub actor_label: String,
    pub actor_scope: String,
    pub action: String,
    pub run_id: Option<String>,
    pub attempt_id: Option<String>,
    pub gate_id: Option<String>,
    pub wait_id: Option<String>,
    pub reason: Option<String>,
    pub outcome: String,
    pub details_json: String,
    #[ts(type = "number")]
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PendingPrFeedbackReply {
    #[serde(default)]
    pub change_id: Option<String>,
    pub repo_id: String,
    pub pr_number: u32,
    pub authors: Vec<String>,
    pub trigger_head_sha: String,
    pub transition_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RunDiagnosticsResponse {
    pub run: Run,
    pub changes: Vec<crate::Change>,
    pub stage_attempts: Vec<crate::StageAttempt>,
    pub external_waits: Vec<crate::ExternalWait>,
    pub external_events: Vec<crate::ExternalEventLedgerEntry>,
    pub pending_pr_feedback_replies: Vec<PendingPrFeedbackReply>,
    pub gates: Vec<crate::GateRecord>,
    pub artifacts: Vec<ArtifactRecord>,
    pub run_comments: Vec<crate::RunComment>,
    pub operator_audit_log: Vec<OperatorAuditEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NodeHealthEntry {
    pub node_id: crate::NodeId,
    pub label: String,
    pub health: NodeHealth,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[ts(export)]
pub enum UnblockAction {
    ReconcileWatcher {
        attempt_id: String,
    },
    PollWait {
        wait_id: String,
    },
    Reingest,
    RetryStage,
    CancelAttempt {
        attempt_id: String,
    },
    OverrideWait {
        wait_id: String,
        transition_key: String,
    },
    Escalate,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct UnblockRunRequest {
    pub action: UnblockAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UnblockRunResponse {
    pub ok: bool,
    pub run_id: String,
    pub action: UnblockAction,
    pub message: String,
    pub attempt_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct InterveneRunRequest {
    pub action: InterveneAction,
    // Pin external merge acceptance to one Change instead of selecting parent-first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub change_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct InterveneRunResponse {
    pub ok: bool,
    pub run_id: String,
    pub action: InterveneAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub gate_id: Option<String>,
    pub message: String,
}

// ---- PR 2: Chat Session Transcript Viewer & Live Colored ANSI Terminal Tail (`fb-5451490a`) ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SessionEntryKind {
    Thinking,
    Tool,
    Skill,
    Output,
    Input,
    Steering,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionTranscriptEntry {
    pub id: String,
    pub kind: SessionEntryKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub ts_ms: Option<i64>,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub meta: Option<String>,
    #[serde(default)]
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageSessionTranscriptResponse {
    pub attempt_id: String,
    pub stage_id: String,
    /// `"pi_session_jsonl"` or `"harness_events"` (fallback for non-Pi PTY harnesses).
    pub source: String,
    pub loaded_skills: Vec<String>,
    pub entries: Vec<SessionTranscriptEntry>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageTerminalResponse {
    pub attempt_id: String,
    /// `true` when captured live from an active Rex pane; `false` when loaded from archived `terminal.ansi`.
    pub live: bool,
    pub ansi: String,
    #[ts(type = "number")]
    pub captured_at_ms: i64,
    pub takeover_active: bool,
    pub harness_kind: HarnessKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageSendInputRequest {
    #[serde(default)]
    pub text: String,
    #[serde(default = "default_submit_true")]
    pub submit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub key: Option<String>,
}

fn default_submit_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageSendInputResponse {
    pub ok: bool,
    pub attempt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub takeover_notice: Option<String>,
}

// ---- Track 2A: PR Registry (#32), On-Demand Poll Now & Head-SHA-Pinned Active Merge ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PrRegistryEntry {
    pub pr: ChangeRepoPr,
    pub project_id: String,
    pub project_name: String,
    pub run_title: String,
    pub run_status: RunStatus,
    pub change_title: String,
    pub change_slug: String,
    pub change_status: ChangeStatus,
    pub plan_version: u32,
    pub is_active_plan: bool,
    pub default_merge_mode: MergeMode,
    pub repo_approval_policy: RepoApprovalPolicy,
    #[serde(default)]
    pub parent_pr_id: Option<String>,
    #[serde(default)]
    pub parent_pr_number: Option<u32>,
    #[serde(default)]
    pub parent_pr_state: Option<ChangePrState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ListPrsResponse {
    pub prs: Vec<PrRegistryEntry>,
    pub pr_plugin_active: bool,
    #[serde(default)]
    pub pr_plugin_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PollPrRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PollPrResponse {
    pub ok: bool,
    pub polled_count: u32,
    pub advanced_runs: u32,
    pub prs: Vec<ChangeRepoPr>,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MergePrRequest {
    pub expected_head_sha: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub merge_mode: Option<MergeMode>,
    /// Optional custom merge/squash commit title (`--subject`) — Phase D2 #16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit_title: Option<String>,
    /// Optional custom merge/squash commit message body (`--body`) — Phase D2 #16.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HidePrRequest {
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HidePrResponse {
    pub ok: bool,
    pub pr: ChangeRepoPr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MergePrResponse {
    pub ok: bool,
    pub pr: ChangeRepoPr,
    pub change_merged: bool,
    pub run_advanced: bool,
    pub restacks_triggered: u32,
    pub already_merged_externally: bool,
}

// ---- Track 2B: Effective Per-Repository Delivery Mode Preview (`fb-1bbd62e1`) ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EffectiveRepoDeliveryInfo {
    pub repo_id: String,
    pub repo_slug: String,
    pub configured_mode: RepositoryDeliveryMode,
    pub resolved_mode: DeliveryMode,
    pub has_git_remote: bool,
    pub pr_plugin_active: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ResolveEffectiveDeliveryResponse {
    pub project_id: String,
    pub pr_plugin_active: bool,
    pub repositories: Vec<EffectiveRepoDeliveryInfo>,
}

// ---- Track 2C: Mid-Run Stack Promotion & Opt-In Auto-Merge Stack When Green ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PromoteRunToStackedResponse {
    pub ok: bool,
    pub run_id: String,
    pub plan_id: String,
    pub promoted_change_ids: Vec<String>,
    #[serde(default)]
    pub dispatched_change_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateRunAutoMergeRequest {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UpdateRunAutoMergeResponse {
    pub ok: bool,
    pub run: Run,
    pub message: String,
}

// ---- Phase D3 (#21, #22, #23): Project README Reader & Non-Destructive "Test This" Scratch Worktrees ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectReadmeEntry {
    pub repo_id: String,
    pub repo_slug: String,
    pub filename: String,
    pub content: String,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectReadmeResponse {
    pub project_id: String,
    pub project_name: String,
    pub readmes: Vec<ProjectReadmeEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TestThisRequest {
    /// Optional repository ID to scope the scratch worktree (defaults to all project repos or the Run's repos).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repo_id: Option<String>,
    /// Optional git ref or commit SHA to check out detached (defaults to merged commit for `run_id` or repository `default_branch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub git_ref: Option<String>,
    /// Optional completed Run ID whose merged commit / target repos should be checked out (`Test Locally` on Done Stories — #21).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_id: Option<String>,
    /// Spawn a Rex terminal pane inside the created scratch worktree when Rex is available (default `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub launch_rex: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TestThisWorktreeEntry {
    pub repo_id: String,
    pub repo_slug: String,
    pub git_ref: String,
    pub scratch_path: String,
    pub fish_cd_cmd: String,
    pub cleanup_cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mux_handle: Option<MuxHandle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub manual_focus_command: Option<String>,
    /// Disclosed fallback note whenever the requested merged commit was unavailable locally and the default branch was used instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fallback_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TestThisResponse {
    pub ok: bool,
    pub project_id: String,
    pub entries: Vec<TestThisWorktreeEntry>,
}
