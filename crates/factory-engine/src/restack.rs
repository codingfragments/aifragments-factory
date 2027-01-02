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
use crate::v2_runtime::find_stage_v2;
use crate::workflow_v2::{is_legacy_v1_yaml, parse_and_validate_workflow_v2};

const GIT_CMD_TIMEOUT: Duration = Duration::from_secs(60);

/// Per-repository conflict metadata persisted under `conflict/repo/<repo_id>` so simultaneous
/// multi-repository conflicts on one Change NEVER overwrite each other (P0 #4 & P1 #2/#6).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictRepoContext {
    pub repo_id: String,
    pub new_base_branch: String,
    pub new_base_ref: String,
    pub conflict_dir: String,
    pub manifest_sha256: String,
    pub verify_dir: Option<String>,
    pub verify_manifest_sha256: Option<String>,
    pub resolved_base_sha: Option<String>,
    /// Exact worktree HEAD commit SHA whose `resolved.diff` was verified by `merge_verify` (P1 #2).
    #[serde(default)]
    pub resolved_head_sha: Option<String>,
    /// True ONLY when resolved explicitly via `conflict_human_gate` (`resolved_repush`);
    /// harness-resolved conflicts ALWAYS require an exact verified `resolved_head_sha` (P1 #2).
    #[serde(default)]
    pub human_resolved: bool,
    pub merge_verified: bool,
    pub verified: bool,
}

/// Walk `attempt` and its `parent_attempt_id` ancestors to extract the immutable repository ID
/// bound at conflict entry (`transition_reason = "restack_conflict:<repo_id>"` — P0 #1).
pub fn conflict_repo_id_from_attempt_chain(
    prior_attempts: &[StageAttempt],
    attempt: &StageAttempt,
) -> Option<String> {
    let mut cur: Option<&StageAttempt> = Some(attempt);
    let mut depth = 0usize;
    while let Some(a) = cur {
        if let Some(ref reason) = a.transition_reason
            && let Some(repo_id) = reason.strip_prefix("restack_conflict:")
            && !repo_id.is_empty()
        {
            return Some(repo_id.to_string());
        }
        depth += 1;
        if depth > 64 {
            break;
        }
        cur = a
            .parent_attempt_id
            .as_deref()
            .and_then(|pid| prior_attempts.iter().find(|p| p.id == pid));
    }
    None
}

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
/// `parent-merge.diff`) using IMMUTABLE pre-resolved `(base_oid, head_oid)` commit SHAs so a moving
/// worktree can NEVER produce a diff for one commit and record another (P1 #2 & P1 #13).
pub async fn materialize_resolved_diff_pinned(
    transport: &dyn NodeTransport,
    worktree_path: &Path,
    new_base_ref: &str,
    prior_conflict_stage_dir: &Path,
    prior_manifest_sha256: &str,
    verifier_stage_dir: &Path,
) -> EngineResult<(PinnedArtifactInputs, String, String)> {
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
    // Resolve BOTH immutable commit OIDs BEFORE generating the diff (fail closed on error)!
    let base_oid = git_rev_parse(transport, worktree_path, new_base_ref).await?;
    let head_oid = git_rev_parse(transport, worktree_path, "HEAD").await?;
    if base_oid.trim().is_empty() || head_oid.trim().is_empty() {
        return Err(EngineError::GitFailed {
            repo: worktree_path.to_string_lossy().into_owned(),
            message: "empty base or HEAD commit OID when materializing resolved.diff".into(),
        });
    }
    let resolved_diff = run_git_raw_bytes(
        transport,
        worktree_path,
        &["diff", &format!("{base_oid}..{head_oid}")],
    )
    .await?;
    let pinned = write_verified_artifact_inputs(
        transport,
        verifier_stage_dir,
        &[
            ("conflict-report.md", &prior["conflict-report.md"]),
            ("original.diff", &prior["original.diff"]),
            ("parent-merge.diff", &prior["parent-merge.diff"]),
            ("resolved.diff", &resolved_diff),
        ],
    )
    .await?;
    Ok((pinned, base_oid, head_oid))
}

