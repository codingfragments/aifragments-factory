use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use factory_domain::{
    HarnessProfile, HarnessTypeConfig, PluginKind, PluginProfileConfig, ResolvedPersona,
    WorkflowSpecV2, validate_and_normalize_harness_profile,
    validate_and_normalize_harness_type_config, validate_plugin_profile_config,
};
use factory_engine::{BUILTIN_WORKFLOW_YAMLS, load_workflows_from_dir, load_workflows_with_paths};
use factory_store::FactoryStore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::lifecycle::{self, ProcessIdentity};
use crate::state::default_live_personas;

pub const CONFIG_MANIFEST_FILE: &str = "config.yaml";
pub const CONFIG_SCHEMA_VERSION: u32 = 1;
pub const WORKFLOWS_SUBDIR: &str = "workflows";
pub const PERSONAS_SUBDIR: &str = "personas";
pub const HARNESSES_SUBDIR: &str = "harnesses";
pub const HARNESS_TYPES_SUBDIR: &str = "harness-types";
pub const PLUGINS_SUBDIR: &str = "plugins";
pub const DEFAULT_DB_FILENAME: &str = "state.db";
pub const DEFAULT_WORK_SUBDIR: &str = "work";

pub const CONFIG_DIR_LOCK_FILE: &str = ".factory-daemon.lock";

const DEFAULT_GITIGNORE: &str = "\
# Runtime state (keep config.yaml, workflows/, and personas/ in Git)
state.db
state.db-wal
state.db-shm
auth.db
auth.db-wal
auth.db-shm
work/
factoryd.log
factoryd.pid.json
factoryd.pid.json.lock
.factory-daemon.lock
";

/// Exclusive OS-backed ownership lock for a config/data directory (`<config-dir>/.factory-daemon.lock`).
/// Held by EVERY live daemon (foreground `run`, custom `--pid-file`, and background `start`) and
/// acquired exclusively during legacy directory bootstrap so a live foreground daemon can never
/// race a legacy `factory config update`.
pub struct ConfigDirLock {
    lock_file: File,
}

impl ConfigDirLock {
    pub fn acquire(config_dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(config_dir)
            .map_err(|e| format!("failed to create {}: {e}", config_dir.display()))?;
        let lock_path = config_dir.join(CONFIG_DIR_LOCK_FILE);
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("failed to open {}: {e}", lock_path.display()))?;
        match lock_file.try_lock() {
            Ok(()) => Ok(Self { lock_file }),
            Err(fs::TryLockError::WouldBlock) => Err(format!(
                "another factoryd instance or config bootstrap is currently active for `{}` (lock held on {}) — stop it first (`factory daemon stop`) before running `factory config update`",
                config_dir.display(),
                lock_path.display()
            )),
            Err(err) => Err(format!("failed to lock {}: {err}", lock_path.display())),
        }
    }
}

impl Drop for ConfigDirLock {
    fn drop(&mut self) {
        let _ = self.lock_file.unlock();
    }
}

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
    /// Optional Global Factory Default Harness Profile ID persisted alongside `state.db`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_harness_id: Option<String>,
    /// SHA-256 digests of unmodified built-in workflow files written by `config init`/`config update`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub managed_workflow_hashes: BTreeMap<String, String>,
    /// SHA-256 digests of unmodified built-in persona files written by `config init`/`config update`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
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
            default_harness_id: None,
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
    if p.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!(
            "config.yaml `{field}` (`{trimmed}`) must not contain `..` traversal components"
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

pub fn validate_safe_identifier(id: &str, field: &str) -> Result<(), String> {
    factory_domain::validate_safe_domain_id(id, field)
}

pub fn is_valid_http_url(raw: &str) -> bool {
    factory_domain::is_valid_credential_free_http_url(raw)
}

/// Canonical persona validator & normalizer delegating to `factory_domain::validate_and_normalize_persona_domain`
/// (ensuring 100% validation parity across HTTP CRUD, YAML disk loaders, and bundle imports).
pub fn validate_and_normalize_persona(persona: ResolvedPersona) -> Result<ResolvedPersona, String> {
    factory_domain::validate_and_normalize_persona_domain(persona, false)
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

pub fn harnesses_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(HARNESSES_SUBDIR)
}

pub fn harness_types_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(HARNESS_TYPES_SUBDIR)
}

pub fn plugins_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(PLUGINS_SUBDIR)
}

/// Load and validate all declarative `*.yaml`/`*.yml` plugin profile files inside
/// `<config_dir>/plugins/` (Phase D6).
///
/// Security invariants:
/// - Rejects symlinked `plugins/` directory or symlinked YAML files (`symlink_metadata`).
/// - Bounds each file to 64 KiB before parsing.
/// - Validates IDs, env variable names (forbidding `LD_PRELOAD`/`DYLD_*`/`NODE_OPTIONS`/etc.),
///   and rejects duplicate IDs or multiple `default: true` profiles of the same `PluginKind`.
pub const MAX_PLUGIN_YAML_BYTES: u64 = 64 * 1024;

/// A validated plugin profile loaded from `<config_dir>/plugins/` together with its verified
/// filename and EXACT verbatim on-disk bytes (so rollback restores comments & formatting intact!).
#[derive(Debug, Clone)]
pub struct LoadedPluginFile {
    pub config: PluginProfileConfig,
    pub filename: String,
    pub raw_bytes: Vec<u8>,
}

/// Kernel-pinned handle to `<config_dir>/plugins/` retained across the ENTIRE inspection,
#[cfg(unix)]
fn clear_posix_errno() -> bool {
    #[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
    {
        unsafe {
            *libc::__error() = 0;
        }
        true
    }
    #[cfg(any(target_os = "linux", target_os = "dragonfly"))]
    {
        unsafe {
            *libc::__errno_location() = 0;
        }
        true
    }
    #[cfg(any(target_os = "android", target_os = "netbsd", target_os = "openbsd"))]
    {
        unsafe {
            *libc::__errno() = 0;
        }
        true
    }
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "android",
        target_os = "netbsd",
        target_os = "openbsd"
    )))]
    {
        false
    }
}

/// publication, deletion, and rollback lifecycle of a CRUD transaction (Phase D6 P1 #3 & #4)!
pub struct PinnedPluginsDir {
    dir_path: PathBuf,
    #[cfg(unix)]
    fd: File,
}

