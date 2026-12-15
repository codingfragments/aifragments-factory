use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use crate::ids::{MuxKind, NodeId, TransportKind};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WorkspaceError {
    #[error("requirement workspace must contain at least one repository worktree")]
    EmptyRepos,
    #[error("duplicate repository slug `{0}` in requirement workspace")]
    DuplicateRepoSlug(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Project {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub workflow_id: String,
    pub memory_root: String,
    pub trust_project_pi: bool,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Requirement {
    pub id: String,
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub target_repo_ids: Vec<String>,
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

/// First-class workspace abstraction supporting both 1-repo and N-repo requirements.
///
/// Invariant (RFC-002 / RFC-003):
/// - Single-repo requirement: `active_cwd` points directly to the repo worktree.
/// - Multi-repo requirement: `active_cwd` points to `root` containing sibling `repos/<slug>/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RequirementWorkspace {
    pub root: String,
    pub repos: Vec<RepoWorktree>,
    pub active_cwd: String,
}

impl RequirementWorkspace {
    pub fn new(root: impl Into<String>, repos: Vec<RepoWorktree>) -> Result<Self, WorkspaceError> {
        if repos.is_empty() {
            return Err(WorkspaceError::EmptyRepos);
        }
        let mut seen = std::collections::BTreeSet::new();
        for repo in &repos {
            if !seen.insert(repo.slug.as_str()) {
                return Err(WorkspaceError::DuplicateRepoSlug(repo.slug.clone()));
            }
        }
        let root = root.into();
        let active_cwd = if repos.len() == 1 {
            repos[0].path.clone()
        } else {
            root.clone()
        };
        Ok(Self {
            root,
            repos,
            active_cwd,
        })
    }

    pub fn is_multi_repo(&self) -> bool {
        self.repos.len() > 1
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
