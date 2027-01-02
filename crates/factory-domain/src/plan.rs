use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::workflow::{BranchStrategy, DeliveryMode, RunStatus};
use crate::workspace::RequirementWorkspace;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConcurrencyFindingSeverity {
    Blocker,
    Warning,
    Advisory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ConcurrencyFindingKind {
    SameRepoPathOverlap,
    SharedResourceContention,
    UndeclaredTopologyDependency,
    SameRepoHotspotWithoutPaths,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PlanConcurrencyFinding {
    pub severity: ConcurrencyFindingSeverity,
    pub kind: ConcurrencyFindingKind,
    pub change_ids: Vec<String>,
    pub detail: String,
    pub suggested_action: String,
}

/// Deterministic planning-phase concurrency & hidden-dependency report pinned as
/// `plan-concurrency-report.json` before `plan_signoff` (RFC-006 §5.2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PlanConcurrencyReport {
    pub waves: Vec<Vec<String>>,
    pub theoretical_max_parallelism: u32,
    pub effective_max_parallelism: u32,
    #[serde(default)]
    pub findings: Vec<PlanConcurrencyFinding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PlanStatus {
    Draft,
    Active,
    Superseded,
    Completed,
}

/// First-class, versioned Plan entity declaring 1..N ordered Changes (RFC-004 §2 & §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Plan {
    pub id: String,
    pub run_id: String,
    pub version: u32,
    #[serde(default)]
    pub implicit: bool,
    pub status: PlanStatus,
    pub summary: String,
    pub plan_yaml: String,
    #[serde(default)]
    pub delivery_override_json: Option<String>,
    #[ts(type = "number")]
    pub created_at_ms: i64,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub approved_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ChangeStatus {
    Queued,
    Running,
    WaitingForHuman,
    WaitingForExternal,
    PausedForTakeover,
    NeedsIntervention,
    Merged,
    Superseded,
    Cancelled,
}

/// Concrete, mergeable delivery unit spawned from a Plan (1 PR or 1 coordinated multi-repo PR set).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Change {
    pub id: String,
    pub run_id: String,
    pub plan_id: String,
    pub slug: String,
    pub title: String,
    pub target_repos: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    pub workspace: RequirementWorkspace,
    #[serde(default)]
    pub branch_strategy: BranchStrategy,
    pub status: ChangeStatus,
    #[serde(default)]
    pub current_stage: Option<String>,
    #[serde(default)]
    pub review_cycle_count: u32,
    #[ts(type = "number")]
    pub created_at_ms: i64,
    #[ts(type = "number")]
    pub updated_at_ms: i64,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub merged_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ChangePrState {
    #[default]
    Draft,
    Open,
    Approved,
    ChecksFailed,
    ChangesRequested,
    Merged,
    ClosedWithoutMerge,
}

/// Vendor-neutral CI check rollup summary captured during `pr.poll` (Track 2A).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PrChecksSummary {
    pub passed: u32,
    pub failed: u32,
    pub pending: u32,
    pub total: u32,
}

/// Vendor-neutral PR review status normalized by external PR plugins (Track 2A).
/// Defaults to `Unknown` (fail-closed) when a plugin omits or cannot determine review state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PrReviewStatus {
    Approved,
    ChangesRequested,
    ReviewRequired,
    /// Explicitly verified by the provider that no review rule applies (e.g. solo repo with empty/null `reviewDecision`).
    None,
    /// Missing or unrecognized provider review evidence — always fails closed.
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RestackState {
    #[default]
    Idle,
    Pending,
    RebasedPendingPush,
    PushedPendingRetarget,
    Conflict,
}

/// Provider's mergeability assessment for the polled head and base.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PrMergeableState {
    Clean,
    Conflicting,
    Behind,
    #[default]
    Unknown,
}

