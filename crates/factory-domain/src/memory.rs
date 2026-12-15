use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum MemoryLayer {
    /// Layer 0: Global / Org standards & security policies.
    Global,
    /// Layer 1: Project / Cross-Repo Architecture (ADRs, contracts, topology).
    Project,
    /// Layer 2: Repository conventions, build/test quirks, hot spots.
    Repository,
    /// Layer 3: Requirement & Run state.
    Run,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryDoc {
    pub id: String,
    pub layer: MemoryLayer,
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
