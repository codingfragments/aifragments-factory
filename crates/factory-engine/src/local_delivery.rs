//! Zero-token Coordinator Local Git Delivery Executor & Fail-Closed Dirty-Tree Guard
//! (Track 2B / `fb-1bbd62e1`).
//!
//! Enables local-only repositories (no git remote) and non-GitHub repositories (no PR plugin)
//! to complete full multi-Change Workflow v2 runs without touching `gh` or failing at `push_pr`:
//! - `DeliveryMode::LocalBranch`: verifies Change branch ref exists in the repository object store
//!   and records a durable local-delivery row without modifying `default_branch` or the source checkout.
//! - `DeliveryMode::LocalMerge`: checks `git status --porcelain` on the source checkout; if
//!   `default_branch` is checked out and dirty (or on merge conflict), fails closed into a
//!   `HumanStageDecision` gate (`retry_after_clean` / `keep_local_branch` / `merge_integration_branch`).
//!   Merging into a non-checked-out branch (including `factory/<run-slug>`) uses an isolated
//!   temporary git worktree so dirty user checkouts on `main` are NEVER touched!

use std::path::Path;
use std::time::Duration;

use factory_domain::*;
use factory_transport::NodeTransport;
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};

const LOCAL_GIT_TIMEOUT: Duration = Duration::from_secs(60);

/// Synthetic human stage ID opened when `local_merge` hits a dirty source working tree or conflict.
pub const LOCAL_MERGE_GATE_STAGE_ID: &str = "local_merge_gate";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalMergeBlockKind {
    DirtyWorkingTree,
    MergeConflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalRepoDeliveryOutcome {
    Delivered {
        pr_record: Box<ChangeRepoPr>,
    },
    NeedsHumanGate {
        repo_id: String,
        repo_slug: String,
        kind: LocalMergeBlockKind,
        detail: String,
        integration_branch: String,
    },
}

/// Inspect whether `repo` has at least one configured git remote (`git_url` or `git remote` output).
pub async fn detect_repo_has_git_remote(transport: &dyn NodeTransport, repo: &Repository) -> bool {
    if repo
        .git_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty())
    {
        return true;
    }
    let local_path = repo.local_path.trim();
    if local_path.is_empty() {
        return false;
    }
    match transport
        .exec(
            &[
                "git".into(),
                "-C".into(),
                local_path.into(),
                "remote".into(),
            ],
            None,
            LOCAL_GIT_TIMEOUT,
        )
        .await
    {
        Ok(out) if out.exit_code == 0 => out.stdout.lines().any(|l| !l.trim().is_empty()),
        _ => false,
    }
}

/// Deterministic per-repository `DeliveryMode` resolver (Track 2B / Locked Decision #7).
/// Precedence: explicit workflow `delivery_mode` (non-`Auto`) → explicit `Repository.delivery_mode`
/// (non-`Auto`) → `Auto` detection from `(has_git_remote, pr_plugin_active)`.
pub fn resolve_effective_repo_delivery_mode(
    repo: &Repository,
    workflow_override: Option<RepositoryDeliveryMode>,
    has_git_remote: bool,
    pr_plugin_active: bool,
) -> (DeliveryMode, String) {
    let explicit = match workflow_override {
        Some(m) if m != RepositoryDeliveryMode::Auto => Some((m, "workflow parameter")),
        _ => match repo.delivery_mode {
            RepositoryDeliveryMode::Auto => None,
            m => Some((m, "repository setting")),
        },
    };
    if let Some((mode, source)) = explicit {
        return match mode {
            RepositoryDeliveryMode::RemotePr => (
                DeliveryMode::RemotePr,
                format!("explicit {source}: remote_pr"),
            ),
            RepositoryDeliveryMode::LocalMerge => (
                DeliveryMode::LocalMerge,
                format!("explicit {source}: local_merge"),
            ),
            RepositoryDeliveryMode::LocalBranch => (
                DeliveryMode::LocalBranch,
                format!("explicit {source}: local_branch"),
            ),
            RepositoryDeliveryMode::Auto => unreachable!(),
        };
    }

    if has_git_remote && pr_plugin_active {
        (
            DeliveryMode::RemotePr,
            "auto: git remote + active PR plugin".into(),
        )
    } else if !has_git_remote {
        (
            DeliveryMode::LocalMerge,
            "auto: local-only repository (no git remote)".into(),
        )
    } else {
        (
            DeliveryMode::LocalBranch,
            "auto: git remote present, no PR plugin configured".into(),
        )
    }
}

