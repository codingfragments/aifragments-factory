use std::fs;
use std::path::{Path, PathBuf};

use factory_domain::{MemoryDoc, MemoryLayer};
use sha2::{Digest, Sha256};

use crate::error::{MemoryError, MemoryResult};

/// Maximum single memory file size indexed or promoted (512 KiB).
pub const MAX_MEMORY_FILE_BYTES: u64 = 512 * 1024;

const ALLOWED_EXTENSIONS: &[&str] = &["md", "markdown", "yaml", "yml"];

/// Read/write accessor over the Git-backed 4-layer memory root (Layers 0–2 on disk).
///
/// Expected layout (RFC-003):
/// ```text
/// <memory_root>/
///   global/*.md
///   projects/<project-slug>/{topology.yaml, contracts.md, adrs/*.md}
///   repos/<repo-slug>/*.md
/// ```
#[derive(Debug, Clone)]
pub struct MemoryRepository {
    root: PathBuf,
}

impl MemoryRepository {
    /// Open (creating if absent) a verified, non-symlink memory root directory.
    pub fn open(root: impl AsRef<Path>) -> MemoryResult<Self> {
        let root_ref = root.as_ref();
        if fs::symlink_metadata(root_ref).is_err() {
            fs::create_dir_all(root_ref)?;
        }
        let meta = fs::symlink_metadata(root_ref)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(MemoryError::InvalidMemoryRoot(
                root_ref.to_string_lossy().into_owned(),
            ));
        }
        let canonical = fs::canonicalize(root_ref)?;
        Ok(Self { root: canonical })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Read a validated, non-symlink regular file under `self.root`, enforcing ancestor
    /// symlink checks, UTF-8 path components, and `MAX_MEMORY_FILE_BYTES`.
    /// Returns `Ok(None)` if the target (or any parent directory) does not exist.
    pub(crate) fn read_validated_rel_file(
        &self,
        rel_segments: &[&str],
    ) -> MemoryResult<Option<String>> {
        let mut current = self.root.clone();
        for (idx, &seg) in rel_segments.iter().enumerate() {
            validate_clean_segment(seg)?;
            current.push(seg);
            match fs::symlink_metadata(&current) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(MemoryError::SymlinkNotAllowed(
                            current.to_string_lossy().into_owned(),
                        ));
                    }
                    let is_last = idx == rel_segments.len() - 1;
                    if !is_last {
                        if !meta.is_dir() {
                            return Err(MemoryError::UnsafePath {
                                path: rel_segments.join("/"),
                                reason: "ancestor component is not a directory".into(),
                            });
                        }
                    } else {
                        if !meta.is_file() {
                            return Err(MemoryError::UnsafePath {
                                path: rel_segments.join("/"),
                                reason: "target is not a regular file".into(),
                            });
                        }
                        if meta.len() > MAX_MEMORY_FILE_BYTES {
                            return Err(MemoryError::FileTooLarge {
                                path: current.to_string_lossy().into_owned(),
                                size: meta.len(),
                                max: MAX_MEMORY_FILE_BYTES,
                            });
                        }
                        let canonical = fs::canonicalize(&current)?;
                        if !canonical.starts_with(&self.root) {
                            return Err(MemoryError::UnsafePath {
                                path: rel_segments.join("/"),
                                reason: "file resolved outside memory root".into(),
                            });
                        }
                        return Ok(Some(fs::read_to_string(&canonical)?));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(MemoryError::Io(err)),
            }
        }
        Ok(None)
    }

    /// Scan all Git-backed Memory Layers 0–2 cleanly (rejecting symlinks, non-UTF-8 paths,
    /// and files exceeding `MAX_MEMORY_FILE_BYTES`; computing real 64-hex SHA-256 digests).
    ///
    /// Note: scanned documents record their directory slug in `scope_id` (`"global"`,
    /// `<project-slug>`, or `<repo-slug>`). Callers indexing against database entity IDs
    /// may resolve either by `scope_id` or by path prefix via `compile_memory_slice`.
    pub fn scan_all(&self) -> MemoryResult<Vec<MemoryDoc>> {
        let mut docs = Vec::new();

        let global_dir = self.root.join("global");
        if let Some(dir) = existing_real_dir(&global_dir)? {
            self.collect_dir(&dir, MemoryLayer::Global, "global", &mut docs)?;
        }

        let projects_dir = self.root.join("projects");
        if let Some(dir) = existing_real_dir(&projects_dir)? {
            for (scope, sub) in list_real_subdirs(&dir)? {
                self.collect_dir(&sub, MemoryLayer::Project, &scope, &mut docs)?;
            }
        }

        let repos_dir = self.root.join("repos");
        if let Some(dir) = existing_real_dir(&repos_dir)? {
            for (scope, sub) in list_real_subdirs(&dir)? {
                self.collect_dir(&sub, MemoryLayer::Repository, &scope, &mut docs)?;
            }
        }

        docs.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        Ok(docs)
    }

    fn collect_dir(
        &self,
        dir: &Path,
        layer: MemoryLayer,
        scope_id: &str,
        out: &mut Vec<MemoryDoc>,
    ) -> MemoryResult<()> {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|e| e.path())
            .collect();
        entries.sort();

        for path in entries {
            // Reject non-UTF-8 filenames strictly instead of lossy conversion (P2).
            let Some(name_str) = path.file_name().and_then(|s| s.to_str()) else {
                return Err(MemoryError::UnsafePath {
                    path: path.to_string_lossy().into_owned(),
                    reason: "non-UTF-8 filename is not supported in memory repository".into(),
                });
            };
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                return Err(MemoryError::SymlinkNotAllowed(
                    path.to_string_lossy().into_owned(),
                ));
            }
            // Only skip regular internal promotion lock/temp dotfiles AFTER symlink rejection (P1).
            if meta.is_file()
                && name_str.starts_with('.')
                && (name_str.ends_with(".lock") || name_str.contains(".tmp."))
            {
                continue;
            }
            if meta.is_dir() {
                self.collect_dir(&path, layer, scope_id, out)?;
                continue;
            }
            if !meta.is_file() || !has_allowed_extension(&path) {
                continue;
            }

            let doc = load_doc_from_file(&self.root, &path, layer, scope_id)?;
            out.push(doc);
        }
        Ok(())
    }
}

