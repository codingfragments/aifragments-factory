//! Squash-safe Stacked PR & Rebase-on-Main Restacker + Untruncated Hash-Pinned Conflict Inputs
//! (RFC-004 §7.2 & Acceptance Check #5).
//!
//! Guarantees:
//! - Checks `PausedForTakeover` immediately BEFORE `git rebase`, `git push`, and `pr.retarget_base`.
//! - Persists `pre_push_remote_sha` + `pending_push_head_sha` + `RestackState::RebasedPendingPush`
//!   BEFORE executing `git push --force-with-lease=<branch>:<pre_push_remote_sha>`!
//! - On restart recovery of `RebasedPendingPush`, fetches actual remote SHA and compares against
//!   BOTH `pre_push_remote_sha` and `pending_push_head_sha` (zero failed lease retry if push landed!).
//! - Preserves each descendant's old `branch_point_sha` untouched until that descendant itself rebases!
//! - Materializes full, untruncated, SHA-256-pinned conflict diff inputs under `<stage_dir>/inputs/`
//!   (never truncated by 16 KiB Task memory caps) and fails closed if any required input is missing or tampered!

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use factory_domain::*;
use factory_memory::sha256_hex;
use factory_plugins::{PrRetargetBaseRequest, PrSensorPlugin};
use factory_store::FactoryStore;
use factory_transport::NodeTransport;
use serde::{Deserialize, Serialize};

use crate::error::{EngineError, EngineResult};

