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
/// and publishes them strictly create-only via `NodeTransport::push_dir_create_only` (RFC-001 §5).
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
    /// - Strictly requires every declared Persona skill & extra extension to exist in
    ///   `local_registry_root` with full ancestor symlink rejection (P1 #6).
    /// - Publishes strictly create-only (`push_dir_create_only`); if destination already exists
    ///   (before or after a concurrent publisher), verifies `manifest.json` `bundle_hash` matches
    ///   and returns `BundleIntegrityConflict` on mismatch — NEVER mutating an existing bundle (P1 #5).
    pub async fn build_and_publish(
        &self,
        transport: &dyn NodeTransport,
        persona: &ResolvedPersona,
        memory_slice_markdown: &str,
        stage_id: &str,
        stage_prompt: &str,
    ) -> EngineResult<PublishedBundle> {
        self.build_and_publish_with_provenance(
            transport,
            persona,
            memory_slice_markdown,
            None,
            stage_id,
            stage_prompt,
        )
        .await
    }

    pub async fn build_and_publish_with_provenance(
        &self,
        transport: &dyn NodeTransport,
        persona: &ResolvedPersona,
        memory_slice_markdown: &str,
        memory_provenance_json: Option<&str>,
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
        if let Some(prov) = memory_provenance_json {
            files.insert("memory-provenance.json".into(), prov.as_bytes().to_vec());
        }
        files.insert(
            format!("prompts/{stage_id}.md"),
            stage_prompt.as_bytes().to_vec(),
        );
        files.insert(
            "extensions/factory-bridge.ts".into(),
            PI_BRIDGE_SOURCE.as_bytes().to_vec(),
        );

        let extra_extensions: Vec<&String> = persona
            .extensions
            .iter()
            .filter(|e| e.as_str() != "factory-bridge.ts")
            .collect();
        let needs_registry = !extra_extensions.is_empty() || !persona.skills.is_empty();

        if needs_registry {
            let Some(ref reg_root) = self.local_registry_root else {
                return Err(EngineError::InvalidBundleResource {
                    path: format!("persona:{}", persona.id),
                    reason: format!(
                        "persona declares skills ({:?}) or extra extensions ({:?}) but no central registry root is configured",
                        persona.skills, extra_extensions
                    ),
                });
            };
            for ext in extra_extensions {
                collect_registry_resource(reg_root, "extensions", ext, &mut files)?;
            }
            for skill in &persona.skills {
                collect_registry_resource(reg_root, "skills", skill, &mut files)?;
            }
        }

        // Compute deterministic content-addressed SHA-256 across persona_id + sorted entries
        let mut manifest_entries = Vec::with_capacity(files.len());
        let mut hash_input = Vec::new();
        hash_input.extend_from_slice(persona.id.as_bytes());
        hash_input.push(b'\n');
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

        // If destination already exists, verify manifest AND actual file digests (never overwrite!)
        if transport.path_exists(&remote_dir).await? {
            verify_existing_bundle(transport, &remote_dir, &manifest).await?;
            return Ok(PublishedBundle {
                bundle_hash,
                remote_dir,
                cache_hit: true,
                manifest,
            });
        }

        // Stage into a unique local temp dir (cleaned on drop) and publish strictly create-only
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

        let newly_published = transport
            .push_dir_create_only(&staging.path, &remote_dir)
            .await?;
        if !newly_published {
            // Concurrent publisher won the race — verify its manifest AND file digests!
            verify_existing_bundle(transport, &remote_dir, &manifest).await?;
            return Ok(PublishedBundle {
                bundle_hash,
                remote_dir,
                cache_hit: true,
                manifest,
            });
        }

        Ok(PublishedBundle {
            bundle_hash,
            remote_dir,
            cache_hit: false,
            manifest,
        })
    }
}

