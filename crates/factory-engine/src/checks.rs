use factory_domain::{
    ArchCheckReport, ArchCheckVerdict, ArchViolation, ArchViolationOrigin, ArchViolationSeverity,
    MemoryLayer, MemoryProposal, MemoryProposalStatus,
};
use factory_memory::{ChangedFileContent, TopologyConfig, evaluate_declared_rules, sha256_hex};
use serde::{Deserialize, Serialize};

use crate::error::{EngineError, EngineResult};
use crate::worktrees::ChangedPathEntry;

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
/// with optional LLM-emitted `arch-check.json` findings and any incomplete-coverage warnings (P1 #7).
///
/// Security invariant: Agent-emitted findings are ALWAYS clamped to `origin = LlmInferred`.
pub fn run_cross_arch_check(
    topology: Option<&TopologyConfig>,
    changed_files: &[ChangedFileContent],
    incomplete_coverage_reasons: &[String],
    llm_report: Option<ArchCheckReport>,
) -> ArchCheckReport {
    let mut violations = match topology {
        Some(topo) => evaluate_declared_rules(topo, changed_files).violations,
        None => Vec::new(),
    };

    // Surface unreadable/oversized/non-UTF-8 files explicitly instead of silently reporting Pass (P1 #7).
    for reason in incomplete_coverage_reasons {
        violations.push(ArchViolation {
            severity: ArchViolationSeverity::Advisory,
            origin: ArchViolationOrigin::LlmInferred,
            rule_ref: "engine#incomplete-coverage".into(),
            repo: "workspace".into(),
            file: String::new(),
            summary: format!("Incomplete deterministic architecture scan: {reason}"),
            suggested_fix: "Review this file manually at the PR Sign-Off gate.".into(),
        });
    }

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

/// Evaluate v1 Living Documentation impact from the COMPLETE changed-path inventory
/// (including deleted code files!) and optional `docs-diff.md` (P1 #7 & P2).
pub fn evaluate_living_docs(
    changed_entries: &[ChangedPathEntry],
    docs_diff_artifact: Option<&str>,
) -> DocsCheckSummary {
    let mut docs_files_changed = Vec::new();
    let mut code_files_changed = 0usize;

    for entry in changed_entries {
        let lower = entry.rel_path.to_ascii_lowercase();
        if lower.starts_with("docs/")
            || lower == "readme.md"
            || lower.ends_with("/readme.md")
            || lower.ends_with(".md")
        {
            docs_files_changed.push(format!("{}:{}", entry.repo_slug, entry.rel_path));
        } else {
            code_files_changed += 1;
        }
    }

    let trimmed_artifact = docs_diff_artifact.map(str::trim).unwrap_or("");
    let has_docs_diff_artifact = !trimmed_artifact.is_empty();
    let explicit_no_impact = has_valid_no_docs_impact_justification(trimmed_artifact);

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
                "{code_files_changed} code file(s) changed with no documentation diff or `no_docs_impact: <reason>` justification."
            ),
        }
    }
}

/// Requires a line explicitly starting with `no_docs_impact:` followed by non-empty rationale (P2).
fn has_valid_no_docs_impact_justification(artifact: &str) -> bool {
    artifact.lines().any(|line| {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("no_docs_impact:") {
            !rest.trim().is_empty()
        } else {
            false
        }
    })
}

#[derive(Debug, Deserialize)]
struct RawMemoryProposalInput {
    target_layer: MemoryLayer,
    scope_id: String,
    target_path: String,
    rationale: String,
    diff_markdown: String,
}

/// Safely parse agent-emitted `memory-proposals.json` into strictly `Pending` `MemoryProposal`s
/// with **coordinator-owned, attempt-scoped deterministic IDs** (ignoring any agent-provided global ID
/// so an agent can never overwrite another run's or previously decided proposal — P1 #10).
pub fn parse_memory_proposals(
    raw_json: &str,
    run_id: &str,
    attempt_id: &str,
    now_ms: i64,
) -> EngineResult<Vec<MemoryProposal>> {
    let items: Vec<RawMemoryProposalInput> =
        serde_json::from_str(raw_json).map_err(|e| EngineError::InvalidArtifactSchema {
            artifact: "memory-proposals.json",
            reason: e.to_string(),
        })?;
    let mut out = Vec::with_capacity(items.len());

    for raw in items {
        if !raw.target_layer.is_durable() {
            return Err(EngineError::InvalidArtifactSchema {
                artifact: "memory-proposals.json",
                reason: "memory proposals cannot target ephemeral Task memory".into(),
            });
        }
        if raw.target_path.trim().is_empty() || raw.diff_markdown.trim().is_empty() {
            return Err(EngineError::InvalidArtifactSchema {
                artifact: "memory-proposals.json",
                reason: "memory proposal target_path and diff_markdown must be non-empty".into(),
            });
        }
        let id_seed = format!(
            "{run_id}:{attempt_id}:{:?}:{}:{}:{}",
            raw.target_layer, raw.scope_id, raw.target_path, raw.diff_markdown
        );
        let id = format!("mp-{}", &sha256_hex(id_seed.as_bytes())[..16]);
        out.push(MemoryProposal {
            id,
            run_id: run_id.to_string(),
            target_layer: raw.target_layer,
            scope_id: raw.scope_id,
            target_path: raw.target_path,
            rationale: raw.rationale,
            diff_markdown: raw.diff_markdown,
            status: MemoryProposalStatus::Pending,
            created_at_ms: now_ms,
        });
    }

    Ok(out)
}
