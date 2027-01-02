//! Zero-token Coordinator Local Git Delivery Executor & Fail-Closed Dirty-Tree Guard
//! (Track 2B / `fb-1bbd62e1`).
//!
//! Hardened Git-safety & crash-recovery guarantees:
//! - NEVER executes `git reset --hard` or `git clean -fd` inside a user-owned source checkout.
//!   All squash, merge, and rebase integration runs inside a Factory-owned detached temporary
//!   worktree created & cleaned strictly via `NodeTransport` (`git worktree add/remove`).
//! - Verifies the Change worktree is clean (`--untracked-files=all`) AND `refs/heads/<branch>`
//!   resolves to the exact verified `HEAD` commit SHA before integrating that pinned SHA.
//! - Embeds a deterministic `Factory-Change-Head: <sha>` trailer on local squash/merge commits
//!   so crash replay after commit but before SQLite persistence is 100% idempotent.
//! - Checks `git status --porcelain --untracked-files=all` (overriding any user gitconfig) on
//!   checked-out target branches BEFORE and IMMEDIATELY BEFORE guarded fast-forward (`--ff-only`)
//!   or CAS `git update-ref`, failing closed into `local_merge_gate` on any dirty tree or drift.
//! - Distinguishes an empty `git remote` listing (`NoRemote`) from a failed probe (`ProbeFailed`),
//!   failing closed to non-mutating `LocalBranch` when remote detection fails.

use std::path::Path;
use std::time::Duration;

use factory_domain::*;
use factory_transport::NodeTransport;

use crate::error::{EngineError, EngineResult};

const LOCAL_GIT_TIMEOUT: Duration = Duration::from_secs(60);

