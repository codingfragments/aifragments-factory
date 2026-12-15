use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use factory_domain::{MemoryDoc, MemoryLayer, MemoryProposal, MemoryProposalStatus};

use crate::error::{MemoryError, MemoryResult};
use crate::repo::{
    MAX_MEMORY_FILE_BYTES, MemoryRepository, has_allowed_extension, load_doc_from_file,
    validate_clean_segment,
};

static PROMO_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Safely apply an **Accepted** `MemoryProposal` to the Git-backed Layers 0–2 directory
/// and return the updated `MemoryDoc` (with fresh SHA-256) ready for FTS5 re-indexing.
///
/// `target_slug` is the canonical directory slug for `Project` / `Repository` layers
/// (for example `atlas-commerce` even when `proposal.scope_id` is `proj-atlas`), and
/// MUST be `"global"` for `MemoryLayer::Global`.
///
/// Durability, concurrency & security invariants:
/// - **P0:** Only `MemoryProposalStatus::Accepted` proposals are permitted (`Pending` and `Rejected` fail).
/// - **P1:** Layer 3 (`Run`) is refused; `target_path` must strictly match its layer & `target_slug` prefix.
/// - **P1:** Existing and merged content are both enforced <= `MAX_MEMORY_FILE_BYTES`.
/// - **P1:** Read–merge–write is serialized per target via an exclusive OS file lock (`.<name>.lock`).
/// - **P1/P2:** Distinguishes genuine unified diffs from raw Markdown; deduplicates by exact normalized block.
pub fn apply_memory_promotion(
    repo: &MemoryRepository,
    proposal: &MemoryProposal,
    target_slug: &str,
) -> MemoryResult<MemoryDoc> {
    // P0: Human acceptance is strictly required before writing Git-backed Layers 0–2!
    if proposal.status != MemoryProposalStatus::Accepted {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: format!(
                "proposal status must be `accepted`, got `{:?}`",
                proposal.status
            ),
        });
    }
    if proposal.target_layer == MemoryLayer::Run {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "Layer 3 (Run) memory lives in SQLite and cannot be promoted to Git Layers 0-2"
                .into(),
        });
    }
    if proposal.target_layer == MemoryLayer::Global
        && (target_slug != "global" || proposal.scope_id != "global")
    {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "Global layer promotions must use canonical scope_id and target_slug `global`"
                .into(),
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
            reason: "proposal diff_markdown contains no non-empty additions to promote".into(),
        });
    }

    // Ensure parent dirs exist cleanly (re-checking no symlinks), then lock per-target `.lock`
    // across the entire read -> merge -> size-check -> atomic-rename sequence (P1).
    if let Some(parent) = abs_target.parent() {
        fs::create_dir_all(parent)?;
    }
    let _target_lock = acquire_target_lock(&abs_target)?;

    let existing = match fs::symlink_metadata(&abs_target) {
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
            fs::read_to_string(&abs_target)?
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(MemoryError::Io(err)),
    };

    let updated = merge_markdown_addition(&existing, &addition);
    if updated.len() as u64 > MAX_MEMORY_FILE_BYTES {
        return Err(MemoryError::FileTooLarge {
            path: abs_target.to_string_lossy().into_owned(),
            size: updated.len() as u64,
            max: MAX_MEMORY_FILE_BYTES,
        });
    }

    write_file_atomic(&abs_target, updated.as_bytes())?;

    load_doc_from_file(
        repo.root(),
        &abs_target,
        proposal.target_layer,
        &proposal.scope_id,
    )
}

struct TargetFileLock {
    file: File,
}

impl Drop for TargetFileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn acquire_target_lock(target: &Path) -> MemoryResult<TargetFileLock> {
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("memory");
    let lock_path = target.with_file_name(format!(".{name}.lock"));
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;
    file.lock()?;
    Ok(TargetFileLock { file })
}

