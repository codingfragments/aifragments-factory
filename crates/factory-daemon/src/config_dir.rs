use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use factory_domain::{ResolvedPersona, WorkflowSpecV2};
use factory_engine::{BUILTIN_WORKFLOW_YAMLS, load_workflows_from_dir};
use factory_store::FactoryStore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::state::default_live_personas;

pub const CONFIG_MANIFEST_FILE: &str = "config.yaml";
pub const CONFIG_SCHEMA_VERSION: u32 = 1;
pub const WORKFLOWS_SUBDIR: &str = "workflows";
pub const PERSONAS_SUBDIR: &str = "personas";
pub const DEFAULT_DB_FILENAME: &str = "state.db";
pub const DEFAULT_WORK_SUBDIR: &str = "work";

const DEFAULT_GITIGNORE: &str = "\
# Runtime state (keep config.yaml, workflows/, and personas/ in Git)
state.db
state.db-wal
state.db-shm
work/
factoryd.log
factoryd.pid.json
factoryd.pid.json.lock
";

static TMP_WRITE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Manifest persisted at `<config-dir>/config.yaml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigManifest {
    pub schema_version: u32,
    #[serde(default = "default_db_rel")]
    pub db_path: String,
    #[serde(default = "default_work_rel")]
    pub work_root: String,
    pub initialized_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
    /// SHA-256 digests of unmodified built-in workflow files written by `config init`/`config update`.
    #[serde(default)]
    pub managed_workflow_hashes: BTreeMap<String, String>,
    /// SHA-256 digests of unmodified built-in persona files written by `config init`/`config update`.
    #[serde(default)]
    pub managed_persona_hashes: BTreeMap<String, String>,
}

fn default_db_rel() -> String {
    DEFAULT_DB_FILENAME.to_string()
}

fn default_work_rel() -> String {
    DEFAULT_WORK_SUBDIR.to_string()
}

impl ConfigManifest {
    pub fn new(now_ms: i64) -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            db_path: DEFAULT_DB_FILENAME.to_string(),
            work_root: DEFAULT_WORK_SUBDIR.to_string(),
            initialized_at_ms: now_ms,
            updated_at_ms: now_ms,
            managed_workflow_hashes: BTreeMap::new(),
            managed_persona_hashes: BTreeMap::new(),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != CONFIG_SCHEMA_VERSION {
            return Err(format!(
                "unsupported config.yaml schema_version `{}` (expected `{CONFIG_SCHEMA_VERSION}`)",
                self.schema_version
            ));
        }
        validate_manifest_path(&self.db_path, "db_path")?;
        validate_manifest_path(&self.work_root, "work_root")?;
        Ok(())
    }

    pub fn resolved_db_path(&self, config_dir: &Path) -> Result<PathBuf, String> {
        resolve_manifest_path(config_dir, &self.db_path, "db_path")
    }

    pub fn resolved_work_root(&self, config_dir: &Path) -> Result<PathBuf, String> {
        resolve_manifest_path(config_dir, &self.work_root, "work_root")
    }
}

fn validate_manifest_path(raw: &str, field: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("config.yaml `{field}` must not be empty"));
    }
    if trimmed.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err(format!(
            "config.yaml `{field}` contains invalid control bytes"
        ));
    }
    let p = Path::new(trimmed);
    if !p.is_absolute() && p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!(
            "config.yaml relative `{field}` (`{trimmed}`) must not contain `..` traversal components"
        ));
    }
    Ok(())
}

fn resolve_manifest_path(config_dir: &Path, raw: &str, field: &str) -> Result<PathBuf, String> {
    validate_manifest_path(raw, field)?;
    let p = Path::new(raw.trim());
    if p.is_absolute() {
        Ok(p.to_path_buf())
    } else {
        Ok(config_dir.join(p))
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConfigInitOptions {
    /// Leave `workflows/`, `personas/`, and `state.db` empty without seeding built-in defaults.
    pub empty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigInitReport {
    pub config_dir: String,
    pub db_path: String,
    pub work_root: String,
    pub empty: bool,
    pub workflows_written: usize,
    pub personas_written: usize,
    pub db_schema_version: i64,
}

#[derive(Debug, Clone, Default)]
pub struct ConfigUpdateOptions {
    /// Update workflows scope (when all three scope flags are false, all scopes run).
    pub workflows: bool,
    /// Update personas scope.
    pub personas: bool,
    /// Run pending SQLite migrations scope.
    pub migrate: bool,
    /// Restrict workflow/persona updates to specific built-in IDs.
    pub only: Vec<String>,
    /// Overwrite locally modified built-in workflow/persona files (and synced DB rows).
    pub force: bool,
    /// Preview planned changes without creating or modifying any file or database.
    pub dry_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigItemAction {
    Added,
    Updated,
    Overwritten,
    Unchanged,
    SkippedModified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigItemChange {
    pub kind: String,
    pub id: String,
    pub path: String,
    pub action: ConfigItemAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigUpdateReport {
    pub config_dir: String,
    pub db_path: String,
    pub dry_run: bool,
    pub bootstrapped_manifest: bool,
    pub scopes: Vec<String>,
    pub db_schema_before: Option<i64>,
    pub db_schema_after: i64,
    pub migrations_applied: bool,
    pub items: Vec<ConfigItemChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigStatusReport {
    pub config_dir: String,
    pub exists: bool,
    pub initialized: bool,
    pub legacy_detected: bool,
    pub db_path: String,
    pub db_exists: bool,
    pub work_root: String,
    pub db_schema_version: Option<i64>,
    pub latest_schema_version: i64,
    pub migrations_pending: bool,
    pub workflows_count: usize,
    pub workflow_errors: Vec<String>,
    pub personas_file_count: usize,
    pub persona_errors: Vec<String>,
    pub missing_builtin_workflows: Vec<String>,
    pub outdated_builtin_workflows: Vec<String>,
    pub modified_builtin_workflows: Vec<String>,
    pub missing_builtin_personas: Vec<String>,
    pub outdated_builtin_personas: Vec<String>,
    pub modified_builtin_personas: Vec<String>,
}

pub fn manifest_path(config_dir: &Path) -> PathBuf {
    config_dir.join(CONFIG_MANIFEST_FILE)
}

pub fn workflows_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(WORKFLOWS_SUBDIR)
}

pub fn personas_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(PERSONAS_SUBDIR)
}

pub fn is_initialized_config_dir(config_dir: &Path) -> bool {
    manifest_path(config_dir).is_file()
}

pub fn load_manifest(config_dir: &Path) -> Result<ConfigManifest, String> {
    let path = manifest_path(config_dir);
    let raw =
        fs::read_to_string(&path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let manifest: ConfigManifest = serde_yaml::from_str(&raw)
        .map_err(|e| format!("invalid YAML in {}: {e}", path.display()))?;
    manifest.validate()?;
    Ok(manifest)
}

pub fn sha256_hex(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn write_file_atomic(path: &Path, content: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }
    let seq = TMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("factory-config");
    let tmp = path.with_file_name(format!(".{fname}.tmp.{}.{seq}", std::process::id()));
    fs::write(&tmp, content).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to rename {} -> {}: {err}",
            tmp.display(),
            path.display()
        ));
    }
    Ok(())
}

pub fn serialize_persona_yaml(persona: &ResolvedPersona) -> Result<String, String> {
    serde_yaml::to_string(persona)
        .map_err(|e| format!("failed to serialize persona `{}` to YAML: {e}", persona.id))
}

pub fn write_persona_file_atomic(
    config_dir: &Path,
    persona: &ResolvedPersona,
) -> Result<PathBuf, String> {
    let path = personas_dir(config_dir).join(format!("{}.yaml", persona.id));
    let yaml = serialize_persona_yaml(persona)?;
    write_file_atomic(&path, yaml.as_bytes())?;
    Ok(path)
}

pub fn remove_persona_file_if_exists(config_dir: &Path, persona_id: &str) -> Result<(), String> {
    let p_dir = personas_dir(config_dir);
    for ext in ["yaml", "yml"] {
        let path = p_dir.join(format!("{persona_id}.{ext}"));
        if path.exists() {
            fs::remove_file(&path)
                .map_err(|e| format!("failed to remove {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Load and validate all `*.yaml` / `*.yml` persona files from `<config-dir>/personas/` in
/// deterministic sorted filename order, rejecting duplicate persona IDs or unsafe filenames.
pub fn load_personas_from_dir(dir: &Path) -> Result<Vec<ResolvedPersona>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    let entries =
        fs::read_dir(dir).map_err(|e| format!("failed to read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to enumerate {}: {e}", dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let is_yaml = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"));
        if is_yaml {
            paths.push(path);
        }
    }
    paths.sort();

    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let persona: ResolvedPersona = serde_yaml::from_str(&raw)
            .map_err(|e| format!("invalid persona YAML in {}: {e}", path.display()))?;
        if persona.id.trim().is_empty()
            || !persona
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(format!(
                "invalid persona id `{}` in {} (expected [A-Za-z0-9_-]+)",
                persona.id,
                path.display()
            ));
        }
        if persona.name.trim().is_empty() {
            return Err(format!(
                "persona `{}` in {} must have a non-empty name",
                persona.id,
                path.display()
            ));
        }
        if persona.models.is_empty() {
            return Err(format!(
                "persona `{}` in {} must define at least one model",
                persona.id,
                path.display()
            ));
        }
        if !seen_ids.insert(persona.id.clone()) {
            return Err(format!(
                "duplicate persona id `{}` in {}",
                persona.id,
                path.display()
            ));
        }
        out.push(persona);
    }
    Ok(out)
}

/// Load workflows strictly from an initialized `<config-dir>/workflows/`.
pub fn load_config_workflows(config_dir: &Path) -> Result<Vec<(WorkflowSpecV2, String)>, String> {
    load_workflows_from_dir(&workflows_dir(config_dir)).map_err(|e| e.to_string())
}

/// Initialize a brand-new local config directory.
/// Refuses to proceed if `config_dir` already exists and is non-empty.
pub fn init_config_dir(
    config_dir: &Path,
    opts: &ConfigInitOptions,
) -> Result<ConfigInitReport, String> {
    if config_dir.exists() {
        if !config_dir.is_dir() {
            return Err(format!(
                "cannot initialize `{}`: path exists and is not a directory",
                config_dir.display()
            ));
        }
        let mut entries = fs::read_dir(config_dir)
            .map_err(|e| format!("failed to inspect {}: {e}", config_dir.display()))?;
        if entries
            .next()
            .transpose()
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Err(format!(
                "refusing to initialize non-empty config directory `{}` — use `factory config update` to upgrade or add defaults to an existing directory",
                config_dir.display()
            ));
        }
    }

    fs::create_dir_all(config_dir)
        .map_err(|e| format!("failed to create {}: {e}", config_dir.display()))?;
    fs::create_dir_all(workflows_dir(config_dir))
        .map_err(|e| format!("failed to create workflows dir: {e}"))?;
    fs::create_dir_all(personas_dir(config_dir))
        .map_err(|e| format!("failed to create personas dir: {e}"))?;
    fs::create_dir_all(config_dir.join(DEFAULT_WORK_SUBDIR))
        .map_err(|e| format!("failed to create work dir: {e}"))?;

    write_file_atomic(&config_dir.join(".gitignore"), DEFAULT_GITIGNORE.as_bytes())?;

    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut manifest = ConfigManifest::new(now_ms);
    let db_path = manifest.resolved_db_path(config_dir)?;
    let work_root = manifest.resolved_work_root(config_dir)?;
    let store = FactoryStore::open(&db_path).map_err(|e| {
        format!(
            "failed to initialize SQLite store {}: {e}",
            db_path.display()
        )
    })?;
    let db_schema_version = store
        .applied_schema_version()
        .map_err(|e| format!("failed to inspect schema version: {e}"))?;

    let mut workflows_written = 0usize;
    let mut personas_written = 0usize;

    if !opts.empty {
        for (id, yaml) in BUILTIN_WORKFLOW_YAMLS {
            let dest = workflows_dir(config_dir).join(format!("{id}.yaml"));
            write_file_atomic(&dest, yaml.as_bytes())?;
            manifest
                .managed_workflow_hashes
                .insert((*id).to_string(), sha256_hex(yaml));
            workflows_written += 1;
        }
        for persona in default_live_personas() {
            let yaml = serialize_persona_yaml(&persona)?;
            let dest = personas_dir(config_dir).join(format!("{}.yaml", persona.id));
            write_file_atomic(&dest, yaml.as_bytes())?;
            store
                .upsert_persona(&persona)
                .map_err(|e| format!("failed to seed persona `{}` into SQLite: {e}", persona.id))?;
            manifest
                .managed_persona_hashes
                .insert(persona.id.clone(), sha256_hex(&yaml));
            personas_written += 1;
        }
    }

    let manifest_yaml = serde_yaml::to_string(&manifest)
        .map_err(|e| format!("failed to serialize config.yaml: {e}"))?;
    write_file_atomic(&manifest_path(config_dir), manifest_yaml.as_bytes())?;

    Ok(ConfigInitReport {
        config_dir: config_dir.display().to_string(),
        db_path: db_path.display().to_string(),
        work_root: work_root.display().to_string(),
        empty: opts.empty,
        workflows_written,
        personas_written,
        db_schema_version,
    })
}

/// Update an initialized or legacy config directory with newly introduced factory defaults
/// and pending SQLite migrations while preserving user-modified files unless `--force` is set.
pub fn update_config_dir(
    config_dir: &Path,
    opts: &ConfigUpdateOptions,
) -> Result<ConfigUpdateReport, String> {
    if !config_dir.exists() {
        return Err(format!(
            "config directory `{}` does not exist — run `factory config init` first",
            config_dir.display()
        ));
    }
    if !config_dir.is_dir() {
        return Err(format!(
            "config path `{}` is not a directory",
            config_dir.display()
        ));
    }

    let all_scopes = !opts.workflows && !opts.personas && !opts.migrate;
    let do_workflows = all_scopes || opts.workflows;
    let do_personas = all_scopes || opts.personas;
    let do_migrate = all_scopes || opts.migrate;

    let mut scopes = Vec::new();
    if do_workflows {
        scopes.push("workflows".to_string());
    }
    if do_personas {
        scopes.push("personas".to_string());
    }
    if do_migrate {
        scopes.push("migrate".to_string());
    }

    // Validate `--only` filter IDs against the selected built-in catalog so typos fail loudly.
    let builtin_workflows: BTreeMap<&str, &str> = BUILTIN_WORKFLOW_YAMLS.iter().copied().collect();
    let builtin_personas: Vec<ResolvedPersona> = default_live_personas();
    let builtin_persona_ids: BTreeSet<&str> =
        builtin_personas.iter().map(|p| p.id.as_str()).collect();
    let only_set: BTreeSet<String> = opts
        .only
        .iter()
        .flat_map(|s| s.split(','))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if !only_set.is_empty() {
        if !do_workflows && !do_personas {
            return Err(
                "`--only` cannot be combined with `--migrate` alone (include `--workflows` or `--personas`)".into(),
            );
        }
        for id in &only_set {
            let known_wf = do_workflows && builtin_workflows.contains_key(id.as_str());
            let known_persona = do_personas && builtin_persona_ids.contains(id.as_str());
            if !known_wf && !known_persona {
                return Err(format!(
                    "unknown built-in id `{id}` in `--only` for selected scope(s) ({})",
                    scopes.join(", ")
                ));
            }
        }
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    let (mut manifest, bootstrapped_manifest) = if is_initialized_config_dir(config_dir) {
        (load_manifest(config_dir)?, false)
    } else {
        (ConfigManifest::new(now_ms), true)
    };

    let db_path = manifest.resolved_db_path(config_dir)?;
    let db_schema_before = FactoryStore::inspect_schema_version_readonly(&db_path)
        .map_err(|e| format!("failed to inspect {}: {e}", db_path.display()))?;
    let latest_version = FactoryStore::latest_schema_version();

    // Read existing DB personas read-only before deciding persona actions so bootstrapping a legacy
    // `~/.aifragments-factory/state.db` never silently overwrites user-customized persona rows!
    let existing_db_personas: BTreeMap<String, ResolvedPersona> = if db_path.exists() {
        read_personas_from_db_readonly(&db_path).unwrap_or_default()
    } else {
        BTreeMap::new()
    };

    let mut items = Vec::new();
    let mut pending_workflow_writes: Vec<(PathBuf, String, String, String)> = Vec::new();
    // (path, persona, yaml, write_file, track_hash)
    let mut pending_persona_writes: Vec<(PathBuf, ResolvedPersona, String, bool, bool)> =
        Vec::new();

    if do_workflows {
        for (id, builtin_yaml) in BUILTIN_WORKFLOW_YAMLS {
            if !only_set.is_empty() && !only_set.contains(*id) {
                continue;
            }
            let path = workflows_dir(config_dir).join(format!("{id}.yaml"));
            let new_hash = sha256_hex(builtin_yaml);
            let (action, detail) = if !path.exists() {
                pending_workflow_writes.push((
                    path.clone(),
                    (*id).to_string(),
                    (*builtin_yaml).to_string(),
                    new_hash,
                ));
                (ConfigItemAction::Added, None)
            } else {
                let current_raw = fs::read_to_string(&path)
                    .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
                let current_hash = sha256_hex(&current_raw);
                if current_hash == new_hash {
                    manifest
                        .managed_workflow_hashes
                        .insert((*id).to_string(), new_hash);
                    (ConfigItemAction::Unchanged, None)
                } else if manifest
                    .managed_workflow_hashes
                    .get(*id)
                    .is_some_and(|h| h == &current_hash)
                {
                    pending_workflow_writes.push((
                        path.clone(),
                        (*id).to_string(),
                        (*builtin_yaml).to_string(),
                        new_hash,
                    ));
                    (
                        ConfigItemAction::Updated,
                        Some("fast-forwarded unmodified factory default".into()),
                    )
                } else if opts.force {
                    pending_workflow_writes.push((
                        path.clone(),
                        (*id).to_string(),
                        (*builtin_yaml).to_string(),
                        new_hash,
                    ));
                    (
                        ConfigItemAction::Overwritten,
                        Some("overwrote locally modified file (--force)".into()),
                    )
                } else {
                    (
                        ConfigItemAction::SkippedModified,
                        Some(
                            "locally modified — kept user file (pass --force to overwrite)".into(),
                        ),
                    )
                }
            };
            items.push(ConfigItemChange {
                kind: "workflow".into(),
                id: (*id).to_string(),
                path: path.display().to_string(),
                action,
                detail,
            });
        }
    }

    if do_personas {
        for persona in &builtin_personas {
            if !only_set.is_empty() && !only_set.contains(&persona.id) {
                continue;
            }
            let path = personas_dir(config_dir).join(format!("{}.yaml", persona.id));
            let builtin_yaml = serialize_persona_yaml(persona)?;
            let new_hash = sha256_hex(&builtin_yaml);

            let (action, detail) = if !path.exists() {
                // When upgrading a legacy state.db that already contains a customized row for this
                // persona, preserve the DB customization by exporting it to disk instead of clobbering.
                if let Some(db_persona) = existing_db_personas.get(&persona.id)
                    && db_persona != persona
                    && !opts.force
                {
                    let db_yaml = serialize_persona_yaml(db_persona)?;
                    pending_persona_writes.push((
                        path.clone(),
                        db_persona.clone(),
                        db_yaml,
                        true,
                        false, // do not record as unmodified built-in hash
                    ));
                    (
                        ConfigItemAction::SkippedModified,
                        Some("preserved existing customized persona from state.db and exported to disk (pass --force to overwrite)".into()),
                    )
                } else {
                    let action = if existing_db_personas
                        .get(&persona.id)
                        .is_some_and(|p| p != persona)
                    {
                        ConfigItemAction::Overwritten
                    } else {
                        ConfigItemAction::Added
                    };
                    let detail = if action == ConfigItemAction::Overwritten {
                        Some("overwrote customized DB persona (--force)".into())
                    } else {
                        None
                    };
                    pending_persona_writes.push((
                        path.clone(),
                        persona.clone(),
                        builtin_yaml,
                        true,
                        true,
                    ));
                    (action, detail)
                }
            } else {
                let current_raw = fs::read_to_string(&path)
                    .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
                let current_hash = sha256_hex(&current_raw);
                if current_hash == new_hash {
                    manifest
                        .managed_persona_hashes
                        .insert(persona.id.clone(), new_hash);
                    // Only sync into SQLite if missing or different; never needlessly rewrite identical disk file.
                    if existing_db_personas.get(&persona.id) != Some(persona) {
                        pending_persona_writes.push((
                            path.clone(),
                            persona.clone(),
                            builtin_yaml,
                            false,
                            true,
                        ));
                    }
                    (ConfigItemAction::Unchanged, None)
                } else if manifest
                    .managed_persona_hashes
                    .get(&persona.id)
                    .is_some_and(|h| h == &current_hash)
                {
                    pending_persona_writes.push((
                        path.clone(),
                        persona.clone(),
                        builtin_yaml,
                        true,
                        true,
                    ));
                    (
                        ConfigItemAction::Updated,
                        Some("fast-forwarded unmodified factory default".into()),
                    )
                } else if opts.force {
                    pending_persona_writes.push((
                        path.clone(),
                        persona.clone(),
                        builtin_yaml,
                        true,
                        true,
                    ));
                    (
                        ConfigItemAction::Overwritten,
                        Some("overwrote locally modified file (--force)".into()),
                    )
                } else {
                    (
                        ConfigItemAction::SkippedModified,
                        Some(
                            "locally modified — kept user file (pass --force to overwrite)".into(),
                        ),
                    )
                }
            };
            items.push(ConfigItemChange {
                kind: "persona".into(),
                id: persona.id.clone(),
                path: path.display().to_string(),
                action,
                detail,
            });
        }

        // When bootstrapping a legacy directory with an existing `state.db`, also export any
        // user-created custom (non-built-in) personas that don't yet have a disk YAML file so
        // disk and SQLite stay in complete sync.
        if bootstrapped_manifest && only_set.is_empty() {
            for (db_id, db_persona) in &existing_db_personas {
                if builtin_persona_ids.contains(db_id.as_str()) {
                    continue;
                }
                let path = personas_dir(config_dir).join(format!("{db_id}.yaml"));
                if path.exists() {
                    continue;
                }
                let yaml = serialize_persona_yaml(db_persona)?;
                pending_persona_writes.push((path.clone(), db_persona.clone(), yaml, true, false));
                items.push(ConfigItemChange {
                    kind: "persona".into(),
                    id: db_id.clone(),
                    path: path.display().to_string(),
                    action: ConfigItemAction::Added,
                    detail: Some("exported existing custom persona from state.db to disk".into()),
                });
            }
        }
    }

    let migrations_needed = db_schema_before.is_none_or(|v| v < latest_version);
    let mut db_schema_after = db_schema_before.unwrap_or(0);
    let mut migrations_applied = false;

    if !opts.dry_run {
        fs::create_dir_all(workflows_dir(config_dir))
            .map_err(|e| format!("failed to create workflows dir: {e}"))?;
        fs::create_dir_all(personas_dir(config_dir))
            .map_err(|e| format!("failed to create personas dir: {e}"))?;
        fs::create_dir_all(manifest.resolved_work_root(config_dir)?)
            .map_err(|e| format!("failed to create work dir: {e}"))?;

        let gitignore_path = config_dir.join(".gitignore");
        if !gitignore_path.exists() {
            write_file_atomic(&gitignore_path, DEFAULT_GITIGNORE.as_bytes())?;
        }

        for (path, id, yaml, hash) in pending_workflow_writes {
            write_file_atomic(&path, yaml.as_bytes())?;
            manifest.managed_workflow_hashes.insert(id, hash);
        }

        // Open SQLite only when migrating or syncing personas (never needlessly if `--workflows` only).
        let need_db = do_migrate || !pending_persona_writes.is_empty();
        if need_db {
            if let Some(parent) = db_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
            }
            let store = FactoryStore::open(&db_path)
                .map_err(|e| format!("failed to open/migrate {}: {e}", db_path.display()))?;
            db_schema_after = store
                .applied_schema_version()
                .map_err(|e| format!("failed to inspect schema version: {e}"))?;
            migrations_applied = do_migrate && migrations_needed;

            for (path, persona, yaml, write_file, track_hash) in pending_persona_writes {
                if write_file {
                    write_file_atomic(&path, yaml.as_bytes())?;
                }
                store.upsert_persona(&persona).map_err(|e| {
                    format!("failed to sync persona `{}` into SQLite: {e}", persona.id)
                })?;
                if track_hash {
                    manifest
                        .managed_persona_hashes
                        .insert(persona.id.clone(), sha256_hex(&yaml));
                }
            }
        }

        manifest.updated_at_ms = now_ms;
        let manifest_yaml = serde_yaml::to_string(&manifest)
            .map_err(|e| format!("failed to serialize config.yaml: {e}"))?;
        write_file_atomic(&manifest_path(config_dir), manifest_yaml.as_bytes())?;
    } else if do_migrate && migrations_needed {
        db_schema_after = latest_version;
        migrations_applied = true;
    }

    Ok(ConfigUpdateReport {
        config_dir: config_dir.display().to_string(),
        db_path: db_path.display().to_string(),
        dry_run: opts.dry_run,
        bootstrapped_manifest,
        scopes,
        db_schema_before,
        db_schema_after,
        migrations_applied,
        items,
    })
}

/// Strictly read-only inspection of a config directory for `factory config status` & `factory doctor`.
pub fn inspect_config_status(config_dir: &Path) -> Result<ConfigStatusReport, String> {
    let exists = config_dir.exists();
    let initialized = is_initialized_config_dir(config_dir);
    let latest_schema_version = FactoryStore::latest_schema_version();

    let (manifest_opt, db_path, work_root) = if initialized {
        let m = load_manifest(config_dir)?;
        let db = m.resolved_db_path(config_dir)?;
        let work = m.resolved_work_root(config_dir)?;
        (Some(m), db, work)
    } else {
        (
            None,
            config_dir.join(DEFAULT_DB_FILENAME),
            config_dir.join(DEFAULT_WORK_SUBDIR),
        )
    };

    let db_exists = db_path.is_file();
    let legacy_detected = !initialized && db_exists;
    let db_schema_version = FactoryStore::inspect_schema_version_readonly(&db_path)
        .map_err(|e| format!("failed to inspect {}: {e}", db_path.display()))?;
    let migrations_pending =
        db_exists && db_schema_version.is_some_and(|v| v < latest_schema_version);

    let mut workflow_errors = Vec::new();
    let workflows_count = match load_workflows_from_dir(&workflows_dir(config_dir)) {
        Ok(wfs) => wfs.len(),
        Err(err) => {
            workflow_errors.push(err.to_string());
            0
        }
    };

    let mut persona_errors = Vec::new();
    let personas_file_count = match load_personas_from_dir(&personas_dir(config_dir)) {
        Ok(ps) => ps.len(),
        Err(err) => {
            persona_errors.push(err);
            0
        }
    };

    let mut missing_builtin_workflows = Vec::new();
    let mut outdated_builtin_workflows = Vec::new();
    let mut modified_builtin_workflows = Vec::new();
    let mut missing_builtin_personas = Vec::new();
    let mut outdated_builtin_personas = Vec::new();
    let mut modified_builtin_personas = Vec::new();

    if initialized {
        let managed_wf = manifest_opt.as_ref().map(|m| &m.managed_workflow_hashes);
        for (id, builtin_yaml) in BUILTIN_WORKFLOW_YAMLS {
            let path = workflows_dir(config_dir).join(format!("{id}.yaml"));
            let new_hash = sha256_hex(builtin_yaml);
            if !path.is_file() {
                missing_builtin_workflows.push((*id).to_string());
            } else if let Ok(raw) = fs::read_to_string(&path) {
                let current_hash = sha256_hex(&raw);
                if current_hash != new_hash {
                    if managed_wf
                        .and_then(|m| m.get(*id))
                        .is_some_and(|h| h == &current_hash)
                    {
                        outdated_builtin_workflows.push((*id).to_string());
                    } else {
                        modified_builtin_workflows.push((*id).to_string());
                    }
                }
            }
        }

        let managed_p = manifest_opt.as_ref().map(|m| &m.managed_persona_hashes);
        for persona in default_live_personas() {
            let path = personas_dir(config_dir).join(format!("{}.yaml", persona.id));
            let builtin_yaml = serialize_persona_yaml(&persona)?;
            let new_hash = sha256_hex(&builtin_yaml);
            if !path.is_file() {
                missing_builtin_personas.push(persona.id);
            } else if let Ok(raw) = fs::read_to_string(&path) {
                let current_hash = sha256_hex(&raw);
                if current_hash != new_hash {
                    if managed_p
                        .and_then(|m| m.get(&persona.id))
                        .is_some_and(|h| h == &current_hash)
                    {
                        outdated_builtin_personas.push(persona.id);
                    } else {
                        modified_builtin_personas.push(persona.id);
                    }
                }
            }
        }
    }

    Ok(ConfigStatusReport {
        config_dir: config_dir.display().to_string(),
        exists,
        initialized,
        legacy_detected,
        db_path: db_path.display().to_string(),
        db_exists,
        work_root: work_root.display().to_string(),
        db_schema_version,
        latest_schema_version,
        migrations_pending,
        workflows_count,
        workflow_errors,
        personas_file_count,
        persona_errors,
        missing_builtin_workflows,
        outdated_builtin_workflows,
        modified_builtin_workflows,
        missing_builtin_personas,
        outdated_builtin_personas,
        modified_builtin_personas,
    })
}

fn read_personas_from_db_readonly(
    db_path: &Path,
) -> Result<BTreeMap<String, ResolvedPersona>, String> {
    let personas = FactoryStore::list_personas_readonly(db_path)
        .map_err(|e| format!("failed to read personas from {}: {e}", db_path.display()))?;
    Ok(personas.into_iter().map(|p| (p.id.clone(), p)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use factory_domain::{McpAllowlist, ModelSpec, ThinkingLevel};
    use factory_harness::PiHarnessAdapter;
    use factory_mux::RexAdapter;
    use factory_transport::LocalTransport;
    use tower::ServiceExt;

    fn fresh_tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "factory-cfgdir-test-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn init_seeds_defaults_refuses_non_empty_and_validates_manifest_paths() {
        let dir = fresh_tmp_dir("init-defaults");

        let report = init_config_dir(&dir, &ConfigInitOptions { empty: false }).unwrap();
        assert!(!report.empty);
        assert_eq!(report.workflows_written, BUILTIN_WORKFLOW_YAMLS.len());
        assert_eq!(report.personas_written, default_live_personas().len());
        assert_eq!(
            report.db_schema_version,
            FactoryStore::latest_schema_version()
        );
        assert!(manifest_path(&dir).is_file());
        assert!(dir.join(".gitignore").is_file());
        assert!(dir.join("state.db").is_file());

        // Second init MUST refuse non-empty directory without modifying files.
        let err = init_config_dir(&dir, &ConfigInitOptions { empty: false }).unwrap_err();
        assert!(err.contains("non-empty"), "unexpected error: {err}");

        // Manifest path traversal validation rejects `..` in relative db_path/work_root.
        let mut bad = ConfigManifest::new(1);
        bad.db_path = "../escape.db".into();
        assert!(bad.validate().is_err());
        bad.db_path = "state.db".into();
        bad.work_root = "nested/../../escape".into();
        assert!(bad.validate().is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_empty_leaves_workflows_and_personas_completely_empty_and_scoped_update_populates() {
        let dir = fresh_tmp_dir("init-empty");

        let report = init_config_dir(&dir, &ConfigInitOptions { empty: true }).unwrap();
        assert!(report.empty);
        assert_eq!(report.workflows_written, 0);
        assert_eq!(report.personas_written, 0);
        assert!(load_config_workflows(&dir).unwrap().is_empty());
        assert!(
            load_personas_from_dir(&personas_dir(&dir))
                .unwrap()
                .is_empty()
        );
        assert!(
            FactoryStore::list_personas_readonly(&dir.join("state.db"))
                .unwrap()
                .is_empty()
        );

        // Status reflects initialized empty state cleanly (read-only).
        let st = inspect_config_status(&dir).unwrap();
        assert!(st.initialized);
        assert_eq!(st.workflows_count, 0);
        assert_eq!(st.personas_file_count, 0);
        assert_eq!(
            st.missing_builtin_workflows.len(),
            BUILTIN_WORKFLOW_YAMLS.len()
        );
        assert_eq!(
            st.missing_builtin_personas.len(),
            default_live_personas().len()
        );

        // `--dry-run` previews additions without writing anything to disk!
        let dry = update_config_dir(
            &dir,
            &ConfigUpdateOptions {
                workflows: true,
                only: vec!["bugfix-fast-v2".into()],
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.items.len(), 1);
        assert_eq!(dry.items[0].action, ConfigItemAction::Added);
        assert!(load_config_workflows(&dir).unwrap().is_empty());

        // Unknown `--only` id fails loudly.
        let bad_only = update_config_dir(
            &dir,
            &ConfigUpdateOptions {
                workflows: true,
                only: vec!["nonexistent-wf".into()],
                ..Default::default()
            },
        );
        assert!(bad_only.is_err());

        // Scoped `--workflows --only bugfix-fast-v2` writes ONLY that workflow (zero personas touched).
        let applied = update_config_dir(
            &dir,
            &ConfigUpdateOptions {
                workflows: true,
                only: vec!["bugfix-fast-v2".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(applied.items.len(), 1);
        assert_eq!(applied.items[0].action, ConfigItemAction::Added);
        assert_eq!(load_config_workflows(&dir).unwrap().len(), 1);
        assert!(
            load_personas_from_dir(&personas_dir(&dir))
                .unwrap()
                .is_empty()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_preserves_local_edits_fast_forwards_unmodified_defaults_and_honors_force() {
        let dir = fresh_tmp_dir("update-preserve");
        init_config_dir(&dir, &ConfigInitOptions { empty: false }).unwrap();

        // 1. User customizes `bugfix-fast-v2.yaml` and `staff-explorer.yaml` locally.
        let wf_path = workflows_dir(&dir).join("bugfix-fast-v2.yaml");
        let custom_wf = format!(
            "{}\n# user local note\n",
            fs::read_to_string(&wf_path).unwrap()
        );
        fs::write(&wf_path, &custom_wf).unwrap();

        let p_path = personas_dir(&dir).join("staff-explorer.yaml");
        let mut p: ResolvedPersona =
            serde_yaml::from_str(&fs::read_to_string(&p_path).unwrap()).unwrap();
        p.name = "My Custom Explorer".into();
        fs::write(&p_path, serialize_persona_yaml(&p).unwrap()).unwrap();

        // 2. Simulate an older unmodified factory default for `doc-sync-v2.yaml` whose hash matches
        //    what config.yaml recorded previously -> should fast-forward automatically as `Updated`.
        let doc_path = workflows_dir(&dir).join("doc-sync-v2.yaml");
        let old_doc = format!(
            "{}\n# old factory default v0.1.0\n",
            fs::read_to_string(&doc_path).unwrap()
        );
        fs::write(&doc_path, &old_doc).unwrap();
        let mut manifest = load_manifest(&dir).unwrap();
        manifest
            .managed_workflow_hashes
            .insert("doc-sync-v2".into(), sha256_hex(&old_doc));
        write_file_atomic(
            &manifest_path(&dir),
            serde_yaml::to_string(&manifest).unwrap().as_bytes(),
        )
        .unwrap();

        // Run update without `--force`.
        let report = update_config_dir(&dir, &ConfigUpdateOptions::default()).unwrap();
        let wf_item = report
            .items
            .iter()
            .find(|i| i.id == "bugfix-fast-v2")
            .unwrap();
        assert_eq!(wf_item.action, ConfigItemAction::SkippedModified);
        assert_eq!(fs::read_to_string(&wf_path).unwrap(), custom_wf);

        let p_item = report
            .items
            .iter()
            .find(|i| i.id == "staff-explorer")
            .unwrap();
        assert_eq!(p_item.action, ConfigItemAction::SkippedModified);
        assert!(
            fs::read_to_string(&p_path)
                .unwrap()
                .contains("My Custom Explorer")
        );

        let doc_item = report.items.iter().find(|i| i.id == "doc-sync-v2").unwrap();
        assert_eq!(doc_item.action, ConfigItemAction::Updated);
        assert!(
            !fs::read_to_string(&doc_path)
                .unwrap()
                .contains("old factory default")
        );

        // Run update WITH `--force --only bugfix-fast-v2,staff-explorer`.
        let forced = update_config_dir(
            &dir,
            &ConfigUpdateOptions {
                only: vec!["bugfix-fast-v2,staff-explorer".into()],
                force: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            forced
                .items
                .iter()
                .all(|i| i.action == ConfigItemAction::Overwritten)
        );
        assert!(
            !fs::read_to_string(&wf_path)
                .unwrap()
                .contains("user local note")
        );
        assert!(
            !fs::read_to_string(&p_path)
                .unwrap()
                .contains("My Custom Explorer")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_bootstraps_legacy_dir_and_preserves_customized_db_personas() {
        let dir = fresh_tmp_dir("legacy-bootstrap");
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("state.db");
        let store = FactoryStore::open(&db_path).unwrap();

        // Customize one built-in persona in legacy state.db AND add one custom persona.
        let mut custom_arch = default_live_personas()
            .into_iter()
            .find(|p| p.id == "staff-architect")
            .unwrap();
        custom_arch.name = "Custom Legacy Architect".into();
        store.upsert_persona(&custom_arch).unwrap();

        let custom_ops = ResolvedPersona {
            id: "custom-ops".into(),
            name: "Custom Ops".into(),
            role: "Ops helper".into(),
            system_instructions: "Be careful.".into(),
            models: vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::Medium,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: None,
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        };
        store.upsert_persona(&custom_ops).unwrap();
        drop(store);

        let before = inspect_config_status(&dir).unwrap();
        assert!(!before.initialized);
        assert!(before.legacy_detected);

        let report = update_config_dir(&dir, &ConfigUpdateOptions::default()).unwrap();
        assert!(report.bootstrapped_manifest);
        assert!(is_initialized_config_dir(&dir));

        // Customized built-in persona was preserved & exported to disk rather than clobbered!
        let arch_item = report
            .items
            .iter()
            .find(|i| i.id == "staff-architect")
            .unwrap();
        assert_eq!(arch_item.action, ConfigItemAction::SkippedModified);
        let arch_disk: ResolvedPersona = serde_yaml::from_str(
            &fs::read_to_string(personas_dir(&dir).join("staff-architect.yaml")).unwrap(),
        )
        .unwrap();
        assert_eq!(arch_disk.name, "Custom Legacy Architect");

        // Custom non-built-in persona was exported to disk too!
        let ops_disk: ResolvedPersona = serde_yaml::from_str(
            &fs::read_to_string(personas_dir(&dir).join("custom-ops.yaml")).unwrap(),
        )
        .unwrap();
        assert_eq!(ops_disk.name, "Custom Ops");

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn daemon_loads_config_dir_workflows_respects_empty_and_writes_through_persona_crud() {
        let dir = fresh_tmp_dir("daemon-runtime");
        init_config_dir(&dir, &ConfigInitOptions { empty: true }).unwrap();

        // Add one custom workflow referencing only `staff-explorer` (no other built-in personas!).
        let custom_wf = factory_engine::RESEARCH_SPIKE_V2_YAML
            .replace("id: research-spike-v2", "id: custom-spike-v2");
        fs::write(workflows_dir(&dir).join("custom-spike.yaml"), &custom_wf).unwrap();

        let store = FactoryStore::open(dir.join("state.db")).unwrap();
        let state = crate::AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            dir.join("work"),
            false,
        );
        state.configure_local_config_dir(dir.clone()).unwrap();
        state.ensure_live_defaults().unwrap();

        let app = crate::build_app(state.clone());

        // 1. GET /api/workflows serves ONLY our custom workflow from `<config-dir>/workflows/`!
        let resp = app
            .clone()
            .oneshot(Request::get("/api/workflows").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let catalog: factory_domain::WorkflowCatalogResponse =
            serde_json::from_slice(&body).unwrap();
        assert_eq!(catalog.workflows.len(), 1);
        assert_eq!(catalog.workflows[0].id, "custom-spike-v2");

        // 2. Empty config dir did NOT silently auto-seed built-in personas!
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_personas()
                .unwrap()
                .is_empty()
        );

        // 3. POST /api/personas creates both DB row AND `<config-dir>/personas/release-operator.yaml`.
        let p = ResolvedPersona {
            id: "release-operator".into(),
            name: "Release Operator".into(),
            role: "Ships releases".into(),
            system_instructions: "Check CI.".into(),
            models: vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::Low,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: None,
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        };
        let create_resp = app
            .clone()
            .oneshot(
                Request::post("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_string(&p).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::OK);
        let p_disk_path = personas_dir(&dir).join("release-operator.yaml");
        assert!(p_disk_path.is_file());

        // 4. PUT /api/personas/{id} updates the on-disk YAML file too.
        let mut p_updated = p.clone();
        p_updated.name = "Updated Release Op".into();
        let put_resp = app
            .clone()
            .oneshot(
                Request::put("/api/personas/release-operator")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_string(&p_updated).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(put_resp.status(), StatusCode::OK);
        assert!(
            fs::read_to_string(&p_disk_path)
                .unwrap()
                .contains("Updated Release Op")
        );

        // 5. DELETE /api/personas/release-operator SUCCEEDS even though `release-operator` is a
        //    built-in ID, because the only loaded workflow (`custom-spike-v2`) does not reference it!
        let del_resp = app
            .clone()
            .oneshot(
                Request::delete("/api/personas/release-operator")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::OK);
        assert!(!p_disk_path.exists());

        // 6. Creating & trying to delete `staff-explorer` (which IS referenced by `custom-spike-v2`)
        //    returns 409 Conflict!
        let mut explorer = p.clone();
        explorer.id = "staff-explorer".into();
        let _ = app
            .clone()
            .oneshot(
                Request::post("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_string(&explorer).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let del_protected = app
            .oneshot(
                Request::delete("/api/personas/staff-explorer")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_protected.status(), StatusCode::CONFLICT);

        let _ = fs::remove_dir_all(&dir);
    }
}