pub async fn materialize_resolved_diff_for_merge_verifier(
    transport: &dyn NodeTransport,
    worktree_path: &Path,
    new_base_ref: &str,
    prior_conflict_stage_dir: &Path,
    prior_manifest_sha256: &str,
    verifier_stage_dir: &Path,
) -> EngineResult<PinnedArtifactInputs> {
    let (pinned, _, _) = materialize_resolved_diff_pinned(
        transport,
        worktree_path,
        new_base_ref,
        prior_conflict_stage_dir,
        prior_manifest_sha256,
        verifier_stage_dir,
    )
    .await?;
    Ok(pinned)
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

    // P1 #1 (defense-in-depth): NEVER re-enter fresh restack for a PR already in `RestackState::Conflict`
    // (doing so would overwrite its in-progress ConflictRepoContext & verification state!).
    if pr_row.restack_state == RestackState::Conflict {
        return Err(EngineError::InvalidState(format!(
            "change_repo_pr `{}` is already in RestackState::Conflict; resolve existing conflict first",
            pr_row.id
        )));
    }

    // P1 #7 & Track 2C Pass 2 P0 #2/#3: Preserve recovery checkpoints (`RebasedPendingPush`, `PushedPendingRetarget`)
    // while paused OR while an active non-wait harness stage / Change-scoped human gate owns this child worktree!
    let ownership_state = classify_child_worktree_ownership(store, run_id, change_id, repo_id)?;
    if ownership_state == ChildWorktreeOwnership::Busy {
        if pr_row.restack_state == RestackState::Idle {
            pr_row.restack_state = RestackState::Pending;
            pr_row.updated_at_ms = now_ms;
            persist_pr(store, &pr_row)?;
        }
        return Ok(RestackOutcome::DeferredForTakeover);
    }

    // --- Recovery Path A: `RebasedPendingPush` ---
    if pr_row.restack_state == RestackState::RebasedPendingPush {
        if ownership_state != ChildWorktreeOwnership::Free {
            return Ok(RestackOutcome::DeferredForTakeover);
        }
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
            // Push never landed -> re-check ownership, then push the EXACT persisted `pending_head` SHA!
            if classify_child_worktree_ownership(store, run_id, change_id, repo_id)?
                != ChildWorktreeOwnership::Free
            {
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
        if classify_child_worktree_ownership(store, run_id, change_id, repo_id)?
            != ChildWorktreeOwnership::Free
        {
            return Ok(RestackOutcome::DeferredForTakeover);
        }
        // Track 2C Pass 2 P0 #3 & Pass 3 P1 #4: Load the EXACT crash-atomic `(base_branch, base_sha)`
        // pinned before push! If an already-pushed checkpoint lacks a trustworthy target pin, fail
        // closed into `NeedsIntervention` while preserving recovery evidence (NEVER silently rebase
        // using a stale `branch_point_sha`!).
        let Some((pinned_branch, pinned_base_oid)) =
            load_pinned_restack_target_base(store, run_id, change_id, repo_id)?
        else {
            escalate_change_and_run(store, run_id, change_id, now_ms)?;
            return Err(EngineError::InvalidState(format!(
                "PushedPendingRetarget checkpoint for `{}` lacks durable target-base pin — escalated to NeedsIntervention",
                pr_row.id
            )));
        };
        pr_row.mergeable_state = None;
        if pinned_branch != new_base_branch {
            pr_row.base_branch = pinned_branch.clone();
            pr_row.branch_point_sha = Some(pinned_base_oid.clone());
            pr_row.pre_push_remote_sha = None;
            pr_row.pending_push_head_sha = None;
            pr_row.restack_state = RestackState::Pending;
            pr_row.updated_at_ms = now_ms;
            let _ = complete_pr_and_mark_children_pending(
                store,
                &pr_row,
                Some((&pinned_branch, &pinned_base_oid)),
                now_ms,
            )?;
            return Ok(RestackOutcome::DeferredForTakeover);
        }
        if pr_row.base_branch != new_base_branch
            && let Some(pr_num) = pr_row.pr_number
        {
            pr_plugin
                .retarget_base(&PrRetargetBaseRequest {
                    repo_path: worktree_path.clone(),
                    pr_number: pr_num,
                    new_base_branch: new_base_branch.to_string(),
                    config: serde_json::json!({}),
                })
                .await?;
        }
        pr_row.base_branch = new_base_branch.to_string();
        pr_row.branch_point_sha = Some(pinned_base_oid.clone());
        pr_row.pre_push_remote_sha = None;
        pr_row.pending_push_head_sha = None;
        pr_row.restack_state = RestackState::Idle;
        pr_row.updated_at_ms = now_ms;
        let requeued = complete_pr_and_mark_children_pending(
            store,
            &pr_row,
            Some((&pinned_branch, &pinned_base_oid)),
            now_ms,
        )?;
        if requeued {
            return Ok(RestackOutcome::DeferredForTakeover);
        }
        return Ok(RestackOutcome::Completed {
            new_head_sha: pr_row.expected_head_sha.unwrap_or_default(),
        });
    }

    // --- Fresh Restack Path ---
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

    // P1 #3 & RFC-006 §3.3: Refresh remote-tracking refs using the explicit mirror-safe refspec
    // (`+refs/heads/*:refs/remotes/origin/*`) so managed bare mirror worktrees ALWAYS update
    // `refs/remotes/origin/<default_branch>` cleanly without clobbering `refs/heads/factory/*`!
    let fetch_out = transport
        .exec(
            &[
                "git".into(),
                "fetch".into(),
                "--prune".into(),
                "origin".into(),
                crate::repo_resolver::MIRROR_FETCH_REFSPEC.into(),
            ],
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

    let branch_ref = format!("refs/heads/{}", pr_row.branch);
    let original_branch_oid = git_rev_parse(transport, wt, &branch_ref).await?;
    let old_branch_point = if pr_row.parent_change_id.is_none() {
        // Standalone PRs have no immutable stack split. Never publish local-only edits.
        if original_branch_oid != pre_push_remote {
            escalate_change_and_run(store, run_id, change_id, now_ms)?;
            return Err(EngineError::InvalidState(format!(
                "local branch `{branch_ref}` differs from the expected PR head"
            )));
        }
        let base = run_git_raw_bytes(
            transport,
            wt,
            &["merge-base", &original_branch_oid, new_base_ref],
        )
        .await?;
        String::from_utf8_lossy(&base).trim().to_owned()
    } else {
        pr_row.branch_point_sha.clone().ok_or_else(|| {
            EngineError::InvalidState(format!(
                "change_repo_pr `{}` missing immutable branch_point_sha for stacked restack",
                pr_row.id
            ))
        })?
    };

    // P1 #5 / P1 #13: Capture exact raw bytes STRICTLY through `NodeTransport::exec_raw`
    // (fail-closed on extraction errors, never bypassing transport with local `std::process::Command`)!
    let original_diff = run_git_raw_bytes(
        transport,
        wt,
        &[
            "diff",
            &format!("{old_branch_point}..{original_branch_oid}"),
        ],
    )
    .await?;
    let parent_merge_diff = run_git_raw_bytes(
        transport,
        wt,
        &["diff", &format!("{old_branch_point}..{new_base_ref}")],
    )
    .await?;

    // Pass 4 P0: Capture the CHILD BRANCH's actual pre-rebase OID (independently of whatever
    // branch happens to be checked out!) AND any currently checked-out symbolic ref BEFORE
    // mutating `git rebase`, then recheck ownership immediately before rebase!
    let symref_out = transport
        .exec(
            &[
                "git".into(),
                "symbolic-ref".into(),
                "--short".into(),
                "-q".into(),
                "HEAD".into(),
            ],
            Some(wt),
            GIT_CMD_TIMEOUT,
        )
        .await?;
    let original_checked_out_branch: Option<String> = if symref_out.exit_code == 0 {
        let br = symref_out.stdout.trim();
        if br.is_empty() {
            return Err(EngineError::GitFailed {
                repo: pr_row.repo_slug.clone(),
                message: "git symbolic-ref returned exit 0 with empty branch name".into(),
            });
        }
        Some(br.to_string())
    } else if symref_out.exit_code == 1 && symref_out.stderr.trim().is_empty() {
        // Expected detached HEAD (`symbolic-ref -q` exits 1 with empty stderr).
        None
    } else {
        return Err(EngineError::GitFailed {
            repo: pr_row.repo_slug.clone(),
            message: format!(
                "failed to determine checked-out branch before rebase (exit {}): {}",
                symref_out.exit_code,
                symref_out.stderr.trim()
            ),
        });
    };

    // Re-check ownership right AFTER async lookups, immediately before mutating `git rebase`!
    if classify_child_worktree_ownership(store, run_id, change_id, repo_id)?
        == ChildWorktreeOwnership::Busy
    {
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
                    "-z".into(),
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
            .split('\0')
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
        if conflicting_files.is_empty() {
            return Err(EngineError::GitFailed {
                repo: worktree_path,
                message: rebase_out.stderr,
            });
        }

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
        // P0 #3, P0 #4 & P1 #2: Atomically commit `Conflict` + supersede pending waits + per-repo
        // `ConflictRepoContext` + immutable repo-bound resolver attempt OR `HumanGate` in ONE tx!
        commit_conflict_entry_atomic(
            store,
            &pr_row,
            new_base_branch,
            new_base_ref,
            conflict_stage_dir,
            &pinned_inputs.manifest_sha256,
            &conflicting_files,
            transport.node_id(),
            now_ms,
        )?;

        return Ok(RestackOutcome::ConflictDetected {
            conflicting_files,
            pinned_inputs,
        });
    }

    // Track 2C Pass 3 P0 #2: Distinguish `Busy` (Human Takeover / active non-conflict work)
    // from `SiblingConflictDetectOnly`!
    // - Under `Busy`: ZERO further Git mutations (Human Agency Always Wins — never run `git reset`!).
    // - Under `SiblingConflictDetectOnly`: explicitly restore `original_local_head` (failing closed
    //   if rollback fails!) and defer with `RestackState::Pending` until sibling Repo A completes!
    match classify_child_worktree_ownership(store, run_id, change_id, repo_id)? {
        ChildWorktreeOwnership::Busy => {
            return Ok(RestackOutcome::DeferredForTakeover);
        }
        ChildWorktreeOwnership::SiblingConflictDetectOnly => {
            // Restore the CHILD BRANCH to its exact pre-rebase OID (NEVER resetting it to `main`!)
            let reset_out = transport
                .exec(
                    &[
                        "git".into(),
                        "reset".into(),
                        "--hard".into(),
                        original_branch_oid.clone(),
                    ],
                    Some(wt),
                    GIT_CMD_TIMEOUT,
                )
                .await?;
            if reset_out.exit_code != 0 {
                return Err(EngineError::GitFailed {
                    repo: pr_row.repo_slug.clone(),
                    message: format!(
                        "failed to restore child branch `{}` to pre-rebase OID `{original_branch_oid}` during sibling-conflict deferral: {}",
                        pr_row.branch,
                        reset_out.stderr.trim()
                    ),
                });
            }
            // Also restore the originally checked-out branch if a different branch (e.g. `main`) was checked out!
            // Recheck ownership immediately before this second Git mutation so Human Takeover
            // occurring during `git reset` NEVER gets followed by an automated branch switch!
            if let Some(ref orig_br) = original_checked_out_branch
                && orig_br != &pr_row.branch
            {
                if classify_child_worktree_ownership(store, run_id, change_id, repo_id)?
                    == ChildWorktreeOwnership::Busy
                {
                    return Ok(RestackOutcome::DeferredForTakeover);
                }
                let co_out = transport
                    .exec(
                        &["git".into(), "checkout".into(), orig_br.clone()],
                        Some(wt),
                        GIT_CMD_TIMEOUT,
                    )
                    .await?;
                if co_out.exit_code != 0 {
                    return Err(EngineError::GitFailed {
                        repo: pr_row.repo_slug.clone(),
                        message: format!(
                            "failed to restore original checkout `{orig_br}` during sibling-conflict deferral: {}",
                            co_out.stderr.trim()
                        ),
                    });
                }
            }
            pr_row.restack_state = RestackState::Pending;
            pr_row.updated_at_ms = now_ms;
            persist_pr(store, &pr_row)?;
            return Ok(RestackOutcome::DeferredForTakeover);
        }
        ChildWorktreeOwnership::Free => {}
    }

    // Rebase succeeded! Capture exact rebased target base OID & persist BOTH `pre_push_remote_sha`,
    // `pending_push_head_sha`, AND pinned `(new_base_branch, pinned_base_oid)` in ONE SQLite tx (P0 #3)!
    let pinned_base_oid = git_rev_parse(transport, wt, new_base_ref).await?;
    let new_local_head = git_rev_parse(transport, wt, "HEAD").await?;
    pr_row.pre_push_remote_sha = Some(pre_push_remote.clone());
    pr_row.pending_push_head_sha = Some(new_local_head.clone());
    pr_row.restack_state = RestackState::RebasedPendingPush;
    pr_row.updated_at_ms = now_ms;
    persist_restack_checkpoint_with_target_base(
        store,
        &pr_row,
        new_base_branch,
        &pinned_base_oid,
        now_ms,
    )?;

    // Per-operation ownership check immediately before `git push`:
    if classify_child_worktree_ownership(store, run_id, change_id, repo_id)?
        != ChildWorktreeOwnership::Free
    {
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
    pr_row.mergeable_state = None;
    pr_row.restack_state = RestackState::PushedPendingRetarget;
    pr_row.updated_at_ms = now_ms;
    persist_pr(store, &pr_row)?;

    // Per-operation ownership check immediately before `pr.retarget_base`:
    if classify_child_worktree_ownership(store, run_id, change_id, repo_id)?
        != ChildWorktreeOwnership::Free
    {
        return Ok(RestackOutcome::DeferredForTakeover);
    }
    if pr_row.base_branch != new_base_branch
        && let Some(pr_num) = pr_row.pr_number
    {
        pr_plugin
            .retarget_base(&PrRetargetBaseRequest {
                repo_path: worktree_path.clone(),
                pr_number: pr_num,
                new_base_branch: new_base_branch.to_string(),
                config: serde_json::json!({}),
            })
            .await?;
    }

    pr_row.base_branch = new_base_branch.to_string();
    pr_row.branch_point_sha = Some(pinned_base_oid.clone());
    pr_row.pre_push_remote_sha = None;
    pr_row.pending_push_head_sha = None;
    pr_row.restack_state = RestackState::Idle;
    pr_row.updated_at_ms = now_ms;
    let requeued = complete_pr_and_mark_children_pending(
        store,
        &pr_row,
        Some((new_base_branch, &pinned_base_oid)),
        now_ms,
    )?;
    if requeued {
        return Ok(RestackOutcome::DeferredForTakeover);
    }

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChildWorktreeOwnership {
    Free,
    SiblingConflictDetectOnly,
    Busy,
}

fn attempt_belongs_to_sibling_conflict_chain(
    attempts: &[StageAttempt],
    start: &StageAttempt,
    other_repo_id: &str,
) -> bool {
    let mut cur = Some(start);
    let mut steps = 0usize;
    while let Some(a) = cur {
        if let Some(reason) = a.transition_reason.as_deref()
            && let Some(bound_repo) = reason.strip_prefix("restack_conflict:")
        {
            return bound_repo != other_repo_id;
        }
        cur = a
            .parent_attempt_id
            .as_deref()
            .and_then(|pid| attempts.iter().find(|x| x.id == pid));
        steps += 1;
        if steps > 32 {
            break;
        }
    }
    false
}

/// Guard before EVERY git mutation / push / retarget in `restack_change_repo_pr` (Track 2C Pass 2 P0 #2 & P0 #3).
fn classify_child_worktree_ownership(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    change_id: &str,
    repo_id: &str,
) -> EngineResult<ChildWorktreeOwnership> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let run_blocked = s
        .list_runs()?
        .into_iter()
        .find(|r| r.id == run_id)
        .is_some_and(|r| {
            matches!(
                r.status,
                RunStatus::PausedForTakeover
                    | RunStatus::NeedsIntervention
                    | RunStatus::Paused
                    | RunStatus::Completed
                    | RunStatus::Failed
                    | RunStatus::Cancelled
            )
        });
    if run_blocked {
        return Ok(ChildWorktreeOwnership::Busy);
    }
    let ch_opt = s
        .list_changes(Some(run_id), None)?
        .into_iter()
        .find(|c| c.id == change_id);
    if let Some(ref ch) = ch_opt
        && matches!(
            ch.status,
            ChangeStatus::PausedForTakeover
                | ChangeStatus::NeedsIntervention
                | ChangeStatus::Merged
                | ChangeStatus::Superseded
                | ChangeStatus::Cancelled
        )
    {
        return Ok(ChildWorktreeOwnership::Busy);
    }
    let run_attempts = s.list_stage_attempts(Some(run_id))?;
    let any_attempt_takeover = run_attempts
        .iter()
        .any(|a| a.status == StageAttemptStatus::PausedForTakeover)
        || s.list_changes(Some(run_id), None)?
            .iter()
            .any(|c| c.status == ChangeStatus::PausedForTakeover);
    if any_attempt_takeover {
        return Ok(ChildWorktreeOwnership::Busy);
    }

    let active_non_wait: Vec<&StageAttempt> = run_attempts
        .iter()
        .filter(|a| {
            a.change_id.as_deref() == Some(change_id)
                && a.stage_kind != StageKind::Wait
                && matches!(
                    a.status,
                    StageAttemptStatus::Queued
                        | StageAttemptStatus::Running
                        | StageAttemptStatus::WaitingForHuman
                        | StageAttemptStatus::PausedForTakeover
                )
        })
        .collect();
    let pending_change_gates: Vec<GateRecord> = s
        .list_gates(true)?
        .into_iter()
        .filter(|g| {
            g.run_id == run_id
                && g.status == GateStatus::Pending
                && run_attempts
                    .iter()
                    .any(|a| a.id == g.attempt_id && a.change_id.as_deref() == Some(change_id))
        })
        .collect();

    if active_non_wait.is_empty() && pending_change_gates.is_empty() {
        return Ok(ChildWorktreeOwnership::Free);
    }

    let sibling_in_conflict = s.list_change_repo_prs(Some(change_id))?.iter().any(|p| {
        p.run_id == run_id && p.repo_id != repo_id && p.restack_state == RestackState::Conflict
    });
    if sibling_in_conflict {
        let all_att_sibling = active_non_wait
            .iter()
            .all(|a| attempt_belongs_to_sibling_conflict_chain(&run_attempts, a, repo_id));
        let all_gates_sibling = pending_change_gates.iter().all(|g| {
            run_attempts
                .iter()
                .find(|a| a.id == g.attempt_id)
                .is_some_and(|a| {
                    attempt_belongs_to_sibling_conflict_chain(&run_attempts, a, repo_id)
                })
        });
        if all_att_sibling && all_gates_sibling {
            return Ok(ChildWorktreeOwnership::SiblingConflictDetectOnly);
        }
    }

    Ok(ChildWorktreeOwnership::Busy)
}

fn persist_restack_checkpoint_with_target_base(
    store: &Mutex<FactoryStore>,
    pr: &ChangeRepoPr,
    target_base_branch: &str,
    target_base_sha: &str,
    now_ms: i64,
) -> EngineResult<()> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    s.persist_restack_checkpoint_atomic(pr, target_base_branch, target_base_sha, now_ms)?;
    Ok(())
}

fn load_pinned_restack_target_base(
    store: &Mutex<FactoryStore>,
    run_id: &str,
    change_id: &str,
    repo_id: &str,
) -> EngineResult<Option<(String, String)>> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let key = format!("control/restack_target_base/{repo_id}");
    let Some(entry) = s
        .list_task_memory_entries(run_id, Some(change_id))?
        .into_iter()
        .find(|e| e.mem_key == key)
    else {
        return Ok(None);
    };
    let parsed: serde_json::Value =
        serde_json::from_str(&entry.content).unwrap_or(serde_json::Value::Null);
    // Validate exact raw strings WITHOUT trimming so surrounding whitespace is strictly rejected!
    let branch = parsed
        .get("base_branch")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && factory_domain::is_valid_git_ref_name(s));
    let sha = parsed
        .get("base_sha")
        .and_then(|v| v.as_str())
        .filter(|s| (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit()));
    Ok(branch.zip(sha).map(|(b, h)| (b.to_string(), h.to_string())))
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

fn complete_pr_and_mark_children_pending(
    store: &Mutex<FactoryStore>,
    pr: &ChangeRepoPr,
    pinned_target: Option<(&str, &str)>,
    now_ms: i64,
) -> EngineResult<bool> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let require_verify = match s.list_runs()?.into_iter().find(|r| r.id == pr.run_id) {
        Some(run) => match crate::workflow_v2::parse_and_validate_workflow_v2(&run.workflow_yaml) {
            Ok(wf) => wf.delivery.stacked.verify_after_restack,
            Err(err) => {
                // Fail closed on empty or invalid pinned workflow rather than silently treating
                // validation failure as `verify_after_restack = false`!
                let reason = format!(
                    "restack completion cannot evaluate `verify_after_restack` for change `{}`: pinned workflow invalid ({err})",
                    pr.change_id
                );
                if let Some(mut ch) = s
                    .list_changes(Some(&pr.run_id), None)?
                    .into_iter()
                    .find(|c| c.id == pr.change_id)
                {
                    ch.status = ChangeStatus::NeedsIntervention;
                    ch.updated_at_ms = now_ms;
                    s.upsert_change(&ch)?;
                }
                s.update_run_status(&pr.run_id, RunStatus::NeedsIntervention, None, now_ms)?;
                s.record_intervention_reason(&pr.run_id, None, &reason, now_ms)?;
                return Err(err);
            }
        },
        None => {
            return Err(EngineError::NotFound {
                entity: "run",
                id: pr.run_id.clone(),
            });
        }
    };
    let (_marked, requeued) = s.complete_restack_and_mark_children_pending_atomic(
        pr,
        pinned_target,
        require_verify,
        now_ms,
    )?;
    Ok(requeued)
}

