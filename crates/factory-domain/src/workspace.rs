use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use crate::ids::{MuxKind, NodeId, TransportKind};
use crate::workflow::{RepositoryDeliveryMode, WorkflowParamValue};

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
    #[error(
        "invalid portable rel_path `{0}`: must be relative without leading slash, Windows drive prefix, control bytes, or `..`"
    )]
    InvalidPortableRelPath(String),
    #[error("invalid or credential-bearing git_url: {0}")]
    InvalidGitUrl(String),
}

/// Pure lexical validator for Git branch/ref names accepted by the engine (`WorktreeManager`),
/// daemon registration (`POST /api/projects`, `POST /api/stages/launch`), and CLI (`factory project add`).
/// Keeps one canonical allowlist across all layers so a registered repository can never be
/// rejected later by workspace preparation.
pub fn is_valid_git_ref_name(value: &str) -> bool {
    if value.is_empty()
        || value.starts_with('-')
        || value.starts_with('/')
        || value.ends_with('/')
        || value.starts_with('.')
        || value.ends_with('.')
        || value == "@"
        || value.contains("..")
        || value.contains("//")
        || value.contains("@{")
        || value.contains('\0')
        || value != value.trim()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/' | b'.'))
    {
        return false;
    }
    value
        .split('/')
        .all(|seg| !seg.is_empty() && !seg.starts_with('.') && !seg.ends_with(".lock"))
}

/// Normalize and validate a repository `default_branch` strictly as a short local branch name.
/// Accepts an optional `refs/heads/` prefix (normalizing it to its short branch name) and rejects
/// non-branch namespaces (`refs/tags/...`, `refs/remotes/...`, etc.) as well as invalid git refs.
pub fn normalize_default_branch_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("default_branch must not be empty".into());
    }
    let short = trimmed.strip_prefix("refs/heads/").unwrap_or(trimmed);
    if short.len() > 160 {
        return Err(format!(
            "default_branch `{trimmed}` exceeds maximum length of 160 characters"
        ));
    }
    if short.starts_with("refs/") {
        return Err(format!(
            "default_branch `{trimmed}` must be a local branch name (qualified refs like `refs/tags/...` or `refs/remotes/...` are not allowed)"
        ));
    }
    if !is_valid_git_ref_name(short) {
        return Err(format!("default_branch `{trimmed}` is not a valid git ref"));
    }
    Ok(short.to_string())
}

/// Pure validator for `Repository.rel_path` (RFC-006 §3.4):
/// must be non-empty, relative (no leading `/` or `\`, no Windows drive prefix like `C:`),
/// no `..` traversal components, no NUL/control bytes.
pub fn validate_portable_rel_path(raw: &str) -> Result<(), WorkspaceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 240
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(WorkspaceError::InvalidPortableRelPath(raw.to_string()));
    }
    // Reject Windows drive prefix (e.g. `C:\...` or `C:...`).
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(WorkspaceError::InvalidPortableRelPath(raw.to_string()));
    }
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(WorkspaceError::InvalidPortableRelPath(raw.to_string()));
        }
    }
    Ok(())
}