impl PinnedPluginsDir {
    /// Open an existing `<config_dir>/plugins/` directory pinned via `O_DIRECTORY | O_NOFOLLOW`
    /// (`Ok(None)` strictly on `NotFound`).
    pub fn open_existing(config_dir: &Path) -> Result<Option<Self>, String> {
        let dir = plugins_dir(config_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut opts = OpenOptions::new();
            opts.read(true);
            opts.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
            match opts.open(&dir) {
                Ok(fd) => Ok(Some(Self { dir_path: dir, fd })),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(err) => Err(format!(
                    "refusing or unable to open plugin directory `{}` without following symlinks: {err}",
                    dir.display()
                )),
            }
        }
        #[cfg(not(unix))]
        {
            let dir_meta = match fs::symlink_metadata(&dir) {
                Ok(m) => m,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(err) => {
                    return Err(format!(
                        "failed to inspect plugin directory `{}`: {err}",
                        dir.display()
                    ));
                }
            };
            if dir_meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing to load plugin profiles from symlinked directory `{}`",
                    dir.display()
                ));
            }
            if !dir_meta.is_dir() {
                return Err(format!(
                    "plugin config path `{}` exists and is not a directory",
                    dir.display()
                ));
            }
            Ok(Some(Self { dir_path: dir }))
        }
    }

    /// Open (creating if absent) `<config_dir>/plugins/` pinned via `O_DIRECTORY | O_NOFOLLOW`.
    pub fn open_or_create(config_dir: &Path) -> Result<Self, String> {
        let dir = plugins_dir(config_dir);
        if !dir.exists() {
            fs::create_dir_all(&dir)
                .map_err(|e| format!("failed to create plugins dir `{}`: {e}", dir.display()))?;
        }
        Self::open_existing(config_dir)?.ok_or_else(|| {
            format!(
                "plugins directory `{}` disappeared immediately after creation",
                dir.display()
            )
        })
    }

    /// Enumerate YAML entries directly from the pinned directory descriptor (using `fdopendir(dup(fd))`
    /// and `fstatat(self.fd, ..., AT_SYMLINK_NOFOLLOW)` on Unix so enumeration and `openat` always
    /// refer to the EXACT same kernel directory inode!).
    fn list_yaml_filenames(&self) -> Result<Vec<String>, String> {
        #[cfg(unix)]
        {
            use std::ffi::CStr;
            use std::os::unix::io::AsRawFd;

            let dup_fd = unsafe { libc::dup(self.fd.as_raw_fd()) };
            if dup_fd < 0 {
                return Err(format!(
                    "dup() failed on pinned plugins dir `{}`: {}",
                    self.dir_path.display(),
                    std::io::Error::last_os_error()
                ));
            }
            unsafe {
                libc::lseek(dup_fd, 0, libc::SEEK_SET);
            }
            let dirp = unsafe { libc::fdopendir(dup_fd) };
            if dirp.is_null() {
                let err = std::io::Error::last_os_error();
                unsafe {
                    libc::close(dup_fd);
                }
                return Err(format!(
                    "fdopendir() failed on `{}`: {err}",
                    self.dir_path.display()
                ));
            }

            let mut file_names = Vec::new();
            let mut scan_err: Option<String> = None;
            loop {
                // POSIX requires resetting errno to 0 before calling `readdir()` to distinguish
                // clean EOF (`NULL` with errno == 0) from a directory read error (Phase D6 P2).
                // On any unlisted Unix target where errno wasn't reset, treat NULL as EOF rather
                // than failing on stale errno.
                let errno_cleared = clear_posix_errno();
                let ent = unsafe { libc::readdir(dirp) };
                if ent.is_null() {
                    if errno_cleared {
                        let err = std::io::Error::last_os_error();
                        if err.raw_os_error().unwrap_or(0) != 0 {
                            scan_err = Some(format!(
                                "readdir() failed on `{}`: {err}",
                                self.dir_path.display()
                            ));
                        }
                    }
                    break;
                }
                let c_name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
                let Ok(name_str) = c_name.to_str() else {
                    scan_err = Some(format!(
                        "non-UTF-8 plugin filename in `{}`",
                        self.dir_path.display()
                    ));
                    break;
                };
                if name_str == "." || name_str == ".." {
                    continue;
                }
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                let rc = unsafe {
                    libc::fstatat(
                        self.fd.as_raw_fd(),
                        c_name.as_ptr(),
                        &mut st,
                        libc::AT_SYMLINK_NOFOLLOW,
                    )
                };
                if rc != 0 {
                    scan_err = Some(format!(
                        "fstatat failed on `{}`: {}",
                        self.dir_path.join(name_str).display(),
                        std::io::Error::last_os_error()
                    ));
                    break;
                }
                let ftype = st.st_mode & libc::S_IFMT;
                if ftype == libc::S_IFLNK {
                    scan_err = Some(format!(
                        "refusing to load symlinked plugin config `{}`",
                        self.dir_path.join(name_str).display()
                    ));
                    break;
                }
                if ftype != libc::S_IFREG {
                    continue;
                }
                let is_yaml = Path::new(name_str)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| {
                        e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml")
                    });
                if is_yaml {
                    file_names.push(name_str.to_string());
                }
            }
            unsafe {
                libc::closedir(dirp);
            }
            if let Some(err) = scan_err {
                return Err(err);
            }
            file_names.sort();
            Ok(file_names)
        }
        #[cfg(not(unix))]
        {
            let mut file_names = Vec::new();
            let entries = fs::read_dir(&self.dir_path)
                .map_err(|e| format!("failed to read {}: {e}", self.dir_path.display()))?;
            for entry in entries {
                let entry = entry.map_err(|e| {
                    format!("failed to read entry in {}: {e}", self.dir_path.display())
                })?;
                let path = entry.path();
                let meta = fs::symlink_metadata(&path)
                    .map_err(|e| format!("failed to stat {}: {e}", path.display()))?;
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "refusing to load symlinked plugin config `{}`",
                        path.display()
                    ));
                }
                if !meta.is_file() {
                    continue;
                }
                let is_yaml = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                    e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml")
                });
                if is_yaml {
                    let fname = entry.file_name().into_string().map_err(|_| {
                        format!("non-UTF-8 plugin filename in `{}`", self.dir_path.display())
                    })?;
                    file_names.push(fname);
                }
            }
            file_names.sort();
            Ok(file_names)
        }
    }

    /// Load and validate all YAML profiles via THIS pinned directory handle, retaining each
    /// file's exact verbatim raw bytes for lossless rollback!
    pub fn load_profiles(&self) -> Result<Vec<LoadedPluginFile>, String> {
        use std::io::Read;
        let file_names = self.list_yaml_filenames()?;
        let mut out = Vec::with_capacity(file_names.len());
        let mut seen_ids = BTreeSet::new();
        let mut default_pr_id: Option<String> = None;
        let mut default_tracker_id: Option<String> = None;

        for fname in file_names {
            let display_path = self.dir_path.join(&fname);
            #[cfg(unix)]
            let file = {
                use std::ffi::CString;
                use std::os::unix::io::{AsRawFd, FromRawFd};
                let c_name = CString::new(fname.as_str()).map_err(|_| {
                    format!(
                        "plugin filename `{}` contains NUL byte",
                        display_path.display()
                    )
                })?;
                let raw_fd = unsafe {
                    libc::openat(
                        self.fd.as_raw_fd(),
                        c_name.as_ptr(),
                        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
                    )
                };
                if raw_fd < 0 {
                    let err = std::io::Error::last_os_error();
                    return Err(format!(
                        "failed to open plugin profile `{}` via pinned directory handle: {err}",
                        display_path.display()
                    ));
                }
                unsafe { File::from_raw_fd(raw_fd) }
            };
            #[cfg(not(unix))]
            let file = OpenOptions::new()
                .read(true)
                .open(&display_path)
                .map_err(|e| {
                    format!(
                        "failed to open plugin profile `{}`: {e}",
                        display_path.display()
                    )
                })?;

            let fd_meta = file.metadata().map_err(|e| {
                format!(
                    "failed to fstat plugin profile `{}`: {e}",
                    display_path.display()
                )
            })?;
            if !fd_meta.is_file() {
                return Err(format!(
                    "refusing non-regular plugin profile `{}`",
                    display_path.display()
                ));
            }
            let mut bytes = Vec::new();
            file.take(MAX_PLUGIN_YAML_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| {
                    format!(
                        "failed to read plugin profile `{}`: {e}",
                        display_path.display()
                    )
                })?;
            if (bytes.len() as u64) > MAX_PLUGIN_YAML_BYTES {
                return Err(format!(
                    "plugin profile `{}` exceeds {MAX_PLUGIN_YAML_BYTES}-byte limit",
                    display_path.display()
                ));
            }
            let raw = String::from_utf8(bytes.clone()).map_err(|_| {
                format!(
                    "plugin profile `{}` is not valid UTF-8",
                    display_path.display()
                )
            })?;
            let cfg: PluginProfileConfig = serde_yaml::from_str(&raw).map_err(|e| {
                format!(
                    "invalid YAML in plugin profile `{}`: {e}",
                    display_path.display()
                )
            })?;
            validate_plugin_profile_config(&cfg)
                .map_err(|e| format!("invalid plugin profile `{}`: {e}", display_path.display()))?;
            if !seen_ids.insert(cfg.id.clone()) {
                return Err(format!(
                    "duplicate plugin profile id `{}` in `{}`",
                    cfg.id,
                    display_path.display()
                ));
            }
            if cfg.enabled && cfg.default {
                match cfg.kind {
                    PluginKind::PrSensor => {
                        if let Some(ref prev) = default_pr_id {
                            return Err(format!(
                                "multiple enabled default pr_sensor plugin profiles (`{prev}` and `{}`)",
                                cfg.id
                            ));
                        }
                        default_pr_id = Some(cfg.id.clone());
                    }
                    PluginKind::Tracker => {
                        if let Some(ref prev) = default_tracker_id {
                            return Err(format!(
                                "multiple enabled default tracker plugin profiles (`{prev}` and `{}`)",
                                cfg.id
                            ));
                        }
                        default_tracker_id = Some(cfg.id.clone());
                    }
                }
            }
            out.push(LoadedPluginFile {
                config: cfg,
                filename: fname,
                raw_bytes: bytes,
            });
        }
        Ok(out)
    }

    /// Atomically write mode-0600 YAML strictly via THIS pinned directory descriptor!
    pub fn write_file_atomic_0600(
        &self,
        filename: &str,
        yaml_bytes: &[u8],
        create_exclusive: bool,
    ) -> Result<(), String> {
        if filename.is_empty()
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains('\0')
            || filename == "."
            || filename == ".."
        {
            return Err(format!("invalid plugin filename `{filename}`"));
        }
        if (yaml_bytes.len() as u64) > MAX_PLUGIN_YAML_BYTES {
            return Err(format!(
                "plugin profile `{filename}` ({} bytes) exceeds {MAX_PLUGIN_YAML_BYTES}-byte limit",
                yaml_bytes.len()
            ));
        }

        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::unix::io::{AsRawFd, FromRawFd};

            let tmp_name = format!(".plugin-{}.tmp", Uuid::new_v4().simple());
            let c_tmp = CString::new(tmp_name.as_str()).map_err(|e| e.to_string())?;
            let c_dest = CString::new(filename).map_err(|e| e.to_string())?;

            let tmp_fd = unsafe {
                libc::openat(
                    self.fd.as_raw_fd(),
                    c_tmp.as_ptr(),
                    libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
                    0o600 as libc::c_uint,
                )
            };
            if tmp_fd < 0 {
                let err = std::io::Error::last_os_error();
                return Err(format!(
                    "failed to create mode-0600 plugin temp file: {err}"
                ));
            }
            let mut tmp_file = unsafe { File::from_raw_fd(tmp_fd) };
            let write_res = (|| -> Result<(), String> {
                if unsafe { libc::fchmod(tmp_file.as_raw_fd(), 0o600) } != 0 {
                    return Err(format!(
                        "fchmod(0600) failed on plugin temp file: {}",
                        std::io::Error::last_os_error()
                    ));
                }
                tmp_file
                    .write_all(yaml_bytes)
                    .map_err(|e| format!("failed writing plugin YAML temp file: {e}"))?;
                tmp_file
                    .sync_all()
                    .map_err(|e| format!("failed syncing plugin YAML temp file: {e}"))?;
                Ok(())
            })();
            drop(tmp_file);

            if let Err(err) = write_res {
                unsafe {
                    libc::unlinkat(self.fd.as_raw_fd(), c_tmp.as_ptr(), 0);
                }
                return Err(err);
            }

            if create_exclusive {
                let link_rc = unsafe {
                    libc::linkat(
                        self.fd.as_raw_fd(),
                        c_tmp.as_ptr(),
                        self.fd.as_raw_fd(),
                        c_dest.as_ptr(),
                        0,
                    )
                };
                let link_err = if link_rc != 0 {
                    Some(std::io::Error::last_os_error())
                } else {
                    None
                };
                unsafe {
                    libc::unlinkat(self.fd.as_raw_fd(), c_tmp.as_ptr(), 0);
                }
                if let Some(err) = link_err {
                    return Err(if err.kind() == std::io::ErrorKind::AlreadyExists {
                        format!(
                            "plugin file `{filename}` already exists in `{}` — refusing to overwrite another profile",
                            self.dir_path.display()
                        )
                    } else {
                        format!("failed to publish new plugin profile `{filename}`: {err}")
                    });
                }
            } else {
                let ren_rc = unsafe {
                    libc::renameat(
                        self.fd.as_raw_fd(),
                        c_tmp.as_ptr(),
                        self.fd.as_raw_fd(),
                        c_dest.as_ptr(),
                    )
                };
                if ren_rc != 0 {
                    let err = std::io::Error::last_os_error();
                    unsafe {
                        libc::unlinkat(self.fd.as_raw_fd(), c_tmp.as_ptr(), 0);
                    }
                    return Err(format!(
                        "failed to replace plugin profile `{filename}`: {err}"
                    ));
                }
            }
            let _ = self.fd.sync_all();
            Ok(())
        }

        #[cfg(not(unix))]
        {
            let dest = self.dir_path.join(filename);
            if create_exclusive && dest.exists() {
                return Err(format!(
                    "plugin file `{filename}` already exists in `{}`",
                    self.dir_path.display()
                ));
            }
            write_file_atomic(&dest, yaml_bytes)
        }
    }

    /// Unlink a YAML file strictly via THIS pinned directory descriptor (`unlinkat` on Unix)!
    pub fn remove_file(&self, filename: &str) -> Result<(), String> {
        if filename.is_empty()
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains('\0')
            || filename == "."
            || filename == ".."
        {
            return Err(format!("invalid plugin filename `{filename}`"));
        }
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::unix::io::AsRawFd;
            let c_dest = CString::new(filename).map_err(|e| e.to_string())?;
            let rc = unsafe { libc::unlinkat(self.fd.as_raw_fd(), c_dest.as_ptr(), 0) };
            if rc != 0 {
                return Err(format!(
                    "failed to unlink plugin profile `{filename}`: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let _ = self.fd.sync_all();
            Ok(())
        }
        #[cfg(not(unix))]
        {
            fs::remove_file(self.dir_path.join(filename))
                .map_err(|e| format!("failed to remove plugin profile `{filename}`: {e}"))
        }
    }
}

pub fn load_config_plugin_profiles(config_dir: &Path) -> Result<Vec<PluginProfileConfig>, String> {
    let Some(pinned) = PinnedPluginsDir::open_existing(config_dir)? else {
        return Ok(Vec::new());
    };
    Ok(pinned
        .load_profiles()?
        .into_iter()
        .map(|f| f.config)
        .collect())
}

/// Serialize a validated `PluginProfileConfig` and enforce the `64 KiB` loader cap BEFORE any
/// filesystem mutation occurs (Phase D6 P1 #4).
pub fn serialize_plugin_profile_yaml_bounded(cfg: &PluginProfileConfig) -> Result<Vec<u8>, String> {
    validate_plugin_profile_config(cfg)?;
    let yaml = serde_yaml::to_string(cfg)
        .map_err(|e| format!("failed to serialize plugin profile `{}`: {e}", cfg.id))?;
    let bytes = yaml.into_bytes();
    if (bytes.len() as u64) > MAX_PLUGIN_YAML_BYTES {
        return Err(format!(
            "serialized plugin profile `{}` ({} bytes) exceeds {MAX_PLUGIN_YAML_BYTES}-byte limit",
            cfg.id,
            bytes.len()
        ));
    }
    Ok(bytes)
}

/// Load and validate all `*.yaml`/`*.yml` HarnessTypeConfig files inside `<config_dir>/harness-types/`.
pub fn load_config_harness_types(config_dir: &Path) -> Result<Vec<HarnessTypeConfig>, String> {
    let dir = harness_types_dir(config_dir);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    let entries =
        fs::read_dir(&dir).map_err(|e| format!("failed to read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read entry in {}: {e}", dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_yaml = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"));
        if is_yaml {
            paths.push(path);
        }
    }
    paths.sort();

    let mut out = Vec::with_capacity(paths.len());
    let mut seen = BTreeSet::new();
    for path in paths {
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let parsed: HarnessTypeConfig = serde_yaml::from_str(&raw)
            .map_err(|e| format!("invalid harness-type YAML {}: {e}", path.display()))?;
        let normalized = validate_and_normalize_harness_type_config(parsed)
            .map_err(|e| format!("invalid harness-type config in {}: {e}", path.display()))?;
        if !seen.insert(normalized.kind) {
            return Err(format!(
                "duplicate harness-type kind `{}` in {}",
                normalized.kind.slug(),
                path.display()
            ));
        }
        out.push(normalized);
    }
    Ok(out)
}

/// Locate the existing YAML file owning `kind` inside `<config_dir>/harness-types/` (preserving
/// `.yml` or custom filenames), or return canonical `<config_dir>/harness-types/<kind>.yaml` ONLY
/// if unoccupied. Rejects collisions when `<kind>.yaml` is already owned by a different kind.
pub fn resolve_harness_type_file_path(
    config_dir: &Path,
    kind: factory_domain::HarnessKind,
) -> Result<(PathBuf, bool), String> {
    let dir = harness_types_dir(config_dir);
    let canonical = dir.join(format!("{}.yaml", kind.slug()));
    if !dir.exists() {
        return Ok((canonical, false));
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    let entries =
        fs::read_dir(&dir).map_err(|e| format!("failed to read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read entry in {}: {e}", dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_yaml = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"));
        if is_yaml {
            paths.push(path);
        }
    }
    paths.sort();

    let mut matched: Option<PathBuf> = None;
    let mut canonical_owner: Option<factory_domain::HarnessKind> = None;
    for path in paths {
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let parsed: HarnessTypeConfig = serde_yaml::from_str(&raw)
            .map_err(|e| format!("invalid harness-type YAML {}: {e}", path.display()))?;
        if path == canonical {
            canonical_owner = Some(parsed.kind);
        }
        if parsed.kind == kind {
            if let Some(prev) = &matched {
                return Err(format!(
                    "duplicate harness-type `{}` found in both `{}` and `{}`",
                    kind.slug(),
                    prev.display(),
                    path.display()
                ));
            }
            matched = Some(path);
        }
    }
    if let Some(existing) = matched {
        return Ok((existing, true));
    }
    if let Some(other) = canonical_owner {
        return Err(format!(
            "cannot write `{}` for harness-type `{}`: file is already owned by `{}`",
            canonical.display(),
            kind.slug(),
            other.slug()
        ));
    }
    // Reject occupied canonical paths even on case-insensitive filesystems (e.g. `PI.YAML` owned by another kind).
    if canonical.exists() {
        return Err(format!(
            "cannot write `{}` for harness-type `{}`: destination path is already occupied on disk",
            canonical.display(),
            kind.slug()
        ));
    }
    Ok((canonical, false))
}

/// Compact only disk YAML, not the shared JSON/TypeScript contracts. Visit known
/// records rather than removing user-defined map entries (e.g. persona model chains).
fn settings_yaml(settings: &impl Serialize) -> Result<String, serde_yaml::Error> {
    use serde_yaml::Value;

    fn compact(record: &mut Value) {
        if let Some(fields) = record.as_mapping_mut() {
            fields.retain(|_, value| match value {
                Value::Null => false,
                Value::Sequence(items) => !items.is_empty(),
                Value::Mapping(entries) => !entries.is_empty(),
                _ => true,
            });
        }
    }

    let mut value = serde_yaml::to_value(settings)?;
    if let Some(allowlist) = value.get_mut("mcp_allowlist") {
        if let Some(Value::Sequence(servers)) = allowlist.get_mut("servers") {
            servers.iter_mut().for_each(compact);
        }
        compact(allowlist);
    }
    if let Some(refresh) = value.get_mut("catalog_refresh") {
        compact(refresh);
    }
    compact(&mut value);
    serde_yaml::to_string(&value)
}

/// Atomically write `<config_dir>/harness-types/<resolved_filename>` (preserving `.yml`/custom
/// filenames and rejecting collisions with unrelated kinds).
pub fn write_harness_type_yaml(
    config_dir: &Path,
    cfg: &HarnessTypeConfig,
) -> Result<PathBuf, String> {
    let dir = harness_types_dir(config_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    let (target, _) = resolve_harness_type_file_path(config_dir, cfg.kind)?;
    let yaml = settings_yaml(cfg).map_err(|e| {
        format!(
            "failed to serialize harness-type `{}`: {e}",
            cfg.kind.slug()
        )
    })?;
    write_file_atomic(&target, yaml.as_bytes())?;
    Ok(target)
}

/// Load and validate all `*.yaml`/`*.yml` Harness Profile files directly inside `<config_dir>/harnesses/`.
/// Returns `Ok(vec![])` if the directory does not exist yet.
pub fn load_config_harnesses(config_dir: &Path) -> Result<Vec<HarnessProfile>, String> {
    let dir = harnesses_dir(config_dir);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    let entries =
        fs::read_dir(&dir).map_err(|e| format!("failed to read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read entry in {}: {e}", dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_yaml = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"));
        if is_yaml {
            paths.push(path);
        }
    }
    paths.sort();

    let mut out = Vec::with_capacity(paths.len());
    let mut seen = BTreeSet::new();
    for path in paths {
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let parsed: HarnessProfile = serde_yaml::from_str(&raw)
            .map_err(|e| format!("invalid harness YAML {}: {e}", path.display()))?;
        let normalized = validate_and_normalize_harness_profile(parsed)
            .map_err(|e| format!("invalid harness profile in {}: {e}", path.display()))?;
        if !seen.insert(normalized.id.clone()) {
            return Err(format!(
                "duplicate harness profile id `{}` in {}",
                normalized.id,
                path.display()
            ));
        }
        out.push(normalized);
    }
    Ok(out)
}

/// Locate the existing YAML file owning `id` inside `<config_dir>/harnesses/` (preserving `.yml`
/// or custom filenames), or return canonical `<config_dir>/harnesses/<id>.yaml` ONLY if unoccupied.
/// Rejects collisions when `<id>.yaml` is already owned by a different embedded harness ID.
pub fn resolve_harness_file_path(config_dir: &Path, id: &str) -> Result<(PathBuf, bool), String> {
    let dir = harnesses_dir(config_dir);
    let canonical = dir.join(format!("{id}.yaml"));
    if !dir.exists() {
        return Ok((canonical, false));
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    let entries =
        fs::read_dir(&dir).map_err(|e| format!("failed to read {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read entry in {}: {e}", dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_yaml = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"));
        if is_yaml {
            paths.push(path);
        }
    }
    paths.sort();

    let mut matched: Option<PathBuf> = None;
    let mut canonical_owner: Option<String> = None;
    for path in paths {
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let parsed: HarnessProfile = serde_yaml::from_str(&raw)
            .map_err(|e| format!("invalid harness YAML {}: {e}", path.display()))?;
        let embedded_id = parsed.id.trim().to_string();
        if path == canonical {
            canonical_owner = Some(embedded_id.clone());
        }
        if embedded_id == id {
            if let Some(prev) = &matched {
                return Err(format!(
                    "duplicate harness id `{id}` found in both `{}` and `{}`",
                    prev.display(),
                    path.display()
                ));
            }
            matched = Some(path);
        }
    }

    if let Some(existing) = matched {
        return Ok((existing, true));
    }
    if let Some(other_id) = canonical_owner {
        return Err(format!(
            "cannot write `{}` for harness `{id}`: file is already owned by harness `{other_id}`",
            canonical.display()
        ));
    }
    if canonical.exists() {
        return Err(format!(
            "cannot write `{}` for harness `{id}`: destination path is already occupied on disk",
            canonical.display()
        ));
    }
    Ok((canonical, false))
}

/// Atomically write `<config_dir>/harnesses/<resolved_filename>` (preserving existing `.yml` or
/// custom filenames and rejecting collisions with unrelated IDs).
pub fn write_harness_profile_yaml(
    config_dir: &Path,
    profile: &HarnessProfile,
) -> Result<PathBuf, String> {
    let dir = harnesses_dir(config_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    let (target, _) = resolve_harness_file_path(config_dir, &profile.id)?;
    let yaml = settings_yaml(profile)
        .map_err(|e| format!("failed to serialize harness `{}`: {e}", profile.id))?;
    write_file_atomic(&target, yaml.as_bytes())?;
    Ok(target)
}

/// Remove the YAML file owning `id` inside `<config_dir>/harnesses/` (whether `.yaml`, `.yml`, or
/// custom-named) and propagate any filesystem failure.
pub fn remove_harness_profile_yaml(config_dir: &Path, id: &str) -> Result<(), String> {
    let (target, existed) = resolve_harness_file_path(config_dir, id)?;
    if existed && target.is_file() {
        fs::remove_file(&target)
            .map_err(|e| format!("failed to remove {}: {e}", target.display()))?;
    }
    Ok(())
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

/// Atomically update `default_harness_id` inside `<config-dir>/config.yaml` (when initialized).
pub fn write_manifest_default_harness(config_dir: &Path, harness_id: &str) -> Result<(), String> {
    if !is_initialized_config_dir(config_dir) {
        return Ok(());
    }
    let mut manifest = load_manifest(config_dir)?;
    manifest.default_harness_id = Some(harness_id.to_string());
    manifest.updated_at_ms = chrono::Utc::now().timestamp_millis();
    let yaml = serde_yaml::to_string(&manifest)
        .map_err(|e| format!("failed to serialize config.yaml: {e}"))?;
    let path = manifest_path(config_dir);
    let seq = TMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = config_dir.join(format!(".config.yaml.{}.{seq}.tmp", std::process::id()));
    fs::write(&tmp, yaml).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!(
            "failed to rename {} -> {}: {e}",
            tmp.display(),
            path.display()
        )
    })?;
    Ok(())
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

fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
}

/// Crash-durable atomic file replacement: exclusive temp-file creation (`create_new`),
/// full write + `sync_all`, error cleanup on all failure paths, atomic `rename`, and parent-dir sync.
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
    let nonce = Uuid::new_v4().simple();
    let tmp = path.with_file_name(format!(".{fname}.tmp.{}.{seq}.{nonce}", std::process::id()));

    let write_res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("failed to create temp file {}: {e}", tmp.display()))?;
        f.write_all(content)
            .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("failed to sync {}: {e}", tmp.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to rename {} -> {}: {err}",
            tmp.display(),
            path.display()
        ));
    }
    sync_parent_dir(path);
    Ok(())
}

pub fn serialize_persona_yaml(persona: &ResolvedPersona) -> Result<String, String> {
    settings_yaml(persona)
        .map_err(|e| format!("failed to serialize persona `{}` to YAML: {e}", persona.id))
}

/// Resolve a non-colliding YAML path for `id` inside `dir`: returns the existing indexed file path
/// if `id` already lives on disk (honoring `.yml` / renamed files), or `<dir>/<id>.yaml` ONLY if
/// that canonical filename is not already occupied on disk by an unrelated record.
fn resolve_non_colliding_yaml_path(
    dir: &Path,
    kind: &str,
    id: &str,
    existing_paths: &BTreeMap<String, PathBuf>,
) -> Result<(PathBuf, bool), String> {
    if let Some(existing) = existing_paths.get(id) {
        return Ok((existing.clone(), true));
    }
    let canonical = dir.join(format!("{id}.yaml"));
    if canonical.exists() {
        return Err(format!(
            "cannot write {kind} `{id}` to `{}`: file already exists and belongs to a different {kind} ID (rename or remove it first)",
            canonical.display()
        ));
    }
    Ok((canonical, false))
}

/// Resolve the existing YAML path for `persona_id` (honoring `.yml` or custom filenames),
/// or return the canonical `<config_dir>/personas/<persona_id>.yaml` path ONLY if unoccupied.
pub fn resolve_persona_file_path(
    config_dir: &Path,
    persona_id: &str,
) -> Result<(PathBuf, bool), String> {
    validate_safe_identifier(persona_id, "persona_id")?;
    let p_dir = personas_dir(config_dir);
    let indexed: BTreeMap<String, PathBuf> = load_personas_with_paths(&p_dir)?
        .into_iter()
        .map(|(p, path)| (p.id, path))
        .collect();
    resolve_non_colliding_yaml_path(&p_dir, "persona", persona_id, &indexed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreatePersonaFileError {
    Conflict(String),
    Io(String),
}

/// Crash-durable **create-only** atomic file publication: writes + `sync_all`s an exclusive temp
/// file, then links it to `path` via `fs::hard_link` (strictly non-replacing `EEXIST`, closing any
/// TOCTOU window against externally created files), removes the temp name, and syncs the parent dir.
fn write_file_create_new(path: &Path, content: &[u8]) -> Result<(), CreatePersonaFileError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            CreatePersonaFileError::Io(format!(
                "failed to create directory {}: {e}",
                parent.display()
            ))
        })?;
    }
    let seq = TMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("factory-config");
    let nonce = Uuid::new_v4().simple();
    let tmp = path.with_file_name(format!(".{fname}.tmp.{}.{seq}.{nonce}", std::process::id()));

    let write_res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("failed to create temp file {}: {e}", tmp.display()))?;
        f.write_all(content)
            .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("failed to sync {}: {e}", tmp.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(CreatePersonaFileError::Io(err));
    }

    let link_res = fs::hard_link(&tmp, path);
    let _ = fs::remove_file(&tmp);
    match link_res {
        Ok(()) => {
            sync_parent_dir(path);
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(CreatePersonaFileError::Conflict(format!(
                "refusing to overwrite concurrently created file `{}`",
                path.display()
            )))
        }
        Err(err) => Err(CreatePersonaFileError::Io(format!(
            "failed to publish new file {}: {err}",
            path.display()
        ))),
    }
}

/// Create-only persona YAML publication used by `POST /api/personas`: rejects any pre-existing
/// same-ID file (regardless of filename) AND publishes the canonical file without replacement.
pub fn create_persona_file_exclusive(
    config_dir: &Path,
    persona: &ResolvedPersona,
) -> Result<PathBuf, CreatePersonaFileError> {
    validate_safe_identifier(&persona.id, "persona.id").map_err(CreatePersonaFileError::Io)?;
    let (path, existed) = resolve_persona_file_path(config_dir, &persona.id)
        .map_err(CreatePersonaFileError::Conflict)?;
    if existed {
        return Err(CreatePersonaFileError::Conflict(format!(
            "persona `{}` already exists on disk at `{}` — restart the daemon to sync it or update/remove that file first",
            persona.id,
            path.display()
        )));
    }
    let yaml = serialize_persona_yaml(persona).map_err(CreatePersonaFileError::Io)?;
    write_file_create_new(&path, yaml.as_bytes())?;
    Ok(path)
}

pub fn write_persona_file_atomic(
    config_dir: &Path,
    persona: &ResolvedPersona,
) -> Result<PathBuf, String> {
    validate_safe_identifier(&persona.id, "persona.id")?;
    let (path, _) = resolve_persona_file_path(config_dir, &persona.id)?;
    let yaml = serialize_persona_yaml(persona)?;
    write_file_atomic(&path, yaml.as_bytes())?;
    Ok(path)
}

/// Stage-remove the on-disk YAML file for `persona_id` (matching by embedded ID regardless
/// of `.yaml`/`.yml`/custom filename). Returns the staged temp backup path if a file existed
/// so the caller can either finalize removal or restore it on rollback.
pub fn stage_remove_persona_file(
    config_dir: &Path,
    persona_id: &str,
) -> Result<Option<(PathBuf, PathBuf)>, String> {
    let (path, existed) = resolve_persona_file_path(config_dir, persona_id)?;
    if !existed {
        return Ok(None);
    }
    let seq = TMP_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("persona.yaml");
    let nonce = Uuid::new_v4().simple();
    let staged = path.with_file_name(format!(".{fname}.del.{}.{seq}.{nonce}", std::process::id()));
    fs::rename(&path, &staged)
        .map_err(|e| format!("failed to stage removal of {}: {e}", path.display()))?;
    sync_parent_dir(&path);
    Ok(Some((path, staged)))
}

pub fn finalize_staged_removal(staged: &Path) {
    let _ = fs::remove_file(staged);
    sync_parent_dir(staged);
}

pub fn restore_staged_removal(original: &Path, staged: &Path) -> Result<(), String> {
    fs::rename(staged, original).map_err(|e| {
        format!(
            "failed to restore staged file {} -> {}: {e}",
            staged.display(),
            original.display()
        )
    })?;
    sync_parent_dir(original);
    Ok(())
}

/// Load and strictly validate all `*.yaml` / `*.yml` persona files from `<config-dir>/personas/`
/// in deterministic sorted filename order, returning each persona alongside its source path.
pub fn load_personas_with_paths(dir: &Path) -> Result<Vec<(ResolvedPersona, PathBuf)>, String> {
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
        let parsed: ResolvedPersona = serde_yaml::from_str(&raw)
            .map_err(|e| format!("invalid persona YAML in {}: {e}", path.display()))?;
        let persona = validate_and_normalize_persona(parsed)
            .map_err(|e| format!("invalid persona in {}: {e}", path.display()))?;
        if !seen_ids.insert(persona.id.clone()) {
            return Err(format!(
                "duplicate persona id `{}` in {}",
                persona.id,
                path.display()
            ));
        }
        out.push((persona, path));
    }
    Ok(out)
}

