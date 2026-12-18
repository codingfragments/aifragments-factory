use std::collections::{BTreeMap, BTreeSet};

use factory_domain::{
    ArchCheckReport, ArchCheckVerdict, ArchViolation, ArchViolationOrigin, ArchViolationSeverity,
};
use serde::{Deserialize, Serialize};

use crate::error::{MemoryError, MemoryResult};
use crate::repo::{MemoryRepository, validate_clean_segment};

/// Layer 1 `projects/<project-slug>/topology.yaml` configuration (RFC-003).
///
/// Declares multi-repo roles, PR merge dependencies/ordering, and deterministic
/// Cross-Architecture rules evaluated as `HardBlocker` (`DeclaredRule`) findings.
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
    /// Optional explicit tie-breaker rank (lower merges earlier; `depends_on` always takes precedence).
    #[serde(default)]
    pub merge_order: Option<u32>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Optional repo-relative glob/prefix paths declaring exported public contracts/interfaces
    /// consumed by dependent repos (used by `analyze_plan_concurrency` — RFC-006 §5.2).
    #[serde(default)]
    pub exported_paths: Vec<String>,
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
    /// Literal forbidden substrings/imports.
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
        let cfg: Self = serde_yaml::from_str(yaml).map_err(|e| MemoryError::Yaml {
            path: source_label.to_string(),
            message: e.to_string(),
        })?;
        // Validate dependency graph eagerly so cycles or unknown repos fail fast!
        let _ = cfg.resolved_merge_order()?;
        Ok(cfg)
    }

    /// Load `projects/<project_slug>/topology.yaml` using the exact same ancestor-symlink,
    /// regular-file, and `MAX_MEMORY_FILE_BYTES` checks as `MemoryRepository::scan_all()` (P1).
    pub fn load_from_repo(
        repo: &MemoryRepository,
        project_slug: &str,
    ) -> MemoryResult<Option<Self>> {
        validate_clean_segment(project_slug)?;
        let Some(raw) =
            repo.read_validated_rel_file(&["projects", project_slug, "topology.yaml"])?
        else {
            return Ok(None);
        };
        Ok(Some(Self::parse_yaml(
            &raw,
            &format!("projects/{project_slug}/topology.yaml"),
        )?))
    }

    /// Compute deterministic topological merge ranks (`1..=N`) honoring `depends_on` strictly
    /// (with explicit `merge_order` and then `slug` as deterministic tie-breakers).
    ///
    /// Rejects duplicate repo slugs, unknown `depends_on` targets, and dependency cycles.
    pub fn resolved_merge_order(&self) -> MemoryResult<BTreeMap<String, u32>> {
        let mut by_slug: BTreeMap<&str, &TopologyRepoEntry> = BTreeMap::new();
        for entry in &self.repos {
            if by_slug.insert(entry.slug.as_str(), entry).is_some() {
                return Err(MemoryError::InvalidTopology {
                    project: self.project.clone(),
                    reason: format!("duplicate repository slug `{}`", entry.slug),
                });
            }
        }

        let mut indegree: BTreeMap<&str, usize> = BTreeMap::new();
        let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for entry in &self.repos {
            indegree.insert(entry.slug.as_str(), 0);
            dependents.entry(entry.slug.as_str()).or_default();
        }

        for entry in &self.repos {
            let mut seen_deps = BTreeSet::new();
            for dep in &entry.depends_on {
                if dep == &entry.slug {
                    return Err(MemoryError::InvalidTopology {
                        project: self.project.clone(),
                        reason: format!("repository `{}` depends on itself", entry.slug),
                    });
                }
                if !by_slug.contains_key(dep.as_str()) {
                    return Err(MemoryError::InvalidTopology {
                        project: self.project.clone(),
                        reason: format!(
                            "repository `{}` depends on unknown repository `{dep}`",
                            entry.slug
                        ),
                    });
                }
                if seen_deps.insert(dep.as_str()) {
                    *indegree.get_mut(entry.slug.as_str()).unwrap() += 1;
                    dependents
                        .get_mut(dep.as_str())
                        .unwrap()
                        .push(entry.slug.as_str());
                }
            }
        }

        // Priority key: (explicit merge_order or u32::MAX, slug)
        let mut ready: BTreeSet<(u32, &str)> = BTreeSet::new();
        for (&slug, &deg) in &indegree {
            if deg == 0 {
                let rank_hint = by_slug[slug].merge_order.unwrap_or(u32::MAX);
                ready.insert((rank_hint, slug));
            }
        }

        let mut result = BTreeMap::new();
        let mut next_rank = 1u32;
        while let Some((_hint, slug)) = ready.pop_first() {
            result.insert(slug.to_string(), next_rank);
            next_rank += 1;
            if let Some(children) = dependents.get(slug) {
                for &child in children {
                    let deg = indegree.get_mut(child).unwrap();
                    *deg -= 1;
                    if *deg == 0 {
                        let rank_hint = by_slug[child].merge_order.unwrap_or(u32::MAX);
                        ready.insert((rank_hint, child));
                    }
                }
            }
        }

        if result.len() != self.repos.len() {
            return Err(MemoryError::InvalidTopology {
                project: self.project.clone(),
                reason: "cyclic `depends_on` relationship detected among repositories".into(),
            });
        }

        Ok(result)
    }

    /// Look up the dependency-aware merge rank for `repo_slug` (defaults to `u32::MAX` if unlisted).
    pub fn merge_order_for(&self, repo_slug: &str) -> u32 {
        self.resolved_merge_order()
            .ok()
            .and_then(|map| map.get(repo_slug).copied())
            .unwrap_or(u32::MAX)
    }
}

/// Evaluate deterministic declared rules from `topology.yaml` over a set of changed files.
///
/// Every violation produced here carries `origin = DeclaredRule` and `severity = HardBlocker`.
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
