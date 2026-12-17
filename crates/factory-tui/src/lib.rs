pub mod app;
pub mod client;
pub mod dag;
pub mod theme;
pub mod ui;

pub use app::{ActiveModal, ActiveTab, App, AppCommand, CommandResult, Toast, ToastTone};
pub use client::{
    DEFAULT_DAEMON_URL, DemoTuiClient, HttpTuiClient, SseSignal, TuiBackend, TuiError, TuiResult,
    normalize_daemon_url,
};
pub use dag::{
    DagLine, DagLineTone, active_plan_progress, build_ascii_dag_lines, focusable_attempt_for_run,
    latest_attempt_for_run, resolve_run_semantic_column, run_needs_attention,
};
pub use theme::{ThemeKind, ThemePalette, contrast_ratio};
pub use ui::{buffer_to_svg, render};

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use factory_daemon::{AppState, build_app};
    use factory_domain::*;
    use factory_harness::PiHarnessAdapter;
    use factory_mux::RexAdapter;
    use factory_store::FactoryStore;
    use factory_transport::LocalTransport;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use tokio::sync::{mpsc, watch};

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[tokio::test]
    async fn demo_tui_renders_all_views_and_completes_gate_feedback_rex_and_theme_flows() {
        let client = DemoTuiClient::new().unwrap();
        let snap = client.fetch_state().await.unwrap();
        let mut app = App::new(snap, ThemeKind::Macchiato, true, client.endpoint_label());

        // 1. Render Runs + ASCII DAG view cleanly in both Macchiato & Latte
        let mut terminal = Terminal::new(TestBackend::new(140, 42)).unwrap();
        terminal.draw(|f| render(f, &app)).unwrap();
        let rendered_dark: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered_dark.contains("aifragments-factory"));
        assert!(rendered_dark.contains("7-COL BOARD"));
        assert!(rendered_dark.contains("Task-History DAG"));

        // Toggle theme to Catppuccin Latte
        app.handle_key(key(KeyCode::Char('t')));
        assert_eq!(app.theme, ThemeKind::Latte);
        terminal.draw(|f| render(f, &app)).unwrap();
        let svg = buffer_to_svg(terminal.backend().buffer(), app.palette());
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("#dce0e8")); // Latte crust background

        // 2. Select stacked v2 run and resolve its HumanStageDecision gate via modal
        app.selected_run_id = Some("run-atlas-stacked-v2".into());
        app.handle_key(key(KeyCode::Char('g')));
        assert!(matches!(app.modal, Some(ActiveModal::Gate(_))));
        terminal.draw(|f| render(f, &app)).unwrap();

        let cmd = app.handle_key(key(KeyCode::Enter)).unwrap();
        let AppCommand::ResolveGate { gate_id, response } = cmd else {
            panic!("expected ResolveGate command, got {cmd:?}");
        };
        assert_eq!(gate_id, "gate-gw-web-pr-signoff");
        assert_eq!(response["transition"], "approve");

        let resp = client.resolve_gate(&gate_id, response).await;
        let follow_up = app.apply_command_result(CommandResult::GateResolved {
            gate_id: gate_id.clone(),
            result: resp.map_err(|e| e.to_string()),
        });
        assert_eq!(follow_up, Some(AppCommand::Refresh));
        assert!(app.modal.is_none());

        let updated = client.fetch_state().await.unwrap();
        app.update_snapshot(updated);
        assert!(
            !app.pending_gates()
                .iter()
                .any(|g| g.id == "gate-gw-web-pr-signoff")
        );

        // 3. One-key Rex focus jump (`x`) on run-m1b-tui (PausedForTakeover)
        app.selected_run_id = Some("run-m1b-tui".into());
        let rex_cmd = app.handle_key(key(KeyCode::Char('x'))).unwrap();
        let AppCommand::FocusRex { attempt_id } = rex_cmd else {
            panic!("expected FocusRex command, got {rex_cmd:?}");
        };
        let focus_res = client.focus_rex(&attempt_id, None).await;
        app.apply_command_result(CommandResult::RexFocused {
            attempt_id,
            result: focus_res.map_err(|e| e.to_string()),
        });
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.message.contains("rex focus -s"))
        );

        // 4. Global Local Feedback hotkey (`f`) saves into SQLite feedback_items
        app.handle_key(key(KeyCode::Char('f')));
        assert!(matches!(app.modal, Some(ActiveModal::Feedback(_))));
        for ch in "TUI keyboard flow rocks".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        let fb_cmd = app.handle_key(key(KeyCode::Enter)).unwrap();
        let AppCommand::CreateFeedback(req) = fb_cmd else {
            panic!("expected CreateFeedback command, got {fb_cmd:?}");
        };
        assert_eq!(req.title, "TUI keyboard flow rocks");
        assert_eq!(req.run_id.as_deref(), Some("run-m1b-tui"));
        let created_fb = client.create_feedback(req).await.unwrap();
        app.apply_command_result(CommandResult::FeedbackCreated(Ok(created_fb)));
        let after_fb = client.fetch_state().await.unwrap();
        assert!(
            after_fb
                .feedback_items
                .iter()
                .any(|f| f.title == "TUI keyboard flow rocks")
        );

        // 5. Render Gates tab, Hub tab, Help modal, and tiny-terminal guard without panic
        app.handle_key(key(KeyCode::Char('2')));
        terminal.draw(|f| render(f, &app)).unwrap();
        app.handle_key(key(KeyCode::Char('3')));
        terminal.draw(|f| render(f, &app)).unwrap();
        app.handle_key(key(KeyCode::Char('?')));
        terminal.draw(|f| render(f, &app)).unwrap();

        let mut tiny = Terminal::new(TestBackend::new(40, 10)).unwrap();
        tiny.draw(|f| render(f, &app)).unwrap();
    }

    #[tokio::test]
    async fn live_http_tui_client_round_trips_real_factoryd_state_gate_rex_feedback_and_sse() {
        let store = FactoryStore::open_in_memory().unwrap();
        factory_store::demo::seed_demo(&store).unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::new(NodeId::local())),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            std::env::temp_dir().join("factory-tui-e2e"),
            true,
        );
        let router = build_app(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let base_url = format!("http://{addr}");
        let client = HttpTuiClient::new(&base_url).unwrap();

        // Start real SSE listener
        let (sse_tx, mut sse_rx) = mpsc::unbounded_channel();
        let (shut_tx, shut_rx) = watch::channel(false);
        let sse_handle = client.spawn_sse_listener(sse_tx, shut_rx);

        // Wait for SSE connected signal
        let connected = tokio::time::timeout(Duration::from_secs(3), sse_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(connected, SseSignal::Connected);

        // Fetch live snapshot
        let snap = client.fetch_state().await.unwrap();
        assert_eq!(snap.runs.len(), 7);
        assert!(snap.personas.iter().any(|p| p.id == "merge-verifier"));

        // Resolve HumanStageDecision gate over real HTTP
        let res = client
            .resolve_gate(
                "gate-gw-web-pr-signoff",
                serde_json::json!({ "transition": "approve" }),
            )
            .await
            .unwrap();
        assert!(res.ok);
        assert!(res.delivered);

        // SSE listener must receive a RefreshNeeded signal from the daemon broadcast!
        let mut saw_refresh = false;
        for _ in 0..5 {
            if let Ok(Some(sig)) = tokio::time::timeout(Duration::from_secs(2), sse_rx.recv()).await
                && sig == SseSignal::RefreshNeeded
            {
                saw_refresh = true;
                break;
            }
        }
        assert!(
            saw_refresh,
            "SSE listener must wake TUI on daemon broadcast"
        );

        // One-key Rex focus over real HTTP
        let focus = client.focus_rex("att-m1b-tui-impl-1", None).await.unwrap();
        assert!(matches!(focus, FocusOutcome::ManualHint { .. }));

        // Create local feedback over real HTTP
        let fb = client
            .create_feedback(CreateFeedbackRequest {
                kind: FeedbackKind::Polish,
                title: "Live HTTP TUI feedback".into(),
                notes: "Verified against real factoryd".into(),
                route: "/tui/runs".into(),
                project_id: Some("proj-factory".into()),
                run_id: Some("run-m1b-tui".into()),
                stage_id: Some("implement".into()),
                screenshot_path: None,
            })
            .await
            .unwrap();
        assert_eq!(fb.title, "Live HTTP TUI feedback");

        let _ = shut_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), sse_handle).await;
        server_task.abort();
    }

    #[test]
    fn url_validation_rejects_malformed_daemon_urls() {
        assert!(normalize_daemon_url("http://127.0.0.1:4170/").is_ok());
        assert_eq!(
            normalize_daemon_url("http://127.0.0.1:4170/").unwrap(),
            "http://127.0.0.1:4170"
        );
        assert!(normalize_daemon_url("ftp://127.0.0.1:4170").is_err());
        assert!(normalize_daemon_url("http://").is_err());
        assert!(normalize_daemon_url("http://127.0.0.1:4170 bad").is_err());
    }

    #[tokio::test]
    async fn all_five_gate_modal_variants_and_selection_stability_work_deterministically() {
        let client = DemoTuiClient::new().unwrap();
        let snap = client.fetch_state().await.unwrap();
        let mut app = App::new(snap.clone(), ThemeKind::Macchiato, true, "demo".into());

        // Selection persists across equivalent snapshot refreshes (SSE updates never hijack cursor)
        app.selected_run_id = Some("run-m1b-tui".into());
        app.update_snapshot(snap.clone());
        assert_eq!(app.selected_run_id.as_deref(), Some("run-m1b-tui"));

        // Verify all 5 gate types in seeded demo produce valid payloads matching daemon schema
        for gate in &snap.gates {
            if gate.status != GateStatus::Pending {
                continue;
            }
            let modal = crate::app::GateModalState::from_gate(gate);
            let payload = modal.build_response().unwrap();
            match gate.gate_type {
                GateType::Ask => assert!(payload.get("answers").is_some()),
                GateType::Brief => assert!(payload.get("answers").is_some()),
                GateType::Grill => assert!(payload.get("answer").is_some()),
                GateType::StageApproval => assert!(payload.get("approved").is_some()),
                GateType::HumanStageDecision => assert!(payload.get("transition").is_some()),
            }
        }

        // Duplicate Enter while submitting is ignored (prevents double-submit)
        app.selected_run_id = Some("run-atlas-stacked-v2".into());
        app.handle_key(key(KeyCode::Char('g')));
        assert!(app.handle_key(key(KeyCode::Enter)).is_some());
        assert!(app.submitting);
        assert!(app.handle_key(key(KeyCode::Enter)).is_none());

        // Optional deterministic SVG snapshot export for visual proof generation
        if let Ok(dir) = std::env::var("FACTORY_EXPORT_TUI_SVGS") {
            let out = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&out).unwrap();
            let fresh = client.fetch_state().await.unwrap();
            let mut vis = App::new(
                fresh,
                ThemeKind::Macchiato,
                true,
                "standalone --demo".into(),
            );
            vis.selected_run_id = Some("run-atlas-stacked-v2".into());
            let mut term = Terminal::new(TestBackend::new(146, 44)).unwrap();

            term.draw(|f| render(f, &vis)).unwrap();
            std::fs::write(
                out.join("tui-runs-dag-dark.svg"),
                buffer_to_svg(term.backend().buffer(), vis.palette()),
            )
            .unwrap();

            vis.theme = ThemeKind::Latte;
            term.draw(|f| render(f, &vis)).unwrap();
            std::fs::write(
                out.join("tui-runs-dag-light.svg"),
                buffer_to_svg(term.backend().buffer(), vis.palette()),
            )
            .unwrap();

            vis.theme = ThemeKind::Macchiato;
            vis.handle_key(key(KeyCode::Char('g')));
            term.draw(|f| render(f, &vis)).unwrap();
            std::fs::write(
                out.join("tui-gate-modal-dark.svg"),
                buffer_to_svg(term.backend().buffer(), vis.palette()),
            )
            .unwrap();

            vis.modal = None;
            vis.active_tab = ActiveTab::Hub;
            term.draw(|f| render(f, &vis)).unwrap();
            std::fs::write(
                out.join("tui-hub-dark.svg"),
                buffer_to_svg(term.backend().buffer(), vis.palette()),
            )
            .unwrap();
        }
    }
}
