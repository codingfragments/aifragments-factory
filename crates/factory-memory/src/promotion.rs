use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use factory_domain::{MemoryDoc, MemoryLayer, MemoryProposal, MemoryProposalStatus};

use crate::error::{MemoryError, MemoryResult};
use crate::repo::{
    MAX_MEMORY_FILE_BYTES, MemoryRepository, has_allowed_extension, is_scanner_ignored_filename,
    load_doc_from_file, validate_clean_segment,
};

/// Maximum allowed UTF-8 byte size for manually authored Factory Memory documents (256 KiB,
/// enforced after trailing-newline normalization).
pub const MAX_MANUAL_MEMORY_DOC_BYTES: u64 = 256 * 1024;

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
    if !proposal.target_layer.is_durable() {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "Ephemeral Task memory lives in coordinator SQLite and cannot be promoted to durable Git memory"
                .into(),
        });
    }
    if proposal.target_layer == MemoryLayer::ProjectTemplate && proposal.scope_id != target_slug {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "template scope must match target slug".into(),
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

/// Directly create or atomically overwrite a durable Factory Memory note (`global`, `project`,
/// `repository`, `workflow_type`, or `persona`) under `repo.root()` using the exact same
/// containment, symlink, size, and per-target lock invariants as `apply_memory_promotion`.
pub fn write_memory_doc_direct(
    repo: &MemoryRepository,
    layer: MemoryLayer,
    target_slug: &str,
    scope_owner_id: &str,
    target_path: &str,
    content: &str,
    overwrite: bool,
) -> MemoryResult<MemoryDoc> {
    if !layer.is_durable() {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "Ephemeral Task memory cannot be written as a durable Factory Memory document"
                .into(),
        });
    }
    if layer == MemoryLayer::ProjectTemplate && target_slug != scope_owner_id {
        return Err(MemoryError::UnsafePath {
            path: target_path.into(),
            reason: "template scope must match target slug".into(),
        });
    }
    if layer == MemoryLayer::Global && (target_slug != "global" || scope_owner_id != "global") {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "Global layer documents must use canonical scope_id and target_slug `global`"
                .into(),
        });
    }
    if content.trim().is_empty() {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "memory document content must not be empty".into(),
        });
    }
    if content.contains('\0') {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "memory document content must not contain NUL bytes".into(),
        });
    }
    let normalized_content = if content.ends_with('\n') {
        content.to_string()
    } else {
        format!("{content}\n")
    };
    if normalized_content.len() as u64 > MAX_MANUAL_MEMORY_DOC_BYTES {
        return Err(MemoryError::FileTooLarge {
            path: target_path.to_string(),
            size: normalized_content.len() as u64,
            max: MAX_MANUAL_MEMORY_DOC_BYTES,
        });
    }
    // Reject scanner-reserved hidden/temp filenames (and hidden path segments) before writing so
    // every accepted manual note is guaranteed discoverable on subsequent full rescans (P2).
    for seg in target_path.split(['/', '\\']) {
        if seg.starts_with('.') || is_scanner_ignored_filename(seg) {
            return Err(MemoryError::UnsafePath {
                path: target_path.to_string(),
                reason: format!("hidden or scanner-reserved path segment `{seg}` is not allowed"),
            });
        }
    }

    let abs_target = resolve_safe_promotion_target(repo.root(), layer, target_slug, target_path)?;
    if let Some(parent) = abs_target.parent() {
        fs::create_dir_all(parent)?;
    }
    let _target_lock = acquire_target_lock(&abs_target)?;

    match fs::symlink_metadata(&abs_target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(MemoryError::SymlinkNotAllowed(
                    abs_target.to_string_lossy().into_owned(),
                ));
            }
            if !meta.is_file() {
                return Err(MemoryError::UnsafePath {
                    path: target_path.to_string(),
                    reason: "target path exists and is not a regular file".into(),
                });
            }
            if !overwrite {
                return Err(MemoryError::AlreadyExists {
                    path: target_path.to_string(),
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(MemoryError::Io(err)),
    }

    write_file_atomic(&abs_target, normalized_content.as_bytes())?;
    load_doc_from_file(repo.root(), &abs_target, layer, scope_owner_id)
}

/// Safely delete a durable Factory Memory document under `repo.root()` using strict layer/slug
/// containment, symlink refusal, and per-target OS locking. Returns `Ok(true)` if removed or
/// `Ok(false)` if already absent.
pub fn delete_memory_doc_direct(
    repo: &MemoryRepository,
    layer: MemoryLayer,
    target_slug: &str,
    target_path: &str,
) -> MemoryResult<bool> {
    if !layer.is_durable() {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: "Ephemeral Task memory cannot be deleted from durable Factory Memory".into(),
        });
    }
    let abs_target = resolve_safe_promotion_target(repo.root(), layer, target_slug, target_path)?;
    if abs_target.parent().is_none_or(|p| !p.exists()) {
        return Ok(false);
    }
    let _target_lock = acquire_target_lock(&abs_target)?;
    match fs::symlink_metadata(&abs_target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(MemoryError::SymlinkNotAllowed(
                    abs_target.to_string_lossy().into_owned(),
                ));
            }
            if !meta.is_file() {
                return Err(MemoryError::UnsafePath {
                    path: target_path.to_string(),
                    reason: "target path is not a regular file".into(),
                });
            }
            fs::remove_file(&abs_target)?;
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(MemoryError::Io(err)),
    }
}

