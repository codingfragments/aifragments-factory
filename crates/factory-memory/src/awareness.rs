//! Crash-Safe Memory Awareness Journal & Conflict-Safe 1-Click Revert (RFC-004 §8.3).
//!
//! Guarantees:
//! - **Governance Safety Floor (P1 #8):** Rejects `Global`, `topology.yaml`/`topology.yml`,
//!   `Task`, and any effective policy other than `AutoWithAwareness`.
//! - **Git Commit Isolation & Per-Repo Serialization (P0 #2):** Acquires `<memory_root>/.factory-git.lock`
//!   and commits ONLY the target path (`git add -N -- <rel> && git commit --only ... -- <rel>`),
//!   preserving any unrelated staged human work in `.git/index`!
//! - **Exact Trailer Matching (P1 #7):** Parses exact Git trailer values on `HEAD`
//!   (`%(trailers:key=...,valueonly)`) instead of substring `--grep`.
//! - **Byte-Exact Block Removal & Verification (P1 #5 & #6):** Hashes the exact bytes inside
//!   marker delimiters without `.trim()`, preserves every unrelated byte (indentation, blank lines,
//!   lack of trailing newline), and verifies recomputed post-revert digest matches persisted
//!   `revert_expected_file_sha256` before mutating disk!

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;

use factory_domain::{
    MemoryAwarenessEvent, MemoryAwarenessStatus, MemoryDoc, MemoryGovernancePolicy, MemoryLayer,
    MemoryProposal, MemorySourceKind,
};

use crate::error::{MemoryError, MemoryResult};
use crate::promotion::{
    acquire_target_lock, extract_promotion_addition, resolve_safe_promotion_target,
    write_file_atomic,
};
use crate::repo::{MAX_MEMORY_FILE_BYTES, MemoryRepository, load_doc_from_file_scoped, sha256_hex};

pub fn start_marker(proposal_id: &str) -> String {
    format!("<!-- factory-memory-proposal:{proposal_id}:start -->")
}

pub fn end_marker(proposal_id: &str) -> String {
    format!("<!-- factory-memory-proposal:{proposal_id}:end -->")
}

#[derive(Debug, Clone)]
pub struct PreparedAwarenessPromotion {
    pub operation_id: String,
    pub proposal: MemoryProposal,
    pub target_slug: String,
    pub scope_owner_id: String,
    pub abs_target: PathBuf,
    pub before_file_sha256: Option<String>,
    pub promoted_block_sha256: String,
    pub delimited_block: String,
}

#[derive(Debug, Clone)]
pub struct AppliedAwarenessPromotion {
    pub doc: MemoryDoc,
    pub commit_sha: String,
    pub after_file_sha256: String,
}

#[derive(Debug, Clone)]
pub struct PreparedAwarenessRevert {
    pub revert_operation_id: String,
    pub revert_expected_file_sha256: String,
    pub abs_target: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevertOutcome {
    AlreadyReverted {
        commit_sha: Option<String>,
    },
    Reverted {
        doc: MemoryDoc,
        revert_commit_sha: String,
    },
    /// Unrelated edits landed between `prepare_awareness_revert` and execution; caller MUST
    /// durably update `revert_expected_file_sha256` before retrying so disk & journal stay aligned (P1 #6).
    NeedsReprepare {
        updated_expected_file_sha256: String,
    },
    Conflict {
        reason: String,
    },
}

/// Validate the RFC-004 §8.3 hard governance safety floor for automatic awareness promotions (P1 #8).
pub fn enforce_awareness_governance_floor(
    proposal: &MemoryProposal,
    effective_policy: MemoryGovernancePolicy,
) -> MemoryResult<()> {
    if !proposal.target_layer.is_durable() {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "ephemeral Task memory cannot be promoted via Awareness Journal".into(),
        });
    }
    if proposal.target_layer == MemoryLayer::Global {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "Global memory is hard-floored at strict_pr and cannot auto-apply".into(),
        });
    }
    let norm_path = proposal.target_path.replace('\\', "/").to_ascii_lowercase();
    if norm_path.ends_with("/topology.yaml")
        || norm_path.ends_with("/topology.yml")
        || norm_path == "topology.yaml"
        || norm_path == "topology.yml"
    {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "topology.yaml hard-blocker rules are hard-floored at strict_pr and cannot auto-apply".into(),
        });
    }
    if effective_policy != MemoryGovernancePolicy::AutoWithAwareness {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: format!(
                "effective governance policy `{effective_policy:?}` does not allow automatic awareness application"
            ),
        });
    }
    Ok(())
}

