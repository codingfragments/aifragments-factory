use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::harness::MuxHandle;
use crate::ids::NodeId;
use crate::memory::MemoryLayer;
use crate::workspace::{PrSetEntry, RequirementWorkspace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RunStatus {
    Queued,
    Running,
    WaitingForHuman,
    /// Parked awaiting an asynchronous external sensor event (PR review / CI / merge) with 0 tokens.
    WaitingForExternal,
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
    /// Parked awaiting an asynchronous external sensor event (`kind: wait`, 0 tokens).
    WaitingForExternal,
    PausedForTakeover,
    NeedsIntervention,
    Succeeded,
    Failed,
    Aborted,
}

/// Stage executor kind (RFC-004 §3.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum StageKind {
    #[default]
    Harness,
    Human,
    Wait,
    ChangeLoop,
}

/// Global semantic Swimlane Kanban column (RFC-004 §3.2).
/// Every stage maps to one semantic column while preserving its private display label.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SemanticBoardColumn {
    Intake,
    Discover,
    Plan,
    #[default]
    Implement,
    Verify,
    PrAndMerge,
    Done,
}

impl SemanticBoardColumn {
    /// Deterministic default semantic column for legacy v1 stage IDs.
    pub fn from_legacy_stage_id(stage_id: &str) -> Self {
        match stage_id {
            "enqueue" | "triage" => Self::Intake,
            "discover" | "discuss" | "reproduce" => Self::Discover,
            "plan" | "plan_signoff" => Self::Plan,
            "implement" | "conflict_resolve" => Self::Implement,
            "test" | "review" | "test_review" | "merge_verify" => Self::Verify,
            "pr_signoff" | "push_pr" | "pr_review_wait" | "merge" | "pr_deploy" => Self::PrAndMerge,
            "doc" | "done" => Self::Done,
            _ => Self::Implement,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum BranchStrategy {
    #[default]
    RebaseOnMain,
    Stacked,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ChangeExecutionMode {
    #[default]
    Sequential,
    DependencyDag,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PlanInvalidationPolicy {
    #[default]
    EscalateHuman,
    AutoReplanV2,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RestackTiming {
    #[default]
    OnParentMerge,
    Eager,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConflictPolicyMode {
    #[default]
    HarnessResolve,
    HumanGate,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MergeMode {
    #[default]
    Squash,
    Merge,
    Rebase,
}

/// Configured delivery mode on a Repository or Workflow override (Track 2B / `fb-1bbd62e1`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RepositoryDeliveryMode {
    /// Detect automatically from git remote availability + active PR plugin.
    #[default]
    Auto,
    /// Open and poll remote Pull Requests through an external PR plugin (`push_pr -> pr_review_wait -> merge`).
    RemotePr,
    /// Merge verified Change commits directly into the local repository's `default_branch` (fail-closed Human gate if dirty).
    LocalMerge,
    /// Keep the verified Change branch ready locally without pushing a PR or modifying `default_branch`.
    LocalBranch,
}

/// Concrete resolved per-repository delivery mode for a Change (Track 2B / `fb-1bbd62e1`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum DeliveryMode {
    #[default]
    RemotePr,
    LocalMerge,
    LocalBranch,
}

/// Typed Workflow v2 parameter kind (`fb-0960371b`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum WorkflowParamType {
    Enum,
    Bool,
    Int,
    String,
}

/// Concrete Workflow v2 parameter value (`boolean | number | string` in JSON/YAML/TS — `fb-0960371b`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export)]
pub enum WorkflowParamValue {
    Bool(bool),
    Int(#[ts(type = "number")] i64),
    String(String),
}

impl WorkflowParamValue {
    pub fn display_literal(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::Int(n) => n.to_string(),
            Self::String(s) => s.clone(),
        }
    }
}

/// Declarative Workflow v2 parameter definition (`parameters:` block — `fb-0960371b`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkflowParamSpec {
    #[serde(rename = "type")]
    pub param_type: WorkflowParamType,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
    pub default: WorkflowParamValue,
    /// Optional canonical `DeliveryConfig` binding (`branch_strategy`, `merge_mode`,
    /// `delivery_mode`, `auto_merge_when_green`, `start_next_after`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub binds: Option<String>,
}

/// Named parameter preset declared on a Workflow v2 playbook (`presets:` block — `fb-0960371b`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkflowPresetSpec {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    #[serde(default)]
    pub values: BTreeMap<String, WorkflowParamValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StackedDeliveryConfig {
    #[serde(default = "default_start_next_after")]
    pub start_next_after: String,
    #[serde(default)]
    pub restack_timing: RestackTiming,
    #[serde(default = "default_true")]
    pub retarget_base: bool,
    #[serde(default = "default_push_mode")]
    pub push_mode: String,
    /// When `true`, after a Git-clean restack of a stacked child PR onto an updated or merged
    /// parent, automatically run local `test_review` on the child (catching semantic breakages
    /// like renamed helpers even without remote CI, and routing failures back to `implement` — Track 2C).
    #[serde(default)]
    pub verify_after_restack: bool,
    /// Optional persona override used for `post_restack_verify` runs (e.g. `test-verifier` so
    /// clean-rebase checks run build/lint/tests on a fast verifier model instead of repeating a
    /// full adversarial first-pass review). When omitted, falls back to `test_review`'s persona.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub restack_verifier_persona: Option<String>,
}

impl Default for StackedDeliveryConfig {
    fn default() -> Self {
        Self {
            start_next_after: default_start_next_after(),
            restack_timing: RestackTiming::OnParentMerge,
            retarget_base: true,
            push_mode: default_push_mode(),
            verify_after_restack: false,
            restack_verifier_persona: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RebaseOnMainConfig {
    #[serde(default = "default_true")]
    pub auto_rebase_before_pr: bool,
    #[serde(default = "default_on_merge")]
    pub auto_rebase_on_main_drift: String,
}

impl Default for RebaseOnMainConfig {
    fn default() -> Self {
        Self {
            auto_rebase_before_pr: true,
            auto_rebase_on_main_drift: default_on_merge(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConflictPolicyConfig {
    #[serde(default)]
    pub mode: ConflictPolicyMode,
    #[serde(default = "default_resolver_persona")]
    pub resolver_persona: String,
    #[serde(default = "default_verifier_persona")]
    pub verifier_persona: String,
    #[serde(default = "default_true")]
    pub require_test_review: bool,
}

impl Default for ConflictPolicyConfig {
    fn default() -> Self {
        Self {
            mode: ConflictPolicyMode::HarnessResolve,
            resolver_persona: default_resolver_persona(),
            verifier_persona: default_verifier_persona(),
            require_test_review: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeliveryConfig {
    #[serde(default)]
    pub branch_strategy: BranchStrategy,
    #[serde(default)]
    pub on_plan_invalidated: PlanInvalidationPolicy,
    #[serde(default = "default_max_plan_revisions")]
    pub max_plan_revisions: u32,
    #[serde(default)]
    pub stacked: StackedDeliveryConfig,
    #[serde(default)]
    pub rebase_on_main: RebaseOnMainConfig,
    #[serde(default)]
    pub conflict_policy: ConflictPolicyConfig,
    #[serde(default)]
    pub merge_mode: MergeMode,
    /// Optional workflow-level delivery mode override (`auto` / `remote_pr` / `local_merge` / `local_branch`).
    /// When `None` or `Some(Auto)`, each repository's configured `Repository.delivery_mode` governs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub delivery_mode: Option<RepositoryDeliveryMode>,
    /// Opt-in Auto-Merge Stack When Green flag (default `false`; wired in Track 2B/2C).
    #[serde(default)]
    pub auto_merge_when_green: bool,
}

impl Default for DeliveryConfig {
    fn default() -> Self {
        Self {
            branch_strategy: BranchStrategy::RebaseOnMain,
            on_plan_invalidated: PlanInvalidationPolicy::EscalateHuman,
            max_plan_revisions: default_max_plan_revisions(),
            stacked: StackedDeliveryConfig::default(),
            rebase_on_main: RebaseOnMainConfig::default(),
            conflict_policy: ConflictPolicyConfig::default(),
            merge_mode: MergeMode::Squash,
            delivery_mode: None,
            auto_merge_when_green: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskMemoryFileDecl {
    pub key: String,
    pub file: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskMemoryConfig {
    #[serde(default)]
    pub initiative: Vec<TaskMemoryFileDecl>,
    #[serde(default)]
    pub change: Vec<TaskMemoryFileDecl>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryDefaultsConfig {
    #[serde(default = "default_task_max_bytes")]
    pub task_max_bytes: usize,
}

impl Default for MemoryDefaultsConfig {
    fn default() -> Self {
        Self {
            task_max_bytes: default_task_max_bytes(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageMemoryReadRule {
    pub scope: MemoryLayer,
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageMemoryConfig {
    #[serde(default)]
    pub read: Vec<StageMemoryReadRule>,
    #[serde(default)]
    pub write: Vec<String>,
    #[serde(default)]
    pub propose_promotions: Vec<MemoryLayer>,
    #[serde(default)]
    pub in_repo_memory_editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SensorConfig {
    pub plugin: String,
    #[serde(default = "default_poll_interval_secs")]
    pub poll_interval_secs: u32,
    #[serde(default)]
    pub config: serde_json::Value,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConcurrencyPolicy {
    #[default]
    Warn,
    BlockOnOverlap,
}

/// Declarative Workflow v2 stage definition (RFC-004 §4.3 & RFC-006 §5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkflowStageSpecV2 {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub kind: StageKind,
    #[serde(default)]
    pub board_column: SemanticBoardColumn,
    #[serde(default)]
    pub persona: Option<String>,
    /// Optional stage-level target Harness Profile ID (highest precedence over Project & Persona;
    /// must be provided by the Run's pinned Node per the Run-to-Node Pinning Invariant).
    #[serde(default)]
    pub harness: Option<String>,
    /// Optional declarative parameter guard (`param.<key> == <literal>` or `param.<key> != <literal>`).
    /// Stages whose guard evaluates false at Run-start compilation are pruned and bypassed (Track 2B).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub when: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    /// Declarative stage-specific deliverable, verification, and efficiency instructions (Phase D4 #20).
    /// Rendered under `## Stage Instructions` so personas remain reusable role specialists free of hardcoded filenames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub max_retries: Option<u32>,
    #[serde(default)]
    pub max_cycles: Option<u32>,
    #[serde(default)]
    pub interactive_tools: Vec<String>,
    #[serde(default)]
    pub checks: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default)]
    pub artifact_inputs: Vec<String>,
    #[serde(default)]
    pub review_artifacts: Vec<String>,
    #[serde(default)]
    pub allow_plan_edit: bool,
    #[serde(default)]
    pub require_human_confirm: bool,
    #[serde(default)]
    pub memory: Option<StageMemoryConfig>,
    #[serde(default)]
    pub sensor: Option<SensorConfig>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub execution: Option<ChangeExecutionMode>,
    /// Optional per-Plan active Change concurrency ceiling on `change_loop` stages (RFC-006 §5.1).
    #[serde(default)]
    pub max_concurrent_changes: Option<u32>,
    /// Policy governing `Blocker` findings from `analyze_plan_concurrency` at `plan_signoff` (`warn` | `block_on_overlap`).
    #[serde(default)]
    pub concurrency_policy: ConcurrencyPolicy,
    /// Whether Changes parked in `WaitingForExternal` (0-token `pr_review_wait`) count toward `max_concurrent_changes` (default `false`).
    #[serde(default)]
    pub count_external_waits_toward_cap: bool,
    #[serde(default)]
    pub stages: Vec<WorkflowStageSpecV2>,
    #[serde(default)]
    pub transitions: BTreeMap<String, String>,
}

/// Declarative Workflow v2 playbook (RFC-004 §4.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkflowSpecV2 {
    pub id: String,
    pub version: u32,
    pub workflow_family: String,
    /// Short one-line summary for workflow pickers, catalog cards, and CLI listings.
    #[serde(default)]
    pub summary: Option<String>,
    /// Detailed longer description of the methodology, stage pipeline, and trade-offs.
    #[serde(default)]
    pub description: Option<String>,
    /// Concise guidance on when this workflow is the best choice.
    #[serde(default)]
    pub best_use: Option<String>,
    /// Optional typed parameter schema configurable per Project or at Run start (`fb-0960371b`).
    #[serde(default)]
    pub parameters: BTreeMap<String, WorkflowParamSpec>,
    /// Optional named parameter presets (`autopush-stacked`, `wait-per-pr`, `local-merge`, etc.).
    #[serde(default)]
    pub presets: BTreeMap<String, WorkflowPresetSpec>,
    #[serde(default)]
    pub memory_defaults: MemoryDefaultsConfig,
    #[serde(default)]
    pub delivery: DeliveryConfig,
    #[serde(default)]
    pub task_memory: TaskMemoryConfig,
    pub stages: Vec<WorkflowStageSpecV2>,
}

fn default_true() -> bool {
    true
}
fn default_start_next_after() -> String {
    "push_pr".to_string()
}
fn default_push_mode() -> String {
    "force_with_lease_expected_sha".to_string()
}
fn default_on_merge() -> String {
    "on_merge".to_string()
}
fn default_resolver_persona() -> String {
    "careful-implementer".to_string()
}
fn default_verifier_persona() -> String {
    "merge-verifier".to_string()
}
fn default_max_plan_revisions() -> u32 {
    3
}
fn default_task_max_bytes() -> usize {
    8192
}
fn default_poll_interval_secs() -> u32 {
    90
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
    #[serde(default)]
    pub outputs: Vec<String>,
    #[serde(default)]
    pub checks: Vec<String>,
    #[serde(default)]
    pub max_retries: u32,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub on_fail: Option<String>,
    #[serde(default)]
    pub on_fail_implement: Option<String>,
    #[serde(default)]
    pub on_fail_plan: Option<String>,
    #[serde(default)]
    pub gate_after: Option<GateAfterSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkflowSpec {
    pub id: String,
    pub stages: Vec<WorkflowStageSpec>,
}

fn default_workspace_materialized() -> bool {
    true
}

fn default_run_harness_id() -> String {
    crate::harness::DEFAULT_HARNESS_ID.to_string()
}

/// Canonical synthetic stage ID for offside `factory-controller` recovery/autofix attempts (PR 0).
/// Never hardcoded into workflow YAMLs; dynamically injected when a Run enters `NeedsIntervention`.
/// Uses safe `[a-z0-9-]` characters so it passes all identifier, filesystem, and Rex label validators.
pub const CONTROLLER_RECOVER_STAGE_ID: &str = "factory-controller-recover";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Run {
    pub id: String,
    pub requirement_id: String,
    pub workflow_id: String,
    pub workflow_yaml: String,
    /// Resolved workflow parameter values pinned immutably on this Run at start time (Track 2B).
    #[serde(default)]
    pub workflow_params: BTreeMap<String, WorkflowParamValue>,
    /// Per-repository `DeliveryMode` decisions resolved and pinned immutably at Run start (Track 2B).
    #[serde(default)]
    pub pinned_delivery_modes: BTreeMap<String, DeliveryMode>,
    /// Opt-in Auto-Merge Stack When Green flag (default `false`; strictly parent->child, head-SHA pinned,
    /// immediately paused on conflict, review comment, CI failure, or Human Takeover — Track 2C).
    #[serde(default)]
    pub auto_merge_when_green: bool,
    /// Harness profile pinned to this workflow instance (Run) at instantiation.
    #[serde(default = "default_run_harness_id")]
    pub harness_id: String,
    /// Concrete worker Node pinned to this workflow instance (Run) for its entire lifetime.
    #[serde(default = "NodeId::local")]
    pub node_id: NodeId,
    /// Optional NodeGroup ID from which `node_id` was admitted; when set, the group's
    /// `provided_harnesses` allowlist remains enforced alongside `node_id`'s allowlist for the
    /// entire lifetime of the Run (Phase C).
    #[serde(default)]
    pub node_group_id: Option<String>,
    /// Effective `work_root` pinned to this Run at creation/materialization so changing Node or
    /// NodeGroup path settings never breaks active worktrees or stage bundles mid-flight (Phase D2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pinned_work_root: Option<String>,
    pub status: RunStatus,
    pub current_stage: String,
    /// Durable plain-English explanation persisted whenever the Run enters `NeedsIntervention`
    /// (cleared automatically when the Run resumes or completes — PR 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub intervention_reason: Option<String>,
    pub workspace: RequirementWorkspace,
    /// True once the outer git worktrees in `workspace` have been materialized on disk;
    /// `false` while parked at an initial `kind: human` stage (`enqueue`) before any harness starts (RFC-006 §2.1).
    #[serde(default = "default_workspace_materialized")]
    pub workspace_materialized: bool,
    #[serde(default)]
    pub pr_set: Vec<PrSetEntry>,
    /// Timestamp when an operator archived this terminal Run from the Board DONE column (PR 3 / #28).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | undefined", optional)]
    pub archived_at_ms: Option<i64>,
    /// Optional predecessor Run ID when this Run was created by Resubmitting a prior task (PR 3 / #28).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_run_id: Option<String>,
    #[ts(type = "number")]
    pub created_at_ms: i64,
    #[ts(type = "number")]
    pub updated_at_ms: i64,
    // Temporary runs are dismissed by deletion rather than archival.
    #[serde(default)]
    pub ephemeral: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StageAttempt {
    pub id: String,
    pub run_id: String,
    #[serde(default)]
    pub change_id: Option<String>,
    pub stage_id: String,
    #[serde(default)]
    pub stage_kind: StageKind,
    #[serde(default)]
    pub board_column: SemanticBoardColumn,
    #[serde(default)]
    pub stage_label: Option<String>,
    pub attempt_no: u32,
    pub parent_attempt_id: Option<String>,
    pub transition_reason: Option<String>,
    /// Worker node ID (`Some` for `kind: harness`; nullable for zero-harness `human`/`wait` stages).
    pub node_id: Option<NodeId>,
    /// Actual Harness Profile ID executed by this stage attempt (`None` for zero-harness stages).
    #[serde(default)]
    pub harness_id: Option<String>,
    /// Persona ID (`Some` for `kind: harness`; MUST be `None` for `human`/`wait` stages).
    pub persona_id: Option<String>,
    pub mux_handle: Option<MuxHandle>,
    #[ts(type = "number")]
    pub last_event_offset: u64,
    pub status: StageAttemptStatus,
    pub verdict: Option<StageVerdict>,
    /// Durable resolved v2 transition key persisted atomically on StageCompleted (RFC-004 §4.1).
    #[serde(default)]
    pub outcome_transition: Option<String>,
    /// Durable plain-English error/escalation reason persisted when this attempt entered
    /// `NeedsIntervention` (kept as historical audit trail even after recovery — PR 0).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub intervention_reason: Option<String>,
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

impl ArtifactRecord {
    pub fn has_valid_sha256(&self) -> bool {
        self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

/// Canonical built-in 6-stage SDLC workflow YAML (RFC-003).
pub const DEFAULT_WORKFLOW_YAML: &str = r#"id: default-sdlc-v1
stages:
  - id: discover
    persona: staff-explorer
    outputs: [discovery.md]
    next: plan
  - id: plan
    persona: staff-architect
    outputs: [plan.md]
    gate_after:
      mode: interactive
      on_revise: plan
    next: implement
  - id: implement
    persona: careful-implementer
    max_retries: 3
    next: test
  - id: test
    persona: test-verifier
    outputs: [test-report.json]
    on_fail: implement
    next: review
  - id: review
    persona: adversarial-reviewer
    checks: [code-review, cross-arch, living-docs]
    outputs: [review.md, arch-check.json, docs-diff.md, memory-proposals.json]
    on_fail_implement: implement
    on_fail_plan: plan
    gate_after:
      mode: pr_signoff
      on_revise: implement
    next: pr_deploy
  - id: pr_deploy
    persona: release-operator
    outputs: [pr-result.json]
"#;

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
