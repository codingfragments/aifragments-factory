use factory_domain::{
    ArchCheckReport, ArchCheckVerdict, ArchViolationOrigin, ArchViolationSeverity, MemoryLayer,
    MemoryProposal, MemoryProposalStatus,
};
use factory_memory::{ChangedFileContent, TopologyConfig, evaluate_declared_rules};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocsCheckStatus {
    Synced,
    NoImpactJustified,
    NeedsReview,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsCheckSummary {
    pub status: DocsCheckStatus,
    pub code_files_changed: usize,
    pub docs_files_changed: Vec<String>,
    pub has_docs_diff_artifact: bool,
    pub summary: String,
}

/// Combine deterministic Layer 1 `topology.yaml` rule checks (`DeclaredRule` + `HardBlocker`)
/// with optional LLM-emitted `arch-check.json` findings.
///
/// Security invariant: Agent-emitted findings are ALWAYS clamped to `origin = LlmInferred`
/// so an LLM can never spoof `DeclaredRule` to trigger unauthorized auto-backtracking!
pub fn run_cross_arch_check(
    topology: Option<&TopologyConfig>,
    changed_files: &[ChangedFileContent],
    llm_report: Option<ArchCheckReport>,
) -> ArchCheckReport {
    let mut violations = match topology {
        Some(topo) => evaluate_declared_rules(topo, changed_files).violations,
        None => Vec::new(),
    };

    if let Some(report) = llm_report {
        for mut v in report.violations {
            v.origin = ArchViolationOrigin::LlmInferred;
            violations.push(v);
        }
    }

    let has_hard_blocker = violations.iter().any(|v| {
        v.origin == ArchViolationOrigin::DeclaredRule
            && v.severity == ArchViolationSeverity::HardBlocker
    });
    let verdict = if has_hard_blocker {
        ArchCheckVerdict::Fail
    } else if !violations.is_empty() {
        ArchCheckVerdict::Warn
    } else {
        ArchCheckVerdict::Pass
    };

    ArchCheckReport {
        verdict,
        violations,
    }
}

/// Evaluate v1 Living Documentation impact from changed worktree files and optional `docs-diff.md`.
pub fn evaluate_living_docs(
    changed_files: &[ChangedFileContent],
    docs_diff_artifact: Option<&str>,
) -> DocsCheckSummary {
    let mut docs_files_changed = Vec::new();
    let mut code_files_changed = 0usize;

    for file in changed_files {
        let lower = file.rel_path.to_ascii_lowercase();
        if lower.starts_with("docs/")
            || lower == "readme.md"
            || lower.ends_with("/readme.md")
            || lower.ends_with(".md")
        {
            docs_files_changed.push(format!("{}:{}", file.repo_slug, file.rel_path));
        } else {
            code_files_changed += 1;
        }
    }

    let trimmed_artifact = docs_diff_artifact.map(str::trim).unwrap_or("");
    let has_docs_diff_artifact = !trimmed_artifact.is_empty();
    let explicit_no_impact = trimmed_artifact
        .to_ascii_lowercase()
        .contains("no_docs_impact");

    if !docs_files_changed.is_empty() {
        DocsCheckSummary {
            status: DocsCheckStatus::Synced,
            code_files_changed,
            docs_files_changed,
            has_docs_diff_artifact,
            summary: "Documentation files were updated alongside code changes.".into(),
        }
    } else if code_files_changed == 0 || explicit_no_impact {
        DocsCheckSummary {
            status: DocsCheckStatus::NoImpactJustified,
            code_files_changed,
            docs_files_changed,
            has_docs_diff_artifact,
            summary: if code_files_changed == 0 {
                "No code files changed.".into()
            } else {
                "Explicit `no_docs_impact` justification recorded in docs-diff.md.".into()
            },
        }
    } else {
        DocsCheckSummary {
            status: DocsCheckStatus::NeedsReview,
            code_files_changed,
            docs_files_changed,
            has_docs_diff_artifact,
            summary: format!(
                "{code_files_changed} code file(s) changed with no documentation diff or `no_docs_impact` justification."
            ),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawMemoryProposalInput {
    #[serde(default)]
    id: Option<String>,
    target_layer: MemoryLayer,
    scope_id: String,
    target_path: String,
    rationale: String,
    diff_markdown: String,
}

/// Safely parse agent-emitted `memory-proposals.json` into strictly `Pending` `MemoryProposal`s
/// (rejecting Layer 3 `Run` and never allowing agents to pre-accept their own proposals).
pub fn parse_memory_proposals(
    raw_json: &str,
    run_id: &str,
    now_ms: i64,
) -> EngineResult<Vec<MemoryProposal>> {
    let items: Vec<RawMemoryProposalInput> = serde_json::from_str(raw_json)?;
    let mut out = Vec::with_capacity(items.len());

    for raw in items {
        if raw.target_layer == MemoryLayer::Run {
            return Err(EngineError::InvalidState(
                "memory proposals cannot target Layer 3 (Run)".into(),
            ));
        }
        if raw.target_path.trim().is_empty() || raw.diff_markdown.trim().is_empty() {
            return Err(EngineError::InvalidState(
                "memory proposal target_path and diff_markdown must be non-empty".into(),
            ));
        }
        let id = raw
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("mp-{}", &Uuid::new_v4().simple().to_string()[..8]));
        out.push(MemoryProposal {
            id,
            run_id: run_id.to_string(),
            target_layer: raw.target_layer,
            scope_id: raw.scope_id,
            target_path: raw.target_path,
            rationale: raw.rationale,
            diff_markdown: raw.diff_markdown,
            // Always force Pending — human acceptance is mandatory!
            status: MemoryProposalStatus::Pending,
            created_at_ms: now_ms,
        });
    }

    Ok(out)
}