/// Phase 1 of `auto_with_awareness`: enforce governance floor, validate target, and compute
/// pre-write hashes BEFORE touching disk.
pub fn prepare_awareness_promotion(
    repo: &MemoryRepository,
    proposal: &MemoryProposal,
    target_slug: &str,
    scope_owner_id: &str,
    operation_id: impl Into<String>,
    effective_policy: MemoryGovernancePolicy,
) -> MemoryResult<PreparedAwarenessPromotion> {
    enforce_awareness_governance_floor(proposal, effective_policy)?;

    let abs_target = resolve_safe_promotion_target(
        repo.root(),
        proposal.target_layer,
        target_slug,
        &proposal.target_path,
    )?;
    let addition = extract_promotion_addition(&proposal.diff_markdown);
    if addition.trim().is_empty() {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "proposal diff_markdown contains no non-empty additions".into(),
        });
    }

    let before_file_sha256 =
        read_existing_file_bounded(&abs_target)?.map(|s| sha256_hex(s.as_bytes()));
    let body = addition.trim_end_matches('\n');
    let delimited_block = format!(
        "{}\n{}\n{}",
        start_marker(&proposal.id),
        body,
        end_marker(&proposal.id)
    );
    let promoted_block_sha256 = sha256_hex(body.as_bytes());

    Ok(PreparedAwarenessPromotion {
        operation_id: operation_id.into(),
        proposal: proposal.clone(),
        target_slug: target_slug.to_string(),
        scope_owner_id: scope_owner_id.to_string(),
        abs_target,
        before_file_sha256,
        promoted_block_sha256,
        delimited_block,
    })
}

/// Phase 2 of `auto_with_awareness` (also crash-idempotent startup recovery for `PendingWrite`!):
/// checks exact Git trailer `Factory-Op` on `HEAD` FIRST so a crash between Git commit and SQLite
/// `indexed` update NEVER creates a duplicate commit, and commits ONLY the target path!
pub fn execute_awareness_write_and_commit(
    repo: &MemoryRepository,
    prepared: &PreparedAwarenessPromotion,
) -> MemoryResult<AppliedAwarenessPromotion> {
    if let Some(parent) = prepared.abs_target.parent() {
        fs::create_dir_all(parent)?;
    }
    let _git_lock = acquire_repo_git_lock(repo.root())?;
    let _target_lock = acquire_target_lock(&prepared.abs_target)?;

    if let Some(existing_sha) =
        find_git_commit_by_exact_trailer(repo.root(), "Factory-Op", &prepared.operation_id)?
    {
        let doc = load_doc_from_file_scoped(
            repo.root(),
            &prepared.abs_target,
            prepared.proposal.target_layer,
            MemorySourceKind::FactoryRepo,
            &prepared.scope_owner_id,
            &prepared.scope_owner_id,
        )?;
        let after_sha = doc.content_sha256.clone();
        return Ok(AppliedAwarenessPromotion {
            doc,
            commit_sha: existing_sha,
            after_file_sha256: after_sha,
        });
    }

    let existing = read_existing_file_bounded(&prepared.abs_target)?.unwrap_or_default();
    let updated = if existing.contains(&start_marker(&prepared.proposal.id)) {
        existing
    } else if existing.is_empty() {
        format!("{}\n", prepared.delimited_block)
    } else if existing.ends_with("\n\n") {
        format!("{existing}{}\n", prepared.delimited_block)
    } else if existing.ends_with('\n') {
        format!("{existing}\n{}\n", prepared.delimited_block)
    } else {
        format!("{existing}\n\n{}\n", prepared.delimited_block)
    };
    if updated.len() as u64 > MAX_MEMORY_FILE_BYTES {
        return Err(MemoryError::FileTooLarge {
            path: prepared.abs_target.to_string_lossy().into_owned(),
            size: updated.len() as u64,
            max: MAX_MEMORY_FILE_BYTES,
        });
    }

    write_file_atomic(&prepared.abs_target, updated.as_bytes())?;
    let commit_msg = format!(
        "memory({:?}): apply proposal {}\n\nFactory-Op: {}\nFactory-Run: {}",
        prepared.proposal.target_layer,
        prepared.proposal.id,
        prepared.operation_id,
        prepared.proposal.run_id
    );
    let commit_sha =
        git_commit_single_path_isolated(repo.root(), &prepared.abs_target, &commit_msg)?;
    let doc = load_doc_from_file_scoped(
        repo.root(),
        &prepared.abs_target,
        prepared.proposal.target_layer,
        MemorySourceKind::FactoryRepo,
        &prepared.scope_owner_id,
        &prepared.scope_owner_id,
    )?;
    let after_sha = doc.content_sha256.clone();
    Ok(AppliedAwarenessPromotion {
        doc,
        commit_sha,
        after_file_sha256: after_sha,
    })
}

