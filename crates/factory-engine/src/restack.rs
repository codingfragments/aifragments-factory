//! Squash-safe Stacked PR & Rebase-on-Main Restacker + Untruncated Hash-Pinned Conflict Inputs
//! (RFC-004 §7.2 & Acceptance Check #5).
//!
//! Hardened guarantees:
//! - Verifies observed remote head against recorded expected head BEFORE rebasing (never overwrites
//!   unexpected human pushes — P0 #6).
//! - Pushes the EXACT persisted `pending_push_head_sha` to `refs/heads/<branch>` under
//!   `--force-with-lease=refs/heads/<branch>:<pre_push_remote_sha>` (P0 #6).
//! - Preserves `RebasedPendingPush` & `PushedPendingRetarget` checkpoints across `PausedForTakeover`,
//!   and re-checks takeover immediately before `git rebase`, `git push`, and `pr.retarget_base` (P1 #7).
//! - Fails closed on git diff extraction errors, preserves raw bytes without lossy UTF-8 decoding,
//!   pins `manifest_sha256` independently of the adjacent manifest file, and materializes `resolved.diff`
//!   for `merge-verifier` (P1 #13).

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
    pub files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedArtifactInputs {
    pub manifest: ArtifactInputManifest,
    /// Independently pinned SHA-256 of the serialized `manifest.json` bytes (P1 #13).
    pub manifest_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestackOutcome {
    DeferredForTakeover,
    Completed {
        new_head_sha: String,
    },
    ConflictDetected {
        conflicting_files: Vec<String>,
        pinned_inputs: PinnedArtifactInputs,
    },
    EscalatedRemoteDivergence {
        actual_remote_sha: String,
    },
}

/// Materialize immutable, SHA-256-verified full diff artifacts under `<stage_dir>/inputs/`
/// and return the independently pinned `manifest_sha256` (RFC-004 §4.2 & P1 #13).
pub async fn write_verified_artifact_inputs(
    transport: &dyn NodeTransport,
    stage_dir: &Path,
    files: &[(&str, &[u8])],
) -> EngineResult<PinnedArtifactInputs> {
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
    let manifest_sha256 = sha256_hex(&manifest_bytes);
    transport
        .write_file_atomic(&inputs_dir.join("manifest.json"), &manifest_bytes)
        .await?;
    Ok(PinnedArtifactInputs {
        manifest,
        manifest_sha256,
    })
}

/// Materialize `resolved.diff` alongside existing conflict inputs (`conflict-report.md`, `original.diff`,
/// `parent-merge.diff`) after `conflict_resolve` finishes so `merge-verifier` receives the complete,
/// hash-pinned 4-file set (P1 #13).
pub async fn materialize_resolved_diff_for_merge_verifier(
    transport: &dyn NodeTransport,
    worktree_path: &Path,
    new_base_ref: &str,
    prior_conflict_stage_dir: &Path,
    prior_manifest_sha256: &str,
    verifier_stage_dir: &Path,
) -> EngineResult<PinnedArtifactInputs> {
    let prior = verify_required_artifact_inputs(
        transport,
        prior_conflict_stage_dir,
        prior_manifest_sha256,
        &[
            "conflict-report.md".into(),
            "original.diff".into(),
            "parent-merge.diff".into(),
        ],
    )
    .await?;
    let resolved_diff = run_git_raw_bytes(
        transport,
        worktree_path,
        &["diff", &format!("{new_base_ref}..HEAD")],
    )
    .await?;
    write_verified_artifact_inputs(
        transport,
        verifier_stage_dir,
        &[
            ("conflict-report.md", &prior["conflict-report.md"]),
            ("original.diff", &prior["original.diff"]),
            ("parent-merge.diff", &prior["parent-merge.diff"]),
            ("resolved.diff", &resolved_diff),
        ],
    )
    .await
}

/// Fail-closed verification that `manifest.json` matches the caller-pinned `expected_manifest_sha256`
/// AND every required `artifact_input` exists under `<stage_dir>/inputs/` matching its digest (P1 #13).
pub async fn verify_required_artifact_inputs(
    transport: &dyn NodeTransport,
    stage_dir: &Path,
    expected_manifest_sha256: &str,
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
    let actual_manifest_sha = sha256_hex(&manifest_raw);
    if actual_manifest_sha != expected_manifest_sha256 {
        return Err(EngineError::BundleIntegrityConflict {
            path: inputs_dir
                .join("manifest.json")
                .to_string_lossy()
                .into_owned(),
            reason: format!(
                "manifest.json digest mismatch (expected `{expected_manifest_sha256}`, actual `{actual_manifest_sha}`)"
            ),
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

/// Execute or crash-recover a squash-safe stacked restack for one `ChangeRepoPr` (P0 #6, P1 #7, P1 #13).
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
    let wt = Path::new(&worktree_path);

    // P1 #7: Preserve recovery checkpoints (`RebasedPendingPush`, `PushedPendingRetarget`) while paused!
    if is_takeover_active(store, run_id, change_id)? {
        if pr_row.restack_state == RestackState::Idle {
            pr_row.restack_state = RestackState::Pending;
            pr_row.updated_at_ms = now_ms;
            persist_pr(store, &pr_row)?;
        }
        return Ok(RestackOutcome::DeferredForTakeover);
    }

    // --- Recovery Path A: `RebasedPendingPush` ---
    if pr_row.restack_state == RestackState::RebasedPendingPush {
        let actual_remote = fetch_remote_branch_sha(transport, wt, &pr_row.branch).await?;
        let pre_push = pr_row.pre_push_remote_sha.clone().unwrap_or_default();
        let pending_head = pr_row.pending_push_head_sha.clone().unwrap_or_default();
        if pending_head.is_empty() {
            escalate_change_and_run(store, run_id, change_id, now_ms)?;
            return Ok(RestackOutcome::EscalatedRemoteDivergence {
                actual_remote_sha: actual_remote.unwrap_or_else(|| "<missing>".into()),
            });
        }

        if actual_remote.as_deref() == Some(pending_head.as_str()) {
            // Push ALREADY landed before crash -> advance directly to PushedPendingRetarget!
            pr_row.remote_head_sha = Some(pending_head.clone());
            pr_row.expected_head_sha = Some(pending_head);
            pr_row.restack_state = RestackState::PushedPendingRetarget;
            pr_row.updated_at_ms = now_ms;
            persist_pr(store, &pr_row)?;
        } else if (!pre_push.is_empty() && actual_remote.as_deref() == Some(pre_push.as_str()))
            || (pre_push.is_empty() && actual_remote.is_none())
        {
            // Push never landed -> re-check takeover, then push the EXACT persisted `pending_head` SHA!
            if is_takeover_active(store, run_id, change_id)? {
                return Ok(RestackOutcome::DeferredForTakeover);
            }
            git_push_exact_sha_with_lease(transport, wt, &pending_head, &pr_row.branch, &pre_push)
                .await?;
            pr_row.remote_head_sha = Some(pending_head.clone());
            pr_row.expected_head_sha = Some(pending_head);
            pr_row.restack_state = RestackState::PushedPendingRetarget;
            pr_row.updated_at_ms = now_ms;
            persist_pr(store, &pr_row)?;
        } else {
            // Unexpected remote commit OR unexpectedly deleted remote branch -> escalate!
            let actual = actual_remote.unwrap_or_else(|| "<missing>".into());
            escalate_change_and_run(store, run_id, change_id, now_ms)?;
            return Ok(RestackOutcome::EscalatedRemoteDivergence {
                actual_remote_sha: actual,
            });
        }
    }

    // --- Recovery Path B: `PushedPendingRetarget` ---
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

    // --- Fresh Restack Path ---
    let old_branch_point = pr_row.branch_point_sha.clone().ok_or_else(|| {
        EngineError::InvalidState(format!(
            "change_repo_pr `{}` missing immutable branch_point_sha for stacked restack",
            pr_row.id
        ))
    })?;

    // P0 #6: Verify observed remote head strictly against our independently recorded
    // `expected_head_sha` (NEVER promote an observed `remote_head_sha` from polling into
    // authorization to overwrite an unexpected remote commit!).
    let Some(expected_remote) = pr_row.expected_head_sha.clone() else {
        escalate_change_and_run(store, run_id, change_id, now_ms)?;
        return Ok(RestackOutcome::EscalatedRemoteDivergence {
            actual_remote_sha: "<missing-expected-head>".into(),
        });
    };
    let actual_remote = fetch_remote_branch_sha(transport, wt, &pr_row.branch).await?;
    if actual_remote.as_deref() != Some(expected_remote.as_str()) {
        escalate_change_and_run(store, run_id, change_id, now_ms)?;
        return Ok(RestackOutcome::EscalatedRemoteDivergence {
            actual_remote_sha: actual_remote.unwrap_or_else(|| "<missing>".into()),
        });
    }
    let pre_push_remote = expected_remote;

    // P1 #3: Fetch latest remote refs BEFORE resolving `new_base_ref` / capturing diffs / rebasing
    // so the child worktree ALWAYS sees the newly merged `origin/<default_branch>` or parent head!
    let fetch_out = transport
        .exec(
            &["git".into(), "fetch".into(), "origin".into()],
            Some(wt),
            GIT_CMD_TIMEOUT,
        )
        .await?;
    if fetch_out.exit_code != 0 {
        return Err(EngineError::GitFailed {
            repo: wt.to_string_lossy().into_owned(),
            message: format!("git fetch origin failed: {}", fetch_out.stderr.trim()),
        });
    }

    // P1 #5 / P1 #13: Capture exact raw bytes STRICTLY through `NodeTransport::exec_raw`
    // (fail-closed on extraction errors, never bypassing transport with local `std::process::Command`)!
    let original_diff = run_git_raw_bytes(
        transport,
        wt,
        &["diff", &format!("{old_branch_point}..HEAD")],
    )
    .await?;
    let parent_merge_diff = run_git_raw_bytes(
        transport,
        wt,
        &["diff", &format!("{old_branch_point}..{new_base_ref}")],
    )
    .await?;

    // P1 #7: Re-check takeover IMMEDIATELY before mutating `git rebase`!
    if is_takeover_active(store, run_id, change_id)? {
        pr_row.restack_state = RestackState::Pending;
        pr_row.updated_at_ms = now_ms;
        persist_pr(store, &pr_row)?;
        return Ok(RestackOutcome::DeferredForTakeover);
    }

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
        if conflicting_raw.exit_code != 0 {
            let _ = transport
                .exec(
                    &["git".into(), "rebase".into(), "--abort".into()],
                    Some(wt),
                    GIT_CMD_TIMEOUT,
                )
                .await;
            return Err(EngineError::GitFailed {
                repo: worktree_path,
                message: format!(
                    "failed extracting conflict file list: {}",
                    conflicting_raw.stderr.trim()
                ),
            });
        }
        let conflicting_files: Vec<String> = conflicting_raw
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();

        // Fail closed on conflict diff extraction (P1 #13)
        let conflict_markers = run_git_raw_bytes(transport, wt, &["diff"]).await;
        let _ = transport
            .exec(
                &["git".into(), "rebase".into(), "--abort".into()],
                Some(wt),
                GIT_CMD_TIMEOUT,
            )
            .await;
        let conflict_markers = conflict_markers?;

        let mut report_bytes = format!(
            "# Rebase Conflict Report\n\n- Change: `{}` (`{}`)\n- Branch: `{}`\n- Old branch point: `{old_branch_point}`\n- Target base: `{new_base_ref}` (`{new_base_branch}`)\n- Conflicting files:\n{}\n\n```diff\n",
            change.slug,
            change.id,
            pr_row.branch,
            conflicting_files
                .iter()
                .map(|f| format!("  - `{f}`"))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .into_bytes();
        report_bytes.extend_from_slice(&conflict_markers);
        report_bytes.extend_from_slice(b"\n```\n");

        let pinned_inputs = if let Some(stage_dir) = conflict_stage_dir {
            write_verified_artifact_inputs(
                transport,
                stage_dir,
                &[
                    ("conflict-report.md", &report_bytes),
                    ("original.diff", &original_diff),
                    ("parent-merge.diff", &parent_merge_diff),
                ],
            )
            .await?
        } else {
            PinnedArtifactInputs {
                manifest: ArtifactInputManifest {
                    files: BTreeMap::new(),
                },
                manifest_sha256: sha256_hex(b"{}"),
            }
        };

        pr_row.restack_state = RestackState::Conflict;
        pr_row.updated_at_ms = now_ms;
        persist_pr(store, &pr_row)?;
        invalidate_pending_waits_for_change(store, run_id, change_id, now_ms)?;

        return Ok(RestackOutcome::ConflictDetected {
            conflicting_files,
            pinned_inputs,
        });
    }

    // Rebase succeeded! Persist BOTH `pre_push_remote_sha` AND `pending_push_head_sha` BEFORE pushing!
    let new_local_head = git_rev_parse(transport, wt, "HEAD").await?;
    pr_row.pre_push_remote_sha = Some(pre_push_remote.clone());
    pr_row.pending_push_head_sha = Some(new_local_head.clone());
    pr_row.restack_state = RestackState::RebasedPendingPush;
    pr_row.updated_at_ms = now_ms;
    persist_pr(store, &pr_row)?;

    // Per-operation takeover check immediately before `git push`:
    if is_takeover_active(store, run_id, change_id)? {
        return Ok(RestackOutcome::DeferredForTakeover);
    }
    git_push_exact_sha_with_lease(
        transport,
        wt,
        &new_local_head,
        &pr_row.branch,
        &pre_push_remote,
    )
    .await?;

    pr_row.remote_head_sha = Some(new_local_head.clone());
    pr_row.expected_head_sha = Some(new_local_head.clone());
    pr_row.restack_state = RestackState::PushedPendingRetarget;
    pr_row.updated_at_ms = now_ms;
    persist_pr(store, &pr_row)?;

    // Per-operation takeover check immediately before `pr.retarget_base`:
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

/// Push the EXACT persisted commit SHA (`exact_head_sha`) to `refs/heads/<branch>` guarded by
/// `--force-with-lease=refs/heads/<branch>:<expected_remote_sha>` (P0 #6).
async fn git_push_exact_sha_with_lease(
    transport: &dyn NodeTransport,
    cwd: &Path,
    exact_head_sha: &str,
    branch: &str,
    expected_remote_sha: &str,
) -> EngineResult<()> {
    let lease_arg = if expected_remote_sha.is_empty() {
        format!("--force-with-lease=refs/heads/{branch}:")
    } else {
        format!("--force-with-lease=refs/heads/{branch}:{expected_remote_sha}")
    };
    let refspec = format!("{exact_head_sha}:refs/heads/{branch}");
    let out = transport
        .exec(
            &[
                "git".into(),
                "push".into(),
                lease_arg,
                "origin".into(),
                refspec,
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

/// Execute a read-only git diff preserving exact raw bytes over `NodeTransport::exec_raw`
/// (zero coordinator-local `std::process::Command`, failing closed on non-zero exit — P1 #5/#13).
async fn run_git_raw_bytes(
    transport: &dyn NodeTransport,
    cwd: &Path,
    args: &[&str],
) -> EngineResult<Vec<u8>> {
    let mut cmd = Vec::with_capacity(args.len() + 1);
    cmd.push("git".to_string());
    cmd.extend(args.iter().map(|a| (*a).to_string()));
    let out = transport.exec_raw(&cmd, Some(cwd), GIT_CMD_TIMEOUT).await?;
    if out.exit_code != 0 {
        return Err(EngineError::GitFailed {
            repo: cwd.to_string_lossy().into_owned(),
            message: format!(
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    Ok(out.stdout)
}
