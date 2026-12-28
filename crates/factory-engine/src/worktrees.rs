use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use factory_domain::{
    Node, NodeProjectRoot, NodeRepoOverride, Project, RepoWorktree, Repository,
    RequirementWorkspace, WorkspaceError,
};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangedPathKind {
    ModifiedOrAdded,
    Deleted,
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedPathEntry {
    pub repo_slug: String,
    pub rel_path: String,
    pub kind: ChangedPathKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoDiffSnapshot {
    pub repo_id: String,
    pub repo_slug: String,
    pub changed_paths: Vec<String>,
    pub changed_entries: Vec<ChangedPathEntry>,
    pub unified_diff: String,
    pub diff_truncated: bool,
    pub changed_files: Vec<ChangedFileContent>,
    /// Files whose contents could not be inspected for Cross-Arch rules (oversized, non-UTF-8, or read failure).
    pub incomplete_coverage_reasons: Vec<String>,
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

    pub fn all_changed_entries(&self) -> Vec<ChangedPathEntry> {
        self.repos
            .iter()
            .flat_map(|r| r.changed_entries.iter().cloned())
            .collect()
    }

    pub fn incomplete_coverage_reasons(&self) -> Vec<String> {
        self.repos
            .iter()
            .flat_map(|r| r.incomplete_coverage_reasons.iter().cloned())
            .collect()
    }

    pub fn dirty_repo_slugs(&self) -> Vec<String> {
        self.repos
            .iter()
            .filter(|r| !r.changed_entries.is_empty())
            .map(|r| r.repo_slug.clone())
            .collect()
    }
}

/// Newly created workspace resources owned strictly by a single preparation call, used for
/// clean compensation on persistence conflict without ever deleting pre-existing reused worktrees
/// or pre-existing Git branches (Phase D P1 #3).
#[derive(Debug, Clone, Default)]
pub struct NewlyCreatedWorkspaceResources {
    pub worktrees: Vec<(String, PathBuf)>,
    pub branches: Vec<(String, String)>,
}

impl NewlyCreatedWorkspaceResources {
    pub fn is_empty(&self) -> bool {
        self.worktrees.is_empty() && self.branches.is_empty()
    }
}

/// Manages isolated per-requirement Git worktrees strictly over `NodeTransport`.
pub struct WorktreeManager {
    work_root: PathBuf,
}

impl WorktreeManager {
    pub fn new(work_root: PathBuf) -> Self {
        Self { work_root }
    }

    /// Build a validated planned `RequirementWorkspace` descriptor WITHOUT touching the filesystem
    /// or creating any git worktrees (used when a Run parks at an initial `kind: human` stage such
    /// as `enqueue` with `runs.workspace_materialized = 0` — RFC-006 §2.1).
    pub fn plan_workspace_descriptor(
        &self,
        project_slug: &str,
        req_id: &str,
        req_slug: &str,
        repos: &[Repository],
    ) -> EngineResult<RequirementWorkspace> {
        validate_safe_slug("project_slug", project_slug)?;
        validate_safe_slug("req_id", req_id)?;
        validate_safe_slug("req_slug", req_slug)?;
        if repos.is_empty() {
            return Err(EngineError::Workspace(WorkspaceError::EmptyRepos));
        }

        let mut seen_ids = BTreeSet::new();
        let mut seen_slugs = BTreeSet::new();
        for repo in repos {
            validate_safe_slug("repo.slug", &repo.slug)?;
            validate_git_ref("repo.base_ref", &repo.default_branch)?;
            if !seen_ids.insert(repo.id.as_str()) {
                return Err(EngineError::Workspace(WorkspaceError::DuplicateRepoId(
                    repo.id.clone(),
                )));
            }
            if !seen_slugs.insert(repo.slug.as_str()) {
                return Err(EngineError::Workspace(WorkspaceError::DuplicateRepoSlug(
                    repo.slug.clone(),
                )));
            }
        }

        let ws_root = self
            .work_root
            .join("worktrees")
            .join(project_slug)
            .join(req_id);
        let repos_parent = ws_root.join("repos");
        let branch = format!("factory/{req_slug}");
        let mut worktrees = Vec::with_capacity(repos.len());
        for repo in repos {
            let wt_path = repos_parent.join(&repo.slug);
            worktrees.push(RepoWorktree {
                repo_id: repo.id.clone(),
                slug: repo.slug.clone(),
                path: wt_path.to_string_lossy().into_owned(),
                branch: branch.clone(),
                base_ref: repo.default_branch.clone(),
            });
        }
        Ok(RequirementWorkspace::new(
            ws_root.to_string_lossy().into_owned(),
            worktrees,
        )?)
    }

    /// Clean up outer git worktrees ONLY when `workspace_materialized` is true (safe no-op for runs
    /// cancelled while parked at `enqueue` with `workspace_materialized = false` — RFC-006 §2.1).
    pub async fn cleanup_workspace_if_materialized(
        &self,
        transport: &dyn NodeTransport,
        workspace: &RequirementWorkspace,
        repos: &[Repository],
        workspace_materialized: bool,
    ) -> EngineResult<()> {
        if !workspace_materialized {
            return Ok(());
        }
        self.cleanup_workspace(transport, workspace, repos).await
    }

    /// Clean up isolated git worktrees using unified 5-tier `NodeRepoResolver` resolution on `node`
    /// so teardown/pruning targets the exact resolved `git_dir` (including managed bare mirrors — RFC-006 §3.3).
    #[allow(clippy::too_many_arguments)]
    pub async fn cleanup_workspace_on_node(
        &self,
        transport: &dyn NodeTransport,
        node: &Node,
        project: &Project,
        workspace: &RequirementWorkspace,
        repos: &[Repository],
        node_project_roots: &[NodeProjectRoot],
        node_repo_overrides: &[NodeRepoOverride],
        workspace_materialized: bool,
    ) -> EngineResult<()> {
        if !workspace_materialized {
            return Ok(());
        }
        let mut resolved_repos = Vec::with_capacity(repos.len());
        for repo in repos {
            let resolved = crate::repo_resolver::NodeRepoResolver::resolve(
                node,
                project,
                repo,
                node_project_roots,
                node_repo_overrides,
            )?;
            let mut eff = repo.clone();
            eff.local_path = resolved.git_dir;
            resolved_repos.push(eff);
        }
        self.cleanup_workspace(transport, workspace, &resolved_repos)
            .await
    }

    /// Create (or idempotently reuse) isolated per-repo git worktrees under:
    /// `<work_root>/worktrees/<project_slug>/<req_id>/repos/<repo_slug>/`
    /// on branch `factory/<req_slug>` off each repo's `default_branch`.
    ///
    /// - Validates ALL repositories (slugs, refs, uniqueness) BEFORE mutating any repo (P1 #4).
    /// - Routes every subsequent error (git, transport, workspace validation, manifest write)
    ///   through rollback, removing newly created worktrees and surfacing cleanup errors.
    ///
    /// Prepare isolated git worktrees using unified 5-tier `NodeRepoResolver` resolution on `node`
    /// (initializing & refreshing managed bare mirrors with explicit refspec when Tier 4 triggers — RFC-006 §3.3).
    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_workspace_on_node(
        &self,
        transport: &dyn NodeTransport,
        node: &Node,
        project: &Project,
        req_id: &str,
        req_slug: &str,
        repos: &[Repository],
        node_project_roots: &[NodeProjectRoot],
        node_repo_overrides: &[NodeRepoOverride],
        topology: Option<&TopologyConfig>,
        base_ref_overrides: &std::collections::BTreeMap<String, String>,
    ) -> EngineResult<(RequirementWorkspace, NewlyCreatedWorkspaceResources)> {
        let mut resolved_repos = Vec::with_capacity(repos.len());
        let mut effective_overrides = base_ref_overrides.clone();
        for repo in repos {
            let resolved = crate::repo_resolver::NodeRepoResolver::resolve(
                node,
                project,
                repo,
                node_project_roots,
                node_repo_overrides,
            )?;
            let required_sha = base_ref_overrides.get(&repo.id).map(String::as_str);
            crate::repo_resolver::NodeRepoResolver::ensure_mirror_ready(
                transport,
                &resolved,
                required_sha,
            )
            .await?;
            // For managed mirrors without an explicit stacked parent SHA override, branch off `refs/remotes/origin/<default_branch>`.
            effective_overrides
                .entry(repo.id.clone())
                .or_insert_with(|| resolved.base_ref.clone());
            let mut eff_repo = repo.clone();
            eff_repo.local_path = resolved.git_dir;
            resolved_repos.push(eff_repo);
        }
        self.prepare_workspace_with_base_overrides_tracked(
            transport,
            &project.slug,
            req_id,
            req_slug,
            &resolved_repos,
            topology,
            &effective_overrides,
        )
        .await
    }

    pub async fn prepare_workspace(
        &self,
        transport: &dyn NodeTransport,
        project_slug: &str,
        req_id: &str,
        req_slug: &str,
        repos: &[Repository],
        topology: Option<&TopologyConfig>,
    ) -> EngineResult<RequirementWorkspace> {
        let (ws, _) = self
            .prepare_workspace_with_base_overrides_tracked(
                transport,
                project_slug,
                req_id,
                req_slug,
                repos,
                topology,
                &std::collections::BTreeMap::new(),
            )
            .await?;
        Ok(ws)
    }

    /// Like `prepare_workspace`, additionally returning the exact list of worktrees newly created
    /// by THIS call (`(repo_local_path, worktree_path)`), excluding any pre-existing reused worktrees,
    /// so callers can compensate cleanly without ever deleting pre-existing worktrees (P1 #2).
    pub async fn prepare_workspace_tracked(
        &self,
        transport: &dyn NodeTransport,
        project_slug: &str,
        req_id: &str,
        req_slug: &str,
        repos: &[Repository],
        topology: Option<&TopologyConfig>,
    ) -> EngineResult<(RequirementWorkspace, NewlyCreatedWorkspaceResources)> {
        self.prepare_workspace_with_base_overrides_tracked(
            transport,
            project_slug,
            req_id,
            req_slug,
            repos,
            topology,
            &std::collections::BTreeMap::new(),
        )
        .await
    }

    /// Materialize isolated git worktrees for `repos`, optionally overriding the base ref per
    /// `repo_id` (used by stacked PR child Changes to branch directly from their same-repo parent's
    /// head instead of `default_branch` — RFC-004 §7.1, P0 #1).
    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_workspace_with_base_overrides(
        &self,
        transport: &dyn NodeTransport,
        project_slug: &str,
        req_id: &str,
        req_slug: &str,
        repos: &[Repository],
        topology: Option<&TopologyConfig>,
        base_ref_overrides: &std::collections::BTreeMap<String, String>,
    ) -> EngineResult<RequirementWorkspace> {
        let (ws, _) = self
            .prepare_workspace_with_base_overrides_tracked(
                transport,
                project_slug,
                req_id,
                req_slug,
                repos,
                topology,
                base_ref_overrides,
            )
            .await?;
        Ok(ws)
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_workspace_with_base_overrides_tracked(
        &self,
        transport: &dyn NodeTransport,
        project_slug: &str,
        req_id: &str,
        req_slug: &str,
        repos: &[Repository],
        topology: Option<&TopologyConfig>,
        base_ref_overrides: &std::collections::BTreeMap<String, String>,
    ) -> EngineResult<(RequirementWorkspace, NewlyCreatedWorkspaceResources)> {
        validate_safe_slug("project_slug", project_slug)?;
        validate_safe_slug("req_id", req_id)?;
        validate_safe_slug("req_slug", req_slug)?;
        if repos.is_empty() {
            return Err(EngineError::Workspace(WorkspaceError::EmptyRepos));
        }

        // Pre-validate every repository before creating a single worktree!
        let mut seen_ids = BTreeSet::new();
        let mut seen_slugs = BTreeSet::new();
        for repo in repos {
            validate_safe_slug("repo.slug", &repo.slug)?;
            let eff_base = base_ref_overrides
                .get(&repo.id)
                .map(String::as_str)
                .unwrap_or(&repo.default_branch);
            validate_git_ref("repo.base_ref", eff_base)?;
            if !seen_ids.insert(repo.id.as_str()) {
                return Err(EngineError::Workspace(WorkspaceError::DuplicateRepoId(
                    repo.id.clone(),
                )));
            }
            if !seen_slugs.insert(repo.slug.as_str()) {
                return Err(EngineError::Workspace(WorkspaceError::DuplicateRepoSlug(
                    repo.slug.clone(),
                )));
            }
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
        let mut created_branches_for_rollback: Vec<(String, String)> = Vec::new();
        let mut rollback_probe_errors: Vec<String> = Vec::new();

        let build_result: EngineResult<RequirementWorkspace> = async {
            let mut worktrees = Vec::with_capacity(repos.len());
            let mut manifest_repos = Vec::with_capacity(repos.len());

            for repo in repos {
                let eff_base = base_ref_overrides
                    .get(&repo.id)
                    .cloned()
                    .unwrap_or_else(|| repo.default_branch.clone());
                let wt_path = repos_parent.join(&repo.slug);
                let wt_str = wt_path.to_string_lossy().into_owned();
                let already_exists = transport.path_exists(&wt_path.join(".git")).await?;

                if already_exists {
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
                        return Err(EngineError::GitFailed {
                            repo: repo.slug.clone(),
                            message: format!(
                                "existing worktree at `{wt_str}` is on branch `{}`, expected `{branch}`",
                                cur.stdout.trim()
                            ),
                        });
                    }
                } else {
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
                            eff_base.clone(),
                        ]
                    };

                    let add_out = transport.exec(&add_cmd, None, GIT_TIMEOUT).await?;
                    if add_out.exit_code != 0 {
                        // Git can exit non-zero AFTER already creating the worktree and/or branch
                        // (e.g. a failing `post-checkout` hook). Record any resource newly created
                        // by this attempt so rollback cleans it up completely (or flags rollback
                        // failure so the caller never reopens the gate over surviving state).
                        match transport.path_exists(&wt_path.join(".git")).await {
                            Ok(true) => {
                                created_for_rollback
                                    .push((repo.local_path.clone(), wt_path.clone()));
                            }
                            Ok(false) => {}
                            Err(e) => rollback_probe_errors.push(format!(
                                "probe partial worktree `{}` after failed add: {e}",
                                wt_path.display()
                            )),
                        }
                        if branch_check.exit_code != 0 {
                            match transport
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
                                .await
                            {
                                Ok(o) if o.exit_code == 0 => {
                                    created_branches_for_rollback
                                        .push((repo.local_path.clone(), branch.clone()));
                                }
                                Ok(o) if o.exit_code == 1 => {}
                                Ok(o) => rollback_probe_errors.push(format!(
                                    "probe partial branch `{branch}` in `{}` exited {}: {}",
                                    repo.local_path,
                                    o.exit_code,
                                    o.stderr.trim()
                                )),
                                Err(e) => rollback_probe_errors.push(format!(
                                    "probe partial branch `{branch}` in `{}` transport error: {e}",
                                    repo.local_path
                                )),
                            }
                        }
                        let raw_err = add_out.stderr.trim().to_string();
                        let message = if branch_check.exit_code != 0 {
                            diagnose_worktree_base_ref_error(
                                transport,
                                &repo.local_path,
                                &repo.slug,
                                &eff_base,
                                raw_err,
                            )
                            .await
                        } else {
                            raw_err
                        };
                        return Err(EngineError::GitFailed {
                            repo: repo.slug.clone(),
                            message,
                        });
                    }
                    created_for_rollback.push((repo.local_path.clone(), wt_path.clone()));
                    if branch_check.exit_code != 0 {
                        created_branches_for_rollback
                            .push((repo.local_path.clone(), branch.clone()));
                    }
                }

                let merge_order = topology
                    .map(|t| t.merge_order_for(&repo.slug))
                    .unwrap_or(u32::MAX);
                manifest_repos.push(WorkspaceManifestRepo {
                    repo_id: repo.id.clone(),
                    slug: repo.slug.clone(),
                    path: wt_str.clone(),
                    branch: branch.clone(),
                    base_ref: eff_base.clone(),
                    merge_order,
                });
                worktrees.push(RepoWorktree {
                    repo_id: repo.id.clone(),
                    slug: repo.slug.clone(),
                    path: wt_str,
                    branch: branch.clone(),
                    base_ref: eff_base,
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
        .await;

        match build_result {
            Ok(ws) => Ok((
                ws,
                NewlyCreatedWorkspaceResources {
                    worktrees: created_for_rollback,
                    branches: created_branches_for_rollback,
                },
            )),
            Err(err) => {
                let resources = NewlyCreatedWorkspaceResources {
                    worktrees: created_for_rollback,
                    branches: created_branches_for_rollback,
                };
                let mut rollback_errs = self.rollback_newly_created(transport, &resources).await;
                rollback_errs.extend(rollback_probe_errors);
                if rollback_errs.is_empty() {
                    Err(err)
                } else {
                    Err(EngineError::InvalidState(format!(
                        "{err}; additionally rollback failed: {}",
                        rollback_errs.join("; ")
                    )))
                }
            }
        }
    }

    /// Remove ONLY worktrees and Git branches newly created by a failed attempt, leaving
    /// pre-existing reused worktrees and pre-existing branches untouched (Phase D P1 #3).
    pub async fn rollback_newly_created(
        &self,
        transport: &dyn NodeTransport,
        created: &NewlyCreatedWorkspaceResources,
    ) -> Vec<String> {
        let mut errors = self.rollback_created(transport, &created.worktrees).await;
        for (repo_path, br) in created.branches.iter().rev() {
            match transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        repo_path.clone(),
                        "branch".into(),
                        "-D".into(),
                        br.clone(),
                    ],
                    None,
                    GIT_TIMEOUT,
                )
                .await
            {
                Ok(out) if out.exit_code == 0 => {}
                Ok(out) => errors.push(format!(
                    "delete branch `{br}` in `{repo_path}` failed: {}",
                    out.stderr.trim()
                )),
                Err(e) => errors.push(format!(
                    "delete branch `{br}` in `{repo_path}` transport error: {e}"
                )),
            }
        }
        errors
    }

    async fn rollback_created(
        &self,
        transport: &dyn NodeTransport,
        created: &[(String, PathBuf)],
    ) -> Vec<String> {
        let mut errors = Vec::new();
        for (repo_path, wt_path) in created.iter().rev() {
            match transport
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
                .await
            {
                Ok(out) if out.exit_code == 0 => {}
                Ok(out) => errors.push(format!(
                    "remove `{}` failed: {}",
                    wt_path.display(),
                    out.stderr.trim()
                )),
                Err(e) => errors.push(format!(
                    "remove `{}` transport error: {e}",
                    wt_path.display()
                )),
            }
        }
        errors
    }

    /// Collect per-repository NUL-delimited changed path inventory (preserving spaces & deleted files),
    /// bounded unified diffs, and readable file contents with explicit incomplete-coverage reporting (P1 #7).
    pub async fn collect_workspace_diffs(
        &self,
        transport: &dyn NodeTransport,
        workspace: &RequirementWorkspace,
    ) -> EngineResult<WorkspaceDiffReport> {
        workspace.validate()?;
        let mut snapshots = Vec::with_capacity(workspace.repos.len());

        for wt in &workspace.repos {
            validate_git_ref("wt.base_ref", &wt.base_ref)?;

            // NUL-delimited name-status handles spaces, quotes, and distinguishes deletions cleanly!
            let name_status = transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        wt.path.clone(),
                        "diff".into(),
                        "--name-status".into(),
                        "-z".into(),
                        wt.base_ref.clone(),
                    ],
                    None,
                    GIT_TIMEOUT,
                )
                .await?;
            if name_status.exit_code != 0 {
                return Err(EngineError::GitFailed {
                    repo: wt.slug.clone(),
                    message: name_status.stderr.trim().to_string(),
                });
            }

            let untracked = transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        wt.path.clone(),
                        "ls-files".into(),
                        "--others".into(),
                        "--exclude-standard".into(),
                        "-z".into(),
                    ],
                    None,
                    GIT_TIMEOUT,
                )
                .await?;
            if untracked.exit_code != 0 {
                return Err(EngineError::GitFailed {
                    repo: wt.slug.clone(),
                    message: untracked.stderr.trim().to_string(),
                });
            }

            let mut entries_map: std::collections::BTreeMap<String, ChangedPathKind> =
                std::collections::BTreeMap::new();

            // Parse `git diff --name-status -z`: pairs of `<STATUS>\0<PATH>\0` (or `<Rxx>\0<OLD>\0<NEW>\0`)
            let tokens: Vec<&str> = name_status
                .stdout
                .split('\0')
                .filter(|t| !t.is_empty())
                .collect();
            let mut idx = 0usize;
            while idx + 1 < tokens.len() {
                let status_tok = tokens[idx];
                if (status_tok.starts_with('R') || status_tok.starts_with('C'))
                    && idx + 2 < tokens.len()
                {
                    let old_path = tokens[idx + 1];
                    let new_path = tokens[idx + 2];
                    // P1 #7: Record the removed source path as Deleted for renames (not copies).
                    if status_tok.starts_with('R') && is_safe_rel_path(old_path) {
                        entries_map
                            .entry(old_path.to_string())
                            .or_insert(ChangedPathKind::Deleted);
                    }
                    if is_safe_rel_path(new_path) {
                        entries_map.insert(new_path.to_string(), ChangedPathKind::ModifiedOrAdded);
                    }
                    idx += 3;
                } else {
                    let path_tok = tokens[idx + 1];
                    if is_safe_rel_path(path_tok) {
                        let kind = if status_tok.starts_with('D') {
                            ChangedPathKind::Deleted
                        } else {
                            ChangedPathKind::ModifiedOrAdded
                        };
                        entries_map.insert(path_tok.to_string(), kind);
                    }
                    idx += 2;
                }
            }

            for path_tok in untracked.stdout.split('\0').filter(|t| !t.is_empty()) {
                if is_safe_rel_path(path_tok) {
                    entries_map
                        .entry(path_tok.to_string())
                        .or_insert(ChangedPathKind::Untracked);
                }
            }

            let changed_paths: Vec<String> = entries_map.keys().cloned().collect();
            let changed_entries: Vec<ChangedPathEntry> = entries_map
                .iter()
                .map(|(p, &kind)| ChangedPathEntry {
                    repo_slug: wt.slug.clone(),
                    rel_path: p.clone(),
                    kind,
                })
                .collect();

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
            if diff_out.exit_code != 0 {
                return Err(EngineError::GitFailed {
                    repo: wt.slug.clone(),
                    message: diff_out.stderr.trim().to_string(),
                });
            }

            let mut full_diff = diff_out.stdout;
            let mut changed_files = Vec::new();
            let mut incomplete_coverage_reasons = Vec::new();

            for entry in &changed_entries {
                if entry.kind == ChangedPathKind::Deleted {
                    continue;
                }
                let abs = Path::new(&wt.path).join(&entry.rel_path);
                match transport.read_from_offset(&abs, 0).await {
                    Ok((_, bytes)) => {
                        if bytes.len() > MAX_CHECKED_FILE_BYTES {
                            incomplete_coverage_reasons.push(format!(
                                "{}:{} exceeded {} byte inspection limit ({} bytes)",
                                wt.slug,
                                entry.rel_path,
                                MAX_CHECKED_FILE_BYTES,
                                bytes.len()
                            ));
                            continue;
                        }
                        match String::from_utf8(bytes) {
                            Ok(text) => {
                                if entry.kind == ChangedPathKind::Untracked {
                                    full_diff.push_str(&format!(
                                        "\n--- /dev/null\n+++ b/{}\n{}",
                                        entry.rel_path, text
                                    ));
                                }
                                changed_files.push(ChangedFileContent {
                                    repo_slug: wt.slug.clone(),
                                    rel_path: entry.rel_path.clone(),
                                    content: text,
                                });
                            }
                            Err(_) => {
                                incomplete_coverage_reasons.push(format!(
                                    "{}:{} is non-UTF-8/binary and could not be text-scanned",
                                    wt.slug, entry.rel_path
                                ));
                            }
                        }
                    }
                    Err(err) => {
                        incomplete_coverage_reasons.push(format!(
                            "{}:{} failed to read for inspection: {err}",
                            wt.slug, entry.rel_path
                        ));
                    }
                }
            }

            let (unified_diff, diff_truncated) = if full_diff.len() > MAX_DIFF_BYTES {
                let mut cut = MAX_DIFF_BYTES;
                while !full_diff.is_char_boundary(cut) {
                    cut -= 1;
                }
                (format!("{}\n…[diff truncated]", &full_diff[..cut]), true)
            } else {
                (full_diff, false)
            };

            snapshots.push(RepoDiffSnapshot {
                repo_id: wt.repo_id.clone(),
                repo_slug: wt.slug.clone(),
                changed_paths,
                changed_entries,
                unified_diff,
                diff_truncated,
                changed_files,
                incomplete_coverage_reasons,
            });
        }

        Ok(WorkspaceDiffReport { repos: snapshots })
    }

    /// Replay-safe teardown: handles already-removed worktrees cleanly, attempts every removal,
    /// and reports aggregated errors if any fail (P2).
    pub async fn cleanup_workspace(
        &self,
        transport: &dyn NodeTransport,
        workspace: &RequirementWorkspace,
        repos: &[Repository],
    ) -> EngineResult<()> {
        let mut errors = Vec::new();
        for wt in &workspace.repos {
            let Some(source_repo) = repos.iter().find(|r| r.id == wt.repo_id) else {
                errors.push(format!("unknown source repository id `{}`", wt.repo_id));
                continue;
            };
            // Replay-safe: check existence propagating transport errors cleanly; if absent, prune and check exit!
            match transport.path_exists(Path::new(&wt.path)).await {
                Ok(false) => {
                    match transport
                        .exec(
                            &[
                                "git".into(),
                                "-C".into(),
                                source_repo.local_path.clone(),
                                "worktree".into(),
                                "prune".into(),
                            ],
                            None,
                            GIT_TIMEOUT,
                        )
                        .await
                    {
                        Ok(out) if out.exit_code == 0 => {}
                        Ok(out) => errors.push(format!(
                            "repo `{}` prune failed: {}",
                            wt.slug,
                            out.stderr.trim()
                        )),
                        Err(e) => {
                            errors.push(format!("repo `{}` prune transport error: {e}", wt.slug))
                        }
                    }
                    continue;
                }
                Err(e) => {
                    errors.push(format!(
                        "repo `{}` path_exists transport error: {e}",
                        wt.slug
                    ));
                    continue;
                }
                Ok(true) => {}
            }
            match transport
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
                .await
            {
                Ok(out) if out.exit_code == 0 => {}
                Ok(out) => errors.push(format!(
                    "repo `{}` remove failed: {}",
                    wt.slug,
                    out.stderr.trim()
                )),
                Err(e) => errors.push(format!("repo `{}` transport error: {e}", wt.slug)),
            }
        }
        if !errors.is_empty() {
            return Err(EngineError::GitFailed {
                repo: "workspace-cleanup".into(),
                message: errors.join("; "),
            });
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
    if !factory_domain::is_valid_git_ref_name(value) {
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

/// Enrich a failed `git worktree add -b <branch> <wt> <base_ref>` error via `NodeTransport`
/// so operators immediately see whether the repo has zero commits (unborn HEAD) or uses a
/// different default branch (e.g. `master` instead of `main`).
async fn diagnose_worktree_base_ref_error(
    transport: &dyn NodeTransport,
    repo_git_dir: &str,
    repo_slug: &str,
    base_ref: &str,
    raw_err: String,
) -> String {
    let base_commit = format!("{base_ref}^{{commit}}");
    let base_ok = transport
        .exec(
            &[
                "git".into(),
                "-C".into(),
                repo_git_dir.to_string(),
                "rev-parse".into(),
                "--verify".into(),
                "--quiet".into(),
                "--end-of-options".into(),
                base_commit,
            ],
            None,
            GIT_TIMEOUT,
        )
        .await
        .map(|o| o.exit_code == 0)
        .unwrap_or(true);
    if base_ok {
        return raw_err;
    }

    let head_has_commit = transport
        .exec(
            &[
                "git".into(),
                "-C".into(),
                repo_git_dir.to_string(),
                "rev-parse".into(),
                "--verify".into(),
                "--quiet".into(),
                "--end-of-options".into(),
                "HEAD^{commit}".into(),
            ],
            None,
            GIT_TIMEOUT,
        )
        .await
        .map(|o| o.exit_code == 0)
        .unwrap_or(false);

    if !head_has_commit {
        return format!(
            "repository `{repo_slug}` has no commits yet (unborn HEAD); create an initial commit on `{base_ref}` before starting a run ({raw_err})"
        );
    }

    let current_branch = transport
        .exec(
            &[
                "git".into(),
                "-C".into(),
                repo_git_dir.to_string(),
                "symbolic-ref".into(),
                "--short".into(),
                "HEAD".into(),
            ],
            None,
            GIT_TIMEOUT,
        )
        .await
        .ok()
        .filter(|o| o.exit_code == 0)
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty());

    match current_branch {
        Some(cur) => format!(
            "base ref `{base_ref}` does not exist in `{repo_slug}` (current HEAD branch is `{cur}`); update the repository's default_branch or create `{base_ref}` ({raw_err})"
        ),
        None => format!(
            "base ref `{base_ref}` does not exist in `{repo_slug}`; update the repository's default_branch or create `{base_ref}` ({raw_err})"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use factory_transport::LocalTransport;
    use std::process::Command;

    #[tokio::test]
    async fn worktree_error_diagnoses_unborn_repo_and_mismatched_default_branch() {
        let tmp =
            std::env::temp_dir().join(format!("factory-wt-diag-{}", uuid::Uuid::new_v4().simple()));
        let unborn_dir = tmp.join("unborn");
        let master_dir = tmp.join("master-only");
        let work_root = tmp.join("work");
        std::fs::create_dir_all(&unborn_dir).unwrap();
        std::fs::create_dir_all(&master_dir).unwrap();

        assert!(
            Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(&unborn_dir)
                .output()
                .unwrap()
                .status
                .success()
        );

        assert!(
            Command::new("git")
                .args(["init", "-b", "master"])
                .current_dir(&master_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(master_dir.join("README.md"), "hi").unwrap();
        assert!(
            Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                .current_dir(&master_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-m",
                    "init",
                ])
                .current_dir(&master_dir)
                .output()
                .unwrap()
                .status
                .success()
        );

        let transport = LocalTransport::local();
        let mgr = WorktreeManager::new(work_root);

        let unborn_repo = Repository {
            id: "repo-unborn".into(),
            project_id: "proj-1".into(),
            slug: "todoapp".into(),
            git_url: None,
            rel_path: None,
            local_path: unborn_dir.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "service".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        };
        let err_unborn = mgr
            .prepare_workspace(
                &transport,
                "proj",
                "req-1",
                "first-req",
                &[unborn_repo],
                None,
            )
            .await
            .unwrap_err();
        let msg_unborn = err_unborn.to_string();
        assert!(
            msg_unborn.contains("has no commits yet (unborn HEAD)"),
            "expected unborn HEAD diagnostic, got: {msg_unborn}"
        );

        let master_repo = Repository {
            id: "repo-master".into(),
            project_id: "proj-1".into(),
            slug: "dotfiles".into(),
            git_url: None,
            rel_path: None,
            local_path: master_dir.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "workspace".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        };
        let err_master = mgr
            .prepare_workspace(
                &transport,
                "proj",
                "req-2",
                "second-req",
                &[master_repo],
                None,
            )
            .await
            .unwrap_err();
        let msg_master = err_master.to_string();
        assert!(
            msg_master.contains("base ref `main` does not exist in `dotfiles`")
                && msg_master.contains("current HEAD branch is `master`"),
            "expected branch mismatch diagnostic, got: {msg_master}"
        );

        // P1 regression: multi-repo preparation where repo A succeeds and repo B fails
        // MUST roll back BOTH repo A's worktree AND its newly created `factory/...` branch!
        let valid_a_dir = tmp.join("valid-a");
        std::fs::create_dir_all(&valid_a_dir).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(&valid_a_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(valid_a_dir.join("README.md"), "a").unwrap();
        assert!(
            Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                .current_dir(&valid_a_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-m",
                    "init",
                ])
                .current_dir(&valid_a_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        let valid_a_repo = Repository {
            id: "repo-valid-a".into(),
            project_id: "proj-1".into(),
            slug: "valid-a".into(),
            git_url: None,
            rel_path: None,
            local_path: valid_a_dir.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "service".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        };
        let failing_b_repo = Repository {
            id: "repo-fail-b".into(),
            project_id: "proj-1".into(),
            slug: "fail-b".into(),
            git_url: None,
            rel_path: None,
            local_path: master_dir.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "service".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        };
        let multi_err = mgr
            .prepare_workspace(
                &transport,
                "proj",
                "req-rollback",
                "rollback-branch-test",
                &[valid_a_repo, failing_b_repo],
                None,
            )
            .await
            .unwrap_err();
        assert!(
            !multi_err.to_string().contains("rollback failed"),
            "expected clean rollback, got: {multi_err}"
        );
        let branch_leftover = Command::new("git")
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                "refs/heads/factory/rollback-branch-test",
            ])
            .current_dir(&valid_a_dir)
            .output()
            .unwrap();
        assert!(
            !branch_leftover.status.success(),
            "newly created branch in repo A MUST be deleted during worktree rollback"
        );

        // P1 regression: a failing `post-checkout` hook makes `git worktree add -b` exit non-zero
        // AFTER creating the worktree and branch; rollback MUST clean up BOTH!
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook_path = valid_a_dir.join(".git/hooks/post-checkout");
            std::fs::write(&hook_path, "#!/bin/sh\necho 'hook boom' >&2\nexit 1\n").unwrap();
            let mut perms = std::fs::metadata(&hook_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&hook_path, perms).unwrap();

            let hook_repo = Repository {
                id: "repo-hook".into(),
                project_id: "proj-1".into(),
                slug: "hooked".into(),
                git_url: None,
                rel_path: None,
                local_path: valid_a_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "service".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            };
            let hook_err = mgr
                .prepare_workspace(
                    &transport,
                    "proj",
                    "req-hook-fail",
                    "hook-fail-test",
                    &[hook_repo],
                    None,
                )
                .await
                .unwrap_err();
            assert!(
                !hook_err.to_string().contains("rollback failed"),
                "expected clean rollback after post-checkout failure, got: {hook_err}"
            );
            let wt_leftover = tmp.join("work/worktrees/proj/req-hook-fail/repos/hooked");
            assert!(
                !wt_leftover.exists(),
                "worktree left behind by failed post-checkout hook MUST be removed"
            );
            let hook_branch_leftover = Command::new("git")
                .args([
                    "show-ref",
                    "--verify",
                    "--quiet",
                    "refs/heads/factory/hook-fail-test",
                ])
                .current_dir(&valid_a_dir)
                .output()
                .unwrap();
            assert!(
                !hook_branch_leftover.status.success(),
                "branch left behind by failed post-checkout hook MUST be removed"
            );

            // P1 regression: an indeterminate branch-existence probe after a failed `worktree add`
            // MUST record a rollback failure (EngineError::InvalidState containing "rollback failed")
            // so the orchestrator NEVER classifies the failure as safe to reopen!
            struct FailSecondShowRefTransport {
                inner: LocalTransport,
                show_ref_calls: std::sync::atomic::AtomicUsize,
            }

            #[async_trait::async_trait]
            impl NodeTransport for FailSecondShowRefTransport {
                fn node_id(&self) -> &factory_domain::NodeId {
                    self.inner.node_id()
                }
                fn kind(&self) -> factory_domain::TransportKind {
                    self.inner.kind()
                }
                async fn health_check(
                    &self,
                ) -> factory_transport::TransportResult<factory_domain::NodeHealth>
                {
                    self.inner.health_check().await
                }
                async fn exec(
                    &self,
                    argv: &[String],
                    cwd: Option<&Path>,
                    timeout: Duration,
                ) -> factory_transport::TransportResult<factory_transport::ExecOutput>
                {
                    if argv.iter().any(|a| a == "show-ref") {
                        let n = self
                            .show_ref_calls
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if n == 1 {
                            return Err(factory_transport::TransportError::Timeout {
                                command: "git show-ref".into(),
                                timeout_ms: 5000,
                            });
                        }
                    }
                    self.inner.exec(argv, cwd, timeout).await
                }
                async fn exec_with_stdin(
                    &self,
                    cmd: &[String],
                    cwd: Option<&Path>,
                    stdin_bytes: &[u8],
                    timeout: Duration,
                ) -> factory_transport::TransportResult<factory_transport::ExecOutput>
                {
                    self.inner
                        .exec_with_stdin(cmd, cwd, stdin_bytes, timeout)
                        .await
                }
                async fn ensure_dir(&self, path: &Path) -> factory_transport::TransportResult<()> {
                    self.inner.ensure_dir(path).await
                }
                async fn ensure_symlink(
                    &self,
                    target_path: &Path,
                    link_path: &Path,
                ) -> factory_transport::TransportResult<()> {
                    self.inner.ensure_symlink(target_path, link_path).await
                }
                async fn path_exists(
                    &self,
                    path: &Path,
                ) -> factory_transport::TransportResult<bool> {
                    self.inner.path_exists(path).await
                }
                async fn push_path(
                    &self,
                    local: &Path,
                    remote: &Path,
                ) -> factory_transport::TransportResult<()> {
                    self.inner.push_path(local, remote).await
                }
                async fn push_dir_create_only(
                    &self,
                    local: &Path,
                    remote: &Path,
                ) -> factory_transport::TransportResult<bool> {
                    self.inner.push_dir_create_only(local, remote).await
                }
                async fn pull_path(
                    &self,
                    remote: &Path,
                    local: &Path,
                ) -> factory_transport::TransportResult<()> {
                    self.inner.pull_path(remote, local).await
                }
                async fn write_file_atomic(
                    &self,
                    path: &Path,
                    bytes: &[u8],
                ) -> factory_transport::TransportResult<()> {
                    self.inner.write_file_atomic(path, bytes).await
                }
                async fn append_line(
                    &self,
                    remote: &Path,
                    line: &str,
                ) -> factory_transport::TransportResult<()> {
                    self.inner.append_line(remote, line).await
                }
                async fn read_from_offset(
                    &self,
                    remote: &Path,
                    offset: u64,
                ) -> factory_transport::TransportResult<(u64, Vec<u8>)> {
                    self.inner.read_from_offset(remote, offset).await
                }
                async fn read_bounded_contained_file(
                    &self,
                    root: &Path,
                    rel_path: &str,
                    max_bytes: usize,
                ) -> factory_transport::TransportResult<Option<(Vec<u8>, bool)>> {
                    self.inner
                        .read_bounded_contained_file(root, rel_path, max_bytes)
                        .await
                }
                async fn list_dir(
                    &self,
                    path: &Path,
                ) -> factory_transport::TransportResult<Vec<String>> {
                    self.inner.list_dir(path).await
                }
                async fn watch_stages(
                    &self,
                    stages_root: &Path,
                ) -> factory_transport::TransportResult<factory_transport::StageWatchHandle>
                {
                    self.inner.watch_stages(stages_root).await
                }
            }

            let flaky_transport = FailSecondShowRefTransport {
                inner: LocalTransport::local(),
                show_ref_calls: std::sync::atomic::AtomicUsize::new(0),
            };
            let flaky_repo = Repository {
                id: "repo-flaky-probe".into(),
                project_id: "proj-1".into(),
                slug: "hooked-flaky".into(),
                git_url: None,
                rel_path: None,
                local_path: valid_a_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "service".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            };
            let flaky_err = mgr
                .prepare_workspace(
                    &flaky_transport,
                    "proj",
                    "req-hook-flaky",
                    "hook-flaky-test",
                    &[flaky_repo],
                    None,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(flaky_err, EngineError::InvalidState(ref m) if m.contains("rollback failed") && m.contains("probe partial branch")),
                "indeterminate cleanup probe MUST surface rollback failure so gate never reopens, got: {flaky_err}"
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