const GIT_CMD_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactInputManifest {
    pub files: BTreeMap<String, String>, // filename -> 64-hex sha256
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestackOutcome {
    /// Human Takeover Lease active -> deferred cleanly with `RestackState::Pending`.
    DeferredForTakeover,
    /// Cleanly rebased, pushed with explicit expected-SHA lease, and base-retargeted!
    Completed { new_head_sha: String },
    /// Rebase hit a merge conflict -> aborted clean working tree, wrote full hash-pinned
    /// `artifact_inputs` (`conflict-report.md`, `original.diff`, `parent-merge.diff`), ready for
    /// `conflict_resolve -> merge_verify -> test_review -> pr_signoff -> push_pr` (or `human_gate`).
    ConflictDetected {
        conflicting_files: Vec<String>,
        inputs_manifest: ArtifactInputManifest,
    },
    /// Unexpected external remote push diverged from both `pre_push_remote_sha` and `pending_push_head_sha`.
    EscalatedRemoteDivergence { actual_remote_sha: String },
}

/// Materialize immutable, SHA-256-verified full diff artifacts under `<stage_dir>/inputs/`
/// (supports arbitrary diff sizes well beyond 16 KiB Task memory caps — RFC-004 §4.2 & §7.2).
pub async fn write_verified_artifact_inputs(
    transport: &dyn NodeTransport,
    stage_dir: &Path,
    files: &[(&str, &[u8])],
) -> EngineResult<ArtifactInputManifest> {
    let inputs_dir = stage_dir.join("inputs");
    transport.ensure_dir(&inputs_dir).await?;

    let mut manifest = ArtifactInputManifest {
        files: BTreeMap::new(),
    };
    for &(name, bytes) in files {
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name == "."
            || name == ".."
        {
            return Err(EngineError::InvalidBundleResource {
                path: name.to_string(),
                reason: "artifact_input filename must be a single safe segment".into(),
            });
        }
        let sha = sha256_hex(bytes);
        transport
            .write_file_atomic(&inputs_dir.join(name), bytes)
            .await?;
        manifest.files.insert(name.to_string(), sha);
    }

    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    transport
        .write_file_atomic(&inputs_dir.join("manifest.json"), &manifest_bytes)
        .await?;
    Ok(manifest)
}

/// Fail-closed verification that every required `artifact_input` exists under `<stage_dir>/inputs/`
/// and matches its recorded SHA-256 digest in `manifest.json` (RFC-004 §4.2 & P1-5).
pub async fn verify_required_artifact_inputs(
    transport: &dyn NodeTransport,
    stage_dir: &Path,
    required_names: &[String],
) -> EngineResult<BTreeMap<String, Vec<u8>>> {
    let inputs_dir = stage_dir.join("inputs");
    let (_, manifest_raw) = transport
        .read_from_offset(&inputs_dir.join("manifest.json"), 0)
        .await?;
    if manifest_raw.is_empty() {
        return Err(EngineError::BundleIntegrityConflict {
            path: inputs_dir
                .join("manifest.json")
                .to_string_lossy()
                .into_owned(),
            reason: "missing artifact_inputs manifest.json".into(),
        });
    }
    let manifest: ArtifactInputManifest = serde_json::from_slice(&manifest_raw)?;

    let mut verified = BTreeMap::new();
    for name in required_names {
        let Some(expected_sha) = manifest.files.get(name) else {
            return Err(EngineError::BundleIntegrityConflict {
                path: name.clone(),
                reason: "required artifact_input missing from manifest.json".into(),
            });
        };
        let path = inputs_dir.join(name);
        if !transport.path_exists(&path).await? {
            return Err(EngineError::BundleIntegrityConflict {
                path: path.to_string_lossy().into_owned(),
                reason: "required artifact_input file missing on disk".into(),
            });
        }
        let (_, bytes) = transport.read_from_offset(&path, 0).await?;
        let actual_sha = sha256_hex(&bytes);
        if actual_sha != *expected_sha {
            return Err(EngineError::BundleIntegrityConflict {
                path: path.to_string_lossy().into_owned(),
                reason: format!(
                    "artifact_input `{name}` digest mismatch (expected `{expected_sha}`, actual `{actual_sha}`)"
                ),
            });
        }
        verified.insert(name.clone(), bytes);
    }
    Ok(verified)
}

/// Execute or crash-recover a squash-safe stacked restack for one `ChangeRepoPr` (RFC-004 §7.2):
/// - `new_base_branch`: target PR base branch (e.g., `"main"` or parent branch after middle restack).
/// - `new_base_ref`: exact git ref/SHA to rebase `--onto` (e.g., `"origin/main"` or `<new_parent_sha>`).
/// - `conflict_stage_dir`: optional directory where full untruncated conflict inputs are materialized.
#[allow(clippy::too_many_arguments)]
pub async fn restack_change_repo_pr(
    store: &Mutex<FactoryStore>,
    transport: &dyn NodeTransport,
    pr_plugin: &dyn PrSensorPlugin,
    run_id: &str,
    change_id: &str,
    repo_id: &str,
    new_base_branch: &str,
    new_base_ref: &str,
    conflict_stage_dir: Option<&Path>,
    now_ms: i64,
) -> EngineResult<RestackOutcome> {
    let (change, mut pr_row, worktree_path) =
        load_restack_context(store, run_id, change_id, repo_id)?;

    // Per-operation takeover check #1 (before rebase):
    if is_takeover_active(store, run_id, change_id)? {
        pr_row.restack_state = RestackState::Pending;
        pr_row.updated_at_ms = now_ms;
        persist_pr(store, &pr_row)?;
        return Ok(RestackOutcome::DeferredForTakeover);
    }

    let wt = Path::new(&worktree_path);

    // --- Recovery Path A: Crash happened between `git push` and SQLite update (`RebasedPendingPush`) ---
    if pr_row.restack_state == RestackState::RebasedPendingPush {
        let actual_remote = fetch_remote_branch_sha(transport, wt, &pr_row.branch).await?;
        let pre_push = pr_row.pre_push_remote_sha.clone().unwrap_or_default();
        let pending_head = pr_row.pending_push_head_sha.clone().unwrap_or_default();

        if actual_remote.as_deref() == Some(pending_head.as_str()) && !pending_head.is_empty() {
            // Remote ALREADY accepted our push before crash -> advance directly to PushedPendingRetarget!
            pr_row.remote_head_sha = Some(pending_head.clone());
            pr_row.expected_head_sha = Some(pending_head);
            pr_row.restack_state = RestackState::PushedPendingRetarget;
            pr_row.updated_at_ms = now_ms;
            persist_pr(store, &pr_row)?;
        } else if actual_remote.as_deref() == Some(pre_push.as_str()) || actual_remote.is_none() {
            // Push never landed -> re-check takeover, then retry explicit force-with-lease!
            if is_takeover_active(store, run_id, change_id)? {
                return Ok(RestackOutcome::DeferredForTakeover);
            }
            git_push_expected_lease(transport, wt, &pr_row.branch, &pre_push).await?;
            pr_row.remote_head_sha = Some(pending_head.clone());
            pr_row.expected_head_sha = Some(pending_head);
            pr_row.restack_state = RestackState::PushedPendingRetarget;
            pr_row.updated_at_ms = now_ms;
            persist_pr(store, &pr_row)?;
        } else {
            let actual = actual_remote.unwrap_or_else(|| "<missing>".into());
            escalate_change_and_run(store, run_id, change_id, now_ms)?;
            return Ok(RestackOutcome::EscalatedRemoteDivergence {
                actual_remote_sha: actual,
            });
        }
    }

    // --- Recovery Path B: Crash happened between `git push` and `pr.retarget_base` (`PushedPendingRetarget`) ---
    if pr_row.restack_state == RestackState::PushedPendingRetarget {
        if is_takeover_active(store, run_id, change_id)? {
            return Ok(RestackOutcome::DeferredForTakeover);
        }
        if let Some(pr_num) = pr_row.pr_number {
            pr_plugin
                .retarget_base(&PrRetargetBaseRequest {
                    repo_path: worktree_path.clone(),
                    pr_number: pr_num,
                    new_base_branch: new_base_branch.to_string(),
                    config: serde_json::json!({}),
                })
                .await?;
        }
        let new_base_oid = git_rev_parse(transport, wt, new_base_ref).await?;
        pr_row.base_branch = new_base_branch.to_string();
        // Update THIS child's `branch_point_sha` ONLY after its own rebase+push+retarget succeeded!
        pr_row.branch_point_sha = Some(new_base_oid);
        pr_row.pre_push_remote_sha = None;
        pr_row.pending_push_head_sha = None;
        pr_row.restack_state = RestackState::Idle;
        pr_row.updated_at_ms = now_ms;
        persist_pr(store, &pr_row)?;
        return Ok(RestackOutcome::Completed {
            new_head_sha: pr_row.expected_head_sha.unwrap_or_default(),
        });
    }

    // --- Fresh Restack Path: Squash-safe `git rebase --onto <new_base_ref> <branch_point_sha> <branch>` ---
    let old_branch_point = pr_row.branch_point_sha.clone().ok_or_else(|| {
        EngineError::InvalidState(format!(
            "change_repo_pr `{}` missing immutable branch_point_sha for stacked restack",
            pr_row.id
        ))
    })?;
    let pre_push_remote = fetch_remote_branch_sha(transport, wt, &pr_row.branch)
        .await?
        .or_else(|| pr_row.remote_head_sha.clone())
        .or_else(|| pr_row.expected_head_sha.clone())
        .unwrap_or_default();

    // Capture full untruncated original diff & parent merge diff BEFORE rebasing (for merge-verifier!)
    let original_diff = git_output_bytes(
        transport,
        wt,
        &["diff", &format!("{old_branch_point}..HEAD")],
    )
    .await?;
    let parent_merge_diff = git_output_bytes(
        transport,
        wt,
        &["diff", &format!("{old_branch_point}..{new_base_ref}")],
    )
    .await
    .unwrap_or_default();

    let rebase_out = transport
        .exec(
            &[
                "git".into(),
                "rebase".into(),
                "--onto".into(),
                new_base_ref.into(),
                old_branch_point.clone(),
                pr_row.branch.clone(),
            ],
            Some(wt),
            GIT_CMD_TIMEOUT,
        )
        .await?;

    if rebase_out.exit_code != 0 {
        let conflicting_raw = transport
            .exec(
                &[
                    "git".into(),
                    "diff".into(),
                    "--name-only".into(),
                    "--diff-filter=U".into(),
                ],
                Some(wt),
                GIT_CMD_TIMEOUT,
            )
            .await?;
        let conflicting_files: Vec<String> = conflicting_raw
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();

        // Capture full conflict report before aborting rebase cleanly!
        let conflict_markers = git_output_bytes(transport, wt, &["diff"])
            .await
            .unwrap_or_default();
        let report_md = format!(
            "# Rebase Conflict Report\n\n- Change: `{}` (`{}`)\n- Branch: `{}`\n- Old branch point: `{old_branch_point}`\n- Target base: `{new_base_ref}` (`{new_base_branch}`)\n- Conflicting files:\n{}\n\n```diff\n{}\n```\n",
            change.slug,
            change.id,
            pr_row.branch,
            conflicting_files
                .iter()
                .map(|f| format!("  - `{f}`"))
                .collect::<Vec<_>>()
                .join("\n"),
            String::from_utf8_lossy(&conflict_markers)
        );
        let _ = transport
            .exec(
                &["git".into(), "rebase".into(), "--abort".into()],
                Some(wt),
                GIT_CMD_TIMEOUT,
            )
            .await;

        let manifest = if let Some(stage_dir) = conflict_stage_dir {
            write_verified_artifact_inputs(
                transport,
                stage_dir,
                &[
                    ("conflict-report.md", report_md.as_bytes()),
                    ("original.diff", &original_diff),
                    ("parent-merge.diff", &parent_merge_diff),
                ],
            )
            .await?
        } else {
            ArtifactInputManifest {
                files: BTreeMap::new(),
            }
        };

        pr_row.restack_state = RestackState::Conflict;
        pr_row.updated_at_ms = now_ms;
        persist_pr(store, &pr_row)?;
        // Suspend any pending ExternalWait on this Change!
        invalidate_pending_waits_for_change(store, run_id, change_id, now_ms)?;

        return Ok(RestackOutcome::ConflictDetected {
            conflicting_files,
            inputs_manifest: manifest,
        });
    }

    // Rebase succeeded! Persist BOTH `pre_push_remote_sha` AND `pending_push_head_sha` BEFORE pushing!
    let new_local_head = git_rev_parse(transport, wt, "HEAD").await?;
    pr_row.pre_push_remote_sha = Some(pre_push_remote.clone());
    pr_row.pending_push_head_sha = Some(new_local_head.clone());
    pr_row.restack_state = RestackState::RebasedPendingPush;
    pr_row.updated_at_ms = now_ms;
    persist_pr(store, &pr_row)?;

    // Per-operation takeover check #2 (immediately before `git push --force-with-lease`):
    if is_takeover_active(store, run_id, change_id)? {
        return Ok(RestackOutcome::DeferredForTakeover);
    }
    git_push_expected_lease(transport, wt, &pr_row.branch, &pre_push_remote).await?;

    pr_row.remote_head_sha = Some(new_local_head.clone());
    pr_row.expected_head_sha = Some(new_local_head.clone());
    pr_row.restack_state = RestackState::PushedPendingRetarget;
    pr_row.updated_at_ms = now_ms;
    persist_pr(store, &pr_row)?;

    // Per-operation takeover check #3 (immediately before `pr.retarget_base`):
    if is_takeover_active(store, run_id, change_id)? {
        return Ok(RestackOutcome::DeferredForTakeover);
    }
    if let Some(pr_num) = pr_row.pr_number {
        pr_plugin
            .retarget_base(&PrRetargetBaseRequest {
                repo_path: worktree_path.clone(),
                pr_number: pr_num,
                new_base_branch: new_base_branch.to_string(),
                config: serde_json::json!({}),
            })
            .await?;
    }

    let new_base_oid = git_rev_parse(transport, wt, new_base_ref).await?;
    pr_row.base_branch = new_base_branch.to_string();
    pr_row.branch_point_sha = Some(new_base_oid);
    pr_row.pre_push_remote_sha = None;
    pr_row.pending_push_head_sha = None;
    pr_row.restack_state = RestackState::Idle;
    pr_row.updated_at_ms = now_ms;
    persist_pr(store, &pr_row)?;

    Ok(RestackOutcome::Completed {
        new_head_sha: new_local_head,
    })
}

fn load_restack_context(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    change_id: &str,
    repo_id: &str,
) -> EngineResult<(Change, ChangeRepoPr, String)> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let change = s
        .list_changes(Some(run_id), None)?
        .into_iter()
        .find(|c| c.id == change_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "change",
            id: change_id.to_string(),
        })?;
    let pr = s
        .list_change_repo_prs(Some(change_id))?
        .into_iter()
        .find(|p| p.repo_id == repo_id)
        .ok_or_else(|| EngineError::NotFound {
            entity: "change_repo_pr",
            id: format!("{change_id}:{repo_id}"),
        })?;
    let wt = change
        .workspace
        .repos
        .iter()
        .find(|r| r.repo_id == repo_id)
        .map(|r| r.path.clone())
        .ok_or_else(|| EngineError::NotFound {
            entity: "repo_worktree",
            id: repo_id.to_string(),
        })?;
    Ok((change, pr, wt))
}