#[allow(clippy::too_many_arguments)]
fn commit_conflict_entry_atomic(
    store: &Mutex<FactoryStore>,
    pr: &ChangeRepoPr,
    new_base_branch: &str,
    new_base_ref: &str,
    conflict_stage_dir: Option<&Path>,
    manifest_sha256: &str,
    conflicting_files: &[String],
    node_id: &NodeId,
    now_ms: i64,
) -> EngineResult<()> {
    let s = store
        .lock()
        .map_err(|_| EngineError::InvalidState("store mutex poisoned".into()))?;
    let ctx = ConflictRepoContext {
        repo_id: pr.repo_id.clone(),
        new_base_branch: new_base_branch.to_string(),
        new_base_ref: new_base_ref.to_string(),
        conflict_dir: conflict_stage_dir
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        manifest_sha256: manifest_sha256.to_string(),
        verify_dir: None,
        verify_manifest_sha256: None,
        resolved_base_sha: None,
        resolved_head_sha: None,
        human_resolved: false,
        merge_verified: false,
        verified: false,
    };
    let ctx_json = serde_json::to_string(&ctx)?;
    let ctx_entry = TaskMemoryEntry {
        id: format!("tm-cctx-{}-{}", pr.change_id, pr.repo_id),
        run_id: pr.run_id.clone(),
        change_id: Some(pr.change_id.clone()),
        scope_kind: TaskMemoryScopeKind::Change,
        mem_key: format!("conflict/repo/{}", pr.repo_id),
        revision: 1,
        content_sha256: sha256_hex(ctx_json.as_bytes()),
        content: ctx_json,
        updated_at_ms: now_ms,
    };

    let mut next_attempt: Option<StageAttempt> = None;
    let mut next_human_gate: Option<GateRecord> = None;
    let mut deferred_behind_active = false;

    if let Some(run) = s.list_runs()?.into_iter().find(|r| r.id == pr.run_id)
        && !is_legacy_v1_yaml(&run.workflow_yaml)
        && let Ok(wf) = parse_and_validate_workflow_v2(&run.workflow_yaml)
    {
        let prior = s.list_stage_attempts(Some(&pr.run_id))?;
        let active_conflict_repos: std::collections::BTreeSet<String> = s
            .list_task_memory_entries(&pr.run_id, Some(&pr.change_id))?
            .into_iter()
            .filter_map(|e| e.mem_key.strip_prefix("conflict/repo/").map(str::to_string))
            .filter(|rid| rid != &pr.repo_id)
            .collect();

        // P0 #1: A conflict chain on another repository is active ONLY when:
        //  1. That repository STILL has an outstanding `conflict/repo/<other_repo>` context (once
        //     Repo A completes `push_pr` and deletes its context, downstream `pr_review_wait` is NOT
        //     an active conflict chain!).
        //  2. The attempt is NOT a `Wait` / `WaitingForExternal` stage.
        //  3. The attempt is either actively running/queued/waiting-for-human OR a terminal harness
        //     completion (`Succeeded` / `Failed`) that is still current & unconsumed!
        let mut has_active_conflict_chain = false;
        if !active_conflict_repos.is_empty() {
            for a in &prior {
                if a.change_id.as_deref() != Some(pr.change_id.as_str())
                    || a.stage_kind == StageKind::Wait
                    || a.status == StageAttemptStatus::WaitingForExternal
                {
                    continue;
                }
                let Some(bound_repo) = conflict_repo_id_from_attempt_chain(&prior, a) else {
                    continue;
                };
                if !active_conflict_repos.contains(&bound_repo) {
                    continue;
                }
                let still_live = matches!(
                    a.status,
                    StageAttemptStatus::Queued
                        | StageAttemptStatus::Running
                        | StageAttemptStatus::WaitingForHuman
                ) || (matches!(
                    a.status,
                    StageAttemptStatus::Succeeded | StageAttemptStatus::Failed
                ) && s
                    .is_attempt_current_and_unconsumed(&pr.run_id, &a.id)?);
                if still_live {
                    has_active_conflict_chain = true;
                    break;
                }
            }
        }
        if has_active_conflict_chain {
            deferred_behind_active = true;
        } else {
            let (att, gate) = build_conflict_entry_attempt_and_gate(
                &wf,
                &prior,
                &pr.run_id,
                &pr.change_id,
                &pr.repo_id,
                &pr.repo_slug,
                &pr.branch,
                new_base_branch,
                node_id,
                now_ms,
            );
            next_attempt = att;
            next_human_gate = gate;
        }
    }

    // Keep simultaneous repo reports distinct under the workflow's single Change memory key.
    let entries = s.list_task_memory_entries(&pr.run_id, Some(&pr.change_id))?;
    let previous = entries.iter().find(|e| e.mem_key == "conflict_summary");
    let mut reports: BTreeMap<String, serde_json::Value> = previous
        .and_then(|e| serde_json::from_str(&e.content).ok())
        .unwrap_or_default();
    reports.retain(|rid, _| {
        entries
            .iter()
            .any(|e| e.mem_key == format!("conflict/repo/{rid}"))
    });
    reports.insert(
        pr.repo_id.clone(),
        serde_json::json!({
            "repo": pr.repo_slug, "branch": pr.branch, "target_base": new_base_ref,
            "base_branch": new_base_branch, "conflicting_files": conflicting_files,
        }),
    );
    let content = serde_json::to_string_pretty(&reports)?;
    let summary = TaskMemoryEntry {
        id: format!("tm-conflict-summary-{}", pr.change_id),
        mem_key: "conflict_summary".into(),
        revision: previous.map_or(1, |e| e.revision.saturating_add(1)),
        content_sha256: sha256_hex(content.as_bytes()),
        content,
        ..ctx_entry.clone()
    };
    s.commit_restack_conflict_atomic(
        pr,
        &ctx_entry,
        &summary,
        next_attempt.as_ref(),
        next_human_gate.as_ref(),
        deferred_behind_active,
        now_ms,
    )?;
    Ok(())
}