/// Pure validator for credential-free `Repository.git_url` (RFC-006 §3.4):
/// - Rejects empty strings, whitespace/control bytes, and leading `-` (Git option injection).
/// - Rejects embedded credentials on ALL URL schemes:
///   - `http://` / `https://`: ANY `@` in authority (userinfo/token/password) is strictly forbidden.
///   - `ssh://` / `git://`: password (`user:pass@host`) is forbidden; username-only (`ssh://git@host/org/repo.git`) is permitted.
///   - SCP-style (`git@host:org/repo.git`): password (`user:pass@host:org/repo.git`) is forbidden.
///   - Local filesystem paths / `file://` URLs are rejected for `git_url` (use `local_path` / `rel_path` instead).
pub fn validate_credential_free_git_url(raw: &str) -> Result<(), WorkspaceError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(WorkspaceError::InvalidGitUrl(
            "must be 1..=512 characters".into(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(WorkspaceError::InvalidGitUrl(
            "must not start with `-`".into(),
        ));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(WorkspaceError::InvalidGitUrl(
            "must not contain whitespace or control characters".into(),
        ));
    }

    if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        if rest.contains('?') || rest.contains('#') {
            return Err(WorkspaceError::InvalidGitUrl(
                "query strings and fragments are forbidden in http(s) git_url".into(),
            ));
        }
        let authority = rest.split('/').next().unwrap_or("");
        if authority.is_empty() {
            return Err(WorkspaceError::InvalidGitUrl(
                "missing host in HTTP(S) git_url".into(),
            ));
        }
        if authority.contains('@') {
            return Err(WorkspaceError::InvalidGitUrl(
                "embedded credentials/userinfo are strictly forbidden in http(s) git_url".into(),
            ));
        }
        return Ok(());
    }

    if let Some(rest) = trimmed
        .strip_prefix("ssh://")
        .or_else(|| trimmed.strip_prefix("git://"))
    {
        if rest.contains('?') || rest.contains('#') {
            return Err(WorkspaceError::InvalidGitUrl(
                "query strings and fragments are forbidden in ssh/git URL".into(),
            ));
        }
        let authority = rest.split('/').next().unwrap_or("");
        if authority.is_empty() {
            return Err(WorkspaceError::InvalidGitUrl(
                "missing host in ssh/git URL".into(),
            ));
        }
        if let Some((userinfo, host)) = authority.rsplit_once('@') {
            if host.is_empty() {
                return Err(WorkspaceError::InvalidGitUrl(
                    "missing host after `@`".into(),
                ));
            }
            if userinfo.is_empty() || userinfo.contains(':') || userinfo.contains('@') {
                return Err(WorkspaceError::InvalidGitUrl(
                    "embedded password or malformed userinfo is forbidden in git_url".into(),
                ));
            }
        }
        return Ok(());
    }

    if trimmed.contains("://") {
        return Err(WorkspaceError::InvalidGitUrl(
            "unsupported git_url scheme (expected https://, http://, ssh://, git://, or SCP-style user@host:org/repo.git)".into(),
        ));
    }

    // SCP-style remote: `<user>@<host>:<path>` (no `:` before `@`, non-empty host and repo path).
    if let Some((left, repo_path)) = trimmed.split_once(':') {
        if repo_path.is_empty() || repo_path.starts_with('/') {
            return Err(WorkspaceError::InvalidGitUrl(
                "SCP-style git_url must have a non-empty relative repository path after `:`".into(),
            ));
        }
        if let Some((userinfo, host)) = left.rsplit_once('@') {
            if userinfo.is_empty()
                || userinfo.contains(':')
                || userinfo.contains('@')
                || host.is_empty()
            {
                return Err(WorkspaceError::InvalidGitUrl(
                    "embedded password or invalid user@host in SCP-style git_url".into(),
                ));
            }
            return Ok(());
        }
    }

    Err(WorkspaceError::InvalidGitUrl(
        "expected a credential-free remote Git URL (https://, ssh://, git://, or git@host:org/repo.git)".into(),
    ))
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Project {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub workflow_id: String,
    pub memory_root: String,
    /// Shared memory pack slugs in descending priority order.
    #[serde(default)]
    pub memory_templates: Vec<String>,
    #[serde(default)]
    pub tracker_link: Option<crate::ProjectTrackerLink>,
    #[serde(default)]
    pub trust_project_pi: bool,
    #[serde(default)]
    pub trust_project_workflows: bool,
    #[serde(default)]
    pub strict_arch_blocking: bool,
    /// Post concise vendor-neutral `pr.comment` auto-replies on PR feedback pickup & remediation push
    /// (stamped with `<!-- factory:bot-reply -->` to prevent self-trigger loops; enabled by default — Phase D2 #11).
    #[serde(default = "default_true")]
    pub pr_auto_reply: bool,
    /// Optional project-level default target Harness Profile ID (overridden by stage-level `harness`,
    /// falling back to Persona preferences when `None`).
    #[serde(default)]
    pub default_harness_id: Option<String>,
    /// Optional project-level PR sensor/operations plugin profile ID (Phase D6; overridden by
    /// `Repository.pr_plugin_id`, falling back to `match_repos` rules / global default when `None`).
    #[serde(default)]
    pub pr_plugin_id: Option<String>,
    /// Optional project-level default Workflow v2 parameter values (merged over workflow defaults,
    /// overridden by Requirement/Run parameters — Track 2B / `fb-0960371b`).
    #[serde(default)]
    pub workflow_param_defaults: BTreeMap<String, WorkflowParamValue>,
    #[ts(type = "number")]
    pub created_at_ms: i64,
}

/// Per-repository review approval policy for explicit Active Merge (`POST /api/prs/{id}/merge`)
/// and future Auto-Merge Queue runs (Track 2A).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RepoApprovalPolicy {
    /// Allow merge when CI checks are green and `review_status` is `approved` or `none`
    /// (supports solo/personal repos where GitHub forbids self-approval while still blocking
    /// `changes_requested`, `review_required`, and failing/pending CI).
    #[default]
    AllowGreenWithoutReviewRule,
    /// Strictly require an explicit `approved` review in addition to green CI checks.
    RequireApproved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Repository {
    pub id: String,
    pub project_id: String,
    pub slug: String,
    /// Portable credential-free Git remote URL (e.g. `git@github.com:org/api.git`).
    /// Enables zero-setup managed bare mirror clones on remote worker nodes (RFC-006 §3.2).
    #[serde(default)]
    pub git_url: Option<String>,
    /// Portable path relative to a Project root directory (e.g. `api` or `services/api`),
    /// validated to forbid absolute paths and `..` traversal components (RFC-006 §3.2).
    #[serde(default)]
    pub rel_path: Option<String>,
    /// Legacy M1 single-node absolute checkout path (local fallback only; omitted when exporting
    /// with `--redact-paths`).
    #[serde(default)]
    pub local_path: String,
    pub default_branch: String,
    pub arch_role: String,
    /// Optional repo-relative paths (e.g. `AGENTS.md`, `docs/adr/`, `.factory/memory/`) indexed
    /// read-only into FTS5 and editable strictly inside an open Change PR worktree (RFC-004 §8.2).
    #[serde(default)]
    pub in_repo_memory_paths: Vec<String>,
    /// Per-repository PR review approval requirement for Active Merge (Track 2A).
    #[serde(default)]
    pub approval_policy: RepoApprovalPolicy,
    /// Per-repository delivery mode (`auto` | `remote_pr` | `local_merge` | `local_branch` — Track 2B / `fb-1bbd62e1`).
    #[serde(default)]
    pub delivery_mode: RepositoryDeliveryMode,
    /// Optional repository-level PR sensor/operations plugin profile ID override (Phase D6;
    /// takes highest precedence over Project binding, `match_repos`, and global default).
    #[serde(default)]
    pub pr_plugin_id: Option<String>,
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
    /// Optional default root directory containing Project checkouts on this Node (RFC-006 §3.2).
    #[serde(default)]
    pub projects_root: Option<String>,
    /// Optional per-Node concurrent `kind: harness` stage ceiling summed across all Runs (RFC-006 §5.1).
    #[serde(default)]
    pub max_concurrent_stages: Option<u32>,
    /// Harness profile IDs advertised by this Node (empty means all locally ready profiles).
    #[serde(default)]
    pub provided_harnesses: Vec<String>,
    pub health: NodeHealth,
}

/// Logical fleet grouping of worker `Node`s sharing a harness allowlist and optional work/projects
/// root paths (Phase C + Phase D2).
///
/// Effective harnesses on a Node within a NodeGroup are the intersection of
/// `NodeGroup.provided_harnesses` (empty = all) and `Node.provided_harnesses` (empty = all).
/// Effective `work_root` resolves in order: explicit `Node.work_root` -> `NodeGroup.work_root`
/// (conflicting values across multiple groups for the same node are rejected) -> daemon default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NodeGroup {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub node_ids: Vec<NodeId>,
    /// Allowlist of harness profile IDs permitted by this NodeGroup (empty = all profiles).
    #[serde(default)]
    pub provided_harnesses: Vec<String>,
    /// Optional shared local work path for worktrees, managed bare mirrors, stage bundles, and tmp dirs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work_root: Option<String>,
    /// Optional shared default root directory containing Project checkouts on nodes in this group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub projects_root: Option<String>,
}

