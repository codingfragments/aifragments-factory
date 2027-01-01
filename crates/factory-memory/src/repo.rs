use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use factory_domain::{MemoryDoc, MemoryLayer, MemorySourceKind};
use sha2::{Digest, Sha256};

use crate::error::{MemoryError, MemoryResult};

/// Maximum single memory file size indexed or promoted (512 KiB).
pub const MAX_MEMORY_FILE_BYTES: u64 = 512 * 1024;

/// Non-destructive tombstone written inside a Factory memory scope directory (`projects/<slug>/` or
/// `repos/<slug>/`) when a Project is deleted so historical Markdown stays on disk while strict
/// ownership scanning cleanly skips retired namespaces (Track 1A P1 #3).
pub const RETIRED_MEMORY_SCOPE_MARKER: &str = ".factory-retired";

fn is_retired_memory_scope_dir(dir: &Path) -> bool {
    let marker = dir.join(RETIRED_MEMORY_SCOPE_MARKER);
    std::fs::symlink_metadata(&marker)
        .map(|m| !m.file_type().is_symlink() && m.is_file())
        .unwrap_or(false)
}

fn is_retired_project_qualified_repo_dir(dir: &Path) -> bool {
    #[derive(serde::Deserialize)]
    struct RetiredMarker {
        #[serde(default)]
        scope_kind: Option<String>,
    }
    let marker = dir.join(RETIRED_MEMORY_SCOPE_MARKER);
    let Ok(meta) = std::fs::symlink_metadata(&marker) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 8192 {
        return false;
    }
    let Ok(raw) = std::fs::read_to_string(&marker) else {
        return false;
    };
    serde_yaml::from_str::<RetiredMarker>(&raw)
        .ok()
        .and_then(|m| m.scope_kind)
        .is_some_and(|k| k == "project_qualified")
}

const ALLOWED_EXTENSIONS: &[&str] = &["md", "markdown", "yaml", "yml"];

/// Stable entity-ownership hint used during Factory Memory scans so `scope_owner_id`
/// prevents cross-project `repos/<slug>/` collisions (RFC-004 §8.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoOwnerHint {
    pub project_id: String,
    pub project_slug: String,
    pub repo_id: String,
    pub repo_slug: String,
}

/// Canonical collision-free `MemoryDoc.id` derived strictly from
/// `(source_kind, scope_owner_id, layer, normalized_rel_path)` (RFC-004 §8.2).
pub fn canonical_memory_doc_id(
    source_kind: MemorySourceKind,
    canonical_root: &Path,
    scope_owner_id: &str,
    layer: MemoryLayer,
    rel_path: &str,
) -> String {
    let norm_rel = rel_path.replace('\\', "/");
    let seed = match source_kind {
        MemorySourceKind::FactoryRepo => format!(
            "factory_repo:{}:{scope_owner_id}:{layer:?}:{norm_rel}",
            canonical_root.to_string_lossy()
        ),
        MemorySourceKind::InRepo => {
            format!("in_repo:{scope_owner_id}:{layer:?}:{norm_rel}")
        }
        MemorySourceKind::CoordinatorTask => {
            format!("coordinator_task:{scope_owner_id}:{layer:?}:{norm_rel}")
        }
    };
    format!("mem-{}", &sha256_hex(seed.as_bytes())[..16])
}

