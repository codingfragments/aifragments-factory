use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use factory_daemon::{AppState, build_app, watcher};
use factory_harness::PiHarnessAdapter;
use factory_mux::RexAdapter;
use factory_store::{FactoryStore, demo};
use factory_transport::LocalTransport;
use tracing::info;

#[derive(Debug, Parser)]
#[command(
    name = "factoryd",
    about = "aifragments-factory Coordinator Daemon (M0 Walking Skeleton)"
)]
struct Cli {
    /// Local bind address (strictly loopback by default).
    #[arg(long, default_value = "127.0.0.1:4170")]
    bind: SocketAddr,

    /// Path to persistent SQLite state database (ignored when --demo is set).
    #[arg(long)]
    db: Option<PathBuf>,

    /// Worker root directory for stages, bundles, and workspaces.
    #[arg(long)]
    work_root: Option<PathBuf>,

    /// Boot in isolated Static Demo Mode with deterministic in-memory fixtures.
    #[arg(long, default_value_t = false)]
    demo: bool,
}

fn default_data_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".aifragments-factory"))
        .unwrap_or_else(|| PathBuf::from(".aifragments-factory"))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "factory_daemon=info,tower_http=info".into()),
        )
        .init();

    let cli = Cli::parse();
    let data_root = default_data_root();
    let raw_work_root = cli.work_root.unwrap_or_else(|| data_root.join("work"));
    // P2-13: Always absolutize --work-root so worker paths stay valid inside repo cwd.
    let work_root = if raw_work_root.is_absolute() {
        raw_work_root
    } else {
        std::env::current_dir()?.join(raw_work_root)
    };

    let store = if cli.demo {
        let s = FactoryStore::open_in_memory()?;
        demo::seed_demo(&s)?;
        s
    } else {
        let db_path = cli.db.unwrap_or_else(|| data_root.join("state.db"));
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
        cli.demo,
    );
    state.ensure_live_defaults()?;
    // Reconcile stranded Queued launch intents synchronously BEFORE accepting HTTP requests
    // so a fresh launch arriving during startup is never misclassified as stranded.
    watcher::reconcile_stranded_launch_intents(&state)
        .map_err(|e| std::io::Error::other(format!("startup reconciliation failed: {e}")))?;

    let _watcher = watcher::spawn_stage_watcher(state.clone());
    let app = build_app(state);

    let listener = tokio::net::TcpListener::bind(cli.bind).await?;
    info!(
        "factoryd listening on http://{} (demo_mode={})",
        cli.bind, cli.demo
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    info!("factoryd shutting down cleanly");
}