/// Phase 1 of Revert: verify exact block bytes & compute `revert_expected_file_sha256`
/// (preserving every single unrelated byte!) BEFORE touching disk (RFC-004 §8.3).
pub fn prepare_awareness_revert(
    repo: &MemoryRepository,
    event: &MemoryAwarenessEvent,
    target_slug: &str,
    revert_operation_id: impl Into<String>,
) -> MemoryResult<Result<PreparedAwarenessRevert, String>> {
    let abs_target = resolve_safe_promotion_target(
        repo.root(),
        event.target_layer,
        target_slug,
        &event.rel_path,
    )?;
    let _target_lock = acquire_target_lock(&abs_target)?;
    let existing = read_existing_file_bounded(&abs_target)?.unwrap_or_default();
    let expected_block_sha = event
        .edited_block_sha256
        .as_deref()
        .unwrap_or(event.promoted_block_sha256.as_str());

    match remove_verified_delimited_block(&existing, &event.proposal_id, expected_block_sha) {
        Ok(post_revert) => Ok(Ok(PreparedAwarenessRevert {
            revert_operation_id: revert_operation_id.into(),
            revert_expected_file_sha256: sha256_hex(post_revert.as_bytes()),
            abs_target,
        })),
        Err(reason) => Ok(Err(reason)),
    }
}