/// Load and strictly validate all `*.yaml` / `*.yml` persona files from `<config-dir>/personas/`.
pub fn load_personas_from_dir(dir: &Path) -> Result<Vec<ResolvedPersona>, String> {
    Ok(load_personas_with_paths(dir)?
        .into_iter()
        .map(|(p, _)| p)
        .collect())
}

/// Load workflows strictly from an initialized `<config-dir>/workflows/`.
pub fn load_config_workflows(config_dir: &Path) -> Result<Vec<(WorkflowSpecV2, String)>, String> {
    load_workflows_from_dir(&workflows_dir(config_dir)).map_err(|e| e.to_string())
}

/// Check synchronously whether a live `factoryd` is currently active for `config_dir`.
fn running_daemon_pid_for_dir(config_dir: &Path) -> Result<Option<u32>, String> {
    let pid_file = lifecycle::default_pid_file_in(config_dir);
    let Some(info) = lifecycle::read_pid_file(&pid_file)? else {
        return Ok(None);
    };
    match lifecycle::verify_daemon_identity(&info) {
        ProcessIdentity::Matches => Ok(Some(info.pid)),
        ProcessIdentity::Unknown(reason) => Err(format!(
            "cannot verify whether factoryd pid {} in {} is running ({reason}); stop it before bootstrapping config",
            info.pid,
            config_dir.display()
        )),
        ProcessIdentity::NotRunning | ProcessIdentity::Mismatch(_) => Ok(None),
    }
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
    fs::create_dir_all(plugins_dir(config_dir))
        .map_err(|e| format!("failed to create plugins dir: {e}"))?;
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
            let persona = validate_and_normalize_persona(persona)?;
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

    let builtin_workflows: BTreeMap<&str, &str> = BUILTIN_WORKFLOW_YAMLS.iter().copied().collect();
    let builtin_personas: Vec<ResolvedPersona> = default_live_personas()
        .into_iter()
        .map(validate_and_normalize_persona)
        .collect::<Result<Vec<_>, _>>()?;
    let builtin_persona_ids: BTreeSet<&str> =
        builtin_personas.iter().map(|p| p.id.as_str()).collect();
    let only_set: BTreeSet<String> = opts
        .only
        .iter()
        .flat_map(|s| s.split(','))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    // P1 #4: Explicitly passed `--only ""` or `--only ","` MUST fail instead of widening to all defaults!
    if !opts.only.is_empty() && only_set.is_empty() {
        return Err("`--only` filter was provided but contained no non-empty built-in IDs".into());
    }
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
    // P1 #1: Acquire the cross-process `ConfigDirLock` for EVERY mutating `config update`
    // (both initialized AND legacy directories) BEFORE snapshotting files or SQLite, while
    // keeping `--dry-run` strictly lock-free & read-only.
    let _update_lock: Option<ConfigDirLock> = if !opts.dry_run {
        if let Some(pid) = running_daemon_pid_for_dir(config_dir)? {
            return Err(format!(
                "factoryd (pid={pid}) is currently running for `{}` — stop it first (`factory daemon stop`), run `factory config update`, then restart (`factory up`)",
                config_dir.display()
            ));
        }
        Some(ConfigDirLock::acquire(config_dir)?)
    } else {
        None
    };

    let (mut manifest, bootstrapped_manifest) = if is_initialized_config_dir(config_dir) {
        (load_manifest(config_dir)?, false)
    } else {
        // P1 #6: Never bootstrap a legacy directory with partial scope flags or `--only`,
        // which would write `config.yaml` with an empty `workflows/` dir and hide the existing catalog!
        if !all_scopes || !only_set.is_empty() {
            return Err(format!(
                "legacy directory `{}` has no `config.yaml` yet — run a full `factory config update` (without --workflows/--personas/--migrate/--only) first to bootstrap workflows, personas, and manifest safely",
                config_dir.display()
            ));
        }
        (ConfigManifest::new(now_ms), true)
    };

    let db_path = manifest.resolved_db_path(config_dir)?;
    // P1 #4: Reject manifest `db_path` aliasing `auth.db` BEFORE inspecting or opening SQLite!
    crate::cli::ensure_distinct_state_and_auth_paths(
        &db_path,
        &config_dir.join(factory_store::auth::AUTH_DB_FILENAME),
    )?;
    let db_schema_before = FactoryStore::inspect_schema_version_readonly(&db_path)
        .map_err(|e| format!("failed to inspect {}: {e}", db_path.display()))?;
    let latest_version = FactoryStore::latest_schema_version();
    let migrations_needed = db_schema_before.is_none_or(|v| v < latest_version);

    // P2 #9: Never run implicit unannounced schema migrations when `--personas` is selected without `--migrate`.
    if do_personas && !do_migrate && migrations_needed {
        return Err(format!(
            "SQLite store `{}` requires schema migration (v{} -> v{latest_version}) before syncing personas — run `factory config update --migrate` or a full `factory config update`",
            db_path.display(),
            db_schema_before.unwrap_or(0)
        ));
    }

    // P1 #3: Build validated ID-to-path indices across `.yaml`/`.yml`/renamed files BEFORE planning writes!
    let wf_dir = workflows_dir(config_dir);
    let existing_wf_paths: BTreeMap<String, PathBuf> = if do_workflows {
        load_workflows_with_paths(&wf_dir)
            .map_err(|e| {
                format!(
                    "failed to index existing workflows in {}: {e}",
                    wf_dir.display()
                )
            })?
            .into_iter()
            .map(|(spec, _, path)| (spec.id, path))
            .collect()
    } else {
        BTreeMap::new()
    };

    let p_dir = personas_dir(config_dir);
    let existing_persona_paths: BTreeMap<String, PathBuf> = if do_personas {
        load_personas_with_paths(&p_dir)?
            .into_iter()
            .map(|(p, path)| (p.id, path))
            .collect()
    } else {
        BTreeMap::new()
    };

    // P1 #1 & #2: Propagate read/deserialization/validation errors BEFORE any mutation!
    let existing_db_personas: BTreeMap<String, ResolvedPersona> = if do_personas && db_path.exists()
    {
        read_and_validate_personas_from_db_readonly(&db_path)?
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
            let (path, existed) =
                resolve_non_colliding_yaml_path(&wf_dir, "workflow", id, &existing_wf_paths)?;
            let new_hash = sha256_hex(builtin_yaml);
            let (action, detail) = if !existed {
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
            let (path, existed) = resolve_non_colliding_yaml_path(
                &p_dir,
                "persona",
                &persona.id,
                &existing_persona_paths,
            )?;
            let builtin_yaml = serialize_persona_yaml(persona)?;
            let new_hash = sha256_hex(&builtin_yaml);

            let (action, detail) = if !existed {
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
                        false,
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

        // P1 #6: Retryably export any custom (non-built-in) DB persona that has no file on disk yet
        // (regardless of whether `bootstrapped_manifest` is true!), failing cleanly on filename collision.
        if only_set.is_empty() {
            for (db_id, db_persona) in &existing_db_personas {
                if builtin_persona_ids.contains(db_id.as_str())
                    || existing_persona_paths.contains_key(db_id)
                {
                    continue;
                }
                validate_safe_identifier(db_id, "persona.id")?;
                let (path, _) = resolve_non_colliding_yaml_path(
                    &p_dir,
                    "persona",
                    db_id,
                    &existing_persona_paths,
                )?;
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

        // P2 #4: Detect case-insensitive destination filename collisions across all planned persona
        // writes (e.g. SQLite rows `Alice` and `alice` on macOS/Windows filesystems) BEFORE writing!
        let mut planned_lower_paths = BTreeSet::new();
        for (path, persona, _, write_file, _) in &pending_persona_writes {
            if !*write_file {
                continue;
            }
            let lower_key = path.to_string_lossy().to_ascii_lowercase();
            if !planned_lower_paths.insert(lower_key) {
                return Err(format!(
                    "conflicting persona export destination `{}` for persona `{}` (case-insensitive filename collision with another planned persona write)",
                    path.display(),
                    persona.id
                ));
            }
        }
    }

    let mut db_schema_after = db_schema_before.unwrap_or(0);
    let mut migrations_applied = false;

    if !opts.dry_run {
        fs::create_dir_all(&wf_dir).map_err(|e| format!("failed to create workflows dir: {e}"))?;
        fs::create_dir_all(&p_dir).map_err(|e| format!("failed to create personas dir: {e}"))?;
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
    let wf_indexed: BTreeMap<String, PathBuf> =
        match load_workflows_with_paths(&workflows_dir(config_dir)) {
            Ok(wfs) => wfs
                .into_iter()
                .map(|(spec, _, path)| (spec.id, path))
                .collect(),
            Err(err) => {
                workflow_errors.push(err.to_string());
                BTreeMap::new()
            }
        };
    let workflows_count = wf_indexed.len();

    let mut persona_errors = Vec::new();
    let persona_indexed: BTreeMap<String, PathBuf> =
        match load_personas_with_paths(&personas_dir(config_dir)) {
            Ok(ps) => ps.into_iter().map(|(p, path)| (p.id, path)).collect(),
            Err(err) => {
                persona_errors.push(err);
                BTreeMap::new()
            }
        };
    let personas_file_count = persona_indexed.len();

    let mut missing_builtin_workflows = Vec::new();
    let mut outdated_builtin_workflows = Vec::new();
    let mut modified_builtin_workflows = Vec::new();
    let mut missing_builtin_personas = Vec::new();
    let mut outdated_builtin_personas = Vec::new();
    let mut modified_builtin_personas = Vec::new();

    if initialized {
        let managed_wf = manifest_opt.as_ref().map(|m| &m.managed_workflow_hashes);
        for (id, builtin_yaml) in BUILTIN_WORKFLOW_YAMLS {
            let new_hash = sha256_hex(builtin_yaml);
            let Some(path) = wf_indexed.get(*id) else {
                missing_builtin_workflows.push((*id).to_string());
                continue;
            };
            if let Ok(raw) = fs::read_to_string(path) {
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
            let persona = validate_and_normalize_persona(persona)?;
            let builtin_yaml = serialize_persona_yaml(&persona)?;
            let new_hash = sha256_hex(&builtin_yaml);
            let Some(path) = persona_indexed.get(&persona.id) else {
                missing_builtin_personas.push(persona.id);
                continue;
            };
            if let Ok(raw) = fs::read_to_string(path) {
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

fn read_and_validate_personas_from_db_readonly(
    db_path: &Path,
) -> Result<BTreeMap<String, ResolvedPersona>, String> {
    let personas = FactoryStore::list_personas_readonly(db_path)
        .map_err(|e| format!("failed to read personas from {}: {e}", db_path.display()))?;
    let mut map = BTreeMap::new();
    for p in personas {
        // P2 #6: Validate the original stored ID BEFORE trimming/normalization so rows like
        // `"alice "` fail loudly instead of silently collapsing into `"alice"`.
        validate_safe_identifier(&p.id, "persona.id")
            .map_err(|e| format!("invalid persona id stored in {}: {e}", db_path.display()))?;
        let validated = validate_and_normalize_persona(p)
            .map_err(|e| format!("invalid persona stored in {}: {e}", db_path.display()))?;
        if map.insert(validated.id.clone(), validated).is_some() {
            return Err(format!(
                "duplicate normalized persona id found in {}",
                db_path.display()
            ));
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use factory_domain::{McpAllowlist, McpServerSpec, ModelSpec, ThinkingLevel};
    use factory_harness::PiHarnessAdapter;
    use factory_mux::RexAdapter;
    use factory_transport::LocalTransport;
    use tower::ServiceExt;

    fn assert_clean_yaml<T: std::fmt::Debug + PartialEq + serde::de::DeserializeOwned>(
        value: &T,
        yaml: &str,
    ) {
        for token in [": null", ": []", ": {}"] {
            assert!(!yaml.contains(token), "{yaml}");
        }
        assert_eq!(&serde_yaml::from_str::<T>(yaml).unwrap(), value);
    }

    #[test]
    fn sparse_manifest_and_plugin_round_trip() {
        let manifest = ConfigManifest::new(1);
        let yaml = serde_yaml::to_string(&manifest).unwrap();
        assert_clean_yaml(&manifest, &yaml);
        assert!(!yaml.contains("managed_"));

        let plugin: PluginProfileConfig =
            serde_yaml::from_str("id: sample\nprogram: sample\n").unwrap();
        let yaml =
            String::from_utf8(serialize_plugin_profile_yaml_bounded(&plugin).unwrap()).unwrap();
        assert_clean_yaml(&plugin, &yaml);
        assert!(!yaml.contains("default:"));
    }

    #[test]
    fn compact_settings_round_trip_without_changing_json() {
        let kind = HarnessTypeConfig::empty(factory_domain::HarnessKind::Pi);
        let yaml = settings_yaml(&kind).unwrap();
        assert_clean_yaml(&kind, &yaml);
        assert_eq!(yaml.trim(), "kind: pi");
        assert_eq!(
            serde_json::to_value(&kind).unwrap()["skills"],
            serde_json::json!([])
        );

        let profile = factory_domain::builtin_pi_plain_profile();
        assert_clean_yaml(&profile, &settings_yaml(&profile).unwrap());
        let json = serde_json::to_value(&profile).unwrap();
        assert_eq!(
            json.get("managed_agent_dir"),
            Some(&serde_json::Value::Null)
        );

        let mut persona = default_live_personas().remove(0);
        persona.models.clear();
        persona.stage_budget_cap_usd = None;
        persona.skills.clear();
        persona.extensions.clear();
        persona.mcp_allowlist = McpAllowlist::default();
        assert_clean_yaml(&persona, &serialize_persona_yaml(&persona).unwrap());
        assert_eq!(
            serde_json::to_value(&persona)
                .unwrap()
                .get("stage_budget_cap_usd"),
            Some(&serde_json::Value::Null)
        );
        persona.mcp_allowlist.servers.push(McpServerSpec {
            name: "example".into(),
            command: Some("example".into()),
            args: vec![],
            url: None,
            env_passthrough: vec![],
        });
        assert_clean_yaml(&persona, &serialize_persona_yaml(&persona).unwrap());
    }

    fn fresh_tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "factory-cfgdir-test-{tag}-{}-{}",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn snapshot_dir_entries(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(base: &Path, cur: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            let Ok(entries) = fs::read_dir(cur) else {
                return;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                let rel = p.strip_prefix(base).unwrap().to_path_buf();
                if p.is_dir() {
                    walk(base, &p, out);
                } else if p.is_file() {
                    out.insert(rel, fs::read(&p).unwrap_or_default());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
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

        let err = init_config_dir(&dir, &ConfigInitOptions { empty: false }).unwrap_err();
        assert!(err.contains("non-empty"), "unexpected error: {err}");

        let mut bad = ConfigManifest::new(1);
        bad.db_path = "../escape.db".into();
        assert!(bad.validate().is_err());
        bad.db_path = "state.db".into();
        bad.work_root = "nested/../../escape".into();
        assert!(bad.validate().is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_empty_and_filesystem_neutral_dry_run_and_status_on_closed_wal_db() {
        let dir = fresh_tmp_dir("init-empty-neutral");

        let report = init_config_dir(&dir, &ConfigInitOptions { empty: true }).unwrap();
        assert!(report.empty);
        assert_eq!(report.workflows_written, 0);
        assert_eq!(report.personas_written, 0);

        // Snapshot exact filesystem bytes (including sidecars!) after closing state.db.
        let before_snap = snapshot_dir_entries(&dir);

        // P2 #10: `inspect_config_status` and `update --dry-run` MUST NOT create `-wal`/`-shm` or modify ANY file!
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
        assert_eq!(snapshot_dir_entries(&dir), before_snap);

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
        assert_eq!(snapshot_dir_entries(&dir), before_snap);

        // Unknown `--only` id fails loudly.
        assert!(
            update_config_dir(
                &dir,
                &ConfigUpdateOptions {
                    workflows: true,
                    only: vec!["nonexistent-wf".into()],
                    ..Default::default()
                },
            )
            .is_err()
        );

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
    fn update_preserves_local_edits_handles_renamed_yml_files_and_fast_forwards_defaults() {
        let dir = fresh_tmp_dir("update-preserve-renamed");
        init_config_dir(&dir, &ConfigInitOptions { empty: false }).unwrap();

        // P1 #3: Rename `bugfix-fast-v2.yaml` -> `my-bugfix.yml` and `staff-explorer.yaml` -> `explorer.yml`.
        let wf_orig = workflows_dir(&dir).join("bugfix-fast-v2.yaml");
        let wf_renamed = workflows_dir(&dir).join("my-bugfix.yml");
        let custom_wf = format!(
            "{}\n# user local note\n",
            fs::read_to_string(&wf_orig).unwrap()
        );
        fs::remove_file(&wf_orig).unwrap();
        fs::write(&wf_renamed, &custom_wf).unwrap();

        let p_orig = personas_dir(&dir).join("staff-explorer.yaml");
        let p_renamed = personas_dir(&dir).join("explorer.yml");
        let mut p: ResolvedPersona =
            serde_yaml::from_str(&fs::read_to_string(&p_orig).unwrap()).unwrap();
        p.name = "My Custom Explorer".into();
        fs::remove_file(&p_orig).unwrap();
        fs::write(&p_renamed, serialize_persona_yaml(&p).unwrap()).unwrap();

        // Simulate an older unmodified factory default for `doc-sync-v2.yaml`.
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

        let report = update_config_dir(&dir, &ConfigUpdateOptions::default()).unwrap();
        // Neither renamed file was duplicated as `<id>.yaml`!
        assert!(!wf_orig.exists());
        assert!(!p_orig.exists());
        assert_eq!(
            report
                .items
                .iter()
                .find(|i| i.id == "bugfix-fast-v2")
                .unwrap()
                .action,
            ConfigItemAction::SkippedModified
        );
        assert_eq!(
            report
                .items
                .iter()
                .find(|i| i.id == "staff-explorer")
                .unwrap()
                .action,
            ConfigItemAction::SkippedModified
        );
        assert_eq!(
            report
                .items
                .iter()
                .find(|i| i.id == "doc-sync-v2")
                .unwrap()
                .action,
            ConfigItemAction::Updated
        );

        // Forced update writes IN PLACE to the renamed `.yml` files without creating duplicate `.yaml` files!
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
        assert!(!wf_orig.exists());
        assert!(!p_orig.exists());
        assert!(load_config_workflows(&dir).is_ok());
        assert!(load_personas_from_dir(&personas_dir(&dir)).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_bootstrap_refuses_scoped_flags_running_daemon_and_corrupt_db_rows() {
        // 1. P1 #6: Scoped `--migrate` / `--personas` / `--only` refused on legacy dir without config.yaml.
        let dir = fresh_tmp_dir("legacy-guards");
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("state.db");
        let store = FactoryStore::open(&db_path).unwrap();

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

        assert!(
            update_config_dir(
                &dir,
                &ConfigUpdateOptions {
                    migrate: true,
                    ..Default::default()
                },
            )
            .is_err()
        );
        assert!(!is_initialized_config_dir(&dir));

        // 2. P1 #7: Refuse legacy bootstrap when a live daemon PID matching current process is recorded.
        let (exe_name, lstart) = lifecycle::current_process_identity().unwrap();
        lifecycle::write_pid_file_atomic(
            &lifecycle::default_pid_file_in(&dir),
            &lifecycle::DaemonPidInfo {
                pid: std::process::id(),
                bind: "127.0.0.1:4170".into(),
                demo_mode: false,
                log_path: None,
                started_at_ms: 1,
                command_marker: "factoryd".into(),
                exe_name,
                os_start_time: Some(lstart),
            },
        )
        .unwrap();
        let active_err = update_config_dir(&dir, &ConfigUpdateOptions::default()).unwrap_err();
        assert!(active_err.contains("currently running for"), "{active_err}");
        fs::remove_file(lifecycle::default_pid_file_in(&dir)).unwrap();

        // 3. Full bootstrap succeeds, preserving customized built-in & exporting custom persona!
        let report = update_config_dir(&dir, &ConfigUpdateOptions::default()).unwrap();
        assert!(report.bootstrapped_manifest);
        assert_eq!(
            report
                .items
                .iter()
                .find(|i| i.id == "staff-architect")
                .unwrap()
                .action,
            ConfigItemAction::SkippedModified
        );
        assert!(personas_dir(&dir).join("custom-ops.yaml").is_file());

        // 4. P1 #6 retryable custom export: remove custom-ops.yaml and re-run `update --personas` -> re-exported!
        fs::remove_file(personas_dir(&dir).join("custom-ops.yaml")).unwrap();
        let retry = update_config_dir(
            &dir,
            &ConfigUpdateOptions {
                personas: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            retry
                .items
                .iter()
                .any(|i| i.id == "custom-ops" && i.action == ConfigItemAction::Added)
        );
        assert!(personas_dir(&dir).join("custom-ops.yaml").is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_persona_row_aborts_update_before_any_mutation_and_validates_ids() {
        let dir = fresh_tmp_dir("corrupt-db-row");
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("state.db");
        let store = FactoryStore::open(&db_path).unwrap();

        // Seed one valid customized built-in persona.
        let mut custom_arch = default_live_personas()
            .into_iter()
            .find(|p| p.id == "staff-architect")
            .unwrap();
        custom_arch.name = "Preserved Architect".into();
        store.upsert_persona(&custom_arch).unwrap();

        // Insert a persona with unsafe traversal id directly into SQLite (P1 #1 & P1 #2).
        let mut bad_persona = custom_arch.clone();
        bad_persona.id = "../escape".into();
        store.upsert_persona(&bad_persona).unwrap();
        drop(store);

        let before_db_bytes = fs::read(&db_path).unwrap();
        let err = update_config_dir(&dir, &ConfigUpdateOptions::default()).unwrap_err();
        assert!(err.contains("invalid persona"), "unexpected err: {err}");
        // Neither config.yaml, workflows/, personas/, nor state.db were modified on failure!
        assert!(!is_initialized_config_dir(&dir));
        assert!(!workflows_dir(&dir).exists());
        assert!(!personas_dir(&dir).exists());
        assert_eq!(fs::read(&db_path).unwrap(), before_db_bytes);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_persona_loader_enforces_full_api_validation_parity() {
        let dir = fresh_tmp_dir("validation-parity");
        fs::create_dir_all(personas_dir(&dir)).unwrap();

        let base = ResolvedPersona {
            id: "audit-bot".into(),
            name: "Audit Bot".into(),
            role: "Security checks".into(),
            system_instructions: "Check everything.".into(),
            models: vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::High,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(5.0),
            skills: vec!["sec-review".into()],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        };

        // Invalid model provider containing `/`
        let mut bad_model = base.clone();
        bad_model.models[0].provider = "open/ai".into();
        fs::write(
            personas_dir(&dir).join("audit-bot.yaml"),
            serialize_persona_yaml(&bad_model).unwrap(),
        )
        .unwrap();
        assert!(load_personas_from_dir(&personas_dir(&dir)).is_err());

        // Invalid negative budget
        let mut bad_budget = base.clone();
        bad_budget.stage_budget_cap_usd = Some(-1.0);
        fs::write(
            personas_dir(&dir).join("audit-bot.yaml"),
            serialize_persona_yaml(&bad_budget).unwrap(),
        )
        .unwrap();
        assert!(load_personas_from_dir(&personas_dir(&dir)).is_err());

        // Invalid path traversal skill
        let mut bad_skill = base.clone();
        bad_skill.skills = vec!["../secret".into()];
        fs::write(
            personas_dir(&dir).join("audit-bot.yaml"),
            serialize_persona_yaml(&bad_skill).unwrap(),
        )
        .unwrap();
        assert!(load_personas_from_dir(&personas_dir(&dir)).is_err());

        // Invalid MCP server specifying both command AND url
        let mut bad_mcp = base.clone();
        bad_mcp.mcp_allowlist.servers = vec![McpServerSpec {
            name: "bad".into(),
            command: Some("node".into()),
            args: vec![],
            url: Some("https://example.com/mcp".into()),
            env_passthrough: vec![],
        }];
        fs::write(
            personas_dir(&dir).join("audit-bot.yaml"),
            serialize_persona_yaml(&bad_mcp).unwrap(),
        )
        .unwrap();
        let err = load_personas_from_dir(&personas_dir(&dir)).unwrap_err();
        assert!(
            err.contains("audit-bot.yaml"),
            "missing filename in err: {err}"
        );

        // Valid persona passes
        fs::write(
            personas_dir(&dir).join("audit-bot.yaml"),
            serialize_persona_yaml(&base).unwrap(),
        )
        .unwrap();
        assert_eq!(
            load_personas_from_dir(&personas_dir(&dir)).unwrap().len(),
            1
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn daemon_crud_respects_renamed_yml_and_rolls_back_on_disk_failure() {
        let dir = fresh_tmp_dir("daemon-crud-rollback");
        init_config_dir(&dir, &ConfigInitOptions { empty: true }).unwrap();

        let custom_wf = factory_engine::RESEARCH_SPIKE_V2_YAML
            .replace("id: research-spike-v2", "id: custom-spike-v2");
        fs::write(workflows_dir(&dir).join("custom-spike.yaml"), &custom_wf).unwrap();

        // Pre-place a persona under a custom `.yml` filename (P1 #3).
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
        let custom_yml_path = personas_dir(&dir).join("custom-release-op.yml");
        fs::write(&custom_yml_path, serialize_persona_yaml(&p).unwrap()).unwrap();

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

        // 1. PUT updates `custom-release-op.yml` IN PLACE (zero duplicate `release-operator.yaml`!).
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
        assert!(!personas_dir(&dir).join("release-operator.yaml").exists());
        assert!(
            fs::read_to_string(&custom_yml_path)
                .unwrap()
                .contains("Updated Release Op")
        );

        // 2. P1 #4 & #5 (and P2 #5): Make `personas/` read-only (0o555) and verify the OS actually
        //    enforces non-writable permissions (root processes bypass 0o555) before asserting rollback!
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p_dir = personas_dir(&dir);
            fs::set_permissions(&p_dir, fs::Permissions::from_mode(0o555)).unwrap();
            let probe_path = p_dir.join(".perm-probe");
            let enforces_ro = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&probe_path)
                .is_err();
            let _ = fs::remove_file(&probe_path);

            if enforces_ro {
                let failed_del = app
                    .clone()
                    .oneshot(
                        Request::delete("/api/personas/release-operator")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(failed_del.status(), StatusCode::INTERNAL_SERVER_ERROR);
                assert!(
                    state
                        .store
                        .lock()
                        .unwrap()
                        .get_persona("release-operator")
                        .unwrap()
                        .is_some()
                );
                assert!(custom_yml_path.is_file());

                let mut p_fail = p_updated.clone();
                p_fail.name = "Should Rollback".into();
                let failed_put = app
                    .clone()
                    .oneshot(
                        Request::put("/api/personas/release-operator")
                            .header("content-type", "application/json")
                            .body(Body::from(serde_json::to_string(&p_fail).unwrap()))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(failed_put.status(), StatusCode::INTERNAL_SERVER_ERROR);
                assert_eq!(
                    state
                        .store
                        .lock()
                        .unwrap()
                        .get_persona("release-operator")
                        .unwrap()
                        .unwrap()
                        .name,
                    "Updated Release Op"
                );
            }

            fs::set_permissions(&p_dir, fs::Permissions::from_mode(0o755)).unwrap();
        }

        // 3. DELETE removes `custom-release-op.yml` cleanly so restart does NOT resurrect it!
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
        assert!(!custom_yml_path.exists());
        assert!(
            load_personas_from_dir(&personas_dir(&dir))
                .unwrap()
                .is_empty()
        );

        // 4. Deleting a persona referenced by the loaded workflow (`staff-explorer`) returns 409!
        let mut explorer = p.clone();
        explorer.id = "staff-explorer".into();
        let create_exp = app
            .clone()
            .oneshot(
                Request::post("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_string(&explorer).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_exp.status(), StatusCode::OK);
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

    #[tokio::test]
    async fn regression_canonical_collision_empty_only_foreground_lock_unicode_path_and_whitespace_id()
     {
        // 1. P2 #5: Non-ASCII Unicode directory (`café`) works for closed-WAL status & dry-run!
        let unicode_dir = fresh_tmp_dir("café-unicode");
        init_config_dir(&unicode_dir, &ConfigInitOptions { empty: true }).unwrap();
        let before_unicode = snapshot_dir_entries(&unicode_dir);
        let st = inspect_config_status(&unicode_dir).unwrap();
        assert!(st.initialized);
        assert_eq!(
            st.db_schema_version,
            Some(FactoryStore::latest_schema_version())
        );
        assert_eq!(snapshot_dir_entries(&unicode_dir), before_unicode);

        // 2. P1 #4: Empty / whitespace / comma-only `--only` filters MUST error without mutating!
        for bad_only in ["", "   ", " , , "] {
            let err = update_config_dir(
                &unicode_dir,
                &ConfigUpdateOptions {
                    only: vec![bad_only.into()],
                    force: true,
                    ..Default::default()
                },
            )
            .unwrap_err();
            assert!(err.contains("--only"), "unexpected err: {err}");
        }
        assert_eq!(snapshot_dir_entries(&unicode_dir), before_unicode);

        // 3. P1 #1: Canonical filename collision (`personas/alice.yaml` holds `id: bob`):
        //    - POST `alice` MUST fail with 409 Conflict without overwriting Bob's file!
        //    - `update --workflows --force` MUST fail without overwriting unrelated `bugfix-fast-v2.yaml`
        //      holding a different workflow ID!
        let bob = ResolvedPersona {
            id: "bob".into(),
            name: "Bob".into(),
            role: "Original owner of alice.yaml".into(),
            system_instructions: "Stay intact.".into(),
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
        let alice_file = personas_dir(&unicode_dir).join("alice.yaml");
        fs::write(&alice_file, serialize_persona_yaml(&bob).unwrap()).unwrap();

        let store = FactoryStore::open(unicode_dir.join("state.db")).unwrap();
        let state = crate::AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            unicode_dir.join("work"),
            false,
        );
        state
            .configure_local_config_dir(unicode_dir.clone())
            .unwrap();
        state.ensure_live_defaults().unwrap();
        let app = crate::build_app(state);

        let mut alice = bob.clone();
        alice.id = "alice".into();
        alice.name = "Alice".into();
        let post_collision = app
            .oneshot(
                Request::post("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_string(&alice).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_collision.status(), StatusCode::CONFLICT);
        // Bob's file MUST be untouched!
        assert!(fs::read_to_string(&alice_file).unwrap().contains("id: bob"));

        // Workflow filename collision: `workflows/bugfix-fast-v2.yaml` holds `id: my-other-wf`.
        let other_wf = factory_engine::RESEARCH_SPIKE_V2_YAML
            .replace("id: research-spike-v2", "id: my-other-wf");
        let colliding_wf_path = workflows_dir(&unicode_dir).join("bugfix-fast-v2.yaml");
        fs::write(&colliding_wf_path, &other_wf).unwrap();
        let wf_collision_err = update_config_dir(
            &unicode_dir,
            &ConfigUpdateOptions {
                workflows: true,
                only: vec!["bugfix-fast-v2".into()],
                force: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            wf_collision_err.contains("belongs to a different workflow ID"),
            "{wf_collision_err}"
        );
        assert!(
            fs::read_to_string(&colliding_wf_path)
                .unwrap()
                .contains("id: my-other-wf")
        );

        // 4. P1 #2: Foreground daemon holding `ConfigDirLock` (with ZERO pid file!) blocks legacy bootstrap!
        let fg_dir = fresh_tmp_dir("foreground-lock");
        fs::create_dir_all(&fg_dir).unwrap();
        let _ = FactoryStore::open(fg_dir.join("state.db")).unwrap();
        let _fg_lock = ConfigDirLock::acquire(&fg_dir).unwrap();
        let lock_err = update_config_dir(&fg_dir, &ConfigUpdateOptions::default()).unwrap_err();
        assert!(lock_err.contains("currently active"), "{lock_err}");
        drop(_fg_lock);
        assert!(update_config_dir(&fg_dir, &ConfigUpdateOptions::default()).is_ok());

        // 5. P2 #6: Trailing whitespace stored persona ID (`"alice "`) rejected before normalization!
        let ws_dir = fresh_tmp_dir("whitespace-id");
        fs::create_dir_all(&ws_dir).unwrap();
        let ws_store = FactoryStore::open(ws_dir.join("state.db")).unwrap();
        let mut ws_persona = bob.clone();
        ws_persona.id = "alice ".into();
        ws_store.upsert_persona(&ws_persona).unwrap();
        drop(ws_store);
        let ws_err = update_config_dir(&ws_dir, &ConfigUpdateOptions::default()).unwrap_err();
        assert!(ws_err.contains("invalid persona id"), "{ws_err}");

        // 6. P1 #1 (Pass 3): Initialized config update ALSO respects `ConfigDirLock` (while `--dry-run` works)!
        let _init_lock = ConfigDirLock::acquire(&unicode_dir).unwrap();
        assert!(
            update_config_dir(
                &unicode_dir,
                &ConfigUpdateOptions {
                    personas: true,
                    only: vec!["staff-explorer".into()],
                    dry_run: true,
                    ..Default::default()
                },
            )
            .is_ok()
        );
        let locked_err = update_config_dir(
            &unicode_dir,
            &ConfigUpdateOptions {
                personas: true,
                only: vec!["staff-explorer".into()],
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(locked_err.contains("currently active"), "{locked_err}");
        drop(_init_lock);

        // 7. P1 #2 (Pass 3): POST rejects same-ID persona added on disk after startup without overwriting it!
        let disk_only_dir = fresh_tmp_dir("disk-only-post");
        init_config_dir(&disk_only_dir, &ConfigInitOptions { empty: true }).unwrap();
        let disk_store = FactoryStore::open(disk_only_dir.join("state.db")).unwrap();
        let disk_state = crate::AppState::new(
            disk_store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            disk_only_dir.join("work"),
            false,
        );
        disk_state
            .configure_local_config_dir(disk_only_dir.clone())
            .unwrap();
        disk_state.ensure_live_defaults().unwrap();
        let disk_app = crate::build_app(disk_state);

        // User drops `personas/custom.yml` with `id: charlie` AFTER startup (not yet in SQLite).
        let mut charlie_disk = bob.clone();
        charlie_disk.id = "charlie".into();
        charlie_disk.name = "User Authored Charlie".into();
        let charlie_path = personas_dir(&disk_only_dir).join("custom.yml");
        let orig_charlie_bytes = serialize_persona_yaml(&charlie_disk).unwrap();
        fs::write(&charlie_path, &orig_charlie_bytes).unwrap();

        let mut charlie_post = charlie_disk.clone();
        charlie_post.name = "API Overwrite Attempt".into();
        let post_disk_conflict = disk_app
            .oneshot(
                Request::post("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_string(&charlie_post).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_disk_conflict.status(), StatusCode::CONFLICT);
        assert_eq!(
            fs::read_to_string(&charlie_path).unwrap(),
            orig_charlie_bytes
        );

        // 8. P1 #3 & P2 (Pass 4): Reserved legacy workflow ID `default-sdlc-v1` (exact AND padded!) rejected!
        let reserved_wf = factory_engine::RESEARCH_SPIKE_V2_YAML
            .replace("id: research-spike-v2", "id: default-sdlc-v1");
        fs::write(
            workflows_dir(&disk_only_dir).join("reserved.yaml"),
            reserved_wf,
        )
        .unwrap();
        let reserved_err = load_config_workflows(&disk_only_dir).unwrap_err();
        assert!(reserved_err.contains("reserved"), "{reserved_err}");
        let padded_wf = factory_engine::RESEARCH_SPIKE_V2_YAML
            .replace("id: research-spike-v2", "id: \" default-sdlc-v1 \"");
        fs::write(
            workflows_dir(&disk_only_dir).join("reserved.yaml"),
            padded_wf,
        )
        .unwrap();
        let padded_err = load_config_workflows(&disk_only_dir).unwrap_err();
        assert!(padded_err.contains("whitespace"), "{padded_err}");
        fs::remove_file(workflows_dir(&disk_only_dir).join("reserved.yaml")).unwrap();

        // 8b. P1 (Pass 4): `create_persona_file_exclusive` NEVER overwrites a concurrently created file!
        let mut dave = bob.clone();
        dave.id = "dave".into();
        dave.name = "API Dave".into();
        let dave_path = personas_dir(&disk_only_dir).join("dave.yaml");
        fs::write(&dave_path, "# external concurrent user file\n").unwrap();
        match write_file_create_new(&dave_path, b"# api overwrite attempt\n") {
            Err(CreatePersonaFileError::Conflict(_)) => {}
            other => panic!("expected Conflict on existing file, got {other:?}"),
        }
        assert_eq!(
            fs::read_to_string(&dave_path).unwrap(),
            "# external concurrent user file\n"
        );
        fs::remove_file(&dave_path).unwrap();
        assert!(create_persona_file_exclusive(&disk_only_dir, &dave).is_ok());
        let orig_dave = fs::read_to_string(&dave_path).unwrap();
        dave.name = "Second Attempt".into();
        assert!(matches!(
            create_persona_file_exclusive(&disk_only_dir, &dave),
            Err(CreatePersonaFileError::Conflict(_))
        ));
        assert_eq!(fs::read_to_string(&dave_path).unwrap(), orig_dave);

        // 9. P2 #4 (Pass 3): Case-insensitive export collision (`Alice` vs `alice`) rejected before writes!
        let case_dir = fresh_tmp_dir("case-collision");
        fs::create_dir_all(&case_dir).unwrap();
        let case_store = FactoryStore::open(case_dir.join("state.db")).unwrap();
        let mut p_upper = bob.clone();
        p_upper.id = "Alice".into();
        let mut p_lower = bob.clone();
        p_lower.id = "alice".into();
        case_store.upsert_persona(&p_upper).unwrap();
        case_store.upsert_persona(&p_lower).unwrap();
        drop(case_store);
        let case_err = update_config_dir(&case_dir, &ConfigUpdateOptions::default()).unwrap_err();
        assert!(
            case_err.contains("case-insensitive filename collision"),
            "{case_err}"
        );
        assert!(!is_initialized_config_dir(&case_dir));

        // 10. P1 #4 (RFC-006 Pass 3): `update_config_dir` rejects manifest `db_path: auth.db` without mutating auth.db!
        let alias_dir = fresh_tmp_dir("auth-db-alias-cfg");
        init_config_dir(&alias_dir, &ConfigInitOptions { empty: true }).unwrap();
        let auth_file = alias_dir.join(factory_store::auth::AUTH_DB_FILENAME);
        let _auth = factory_store::auth::AuthStore::open(&auth_file).unwrap();
        let before_auth_bytes = fs::read(&auth_file).unwrap();
        let mut bad_m = load_manifest(&alias_dir).unwrap();
        bad_m.db_path = factory_store::auth::AUTH_DB_FILENAME.into();
        write_file_atomic(
            &manifest_path(&alias_dir),
            serde_yaml::to_string(&bad_m).unwrap().as_bytes(),
        )
        .unwrap();
        let alias_err = update_config_dir(&alias_dir, &ConfigUpdateOptions::default()).unwrap_err();
        assert!(alias_err.contains("must not alias"), "{alias_err}");
        assert_eq!(fs::read(&auth_file).unwrap(), before_auth_bytes);

        // Also reject `<dir>/missing/../auth.db`, case-only differences (`AUTH.DB` vs `auth.db`),
        // symlinked parent + `..`, and dangling symlinks!
        let missing_dotdot = alias_dir.join("missing").join("..").join("auth.db");
        assert!(
            crate::cli::ensure_distinct_state_and_auth_paths(&missing_dotdot, &auth_file).is_err()
        );
        let case_dir_check = fresh_tmp_dir("case-alias-dbs");
        fs::create_dir_all(&case_dir_check).unwrap();
        assert!(
            crate::cli::ensure_distinct_state_and_auth_paths(
                &case_dir_check.join("AUTH.DB"),
                &case_dir_check.join("auth.db"),
            )
            .is_err()
        );
        let _ = fs::remove_dir_all(&case_dir_check);
        #[cfg(unix)]
        {
            let dangling_dir = fresh_tmp_dir("dangling-auth-symlink");
            fs::create_dir_all(dangling_dir.join("subdir")).unwrap();
            let future_state = dangling_dir.join("state.db");
            let dangling_auth = dangling_dir.join("auth.db");
            std::os::unix::fs::symlink(&future_state, &dangling_auth).unwrap();
            let err =
                crate::cli::ensure_distinct_state_and_auth_paths(&future_state, &dangling_auth)
                    .unwrap_err();
            assert!(err.contains("dangling symlink"), "{err}");

            // Symlinked directory followed by `..` pointing at the dangling symlink MUST also be rejected!
            let link_parent = fresh_tmp_dir("symlink-dotdot-parent");
            fs::create_dir_all(&link_parent).unwrap();
            let link_to_sub = link_parent.join("link");
            std::os::unix::fs::symlink(dangling_dir.join("subdir"), &link_to_sub).unwrap();
            let via_dotdot_state = link_to_sub.join("..").join("state.db");
            let via_dotdot_auth = link_to_sub.join("..").join("auth.db");
            assert!(
                crate::cli::ensure_distinct_state_and_auth_paths(
                    &via_dotdot_state,
                    &via_dotdot_auth
                )
                .is_err()
            );
            let _ = fs::remove_dir_all(&link_parent);
            let _ = fs::remove_dir_all(&dangling_dir);
        }

        let _ = fs::remove_dir_all(&alias_dir);
        let _ = fs::remove_dir_all(&case_dir);
        let _ = fs::remove_dir_all(&disk_only_dir);
        let _ = fs::remove_dir_all(&unicode_dir);
        let _ = fs::remove_dir_all(&fg_dir);
        let _ = fs::remove_dir_all(&ws_dir);
    }
}