fn resolve_safe_promotion_target(
    canonical_root: &Path,
    layer: MemoryLayer,
    target_slug: &str,
    target_path: &str,
) -> MemoryResult<PathBuf> {
    if target_path.is_empty() || target_path != target_path.trim() {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "path must be non-empty without leading or trailing whitespace".into(),
        });
    }
    if target_path.starts_with('/') || target_path.starts_with('\\') {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "path must be relative to memory_root".into(),
        });
    }

    let segments: Vec<&str> = target_path.split(['/', '\\']).collect();
    if segments.is_empty()
        || segments
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "path contains empty, `.`, or `..` segments".into(),
        });
    }

    validate_clean_segment(target_slug)?;

    let prefix_ok = match layer {
        MemoryLayer::Global => segments.len() >= 2 && segments[0] == "global",
        MemoryLayer::Project => {
            segments.len() >= 3 && segments[0] == "projects" && segments[1] == target_slug
        }
        MemoryLayer::Repository => {
            segments.len() >= 3 && segments[0] == "repos" && segments[1] == target_slug
        }
        MemoryLayer::Run => false,
    };
    if !prefix_ok {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: format!(
                "path does not match required prefix for layer `{layer:?}` and slug `{target_slug}`"
            ),
        });
    }

    let candidate_rel = PathBuf::from(segments.join("/"));
    if !has_allowed_extension(&candidate_rel) {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "only .md, .markdown, .yaml, and .yml files are permitted".into(),
        });
    }

    let mut current = canonical_root.to_path_buf();
    let mut deepest_existing = canonical_root.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        current.push(seg);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(MemoryError::SymlinkNotAllowed(
                        current.to_string_lossy().into_owned(),
                    ));
                }
                let is_last = idx == segments.len() - 1;
                if !is_last && !meta.is_dir() {
                    return Err(MemoryError::UnsafePath {
                        path: target_path.to_string(),
                        reason: "parent path component is not a directory".into(),
                    });
                }
                if is_last && meta.is_dir() {
                    return Err(MemoryError::UnsafePath {
                        path: target_path.to_string(),
                        reason: "target path is an existing directory".into(),
                    });
                }
                deepest_existing = current.clone();
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(MemoryError::Io(err)),
        }
    }

    let real_existing = fs::canonicalize(&deepest_existing)?;
    if !real_existing.starts_with(canonical_root) {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "resolved ancestor escapes memory root".into(),
        });
    }

    Ok(canonical_root.join(candidate_rel))
}

/// Extract clean added lines from:
/// 1. Standard unified diffs (`---` / `+++` / `@@` hunks -> strips exactly one leading `+`),
/// 2. Simplified proposal diffs where EVERY non-empty line starts with `+` (or `-`),
/// 3. Raw Markdown (including Markdown containing `+ item` bullet lists) preserved verbatim!
pub(crate) fn extract_promotion_addition(diff_markdown: &str) -> String {
    let lines: Vec<&str> = diff_markdown.lines().collect();
    let non_empty: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !l.trim().is_empty())
        .collect();
    if non_empty.is_empty() {
        return String::new();
    }

    // Case 1: Standard unified diff with hunk header (`@@ ... @@`) or `--- `/`+++ ` headers
    let is_standard_unified = lines.iter().any(|l| l.starts_with("@@ "))
        || (lines.iter().any(|l| l.starts_with("--- "))
            && lines.iter().any(|l| l.starts_with("+++ ")));

    if is_standard_unified {
        let mut out = Vec::new();
        for line in &lines {
            if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
                continue;
            }
            if let Some(rest) = line.strip_prefix('+') {
                out.push(rest);
            }
        }
        return out.join("\n").trim().to_string();
    }

    // Case 2: Simplified proposal diff where EVERY non-empty line carries a diff prefix (`+` or `-`)
    let all_prefixed = non_empty
        .iter()
        .all(|l| l.starts_with("+ ") || *l == "+" || l.starts_with("- ") || *l == "-");
    if all_prefixed {
        let mut out = Vec::new();
        for line in &lines {
            if let Some(rest) = line.strip_prefix("+ ") {
                out.push(rest);
            } else if *line == "+" {
                out.push("");
            }
        }
        return out.join("\n").trim().to_string();
    }

    // Case 3: Raw Markdown (preserves `+ bullet` lists and indentation untouched!)
    diff_markdown.trim().to_string()
}

/// Append `addition` as a standalone block, deduplicating strictly by exact normalized block
/// equality (separated by blank lines) rather than arbitrary substring matching (P2).
fn merge_markdown_addition(existing: &str, addition: &str) -> String {
    let trimmed_existing = existing.trim_end();
    if trimmed_existing.is_empty() {
        return format!("{addition}\n");
    }

    let norm_addition = addition.trim();
    // Exact full-document or paragraph/section-boundary block match:
    if trimmed_existing.trim() == norm_addition {
        return format!("{trimmed_existing}\n");
    }
    let blocks: Vec<&str> = trimmed_existing.split("\n\n").collect();
    let add_blocks: Vec<&str> = norm_addition.split("\n\n").collect();
    if add_blocks.len() <= blocks.len()
        && blocks.windows(add_blocks.len()).any(|win| {
            win.iter()
                .zip(&add_blocks)
                .all(|(a, b)| a.trim() == b.trim())
        })
    {
        return format!("{trimmed_existing}\n");
    }

    format!("{trimmed_existing}\n\n{norm_addition}\n")
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> MemoryResult<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = PROMO_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("memory.md");
    let tmp = target.with_file_name(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    // Acquire ownership via create_new BEFORE entering cleanup-on-error path (P2).
    let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;

    let write_res: MemoryResult<()> = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    drop(f);

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(MemoryError::Io(err));
    }
    Ok(())
}