/// Per-repository PR state, stacked lineage, and crash-safe restack checkpoints (RFC-004 §5.2 & §7.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ChangeRepoPr {
    pub id: String,
    pub run_id: String,
    pub plan_id: String,
    pub change_id: String,
    pub repo_id: String,
    pub repo_slug: String,
    /// Resolved delivery mode for this repository within this Change (`remote_pr` | `local_merge` | `local_branch`).
    #[serde(default)]
    pub delivery_mode: DeliveryMode,
    pub branch: String,
    pub base_branch: String,
    #[serde(default)]
    pub merge_order: u32,
    #[serde(default)]
    pub pr_number: Option<u32>,
    #[serde(default)]
    pub pr_url: Option<String>,
    /// Optional PR title fetched via `pr.poll` (vendor-neutral, Track 2A).
    #[serde(default)]
    pub pr_title: Option<String>,
    /// Optional CI check counts fetched via `pr.poll` (vendor-neutral, Track 2A).
    #[serde(default)]
    pub checks_summary: Option<PrChecksSummary>,
    #[serde(default)]
    pub mergeable_state: Option<PrMergeableState>,
    /// Timestamp of the last completed or attempted PR poll (Track 2A).
    #[serde(default)]
    #[ts(type = "number | null")]
    pub last_polled_at_ms: Option<i64>,
    /// Last poll error string if the most recent `pr.poll` failed (cleared on next clean poll).
    #[serde(default)]
    pub last_poll_error: Option<String>,
    #[serde(default)]
    pub expected_head_sha: Option<String>,
    #[serde(default)]
    pub remote_head_sha: Option<String>,
    /// Persisted BEFORE `git push --force-with-lease` for crash-safe lease recovery (RFC-004 §7.2).
    #[serde(default)]
    pub pre_push_remote_sha: Option<String>,
    /// Intended new rebased head SHA persisted BEFORE `git push` (RFC-004 §7.2).
    #[serde(default)]
    pub pending_push_head_sha: Option<String>,
    /// Same-Plan, same-Repository branch parent Change ID (for stacked PRs).
    #[serde(default)]
    pub parent_change_id: Option<String>,
    /// Immutable parent head SHA at branch creation / last restack of THIS child.
    #[serde(default)]
    pub branch_point_sha: Option<String>,
    #[serde(default)]
    pub restack_state: RestackState,
    #[serde(default)]
    pub merge_commit_sha: Option<String>,
    #[serde(default)]
    pub state: ChangePrState,
    #[serde(default = "default_empty_json_object")]
    pub cursor_json: String,
    /// Optional timestamp when the operator manually hid this PR from the default `/prs` list (Phase D2 #10).
    #[serde(default)]
    #[ts(type = "number | null")]
    pub hidden_at_ms: Option<i64>,
    #[ts(type = "number")]
    pub updated_at_ms: i64,
}

fn default_empty_json_object() -> String {
    "{}".to_string()
}

impl ChangeRepoPr {
    /// Shared core eligibility check (RFC-004 §5.2):
    /// 1. `restack_state == Idle` AND (`parent_change_id.is_none()` OR `parent_pr_state == Some(Merged)`).
    /// 2. Target base branch equals final `repo_default_branch`.
    /// 3. Recorded `expected_head_sha` is present (`Some`) AND equals `live_head_sha`.
    /// 4. Checks & approval are verified for `(live_head_sha, repo_default_branch)`.
    fn satisfies_core_merge_invariants(
        &self,
        parent_pr_state: Option<ChangePrState>,
        repo_default_branch: &str,
        target_base_branch: &str,
        live_head_sha: &str,
        approved_and_green_for_head_and_base: bool,
    ) -> bool {
        if self.restack_state != RestackState::Idle {
            return false;
        }
        if self.parent_change_id.is_some() && parent_pr_state != Some(ChangePrState::Merged) {
            return false;
        }
        if target_base_branch != repo_default_branch {
            return false;
        }
        if self.expected_head_sha.as_deref() != Some(live_head_sha) {
            return false;
        }
        approved_and_green_for_head_and_base
    }

    /// Enforce the COMPLETE RFC-004 §5.2 Per-Repository Merge Eligibility Invariant for automated merge.
    pub fn is_merge_eligible(
        &self,
        parent_pr_state: Option<ChangePrState>,
        repo_default_branch: &str,
        live_base_branch: &str,
        live_head_sha: &str,
        approved_and_green_for_head_and_base: bool,
    ) -> bool {
        self.satisfies_core_merge_invariants(
            parent_pr_state,
            repo_default_branch,
            live_base_branch,
            live_head_sha,
            approved_and_green_for_head_and_base,
        ) && self.state == ChangePrState::Approved
            && self.mergeable_state != Some(PrMergeableState::Conflicting)
    }

    /// Local preconditions only. The caller must still verify merged ancestry,
    /// final base, ownership, head and approval/check policy against the provider.
    pub fn can_recover_external_head(&self, head: &str) -> bool {
        let stacked = self.parent_change_id.is_some();
        !matches!(
            self.state,
            ChangePrState::Merged | ChangePrState::ClosedWithoutMerge
        ) && !head.trim().is_empty()
            && self.remote_head_sha.as_deref() == Some(head)
            && self.expected_head_sha.as_deref().is_some_and(|old| {
                !old.trim().is_empty()
                    && match self.restack_state {
                        RestackState::Idle => stacked || old != head,
                        RestackState::Pending => stacked,
                        RestackState::PushedPendingRetarget => true,
                        RestackState::RebasedPendingPush | RestackState::Conflict => false,
                    }
            })
    }

