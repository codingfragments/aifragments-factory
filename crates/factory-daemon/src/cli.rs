use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, Subcommand};
use factory_harness::PiHarnessAdapter;
use factory_mux::RexAdapter;
use factory_plugins::JsonRpcStdioPrPlugin;
use factory_store::{FactoryStore, demo};
use factory_transport::LocalTransport;
use tracing::info;

use crate::lifecycle::{self, DaemonLock, DaemonPidInfo, DaemonStatus, StartBackgroundOptions};
use crate::web_assets::WebAssetsConfig;
use crate::{AppState, build_app_with_web, watcher};

const TAIL_CHUNK_BYTES: usize = 8192;

/// Reusable daemon lifecycle subcommands shared by both `factoryd` and unified `factory daemon ...`.
#[derive(Debug, Clone, Subcommand)]
pub enum DaemonCommand {
    /// Run the coordinator daemon in the foreground on the console (graceful SIGINT/SIGTERM shutdown).
    Run(RunArgs),
    /// Start the coordinator daemon detached in the background, logging to a file and recording its PID.
    Start(StartArgs),
    /// Gracefully stop a background coordinator daemon via SIGTERM.
    Stop(ControlArgs),
    /// Show whether the daemon is running, its PID, URL, mode, and health.
    Status(ControlArgs),
    /// Show or follow the background daemon log file.
    Logs(LogsArgs),
}

#[derive(Debug, Clone, Args)]
pub struct RunArgs {
    /// Local bind address (strictly loopback by default).
    #[arg(long, default_value = "127.0.0.1:4170")]
    pub bind: SocketAddr,

    /// Local config/data directory holding config.yaml, workflows/, personas/, and state.db (env: FACTORY_CONFIG_DIR).
    #[arg(long, env = "FACTORY_CONFIG_DIR")]
    pub config_dir: Option<PathBuf>,

    /// Path to persistent SQLite state database (overrides config.yaml db_path; ignored when --demo is set).
    #[arg(long)]
    pub db: Option<PathBuf>,

    /// Worker root directory for stages, bundles, and workspaces.
    #[arg(long)]
    pub work_root: Option<PathBuf>,

    /// Optional on-disk static Web UI directory (overrides embedded `web/build` assets).
    #[arg(long)]
    pub web_dir: Option<PathBuf>,

    /// Optional external JSON-RPC 2.0 PR sensor/ops plugin executable (overrides FACTORY_PR_PLUGIN_CMD).
    #[arg(long)]
    pub pr_plugin: Option<String>,

    /// Repeatable argument passed to `--pr-plugin` (supports hyphen-prefixed args, e.g. `--pr-plugin-arg=--no-warnings`).
    #[arg(
        long = "pr-plugin-arg",
        requires = "pr_plugin",
        allow_hyphen_values = true
    )]
    pub pr_plugin_args: Vec<String>,

    /// Optional plugin identifier paired with `--pr-plugin` (default: `pr-sensor`).
    #[arg(long, requires = "pr_plugin")]
    pub pr_plugin_id: Option<String>,

    /// Boot in isolated Demo Mode with deterministic in-memory fixtures.
    #[arg(long, default_value_t = false)]
    pub demo: bool,

    /// Optional PID metadata file managed while running (set automatically by `start`).
    #[arg(long)]
    pub pid_file: Option<PathBuf>,

    /// Optional log file path recorded into PID metadata.
    #[arg(long)]
    pub log_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
pub struct StartArgs {
    /// Local bind address (strictly loopback by default).
    #[arg(long, default_value = "127.0.0.1:4170")]
    pub bind: SocketAddr,

    /// Local config/data directory holding config.yaml, workflows/, personas/, and state.db (env: FACTORY_CONFIG_DIR).
    #[arg(long, env = "FACTORY_CONFIG_DIR")]
    pub config_dir: Option<PathBuf>,

    /// Path to persistent SQLite state database (overrides config.yaml db_path; ignored when --demo is set).
    #[arg(long)]
    pub db: Option<PathBuf>,

    /// Worker root directory for stages, bundles, and workspaces.
    #[arg(long)]
    pub work_root: Option<PathBuf>,

    /// Optional on-disk static Web UI directory (overrides embedded `web/build` assets).
    #[arg(long)]
    pub web_dir: Option<PathBuf>,