/// Source tier that supplied an effective resolved Node path (`work_root` or `projects_root`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum NodePathSource {
    Node,
    NodeGroup,
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EffectiveNodePaths {
    pub work_root: String,
    pub work_root_source: NodePathSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub projects_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub projects_root_source: Option<NodePathSource>,
}

pub fn normalize_optional_node_path(
    raw: Option<String>,
    field: &str,
) -> Result<Option<String>, String> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 1024 {
        return Err(format!("{field} exceeds 1024 characters"));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(format!("{field} must not contain control characters"));
    }
    if trimmed.starts_with('~') {
        return Err(format!(
            "{field} must be an absolute path (expand `~` to your full home directory path)"
        ));
    }
    let path = std::path::Path::new(trimmed);
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!(
            "{field} must be an absolute path without `..` traversal"
        ));
    }
    Ok(Some(trimmed.to_string()))
}

/// Reject conflicting non-empty `work_root` (or `projects_root`) definitions when a single `Node`
/// belongs to multiple `NodeGroup`s (Phase D2 locked invariant).
pub fn validate_node_group_path_conflicts(groups: &[NodeGroup]) -> Result<(), String> {
    let mut work_by_node: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    let mut proj_by_node: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for g in groups {
        let g_work = g
            .work_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let g_proj = g
            .projects_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        for nid in &g.node_ids {
            if let Some(wr) = g_work {
                if let Some((prev_gid, prev_wr)) = work_by_node.get(nid.as_str()) {
                    if *prev_wr != wr {
                        return Err(format!(
                            "node `{}` belongs to multiple node groups with conflicting work_root: `{prev_gid}` (`{prev_wr}`) vs `{}` (`{wr}`)",
                            nid.as_str(),
                            g.id
                        ));
                    }
                } else {
                    work_by_node.insert(nid.as_str(), (g.id.as_str(), wr));
                }
            }
            if let Some(pr) = g_proj {
                if let Some((prev_gid, prev_pr)) = proj_by_node.get(nid.as_str()) {
                    if *prev_pr != pr {
                        return Err(format!(
                            "node `{}` belongs to multiple node groups with conflicting projects_root: `{prev_gid}` (`{prev_pr}`) vs `{}` (`{pr}`)",
                            nid.as_str(),
                            g.id
                        ));
                    }
                } else {
                    proj_by_node.insert(nid.as_str(), (g.id.as_str(), pr));
                }
            }
        }
    }
    Ok(())
}

