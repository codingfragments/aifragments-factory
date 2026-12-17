//! Crash-Safe Memory Awareness Journal & Conflict-Safe 1-Click Revert (RFC-004 §8.3).
//!
//! Protocol:
//! 1. `prepare_awareness_promotion` validates target path & computes `before_file_sha256` and
//!    `promoted_block_sha256` BEFORE disk mutation so the caller commits a `PendingWrite` row first.
//! 2. `execute_awareness_write_and_commit` writes the delimited block atomically under an exclusive
//!    OS file lock and creates a Git commit tagged `Factory-Op: <operation_id>` (checking Git log
//!    first so crash recovery never produces duplicate commits).
//! 3. `prepare_awareness_revert` verifies the delimited block hash, computes the exact post-revert
//!    file preserving unrelated edits elsewhere in the file, and returns `revert_expected_file_sha256`
//!    so the caller persists `Reverting` + `revert_operation_id` + `revert_expected_file_sha256`
//!    BEFORE touching disk.
//! 4. `execute_or_recover_awareness_revert` reconciles ALL crash windows idempotently (post-commit,
//!    post-atomic-write/pre-commit, normal match, and overlapping-edit conflict).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use factory_domain::{
    MemoryAwarenessEvent, MemoryAwarenessStatus, MemoryDoc, MemoryProposal, MemorySourceKind,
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
    Conflict {
        reason: String,
    },
}