    /// Prepare an operator-confirmed head for live policy validation and wait retry.
    /// Negative outcomes on the previous head are stale; this grants no approval.
    pub fn with_operator_external_head(&self, head: &str) -> Self {
        let mut candidate = self.clone();
        candidate.expected_head_sha = Some(head.into());
        candidate.remote_head_sha = Some(head.into());
        candidate.restack_state = RestackState::Idle;
        candidate.pending_push_head_sha = None;
        candidate.pre_push_remote_sha = None;
        if matches!(
            self.state,
            ChangePrState::ChecksFailed | ChangePrState::ChangesRequested
        ) {
            candidate.state = ChangePrState::Open;
        }
        candidate
    }

    /// Enforce the COMPLETE RFC-004 §5.2 Per-Repository Merge Eligibility Invariant for external
    /// merge integration: requires idle restack, parent integrated, final `repo_default_branch`,
    /// known matching `expected_head_sha` (absent expected SHA is rejected!), verified checks/approval,
    /// and non-failing PR state.
    pub fn is_final_external_merge(
        &self,
        parent_pr_state: Option<ChangePrState>,
        repo_default_branch: &str,
        merged_into_branch: &str,
        merged_head_sha: &str,
        approved_and_green_for_head_and_base: bool,
    ) -> bool {
        self.satisfies_core_merge_invariants(
            parent_pr_state,
            repo_default_branch,
            merged_into_branch,
            merged_head_sha,
            approved_and_green_for_head_and_base,
        ) && !matches!(
            self.state,
            ChangePrState::ChecksFailed
                | ChangePrState::ChangesRequested
                | ChangePrState::ClosedWithoutMerge
        )
    }
}

/// Deterministic `RunStatus` aggregation across concurrent Changes (RFC-004 §5.1):
/// `PausedForTakeover` > `NeedsIntervention` > `WaitingForHuman` > `Running` > `WaitingForExternal` > `Queued` > `Completed`.
pub fn aggregate_run_status_from_changes(changes: &[Change]) -> RunStatus {
    let active: Vec<&Change> = changes
        .iter()
        .filter(|c| !matches!(c.status, ChangeStatus::Superseded | ChangeStatus::Cancelled))
        .collect();
    if active.is_empty() {
        return RunStatus::Queued;
    }
    if active
        .iter()
        .any(|c| c.status == ChangeStatus::PausedForTakeover)
    {
        return RunStatus::PausedForTakeover;
    }
    if active
        .iter()
        .any(|c| c.status == ChangeStatus::NeedsIntervention)
    {
        return RunStatus::NeedsIntervention;
    }
    if active
        .iter()
        .any(|c| c.status == ChangeStatus::WaitingForHuman)
    {
        return RunStatus::WaitingForHuman;
    }
    if active.iter().any(|c| c.status == ChangeStatus::Running) {
        return RunStatus::Running;
    }
    if active
        .iter()
        .any(|c| c.status == ChangeStatus::WaitingForExternal)
    {
        return RunStatus::WaitingForExternal;
    }
    if active.iter().any(|c| c.status == ChangeStatus::Queued) {
        return RunStatus::Queued;
    }
    RunStatus::Completed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ExternalWaitStatus {
    Pending,
    Resolved,
    Superseded,
    Cancelled,
}

/// Coordinator-owned asynchronous wait (Change ownership derived strictly via `(run_id, attempt_id)`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExternalWait {
    pub id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub plugin_id: String,
    pub status: ExternalWaitStatus,
    #[serde(default = "default_empty_json_object")]
    pub sensor_config_json: String,
    #[ts(type = "number")]
    pub created_at_ms: i64,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub resolved_at_ms: Option<i64>,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub consumed_at_ms: Option<i64>,
}

