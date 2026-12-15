use std::fs;
use std::path::{Path, PathBuf};

use factory_domain::{MemoryDoc, MemoryLayer};
use sha2::{Digest, Sha256};

use crate::error::{MemoryError, MemoryResult};

/// Maximum single memory file size indexed (512 KiB) to guard against accidental binary/log dumps.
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

    /// Scan all Git-backed Memory Layers 0–2 cleanly (skipping symlinks/non-doc files,
    /// computing real 64-hex SHA-256 digests).
    pub fn scan_all(&self) -> MemoryResult<Vec<MemoryDoc>> {
        let mut docs = Vec::new();

        // Layer 0: global/
        let global_dir = self.root.join("global");
        if let Some(dir) = existing_real_dir(&global_dir)? {
            self.collect_dir(&dir, MemoryLayer::Global, "global", &mut docs)?;
        }

        // Layer 1: projects/<project-slug>/
        let projects_dir = self.root.join("projects");
        if let Some(dir) = existing_real_dir(&projects_dir)? {
            for (scope, sub) in list_real_subdirs(&dir)? {
                self.collect_dir(&sub, MemoryLayer::Project, &scope, &mut docs)?;
            }
        }

        // Layer 2: repos/<repo-slug>/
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
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                return Err(MemoryError::SymlinkNotAllowed(
                    path.to_string_lossy().into_owned(),
                ));
            }
            if meta.is_dir() {
                self.collect_dir(&path, layer, scope_id, out)?;
                continue;
            }
            if !meta.is_file() || !has_allowed_extension(&path) {
                continue;
            }
            if meta.len() > MAX_MEMORY_FILE_BYTES {
                return Err(MemoryError::FileTooLarge {
                    path: path.to_string_lossy().into_owned(),
                    size: meta.len(),
                    max: MAX_MEMORY_FILE_BYTES,
                });
            }

            let doc = load_doc_from_file(&self.root, &path, layer, scope_id)?;
            out.push(doc);
        }
        Ok(())
    }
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
        if meta.is_dir()
            && let Some(name) = entry.file_name().to_str()
        {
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
    let body = fs::read_to_string(abs_file)?;
    let canonical_file = fs::canonicalize(abs_file)?;
    let rel = canonical_file
        .strip_prefix(canonical_root)
        .map_err(|_| MemoryError::UnsafePath {
            path: abs_file.to_string_lossy().into_owned(),
            reason: "file resolved outside memory root".into(),
        })?;
    let rel_path = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");

    let content_sha256 = sha256_hex(body.as_bytes());
    let title = extract_title(&body, &rel_path);
    let updated_at_ms = fs::metadata(abs_file)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());

    let id = format!(
        "mem-{}",
        &sha256_hex(format!("{layer:?}:{scope_id}:{rel_path}").as_bytes())[..16]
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