/// Deterministic local integration branch name offered as option #3 on dirty-tree gates.
pub fn integration_branch_for_run(requirement_slug: &str, run_id: &str) -> String {
    let mut clean: String = requirement_slug
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while clean.contains("--") {
        clean = clean.replace("--", "-");
    }
    let clean = clean.trim_matches('-');
    let short_slug = if clean.is_empty() {
        "run"
    } else if clean.len() > 40 {
        &clean[..40]
    } else {
        clean
    };
    let short_id = run_id
        .trim_start_matches("run-")
        .chars()
        .take(8)
        .collect::<String>();
    format!("factory/{short_slug}-{short_id}")
}

async fn run_git(
    transport: &dyn NodeTransport,
    cwd: &str,
    args: &[&str],
) -> EngineResult<(i32, String, String)> {
    let mut argv = Vec::with_capacity(args.len() + 3);
    argv.push("git".to_string());
    argv.push("-C".to_string());
    argv.push(cwd.to_string());
    for a in args {
        argv.push((*a).to_string());
    }
    let out = transport.exec(&argv, None, LOCAL_GIT_TIMEOUT).await?;
    Ok((out.exit_code, out.stdout, out.stderr))
}

fn deterministic_local_pr_id(change_id: &str, repo_id: &str) -> String {
    let raw = format!("pr-{change_id}-{repo_id}");
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(120)
        .collect();
    sanitized
}