/// Shared builder for a repository-bound conflict resolution attempt (`conflict_resolve` under
/// `HarnessResolve` OR `conflict_human_gate` + `HumanStageDecision` under `HumanGate` — P0 #2 & P1 #2).
#[allow(clippy::too_many_arguments)]
pub fn build_conflict_entry_attempt_and_gate(
    wf: &WorkflowSpecV2,
    prior: &[StageAttempt],
    run_id: &str,
    change_id: &str,
    repo_id: &str,
    repo_slug: &str,
    branch: &str,
    new_base_branch: &str,
    node_id: &NodeId,
    now_ms: i64,
) -> (Option<StageAttempt>, Option<GateRecord>) {
    let repo_tag = format!("restack_conflict:{repo_id}");
    match wf.delivery.conflict_policy.mode {
        ConflictPolicyMode::HumanGate => {
            let stage_id = "conflict_human_gate".to_string();
            let next_no = prior
                .iter()
                .filter(|a| a.stage_id == stage_id && a.change_id.as_deref() == Some(change_id))
                .map(|a| a.attempt_no)
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            let att_id = format!("att-{}", uuid::Uuid::new_v4().simple());
            let att = StageAttempt {
                id: att_id.clone(),
                run_id: run_id.to_string(),
                change_id: Some(change_id.to_string()),
                stage_id: stage_id.clone(),
                stage_kind: StageKind::Human,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some(format!("Resolve Conflict ({repo_slug})")),
                attempt_no: next_no,
                parent_attempt_id: None,
                transition_reason: Some(repo_tag),
                node_id: None,
                harness_id: None,
                persona_id: None,
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::WaitingForHuman,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: now_ms,
                ended_at_ms: None,
            };
            let gate = GateRecord {
                id: format!("gate-{}", uuid::Uuid::new_v4().simple()),
                run_id: run_id.to_string(),
                attempt_id: att_id,
                gate_type: GateType::HumanStageDecision,
                status: GateStatus::Pending,
                request: GatePayload::HumanStageDecision {
                    stage_id,
                    stage_label: Some(format!("Resolve Conflict ({repo_slug})")),
                    prompt: Some(format!(
                        "Rebase conflict in repo `{repo_slug}` (`{branch}`) onto `{new_base_branch}` requires human resolution."
                    )),
                    transitions: vec!["resolved_repush".into(), "escalate_intervention".into()],
                    artifact_ids: vec![],
                    allow_plan_edit: false,
                    concurrency_review_required: false,
                },
                response: None,
                created_at_ms: now_ms,
                resolved_at_ms: None,
            };
            (Some(att), Some(gate))
        }
        ConflictPolicyMode::HarnessResolve => {
            if let Ok(cr_stage) = find_stage_v2(wf, "conflict_resolve", true) {
                let next_no = prior
                    .iter()
                    .filter(|a| {
                        a.stage_id == cr_stage.id && a.change_id.as_deref() == Some(change_id)
                    })
                    .map(|a| a.attempt_no)
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1);
                if cr_stage.max_retries.is_some_and(|cap| next_no > cap) {
                    return (None, None);
                }
                let att = StageAttempt {
                    id: format!("att-{}", uuid::Uuid::new_v4().simple()),
                    run_id: run_id.to_string(),
                    change_id: Some(change_id.to_string()),
                    stage_id: cr_stage.id.clone(),
                    stage_kind: StageKind::Harness,
                    board_column: cr_stage.board_column,
                    stage_label: cr_stage.label.clone().or_else(|| Some(cr_stage.id.clone())),
                    attempt_no: next_no,
                    parent_attempt_id: None,
                    transition_reason: Some(repo_tag),
                    node_id: Some(node_id.clone()),
                    harness_id: None,
                    persona_id: cr_stage.persona.clone(),
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::Queued,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: now_ms,
                    ended_at_ms: None,
                };
                (Some(att), None)
            } else {
                (None, None)
            }
        }
    }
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