/// Resolve the effective `work_root` and `projects_root` for `node`:
/// 1. Explicit non-empty override on `node`
/// 2. `NodeGroup` definition (fail-closed if multiple groups conflict for this node)
/// 3. `default_work_root` fallback (for `work_root`) / `None` (for `projects_root`).
pub fn resolve_effective_node_paths(
    node: &Node,
    groups: &[NodeGroup],
    default_work_root: &str,
) -> Result<EffectiveNodePaths, String> {
    let member_groups: Vec<&NodeGroup> = groups
        .iter()
        .filter(|g| g.node_ids.iter().any(|nid| nid == &node.id))
        .collect();

    let mut group_work: Option<(&str, &str)> = None;
    let mut group_proj: Option<(&str, &str)> = None;
    for g in &member_groups {
        if let Some(wr) = g
            .work_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some((prev_id, prev_wr)) = group_work {
                if prev_wr != wr {
                    return Err(format!(
                        "node `{}` has conflicting NodeGroup work_root definitions: `{prev_id}` (`{prev_wr}`) vs `{}` (`{wr}`)",
                        node.id.as_str(),
                        g.id
                    ));
                }
            } else {
                group_work = Some((g.id.as_str(), wr));
            }
        }
        if let Some(pr) = g
            .projects_root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some((prev_id, prev_pr)) = group_proj {
                if prev_pr != pr {
                    return Err(format!(
                        "node `{}` has conflicting NodeGroup projects_root definitions: `{prev_id}` (`{prev_pr}`) vs `{}` (`{pr}`)",
                        node.id.as_str(),
                        g.id
                    ));
                }
            } else {
                group_proj = Some((g.id.as_str(), pr));
            }
        }
    }

    let node_work = node.work_root.trim();
    let (work_root, work_root_source) = if !node_work.is_empty() {
        (node_work.to_string(), NodePathSource::Node)
    } else if let Some((_, gwr)) = group_work {
        (gwr.to_string(), NodePathSource::NodeGroup)
    } else {
        (
            default_work_root.trim().to_string(),
            NodePathSource::Default,
        )
    };

    let node_proj = node
        .projects_root
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (projects_root, projects_root_source) = if let Some(np) = node_proj {
        (Some(np.to_string()), Some(NodePathSource::Node))
    } else if let Some((_, gpr)) = group_proj {
        (Some(gpr.to_string()), Some(NodePathSource::NodeGroup))
    } else {
        (None, None)
    };

    Ok(EffectiveNodePaths {
        work_root,
        work_root_source,
        projects_root,
        projects_root_source,
    })
}

