use std::fs;
use std::path::Path;

use factory_domain::{
    ArchCheckReport, ArchCheckVerdict, ArchViolation, ArchViolationOrigin, ArchViolationSeverity,
};
use serde::{Deserialize, Serialize};

use crate::error::{MemoryError, MemoryResult};

/// Layer 1 `projects/<project-slug>/topology.yaml` configuration (RFC-003).
///
/// Declares multi-repo roles, PR merge ordering, and deterministic Cross-Architecture rules
/// evaluated as `HardBlocker` (`DeclaredRule`) findings before human review.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyConfig {
    pub project: String,
    #[serde(default)]
    pub repos: Vec<TopologyRepoEntry>,
    #[serde(default)]
    pub forbidden_imports: Vec<ForbiddenImportRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyRepoEntry {
    pub slug: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub merge_order: u32,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForbiddenImportRule {
    pub id: String,
    pub rule_ref: String,
    pub description: String,
    /// Optional repository slug filter; `None` applies across all repos in the project.
    #[serde(default)]
    pub repo: Option<String>,
    /// Relative path prefix (e.g. `crates/factory-engine/`). Empty matches all files.
    #[serde(default)]
    pub path_prefix: String,
    /// Literal forbidden substrings/imports (e.g. `datadog`, `factory_daemon`).
    pub forbidden_patterns: Vec<String>,
    #[serde(default)]
    pub suggested_fix: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFileContent {
    pub repo_slug: String,
    pub rel_path: String,
    pub content: String,
}

impl TopologyConfig {
    pub fn parse_yaml(yaml: &str, source_label: &str) -> MemoryResult<Self> {
        serde_yaml::from_str(yaml).map_err(|e| MemoryError::Yaml {
            path: source_label.to_string(),
            message: e.to_string(),
        })
    }

    pub fn load_from_project(memory_root: &Path, project_slug: &str) -> MemoryResult<Option<Self>> {
        if project_slug.is_empty()
            || project_slug.contains('/')
            || project_slug.contains('\\')
            || project_slug == "."
            || project_slug == ".."
        {
            return Err(MemoryError::UnsafePath {
                path: project_slug.to_string(),
                reason: "invalid project slug".into(),
            });
        }
        let path = memory_root
            .join("projects")
            .join(project_slug)
            .join("topology.yaml");
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(MemoryError::SymlinkNotAllowed(
                        path.to_string_lossy().into_owned(),
                    ));
                }
                let raw = fs::read_to_string(&path)?;
                Ok(Some(Self::parse_yaml(&raw, &path.to_string_lossy())?))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(MemoryError::Io(err)),
        }
    }

    /// Look up deterministic merge order for multi-repo PR Sets (defaults to `u32::MAX`).
    pub fn merge_order_for(&self, repo_slug: &str) -> u32 {
        self.repos
            .iter()
            .find(|r| r.slug == repo_slug)
            .map(|r| r.merge_order)
            .unwrap_or(u32::MAX)
    }
}

/// Evaluate deterministic declared rules from `topology.yaml` over a set of changed files.
///
/// Every violation produced here carries `origin = DeclaredRule` and `severity = HardBlocker`,
/// keeping the two-tier Cross-Architecture policy (RFC-003 Stress-Test 5) razor-sharp.
pub fn evaluate_declared_rules(
    topology: &TopologyConfig,
    changed_files: &[ChangedFileContent],
) -> ArchCheckReport {
    let mut violations = Vec::new();

    for file in changed_files {
        let norm_path = file.rel_path.trim_start_matches("./").replace('\\', "/");
        for rule in &topology.forbidden_imports {
            if let Some(ref target_repo) = rule.repo
                && target_repo != &file.repo_slug
            {
                continue;
            }
            let norm_prefix = rule.path_prefix.trim_start_matches("./").replace('\\', "/");
            if !norm_prefix.is_empty() && !norm_path.starts_with(&norm_prefix) {
                continue;
            }
            for pattern in &rule.forbidden_patterns {
                if !pattern.is_empty() && file.content.contains(pattern.as_str()) {
                    violations.push(ArchViolation {
                        severity: ArchViolationSeverity::HardBlocker,
                        origin: ArchViolationOrigin::DeclaredRule,
                        rule_ref: rule.rule_ref.clone(),
                        repo: file.repo_slug.clone(),
                        file: norm_path.clone(),
                        summary: format!(
                            "{} (matched forbidden pattern `{pattern}`)",
                            rule.description
                        ),
                        suggested_fix: if rule.suggested_fix.is_empty() {
                            format!(
                                "Remove forbidden reference `{pattern}` to satisfy {}",
                                rule.rule_ref
                            )
                        } else {
                            rule.suggested_fix.clone()
                        },
                    });
                }
            }
        }
    }

    let verdict = if violations.is_empty() {
        ArchCheckVerdict::Pass
    } else {
        ArchCheckVerdict::Fail
    };

    ArchCheckReport {
        verdict,
        violations,
    }
}