    /// Optional external JSON-RPC 2.0 PR sensor/ops plugin executable (overrides FACTORY_PR_PLUGIN_CMD).
    #[arg(long)]
    pub pr_plugin: Option<String>,

    /// Repeatable argument passed to `--pr-plugin` (supports hyphen-prefixed values).
    #[arg(
        long = "pr-plugin-arg",
        requires = "pr_plugin",
        allow_hyphen_values = true
    )]
    pub pr_plugin_args: Vec<String>,

    /// Optional plugin identifier paired with `--pr-plugin` (default: `pr-sensor`).
    #[arg(long, requires = "pr_plugin")]
    pub pr_plugin_id: Option<String>,

    /// Boot in isolated Demo Mode with deterministic in-memory fixtures.
    #[arg(long, default_value_t = false)]
    pub demo: bool,

    /// Path to PID metadata file (defaults to ~/.aifragments-factory/factoryd.pid.json).
    #[arg(long)]
    pub pid_file: Option<PathBuf>,

    /// Path to background daemon log file (defaults to ~/.aifragments-factory/factoryd.log).
    #[arg(long)]
    pub log_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
pub struct ControlArgs {
    /// Local config/data directory (env: FACTORY_CONFIG_DIR; defaults to ~/.aifragments-factory).
    #[arg(long, env = "FACTORY_CONFIG_DIR")]
    pub config_dir: Option<PathBuf>,

    /// Path to PID metadata file (defaults to <config-dir>/factoryd.pid.json).
    #[arg(long)]
    pub pid_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
pub struct LogsArgs {
    /// Local config/data directory (env: FACTORY_CONFIG_DIR; defaults to ~/.aifragments-factory).
    #[arg(long, env = "FACTORY_CONFIG_DIR")]
    pub config_dir: Option<PathBuf>,

    /// Path to background daemon log file (defaults to <config-dir>/factoryd.log).
    #[arg(long)]
    pub log_file: Option<PathBuf>,

    /// Number of trailing lines to print.
    #[arg(short = 'n', long, default_value_t = 100)]
    pub lines: usize,

    /// Follow appended log output until Ctrl-C.
    #[arg(short = 'f', long, default_value_t = false)]
    pub follow: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl FileIdentity {
    fn from_meta(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                dev: meta.dev(),
                ino: meta.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            Self {}
        }
    }
}

/// Byte-oriented, race-free log tailer supporting bounded backwards chunked tail reads,
/// non-UTF-8 log bytes, exact consumed-byte cursor advancement, truncation, and Unix inode replacement (P1 #3 & P2 #8).
pub struct LogTailer {
    path: PathBuf,
    file: File,
    identity: FileIdentity,
    offset: u64,
}

impl LogTailer {
    /// Open `path` once, read at most the last `max_lines` lines using backwards 8 KiB chunks,
    /// and position the follow cursor at the EXACT byte offset consumed during that read.
    pub fn open_with_tail(path: PathBuf, max_lines: usize) -> io::Result<(Self, Vec<u8>)> {
        let mut file = File::open(&path)?;
        let meta = file.metadata()?;
        let identity = FileIdentity::from_meta(&meta);
        let file_len = meta.len();

        if max_lines == 0 || file_len == 0 {
            file.seek(SeekFrom::Start(file_len))?;
            return Ok((
                Self {
                    path,
                    file,
                    identity,
                    offset: file_len,
                },
                Vec::new(),
            ));
        }

        // Scan backwards in bounded 8 KiB chunks until we locate `max_lines` newline boundaries.
        let mut pos = file_len;
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut newlines_seen: usize = 0;
        let mut skip_trailing_nl = true;
        let mut start_offset: u64 = 0;
        let mut found_start = false;

        while pos > 0 && !found_start {
            let read_len =
                usize::try_from(pos.min(TAIL_CHUNK_BYTES as u64)).unwrap_or(TAIL_CHUNK_BYTES);
            pos -= read_len as u64;
            file.seek(SeekFrom::Start(pos))?;
            let mut buf = vec![0u8; read_len];
            file.read_exact(&mut buf)?;

            let mut idx = buf.len();
            while idx > 0 {
                idx -= 1;
                if buf[idx] == b'\n' {
                    if skip_trailing_nl && pos + (idx as u64) + 1 == file_len {
                        skip_trailing_nl = false;
                        continue;
                    }
                    skip_trailing_nl = false;
                    newlines_seen += 1;
                    if newlines_seen == max_lines {
                        start_offset = pos + (idx as u64) + 1;
                        found_start = true;
                        break;
                    }
                } else if skip_trailing_nl {
                    skip_trailing_nl = false;
                }
            }
            chunks.push(buf);
        }

        // Assemble exact tail slice from `start_offset..file_len`
        let total_len = usize::try_from(file_len.saturating_sub(start_offset)).unwrap_or(0);
        let mut tail = Vec::with_capacity(total_len);
        chunks.reverse();
        let mut cur_pos = pos;
        for chunk in chunks {
            let chunk_end = cur_pos + chunk.len() as u64;
            if chunk_end > start_offset {
                let slice_start =
                    usize::try_from(start_offset.saturating_sub(cur_pos)).unwrap_or(0);
                tail.extend_from_slice(&chunk[slice_start..]);
            }
            cur_pos = chunk_end;
        }

        // Position handle at exact `file_len` (no second metadata race: anything appended AFTER `file_len`
        // will be read cleanly on the very next `poll_appended` call!).
        file.seek(SeekFrom::Start(file_len))?;

        Ok((
            Self {
                path,
                file,
                identity,
                offset: file_len,
            },
            tail,
        ))
    }