pub(crate) struct TargetFileLock {
    file: File,
}

impl Drop for TargetFileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

pub(crate) fn acquire_target_lock(target: &Path) -> MemoryResult<TargetFileLock> {
    let name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("memory");
    let lock_path = target.with_file_name(format!(".{name}.lock"));
    // Validate lock path before opening so a symlinked lock file is never followed (P1).
    match fs::symlink_metadata(&lock_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(MemoryError::SymlinkNotAllowed(
                    lock_path.to_string_lossy().into_owned(),
                ));
            }
            if !meta.is_file() {
                return Err(MemoryError::UnsafePath {
                    path: lock_path.to_string_lossy().into_owned(),
                    reason: "lock path exists and is not a regular file".into(),
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(MemoryError::Io(err)),
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;
    file.lock()?;
    Ok(TargetFileLock { file })
}

pub(crate) fn resolve_safe_promotion_target(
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

    // Support both single-segment slugs (`atlas-commerce`, `api`, `feature-sdlc`, `merge-verifier`)
    // and project-qualified repo slugs (`atlas-commerce/api`) for RFC-004 §8.2!
    let slug_parts: Vec<&str> = target_slug.split('/').collect();
    if slug_parts.is_empty() || slug_parts.len() > 2 {
        return Err(MemoryError::UnsafePath {
            path: target_slug.to_string(),
            reason: "target_slug must have 1 or 2 clean path segments".into(),
        });
    }
    for part in &slug_parts {
        validate_clean_segment(part)?;
    }

    let prefix_ok = match layer {
        MemoryLayer::Global => {
            slug_parts.len() == 1 && segments.len() >= 2 && segments[0] == "global"
        }
        MemoryLayer::Project => {
            slug_parts.len() == 1
                && segments.len() >= 3
                && segments[0] == "projects"
                && segments[1] == slug_parts[0]
        }
        MemoryLayer::ProjectTemplate => {
            slug_parts.len() == 1
                && segments.len() >= 4
                && segments[..3] == ["templates", "projects", target_slug]
        }
        MemoryLayer::Repository => match slug_parts.as_slice() {
            [repo_slug] => {
                segments.len() >= 3 && segments[0] == "repos" && segments[1] == *repo_slug
            }
            [proj_slug, repo_slug] => {
                segments.len() >= 4
                    && segments[0] == "repos"
                    && segments[1] == *proj_slug
                    && segments[2] == *repo_slug
            }
            _ => false,
        },
        MemoryLayer::WorkflowType => {
            slug_parts.len() == 1
                && segments.len() >= 3
                && segments[0] == "workflows"
                && segments[1] == slug_parts[0]
        }
        MemoryLayer::Persona => {
            slug_parts.len() == 1
                && segments.len() >= 3
                && segments[0] == "personas"
                && segments[1] == slug_parts[0]
        }
        MemoryLayer::Task => false,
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

/// Trim leading and trailing blank lines ONLY — never stripping meaningful indentation
/// from the first content line (e.g. `    indented code`).
fn trim_blank_boundary_lines(lines: &[&str]) -> String {
    let start = lines.iter().position(|l| !l.trim().is_empty());
    let end = lines.iter().rposition(|l| !l.trim().is_empty());
    match (start, end) {
        (Some(s), Some(e)) => lines[s..=e].join("\n"),
        _ => String::new(),
    }
}

/// Extract clean added lines from:
/// 1. Standard unified diffs (`---`/`+++` headers skipped only outside hunks; `@@` starts hunk body ->
///    strips exactly one `+`, preserving hunk lines starting with `++` and leading indentation!),
/// 2. Simplified proposal diffs where EVERY non-empty line starts with `+` (or `-`),
/// 3. Raw Markdown (including Markdown containing `+ item` bullet lists & indented blocks) preserved verbatim!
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

    let is_standard_unified = lines.iter().any(|l| l.starts_with("@@ "))
        || (lines.iter().any(|l| l.starts_with("--- "))
            && lines.iter().any(|l| l.starts_with("+++ ")));

    if is_standard_unified {
        let mut out = Vec::new();
        let mut in_hunk = false;
        for &line in &lines {
            if line.starts_with("@@ ") {
                in_hunk = true;
                continue;
            }
            if !in_hunk {
                continue;
            }
            if let Some(rest) = line.strip_prefix('+') {
                out.push(rest);
            }
        }
        return trim_blank_boundary_lines(&out);
    }

    let all_prefixed = non_empty
        .iter()
        .all(|l| l.starts_with("+ ") || *l == "+" || l.starts_with("- ") || *l == "-");
    if all_prefixed {
        let mut out = Vec::new();
        for &line in &lines {
            if let Some(rest) = line.strip_prefix("+ ") {
                out.push(rest);
            } else if line == "+" {
                out.push("");
            }
        }
        return trim_blank_boundary_lines(&out);
    }

    trim_blank_boundary_lines(&lines)
}

/// Append `addition` as a standalone block, deduplicating strictly by exact block equality
/// (preserving meaningful leading indentation on content lines).
fn merge_markdown_addition(existing: &str, addition: &str) -> String {
    let existing_lines: Vec<&str> = existing.lines().collect();
    let trimmed_existing = trim_blank_boundary_lines(&existing_lines);
    if trimmed_existing.is_empty() {
        return format!("{addition}\n");
    }

    let add_lines: Vec<&str> = addition.lines().collect();
    let norm_addition = trim_blank_boundary_lines(&add_lines);
    if trimmed_existing == norm_addition {
        return format!("{trimmed_existing}\n");
    }
    let blocks: Vec<&str> = trimmed_existing.split("\n\n").collect();
    let add_blocks: Vec<&str> = norm_addition.split("\n\n").collect();
    if add_blocks.len() <= blocks.len()
        && blocks
            .windows(add_blocks.len())
            .any(|win| win.iter().zip(&add_blocks).all(|(a, b)| a == b))
    {
        return format!("{trimmed_existing}\n");
    }

    format!("{trimmed_existing}\n\n{norm_addition}\n")
}

pub(crate) fn write_file_atomic(target: &Path, bytes: &[u8]) -> MemoryResult<()> {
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
