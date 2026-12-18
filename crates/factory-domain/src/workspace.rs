use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use crate::ids::{MuxKind, NodeId, TransportKind};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WorkspaceError {
    #[error("requirement workspace root must not be empty")]
    EmptyRoot,
    #[error("requirement workspace must contain at least one repository worktree")]
    EmptyRepos,
    #[error("duplicate repository id `{0}` in requirement workspace")]
    DuplicateRepoId(String),
    #[error("duplicate repository slug `{0}` in requirement workspace")]
    DuplicateRepoSlug(String),
    #[error("repository `{0}` has an empty worktree path")]
    EmptyRepoPath(String),
    #[error("invalid active_cwd `{actual}`; expected `{expected}`")]
    InvalidActiveCwd { expected: String, actual: String },
    #[error("path `{0}` must not contain parent directory (`..`) traversal components")]
    ParentTraversalNotAllowed(String),
    #[error("multi-repo worktree `{slug}` path `{path}` must reside under workspace root `{root}`")]
    WorktreeOutsideRoot {
        slug: String,
        path: String,
        root: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Project {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub workflow_id: String,
    pub memory_root: String,
    #[serde(default)]
    pub trust_project_pi: bool,
    #[serde(default)]
    pub trust_project_workflows: bool,
    #[serde(default)]
    pub strict_arch_blocking: bool,
    #[ts(type = "number")]
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Repository {
    pub id: String,
    pub project_id: String,
    pub slug: String,
    pub local_path: String,
    pub default_branch: String,
    pub arch_role: String,
    /// Optional repo-relative paths (e.g. `AGENTS.md`, `docs/adr/`, `.factory/memory/`) indexed
    /// read-only into FTS5 and editable strictly inside an open Change PR worktree (RFC-004 §8.2).
    #[serde(default)]
    pub in_repo_memory_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum NodeStatus {
    Online,
    Reconnecting,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NodeHealth {
    pub status: NodeStatus,
    pub message: Option<String>,
    pub git_available: bool,
    pub mux_available: bool,
    pub harness_available: bool,
    #[ts(type = "number")]
    pub checked_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Node {
    pub id: NodeId,
    pub label: String,
    pub transport_kind: TransportKind,
    pub mux_kind: MuxKind,
    pub ssh_host: Option<String>,
    pub work_root: String,
    pub health: NodeHealth,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RequirementStatus {
    #[default]
    Queued,
    Active,
    WaitingForHuman,
    Completed,
    Archived,
}

fn default_workflow_family() -> String {
    "feature-sdlc".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExternalRequirementRef {
    /// Plugin or integration ID (e.g. `"github"`, `"linear"`, `"mcp"`, `"api"`, `"feedback"`).
    pub source_plugin: String,
    /// Stable opaque upstream identifier used for idempotent upsert/deduplication.
    pub external_id: String,
    /// Human-readable tracker key (e.g. `"LIN-412"`, `"org/repo#184"`).
    #[serde(default)]
    pub external_key: Option<String>,
    /// Deep link back to the upstream issue.
    #[serde(default)]
    pub external_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RequirementPriority {
    Urgent,
    High,
    #[default]
    Normal,
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Requirement {
    pub id: String,
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub target_repo_ids: Vec<String>,
    /// Stable workflow playbook family (e.g. `feature-sdlc`, `bugfix-fast`, `refactor-stacked`,
    /// `research-spike`, `doc-sync`) used for UI filtering and `WorkflowType` memory scoping (RFC-004 §2).
    #[serde(default = "default_workflow_family")]
    pub workflow_family: String,
    #[serde(default)]
    pub status: RequirementStatus,
    #[serde(default)]
    pub external_ref: Option<ExternalRequirementRef>,
    #[serde(default)]
    pub priority: RequirementPriority,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub preferred_workflow_id: Option<String>,
    #[serde(default)]
    pub external_metadata_json: Option<String>,
    #[ts(type = "number")]
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RepoWorktree {
    pub repo_id: String,
    pub slug: String,
    pub path: String,
    pub branch: String,
    pub base_ref: String,
}

#[derive(Debug, Deserialize)]
struct RequirementWorkspaceRaw {
    root: String,
    repos: Vec<RepoWorktree>,
    active_cwd: String,
}

/// First-class workspace abstraction supporting both 1-repo and N-repo requirements.
///
/// Invariants (RFC-002 / RFC-003):
/// - Non-empty `root` and at least one repo worktree.
/// - Unique `repo_id` and unique `slug` across `repos`.
/// - Single-repo requirement: `active_cwd == repos[0].path`.
/// - Multi-repo requirement: `active_cwd == root` and each worktree path resides under `root`.
///
/// Deserialization enforces all invariants via `TryFrom`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export)]
pub struct RequirementWorkspace {
    pub root: String,
    pub repos: Vec<RepoWorktree>,
    pub active_cwd: String,
}

impl<'de> Deserialize<'de> for RequirementWorkspace {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = RequirementWorkspaceRaw::deserialize(deserializer)?;
        Self::try_from(raw).map_err(serde::de::Error::custom)
    }
}

impl RequirementWorkspace {
    pub fn new(root: impl Into<String>, repos: Vec<RepoWorktree>) -> Result<Self, WorkspaceError> {
        let root = root.into();
        let active_cwd = if repos.len() == 1 {
            repos[0].path.clone()
        } else {
            root.clone()
        };
        let ws = Self {
            root,
            repos,
            active_cwd,
        };
        ws.validate()?;
        Ok(ws)
    }

    pub fn validate(&self) -> Result<(), WorkspaceError> {
        let root_comps = lexical_components(&self.root)?;
        if root_comps.is_empty() {
            return Err(WorkspaceError::EmptyRoot);
        }
        if self.repos.is_empty() {
            return Err(WorkspaceError::EmptyRepos);
        }

        let mut seen_ids = BTreeSet::new();
        let mut seen_slugs = BTreeSet::new();
        for repo in &self.repos {
            if !seen_ids.insert(repo.repo_id.as_str()) {
                return Err(WorkspaceError::DuplicateRepoId(repo.repo_id.clone()));
            }
            if !seen_slugs.insert(repo.slug.as_str()) {
                return Err(WorkspaceError::DuplicateRepoSlug(repo.slug.clone()));
            }
            if repo.path.trim().is_empty() {
                return Err(WorkspaceError::EmptyRepoPath(repo.slug.clone()));
            }
            // Reject any `..` traversal components in repo worktree paths.
            let _ = lexical_components(&repo.path)?;
        }

        let expected_cwd = if self.repos.len() == 1 {
            &self.repos[0].path
        } else {
            for repo in &self.repos {
                let repo_comps = lexical_components(&repo.path)?;
                let is_strict_descendant = repo_comps.len() > root_comps.len()
                    && repo_comps[..root_comps.len()] == root_comps[..];
                if !is_strict_descendant {
                    return Err(WorkspaceError::WorktreeOutsideRoot {
                        slug: repo.slug.clone(),
                        path: repo.path.clone(),
                        root: self.root.clone(),
                    });
                }
            }
            &self.root
        };

        if &self.active_cwd != expected_cwd {
            return Err(WorkspaceError::InvalidActiveCwd {
                expected: expected_cwd.clone(),
                actual: self.active_cwd.clone(),
            });
        }

        Ok(())
    }

    pub fn is_multi_repo(&self) -> bool {
        self.repos.len() > 1
    }
}

/// Pure lexical path tokenization (zero filesystem I/O) that rejects `..` traversal components
/// and collapses redundant `.` / repeated `/` separators while preserving exact path text
/// (never trimming leading/trailing whitespace into an unintended absolute path).
fn lexical_components(path: &str) -> Result<Vec<String>, WorkspaceError> {
    if path.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut parts = Vec::new();
    if path.starts_with('/') {
        parts.push("/".to_string());
    }
    for seg in path.split('/') {
        match seg {
            "" | "." => continue,
            ".." => return Err(WorkspaceError::ParentTraversalNotAllowed(path.to_string())),
            normal => parts.push(normal.to_string()),
        }
    }
    // Reject bare "/" as an empty root
    if parts.len() == 1 && parts[0] == "/" {
        return Ok(Vec::new());
    }
    Ok(parts)
}

impl TryFrom<RequirementWorkspaceRaw> for RequirementWorkspace {
    type Error = WorkspaceError;

    fn try_from(raw: RequirementWorkspaceRaw) -> Result<Self, Self::Error> {
        let ws = Self {
            root: raw.root,
            repos: raw.repos,
            active_cwd: raw.active_cwd,
        };
        ws.validate()?;
        Ok(ws)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PrState {
    Draft,
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PrSetEntry {
    pub repo_id: String,
    pub repo_slug: String,
    pub branch: String,
    pub pr_number: Option<u32>,
    pub url: Option<String>,
    pub state: PrState,
    pub merge_order: u32,
}