/// Symlink-safe scanner for optional target-repository `in_repo_memory_paths`
/// (e.g. `AGENTS.md`, `docs/adr/`, `.factory/memory/`) producing collision-free `InRepo` docs
/// scoped strictly to `repository_id` (RFC-004 §8.2).
pub fn scan_in_repo_memory_paths(
    repo_root: &Path,
    repository_id: &str,
    rel_paths: &[String],
) -> MemoryResult<Vec<MemoryDoc>> {
    if rel_paths.is_empty() {
        return Ok(Vec::new());
    }
    let root_meta = fs::symlink_metadata(repo_root)?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(MemoryError::InvalidMemoryRoot(
            repo_root.to_string_lossy().into_owned(),
        ));
    }
    let canonical_root = fs::canonicalize(repo_root)?;
    let mut docs_by_id: BTreeMap<String, MemoryDoc> = BTreeMap::new();

    for raw_rel in rel_paths {
        let trimmed = raw_rel.trim().trim_end_matches('/');
        if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('\\') {
            return Err(MemoryError::UnsafePath {
                path: raw_rel.clone(),
                reason: "in_repo_memory_paths must be non-empty repo-relative paths".into(),
            });
        }
        let segments: Vec<&str> = trimmed.split(['/', '\\']).collect();
        let mut cur = canonical_root.clone();
        let mut exists = true;
        for seg in &segments {
            validate_clean_segment(seg)?;
            cur.push(seg);
            match fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() {
                        return Err(MemoryError::SymlinkNotAllowed(
                            cur.to_string_lossy().into_owned(),
                        ));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    exists = false;
                    break;
                }
                Err(err) => return Err(MemoryError::Io(err)),
            }
        }
        if !exists {
            continue;
        }
        let canonical_target = fs::canonicalize(&cur)?;
        if !canonical_target.starts_with(&canonical_root) {
            return Err(MemoryError::UnsafePath {
                path: raw_rel.clone(),
                reason: "in-repo memory path resolved outside repository root".into(),
            });
        }
        let meta = fs::symlink_metadata(&canonical_target)?;
        if meta.is_file() {
            if has_allowed_extension(&canonical_target) {
                let doc = load_doc_from_file_scoped(
                    &canonical_root,
                    &canonical_target,
                    MemoryLayer::Repository,
                    MemorySourceKind::InRepo,
                    repository_id,
                    repository_id,
                )?;
                docs_by_id.insert(doc.id.clone(), doc);
            }
        } else if meta.is_dir() {
            let mut found = Vec::new();
            collect_dir_scoped(
                &canonical_root,
                &canonical_target,
                MemoryLayer::Repository,
                MemorySourceKind::InRepo,
                repository_id,
                repository_id,
                &mut found,
            )?;
            for doc in found {
                docs_by_id.insert(doc.id.clone(), doc);
            }
        }
    }

    let mut out: Vec<MemoryDoc> = docs_by_id.into_values().collect();
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

/// Index optional `in_repo_memory_paths` strictly from the repository's configured `default_branch`
/// Git tree (NEVER reading unmerged edits from an active feature-branch checkout — RFC-004 §8.2 & P1 #12).
/// Rejects Git symlink entries (mode `120000`) and enforces `MAX_MEMORY_FILE_BYTES`.
pub fn scan_in_repo_memory_paths_at_default_branch(
    repo_root: &Path,
    repository_id: &str,
    default_branch: &str,
    rel_paths: &[String],
) -> MemoryResult<Vec<MemoryDoc>> {
    scan_in_repo_memory_paths_at_default_branch_impl(
        repo_root,
        repository_id,
        default_branch,
        rel_paths,
        false,
    )
}

/// Strict variant of [`scan_in_repo_memory_paths_at_default_branch`] used by daemon preflight and
/// full memory reconciliation: requires `repo_root` to be a valid Git checkout with a resolvable
/// `refs/heads/<default_branch>` or `refs/remotes/origin/<default_branch>` ref so a missing Git ref
/// or non-Git directory never silently erases previously indexed repository memory docs.
/// A valid Git tree containing no matching files at `rel_paths` still returns `Ok(Vec::new())`.
pub fn scan_in_repo_memory_paths_at_default_branch_strict(
    repo_root: &Path,
    repository_id: &str,
    default_branch: &str,
    rel_paths: &[String],
) -> MemoryResult<Vec<MemoryDoc>> {
    scan_in_repo_memory_paths_at_default_branch_impl(
        repo_root,
        repository_id,
        default_branch,
        rel_paths,
        true,
    )
}