    /// Read any newly appended bytes since the previous read.
    /// Automatically detects file replacement (Unix dev/inode change) and truncation, and advances
    /// `offset` strictly by the exact number of bytes read so no byte is ever skipped or duplicated.
    pub fn poll_appended(&mut self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        // Check if path was replaced (rotation) or truncated
        if let Ok(path_meta) = std::fs::metadata(&self.path) {
            let path_id = FileIdentity::from_meta(&path_meta);
            if path_id != self.identity {
                // Drain any unread bytes from the previous rotated descriptor BEFORE switching!
                self.file.seek(SeekFrom::Start(self.offset))?;
                let _ = self.file.read_to_end(&mut out)?;

                let new_file = File::open(&self.path)?;
                let new_meta = new_file.metadata()?;
                self.file = new_file;
                self.identity = FileIdentity::from_meta(&new_meta);
                self.offset = 0;
            } else if path_meta.len() < self.offset {
                self.offset = 0;
                self.file.seek(SeekFrom::Start(0))?;
            }
        }

        self.file.seek(SeekFrom::Start(self.offset))?;
        let mut fresh = Vec::new();
        let n = self.file.read_to_end(&mut fresh)?;
        self.offset = self.offset.saturating_add(n as u64);
        out.extend_from_slice(&fresh);
        Ok(out)
    }
}

/// Execute a `DaemonCommand`. `subcommand_prefix` is empty for `factoryd` and `["daemon"]` for `factory`.
pub async fn run_daemon_cli(
    command: DaemonCommand,
    subcommand_prefix: Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        DaemonCommand::Run(args) => run_foreground(args).await,
        DaemonCommand::Start(args) => {
            if let Some(ref plugin) = args.pr_plugin
                && plugin.trim().is_empty()
            {
                eprintln!("error: --pr-plugin command must not be empty or whitespace");
                std::process::exit(1);
            }
            let data_root = lifecycle::resolve_data_root(args.config_dir.as_deref());
            let pid_file = args
                .pid_file
                .unwrap_or_else(|| lifecycle::default_pid_file_in(&data_root));
            let log_file = args
                .log_file
                .unwrap_or_else(|| lifecycle::default_log_file_in(&data_root));
            match lifecycle::start_background(StartBackgroundOptions {
                bind: args.bind,
                config_dir: args.config_dir,
                db: args.db,
                work_root: args.work_root,
                web_dir: args.web_dir,
                pr_plugin: args.pr_plugin,
                pr_plugin_args: args.pr_plugin_args,
                pr_plugin_id: args.pr_plugin_id,
                demo: args.demo,
                pid_file,
                log_file: log_file.clone(),
                subcommand_prefix,
                startup_timeout: Duration::from_secs(8),
            })
            .await
            {
                Ok(info) => {
                    println!(
                        "factoryd started (pid={}, url=http://{}, mode={}, log={})",
                        info.pid,
                        info.bind,
                        if info.demo_mode { "demo" } else { "live" },
                        info.log_path
                            .unwrap_or_else(|| log_file.to_string_lossy().into_owned())
                    );
                    Ok(())
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    std::process::exit(1);
                }
            }
        }
        DaemonCommand::Stop(args) => {
            let data_root = lifecycle::resolve_data_root(args.config_dir.as_deref());
            let pid_file = args
                .pid_file
                .unwrap_or_else(|| lifecycle::default_pid_file_in(&data_root));
            match lifecycle::stop_background(&pid_file, Duration::from_secs(5)).await {
                Ok(Some(pid)) => {
                    println!("factoryd stopped (pid={pid})");
                    Ok(())
                }
                Ok(None) => {
                    println!("factoryd is not running");
                    Ok(())
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    std::process::exit(1);
                }
            }
        }
        DaemonCommand::Status(args) => {
            let data_root = lifecycle::resolve_data_root(args.config_dir.as_deref());
            let pid_file = args
                .pid_file
                .unwrap_or_else(|| lifecycle::default_pid_file_in(&data_root));
            match lifecycle::check_status(&pid_file).await {
                Ok(DaemonStatus::Running { info, healthy }) => {
                    println!(
                        "factoryd running (pid={}, url=http://{}, mode={}, healthy={}, log={})",
                        info.pid,
                        info.bind,
                        if info.demo_mode { "demo" } else { "live" },
                        healthy,
                        info.log_path.as_deref().unwrap_or("console")
                    );
                    Ok(())
                }
                Ok(DaemonStatus::Stopped { stale_pid_cleaned }) => {
                    if let Some(stale) = stale_pid_cleaned {
                        println!("factoryd stopped (cleaned stale pid={stale})");
                    } else {
                        println!("factoryd stopped");
                    }
                    std::process::exit(3);
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    std::process::exit(1);
                }
            }
        }
        DaemonCommand::Logs(args) => run_logs(args).await,
    }
}

