use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryLayer {
    /// Domain Axis: Global / Org standards & security policies.
    Global,
    /// Domain Axis: Project / Cross-Repo Architecture (ADRs, contracts, topology).
    Project,
    /// Shared pack, included only through a project's subscriptions.
    ProjectTemplate,
    /// Domain Axis: Repository conventions, build/test quirks, hot spots.
    #[serde(alias = "repo")]
    Repository,
    /// Craft Axis: Workflow-family playbooks & checklists (`workflows/<workflow_family>/`).
    WorkflowType,
    /// Craft Axis: Persona role heuristics (`personas/<persona_id>/`).
    Persona,
    /// Ephemeral Working Axis: Requirement/Plan/Change Task memory declared in Workflow YAML.
    /// Deserializes legacy M1a `"run"` values via serde alias while serializing canonical `"task"` (RFC-004 §8.1).
    #[serde(alias = "run")]
    Task,
}

impl MemoryLayer {
    /// Returns true if this layer is durable Git-backed memory eligible for promotions.
    pub fn is_durable(self) -> bool {
        !matches!(self, Self::Task)
    }

    /// Default 3-tier governance policy per RFC-004 §8.3 (overridable per project except hard floors).
    pub fn default_governance(self) -> MemoryGovernancePolicy {
        match self {
            Self::Global => MemoryGovernancePolicy::StrictPr,
            Self::Project | Self::ProjectTemplate => MemoryGovernancePolicy::ApprovalGate,
            Self::Repository | Self::WorkflowType | Self::Persona => {
                MemoryGovernancePolicy::AutoWithAwareness
            }
            Self::Task => MemoryGovernancePolicy::ApprovalGate,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemorySourceKind {
    #[default]
    FactoryRepo,
    InRepo,
    CoordinatorTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryGovernancePolicy {
    StrictPr,
    ApprovalGate,
    AutoWithAwareness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TaskMemoryScopeKind {
    Initiative,
    Change,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskMemoryEntry {
    pub id: String,
    pub run_id: String,
    #[serde(default)]
    pub change_id: Option<String>,
    pub scope_kind: TaskMemoryScopeKind,
    pub mem_key: String,
    pub revision: u32,
    pub content: String,
    pub content_sha256: String,
    #[ts(type = "number")]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryAwarenessStatus {
    PendingWrite,
    Indexed,
    Reverting,
    Reverted,
    RevertConflict,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryAwarenessEvent {
    pub id: String,
    pub operation_id: String,
    #[serde(default)]
    pub revert_operation_id: Option<String>,
    pub proposal_id: String,
    pub run_id: String,
    #[serde(default)]
    pub change_id: Option<String>,
    #[serde(default)]
    pub persona_id: Option<String>,
    pub target_layer: MemoryLayer,
    pub scope_id: String,
    pub rel_path: String,
    #[serde(default)]
    pub before_file_sha256: Option<String>,
    #[serde(default)]
    pub after_file_sha256: Option<String>,
    /// Exact SHA-256 of computed post-revert file persisted BEFORE atomic block removal (RFC-004 §8.3).
    #[serde(default)]
    pub revert_expected_file_sha256: Option<String>,
    pub promoted_block_sha256: String,
    #[serde(default)]
    pub edited_block_sha256: Option<String>,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub revert_commit_sha: Option<String>,
    pub diff_markdown: String,
    pub status: MemoryAwarenessStatus,
    #[ts(type = "number")]
    pub created_at_ms: i64,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub acknowledged_at_ms: Option<i64>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub reverted_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryDoc {
    pub id: String,
    pub layer: MemoryLayer,
    #[serde(default)]
    pub source_kind: MemorySourceKind,
    pub scope_id: String,
    pub rel_path: String,
    pub title: String,
    pub body: String,
    pub content_sha256: String,
    #[ts(type = "number")]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryProposalStatus {
    Pending,
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryProposal {
    pub id: String,
    pub run_id: String,
    pub target_layer: MemoryLayer,
    pub scope_id: String,
    pub target_path: String,
    pub rationale: String,
    pub diff_markdown: String,
    pub status: MemoryProposalStatus,
    #[ts(type = "number")]
    pub created_at_ms: i64,
}

/// Two-tier severity policy (RFC-003 Stress-Test 5):
/// - `HardBlocker` (declared deterministic rules) may auto-backtrack.
/// - `Advisory` (LLM-inferred suggestions) surface as actionable PR Gate cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ArchViolationSeverity {
    HardBlocker,
    Advisory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ArchViolationOrigin {
    DeclaredRule,
    LlmInferred,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArchViolation {
    pub severity: ArchViolationSeverity,
    pub origin: ArchViolationOrigin,
    pub rule_ref: String,
    pub repo: String,
    pub file: String,
    pub summary: String,
    pub suggested_fix: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ArchCheckVerdict {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArchCheckReport {
    pub verdict: ArchCheckVerdict,
    pub violations: Vec<ArchViolation>,
}

impl ArchCheckReport {
    /// Returns true if this report should trigger an automatic backtrack under the project's policy.
    ///
    /// Default policy (`strict_arch_blocking == false`, RFC-003):
    /// - Only deterministic declared-rule `HardBlocker` violations auto-backtrack.
    /// - Any `LlmInferred` finding (even if tagged `HardBlocker`) stays advisory at the PR Gate
    ///   unless the project explicitly opts into `strict_arch_blocking = true`.
    pub fn should_auto_backtrack(&self, strict_arch_blocking: bool) -> bool {
        self.violations.iter().any(|v| {
            if strict_arch_blocking {
                true
            } else {
                v.origin == ArchViolationOrigin::DeclaredRule
                    && v.severity == ArchViolationSeverity::HardBlocker
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PluginStatus {
    Active,
    Degraded,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PluginRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub builtin: bool,
    pub capabilities: Vec<String>,
    pub status: PluginStatus,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FeedbackKind {
    Bug,
    Feature,
    Polish,
    Idea,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FeedbackStatus {
    New,
    Triaged,
    Promoted,
    Done,
    Dismissed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FeedbackItem {
    pub id: String,
    pub kind: FeedbackKind,
    pub title: String,
    pub notes: String,
    pub route: String,
    pub project_id: Option<String>,
    pub run_id: Option<String>,
    pub stage_id: Option<String>,
    pub screenshot_path: Option<String>,
    pub status: FeedbackStatus,
    #[ts(type = "number")]
    pub created_at_ms: i64,
}