/// Normalized vendor-neutral ExternalEvent emitted by out-of-process sensor plugins (RFC-004 §6.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum ExternalEvent {
    PrReviewComment {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        head_sha: String,
        author: String,
        body: String,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        line: Option<u32>,
        /// Optional permalink URL to the review/conversation comment on the provider (Phase D2 #9).
        #[serde(default)]
        comment_url: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrChangesRequested {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        head_sha: String,
        author: String,
        body: String,
        /// Optional permalink URL to the review on the provider (Phase D2 #9).
        #[serde(default)]
        comment_url: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrChecksFailed {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        head_sha: String,
        failed_checks: Vec<String>,
        #[serde(default)]
        details_url: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrMergeConflict {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        head_sha: String,
        base_branch: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrApprovedAndGreen {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        head_sha: String,
        base_branch: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrMerged {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        merged_into_branch: String,
        merge_commit_sha: String,
        #[serde(default)]
        merged_by: Option<String>,
        #[ts(type = "number")]
        ts_ms: i64,
    },
    PrClosedWithoutMerge {
        change_id: String,
        repo_id: String,
        pr_number: u32,
        external_event_id: String,
        #[ts(type = "number")]
        ts_ms: i64,
    },
}

impl ExternalEvent {
    /// Canonical Workflow YAML transition key (RFC-004 §6.2 mapping table).
    pub fn transition_key(&self) -> &'static str {
        match self {
            Self::PrClosedWithoutMerge { .. } => "closed_without_merge",
            Self::PrMerged { .. } => "merged_externally",
            Self::PrChangesRequested { .. } => "changes_requested",
            Self::PrReviewComment { .. } => "review_comment",
            Self::PrChecksFailed { .. } => "ci_failed",
            Self::PrMergeConflict { .. } => "restack_conflict",
            Self::PrApprovedAndGreen { .. } => "approved_and_green",
        }
    }

    /// Deterministic poll precedence (lower number = higher priority, RFC-004 §6.2).
    pub fn poll_precedence(&self) -> u8 {
        match self {
            Self::PrClosedWithoutMerge { .. } => 1,
            Self::PrMerged { .. } => 2,
            Self::PrChangesRequested { .. } => 3,
            Self::PrReviewComment { .. } => 4,
            Self::PrChecksFailed { .. } => 5,
            Self::PrMergeConflict { .. } => 6,
            Self::PrApprovedAndGreen { .. } => 7,
        }
    }

    pub fn external_event_id(&self) -> &str {
        match self {
            Self::PrReviewComment {
                external_event_id, ..
            }
            | Self::PrChangesRequested {
                external_event_id, ..
            }
            | Self::PrChecksFailed {
                external_event_id, ..
            }
            | Self::PrMergeConflict {
                external_event_id, ..
            }
            | Self::PrApprovedAndGreen {
                external_event_id, ..
            }
            | Self::PrMerged {
                external_event_id, ..
            }
            | Self::PrClosedWithoutMerge {
                external_event_id, ..
            } => external_event_id,
        }
    }

    pub fn repo_id(&self) -> &str {
        match self {
            Self::PrReviewComment { repo_id, .. }
            | Self::PrChangesRequested { repo_id, .. }
            | Self::PrChecksFailed { repo_id, .. }
            | Self::PrMergeConflict { repo_id, .. }
            | Self::PrApprovedAndGreen { repo_id, .. }
            | Self::PrMerged { repo_id, .. }
            | Self::PrClosedWithoutMerge { repo_id, .. } => repo_id,
        }
    }

    pub fn pr_number(&self) -> u32 {
        match self {
            Self::PrReviewComment { pr_number, .. }
            | Self::PrChangesRequested { pr_number, .. }
            | Self::PrChecksFailed { pr_number, .. }
            | Self::PrMergeConflict { pr_number, .. }
            | Self::PrApprovedAndGreen { pr_number, .. }
            | Self::PrMerged { pr_number, .. }
            | Self::PrClosedWithoutMerge { pr_number, .. } => *pr_number,
        }
    }

    pub fn head_sha(&self) -> Option<&str> {
        match self {
            Self::PrReviewComment { head_sha, .. }
            | Self::PrChangesRequested { head_sha, .. }
            | Self::PrChecksFailed { head_sha, .. }
            | Self::PrMergeConflict { head_sha, .. }
            | Self::PrApprovedAndGreen { head_sha, .. } => Some(head_sha.as_str()),
            Self::PrMerged { .. } | Self::PrClosedWithoutMerge { .. } => None,
        }
    }

    pub fn ts_ms(&self) -> i64 {
        match self {
            Self::PrReviewComment { ts_ms, .. }
            | Self::PrChangesRequested { ts_ms, .. }
            | Self::PrChecksFailed { ts_ms, .. }
            | Self::PrMergeConflict { ts_ms, .. }
            | Self::PrApprovedAndGreen { ts_ms, .. }
            | Self::PrMerged { ts_ms, .. }
            | Self::PrClosedWithoutMerge { ts_ms, .. } => *ts_ms,
        }
    }
}

/// Persisted cross-generation deduplication ledger row (`external_event_ledger`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExternalEventLedgerEntry {
    pub id: String,
    pub provider: String,
    pub repo_id: String,
    pub pr_number: u32,
    pub external_event_id: String,
    pub event_type: String,
    #[serde(default)]
    pub head_sha: Option<String>,
    pub payload_json: String,
    #[ts(type = "number")]
    pub observed_at_ms: i64,
    #[serde(default)]
    pub consumed_by_wait_id: Option<String>,
}
