use std::net::SocketAddr;
use std::path::PathBuf;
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

    /// Path to persistent SQLite state database (ignored when --demo is set).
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

    /// Repeatable argument passed to `--pr-plugin` (e.g. `--pr-plugin-arg path/to/plugin.mjs`).
    #[arg(long = "pr-plugin-arg")]
    pub pr_plugin_args: Vec<String>,

    /// Optional plugin identifier paired with `--pr-plugin` (default: `pr-sensor`).
    #[arg(long)]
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

    /// Path to persistent SQLite state database (ignored when --demo is set).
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

    /// Repeatable argument passed to `--pr-plugin`.
    #[arg(long = "pr-plugin-arg")]
    pub pr_plugin_args: Vec<String>,

    /// Optional plugin identifier paired with `--pr-plugin` (default: `pr-sensor`).
    #[arg(long)]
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
    /// Path to PID metadata file (defaults to ~/.aifragments-factory/factoryd.pid.json).
    #[arg(long)]
    pub pid_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
pub struct LogsArgs {
    /// Path to background daemon log file (defaults to ~/.aifragments-factory/factoryd.log).
    #[arg(long)]
    pub log_file: Option<PathBuf>,

    /// Number of trailing lines to print.
    #[arg(short = 'n', long, default_value_t = 100)]
    pub lines: usize,

    /// Follow appended log output until Ctrl-C.
    #[arg(short = 'f', long, default_value_t = false)]
    pub follow: bool,
}

/// Execute a `DaemonCommand`. `subcommand_prefix` is empty for `factoryd` and `["daemon"]` for `factory`.
pub async fn run_daemon_cli(
    command: DaemonCommand,
    subcommand_prefix: Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        DaemonCommand::Run(args) => run_foreground(args).await,
        DaemonCommand::Start(args) => {
            let pid_file = args.pid_file.unwrap_or_else(lifecycle::default_pid_file);
            let log_file = args.log_file.unwrap_or_else(lifecycle::default_log_file);
            match lifecycle::start_background(StartBackgroundOptions {
                bind: args.bind,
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
            let pid_file = args.pid_file.unwrap_or_else(lifecycle::default_pid_file);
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
            let pid_file = args.pid_file.unwrap_or_else(lifecycle::default_pid_file);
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
    use std::io::{Read, Seek, SeekFrom};

    let log_file = args.log_file.unwrap_or_else(lifecycle::default_log_file);
    if !log_file.exists() {
        eprintln!("No log file found at {}", log_file.display());
        std::process::exit(1);
    }

    let content = std::fs::read_to_string(&log_file)?;
    let all_lines: Vec<&str> = content.lines().collect();
    let start = all_lines.len().saturating_sub(args.lines);
    for line in &all_lines[start..] {
        println!("{line}");
    }

    if !args.follow {
        return Ok(());
    }

    let mut pos = std::fs::metadata(&log_file)?.len();
    let mut interval = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = interval.tick() => {
                if let Ok(mut file) = std::fs::File::open(&log_file)
                    && let Ok(meta) = file.metadata()
                {
                    if meta.len() < pos {
                        pos = 0; // log truncated/rotated
                    }
                    if meta.len() > pos && file.seek(SeekFrom::Start(pos)).is_ok() {
                        let mut buf = String::new();
                        if file.read_to_string(&mut buf).is_ok() {
                            print!("{buf}");
                            pos = meta.len();
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Resolve the PR sensor plugin from explicit CLI flags first, falling back to `FACTORY_PR_PLUGIN_*` env vars.
pub fn resolve_pr_plugin_from_args(
    args: &RunArgs,
) -> Option<Arc<dyn factory_plugins::PrSensorPlugin>> {
    let cmd = args
        .pr_plugin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let plugin_id = args
        .pr_plugin_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("pr-sensor");
    Some(Arc::new(JsonRpcStdioPrPlugin::new(
        plugin_id,
        cmd,
        args.pr_plugin_args.clone(),
    )))
}

pub async fn run_foreground(args: RunArgs) -> Result<(), Box<dyn std::error::Error>> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "factory_daemon=info,tower_http=info".into()),
        )
        .try_init();

    // P0 #2 & P1 #4: Acquire exclusive daemon lock AND bind the listener BEFORE opening
    // live SQLite or running state-mutating startup reconciliation!
    let mut daemon_lock = if let Some(pid_file) = args.pid_file.clone() {
        Some(DaemonLock::acquire(pid_file).map_err(std::io::Error::other)?)
    } else {
        None
    };

    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    let bound_addr = listener.local_addr()?;

    let data_root = lifecycle::default_data_root();
    let raw_work_root = args
        .work_root
        .clone()
        .unwrap_or_else(|| data_root.join("work"));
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

    let cli_plugin = resolve_pr_plugin_from_args(&args);

    let store = if args.demo {
        let s = FactoryStore::open_in_memory()?;
        demo::seed_demo(&s)?;
        s
    } else {
        let db_path = args.db.unwrap_or_else(|| data_root.join("state.db"));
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
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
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