/// Phase 2 of Revert (and crash-idempotent startup recovery for `Reverting`!):
/// checks exact trailer on `HEAD`, verifies persisted `revert_expected_file_sha256` BEFORE writing
/// (returning `NeedsReprepare` if unrelated edits landed after `prepare`), and isolates the Git commit!
pub fn execute_or_recover_awareness_revert(
    repo: &MemoryRepository,
    event: &MemoryAwarenessEvent,
    target_slug: &str,
    scope_owner_id: &str,
) -> MemoryResult<RevertOutcome> {
    if event.status == MemoryAwarenessStatus::Reverted {
        return Ok(RevertOutcome::AlreadyReverted {
            commit_sha: event.revert_commit_sha.clone(),
        });
    }
    let Some(ref revert_op_id) = event.revert_operation_id else {
        return Ok(RevertOutcome::Conflict {
            reason: "missing revert_operation_id; call prepare_awareness_revert first".into(),
        });
    };

    let abs_target = resolve_safe_promotion_target(
        repo.root(),
        event.target_layer,
        target_slug,
        &event.rel_path,
    )?;
    let _git_lock = acquire_repo_git_lock(repo.root())?;
    let _target_lock = acquire_target_lock(&abs_target)?;

    // Case 1: Crash happened AFTER `Factory-Revert-Op` Git commit, BEFORE SQLite `reverted`!
    if let Some(existing_rev_sha) =
        find_git_commit_by_exact_trailer(repo.root(), "Factory-Revert-Op", revert_op_id)?
    {
        let doc = load_doc_from_file_scoped(
            repo.root(),
            &abs_target,
            event.target_layer,
            MemorySourceKind::FactoryRepo,
            scope_owner_id,
            scope_owner_id,
        )?;
        return Ok(RevertOutcome::Reverted {
            doc,
            revert_commit_sha: existing_rev_sha,
        });
    }

    let existing = read_existing_file_bounded(&abs_target)?.unwrap_or_default();
    let current_file_sha = sha256_hex(existing.as_bytes());
    let has_start = existing.contains(&start_marker(&event.proposal_id));

    // Case 2: Crash happened AFTER atomic block removal, BEFORE `Factory-Revert-Op` Git commit!
    if !has_start {
        if event.revert_expected_file_sha256.as_deref() == Some(current_file_sha.as_str()) {
            let msg = format!(
                "memory({:?}): revert proposal {}\n\nFactory-Revert-Op: {}",
                event.target_layer, event.proposal_id, revert_op_id
            );
            let revert_commit_sha =
                git_commit_single_path_isolated(repo.root(), &abs_target, &msg)?;
            let doc = load_doc_from_file_scoped(
                repo.root(),
                &abs_target,
                event.target_layer,
                MemorySourceKind::FactoryRepo,
                scope_owner_id,
                scope_owner_id,
            )?;
            return Ok(RevertOutcome::Reverted {
                doc,
                revert_commit_sha,
            });
        }
        return Ok(RevertOutcome::Conflict {
            reason: "promoted block is absent and on-disk file digest does not match revert_expected_file_sha256".into(),
        });
    }

    // Case 3: Normal revert — verify exact block bytes AND verify persisted expected digest!
    let expected_block_sha = event
        .edited_block_sha256
        .as_deref()
        .unwrap_or(event.promoted_block_sha256.as_str());
    let post_revert =
        match remove_verified_delimited_block(&existing, &event.proposal_id, expected_block_sha) {
            Ok(content) => content,
            Err(reason) => return Ok(RevertOutcome::Conflict { reason }),
        };

    // P1 #6: Ensure recomputed post-revert digest matches persisted `revert_expected_file_sha256`
    // BEFORE mutating disk so a concurrent unrelated edit never causes journal/disk drift!
    let computed_sha = sha256_hex(post_revert.as_bytes());
    if event.revert_expected_file_sha256.as_deref() != Some(computed_sha.as_str()) {
        return Ok(RevertOutcome::NeedsReprepare {
            updated_expected_file_sha256: computed_sha,
        });
    }

    write_file_atomic(&abs_target, post_revert.as_bytes())?;
    let msg = format!(
        "memory({:?}): revert proposal {}\n\nFactory-Revert-Op: {}",
        event.target_layer, event.proposal_id, revert_op_id
    );
    let revert_commit_sha = git_commit_single_path_isolated(repo.root(), &abs_target, &msg)?;
    let doc = load_doc_from_file_scoped(
        repo.root(),
        &abs_target,
        event.target_layer,
        MemorySourceKind::FactoryRepo,
        scope_owner_id,
        scope_owner_id,
    )?;
    Ok(RevertOutcome::Reverted {
        doc,
        revert_commit_sha,
    })
}