pub(crate) fn validate_clean_segment(seg: &str) -> MemoryResult<()> {
    if seg.is_empty()
        || seg != seg.trim()
        || seg == "."
        || seg == ".."
        || seg.contains('/')
        || seg.contains('\\')
    {
        return Err(MemoryError::UnsafePath {
            path: seg.to_string(),
            reason: "invalid path segment".into(),
        });
    }
    Ok(())
}

pub(crate) fn existing_real_dir(path: &Path) -> MemoryResult<Option<PathBuf>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(MemoryError::SymlinkNotAllowed(
                    path.to_string_lossy().into_owned(),
                ));
            }
            if meta.is_dir() {
                Ok(Some(path.to_path_buf()))
            } else {
                Ok(None)
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(MemoryError::Io(err)),
    }
}

fn list_real_subdirs(parent: &Path) -> MemoryResult<Vec<(String, PathBuf)>> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(MemoryError::SymlinkNotAllowed(
                path.to_string_lossy().into_owned(),
            ));
        }
        if meta.is_dir() {
            let os_name = entry.file_name();
            let Some(name) = os_name.to_str() else {
                return Err(MemoryError::UnsafePath {
                    path: path.to_string_lossy().into_owned(),
                    reason: "non-UTF-8 scope directory name is not supported".into(),
                });
            };
            dirs.push((name.to_string(), path));
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(dirs)
}

pub(crate) fn has_allowed_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| ALLOWED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub(crate) fn load_doc_from_file(
    canonical_root: &Path,
    abs_file: &Path,
    layer: MemoryLayer,
    scope_id: &str,
) -> MemoryResult<MemoryDoc> {
    let meta = fs::symlink_metadata(abs_file)?;
    if meta.file_type().is_symlink() {
        return Err(MemoryError::SymlinkNotAllowed(
            abs_file.to_string_lossy().into_owned(),
        ));
    }
    if meta.len() > MAX_MEMORY_FILE_BYTES {
        return Err(MemoryError::FileTooLarge {
            path: abs_file.to_string_lossy().into_owned(),
            size: meta.len(),
            max: MAX_MEMORY_FILE_BYTES,
        });
    }

    let body = fs::read_to_string(abs_file)?;
    let canonical_file = fs::canonicalize(abs_file)?;
    let rel = canonical_file
        .strip_prefix(canonical_root)
        .map_err(|_| MemoryError::UnsafePath {
            path: abs_file.to_string_lossy().into_owned(),
            reason: "file resolved outside memory root".into(),
        })?;

    let mut rel_parts = Vec::new();
    for comp in rel.components() {
        let Some(s) = comp.as_os_str().to_str() else {
            return Err(MemoryError::UnsafePath {
                path: abs_file.to_string_lossy().into_owned(),
                reason: "non-UTF-8 path component in memory repository".into(),
            });
        };
        rel_parts.push(s);
    }
    let rel_path = rel_parts.join("/");

    let content_sha256 = sha256_hex(body.as_bytes());
    let title = extract_title(&body, &rel_path);
    let updated_at_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());

    // Canonical doc ID derived purely from `(layer, rel_path)` so scanned and promoted docs
    // always produce the exact same ID regardless of DB entity ID vs directory slug.
    let id = format!(
        "mem-{}",
        &sha256_hex(format!("{layer:?}:{rel_path}").as_bytes())[..16]
    );

    Ok(MemoryDoc {
        id,
        layer,
        scope_id: scope_id.to_string(),
        rel_path,
        title,
        body,
        content_sha256,
        updated_at_ms,
    })
}

fn extract_title(body: &str, rel_path: &str) -> String {
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("# ") {
            let h = heading.trim();
            if !h.is_empty() {
                return h.to_string();
            }
        }
    }
    Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path)
        .to_string()
}
