use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossterm::cursor::Show;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::{mpsc, watch};

use crate::app::{App, AppCommand, CommandResult, ToastTone};
use crate::client::{DemoTuiClient, HttpTuiClient, SseSignal, TuiBackend};
use crate::theme::ThemeKind;
use crate::ui::render;

static RAW_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);
static ALT_SCREEN_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Idempotent terminal restoration invoked on normal exit, partial-init rollback, AND panic hook.
fn restore_terminal() {
    if ALT_SCREEN_ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
    } else {
        let _ = execute!(io::stdout(), Show);
    }
    if RAW_MODE_ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = disable_raw_mode();
    }
}

/// RAII terminal guard that arms cleanup immediately after enabling raw mode and installs a panic hook.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            prev_hook(info);
        }));

        enable_raw_mode()?;
        RAW_MODE_ACTIVE.store(true, Ordering::SeqCst);

        // Arm alternate-screen cleanup BEFORE writing the escape sequence so even a flush error rolls back cleanly.
        ALT_SCREEN_ACTIVE.store(true, Ordering::SeqCst);
        if let Err(err) = execute!(io::stdout(), EnterAlternateScreen) {
            restore_terminal();
            return Err(err);
        }
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

#[derive(Debug, Clone)]
pub struct TuiRunOptions {
    pub url: String,
    pub demo: bool,
    pub theme: ThemeKind,
    pub poll_ms: u64,
    pub no_color: bool,
}

fn spawn_command(
    backend: Arc<dyn TuiBackend>,
    cmd: AppCommand,
    refresh_seq: u64,
    res_tx: mpsc::UnboundedSender<CommandResult>,
) {
    tokio::spawn(async move {
        let result = match cmd {
            AppCommand::Refresh => CommandResult::StateLoaded {
                seq: refresh_seq,
                result: backend
                    .fetch_state()
                    .await
                    .map(Box::new)
                    .map_err(|e| e.to_string()),
            },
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
            AppCommand::StartQueuedRequirement { requirement_id } => {
                CommandResult::QueuedRequirementStarted {
                    requirement_id: requirement_id.clone(),
                    result: backend
                        .start_queued_requirement(
                            &requirement_id,
                            factory_domain::StartQueuedRequirementRequest::default(),
                        )
                        .await
                        .map_err(|e| e.to_string()),
                }
            }
            AppCommand::LoadConcurrencyReport {
                gate_id,
                artifact_id,
            } => CommandResult::ConcurrencyReportLoaded {
                gate_id,
                result: match backend.fetch_artifact_content(&artifact_id).await {
                    Ok(art) => {
                        serde_json::from_str::<factory_domain::PlanConcurrencyReport>(&art.content)
                            .map_err(|e| e.to_string())
                    }
                    Err(e) => Err(e.to_string()),
                },
            },
            AppCommand::Quit => return,
        };
        let _ = res_tx.send(result);
    });
}

