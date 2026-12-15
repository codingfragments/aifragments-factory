use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use factory_daemon::lifecycle::{
    self, DaemonLock, DaemonPidInfo, DaemonStatus, StartBackgroundOptions,
};
use factory_daemon::{AppState, build_app, watcher};
use factory_harness::PiHarnessAdapter;
use factory_mux::RexAdapter;
use factory_store::{FactoryStore, demo};
use factory_transport::LocalTransport;
use tracing::info;

#[derive(Debug, Parser)]
#[command(
    name = "factoryd",
    about = "aifragments-factory Coordinator Daemon (run | start | stop | status)",
    args_conflicts_with_subcommands = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<DaemonCommand>,

    #[command(flatten)]
    run_args: RunArgs,
}

#[derive(Debug, Subcommand)]
enum DaemonCommand {
    /// Run factoryd in the foreground on the console (graceful SIGINT/SIGTERM shutdown).
    Run(RunArgs),
    /// Start factoryd detached in the background, logging to a file and recording its PID.
    Start(StartArgs),
    /// Gracefully stop a background factoryd instance via SIGTERM.
    Stop(ControlArgs),
    /// Show whether factoryd is running, its PID, URL, mode, and health.
    Status(ControlArgs),
}

#[derive(Debug, Clone, Args)]
struct RunArgs {
    /// Local bind address (strictly loopback by default).
    #[arg(long, default_value = "127.0.0.1:4170")]
    bind: SocketAddr,

    /// Path to persistent SQLite state database (ignored when --demo is set).
    #[arg(long)]
    db: Option<PathBuf>,

    /// Worker root directory for stages, bundles, and workspaces.
    #[arg(long)]
    work_root: Option<PathBuf>,

    /// Boot in isolated Demo Mode with deterministic in-memory fixtures.
    #[arg(long, default_value_t = false)]
    demo: bool,

    /// Optional PID metadata file managed while running (set automatically by `start`).
    #[arg(long)]
    pid_file: Option<PathBuf>,

    /// Optional log file path recorded into PID metadata.
    #[arg(long)]
    log_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
struct StartArgs {
    /// Local bind address (strictly loopback by default).
    #[arg(long, default_value = "127.0.0.1:4170")]
    bind: SocketAddr,

    /// Path to persistent SQLite state database (ignored when --demo is set).
    #[arg(long)]
    db: Option<PathBuf>,

    /// Worker root directory for stages, bundles, and workspaces.
    #[arg(long)]
    work_root: Option<PathBuf>,

    /// Boot in isolated Demo Mode with deterministic in-memory fixtures.
    #[arg(long, default_value_t = false)]
    demo: bool,

    /// Path to PID metadata file (defaults to ~/.aifragments-factory/factoryd.pid.json).
    #[arg(long)]
    pid_file: Option<PathBuf>,

    /// Path to background daemon log file (defaults to ~/.aifragments-factory/factoryd.log).
    #[arg(long)]
    log_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Args)]
struct ControlArgs {
    /// Path to PID metadata file (defaults to ~/.aifragments-factory/factoryd.pid.json).
    #[arg(long)]
    pid_file: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        None => run_foreground(cli.run_args).await,
        Some(DaemonCommand::Run(args)) => run_foreground(args).await,
        Some(DaemonCommand::Start(args)) => {
            let pid_file = args.pid_file.unwrap_or_else(lifecycle::default_pid_file);
            let log_file = args.log_file.unwrap_or_else(lifecycle::default_log_file);
            match lifecycle::start_background(StartBackgroundOptions {
                bind: args.bind,
                db: args.db,
                work_root: args.work_root,
                demo: args.demo,
                pid_file,
                log_file: log_file.clone(),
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
        Some(DaemonCommand::Stop(args)) => {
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
        Some(DaemonCommand::Status(args)) => {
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
    }
}

async fn run_foreground(args: RunArgs) -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "factory_daemon=info,tower_http=info".into()),
        )
        .init();

    // P0 #2 & P1 #4: Acquire exclusive daemon lock AND bind the listener BEFORE opening
    // live SQLite or running state-mutating startup reconciliation!
    let mut daemon_lock = if let Some(pid_file) = args.pid_file {
        Some(DaemonLock::acquire(pid_file).map_err(std::io::Error::other)?)
    } else {
        None
    };

    let listener = tokio::net::TcpListener::bind(args.bind).await?;
    let bound_addr = listener.local_addr()?;

    let data_root = lifecycle::default_data_root();
    let raw_work_root = args.work_root.unwrap_or_else(|| data_root.join("work"));
    let work_root = if raw_work_root.is_absolute() {
        raw_work_root
    } else {
        std::env::current_dir()?.join(raw_work_root)
    };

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

    let state = AppState::new(
        store,
        Arc::new(LocalTransport::local()),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        work_root,
        args.demo,
    );
    state.ensure_live_defaults()?;
    watcher::reconcile_stranded_launch_intents(&state)
        .map_err(|e| std::io::Error::other(format!("startup reconciliation failed: {e}")))?;

    // Publish PID metadata only after lock, bind, DB init, reconciliation, and OS identity probe succeed.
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
    let app = build_app(state.clone());

    info!(
        "factoryd listening on http://{} (pid={}, demo_mode={})",
        bound_addr,
        std::process::id(),
        args.demo
    );

    // P1 #3: Trigger shutdown watch channel so open `/api/events` SSE streams & watcher terminate,
    // AND enforce a bounded 3s server drain deadline so a stalled client can never hang shutdown.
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
        info!("factoryd shutting down cleanly");
    }
}