pub fn validate_and_normalize_node_group(mut group: NodeGroup) -> Result<NodeGroup, String> {
    group.id = group.id.trim().to_string();
    crate::persona::validate_safe_domain_id(&group.id, "node_group.id")?;
    group.name = group.name.trim().to_string();
    if group.name.is_empty() || group.name.len() > 120 {
        return Err("node_group.name must be 1..=120 non-empty characters".into());
    }
    group.description = group.description.trim().to_string();
    if group.description.len() > 1_000 {
        return Err("node_group.description exceeds 1000 characters".into());
    }
    let mut norm_nodes = Vec::with_capacity(group.node_ids.len());
    for raw in group.node_ids {
        let nid = raw.0.trim().to_string();
        if nid.is_empty() {
            continue;
        }
        crate::persona::validate_safe_domain_id(&nid, "node_group.node_ids[]")?;
        if !norm_nodes.iter().any(|n: &NodeId| n.0 == nid) {
            norm_nodes.push(NodeId(nid));
        }
    }
    group.node_ids = norm_nodes;

    let mut norm_harnesses = Vec::with_capacity(group.provided_harnesses.len());
    for raw in group.provided_harnesses {
        let hid = raw.trim().to_string();
        if hid.is_empty() {
            continue;
        }
        crate::persona::validate_safe_domain_id(&hid, "node_group.provided_harnesses[]")?;
        if !norm_harnesses.iter().any(|h| h == &hid) {
            norm_harnesses.push(hid);
        }
    }
    group.provided_harnesses = norm_harnesses;
    group.work_root = normalize_optional_node_path(group.work_root, "node_group.work_root")?;
    group.projects_root =
        normalize_optional_node_path(group.projects_root, "node_group.projects_root")?;
    Ok(group)
}

/// Effective harness allowlist resulting from intersecting an optional `NodeGroup` allowlist
/// with a concrete `Node` allowlist (`All` = unrestricted; `Only(vec)` = strict subset, where
/// `Only([])` represents a disjoint empty intersection permitting ZERO harnesses!).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectiveHarnessAllowlist {
    All,
    Only(Vec<String>),
}

impl EffectiveHarnessAllowlist {
    pub fn compute(node: Option<&Node>, group: Option<&NodeGroup>) -> Self {
        let node_list = node
            .map(|n| n.provided_harnesses.as_slice())
            .filter(|l| !l.is_empty());
        let group_list = group
            .map(|g| g.provided_harnesses.as_slice())
            .filter(|l| !l.is_empty());
        match (node_list, group_list) {
            (None, None) => Self::All,
            (Some(n), None) => Self::Only(n.to_vec()),
            (None, Some(g)) => Self::Only(g.to_vec()),
            (Some(n), Some(g)) => {
                let mut inter: Vec<String> = n
                    .iter()
                    .filter(|h| g.iter().any(|gh| gh == *h))
                    .cloned()
                    .collect();
                inter.sort();
                inter.dedup();
                Self::Only(inter)
            }
        }
    }