async fn run_logs(args: LogsArgs) -> Result<(), Box<dyn std::error::Error>> {
    let data_root = lifecycle::resolve_data_root(args.config_dir.as_deref());
    let log_file = args
        .log_file
        .unwrap_or_else(|| lifecycle::default_log_file_in(&data_root));
    if !log_file.exists() {
        eprintln!("No log file found at {}", log_file.display());
        std::process::exit(1);
    }

    let (mut tailer, initial) = LogTailer::open_with_tail(log_file, args.lines)?;
    if !initial.is_empty() {
        let text = String::from_utf8_lossy(&initial);
        let mut stdout = io::stdout().lock();
        stdout.write_all(text.as_bytes())?;
        stdout.flush()?;
    }

    if !args.follow {
        return Ok(());
    }

    let mut interval = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = interval.tick() => {
                if let Ok(chunk) = tailer.poll_appended()
                    && !chunk.is_empty()
                {
                    let text = String::from_utf8_lossy(&chunk);
                    let mut stdout = io::stdout().lock();
                    stdout.write_all(text.as_bytes())?;
                    stdout.flush()?;
                }
            }
        }
    }
    Ok(())
}

/// Resolve the PR sensor plugin from explicit CLI flags, rejecting blank commands (P2 #6).
/// Returns `Ok(None)` only when `--pr-plugin` was not provided.
pub fn resolve_pr_plugin_from_args(
    args: &RunArgs,
) -> Result<Option<Arc<dyn factory_plugins::PrSensorPlugin>>, String> {
    let Some(raw_cmd) = args.pr_plugin.as_deref() else {
        return Ok(None);
    };
    let cmd = raw_cmd.trim();
    if cmd.is_empty() {
        return Err("--pr-plugin command must not be empty or whitespace".into());
    }
    let plugin_id = match args.pr_plugin_id.as_deref() {
        Some(raw_id) => {
            let trimmed = raw_id.trim();
            if trimmed.is_empty() {
                return Err("--pr-plugin-id must not be empty or whitespace".into());
            }
            trimmed
        }
        None => "pr-sensor",
    };
    Ok(Some(Arc::new(JsonRpcStdioPrPlugin::new(
        plugin_id,
        cmd,
        args.pr_plugin_args.clone(),
    ))))
}