/// Exact byte-offset removal of the delimited proposal block (P1 #5):
/// - Strips ONLY the single protocol `\n` after `start_marker` and before `end_marker` before hashing
///   (so even leading/trailing whitespace edits inside the block trigger Conflict!).
/// - Preserves ALL unrelated bytes before and after the block verbatim (indentation, extra blank lines,
///   trailing spaces, and absence of terminal newline).
fn remove_verified_delimited_block(
    file_text: &str,
    proposal_id: &str,
    expected_block_sha: &str,
) -> Result<String, String> {
    let start_m = start_marker(proposal_id);
    let end_m = end_marker(proposal_id);
    let Some(start_idx) = file_text.find(&start_m) else {
        return Err(format!(
            "start marker for proposal `{proposal_id}` not found"
        ));
    };
    let after_start_m = start_idx + start_m.len();
    if !file_text[after_start_m..].starts_with('\n') {
        return Err(format!(
            "malformed start marker delimiter for proposal `{proposal_id}`"
        ));
    }
    let body_start = after_start_m + 1;
    let end_delim = format!("\n{end_m}");
    let Some(rel_end) = file_text[body_start..].find(&end_delim) else {
        return Err(format!("end marker for proposal `{proposal_id}` not found"));
    };
    let body_end = body_start + rel_end;
    let inner_exact = &file_text[body_start..body_end];
    let actual_sha = sha256_hex(inner_exact.as_bytes());
    if actual_sha != expected_block_sha {
        return Err(format!(
            "promoted block was modified out-of-band (expected sha256 `{expected_block_sha}`, found `{actual_sha}`)"
        ));
    }

    // Consume the end marker plus its own single line terminator if present.
    let mut remove_end = body_end + end_delim.len();
    if file_text[remove_end..].starts_with('\n') {
        remove_end += 1;
    }

    let mut remove_start = start_idx;
    let before = &file_text[..remove_start];
    let after = &file_text[remove_end..];

    // Remove ONLY the single blank separator line inserted immediately around the block,
    // never trimming unrelated indentation, trailing spaces, or extra blank lines!
    if before.ends_with("\n\n") && after.is_empty() {
        // Block was appended at EOF with a preceding blank separator line.
        remove_start -= 1;
    } else if before.ends_with("\n\n") && after.starts_with('\n') {
        // Block sits between two sections: keep the blank line separating them, drop our own extra `\n`.
        remove_end += 1;
    } else if before.ends_with("\n\n") {
        // Block preceded by `\n\n` and immediately followed by content -> drop one separator `\n`.
        remove_start -= 1;
    } else if before.is_empty() && after.starts_with('\n') {
        // Block was at BOF followed by a blank separator line.
        remove_end += 1;
    }

    let mut out = String::with_capacity(file_text.len().saturating_sub(remove_end - remove_start));
    out.push_str(&file_text[..remove_start]);
    out.push_str(&file_text[remove_end..]);
    Ok(out)
}

struct RepoGitLock {
    file: File,
}

impl Drop for RepoGitLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Exclusive per-canonical-memory-repository OS lock serializing Git index/commit mutations
/// across concurrent promotions to distinct target files (P0 #2).
fn acquire_repo_git_lock(canonical_root: &Path) -> MemoryResult<RepoGitLock> {
    let lock_path = canonical_root.join(".factory-git.lock");
    if let Ok(meta) = fs::symlink_metadata(&lock_path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(MemoryError::SymlinkNotAllowed(
            lock_path.to_string_lossy().into_owned(),
        ));
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;
    file.lock()?;
    Ok(RepoGitLock { file })
}

fn read_existing_file_bounded(abs_target: &Path) -> MemoryResult<Option<String>> {
    match fs::symlink_metadata(abs_target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(MemoryError::SymlinkNotAllowed(
                    abs_target.to_string_lossy().into_owned(),
                ));
            }
            if meta.len() > MAX_MEMORY_FILE_BYTES {
                return Err(MemoryError::FileTooLarge {
                    path: abs_target.to_string_lossy().into_owned(),
                    size: meta.len(),
                    max: MAX_MEMORY_FILE_BYTES,
                });
            }
            Ok(Some(fs::read_to_string(abs_target)?))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(MemoryError::Io(err)),
    }
}