fn scan_in_repo_memory_paths_at_default_branch_impl(
    repo_root: &Path,
    repository_id: &str,
    default_branch: &str,
    rel_paths: &[String],
    require_resolvable_ref: bool,
) -> MemoryResult<Vec<MemoryDoc>> {
    if rel_paths.is_empty() {
        return Ok(Vec::new());
    }
    let root_meta = fs::symlink_metadata(repo_root)?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(MemoryError::InvalidMemoryRoot(
            repo_root.to_string_lossy().into_owned(),
        ));
    }
    let canonical_root = fs::canonicalize(repo_root)?;

    if require_resolvable_ref && !is_exact_git_repo_root(&canonical_root)? {
        return Err(MemoryError::InvalidMemoryRoot(format!(
            "repository `{}` is not a git repository root (ancestor discovery is not allowed)",
            repo_root.display()
        )));
    }

    let target_ref = resolve_default_branch_ref(&canonical_root, default_branch)?;
    let Some(git_ref) = target_ref else {
        if require_resolvable_ref {
            return Err(MemoryError::InvalidMemoryRoot(format!(
                "repository `{}` is not a valid git checkout or has no resolvable ref for default_branch `{default_branch}`",
                repo_root.display()
            )));
        }
        return Ok(Vec::new());
    };

    let mut docs_by_id: BTreeMap<String, MemoryDoc> = BTreeMap::new();
    for raw_rel in rel_paths {
        let trimmed = raw_rel.trim().trim_end_matches('/');
        if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('\\') {
            return Err(MemoryError::UnsafePath {
                path: raw_rel.clone(),
                reason: "in_repo_memory_paths must be non-empty repo-relative paths".into(),
            });
        }
        let segments: Vec<&str> = trimmed.split(['/', '\\']).collect();
        for seg in &segments {
            validate_clean_segment(seg)?;
        }
        let norm_target = segments.join("/");

        let ls = Command::new("git")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["ls-tree", "-r", "-l", "-z", &git_ref, "--", &norm_target])
            .current_dir(&canonical_root)
            .output()?;
        if !ls.status.success() {
            return Err(MemoryError::Git(format!(
                "git ls-tree failed for `{git_ref}`: {}",
                String::from_utf8_lossy(&ls.stderr).trim()
            )));
        }

        for entry in ls.stdout.split(|&b| b == 0).filter(|e| !e.is_empty()) {
            let entry_str = std::str::from_utf8(entry).map_err(|_| MemoryError::UnsafePath {
                path: raw_rel.clone(),
                reason: "non-UTF-8 path in git tree".into(),
            })?;
            let Some((meta_part, path_part)) = entry_str.split_once('\t') else {
                continue;
            };
            let mut fields = meta_part.split_whitespace();
            let mode = fields.next().unwrap_or("");
            let obj_type = fields.next().unwrap_or("");
            let blob_oid = fields.next().unwrap_or("");
            let size_s = fields.next().unwrap_or("0");

            if mode == "120000" {
                return Err(MemoryError::SymlinkNotAllowed(path_part.to_string()));
            }
            if obj_type != "blob" || !has_allowed_extension(Path::new(path_part)) {
                continue;
            }
            let size = size_s.parse::<u64>().unwrap_or(0);
            if size > MAX_MEMORY_FILE_BYTES {
                return Err(MemoryError::FileTooLarge {
                    path: path_part.to_string(),
                    size,
                    max: MAX_MEMORY_FILE_BYTES,
                });
            }

            let show = Command::new("git")
                .args(["cat-file", "blob", blob_oid])
                .current_dir(&canonical_root)
                .output()?;
            if !show.status.success() {
                return Err(MemoryError::Git(format!(
                    "git cat-file failed for `{blob_oid}`: {}",
                    String::from_utf8_lossy(&show.stderr).trim()
                )));
            }
            if show.stdout.len() as u64 > MAX_MEMORY_FILE_BYTES {
                return Err(MemoryError::FileTooLarge {
                    path: path_part.to_string(),
                    size: show.stdout.len() as u64,
                    max: MAX_MEMORY_FILE_BYTES,
                });
            }
            let body = String::from_utf8(show.stdout).map_err(|_| MemoryError::UnsafePath {
                path: path_part.to_string(),
                reason: "in-repo memory file is not valid UTF-8".into(),
            })?;
            let content_sha256 = sha256_hex(body.as_bytes());
            let title = extract_title(&body, path_part);
            let id = canonical_memory_doc_id(
                MemorySourceKind::InRepo,
                &canonical_root,
                repository_id,
                MemoryLayer::Repository,
                path_part,
            );
            docs_by_id.insert(
                id.clone(),
                MemoryDoc {
                    id,
                    layer: MemoryLayer::Repository,
                    source_kind: MemorySourceKind::InRepo,
                    scope_id: repository_id.to_string(),
                    rel_path: path_part.to_string(),
                    title,
                    body,
                    content_sha256,
                    updated_at_ms: chrono::Utc::now().timestamp_millis(),
                },
            );
        }
    }

    let mut out: Vec<MemoryDoc> = docs_by_id.into_values().collect();
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

