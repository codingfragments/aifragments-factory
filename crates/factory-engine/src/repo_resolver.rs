//! Unified 5-tier node-aware repository path resolver & managed bare mirror refresh policy (RFC-006 §3.3).

use std::path::{Path, PathBuf};
use std::time::Duration;

use factory_domain::*;
use factory_transport::NodeTransport;

use crate::error::{EngineError, EngineResult};
use crate::worktrees::validate_safe_slug;

const MIRROR_GIT_TIMEOUT: Duration = Duration::from_secs(120);
pub const MIRROR_FETCH_REFSPEC: &str = "+refs/heads/*:refs/remotes/origin/*";

/// Normalize a credential-free Git remote URL for advisory equality comparisons
/// (trimming whitespace, trailing `/`, and optional `.git` suffix).
pub fn normalize_git_remote_for_compare(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    trimmed
        .strip_suffix(".git")
        .unwrap_or(trimmed)
        .to_ascii_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedNodeRepo {
    pub repo_id: String,
    pub repo_slug: String,
    pub git_dir: String,
    pub base_ref: String,
    pub is_managed_mirror: bool,
    pub git_url: Option<String>,
}

pub struct NodeRepoResolver;

impl NodeRepoResolver {
    /// Resolve `repo` on `node` in strict 5-tier precedence order (RFC-006 §3.3):
    /// 1. Per-`(Node, Repository)` explicit override (`node_repo_overrides`)
    /// 2. Per-`(Node, Project)` root (`node_project_roots`) + `repo.rel_path`
    /// 3. `<node.projects_root>/<project.slug>/<repo.rel_path or repo.slug>`
    /// 4. Managed bare mirror clone from `repo.git_url` under `<node.work_root>/mirrors/<project.slug>/<repo.slug>.git`
    /// 5. Legacy single-node `repo.local_path` fallback (ONLY when `node.transport_kind == TransportKind::Local`)
    pub fn resolve(
        node: &Node,
        project: &Project,
        repo: &Repository,
        node_project_roots: &[NodeProjectRoot],
        node_repo_overrides: &[NodeRepoOverride],
    ) -> EngineResult<ResolvedNodeRepo> {
        validate_safe_slug("project.slug", &project.slug)?;
        validate_safe_slug("repo.slug", &repo.slug)?;
        if let Some(ref rel) = repo.rel_path {
            validate_portable_rel_path(rel)?;
        }
        if let Some(ref url) = repo.git_url {
            validate_credential_free_git_url(url)?;
        }

        // Tier 1: Per-(Node, Repository) override
        if let Some(ov) = node_repo_overrides.iter().find(|m| {
            m.node_id == node.id && m.repo_id == repo.id && !m.repo_path.trim().is_empty()
        }) {
            return Ok(ResolvedNodeRepo {
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                git_dir: ov.repo_path.trim().to_string(),
                base_ref: repo.default_branch.clone(),
                is_managed_mirror: false,
                git_url: repo.git_url.clone(),
            });
        }

        // Tier 2: Per-(Node, Project) root + repo.rel_path
        if let Some(proj_root) = node_project_roots.iter().find(|m| {
            m.node_id == node.id && m.project_id == project.id && !m.root_path.trim().is_empty()
        }) && let Some(ref rel) = repo.rel_path
        {
            let joined = Path::new(proj_root.root_path.trim()).join(rel.trim());
            return Ok(ResolvedNodeRepo {
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                git_dir: joined.to_string_lossy().into_owned(),
                base_ref: repo.default_branch.clone(),
                is_managed_mirror: false,
                git_url: repo.git_url.clone(),
            });
        }

        // Tier 3: Node default `projects_root` + project.slug + (rel_path || repo.slug)
        if let Some(ref proot) = node.projects_root
            && !proot.trim().is_empty()
        {
            let rel_segment = repo
                .rel_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(repo.slug.as_str());
            let joined = Path::new(proot.trim())
                .join(&project.slug)
                .join(rel_segment);
            return Ok(ResolvedNodeRepo {
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                git_dir: joined.to_string_lossy().into_owned(),
                base_ref: repo.default_branch.clone(),
                is_managed_mirror: false,
                git_url: repo.git_url.clone(),
            });
        }

        // Tier 4: Managed bare mirror clone from credential-free `repo.git_url`
        if let Some(ref url) = repo.git_url {
            let trimmed_url = url.trim();
            if !trimmed_url.is_empty() {
                validate_credential_free_git_url(trimmed_url)?;
                let mirror_dir = PathBuf::from(&node.work_root)
                    .join("mirrors")
                    .join(&project.slug)
                    .join(format!("{}.git", repo.slug));
                return Ok(ResolvedNodeRepo {
                    repo_id: repo.id.clone(),
                    repo_slug: repo.slug.clone(),
                    git_dir: mirror_dir.to_string_lossy().into_owned(),
                    base_ref: format!("refs/remotes/origin/{}", repo.default_branch),
                    is_managed_mirror: true,
                    git_url: Some(trimmed_url.to_string()),
                });
            }
        }

        // Tier 5: Legacy single-node `local_path` fallback (STRICTLY Local node only!)
        if node.transport_kind == TransportKind::Local && !repo.local_path.trim().is_empty() {
            return Ok(ResolvedNodeRepo {
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                git_dir: repo.local_path.trim().to_string(),
                base_ref: repo.default_branch.clone(),
                is_managed_mirror: false,
                git_url: repo.git_url.clone(),
            });
        }

        Err(EngineError::InvalidState(format!(
            "RepositoryPathUnresolvedOnNode: repository `{}` (project `{}`) could not be resolved on node `{}` ({:?}) — configure node_repo_overrides, node_project_roots, node.projects_root, or a credential-free repository git_url",
            repo.slug,
            project.slug,
            node.id.as_str(),
            node.transport_kind
        )))
    }

    /// Initialize (if absent) and explicitly refresh a managed bare mirror on `transport` using
    /// `git fetch --prune origin '+refs/heads/*:refs/remotes/origin/*'` so `refs/remotes/origin/<default_branch>`
    /// stays current without ever clobbering Factory-owned `refs/heads/factory/*` worktree branches (RFC-006 §3.3).
    ///
    /// When `required_commit_sha` is supplied (e.g. stacked child Change parent SHA), verifies the
    /// commit is present in the mirror (and fails cleanly if still absent after fetch).
    pub async fn ensure_mirror_ready(
        transport: &dyn NodeTransport,
        resolved: &ResolvedNodeRepo,
        required_commit_sha: Option<&str>,
    ) -> EngineResult<()> {
        if !resolved.is_managed_mirror {
            return Ok(());
        }
        let git_url = resolved.git_url.as_deref().ok_or_else(|| {
            EngineError::InvalidState(format!(
                "managed mirror for `{}` is missing git_url",
                resolved.repo_slug
            ))
        })?;
        // Re-validate credential-free URL immediately before passing into `git` argv!
        validate_credential_free_git_url(git_url)?;

        let mirror_path = Path::new(&resolved.git_dir);
        let head_file = mirror_path.join("HEAD");
        if !transport.path_exists(&head_file).await? {
            if let Some(parent) = mirror_path.parent() {
                transport.ensure_dir(parent).await?;
            }
            // P1 #7: Clone into a unique sibling temp dir and atomically rename into `mirror_dir`
            // so concurrent first-time initializations never corrupt each other!
            let tmp_mirror = format!(
                "{}.init.{}.{}",
                resolved.git_dir,
                std::process::id(),
                uuid::Uuid::new_v4().simple()
            );
            let clone_out = transport
                .exec(
                    &[
                        "git".into(),
                        "clone".into(),
                        "--bare".into(),
                        "--no-tags".into(),
                        "--".into(),
                        git_url.to_string(),
                        tmp_mirror.clone(),
                    ],
                    None,
                    MIRROR_GIT_TIMEOUT,
                )
                .await?;
            if clone_out.exit_code != 0 {
                let _ = transport
                    .exec(
                        &["rm".into(), "-rf".into(), "--".into(), tmp_mirror.clone()],
                        None,
                        MIRROR_GIT_TIMEOUT,
                    )
                    .await;
                return Err(EngineError::GitFailed {
                    repo: resolved.repo_slug.clone(),
                    message: format!("bare mirror clone failed: {}", clone_out.stderr.trim()),
                });
            }
            let cfg_out = transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        tmp_mirror.clone(),
                        "config".into(),
                        "remote.origin.fetch".into(),
                        MIRROR_FETCH_REFSPEC.into(),
                    ],
                    None,
                    MIRROR_GIT_TIMEOUT,
                )
                .await?;
            if cfg_out.exit_code != 0 {
                let _ = transport
                    .exec(
                        &["rm".into(), "-rf".into(), "--".into(), tmp_mirror.clone()],
                        None,
                        MIRROR_GIT_TIMEOUT,
                    )
                    .await;
                return Err(EngineError::GitFailed {
                    repo: resolved.repo_slug.clone(),
                    message: format!(
                        "failed to configure mirror fetch refspec: {}",
                        cfg_out.stderr.trim()
                    ),
                });
            }
            let mv_out = transport
                .exec(
                    &["mv".into(), tmp_mirror.clone(), resolved.git_dir.clone()],
                    None,
                    MIRROR_GIT_TIMEOUT,
                )
                .await?;
            if mv_out.exit_code != 0 {
                let _ = transport
                    .exec(
                        &["rm".into(), "-rf".into(), "--".into(), tmp_mirror.clone()],
                        None,
                        MIRROR_GIT_TIMEOUT,
                    )
                    .await;
                if !transport.path_exists(&head_file).await? {
                    return Err(EngineError::GitFailed {
                        repo: resolved.repo_slug.clone(),
                        message: format!(
                            "failed to publish bare mirror `{}`: {}",
                            resolved.git_dir,
                            mv_out.stderr.trim()
                        ),
                    });
                }
            }
        } else {
            // P1 #7: Verify existing mirror's configured `remote.origin.url` matches `git_url`
            // (using `config --get` so global `~/.gitconfig` `url.*.insteadOf` rules never cause false mismatches!).
            let origin_out = transport
                .exec(
                    &[
                        "git".into(),
                        "-C".into(),
                        resolved.git_dir.clone(),
                        "config".into(),
                        "--get".into(),
                        "remote.origin.url".into(),
                    ],
                    None,
                    MIRROR_GIT_TIMEOUT,
                )
                .await?;
            if origin_out.exit_code != 0 {
                return Err(EngineError::GitFailed {
                    repo: resolved.repo_slug.clone(),
                    message: format!(
                        "existing mirror `{}` has unreadable origin remote: {}",
                        resolved.git_dir,
                        origin_out.stderr.trim()
                    ),
                });
            }
            let existing_origin = origin_out.stdout.trim();
            if normalize_git_remote_for_compare(existing_origin)
                != normalize_git_remote_for_compare(git_url)
            {
                return Err(EngineError::InvalidState(format!(
                    "managed bare mirror `{}` origin mismatch (mirror points to a different remote than configured git_url); remove the stale mirror directory to re-clone",
                    resolved.git_dir
                )));
            }
        }

        // Explicit ref-update policy: refresh remote-tracking refs cleanly without clobbering `refs/heads/factory/*`.
        let fetch_out = transport
            .exec(
                &[
                    "git".into(),
                    "-C".into(),
                    resolved.git_dir.clone(),
                    "fetch".into(),
                    "--prune".into(),
                    "origin".into(),
                    MIRROR_FETCH_REFSPEC.into(),
                ],
                None,
                MIRROR_GIT_TIMEOUT,
            )
            .await?;
        if fetch_out.exit_code != 0 {
            return Err(EngineError::GitFailed {
                repo: resolved.repo_slug.clone(),
                message: format!("mirror fetch failed: {}", fetch_out.stderr.trim()),
            });
        }

        if let Some(sha) = required_commit_sha {
            let trimmed_sha = sha.trim();
            if !trimmed_sha.is_empty() {
                let verify = transport
                    .exec(
                        &[
                            "git".into(),
                            "-C".into(),
                            resolved.git_dir.clone(),
                            "cat-file".into(),
                            "-e".into(),
                            format!("{trimmed_sha}^{{commit}}"),
                        ],
                        None,
                        MIRROR_GIT_TIMEOUT,
                    )
                    .await?;
                if verify.exit_code != 0 {
                    return Err(EngineError::GitFailed {
                        repo: resolved.repo_slug.clone(),
                        message: format!(
                            "stacked parent commit `{trimmed_sha}` is not present in mirror `{}` after fetch",
                            resolved.git_dir
                        ),
                    });
                }
            }
        }

        Ok(())
    }
}
