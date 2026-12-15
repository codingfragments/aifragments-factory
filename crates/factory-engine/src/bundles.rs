use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use factory_domain::ResolvedPersona;
use factory_harness::PI_BRIDGE_SOURCE;
use factory_memory::sha256_hex;
use factory_transport::NodeTransport;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{EngineError, EngineResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifestEntry {
    pub path: String,
    pub sha256: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundleManifest {
    pub bundle_hash: String,
    pub persona_id: String,
    pub files: Vec<BundleManifestEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedBundle {
    pub bundle_hash: String,
    pub remote_dir: PathBuf,
    pub cache_hit: bool,
    pub manifest: BundleManifest,
}

/// Builds immutable, content-addressed Execution Bundles containing zero secrets
/// and pushes them to a worker node via `NodeTransport` with O(1) hash cache reuse (RFC-001 §5).
pub struct BundleBuilder {
    remote_work_root: PathBuf,
    local_registry_root: Option<PathBuf>,
}

impl BundleBuilder {
    pub fn new(remote_work_root: PathBuf, local_registry_root: Option<PathBuf>) -> Self {
        Self {
            remote_work_root,
            local_registry_root,
        }
    }

    /// Deterministically assemble and publish an immutable Execution Bundle for a stage run.
    ///
    /// - Computes `bundle_hash` over all sorted file paths + contents BEFORE writing `manifest.json`.
    /// - Always includes the canonical `extensions/factory-bridge.ts` inside the hashed bundle
    ///   so `PiHarnessAdapter` never mutates a published bundle (RFC-001 / P2-15).
    /// - Skips `transport.push_path` when `<remote_work_root>/bundles/<hash-16>/manifest.json`
    ///   already exists with matching `bundle_hash` (O(1) cache hit).
    pub async fn build_and_publish(
        &self,
        transport: &dyn NodeTransport,
        persona: &ResolvedPersona,
        memory_slice_markdown: &str,
        stage_id: &str,
        stage_prompt: &str,
    ) -> EngineResult<PublishedBundle> {
        crate::worktrees::validate_safe_slug("stage_id", stage_id)?;

        let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        files.insert(
            "persona.md".into(),
            persona.system_instructions.as_bytes().to_vec(),
        );
        files.insert(
            "memory-slice.md".into(),
            memory_slice_markdown.as_bytes().to_vec(),
        );
        files.insert(
            format!("prompts/{stage_id}.md"),
            stage_prompt.as_bytes().to_vec(),
        );
        files.insert(
            "extensions/factory-bridge.ts".into(),
            PI_BRIDGE_SOURCE.as_bytes().to_vec(),
        );

        // Attach any additional central extensions & skills from the optional central registry
        if let Some(ref reg_root) = self.local_registry_root {
            for ext in &persona.extensions {
                if ext == "factory-bridge.ts" {
                    continue;
                }
                collect_registry_resource(reg_root, "extensions", ext, &mut files)?;
            }
            for skill in &persona.skills {
                collect_registry_resource(reg_root, "skills", skill, &mut files)?;
            }
        }

        // Compute deterministic content-addressed SHA-256 across sorted entries
        let mut manifest_entries = Vec::with_capacity(files.len());
        let mut hash_input = Vec::new();
        for (rel, bytes) in &files {
            let file_sha = sha256_hex(bytes);
            manifest_entries.push(BundleManifestEntry {
                path: rel.clone(),
                sha256: file_sha.clone(),
                bytes: bytes.len(),
            });
            hash_input.extend_from_slice(rel.as_bytes());
            hash_input.push(0);
            hash_input.extend_from_slice(file_sha.as_bytes());
            hash_input.push(b'\n');
        }
        let bundle_hash = sha256_hex(&hash_input);
        let manifest = BundleManifest {
            bundle_hash: bundle_hash.clone(),
            persona_id: persona.id.clone(),
            files: manifest_entries,
        };

        let remote_dir = self
            .remote_work_root
            .join("bundles")
            .join(&bundle_hash[..16]);
        let remote_manifest = remote_dir.join("manifest.json");

        // O(1) cache hit check: verify existing manifest matches our exact bundle_hash
        if transport.path_exists(&remote_manifest).await?
            && let Ok((_, bytes)) = transport.read_from_offset(&remote_manifest, 0).await
            && let Ok(existing) = serde_json::from_slice::<BundleManifest>(&bytes)
            && existing.bundle_hash == bundle_hash
        {
            return Ok(PublishedBundle {
                bundle_hash,
                remote_dir,
                cache_hit: true,
                manifest,
            });
        }

        // Stage into a unique local temp dir (cleaned automatically on drop) then push atomically
        let staging = TempStagingDir::new("bundle")?;
        for (rel, bytes) in &files {
            let dest = staging.path.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&dest, bytes)?;
        }
        fs::write(
            staging.path.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest)?,
        )?;

        transport.push_path(&staging.path, &remote_dir).await?;

        Ok(PublishedBundle {
            bundle_hash,
            remote_dir,
            cache_hit: false,
            manifest,
        })
    }
}

struct TempStagingDir {
    path: PathBuf,
}

impl TempStagingDir {
    fn new(tag: &str) -> EngineResult<Self> {
        let id = Uuid::new_v4().simple();
        let path =
            std::env::temp_dir().join(format!("factory-staging-{tag}-{}-{id}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for TempStagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn collect_registry_resource(
    reg_root: &Path,
    subdir: &str,
    rel_name: &str,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> EngineResult<()> {
    if rel_name.is_empty()
        || rel_name != rel_name.trim()
        || rel_name.starts_with('/')
        || rel_name.starts_with('\\')
        || rel_name
            .split(['/', '\\'])
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(EngineError::InvalidBundleResource {
            path: rel_name.to_string(),
            reason: "must be a safe relative resource path without `..`".into(),
        });
    }

    let base_dir = reg_root.join(subdir);
    let source = base_dir.join(rel_name);
    let meta = match fs::symlink_metadata(&source) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(EngineError::Io(err)),
    };
    if meta.file_type().is_symlink() {
        return Err(EngineError::InvalidBundleResource {
            path: source.to_string_lossy().into_owned(),
            reason: "symlinks are not permitted in Execution Bundles".into(),
        });
    }

    if meta.is_file() {
        let key = format!("{subdir}/{}", rel_name.replace('\\', "/"));
        out.insert(key, fs::read(&source)?);
    } else if meta.is_dir() {
        collect_dir_no_symlinks(&base_dir, &source, subdir, out)?;
    }
    Ok(())
}

fn collect_dir_no_symlinks(
    base_dir: &Path,
    cur: &Path,
    subdir: &str,
    out: &mut BTreeMap<String, Vec<u8>>,
) -> EngineResult<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(cur)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    entries.sort();

    for path in entries {
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(EngineError::InvalidBundleResource {
                path: path.to_string_lossy().into_owned(),
                reason: "symlinks are not permitted in Execution Bundles".into(),
            });
        }
        if meta.is_dir() {
            collect_dir_no_symlinks(base_dir, &path, subdir, out)?;
        } else if meta.is_file() {
            let rel =
                path.strip_prefix(base_dir)
                    .map_err(|_| EngineError::InvalidBundleResource {
                        path: path.to_string_lossy().into_owned(),
                        reason: "escaped registry base dir".into(),
                    })?;
            let rel_s = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(format!("{subdir}/{rel_s}"), fs::read(&path)?);
        }
    }
    Ok(())
}
