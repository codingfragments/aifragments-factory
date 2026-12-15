use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use factory_domain::{MemoryDoc, MemoryLayer, MemoryProposal, MemoryProposalStatus};

use crate::error::{MemoryError, MemoryResult};
use crate::repo::{MemoryRepository, has_allowed_extension, load_doc_from_file};

static PROMO_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Safely apply an accepted `MemoryProposal` to the Git-backed Layers 0–2 directory
/// and return the updated `MemoryDoc` (with fresh SHA-256) ready for FTS5 re-indexing.
///
/// Security & containment invariants:
/// - Layer 3 (`MemoryLayer::Run`) and `Rejected` proposals are refused.
/// - `target_path` must be a clean relative path strictly inside its declared layer prefix
///   (`global/...`, `projects/<scope_id>/...`, or `repos/<scope_id>/...`).
/// - Rejects `.` / `..` components, leading/trailing whitespace, disallowed extensions,
///   and any symlink along existing ancestors or target file.
/// - Writes atomically via temp file in same directory + `sync_all` + `rename`.
pub fn apply_memory_promotion(
    repo: &MemoryRepository,
    proposal: &MemoryProposal,
) -> MemoryResult<MemoryDoc> {
    if proposal.status == MemoryProposalStatus::Rejected {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "proposal status is rejected".into(),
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

    let abs_target = resolve_safe_promotion_target(
        repo.root(),
        proposal.target_layer,
        &proposal.scope_id,
        &proposal.target_path,
    )?;

    let addition = extract_promotion_addition(&proposal.diff_markdown);
    if addition.trim().is_empty() {
        return Err(MemoryError::InvalidPromotion {
            proposal_id: proposal.id.clone(),
            layer: proposal.target_layer,
            reason: "proposal diff_markdown contains no non-empty content to promote".into(),
        });
    }

    let existing = match fs::read_to_string(&abs_target) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(MemoryError::Io(err)),
    };

    let updated = merge_markdown_addition(&existing, &addition);
    write_file_atomic(&abs_target, updated.as_bytes())?;

    load_doc_from_file(
        repo.root(),
        &abs_target,
        proposal.target_layer,
        &proposal.scope_id,
    )
}

fn resolve_safe_promotion_target(
    canonical_root: &Path,
    layer: MemoryLayer,
    scope_id: &str,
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

    // Validate scope_id & layer prefix match strictly
    if scope_id.is_empty()
        || scope_id != scope_id.trim()
        || scope_id.contains('/')
        || scope_id.contains('\\')
        || scope_id == "."
        || scope_id == ".."
    {
        return Err(MemoryError::UnsafePath {
            path: scope_id.to_string(),
            reason: "invalid scope_id".into(),
        });
    }

    let prefix_ok = match layer {
        MemoryLayer::Global => segments.len() >= 2 && segments[0] == "global",
        MemoryLayer::Project => {
            segments.len() >= 3 && segments[0] == "projects" && segments[1] == scope_id
        }
        MemoryLayer::Repository => {
            segments.len() >= 3 && segments[0] == "repos" && segments[1] == scope_id
        }
        MemoryLayer::Run => false,
    };
    if !prefix_ok {
        return Err(MemoryError::UnsafePath {
            path: target_path.to_string(),
            reason: format!(
                "path does not match required prefix for layer `{layer:?}` and scope `{scope_id}`"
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

    // Walk every existing ancestor using symlink_metadata to reject symlinks anywhere on the path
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

/// Extract clean lines from a unified diff (`+ ...` lines) or raw Markdown snippet.
fn extract_promotion_addition(diff_markdown: &str) -> String {
    let lines: Vec<&str> = diff_markdown.lines().collect();
    let has_diff_plus = lines.iter().any(|l| l.starts_with("+ ") || *l == "+");
    if !has_diff_plus {
        return diff_markdown.trim().to_string();
    }

    let mut out = Vec::new();
    for line in lines {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("+ ") {
            out.push(rest);
        } else if let Some(rest) = line.strip_prefix('+') {
            out.push(rest);
        }
    }
    out.join("\n").trim().to_string()
}

fn merge_markdown_addition(existing: &str, addition: &str) -> String {
    let trimmed_existing = existing.trim_end();
    if trimmed_existing.is_empty() {
        return format!("{addition}\n");
    }
    // Avoid duplicating an identical block if the same proposal is applied twice.
    if trimmed_existing.contains(addition) {
        return format!("{trimmed_existing}\n");
    }
    format!("{trimmed_existing}\n\n{addition}\n")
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

    let write_res: MemoryResult<()> = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();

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
