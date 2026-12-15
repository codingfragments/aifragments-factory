use std::path::{Path, PathBuf};
use std::time::Duration;

use factory_domain::{RepoWorktree, Repository, RequirementWorkspace};
use factory_memory::{ChangedFileContent, TopologyConfig};
use factory_transport::NodeTransport;
use serde::{Deserialize, Serialize};

use crate::error::{EngineError, EngineResult};

const GIT_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum size per changed file loaded into memory for Cross-Architecture rule evaluation (256 KiB).
const MAX_CHECKED_FILE_BYTES: usize = 256 * 1024;
/// Maximum unified diff size captured per repository (512 KiB).
const MAX_DIFF_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceManifest {
    pub project_slug: String,
    pub requirement_id: String,
    pub requirement_slug: String,
    pub repos: Vec<WorkspaceManifestRepo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceManifestRepo {
    pub repo_id: String,
    pub slug: String,
    pub path: String,
    pub branch: String,
    pub base_ref: String,
    pub merge_order: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoDiffSnapshot {
    pub repo_id: String,
    pub repo_slug: String,
    pub changed_paths: Vec<String>,
    pub unified_diff: String,
    pub diff_truncated: bool,
    pub changed_files: Vec<ChangedFileContent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceDiffReport {
    pub repos: Vec<RepoDiffSnapshot>,
}

impl WorkspaceDiffReport {
    pub fn all_changed_files(&self) -> Vec<ChangedFileContent> {
        self.repos
            .iter()
            .flat_map(|r| r.changed_files.iter().cloned())
            .collect()
    }

    pub fn dirty_repo_slugs(&self) -> Vec<String> {
        self.repos
            .iter()
            .filter(|r| !r.changed_paths.is_empty())
            .map(|r| r.repo_slug.clone())
            .collect()
    }
}

/// Manages isolated per-requirement Git worktrees strictly over `NodeTransport`
/// (works identically on local M1 and one-way SSH M2 nodes).
pub struct WorktreeManager {
    work_root: PathBuf,
}

impl WorktreeManager {
    pub fn new(work_root: PathBuf) -> Self {
        Self { work_root }
    }

    /// Create (or idempotently reuse) isolated per-repo git worktrees under:
    /// `<work_root>/worktrees/<project_slug>/<req_id>/repos/<repo_slug>/`
    /// on branch `factory/<req_slug>` off each repo's `default_branch`.
    ///
    /// Rolls back newly created worktrees if a subsequent repo in a multi-repo requirement fails.
    pub async fn prepare_workspace(
        &self,
        transport: &dyn NodeTransport,
        project_slug: &str,
        req_id: &str,
        req_slug: &str,
        repos: &[Repository],
        topology: Option<&TopologyConfig>,
    ) -> EngineResult<RequirementWorkspace> {
        validate_safe_slug("project_slug", project_slug)?;
        validate_safe_slug("req_id", req_id)?;
        validate_safe_slug("req_slug", req_slug)?;
        if repos.is_empty() {
            return Err(EngineError::Workspace(
                factory_domain::WorkspaceError::EmptyRepos,
            ));
        }

        let ws_root = self
            .work_root
            .join("worktrees")
            .join(project_slug)
            .join(req_id);
        let repos_parent = ws_root.join("repos");
        transport.ensure_dir(&repos_parent).await?;

        let branch = format!("factory/{req_slug}");
        let mut created_for_rollback: Vec<(String, PathBuf)> = Vec::new();
        let mut worktrees = Vec::with_capacity(repos.len());
        let mut manifest_repos = Vec::with_capacity(repos.len());

        for repo in repos {
            validate_safe_slug("repo.slug", &repo.slug)?;
            validate_git_ref("repo.default_branch", &repo.default_branch)?;

            let wt_path = repos_parent.join(&repo.slug);
            let wt_str = wt_path.to_string_lossy().into_owned();
            let already_exists = transport.path_exists(&wt_path.join(".git")).await?;

            if already_exists {
                // Verify existing worktree is on the expected branch
                let cur = transport
                    .exec(
                        &[
                            "git".into(),
                            "-C".into(),
                            wt_str.clone(),
                            "rev-parse".into(),
                            "--abbrev-ref".into(),
                            "HEAD".into(),
                        ],
                        None,
                        GIT_TIMEOUT,
                    )
                    .await?;
                if cur.exit_code != 0 || cur.stdout.trim() != branch {
                    self.rollback_created(transport, &created_for_rollback)
                        .await;
                    return Err(EngineError::GitFailed {
                        repo: repo.slug.clone(),
                        message: format!(
                            "existing worktree at `{wt_str}` is on branch `{}`, expected `{branch}`",
                            cur.stdout.trim()
                        ),
                    });
                }
            } else {
                // Check if branch already exists in the source repo
                let branch_check = transport
                    .exec(
                        &[
                            "git".into(),
                            "-C".into(),
                            repo.local_path.clone(),
                            "show-ref".into(),
                            "--verify".into(),
                            "--quiet".into(),
                            format!("refs/heads/{branch}"),
                        ],
                        None,
                        GIT_TIMEOUT,
                    )
                    .await?;

                let add_cmd = if branch_check.exit_code == 0 {
                    vec![
                        "git".into(),
                        "-C".into(),
                        repo.local_path.clone(),
                        "worktree".into(),
                        "add".into(),
                        wt_str.clone(),
                        branch.clone(),
                    ]
                } else {
                    vec![
                        "git".into(),
                        "-C".into(),
                        repo.local_path.clone(),
                        "worktree".into(),
                        "add".into(),
                        "-b".into(),
                        branch.clone(),
                        wt_str.clone(),
                        repo.default_branch.clone(),
                    ]
                };

                let add_out = transport.exec(&add_cmd, None, GIT_TIMEOUT).await?;
                if add_out.exit_code != 0 {
                    self.rollback_created(transport, &created_for_rollback)
                        .await;
                    return Err(EngineError::GitFailed {
                        repo: repo.slug.clone(),
                        message: add_out.stderr.trim().to_string(),
                    });
                }
                created_for_rollback.push((repo.local_path.clone(), wt_path.clone()));
            }

            let merge_order = topology
                .map(|t| t.merge_order_for(&repo.slug))
                .unwrap_or(u32::MAX);
            manifest_repos.push(WorkspaceManifestRepo {
                repo_id: repo.id.clone(),
                slug: repo.slug.clone(),
                path: wt_str.clone(),
                branch: branch.clone(),
                base_ref: repo.default_branch.clone(),
                merge_order,
            });
            worktrees.push(RepoWorktree {
                repo_id: repo.id.clone(),
                slug: repo.slug.clone(),
                path: wt_str,
                branch: branch.clone(),
                base_ref: repo.default_branch.clone(),
            });
        }

        let workspace = RequirementWorkspace::new(ws_root.to_string_lossy(), worktrees)?;

        manifest_repos.sort_by_key(|r| (r.merge_order, r.slug.clone()));
        let manifest = WorkspaceManifest {
            project_slug: project_slug.to_string(),
            requirement_id: req_id.to_string(),
            requirement_slug: req_slug.to_string(),
            repos: manifest_repos,
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        transport
            .write_file_atomic(&ws_root.join(".factory-workspace.json"), &manifest_bytes)
            .await?;

        Ok(workspace)
    }

    async fn rollback_created(&self, transport: &dyn NodeTransport, created: &[(String, PathBuf)]) {
        for (repo_path, wt_path) in created.iter().rev() {
            let _ = transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        repo_path.clone(),
                        "worktree".into(),
                        "remove".into(),
                        "--force".into(),
                        wt_path.to_string_lossy().into_owned(),
                    ],
                    None,
                    GIT_TIMEOUT,
                )
                .await;
        }
    }

    /// Collect per-repository changed files & bounded unified diffs across the entire workspace
    /// (both committed changes since `base_ref` and uncommitted/untracked edits in the worktree).
    pub async fn collect_workspace_diffs(
        &self,
        transport: &dyn NodeTransport,
        workspace: &RequirementWorkspace,
    ) -> EngineResult<WorkspaceDiffReport> {
        workspace.validate()?;
        let mut snapshots = Vec::with_capacity(workspace.repos.len());

        for wt in &workspace.repos {
            validate_git_ref("wt.base_ref", &wt.base_ref)?;

            // Tracked changes relative to base_ref (covers both committed branch work & unstaged edits)
            let diff_names = transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        wt.path.clone(),
                        "diff".into(),
                        "--name-only".into(),
                        wt.base_ref.clone(),
                    ],
                    None,
                    GIT_TIMEOUT,
                )
                .await?;
            if diff_names.exit_code != 0 {
                return Err(EngineError::GitFailed {
                    repo: wt.slug.clone(),
                    message: diff_names.stderr.trim().to_string(),
                });
            }

            // Untracked non-ignored files
            let untracked = transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        wt.path.clone(),
                        "ls-files".into(),
                        "--others".into(),
                        "--exclude-standard".into(),
                    ],
                    None,
                    GIT_TIMEOUT,
                )
                .await?;

            let mut path_set = std::collections::BTreeSet::new();
            for line in diff_names.stdout.lines().chain(untracked.stdout.lines()) {
                let trimmed = line.trim();
                if !trimmed.is_empty() && is_safe_rel_path(trimmed) {
                    path_set.insert(trimmed.to_string());
                }
            }
            let changed_paths: Vec<String> = path_set.into_iter().collect();

            let diff_out = transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        wt.path.clone(),
                        "diff".into(),
                        wt.base_ref.clone(),
                    ],
                    None,
                    GIT_TIMEOUT,
                )
                .await?;
            let (unified_diff, diff_truncated) = if diff_out.stdout.len() > MAX_DIFF_BYTES {
                let mut cut = MAX_DIFF_BYTES;
                while !diff_out.stdout.is_char_boundary(cut) {
                    cut -= 1;
                }
                (
                    format!("{}\n…[diff truncated]", &diff_out.stdout[..cut]),
                    true,
                )
            } else {
                (diff_out.stdout, false)
            };

            let mut changed_files = Vec::new();
            for rel in &changed_paths {
                let abs = Path::new(&wt.path).join(rel);
                if let Ok((_, bytes)) = transport.read_from_offset(&abs, 0).await
                    && !bytes.is_empty()
                    && bytes.len() <= MAX_CHECKED_FILE_BYTES
                    && let Ok(text) = String::from_utf8(bytes)
                {
                    changed_files.push(ChangedFileContent {
                        repo_slug: wt.slug.clone(),
                        rel_path: rel.clone(),
                        content: text,
                    });
                }
            }

            snapshots.push(RepoDiffSnapshot {
                repo_id: wt.repo_id.clone(),
                repo_slug: wt.slug.clone(),
                changed_paths,
                unified_diff,
                diff_truncated,
                changed_files,
            });
        }

        Ok(WorkspaceDiffReport { repos: snapshots })
    }

    /// Cleanly remove all git worktrees belonging to a requirement workspace.
    pub async fn cleanup_workspace(
        &self,
        transport: &dyn NodeTransport,
        workspace: &RequirementWorkspace,
        repos: &[Repository],
    ) -> EngineResult<()> {
        for wt in &workspace.repos {
            let Some(source_repo) = repos.iter().find(|r| r.id == wt.repo_id) else {
                continue;
            };
            let out = transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        source_repo.local_path.clone(),
                        "worktree".into(),
                        "remove".into(),
                        "--force".into(),
                        wt.path.clone(),
                    ],
                    None,
                    GIT_TIMEOUT,
                )
                .await?;
            if out.exit_code != 0 {
                return Err(EngineError::GitFailed {
                    repo: wt.slug.clone(),
                    message: out.stderr.trim().to_string(),
                });
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_safe_slug(field: &'static str, value: &str) -> EngineResult<()> {
    if value.is_empty()
        || value.len() > 128
        || value.starts_with('-')
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(EngineError::InvalidIdentifier {
            field,
            value: value.to_string(),
            reason: "must match [A-Za-z0-9_][A-Za-z0-9_-]{0,127}".into(),
        });
    }
    Ok(())
}

fn validate_git_ref(field: &'static str, value: &str) -> EngineResult<()> {
    if value.is_empty()
        || value.starts_with('-')
        || value.contains("..")
        || value.contains('\0')
        || value != value.trim()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/' | b'.'))
    {
        return Err(EngineError::InvalidIdentifier {
            field,
            value: value.to_string(),
            reason: "invalid git ref".into(),
        });
    }
    Ok(())
}

fn is_safe_rel_path(rel: &str) -> bool {
    !rel.starts_with('/')
        && !rel.starts_with('\\')
        && rel
            .split(['/', '\\'])
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}