/// Verify that `canonical_root` ITSELF is a Git repository root (normal checkout, linked worktree,
/// or bare repository) — strictly refusing plain subdirectories inside an enclosing Git checkout!
fn is_exact_git_repo_root(canonical_root: &Path) -> MemoryResult<bool> {
    let mut cmd = Command::new("git");
    cmd.args(["rev-parse", "--show-toplevel"])
        .current_dir(canonical_root);
    if let Some(parent) = canonical_root.parent() {
        cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let top = cmd.output()?;
    if top.status.success() {
        let toplevel = String::from_utf8_lossy(&top.stdout).trim().to_string();
        if !toplevel.is_empty()
            && let Ok(canon_top) = fs::canonicalize(&toplevel)
            && canon_top == canonical_root
        {
            return Ok(true);
        }
        return Ok(false);
    }

    // Check bare repository rooted directly at `canonical_root`.
    let mut bare_cmd = Command::new("git");
    bare_cmd
        .args(["rev-parse", "--is-bare-repository", "--git-dir"])
        .current_dir(canonical_root);
    if let Some(parent) = canonical_root.parent() {
        bare_cmd.env("GIT_CEILING_DIRECTORIES", parent);
    }
    let bare = bare_cmd.output()?;
    if !bare.status.success() {
        return Ok(false);
    }
    let stdout = String::from_utf8_lossy(&bare.stdout);
    let mut lines = stdout.lines();
    let is_bare = lines.next().map(str::trim) == Some("true");
    let git_dir = lines.next().map(str::trim).unwrap_or("");
    if is_bare && !git_dir.is_empty() {
        let resolved = if Path::new(git_dir).is_absolute() {
            PathBuf::from(git_dir)
        } else {
            canonical_root.join(git_dir)
        };
        if let Ok(canon_git) = fs::canonicalize(resolved) {
            return Ok(canon_git == canonical_root);
        }
    }
    Ok(false)
}

fn resolve_default_branch_ref(
    repo_root: &Path,
    default_branch: &str,
) -> MemoryResult<Option<String>> {
    for candidate in [
        format!("refs/heads/{default_branch}"),
        format!("refs/remotes/origin/{default_branch}"),
    ] {
        let out = Command::new("git")
            .args(["rev-parse", "--verify", "--quiet", &candidate])
            .current_dir(repo_root)
            .output()?;
        if out.status.success() {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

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

    /// Permissive standalone scan of all 5 durable Git-backed memory dimensions (`global/`,
    /// `projects/`, `repos/`, `workflows/`, `personas/`) using directory slugs as scope owners.
    /// Production daemon indexing MUST use `scan_all_with_owners` for strict ownership validation.
    pub fn scan_all(&self) -> MemoryResult<Vec<MemoryDoc>> {
        self.scan_all_inner(&[], false)
    }

    /// Strict owner-aware scan of all 5 durable Git-backed dimensions (RFC-004 §8.2 & P1 #9):
    /// - Rejects unresolved `projects/<slug>/` directories (`UnownedProjectScope`).
    /// - Rejects unresolved `repos/<project_slug>/<repo_slug>/` directories (`UnownedQualifiedRepoScope`).
    /// - Rejects `repos/<slug>/` colliding with a project slug when direct legacy files exist (`AmbiguousProjectRepoDirectory`).
    /// - Requires strictly 1 matching repository owner for legacy `repos/<repo_slug>/` (even if `repo_owners` is empty!).
    pub fn scan_all_with_owners(
        &self,
        repo_owners: &[RepoOwnerHint],
    ) -> MemoryResult<Vec<MemoryDoc>> {
        self.scan_all_inner(repo_owners, true)
    }

    fn scan_all_inner(
        &self,
        repo_owners: &[RepoOwnerHint],
        strict_ownership: bool,
    ) -> MemoryResult<Vec<MemoryDoc>> {
        let mut docs = Vec::new();

        let global_dir = self.root.join("global");
        if let Some(dir) = existing_real_dir(&global_dir)? {
            collect_dir_scoped(
                &self.root,
                &dir,
                MemoryLayer::Global,
                MemorySourceKind::FactoryRepo,
                "global",
                "global",
                &mut docs,
            )?;
        }

        // Check both ancestors independently: never follow a symlink at `templates`.
        if let Some(base) = existing_real_dir(&self.root.join("templates"))?
            && let Some(packs) = existing_real_dir(&base.join("projects"))?
        {
            for (slug, dir) in list_real_subdirs(&packs)? {
                collect_dir_scoped(
                    &self.root,
                    &dir,
                    MemoryLayer::ProjectTemplate,
                    MemorySourceKind::FactoryRepo,
                    &slug,
                    &slug,
                    &mut docs,
                )?;
            }
        }

        let projects_dir = self.root.join("projects");
        if let Some(dir) = existing_real_dir(&projects_dir)? {
            for (proj_slug, sub) in list_real_subdirs(&dir)? {
                let owner_id = match repo_owners
                    .iter()
                    .find(|h| !h.project_slug.is_empty() && h.project_slug == proj_slug)
                {
                    Some(h) => h.project_id.as_str(),
                    None if is_retired_memory_scope_dir(&sub) => {
                        continue;
                    }
                    None if strict_ownership => {
                        return Err(MemoryError::UnownedProjectScope { slug: proj_slug });
                    }
                    None => proj_slug.as_str(),
                };
                collect_dir_scoped(
                    &self.root,
                    &sub,
                    MemoryLayer::Project,
                    MemorySourceKind::FactoryRepo,
                    owner_id,
                    owner_id,
                    &mut docs,
                )?;
            }
        }

        let repos_dir = self.root.join("repos");
        if let Some(dir) = existing_real_dir(&repos_dir)? {
            for (first_seg, sub) in list_real_subdirs(&dir)? {
                let is_project_qualified = repo_owners
                    .iter()
                    .any(|h| !h.project_slug.is_empty() && h.project_slug == first_seg);
                let has_direct_docs = dir_contains_direct_allowed_file(&sub)?;

                if is_project_qualified {
                    // P1 #9: Never silently drop direct legacy files under `repos/<slug>/` when `<slug>`
                    // also happens to be a registered project slug!
                    if has_direct_docs {
                        return Err(MemoryError::AmbiguousProjectRepoDirectory { slug: first_seg });
                    }
                    for (repo_slug, repo_sub) in list_real_subdirs(&sub)? {
                        let owner_id = match repo_owners
                            .iter()
                            .find(|h| h.project_slug == first_seg && h.repo_slug == repo_slug)
                        {
                            Some(h) => h.repo_id.as_str(),
                            None if strict_ownership => {
                                return Err(MemoryError::UnownedQualifiedRepoScope {
                                    project_slug: first_seg.clone(),
                                    repo_slug,
                                });
                            }
                            None => repo_slug.as_str(),
                        };
                        collect_dir_scoped(
                            &self.root,
                            &repo_sub,
                            MemoryLayer::Repository,
                            MemorySourceKind::FactoryRepo,
                            owner_id,
                            owner_id,
                            &mut docs,
                        )?;
                    }
                    continue;
                }

                // P1 #3: Never let an unrelated surviving repository whose slug happens to match a
                // deleted project's slug adopt a retired project-qualified `repos/<deleted_proj>/` tree!
                if is_retired_project_qualified_repo_dir(&sub) {
                    continue;
                }

                // Legacy `repos/<repo_slug>/` layout: in strict mode require STRICTLY ONE matching owner!
                let matching: Vec<&RepoOwnerHint> = repo_owners
                    .iter()
                    .filter(|h| !h.repo_slug.is_empty() && h.repo_slug == first_seg)
                    .collect();
                if matching.is_empty() && is_retired_memory_scope_dir(&sub) {
                    continue;
                }
                if strict_ownership && matching.is_empty() {
                    return Err(MemoryError::UnownedLegacyRepoScope { slug: first_seg });
                }
                if matching.len() > 1 {
                    let mut projects: Vec<String> =
                        matching.iter().map(|h| h.project_slug.clone()).collect();
                    projects.sort();
                    projects.dedup();
                    return Err(MemoryError::AmbiguousLegacyRepoScope {
                        slug: first_seg,
                        projects,
                    });
                }
                let owner_id = matching
                    .first()
                    .map(|h| h.repo_id.as_str())
                    .unwrap_or(first_seg.as_str());
                collect_dir_scoped(
                    &self.root,
                    &sub,
                    MemoryLayer::Repository,
                    MemorySourceKind::FactoryRepo,
                    owner_id,
                    owner_id,
                    &mut docs,
                )?;
            }
        }

        let workflows_dir = self.root.join("workflows");
        if let Some(dir) = existing_real_dir(&workflows_dir)? {
            for (family, sub) in list_real_subdirs(&dir)? {
                collect_dir_scoped(
                    &self.root,
                    &sub,
                    MemoryLayer::WorkflowType,
                    MemorySourceKind::FactoryRepo,
                    &family,
                    &family,
                    &mut docs,
                )?;
            }
        }

        let personas_dir = self.root.join("personas");
        if let Some(dir) = existing_real_dir(&personas_dir)? {
            for (persona_id, sub) in list_real_subdirs(&dir)? {
                collect_dir_scoped(
                    &self.root,
                    &sub,
                    MemoryLayer::Persona,
                    MemorySourceKind::FactoryRepo,
                    &persona_id,
                    &persona_id,
                    &mut docs,
                )?;
            }
        }

        docs.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        Ok(docs)
    }
}

fn collect_dir_scoped(
    canonical_root: &Path,
    dir: &Path,
    layer: MemoryLayer,
    source_kind: MemorySourceKind,
    scope_id: &str,
    scope_owner_id: &str,
    out: &mut Vec<MemoryDoc>,
) -> MemoryResult<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .map(|e| e.path())
        .collect();
    entries.sort();

    for path in entries {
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
        if meta.is_file() && is_scanner_ignored_filename(name_str) {
            continue;
        }
        if meta.is_dir() {
            collect_dir_scoped(
                canonical_root,
                &path,
                layer,
                source_kind,
                scope_id,
                scope_owner_id,
                out,
            )?;
            continue;
        }
        if !meta.is_file() || !has_allowed_extension(&path) {
            continue;
        }

        let doc = load_doc_from_file_scoped(
            canonical_root,
            &path,
            layer,
            source_kind,
            scope_id,
            scope_owner_id,
        )?;
        out.push(doc);
    }
    Ok(())
}

pub(crate) fn is_scanner_ignored_filename(name_str: &str) -> bool {
    name_str.starts_with('.') && (name_str.ends_with(".lock") || name_str.contains(".tmp."))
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

fn dir_contains_direct_allowed_file(dir: &Path) -> MemoryResult<bool> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(MemoryError::SymlinkNotAllowed(
                path.to_string_lossy().into_owned(),
            ));
        }
        if meta.is_file() && has_allowed_extension(&path) {
            return Ok(true);
        }
    }
    Ok(false)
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
    load_doc_from_file_scoped(
        canonical_root,
        abs_file,
        layer,
        MemorySourceKind::FactoryRepo,
        scope_id,
        scope_id,
    )
}

pub(crate) fn load_doc_from_file_scoped(
    canonical_root: &Path,
    abs_file: &Path,
    layer: MemoryLayer,
    source_kind: MemorySourceKind,
    scope_id: &str,
    scope_owner_id: &str,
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

    let id = canonical_memory_doc_id(
        source_kind,
        canonical_root,
        scope_owner_id,
        layer,
        &rel_path,
    );

    Ok(MemoryDoc {
        id,
        layer,
        source_kind,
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