/// Exact Git trailer lookup on `HEAD` (never substring `--grep` or unrelated branches — P1 #7).
pub fn find_git_commit_by_exact_trailer(
    repo_root: &Path,
    trailer_key: &str,
    expected_value: &str,
) -> MemoryResult<Option<String>> {
    let fmt = format!("--format=%H%x1f%(trailers:key={trailer_key},valueonly,separator=%x1e)%x1d");
    let out = Command::new("git")
        .args(["log", "HEAD", &fmt])
        .current_dir(repo_root)
        .output()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("does not have any commits yet")
            || stderr.contains("bad default revision")
            || stderr.contains("unknown revision")
        {
            return Ok(None);
        }
        return Err(MemoryError::Git(format!(
            "git log failed: {}",
            stderr.trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    for record in stdout.split('\x1d') {
        let trimmed = record.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((sha, values_part)) = trimmed.split_once('\x1f') else {
            continue;
        };
        for val in values_part.split('\x1e') {
            if val.trim() == expected_value {
                return Ok(Some(sha.trim().to_string()));
            }
        }
    }
    Ok(None)
}

/// Commit ONLY `abs_target` without committing any unrelated staged changes in `.git/index` (P0 #2).
fn git_commit_single_path_isolated(
    repo_root: &Path,
    abs_target: &Path,
    message: &str,
) -> MemoryResult<String> {
    let rel = abs_target
        .strip_prefix(repo_root)
        .map_err(|_| MemoryError::UnsafePath {
            path: abs_target.to_string_lossy().into_owned(),
            reason: "target outside memory git root".into(),
        })?;

    let has_head = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .current_dir(repo_root)
        .output()?
        .status
        .success();

    if has_head {
        // Mark untracked file as intent-to-add without staging other files, then `--only`
        // commits strictly `rel`, preserving any unrelated staged changes in `.git/index`!
        let intent = Command::new("git")
            .arg("add")
            .arg("--intent-to-add")
            .arg("--")
            .arg(rel)
            .current_dir(repo_root)
            .output()?;
        if !intent.status.success() {
            return Err(MemoryError::Git(format!(
                "git add --intent-to-add failed: {}",
                String::from_utf8_lossy(&intent.stderr).trim()
            )));
        }
        let commit = Command::new("git")
            .args(["commit", "--only", "--allow-empty", "-m", message, "--"])
            .arg(rel)
            .current_dir(repo_root)
            .output()?;
        if !commit.status.success() {
            return Err(MemoryError::Git(format!(
                "git commit --only failed: {}",
                String::from_utf8_lossy(&commit.stderr).trim()
            )));
        }
    } else {
        // Root commit in an empty repository (use temporary index so unrelated staged files stay untouched!).
        let tmp_idx = repo_root.join(format!(".git/factory-tmp-idx-{}", std::process::id()));
        let _ = fs::remove_file(&tmp_idx);
        let add = Command::new("git")
            .env("GIT_INDEX_FILE", &tmp_idx)
            .arg("add")
            .arg("--")
            .arg(rel)
            .current_dir(repo_root)
            .output()?;
        if !add.status.success() {
            let _ = fs::remove_file(&tmp_idx);
            return Err(MemoryError::Git(format!(
                "git add failed on root commit: {}",
                String::from_utf8_lossy(&add.stderr).trim()
            )));
        }
        let commit = Command::new("git")
            .env("GIT_INDEX_FILE", &tmp_idx)
            .args(["commit", "--allow-empty", "-m", message])
            .current_dir(repo_root)
            .output()?;
        let _ = fs::remove_file(&tmp_idx);
        if !commit.status.success() {
            return Err(MemoryError::Git(format!(
                "git root commit failed: {}",
                String::from_utf8_lossy(&commit.stderr).trim()
            )));
        }
    }

    let rev = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo_root)
        .output()?;
    if !rev.status.success() {
        return Err(MemoryError::Git(format!(
            "git rev-parse HEAD failed: {}",
            String::from_utf8_lossy(&rev.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&rev.stdout).trim().to_string())
}