/// Launch the interactive Ratatui TUI cockpit (shared by `factory-tui` and unified `factory tui`).
pub async fn run_tui(opts: TuiRunOptions) -> Result<(), Box<dyn std::error::Error>> {
    let poll_ms = opts.poll_ms.clamp(500, 60_000);

    let (backend, sse_client): (Arc<dyn TuiBackend>, Option<HttpTuiClient>) = if opts.demo {
        (Arc::new(DemoTuiClient::new()?), None)
    } else {
        let http = HttpTuiClient::new(&opts.url)?;
        (Arc::new(http.clone()), Some(http))
    };

    let (backend, sse_client, initial_snapshot, fallback_msg): (
        Arc<dyn TuiBackend>,
        Option<HttpTuiClient>,
        factory_domain::FactorySnapshot,
        Option<String>,
    ) = match backend.fetch_state().await {
        Ok(snap) => (backend, sse_client, snap, None),
        Err(err) if !opts.demo && err.is_connectivity_error() => {
            let demo = Arc::new(DemoTuiClient::new()?);
            let snap = demo.fetch_state().await?;
            let msg = format!(
                "factoryd unreachable at {} ({err}) — running standalone --demo fixtures",
                opts.url
            );
            (demo, None, snap, Some(msg))
        }
        Err(err) => return Err(err.into()),
    };

    let mut app = App::new(
        initial_snapshot,
        opts.theme,
        backend.is_standalone_demo(),
        backend.endpoint_label(),
    );
    app.no_color = opts.no_color;
    if let Some(msg) = fallback_msg {
        app.set_toast(ToastTone::Warn, msg);
    }

    let (sse_tx, mut sse_rx) = mpsc::unbounded_channel::<SseSignal>();
    let (res_tx, mut res_rx) = mpsc::unbounded_channel::<CommandResult>();
    let (shut_tx, shut_rx) = watch::channel(false);

    let _sse_handle = sse_client.map(|c| c.spawn_sse_listener(sse_tx, shut_rx.clone()));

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
        }
    });

    let _guard = TerminalGuard::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    terminal.clear()?;

    let mut poll_interval = tokio::time::interval(Duration::from_millis(poll_ms));
    poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut refresh_in_flight = false;
    let mut refresh_dirty = false;
    let request_refresh =
        |app: &mut App,
         in_flight: &mut bool,
         dirty: &mut bool,
         backend: &Arc<dyn TuiBackend>,
         res_tx: &mpsc::UnboundedSender<CommandResult>| {
            if *in_flight {
                *dirty = true;
                return;
            }
            *in_flight = true;
            *dirty = false;
            let seq = app.next_refresh_seq();
            spawn_command(backend.clone(), AppCommand::Refresh, seq, res_tx.clone());
        };

    loop {
        if let Ok(size) = terminal.size() {
            app.update_terminal_size(size.width, size.height);
        }
        terminal.draw(|frame| render(frame, &app))?;
        if app.should_quit {
            break;
        }

        tokio::select! {
            Some(ev) = key_rx.recv() => {
                match ev {
                    Event::Resize(cols, rows) => {
                        app.update_terminal_size(cols, rows);
                    }
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        if let Some(cmd) = app.handle_key(key) {
                            match cmd {
                                AppCommand::Quit => break,
                                AppCommand::Refresh => request_refresh(
                                    &mut app,
                                    &mut refresh_in_flight,
                                    &mut refresh_dirty,
                                    &backend,
                                    &res_tx,
                                ),
                                other => spawn_command(backend.clone(), other, 0, res_tx.clone()),
                            }
                        }
                    }
                    _ => {}
                }
            }
            Some(sig) = sse_rx.recv() => {
                match sig {
                    SseSignal::Connected => {
                        app.sse_connected = true;
                        request_refresh(
                            &mut app,
                            &mut refresh_in_flight,
                            &mut refresh_dirty,
                            &backend,
                            &res_tx,
                        );
                    }
                    SseSignal::Disconnected => {
                        app.sse_connected = false;
                    }
                    SseSignal::RefreshNeeded => {
                        request_refresh(
                            &mut app,
                            &mut refresh_in_flight,
                            &mut refresh_dirty,
                            &backend,
                            &res_tx,
                        );
                    }
                }
            }
            Some(res) = res_rx.recv() => {
                let was_refresh = matches!(res, CommandResult::StateLoaded { .. });
                if was_refresh {
                    refresh_in_flight = false;
                }
                if let Some(follow_up) = app.apply_command_result(res) {
                    match follow_up {
                        AppCommand::Refresh => request_refresh(
                            &mut app,
                            &mut refresh_in_flight,
                            &mut refresh_dirty,
                            &backend,
                            &res_tx,
                        ),
                        AppCommand::Quit => break,
                        other => spawn_command(backend.clone(), other, 0, res_tx.clone()),
                    }
                }
                if was_refresh && refresh_dirty {
                    request_refresh(
                        &mut app,
                        &mut refresh_in_flight,
                        &mut refresh_dirty,
                        &backend,
                        &res_tx,
                    );
                }
            }
            _ = poll_interval.tick(), if !backend.is_standalone_demo() => {
                request_refresh(
                    &mut app,
                    &mut refresh_in_flight,
                    &mut refresh_dirty,
                    &backend,
                    &res_tx,
                );
            }
        }
    }

    let _ = shut_tx.send(true);
    Ok(())
}