/// Deliver one local repository (`LocalBranch` or `LocalMerge`) for a verified Change.
/// Never touches dirty source working trees; returns `LocalRepoDeliveryOutcome::NeedsHumanGate`
/// fail-closed whenever the target branch is checked out with uncommitted edits or a merge conflicts.
#[allow(clippy::too_many_arguments)]
pub async fn deliver_single_local_repo(
    transport: &dyn NodeTransport,
    work_root: &Path,
    run_id: &str,
    requirement_slug: &str,
    change: &Change,
    repo: &Repository,
    worktree: &RepoWorktree,
    delivery_mode: DeliveryMode,
    merge_mode: MergeMode,
    target_branch_override: Option<&str>,
    merge_order: u32,
    now_ms: i64,
) -> EngineResult<LocalRepoDeliveryOutcome> {
    let integration_branch = integration_branch_for_run(requirement_slug, run_id);
    let target_branch = target_branch_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(repo.default_branch.as_str());

    let (rc, head_out, head_err) =
        run_git(transport, &worktree.path, &["rev-parse", "HEAD"]).await?;
    if rc != 0 || head_out.trim().is_empty() {
        return Err(EngineError::InvalidState(format!(
            "failed to read HEAD commit in worktree `{}`: {}",
            worktree.path,
            head_err.trim()
        )));
    }
    let change_head_sha = head_out.trim().to_string();

    // Ensure the Change branch ref points at `change_head_sha` in the shared git repository.
    let branch_ref = format!("refs/heads/{}", worktree.branch);
    let (rc_br, _, _) = run_git(
        transport,
        &worktree.path,
        &["rev-parse", "--verify", &branch_ref],
    )
    .await?;
    if rc_br != 0 {
        let (rc_upd, _, upd_err) = run_git(
            transport,
            &worktree.path,
            &["branch", "-f", &worktree.branch, &change_head_sha],
        )
        .await?;
        if rc_upd != 0 {
            return Err(EngineError::InvalidState(format!(
                "failed to materialize local branch `{}`: {}",
                worktree.branch,
                upd_err.trim()
            )));
        }
    }

    let pr_id = deterministic_local_pr_id(&change.id, &repo.id);

    if delivery_mode == DeliveryMode::LocalBranch {
        return Ok(LocalRepoDeliveryOutcome::Delivered {
            pr_record: Box::new(ChangeRepoPr {
                id: pr_id,
                run_id: run_id.to_string(),
                plan_id: change.plan_id.clone(),
                change_id: change.id.clone(),
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                delivery_mode: DeliveryMode::LocalBranch,
                branch: worktree.branch.clone(),
                base_branch: repo.default_branch.clone(),
                merge_order,
                pr_number: None,
                pr_url: None,
                pr_title: Some(format!(
                    "Local branch ready: {} ({})",
                    worktree.branch, change.title
                )),
                checks_summary: None,
                last_polled_at_ms: Some(now_ms),
                last_poll_error: None,
                expected_head_sha: Some(change_head_sha.clone()),
                remote_head_sha: Some(change_head_sha.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: Some(change_head_sha),
                state: ChangePrState::Merged,
                cursor_json: "{}".into(),
                updated_at_ms: now_ms,
            }),
        });
    }

    // DeliveryMode::LocalMerge
    let source_path = repo.local_path.trim();
    if source_path.is_empty() {
        return Err(EngineError::InvalidState(format!(
            "repository `{}` has no local_path configured for local_merge",
            repo.slug
        )));
    }

    let (rc_cur, cur_branch_out, _) = run_git(
        transport,
        source_path,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )
    .await?;
    let checked_out_branch = if rc_cur == 0 {
        Some(cur_branch_out.trim().to_string())
    } else {
        None
    };
    let target_is_checked_out = checked_out_branch.as_deref() == Some(target_branch);

    if target_is_checked_out {
        // FAIL CLOSED: check `git status --porcelain` before executing ANY mutating command!
        let (rc_st, status_out, status_err) =
            run_git(transport, source_path, &["status", "--porcelain"]).await?;
        if rc_st != 0 {
            return Err(EngineError::InvalidState(format!(
                "failed to inspect working tree status in `{source_path}`: {}",
                status_err.trim()
            )));
        }
        if !status_out.trim().is_empty() {
            let preview: Vec<&str> = status_out.lines().take(6).collect();
            return Ok(LocalRepoDeliveryOutcome::NeedsHumanGate {
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                kind: LocalMergeBlockKind::DirtyWorkingTree,
                detail: format!(
                    "Local repository `{}` has uncommitted changes on checked-out branch `{target_branch}`:\n{}",
                    repo.slug,
                    preview.join("\n")
                ),
                integration_branch,
            });
        }
        // Clean checked-out target branch: execute merge directly in `source_path` with clean rollback on conflict!
        match apply_local_git_merge_in_dir(
            transport,
            source_path,
            &worktree.branch,
            &change_head_sha,
            merge_mode,
            &format!("{} ({})", change.title, change.slug),
        )
        .await?
        {
            Ok(merged_sha) => {
                return Ok(LocalRepoDeliveryOutcome::Delivered {
                    pr_record: Box::new(build_local_merged_record(
                        pr_id,
                        run_id,
                        change,
                        repo,
                        worktree,
                        target_branch,
                        &change_head_sha,
                        &merged_sha,
                        merge_order,
                        now_ms,
                    )),
                });
            }
            Err(conflict_msg) => {
                return Ok(LocalRepoDeliveryOutcome::NeedsHumanGate {
                    repo_id: repo.id.clone(),
                    repo_slug: repo.slug.clone(),
                    kind: LocalMergeBlockKind::MergeConflict,
                    detail: format!(
                        "Merging `{}` into `{target_branch}` in `{}` encountered conflicts: {conflict_msg}",
                        worktree.branch, repo.slug
                    ),
                    integration_branch,
                });
            }
        }
    }

    // Target branch is NOT checked out in `source_path` (e.g. `factory/<run-slug>` or user is on another branch):
    // merge cleanly inside a temporary git worktree so the user's checkout is NEVER touched!
    let temp_wt_dir = work_root
        .join("local-merges")
        .join(format!("lm-{}", Uuid::new_v4().simple()));
    if let Some(parent) = temp_wt_dir.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let temp_wt_s = temp_wt_dir.to_string_lossy().into_owned();

    // Ensure `target_branch` exists (creating from `repo.default_branch` when opening a new integration branch).
    let target_ref = format!("refs/heads/{target_branch}");
    let (rc_has_target, _, _) = run_git(
        transport,
        source_path,
        &["rev-parse", "--verify", &target_ref],
    )
    .await?;
    let add_res = if rc_has_target == 0 {
        run_git(
            transport,
            source_path,
            &["worktree", "add", &temp_wt_s, target_branch],
        )
        .await?
    } else {
        run_git(
            transport,
            source_path,
            &[
                "worktree",
                "add",
                "-b",
                target_branch,
                &temp_wt_s,
                &repo.default_branch,
            ],
        )
        .await?
    };
    if add_res.0 != 0 {
        return Err(EngineError::InvalidState(format!(
            "failed to create temporary merge worktree for `{target_branch}` in `{}`: {}",
            repo.slug,
            add_res.2.trim()
        )));
    }

    let merge_outcome = apply_local_git_merge_in_dir(
        transport,
        &temp_wt_s,
        &worktree.branch,
        &change_head_sha,
        merge_mode,
        &format!("{} ({})", change.title, change.slug),
    )
    .await;

    // Always clean up temporary merge worktree unconditionally!
    let _ = run_git(
        transport,
        source_path,
        &["worktree", "remove", "--force", &temp_wt_s],
    )
    .await;
    let _ = std::fs::remove_dir_all(&temp_wt_dir);

    match merge_outcome? {
        Ok(merged_sha) => Ok(LocalRepoDeliveryOutcome::Delivered {
            pr_record: Box::new(build_local_merged_record(
                pr_id,
                run_id,
                change,
                repo,
                worktree,
                target_branch,
                &change_head_sha,
                &merged_sha,
                merge_order,
                now_ms,
            )),
        }),
        Err(conflict_msg) => Ok(LocalRepoDeliveryOutcome::NeedsHumanGate {
            repo_id: repo.id.clone(),
            repo_slug: repo.slug.clone(),
            kind: LocalMergeBlockKind::MergeConflict,
            detail: format!(
                "Merging `{}` into `{target_branch}` in `{}` encountered conflicts: {conflict_msg}",
                worktree.branch, repo.slug
            ),
            integration_branch,
        }),
    }
}

async fn apply_local_git_merge_in_dir(
    transport: &dyn NodeTransport,
    dir: &str,
    source_branch: &str,
    source_sha: &str,
    merge_mode: MergeMode,
    commit_subject: &str,
) -> EngineResult<Result<String, String>> {
    // Check if `source_sha` is already an ancestor of HEAD (idempotent no-op retry!).
    let (rc_anc, _, _) = run_git(
        transport,
        dir,
        &["merge-base", "--is-ancestor", source_sha, "HEAD"],
    )
    .await?;
    if rc_anc == 0 {
        let (_, head_now, _) = run_git(transport, dir, &["rev-parse", "HEAD"]).await?;
        return Ok(Ok(head_now.trim().to_string()));
    }

    match merge_mode {
        MergeMode::Squash => {
            let (rc, out, err) =
                run_git(transport, dir, &["merge", "--squash", source_branch]).await?;
            if rc != 0 {
                let _ = run_git(transport, dir, &["reset", "--hard", "HEAD"]).await;
                let _ = run_git(transport, dir, &["clean", "-fd"]).await;
                return Ok(Err(format!("{}{}", out.trim(), err.trim())));
            }
            let (rc_c, _, err_c) =
                run_git(transport, dir, &["commit", "-m", commit_subject]).await?;
            if rc_c != 0 {
                let _ = run_git(transport, dir, &["reset", "--hard", "HEAD"]).await;
                return Err(EngineError::InvalidState(format!(
                    "local squash commit failed in `{dir}`: {}",
                    err_c.trim()
                )));
            }
        }
        MergeMode::Merge => {
            let (rc, out, err) = run_git(
                transport,
                dir,
                &["merge", "--no-ff", source_branch, "-m", commit_subject],
            )
            .await?;
            if rc != 0 {
                let _ = run_git(transport, dir, &["merge", "--abort"]).await;
                return Ok(Err(format!("{}{}", out.trim(), err.trim())));
            }
        }
        MergeMode::Rebase => {
            // Try clean fast-forward first; if target moved ahead, merge cleanly or report conflict.
            let (rc_ff, _, _) =
                run_git(transport, dir, &["merge", "--ff-only", source_branch]).await?;
            if rc_ff != 0 {
                let (rc, out, err) = run_git(
                    transport,
                    dir,
                    &["merge", "--no-ff", source_branch, "-m", commit_subject],
                )
                .await?;
                if rc != 0 {
                    let _ = run_git(transport, dir, &["merge", "--abort"]).await;
                    return Ok(Err(format!("{}{}", out.trim(), err.trim())));
                }
            }
        }
    }

    let (rc_h, head_now, err_h) = run_git(transport, dir, &["rev-parse", "HEAD"]).await?;
    if rc_h != 0 || head_now.trim().is_empty() {
        return Err(EngineError::InvalidState(format!(
            "failed to read merged HEAD commit in `{dir}`: {}",
            err_h.trim()
        )));
    }
    Ok(Ok(head_now.trim().to_string()))
}

#[allow(clippy::too_many_arguments)]
fn build_local_merged_record(
    pr_id: String,
    run_id: &str,
    change: &Change,
    repo: &Repository,
    worktree: &RepoWorktree,
    target_branch: &str,
    change_head_sha: &str,
    merged_sha: &str,
    merge_order: u32,
    now_ms: i64,
) -> ChangeRepoPr {
    ChangeRepoPr {
        id: pr_id,
        run_id: run_id.to_string(),
        plan_id: change.plan_id.clone(),
        change_id: change.id.clone(),
        repo_id: repo.id.clone(),
        repo_slug: repo.slug.clone(),
        delivery_mode: DeliveryMode::LocalMerge,
        branch: worktree.branch.clone(),
        base_branch: target_branch.to_string(),
        merge_order,
        pr_number: None,
        pr_url: None,
        pr_title: Some(format!(
            "Merged locally into {target_branch}: {}",
            change.title
        )),
        checks_summary: None,
        last_polled_at_ms: Some(now_ms),
        last_poll_error: None,
        expected_head_sha: Some(change_head_sha.to_string()),
        remote_head_sha: Some(merged_sha.to_string()),
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: None,
        branch_point_sha: None,
        restack_state: RestackState::Idle,
        merge_commit_sha: Some(merged_sha.to_string()),
        state: ChangePrState::Merged,
        cursor_json: "{}".into(),
        updated_at_ms: now_ms,
    }
}