/// Reject any configuration where `state.db` and `auth.db` resolve to the same filesystem path
/// (preserving strict credential/snapshot separation — RFC-006 §2.3, P1 #7).
pub fn ensure_distinct_state_and_auth_paths(state_db: &Path, auth_db: &Path) -> Result<(), String> {
    fn normalize(p: &Path) -> Result<PathBuf, String> {
        use std::path::Component;
        if let Ok(canon) = std::fs::canonicalize(p) {
            return Ok(canon);
        }
        // Reject unresolved paths containing `..` BEFORE any manipulation so neither missing
        // directories nor symlinked ancestors preceding `..` can alter resolution semantics.
        if p.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(format!(
                "unresolved database path `{}` must not contain `..` components",
                p.display()
            ));
        }
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(p))
                .unwrap_or_else(|_| p.to_path_buf())
        };
        let cleaned: PathBuf = abs
            .components()
            .filter(|c| !matches!(c, Component::CurDir))
            .collect();
        if let Ok(canon) = std::fs::canonicalize(&cleaned) {
            return Ok(canon);
        }
        // Walk up to the deepest existing ancestor to canonicalize symlinks (e.g. `/var` -> `/private/var`),
        // rejecting any unresolved dangling symlink encountered along the path.
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        let mut cur = cleaned.as_path();
        while !cur.exists() {
            if let Ok(meta) = std::fs::symlink_metadata(cur)
                && meta.file_type().is_symlink()
            {
                return Err(format!(
                    "database path `{}` traverses an unresolved dangling symlink at `{}`",
                    p.display(),
                    cur.display()
                ));
            }
            let Some(name) = cur.file_name() else {
                break;
            };
            tail.push(name.to_os_string());
            let Some(parent) = cur.parent() else {
                break;
            };
            cur = parent;
        }
        let mut base = std::fs::canonicalize(cur).unwrap_or_else(|_| cur.to_path_buf());
        for seg in tail.into_iter().rev() {
            base.push(seg);
        }
        Ok(base)
    }
    let norm_state = normalize(state_db)?;
    let norm_auth = normalize(auth_db)?;
    if norm_state == norm_auth
        || norm_state
            .to_string_lossy()
            .eq_ignore_ascii_case(&norm_auth.to_string_lossy())
    {
        return Err(format!(
            "state database path `{}` must not alias auth database path `{}` (auth.db must remain isolated from state.db snapshots)",
            state_db.display(),
            auth_db.display()
        ));
    }
    // P1 #4: Detect Unix hard-link aliases pointing to the exact same (dev, ino) file!
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(m1), Ok(m2)) = (std::fs::metadata(state_db), std::fs::metadata(auth_db))
            && m1.dev() == m2.dev()
            && m1.ino() == m2.ino()
        {
            return Err(format!(
                "state database `{}` and auth database `{}` refer to the same underlying file inode (hard-link alias forbidden)",
                state_db.display(),
                auth_db.display()
            ));
        }
    }
    Ok(())
}