/// Phase 1 of `auto_with_awareness`: validate target & compute pre-write hashes BEFORE touching disk.
pub fn prepare_awareness_promotion(
    repo: &MemoryRepository,
    proposal: &MemoryProposal,
    target_slug: &str,
    scope_owner_id: &str,
    operation_id: impl Into<String>,
) -> MemoryResult<PreparedAwarenessPromotion> {
    if !proposal.target_layer.is_durable() {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "Task memory cannot be promoted via Awareness Journal".into(),
        });
    }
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
    let normalized_body = addition.trim();
    let delimited_block = format!(
        "{}\n{}\n{}",
        start_marker(&proposal.id),
        normalized_body,
        end_marker(&proposal.id)
    );
    let promoted_block_sha256 = sha256_hex(normalized_body.as_bytes());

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
/// checks Git log for `Factory-Op: <operation_id>` FIRST so a crash between Git commit and SQLite
/// `indexed` update NEVER creates a duplicate commit!
pub fn execute_awareness_write_and_commit(
    repo: &MemoryRepository,
    prepared: &PreparedAwarenessPromotion,
) -> MemoryResult<AppliedAwarenessPromotion> {
    if let Some(parent) = prepared.abs_target.parent() {
        fs::create_dir_all(parent)?;
    }
    let _lock = acquire_target_lock(&prepared.abs_target)?;

    // Crash recovery: if Git already has `Factory-Op: <operation_id>`, finalize without duplicate commit!
    if let Some(existing_sha) = find_git_commit_by_trailer(
        repo.root(),
        &format!("Factory-Op: {}", prepared.operation_id),
    )? {
        let doc = load_doc_from_file_scoped(
            repo.root(),
            &prepared.abs_target,
            prepared.proposal.target_layer,
            MemorySourceKind::FactoryRepo,
            &prepared.proposal.scope_id,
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
    } else if existing.trim().is_empty() {
        format!("{}\n", prepared.delimited_block)
    } else {
        format!("{}\n\n{}\n", existing.trim_end(), prepared.delimited_block)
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
    let commit_sha = git_add_and_commit(repo.root(), &prepared.abs_target, &commit_msg)?;
    let doc = load_doc_from_file_scoped(
        repo.root(),
        &prepared.abs_target,
        prepared.proposal.target_layer,
        MemorySourceKind::FactoryRepo,
        &prepared.proposal.scope_id,
        &prepared.scope_owner_id,
    )?;
    let after_sha = doc.content_sha256.clone();
    Ok(AppliedAwarenessPromotion {
        doc,
        commit_sha,
        after_file_sha256: after_sha,
    })
}

/// Phase 1 of Revert: verify block hash & compute `revert_expected_file_sha256` (preserving any
/// unrelated edits elsewhere in the file!) BEFORE touching disk (RFC-004 §8.3).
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
    let _lock = acquire_target_lock(&abs_target)?;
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
/// handles ALL 4 crash/recovery/conflict cases cleanly per RFC-004 §8.3!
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
    let _lock = acquire_target_lock(&abs_target)?;

    // Case 1: Crash happened AFTER `Factory-Revert-Op` Git commit, BEFORE SQLite `reverted`!
    if let Some(existing_rev_sha) =
        find_git_commit_by_trailer(repo.root(), &format!("Factory-Revert-Op: {revert_op_id}"))?
    {
        let doc = load_doc_from_file_scoped(
            repo.root(),
            &abs_target,
            event.target_layer,
            MemorySourceKind::FactoryRepo,
            &event.scope_id,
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
            let revert_commit_sha = git_add_and_commit(repo.root(), &abs_target, &msg)?;
            let doc = load_doc_from_file_scoped(
                repo.root(),
                &abs_target,
                event.target_layer,
                MemorySourceKind::FactoryRepo,
                &event.scope_id,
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

    // Case 3: Normal revert — verify exact block SHA-256 (preserving unrelated edits elsewhere!)
    let expected_block_sha = event
        .edited_block_sha256
        .as_deref()
        .unwrap_or(event.promoted_block_sha256.as_str());
    let post_revert =
        match remove_verified_delimited_block(&existing, &event.proposal_id, expected_block_sha) {
            Ok(content) => content,
            Err(reason) => return Ok(RevertOutcome::Conflict { reason }),
        };

    write_file_atomic(&abs_target, post_revert.as_bytes())?;
    let msg = format!(
        "memory({:?}): revert proposal {}\n\nFactory-Revert-Op: {}",
        event.target_layer, event.proposal_id, revert_op_id
    );
    let revert_commit_sha = git_add_and_commit(repo.root(), &abs_target, &msg)?;
    let doc = load_doc_from_file_scoped(
        repo.root(),
        &abs_target,
        event.target_layer,
        MemorySourceKind::FactoryRepo,
        &event.scope_id,
        scope_owner_id,
    )?;
    Ok(RevertOutcome::Reverted {
        doc,
        revert_commit_sha,
    })
}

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
    let after_start = start_idx + start_m.len();
    let Some(rel_end) = file_text[after_start..].find(&end_m) else {
        return Err(format!("end marker for proposal `{proposal_id}` not found"));
    };
    let inner_raw = &file_text[after_start..after_start + rel_end];
    let inner_trimmed = inner_raw.trim();
    let actual_sha = sha256_hex(inner_trimmed.as_bytes());
    if actual_sha != expected_block_sha {
        return Err(format!(
            "promoted block was modified out-of-band (expected sha256 `{expected_block_sha}`, found `{actual_sha}`)"
        ));
    }

    let end_idx = after_start + rel_end + end_m.len();
    let before = file_text[..start_idx].trim_end();
    let after = file_text[end_idx..].trim();
    let merged = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => format!("{after}\n"),
        (false, true) => format!("{before}\n"),
        (false, false) => format!("{before}\n\n{after}\n"),
    };
    Ok(merged)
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

fn find_git_commit_by_trailer(repo_root: &Path, trailer: &str) -> MemoryResult<Option<String>> {
    let out = Command::new("git")
        .args([
            "log",
            "--all",
            "--fixed-strings",
            "--grep",
            trailer,
            "-n",
            "1",
            "--format=%H",
        ])
        .current_dir(repo_root)
        .output()?;
    if !out.status.success() {
        // Fresh repo with zero commits yet returns non-zero on `git log` — treat as not found.
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("does not have any commits yet")
            || stderr.contains("bad default revision")
        {
            return Ok(None);
        }
        return Err(MemoryError::Git(format!(
            "git log failed: {}",
            stderr.trim()
        )));
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.is_empty() {
        Ok(None)
    } else {
        Ok(Some(sha))
    }
}

fn git_add_and_commit(repo_root: &Path, abs_target: &Path, message: &str) -> MemoryResult<String> {
    let rel = abs_target
        .strip_prefix(repo_root)
        .map_err(|_| MemoryError::UnsafePath {
            path: abs_target.to_string_lossy().into_owned(),
            reason: "target outside memory git root".into(),
        })?;
    let add = Command::new("git")
        .arg("add")
        .arg("--")
        .arg(rel)
        .current_dir(repo_root)
        .output()?;
    if !add.status.success() {
        return Err(MemoryError::Git(format!(
            "git add failed: {}",
            String::from_utf8_lossy(&add.stderr).trim()
        )));
    }
    let commit = Command::new("git")
        .args(["commit", "--allow-empty", "-m", message])
        .current_dir(repo_root)
        .output()?;
    if !commit.status.success() {
        return Err(MemoryError::Git(format!(
            "git commit failed: {}",
            String::from_utf8_lossy(&commit.stderr).trim()
        )));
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