fn is_takeover_active(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    change_id: &str,
) -> EngineResult<bool> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let run_paused = s
        .list_runs()?
        .into_iter()
        .find(|r| r.id == run_id)
        .is_some_and(|r| r.status == RunStatus::PausedForTakeover);
    let ch_paused = s
        .list_changes(Some(run_id), None)?
        .into_iter()
        .find(|c| c.id == change_id)
        .is_some_and(|c| c.status == ChangeStatus::PausedForTakeover);
    Ok(run_paused || ch_paused)
}

fn persist_pr(store: &Mutex<FactoryStore>, pr: &ChangeRepoPr) -> EngineResult<()> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    s.upsert_change_repo_pr(pr)?;
    Ok(())
}

fn escalate_change_and_run(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    change_id: &str,
    now_ms: i64,
) -> EngineResult<()> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    if let Some(mut ch) = s
        .list_changes(Some(run_id), None)?
        .into_iter()
        .find(|c| c.id == change_id)
    {
        ch.status = ChangeStatus::NeedsIntervention;
        ch.updated_at_ms = now_ms;
        s.upsert_change(&ch)?;
    }
    s.update_run_status(run_id, RunStatus::NeedsIntervention, None, now_ms)?;
    Ok(())
}

fn invalidate_pending_waits_for_change(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    change_id: &str,
    now_ms: i64,
) -> EngineResult<()> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let att_ids: std::collections::BTreeSet<String> = s
        .list_stage_attempts(Some(run_id))?
        .into_iter()
        .filter(|a| a.change_id.as_deref() == Some(change_id))
        .map(|a| a.id)
        .collect();
    for mut w in s.list_external_waits(Some(run_id), true)? {
        if att_ids.contains(&w.attempt_id) {
            w.status = ExternalWaitStatus::Superseded;
            w.resolved_at_ms = Some(now_ms);
            s.upsert_external_wait(&w)?;
        }
    }
    Ok(())
}