    pub fn allows(&self, harness_id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(list) => list.iter().any(|h| h == harness_id),
        }
    }
}

/// Explicit per-(Node, Project) root directory mapping (RFC-006 §3.2, Tier 2 resolution).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NodeProjectRoot {
    pub node_id: NodeId,
    pub project_id: String,
    pub root_path: String,
}

/// Explicit per-(Node, Repository) checkout override (RFC-006 §3.2, Tier 1 resolution).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NodeRepoOverride {
    pub node_id: NodeId,
    pub repo_id: String,
    pub repo_path: String,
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
pub enum RequirementWorkKind {
    #[default]
    Story,
    Feature,
    Improvement,
    Bug,
    Refactor,
    Spike,
    Docs,
}

impl RequirementWorkKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Story => "story",
            Self::Feature => "feature",
            Self::Improvement => "improvement",
            Self::Bug => "bug",
            Self::Refactor => "refactor",
            Self::Spike => "spike",
            Self::Docs => "docs",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "story" | "user-story" | "user_story" | "epic" => Some(Self::Story),
            "feature" | "feat" => Some(Self::Feature),
            "improvement" | "enhancement" | "polish" | "chore" => Some(Self::Improvement),
            "bug" | "defect" | "fix" | "bugfix" | "regression" => Some(Self::Bug),
            "refactor" | "refactoring" | "cleanup" | "tech-debt" | "tech_debt" => {
                Some(Self::Refactor)
            }
            "spike" | "research" | "investigation" | "rfc" => Some(Self::Spike),
            "docs" | "doc" | "documentation" => Some(Self::Docs),
            _ => None,
        }
    }

    /// Infer a work type from tracker/requirement labels using deterministic precedence.
    pub fn infer_from_labels(labels: &[String]) -> Option<Self> {
        let lower: Vec<String> = labels
            .iter()
            .map(|l| l.trim().to_ascii_lowercase())
            .collect();
        let has_any = |needles: &[&str]| {
            lower.iter().any(|lbl| {
                needles.iter().any(|n| {
                    lbl == n
                        || lbl.strip_prefix("type:").is_some_and(|s| s == *n)
                        || lbl.strip_prefix("kind:").is_some_and(|s| s == *n)
                })
            })
        };
        if has_any(&["bug", "defect", "bugfix", "regression"]) {
            return Some(Self::Bug);
        }
        if has_any(&["improvement", "enhancement", "polish"]) {
            return Some(Self::Improvement);
        }
        if has_any(&["feature", "feat"]) {
            return Some(Self::Feature);
        }
        if has_any(&["refactor", "refactoring", "tech-debt", "tech_debt"]) {
            return Some(Self::Refactor);
        }
        if has_any(&["spike", "research", "investigation", "rfc"]) {
            return Some(Self::Spike);
        }
        if has_any(&["docs", "doc", "documentation"]) {
            return Some(Self::Docs);
        }
        if has_any(&["story", "user-story", "user_story", "epic"]) {
            return Some(Self::Story);
        }
        None
    }

    pub fn recommended_workflow_id(&self) -> &'static str {
        match self {
            Self::Story | Self::Feature => "feature-sdlc-v2",
            Self::Improvement | Self::Bug => "bugfix-fast-v2",
            Self::Refactor => "refactor-stacked-v2",
            Self::Spike => "research-spike-v2",
            Self::Docs => "doc-sync-v2",
        }
    }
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
    pub work_kind: RequirementWorkKind,
    #[serde(default)]
    pub priority: RequirementPriority,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub preferred_workflow_id: Option<String>,
    /// Optional preferred Workflow v2 parameter overrides for this Requirement (Track 2B).
    #[serde(default)]
    pub preferred_workflow_params: BTreeMap<String, WorkflowParamValue>,
    #[serde(default)]
    pub preferred_harness_id: Option<String>,
    #[serde(default)]
    pub external_metadata_json: Option<String>,
    #[ts(type = "number")]
    pub created_at_ms: i64,
    // Synthetic requirement removed with its last ephemeral run.
    #[serde(default)]
    pub ephemeral: bool,
}

