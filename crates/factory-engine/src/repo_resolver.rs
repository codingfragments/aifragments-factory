//! Unified 5-tier node-aware repository path resolver & managed bare mirror refresh policy (RFC-006 §3.3).

use std::path::{Path, PathBuf};
use std::time::Duration;

use factory_domain::*;
use factory_transport::NodeTransport;

use crate::error::{EngineError, EngineResult};
use crate::worktrees::validate_safe_slug;

const MIRROR_GIT_TIMEOUT: Duration = Duration::from_secs(120);
pub const MIRROR_FETCH_REFSPEC: &str = "+refs/heads/*:refs/remotes/origin/*";

/// Normalize a credential-free Git remote URL for equality comparisons:
/// trims whitespace, trailing `/`, and optional `.git`, and lowercases ONLY scheme & host
/// while preserving exact case of username and repository path (P1 #5)!
pub fn normalize_git_remote_for_compare(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let without_git = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    if let Some((scheme, rest)) = without_git.split_once("://") {
        let (auth_host, path_part) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };
        let norm_auth_host = match auth_host.rsplit_once('@') {
            Some((user, host)) => format!("{user}@{}", host.to_ascii_lowercase()),
            None => auth_host.to_ascii_lowercase(),
        };
        return format!(
            "{}://{norm_auth_host}{path_part}",
            scheme.to_ascii_lowercase()
        );
    }
    // SCP-style `user@Host:Org/Repo` -> lowercase Host only, preserve `user` and `Org/Repo`!
    if let Some((left, path_part)) = without_git.split_once(':')
        && let Some((user, host)) = left.rsplit_once('@')
    {
        return format!("{user}@{}:{path_part}", host.to_ascii_lowercase());
    }
    without_git.to_string()
}

/// Shared node-aware PR repository path resolver (P1 #7):
/// Prefers the executing Change's materialized worktree path for `repo_id`, falling back to
/// `Repository.local_path` ONLY when running on a local node and `local_path` is non-empty.
pub fn resolve_change_pr_repo_path(
    change: &Change,
    repo_id: &str,
    repo_opt: Option<&Repository>,
    is_local_node: bool,
) -> EngineResult<String> {
    if let Some(wt) = change.workspace.repos.iter().find(|w| w.repo_id == repo_id)
        && !wt.path.trim().is_empty()
    {
        return Ok(wt.path.clone());
    }
    if is_local_node
        && let Some(repo) = repo_opt
        && !repo.local_path.trim().is_empty()
    {
        return Ok(repo.local_path.clone());
    }
    Err(EngineError::InvalidState(format!(
        "PR operation for change `{}` repo `{repo_id}` has no resolved worktree path on executing node",
        change.id
    )))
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
            // P1 #5 & P2 #5: Race-safe atomic POSIX `mkdir` lock directory with non-blocking async
            // retry aligned to `MIRROR_GIT_TIMEOUT` so concurrent initializers never block an executor thread!
            let init_lock = format!("{}.initlock", resolved.git_dir);
            let mut lock_acquired = false;
            let lock_deadline = std::time::Instant::now() + MIRROR_GIT_TIMEOUT;
            while std::time::Instant::now() < lock_deadline {
                if transport.path_exists(&head_file).await? {
                    break;
                }
                let mk = transport
                    .exec(
                        &["mkdir".into(), init_lock.clone()],
                        None,
                        MIRROR_GIT_TIMEOUT,
                    )
                    .await?;
                if mk.exit_code == 0 {
                    lock_acquired = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            if lock_acquired {
                let init_res: EngineResult<()> = async {
                    if transport.path_exists(&head_file).await? {
                        return Ok(());
                    }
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
                            message: format!(
                                "bare mirror clone failed: {}",
                                clone_out.stderr.trim()
                            ),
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
                    if transport.path_exists(mirror_path).await? {
                        let _ = transport
                            .exec(
                                &["rm".into(), "-rf".into(), "--".into(), tmp_mirror.clone()],
                                None,
                                MIRROR_GIT_TIMEOUT,
                            )
                            .await;
                        return Ok(());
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
                        return Err(EngineError::GitFailed {
                            repo: resolved.repo_slug.clone(),
                            message: format!(
                                "failed to publish bare mirror `{}`: {}",
                                resolved.git_dir,
                                mv_out.stderr.trim()
                            ),
                        });
                    }
                    Ok(())
                }
                .await;
                let _ = transport
                    .exec(&["rmdir".into(), init_lock], None, MIRROR_GIT_TIMEOUT)
                    .await;
                init_res?;
            } else if !transport.path_exists(&head_file).await? {
                return Err(EngineError::InvalidState(format!(
                    "timed out waiting for concurrent mirror initialization lock `{init_lock}`"
                )));
            }
        }

        // P1 #5: ALWAYS verify configured `remote.origin.url` regardless of whether this caller or a
        // concurrent peer initialized the mirror!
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