/// Verify BOTH `manifest.json` equality AND actual on-node file presence, length, and SHA-256
/// for every declared bundle entry before treating an existing bundle as a cache hit (P1 #4).
async fn verify_existing_bundle(
    transport: &dyn NodeTransport,
    remote_dir: &Path,
    expected: &BundleManifest,
) -> EngineResult<()> {
    let manifest_path = remote_dir.join("manifest.json");
    let (_, bytes) = transport
        .read_from_offset(&manifest_path, 0)
        .await
        .map_err(|e| EngineError::BundleIntegrityConflict {
            path: remote_dir.to_string_lossy().into_owned(),
            reason: format!("failed to read existing manifest.json: {e}"),
        })?;
    if bytes.is_empty() {
        return Err(EngineError::BundleIntegrityConflict {
            path: remote_dir.to_string_lossy().into_owned(),
            reason: "existing bundle directory lacks manifest.json".into(),
        });
    }
    let existing: BundleManifest =
        serde_json::from_slice(&bytes).map_err(|e| EngineError::BundleIntegrityConflict {
            path: remote_dir.to_string_lossy().into_owned(),
            reason: format!("existing bundle manifest.json is malformed: {e}"),
        })?;
    if &existing != expected {
        return Err(EngineError::BundleIntegrityConflict {
            path: remote_dir.to_string_lossy().into_owned(),
            reason: format!(
                "existing manifest (hash `{}`) does not match expected (hash `{}`)",
                existing.bundle_hash, expected.bundle_hash
            ),
        });
    }

    for entry in &expected.files {
        let file_path = remote_dir.join(&entry.path);
        if !transport.path_exists(&file_path).await.unwrap_or(false) {
            return Err(EngineError::BundleIntegrityConflict {
                path: file_path.to_string_lossy().into_owned(),
                reason: "published bundle file is missing".into(),
            });
        }
        let (_, content) = transport
            .read_from_offset(&file_path, 0)
            .await
            .map_err(|e| EngineError::BundleIntegrityConflict {
                path: file_path.to_string_lossy().into_owned(),
                reason: format!("failed to read published bundle file: {e}"),
            })?;
        let actual_sha = sha256_hex(&content);
        if content.len() != entry.bytes || actual_sha != entry.sha256 {
            return Err(EngineError::BundleIntegrityConflict {
                path: file_path.to_string_lossy().into_owned(),
                reason: format!(
                    "published file digest mismatch (expected {}, got {actual_sha})",
                    entry.sha256
                ),
            });
        }
    }
    Ok(())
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

/// Strictly resolve a central registry skill or extension, verifying:
/// - Safe relative path (no `.`, `..`, leading/trailing whitespace, or leading `/`)
/// - Non-symlink `reg_root`, `<subdir>`, and EVERY intermediate ancestor component
/// - Target actually exists and is a regular file or directory (P1 #6)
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
    {
        return Err(EngineError::InvalidBundleResource {
            path: rel_name.to_string(),
            reason: "must be a clean relative resource path".into(),
        });
    }
    let segments: Vec<&str> = rel_name.split(['/', '\\']).collect();
    if segments
        .iter()
        .any(|seg| seg.is_empty() || *seg == "." || *seg == "..")
    {
        return Err(EngineError::InvalidBundleResource {
            path: rel_name.to_string(),
            reason: "must not contain `.`, `..`, or empty segments".into(),
        });
    }

    // Validate reg_root and subdir themselves are real non-symlink directories
    for ancestor in [reg_root.to_path_buf(), reg_root.join(subdir)] {
        let meta =
            fs::symlink_metadata(&ancestor).map_err(|_| EngineError::InvalidBundleResource {
                path: ancestor.to_string_lossy().into_owned(),
                reason: "registry directory does not exist".into(),
            })?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(EngineError::InvalidBundleResource {
                path: ancestor.to_string_lossy().into_owned(),
                reason: "registry directory must be a real directory (not a symlink)".into(),
            });
        }
    }

    let base_dir = fs::canonicalize(reg_root.join(subdir))?;
    let mut cur = base_dir.clone();
    for (idx, seg) in segments.iter().enumerate() {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur).map_err(|_| EngineError::InvalidBundleResource {
            path: format!("{subdir}/{rel_name}"),
            reason: "declared resource not found in central registry".into(),
        })?;
        if meta.file_type().is_symlink() {
            return Err(EngineError::InvalidBundleResource {
                path: cur.to_string_lossy().into_owned(),
                reason: "symlinks are not permitted in Execution Bundles".into(),
            });
        }
        let is_last = idx == segments.len() - 1;
        if !is_last && !meta.is_dir() {
            return Err(EngineError::InvalidBundleResource {
                path: cur.to_string_lossy().into_owned(),
                reason: "ancestor component is not a directory".into(),
            });
        }
    }

    let canonical_target = fs::canonicalize(&cur)?;
    if !canonical_target.starts_with(&base_dir) {
        return Err(EngineError::InvalidBundleResource {
            path: format!("{subdir}/{rel_name}"),
            reason: "resolved resource escapes registry directory".into(),
        });
    }

    let target_meta = fs::symlink_metadata(&canonical_target)?;
    if target_meta.is_file() {
        let key = format!("{subdir}/{}", segments.join("/"));
        out.insert(key, fs::read(&canonical_target)?);
    } else if target_meta.is_dir() {
        collect_dir_no_symlinks(&base_dir, &canonical_target, subdir, out)?;
    } else {
        return Err(EngineError::InvalidBundleResource {
            path: format!("{subdir}/{rel_name}"),
            reason: "non-regular filesystem entry is not permitted in bundles".into(),
        });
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
        } else {
            return Err(EngineError::InvalidBundleResource {
                path: path.to_string_lossy().into_owned(),
                reason: "non-regular entry is not permitted in Execution Bundles".into(),
            });
        }
    }
    Ok(())
}
