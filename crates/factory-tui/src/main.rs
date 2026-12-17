use std::io;
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use factory_tui::{
    App, AppCommand, CommandResult, DEFAULT_DAEMON_URL, DemoTuiClient, HttpTuiClient, SseSignal,
    ThemeKind, TuiBackend, render,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliTheme {
    Macchiato,
    Latte,
}

impl From<CliTheme> for ThemeKind {
    fn from(value: CliTheme) -> Self {
        match value {
            CliTheme::Macchiato => ThemeKind::Macchiato,
            CliTheme::Latte => ThemeKind::Latte,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "factory-tui",
    version,
    about = "Native Ratatui terminal cockpit for aifragments-factory"
)]
struct Cli {
    /// Base URL of the running factoryd coordinator daemon
    #[arg(long, default_value = DEFAULT_DAEMON_URL)]
    url: String,

    /// Boot in standalone --demo mode with deterministic in-memory fixtures (no factoryd required)
    #[arg(long)]
    demo: bool,

    /// Initial Catppuccin flavor (`t` toggles at runtime)
    #[arg(long, value_enum, default_value_t = CliTheme::Macchiato)]
    theme: CliTheme,

    /// Fallback snapshot poll interval in milliseconds (SSE pushes instant updates when connected)
    #[arg(long, default_value_t = 5000)]
    poll_ms: u64,
}

/// RAII terminal guard guaranteeing raw mode and alternate screen are ALWAYS restored on exit or panic.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen)?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

fn spawn_command(
    backend: Arc<dyn TuiBackend>,
    cmd: AppCommand,
    res_tx: mpsc::UnboundedSender<CommandResult>,
) {
    tokio::spawn(async move {
        let result = match cmd {
            AppCommand::Refresh => CommandResult::StateLoaded(
                backend
                    .fetch_state()
                    .await
                    .map(Box::new)
                    .map_err(|e| e.to_string()),
            ),
            AppCommand::ResolveGate { gate_id, response } => CommandResult::GateResolved {
                gate_id: gate_id.clone(),
                result: backend
                    .resolve_gate(&gate_id, response)
                    .await
                    .map_err(|e| e.to_string()),
            },
            AppCommand::FocusRex { attempt_id } => CommandResult::RexFocused {
                attempt_id: attempt_id.clone(),
                result: backend
                    .focus_rex(&attempt_id, None)
                    .await
                    .map_err(|e| e.to_string()),
            },
            AppCommand::CreateFeedback(req) => CommandResult::FeedbackCreated(
                backend
                    .create_feedback(req)
                    .await
                    .map_err(|e| e.to_string()),
            ),
            AppCommand::Quit => return,
        };
        let _ = res_tx.send(result);
    });
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let poll_ms = cli.poll_ms.clamp(500, 60_000);

    let (backend, sse_client): (Arc<dyn TuiBackend>, Option<HttpTuiClient>) = if cli.demo {
        (Arc::new(DemoTuiClient::new()?), None)
    } else {
        let http = HttpTuiClient::new(&cli.url)?;
        (Arc::new(http.clone()), Some(http))
    };

    // Fetch initial snapshot (if live daemon is unreachable, fall back cleanly to standalone --demo with a warning!)
    let (backend, sse_client, initial_snapshot, fallback_msg): (
        Arc<dyn TuiBackend>,
        Option<HttpTuiClient>,
        factory_domain::FactorySnapshot,
        Option<String>,
    ) = match backend.fetch_state().await {
        Ok(snap) => (backend, sse_client, snap, None),
        Err(err) if !cli.demo => {
            let demo = Arc::new(DemoTuiClient::new()?);
            let snap = demo.fetch_state().await?;
            let msg = format!(
                "factoryd unreachable at {} ({err}) — running standalone --demo fixtures",
                cli.url
            );
            (demo, None, snap, Some(msg))
        }
        Err(err) => return Err(err.into()),
    };

    let mut app = App::new(
        initial_snapshot,
        cli.theme.into(),
        backend.is_demo(),
        backend.endpoint_label(),
    );
    if let Some(msg) = fallback_msg {
        app.set_toast(factory_tui::ToastTone::Warn, msg);
    }

    let (sse_tx, mut sse_rx) = mpsc::unbounded_channel::<SseSignal>();
    let (res_tx, mut res_rx) = mpsc::unbounded_channel::<CommandResult>();
    let (shut_tx, shut_rx) = watch::channel(false);

    let _sse_handle = sse_client.map(|c| c.spawn_sse_listener(sse_tx, shut_rx.clone()));

    // Spawn dedicated blocking crossterm event reader so keyboard input never starves Tokio
    let (key_tx, mut key_rx) = mpsc::unbounded_channel::<Event>();
    let key_shut = shut_rx.clone();
    std::thread::spawn(move || {
        while !*key_shut.borrow() {
            if event::poll(Duration::from_millis(50)).unwrap_or(false)
                && let Ok(ev) = event::read()
                && key_tx.send(ev).is_err()
            {
                break;
            }
            if key_shut.has_changed().unwrap_or(false) && *key_shut.borrow() {
                break;
            }
        }
    });

    let _guard = TerminalGuard::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    terminal.clear()?;

    let mut poll_interval = tokio::time::interval(Duration::from_millis(poll_ms));
    poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        terminal.draw(|frame| render(frame, &app))?;
        if app.should_quit {
            break;
        }

        tokio::select! {
            Some(ev) = key_rx.recv() => {
                if let Event::Key(key) = ev
                    && key.kind == KeyEventKind::Press
                    && let Some(cmd) = app.handle_key(key)
                {
                    if matches!(cmd, AppCommand::Quit) {
                        break;
                    }
                    spawn_command(backend.clone(), cmd, res_tx.clone());
                }
            }
            Some(sig) = sse_rx.recv() => {
                match sig {
                    SseSignal::Connected => {
                        app.sse_connected = true;
                        spawn_command(backend.clone(), AppCommand::Refresh, res_tx.clone());
                    }
                    SseSignal::Disconnected => {
                        app.sse_connected = false;
                    }
                    SseSignal::RefreshNeeded => {
                        spawn_command(backend.clone(), AppCommand::Refresh, res_tx.clone());
                    }
                }
            }
            Some(res) = res_rx.recv() => {
                if let Some(follow_up) = app.apply_command_result(res) {
                    spawn_command(backend.clone(), follow_up, res_tx.clone());
                }
            }
            _ = poll_interval.tick(), if !backend.is_demo() => {
                spawn_command(backend.clone(), AppCommand::Refresh, res_tx.clone());
            }
        }
    }

    let _ = shut_tx.send(true);
    Ok(())
}