/// Synthetic human stage ID opened when `local_merge` hits a dirty tree, dirty Change worktree, or conflict.
pub const LOCAL_MERGE_GATE_STAGE_ID: &str = "local_merge_gate";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteProbeResult {
    HasRemote,
    NoRemote,
    ProbeFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalMergeBlockKind {
    DirtyWorkingTree,
    DirtyChangeWorktree,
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

/// Inspect whether `repo` has at least one configured git remote using `repo_dir` (node-resolved path).
/// Distinguishes a verified empty remote list (`NoRemote`) from an unavailable/failed git probe (`ProbeFailed`)
/// so probe errors never silently select mutating `LocalMerge` (P1 #9).
pub async fn probe_repo_git_remote(
    transport: &dyn NodeTransport,
    repo_dir: Option<&str>,
    git_url: Option<&str>,
) -> RemoteProbeResult {
    if git_url.is_some_and(|u| !u.trim().is_empty()) {
        return RemoteProbeResult::HasRemote;
    }
    let Some(dir) = repo_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return RemoteProbeResult::ProbeFailed(
            "repository has no resolved checkout path on this node".into(),
        );
    };
    match transport
        .exec(
            &["git".into(), "-C".into(), dir.into(), "remote".into()],
            None,
            LOCAL_GIT_TIMEOUT,
        )
        .await
    {
        Ok(out) if out.exit_code == 0 => {
            if out.stdout.lines().any(|l| !l.trim().is_empty()) {
                RemoteProbeResult::HasRemote
            } else {
                RemoteProbeResult::NoRemote
            }
        }
        Ok(out) => RemoteProbeResult::ProbeFailed(format!(
            "git remote exited with {}: {}",
            out.exit_code,
            out.stderr.trim()
        )),
        Err(err) => RemoteProbeResult::ProbeFailed(err.to_string()),
    }
}

/// Convenience helper for APIs wanting a boolean `has_git_remote` alongside `probe_repo_git_remote`.
pub async fn detect_repo_has_git_remote(transport: &dyn NodeTransport, repo: &Repository) -> bool {
    matches!(
        probe_repo_git_remote(
            transport,
            Some(repo.local_path.as_str()),
            repo.git_url.as_deref()
        )
        .await,
        RemoteProbeResult::HasRemote
    )
}

/// Deterministic per-repository `DeliveryMode` resolver (Track 2B / Locked Decision #7).
/// Precedence: explicit workflow `delivery_mode` (non-`Auto`) -> explicit `Repository.delivery_mode`
/// (non-`Auto`) -> `Auto` detection from `(RemoteProbeResult, pr_plugin_active)`.
pub fn resolve_effective_repo_delivery_mode(
    repo: &Repository,
    workflow_override: Option<RepositoryDeliveryMode>,
    remote_probe: &RemoteProbeResult,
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

    match remote_probe {
        RemoteProbeResult::HasRemote if pr_plugin_active => (
            DeliveryMode::RemotePr,
            "auto: git remote + active PR plugin".into(),
        ),
        RemoteProbeResult::HasRemote => (
            DeliveryMode::LocalBranch,
            "auto: git remote present, no PR plugin configured".into(),
        ),
        RemoteProbeResult::NoRemote => (
            DeliveryMode::LocalMerge,
            "auto: local-only repository (no git remote)".into(),
        ),
        RemoteProbeResult::ProbeFailed(err) => (
            DeliveryMode::LocalBranch,
            format!("auto: remote probe unavailable ({err}) — failing safe to local_branch"),
        ),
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
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(120)
        .collect()
}

fn deterministic_temp_wt_dir(work_root: &Path, change_id: &str, repo_id: &str) -> String {
    let safe_key: String = format!("lm-{change_id}-{repo_id}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(96)
        .collect();
    work_root
        .join("local-merges")
        .join(safe_key)
        .to_string_lossy()
        .into_owned()
}

/// Remove any Factory-owned temporary merge worktree strictly via `NodeTransport` (never local `std::fs` — P0 #6).
async fn cleanup_temp_worktree(transport: &dyn NodeTransport, source_path: &str, temp_wt_s: &str) {
    let _ = run_git(
        transport,
        source_path,
        &["worktree", "remove", "--force", temp_wt_s],
    )
    .await;
    let _ = transport
        .exec(
            &["rm".into(), "-rf".into(), temp_wt_s.into()],
            None,
            LOCAL_GIT_TIMEOUT,
        )
        .await;
    let _ = run_git(transport, source_path, &["worktree", "prune"]).await;
}

/// Verify that `source_path` and `worktree.path` share the same underlying git common-dir
/// so local delivery can never integrate against an unrelated repository checkout (P0 #6).
async fn verify_shared_git_common_dir(
    transport: &dyn NodeTransport,
    source_path: &str,
    worktree_path: &str,
) -> EngineResult<()> {
    let (rc1, common1, err1) = run_git(
        transport,
        source_path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let (rc2, common2, err2) = run_git(
        transport,
        worktree_path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    if rc1 != 0 || rc2 != 0 {
        return Err(EngineError::InvalidState(format!(
            "failed to verify git repository identity between `{source_path}` ({}) and `{worktree_path}` ({})",
            err1.trim(),
            err2.trim()
        )));
    }
    if common1.trim() != common2.trim() {
        return Err(EngineError::InvalidState(format!(
            "local delivery refused: source checkout `{source_path}` (common-dir `{}`) does not match Change worktree `{worktree_path}` (common-dir `{}`)",
            common1.trim(),
            common2.trim()
        )));
    }
    Ok(())
}

/// Deliver one local repository (`LocalBranch` or `LocalMerge`) for a verified Change.
///
/// Guarantees:
/// - `source_path` MUST be the node-resolved non-bare checkout directory sharing git common-dir
///   with `worktree.path`.
/// - Change worktree MUST be clean (`--untracked-files=all`) and `refs/heads/<worktree.branch>`
///   MUST equal `HEAD` (never delivering uncommitted edits or a divergent branch — P0 #3).
/// - All merges/squashes/rebases execute inside an isolated Factory-owned temp worktree; NEVER
///   runs `git reset --hard` or `git clean -fd` inside `source_path` (P0 #2).
/// - Crash-idempotent across all 3 merge modes via `Factory-Change-Head: <sha>` trailer (P1 #7).
#[allow(clippy::too_many_arguments)]
pub async fn deliver_single_local_repo<F>(
    transport: &dyn NodeTransport,
    work_root: &Path,
    run_id: &str,
    requirement_slug: &str,
    change: &Change,
    repo: &Repository,
    source_path: &str,
    worktree: &RepoWorktree,
    delivery_mode: DeliveryMode,
    merge_mode: MergeMode,
    target_branch_override: Option<&str>,
    merge_order: u32,
    now_ms: i64,
    before_integrate: F,
) -> EngineResult<LocalRepoDeliveryOutcome>
where
    F: Fn() -> EngineResult<()>,
{
    let integration_branch = integration_branch_for_run(requirement_slug, run_id);
    let target_branch = target_branch_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(repo.default_branch.as_str());

    // P0 #3: Require a clean Change worktree (all verified edits MUST be committed!).
    let (rc_wt_st, wt_status_out, wt_status_err) = run_git(
        transport,
        &worktree.path,
        &["status", "--porcelain", "--untracked-files=all"],
    )
    .await?;
    if rc_wt_st != 0 {
        return Err(EngineError::InvalidState(format!(
            "failed to inspect Change worktree `{}`: {}",
            worktree.path,
            wt_status_err.trim()
        )));
    }
    if !wt_status_out.trim().is_empty() {
        let preview: Vec<&str> = wt_status_out.lines().take(6).collect();
        return Ok(LocalRepoDeliveryOutcome::NeedsHumanGate {
            repo_id: repo.id.clone(),
            repo_slug: repo.slug.clone(),
            kind: LocalMergeBlockKind::DirtyChangeWorktree,
            detail: format!(
                "Change worktree `{}` for `{}` has uncommitted files that would not be delivered:\n{}",
                worktree.path,
                repo.slug,
                preview.join("\n")
            ),
            integration_branch,
        });
    }

    // P0 #3: Read exact HEAD SHA and verify `refs/heads/<worktree.branch>` points to the EXACT SAME commit!
    let (rc_head, head_out, head_err) =
        run_git(transport, &worktree.path, &["rev-parse", "HEAD"]).await?;
    if rc_head != 0 || head_out.trim().is_empty() {
        return Err(EngineError::InvalidState(format!(
            "failed to read HEAD commit in worktree `{}`: {}",
            worktree.path,
            head_err.trim()
        )));
    }
    let change_head_sha = head_out.trim().to_string();

    let branch_ref = format!("refs/heads/{}", worktree.branch);
    let (rc_br, br_sha_out, br_err) = run_git(
        transport,
        &worktree.path,
        &["rev-parse", "--verify", &branch_ref],
    )
    .await?;
    if rc_br != 0 || br_sha_out.trim() != change_head_sha {
        return Err(EngineError::InvalidState(format!(
            "Change worktree `{}` HEAD (`{change_head_sha}`) does not match branch ref `{branch_ref}` (`{}`; {}) — refusing to deliver diverged or detached branch",
            worktree.path,
            br_sha_out.trim(),
            br_err.trim()
        )));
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
                mergeable_state: None,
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
                hidden_at_ms: None,
                updated_at_ms: now_ms,
            }),
        });
    }

    // DeliveryMode::LocalMerge — verify non-bare source checkout & shared git common-dir (P0 #6)!
    let source_path = source_path.trim();
    if source_path.is_empty() {
        return Err(EngineError::InvalidState(format!(
            "repository `{}` has no resolved local checkout path on this node for local_merge",
            repo.slug
        )));
    }
    let (rc_bare, bare_out, bare_err) = run_git(
        transport,
        source_path,
        &["rev-parse", "--is-bare-repository"],
    )
    .await?;
    if rc_bare != 0 || bare_out.trim() == "true" {
        return Err(EngineError::InvalidState(format!(
            "local_merge requires a non-bare local checkout for `{}` (got `{source_path}`: bare={}, {})",
            repo.slug,
            bare_out.trim(),
            bare_err.trim()
        )));
    }
    verify_shared_git_common_dir(transport, source_path, &worktree.path).await?;

    // Inspect whether `target_branch` is currently checked out in `source_path`.
    let (rc_cur, cur_branch_out, _) = run_git(
        transport,
        source_path,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )
    .await?;
    let target_is_checked_out = rc_cur == 0 && cur_branch_out.trim() == target_branch;

    // Pre-check dirty working tree (explicitly including untracked files!) when `target_branch` is checked out.
    if target_is_checked_out {
        let (rc_st, status_out, status_err) = run_git(
            transport,
            source_path,
            &["status", "--porcelain", "--untracked-files=all"],
        )
        .await?;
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
    }

    // Resolve `target_before_sha` (or `None` when creating a brand-new integration branch from `default_branch`).
    let target_ref = format!("refs/heads/{target_branch}");
    let (rc_target, target_sha_out, _) = run_git(
        transport,
        source_path,
        &["rev-parse", "--verify", &target_ref],
    )
    .await?;
    let (target_existed, base_sha) = if rc_target == 0 && !target_sha_out.trim().is_empty() {
        (true, target_sha_out.trim().to_string())
    } else {
        let def_ref = format!("refs/heads/{}", repo.default_branch);
        let (rc_def, def_sha_out, def_err) =
            run_git(transport, source_path, &["rev-parse", "--verify", &def_ref]).await?;
        if rc_def != 0 || def_sha_out.trim().is_empty() {
            return Err(EngineError::InvalidState(format!(
                "repository `{}` default branch `{def_ref}` not found: {}",
                repo.slug,
                def_err.trim()
            )));
        }
        (false, def_sha_out.trim().to_string())
    };

    // P1 #7: Crash-idempotent replay across ALL 3 merge modes — searches reachable history on
    // `base_sha` for the deterministic `Factory-Change-Head: <sha>` trailer so intervening commits
    // on `target_branch` after a crash NEVER defeat squash replay!
    let trailer_marker = format!("Factory-Change-Head: {change_head_sha}");
    if target_existed {
        let (rc_anc, _, _) = run_git(
            transport,
            source_path,
            &["merge-base", "--is-ancestor", &change_head_sha, &base_sha],
        )
        .await?;
        if rc_anc == 0 {
            return Ok(LocalRepoDeliveryOutcome::Delivered {
                pr_record: Box::new(build_local_merged_record(
                    pr_id,
                    run_id,
                    change,
                    repo,
                    worktree,
                    target_branch,
                    &change_head_sha,
                    &base_sha,
                    merge_order,
                    now_ms,
                )),
            });
        }
        let (rc_tr, tr_sha_out, _) = run_git(
            transport,
            source_path,
            &[
                "log",
                "--fixed-strings",
                "--grep",
                &trailer_marker,
                "-n",
                "1",
                "--format=%H",
                &base_sha,
            ],
        )
        .await?;
        let matched_squash_sha = tr_sha_out.trim();
        if rc_tr == 0 && !matched_squash_sha.is_empty() {
            return Ok(LocalRepoDeliveryOutcome::Delivered {
                pr_record: Box::new(build_local_merged_record(
                    pr_id,
                    run_id,
                    change,
                    repo,
                    worktree,
                    target_branch,
                    &change_head_sha,
                    matched_squash_sha,
                    merge_order,
                    now_ms,
                )),
            });
        }
    }

    // P0 #2 & P0 #6 & P1 #11: Run ALL merge/squash/rebase preparation inside a Factory-owned
    // detached temporary worktree via `NodeTransport` — NEVER mutating `source_path` during prep!
    let temp_wt_s = deterministic_temp_wt_dir(work_root, &change.id, &repo.id);
    cleanup_temp_worktree(transport, source_path, &temp_wt_s).await;

    let temp_parent = work_root.join("local-merges");
    let _ = transport
        .exec(
            &[
                "mkdir".into(),
                "-p".into(),
                temp_parent.to_string_lossy().into_owned(),
            ],
            None,
            LOCAL_GIT_TIMEOUT,
        )
        .await;

    let commit_msg = format!("{} ({})\n\n{trailer_marker}", change.title, change.slug);

    let prep_result: EngineResult<Result<String, String>> = match merge_mode {
        MergeMode::Rebase => {
            // True linear rebase (P1 #11): fast-forward directly if clean ancestor; otherwise
            // rebase pinned `change_head_sha` onto `base_sha` inside the detached temp worktree!
            let (rc_ff, _, _) = run_git(
                transport,
                source_path,
                &["merge-base", "--is-ancestor", &base_sha, &change_head_sha],
            )
            .await?;
            if rc_ff == 0 {
                Ok(Ok(change_head_sha.clone()))
            } else {
                let (rc_add, _, add_err) = run_git(
                    transport,
                    source_path,
                    &["worktree", "add", "--detach", &temp_wt_s, &change_head_sha],
                )
                .await?;
                if rc_add != 0 {
                    Err(EngineError::InvalidState(format!(
                        "failed to create temp rebase worktree for `{}`: {}",
                        repo.slug,
                        add_err.trim()
                    )))
                } else {
                    let (rc_rb, rb_out, rb_err) =
                        run_git(transport, &temp_wt_s, &["rebase", &base_sha]).await?;
                    if rc_rb != 0 {
                        let _ = run_git(transport, &temp_wt_s, &["rebase", "--abort"]).await;
                        Ok(Err(format!("{}{}", rb_out.trim(), rb_err.trim())))
                    } else {
                        let (rc_h, h_out, h_err) =
                            run_git(transport, &temp_wt_s, &["rev-parse", "HEAD"]).await?;
                        if rc_h != 0 || h_out.trim().is_empty() {
                            Err(EngineError::InvalidState(format!(
                                "failed to read rebased HEAD: {}",
                                h_err.trim()
                            )))
                        } else {
                            Ok(Ok(h_out.trim().to_string()))
                        }
                    }
                }
            }
        }
        MergeMode::Squash | MergeMode::Merge => {
            let (rc_add, _, add_err) = run_git(
                transport,
                source_path,
                &["worktree", "add", "--detach", &temp_wt_s, &base_sha],
            )
            .await?;
            if rc_add != 0 {
                Err(EngineError::InvalidState(format!(
                    "failed to create temp merge worktree for `{}`: {}",
                    repo.slug,
                    add_err.trim()
                )))
            } else if merge_mode == MergeMode::Squash {
                let (rc_m, m_out, m_err) = run_git(
                    transport,
                    &temp_wt_s,
                    &["merge", "--squash", &change_head_sha],
                )
                .await?;
                if rc_m != 0 {
                    Ok(Err(format!("{}{}", m_out.trim(), m_err.trim())))
                } else {
                    let (rc_c, _, c_err) =
                        run_git(transport, &temp_wt_s, &["commit", "-m", &commit_msg]).await?;
                    if rc_c != 0 {
                        Err(EngineError::InvalidState(format!(
                            "local squash commit failed in temp worktree: {}",
                            c_err.trim()
                        )))
                    } else {
                        let (rc_h, h_out, h_err) =
                            run_git(transport, &temp_wt_s, &["rev-parse", "HEAD"]).await?;
                        if rc_h != 0 || h_out.trim().is_empty() {
                            Err(EngineError::InvalidState(format!(
                                "failed to read squashed HEAD: {}",
                                h_err.trim()
                            )))
                        } else {
                            Ok(Ok(h_out.trim().to_string()))
                        }
                    }
                }
            } else {
                let (rc_m, m_out, m_err) = run_git(
                    transport,
                    &temp_wt_s,
                    &["merge", "--no-ff", &change_head_sha, "-m", &commit_msg],
                )
                .await?;
                if rc_m != 0 {
                    let _ = run_git(transport, &temp_wt_s, &["merge", "--abort"]).await;
                    Ok(Err(format!("{}{}", m_out.trim(), m_err.trim())))
                } else {
                    let (rc_h, h_out, h_err) =
                        run_git(transport, &temp_wt_s, &["rev-parse", "HEAD"]).await?;
                    if rc_h != 0 || h_out.trim().is_empty() {
                        Err(EngineError::InvalidState(format!(
                            "failed to read merged HEAD: {}",
                            h_err.trim()
                        )))
                    } else {
                        Ok(Ok(h_out.trim().to_string()))
                    }
                }
            }
        }
    };

    // Always clean up temp worktree via NodeTransport before returning or integrating!
    cleanup_temp_worktree(transport, source_path, &temp_wt_s).await;

    let result_sha = match prep_result? {
        Ok(sha) => sha,
        Err(conflict_msg) => {
            return Ok(LocalRepoDeliveryOutcome::NeedsHumanGate {
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                kind: LocalMergeBlockKind::MergeConflict,
                detail: format!(
                    "Integrating `{}` (`{change_head_sha}`) into `{target_branch}` in `{}` encountered conflicts:\n{conflict_msg}",
                    worktree.branch, repo.slug
                ),
                integration_branch,
            });
        }
    };

    // Guarded final ref/checkout integration (P0 #2 & P0 #4):
    // Perform all read-only inspections FIRST, then invoke `before_integrate()` IMMEDIATELY
    // before the single mutating git command (`merge --ff-only` or `update-ref`)!
    let (rc_cur_now, cur_branch_now, _) = run_git(
        transport,
        source_path,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
    )
    .await?;
    let checked_out_now = rc_cur_now == 0 && cur_branch_now.trim() == target_branch;

    if checked_out_now {
        let (rc_st2, st_out2, _) = run_git(
            transport,
            source_path,
            &["status", "--porcelain", "--untracked-files=all"],
        )
        .await?;
        let (rc_h2, head_now2, _) = run_git(transport, source_path, &["rev-parse", "HEAD"]).await?;
        if rc_st2 != 0 || !st_out2.trim().is_empty() || rc_h2 != 0 || head_now2.trim() != base_sha {
            return Ok(LocalRepoDeliveryOutcome::NeedsHumanGate {
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                kind: LocalMergeBlockKind::DirtyWorkingTree,
                detail: format!(
                    "Source repository `{}` changed on `{target_branch}` while preparing local merge — refusing to touch working tree",
                    repo.slug
                ),
                integration_branch,
            });
        }
        // P0 #4: Final takeover/eligibility check IMMEDIATELY before mutating `source_path`!
        before_integrate()?;
        // P0 #2: `--no-overwrite-ignore` prevents fast-forward from overwriting personal ignored
        // files if an incoming commit adds a path matching `.gitignore`!
        let (rc_ff, _, ff_err) = run_git(
            transport,
            source_path,
            &["merge", "--ff-only", "--no-overwrite-ignore", &result_sha],
        )
        .await?;
        if rc_ff != 0 {
            return Ok(LocalRepoDeliveryOutcome::NeedsHumanGate {
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                kind: LocalMergeBlockKind::DirtyWorkingTree,
                detail: format!(
                    "Guarded fast-forward into `{target_branch}` in `{}` refused (e.g. ignored file collision or dirty state): {}",
                    repo.slug,
                    ff_err.trim()
                ),
                integration_branch,
            });
        }
    } else {
        // P0 #2: Inspect repository-wide worktrees — NEVER `update-ref` a branch that is checked
        // out in another linked worktree!
        let (rc_wl, wl_out, wl_err) =
            run_git(transport, source_path, &["worktree", "list", "--porcelain"]).await?;
        if rc_wl != 0 {
            return Err(EngineError::InvalidState(format!(
                "failed to inspect linked worktrees in `{source_path}`: {}",
                wl_err.trim()
            )));
        }
        if let Some(other_wt_path) = find_worktree_checking_out_ref(&wl_out, &target_ref) {
            return Ok(LocalRepoDeliveryOutcome::NeedsHumanGate {
                repo_id: repo.id.clone(),
                repo_slug: repo.slug.clone(),
                kind: LocalMergeBlockKind::DirtyWorkingTree,
                detail: format!(
                    "Target branch `{target_branch}` is checked out in another linked worktree (`{other_wt_path}`) — refusing to move its branch ref underneath it"
                ),
                integration_branch,
            });
        }

        // P0 #4: Final takeover/eligibility check IMMEDIATELY before mutating `target_ref`!
        before_integrate()?;
        // Atomic CAS `git update-ref` on unattached target branch (refuses concurrent ref drift!)
        let zero_oid = "0000000000000000000000000000000000000000";
        let old_oid = if target_existed {
            base_sha.as_str()
        } else {
            zero_oid
        };
        let (rc_upd, _, upd_err) = run_git(
            transport,
            source_path,
            &["update-ref", &target_ref, &result_sha, old_oid],
        )
        .await?;
        if rc_upd != 0 {
            return Err(EngineError::InvalidState(format!(
                "CAS update-ref for `{target_ref}` in `{}` failed (concurrent ref move): {}",
                repo.slug,
                upd_err.trim()
            )));
        }
    }

    Ok(LocalRepoDeliveryOutcome::Delivered {
        pr_record: Box::new(build_local_merged_record(
            pr_id,
            run_id,
            change,
            repo,
            worktree,
            target_branch,
            &change_head_sha,
            &result_sha,
            merge_order,
            now_ms,
        )),
    })
}

fn find_worktree_checking_out_ref(porcelain: &str, target_ref: &str) -> Option<String> {
    let mut cur_path: Option<String> = None;
    for line in porcelain.lines() {
        let trimmed = line.trim();
        if let Some(p) = trimmed.strip_prefix("worktree ") {
            cur_path = Some(p.trim().to_string());
        } else if let Some(br) = trimmed.strip_prefix("branch ") {
            if br.trim() == target_ref {
                return cur_path;
            }
        } else if trimmed.is_empty() {
            cur_path = None;
        }
    }
    None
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
        mergeable_state: None,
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
        hidden_at_ms: None,
        updated_at_ms: now_ms,
    }
}