async fn fetch_remote_branch_sha(
    transport: &dyn NodeTransport,
    cwd: &Path,
    branch: &str,
) -> EngineResult<Option<String>> {
    let out = transport
        .exec(
            &[
                "git".into(),
                "ls-remote".into(),
                "--heads".into(),
                "origin".into(),
                branch.into(),
            ],
            Some(cwd),
            GIT_CMD_TIMEOUT,
        )
        .await?;
    if out.exit_code != 0 {
        return Err(EngineError::GitFailed {
            repo: cwd.to_string_lossy().into_owned(),
            message: format!("git ls-remote failed: {}", out.stderr.trim()),
        });
    }
    let sha = out
        .stdout
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(sha)
}

async fn git_push_expected_lease(
    transport: &dyn NodeTransport,
    cwd: &Path,
    branch: &str,
    expected_remote_sha: &str,
) -> EngineResult<()> {
    let lease_arg = if expected_remote_sha.is_empty() {
        format!("--force-with-lease=refs/heads/{branch}:")
    } else {
        format!("--force-with-lease=refs/heads/{branch}:{expected_remote_sha}")
    };
    let out = transport
        .exec(
            &[
                "git".into(),
                "push".into(),
                lease_arg,
                "origin".into(),
                branch.into(),
            ],
            Some(cwd),
            GIT_CMD_TIMEOUT,
        )
        .await?;
    if out.exit_code != 0 {
        return Err(EngineError::GitFailed {
            repo: cwd.to_string_lossy().into_owned(),
            message: format!("git push --force-with-lease failed: {}", out.stderr.trim()),
        });
    }
    Ok(())
}