pub async fn run_foreground(args: RunArgs) -> Result<(), Box<dyn std::error::Error>> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "factory_daemon=info,tower_http=info".into()),
        )
        .try_init();

    // Validate plugin flags BEFORE acquiring locks or binding ports (P2 #6).
    let cli_plugin = resolve_pr_plugin_from_args(&args).map_err(std::io::Error::other)?;

    // P0 #2 & P1 #4: Acquire exclusive daemon lock AND bind the listener BEFORE opening
    // live SQLite or running state-mutating startup reconciliation!
    let mut daemon_lock = if let Some(pid_file) = args.pid_file.clone() {
        Some(DaemonLock::acquire(pid_file).map_err(std::io::Error::other)?)
    } else {
        None
    };

    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    let bound_addr = listener.local_addr()?;

    let data_root = lifecycle::resolve_data_root(args.config_dir.as_deref());
    // P1 #2: Acquire config-directory-scoped ownership lock for EVERY live daemon (foreground
    // `run`, custom `--pid-file`, and background `start`) BEFORE opening SQLite so legacy
    // bootstrap can never race an active foreground daemon!
    let _config_dir_lock = if !args.demo {
        Some(crate::config_dir::ConfigDirLock::acquire(&data_root).map_err(std::io::Error::other)?)
    } else {
        None
    };
    let initialized_manifest =
        if !args.demo && crate::config_dir::is_initialized_config_dir(&data_root) {
            Some(crate::config_dir::load_manifest(&data_root).map_err(std::io::Error::other)?)
        } else {
            None
        };

    let raw_work_root = if let Some(explicit) = args.work_root.clone() {
        explicit
    } else if let Some(ref manifest) = initialized_manifest {
        manifest
            .resolved_work_root(&data_root)
            .map_err(std::io::Error::other)?
    } else {
        data_root.join("work")
    };
    let work_root = if raw_work_root.is_absolute() {
        raw_work_root
    } else {
        std::env::current_dir()?.join(raw_work_root)
    };

    let web_config = if let Some(ref dir) = args.web_dir {
        let abs = if dir.is_absolute() {
            dir.clone()
        } else {
            std::env::current_dir()?.join(dir)
        };
        if !abs.join("index.html").is_file() {
            return Err(std::io::Error::other(format!(
                "--web-dir `{}` does not contain `index.html`",
                abs.display()
            ))
            .into());
        }
        WebAssetsConfig::Disk(abs)
    } else {
        WebAssetsConfig::embedded_default()
    };

    let auth_db_path = data_root.join(factory_store::auth::AUTH_DB_FILENAME);
    let store = if args.demo {
        let s = FactoryStore::open_in_memory()?;
        demo::seed_demo(&s)?;
        s
    } else {
        let db_path = if let Some(explicit) = args.db {
            explicit
        } else if let Some(ref manifest) = initialized_manifest {
            manifest
                .resolved_db_path(&data_root)
                .map_err(std::io::Error::other)?
        } else {
            data_root.join("state.db")
        };
        ensure_distinct_state_and_auth_paths(&db_path, &auth_db_path)
            .map_err(std::io::Error::other)?;
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        FactoryStore::open(&db_path)?
    };

    let state = if let Some(plugin) = cli_plugin {
        AppState::new_with_pr_plugin(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            work_root,
            args.demo,
            Some(plugin),
        )
    } else {
        AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            work_root,
            args.demo,
        )
    };
    state.set_require_peer_connect_info(true);
    if !args.demo {
        state.set_live_data_root(data_root.clone());
        let auth_store = factory_store::auth::AuthStore::open(&auth_db_path)?;
        state.set_auth_store(auth_store);
    }
    if !args.demo && initialized_manifest.is_some() {
        state
            .configure_local_config_dir(data_root.clone())
            .map_err(std::io::Error::other)?;
    } else if !args.demo && data_root.join("state.db").is_file() {
        info!(
            config_dir = %data_root.display(),
            "running in legacy uninitialized config mode (run `factory config update` to materialize local workflows/ and personas/ YAML files)"
        );
    }
    state.ensure_live_defaults()?;
    watcher::reconcile_stranded_launch_intents(&state)
        .map_err(|e| std::io::Error::other(format!("startup reconciliation failed: {e}")))?;

    if let Some(ref mut lock) = daemon_lock {
        let (exe_name, lstart) =
            lifecycle::current_process_identity().map_err(std::io::Error::other)?;
        let info = DaemonPidInfo {
            pid: std::process::id(),
            bind: bound_addr.to_string(),
            demo_mode: args.demo,
            log_path: args.log_file.map(|p| p.to_string_lossy().into_owned()),
            started_at_ms: chrono::Utc::now().timestamp_millis(),
            command_marker: "factoryd".into(),
            exe_name,
            os_start_time: Some(lstart),
        };
        lock.publish(&info).map_err(std::io::Error::other)?;
    }

    let watcher_handle = watcher::spawn_stage_watcher(state.clone());
    let web_available = web_config.is_available();
    let app = build_app_with_web(state.clone(), web_config);

    info!(
        "factoryd listening on http://{} (pid={}, demo_mode={}, web_ui={})",
        bound_addr,
        std::process::id(),
        args.demo,
        web_available
    );

    let mut drain_deadline_rx = state.subscribe_shutdown();
    let shutdown_state = state.clone();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        wait_for_shutdown_signal().await;
        shutdown_state.trigger_shutdown();
    });

    let drain_guard = async move {
        let _ = drain_deadline_rx.changed().await;
        tokio::time::sleep(Duration::from_secs(3)).await;
    };

    tokio::select! {
        res = server => {
            if let Err(err) = res {
                return Err(err.into());
            }
        }
        _ = drain_guard => {
            info!("graceful HTTP drain deadline reached; exiting factoryd cleanly");
        }
    }
    if let Some(handle) = watcher_handle {
        let _ = tokio::time::timeout(Duration::from_secs(1), handle).await;
    }
    drop(daemon_lock);
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                info!("received SIGINT; shutting down factoryd cleanly");
            }
            _ = sigterm.recv() => {
                info!("received SIGTERM; shutting down factoryd cleanly");
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Ensure a path exists inside tests without unused warnings.
#[allow(dead_code)]
pub(crate) fn is_valid_web_dir(path: &Path) -> bool {
    path.join("index.html").is_file()
}