/// Operator-authored note attached to a Run (feedback `fb-37dc8f1d`).
///
/// Operators can add comments from any human gate (and from the Run detail view at any time).
/// Every later harness stage for that Run receives all of its comments appended to the stage
/// prompt as an `## Operator Comments` section, so human guidance written mid-Run is carried into
/// subsequent LLM stages without editing the Requirement itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RunComment {
    pub id: String,
    pub run_id: String,
    pub requirement_id: String,
    /// Stage the operator was looking at when writing the comment (if any).
    #[serde(default)]
    pub stage_id: Option<String>,
    /// Stage attempt the operator was looking at when writing the comment (if any).
    #[serde(default)]
    pub attempt_id: Option<String>,
    pub body: String,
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

#[cfg(test)]
mod work_kind_tests {
    use super::*;

    #[test]
    fn requirement_work_kind_parses_all_seven_variants_and_aliases() {
        assert_eq!(
            RequirementWorkKind::parse_str("story"),
            Some(RequirementWorkKind::Story)
        );
        assert_eq!(
            RequirementWorkKind::parse_str("feature"),
            Some(RequirementWorkKind::Feature)
        );
        assert_eq!(
            RequirementWorkKind::parse_str("improvement"),
            Some(RequirementWorkKind::Improvement)
        );
        assert_eq!(
            RequirementWorkKind::parse_str("enhancement"),
            Some(RequirementWorkKind::Improvement)
        );
        assert_eq!(
            RequirementWorkKind::parse_str("bug"),
            Some(RequirementWorkKind::Bug)
        );
        assert_eq!(
            RequirementWorkKind::parse_str("refactor"),
            Some(RequirementWorkKind::Refactor)
        );
        assert_eq!(
            RequirementWorkKind::parse_str("spike"),
            Some(RequirementWorkKind::Spike)
        );
        assert_eq!(
            RequirementWorkKind::parse_str("docs"),
            Some(RequirementWorkKind::Docs)
        );
        assert_eq!(RequirementWorkKind::parse_str("unknown"), None);
    }

    #[test]
    fn requirement_work_kind_infers_from_labels_with_deterministic_precedence() {
        assert_eq!(
            RequirementWorkKind::infer_from_labels(&["type:bug".into(), "feature".into()]),
            Some(RequirementWorkKind::Bug)
        );
        assert_eq!(
            RequirementWorkKind::infer_from_labels(&["enhancement".into()]),
            Some(RequirementWorkKind::Improvement)
        );
        assert_eq!(
            RequirementWorkKind::infer_from_labels(&["kind:feature".into()]),
            Some(RequirementWorkKind::Feature)
        );
        assert_eq!(
            RequirementWorkKind::infer_from_labels(&["documentation".into()]),
            Some(RequirementWorkKind::Docs)
        );
        assert_eq!(
            RequirementWorkKind::infer_from_labels(&["backend".into()]),
            None
        );
    }

    #[test]
    fn requirement_work_kind_recommends_expected_default_workflows() {
        assert_eq!(
            RequirementWorkKind::Story.recommended_workflow_id(),
            "feature-sdlc-v2"
        );
        assert_eq!(
            RequirementWorkKind::Feature.recommended_workflow_id(),
            "feature-sdlc-v2"
        );
        assert_eq!(
            RequirementWorkKind::Improvement.recommended_workflow_id(),
            "bugfix-fast-v2"
        );
        assert_eq!(
            RequirementWorkKind::Bug.recommended_workflow_id(),
            "bugfix-fast-v2"
        );
        assert_eq!(
            RequirementWorkKind::Refactor.recommended_workflow_id(),
            "refactor-stacked-v2"
        );
        assert_eq!(
            RequirementWorkKind::Spike.recommended_workflow_id(),
            "research-spike-v2"
        );
        assert_eq!(
            RequirementWorkKind::Docs.recommended_workflow_id(),
            "doc-sync-v2"
        );
    }
}