async fn git_rev_parse(
    transport: &dyn NodeTransport,
    cwd: &Path,
    rev: &str,
) -> EngineResult<String> {
    let out = transport
        .exec(
            &["git".into(), "rev-parse".into(), rev.into()],
            Some(cwd),
            GIT_CMD_TIMEOUT,
        )
        .await?;
    if out.exit_code != 0 {
        return Err(EngineError::GitFailed {
            repo: cwd.to_string_lossy().into_owned(),
            message: format!("git rev-parse {rev} failed: {}", out.stderr.trim()),
        });
    }
    Ok(out.stdout.trim().to_string())
}

async fn git_output_bytes(
    transport: &dyn NodeTransport,
    cwd: &Path,
    args: &[&str],
) -> EngineResult<Vec<u8>> {
    let mut cmd = vec!["git".to_string()];
    cmd.extend(args.iter().map(|s| (*s).to_string()));
    let out = transport.exec(&cmd, Some(cwd), GIT_CMD_TIMEOUT).await?;
    if out.exit_code != 0 {
        return Err(EngineError::GitFailed {
            repo: cwd.to_string_lossy().into_owned(),
            message: format!("git {:?} failed: {}", args, out.stderr.trim()),
        });
    }
    Ok(out.stdout.into_bytes())
}
