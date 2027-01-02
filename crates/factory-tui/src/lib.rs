pub mod app;
pub mod client;
pub mod dag;
pub mod runner;
pub mod theme;
pub mod ui;

pub use app::{
    ActiveModal, ActiveTab, App, AppCommand, BriefFocus, CommandResult, MIN_TERMINAL_COLS,
    MIN_TERMINAL_ROWS, Toast, ToastTone,
};
pub use client::{
    DEFAULT_DAEMON_URL, DemoTuiClient, HttpTuiClient, SseSignal, TuiBackend, TuiError, TuiResult,
    normalize_daemon_url, validate_safe_path_id,
};
pub use dag::{
    DagLine, DagLineTone, active_plan_progress, build_ascii_dag_lines, focusable_attempt_for_run,
    latest_attempt_for_run, resolve_run_semantic_column, run_needs_attention,
};
pub use runner::{TuiRunOptions, run_tui};
pub use theme::{ThemeKind, ThemePalette, contrast_ratio};
pub use ui::{buffer_to_svg, exact_wrapped_rows, render};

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
    async fn demo_tui_requires_explicit_gate_choices_and_supports_all_cockpit_flows() {
        let client = DemoTuiClient::new().unwrap();
        let snap = client.fetch_state().await.unwrap();
        let mut app = App::new(snap, ThemeKind::Macchiato, true, client.endpoint_label());

        // 1. Render Runs + ASCII DAG view cleanly in both Macchiato & Latte
        let mut terminal = Terminal::new(TestBackend::new(146, 44)).unwrap();
        terminal.draw(|f| render(f, &app)).unwrap();
        let rendered_dark: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered_dark.contains("● DEMO"));
        assert!(rendered_dark.contains("7-COL BOARD"));
        assert!(rendered_dark.contains("Task-History DAG"));

        // Toggle theme to Catppuccin Latte
        app.handle_key(key(KeyCode::Char('t')));
        assert_eq!(app.theme, ThemeKind::Latte);
        terminal.draw(|f| render(f, &app)).unwrap();
        let svg = buffer_to_svg(terminal.backend().buffer(), app.palette());
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("#dce0e8"));

        // 2. P1-2: Pressing 'g' on a run with NO pending gates MUST NOT open another run's gate!
        app.selected_run_id = Some("run-m0-domain".into());
        app.handle_key(key(KeyCode::Char('g')));
        assert!(
            app.modal.is_none(),
            "Runs 'g' shortcut must NEVER open another run's gate"
        );
        assert!(
            app.toast
                .as_ref()
                .is_some_and(|t| t.message.contains("has no pending gates"))
        );

        // 3. P0-1: HumanStageDecision requires EXPLICIT Space selection before Enter submits
        app.selected_run_id = Some("run-atlas-stacked-v2".into());
        app.handle_key(key(KeyCode::Char('g')));
        assert!(matches!(app.modal, Some(ActiveModal::Gate(_))));
        assert!(
            app.handle_key(key(KeyCode::Enter)).is_none(),
            "untouched HumanStageDecision modal must refuse instant Enter submission"
        );
        // Select 'approve' explicitly via Space, then Enter
        app.handle_key(key(KeyCode::Char(' ')));
        let cmd = app.handle_key(key(KeyCode::Enter)).unwrap();
        let AppCommand::ResolveGate { gate_id, response } = cmd else {
            panic!("expected ResolveGate command, got {cmd:?}");
        };
        assert_eq!(gate_id, "gate-gw-web-pr-signoff");
        assert_eq!(response["transition"], "approve");

        let resp = client.resolve_gate(&gate_id, response.clone()).await;
        assert!(resp.is_ok());
        // P1-5: Identical idempotent retry MUST succeed (delegated to FactoryStore::resolve_gate)
        assert!(client.resolve_gate(&gate_id, response).await.is_ok());

        let follow_up = app.apply_command_result(CommandResult::GateResolved {
            gate_id: gate_id.clone(),
            result: resp.map_err(|e| e.to_string()),
        });
        assert_eq!(follow_up, Some(AppCommand::Refresh));
        assert!(app.modal.is_none());

        let updated = client.fetch_state().await.unwrap();
        let seq = app.next_refresh_seq();
        app.apply_command_result(CommandResult::StateLoaded {
            seq,
            result: Ok(Box::new(updated)),
        });
        assert!(
            !app.pending_gates()
                .iter()
                .any(|g| g.id == "gate-gw-web-pr-signoff")
        );

        // 4. One-key Rex focus jump (`x`) on run-m1b-tui (PausedForTakeover) opens copyable RexFallback modal!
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
        assert!(matches!(app.modal, Some(ActiveModal::RexFallback { .. })));
        // Verify full copyable command is visible even at 60x16 minimum terminal size!
        let mut rex_term = Terminal::new(TestBackend::new(60, 16)).unwrap();
        rex_term.draw(|f| render(f, &app)).unwrap();
        let rex_buf: String = rex_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rex_buf.contains("rex focus -s"));
        assert!(rex_buf.contains("rex-blk-ratatui-cockpit-01"));
        app.handle_key(key(KeyCode::Esc));
        assert!(app.modal.is_none());

        // 5. Global Local Feedback hotkey (`f`) saves into SQLite feedback_items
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
    }

    #[tokio::test]
    async fn p0_explicit_selection_custom_only_and_brief_structured_questions_work() {
        let client = DemoTuiClient::new().unwrap();
        let snap = client.fetch_state().await.unwrap();
        let mut app = App::new(snap.clone(), ThemeKind::Macchiato, true, "demo".into());

        // 1. P0-1: Untouched Ask gate refuses submission; custom-only answer submits empty `selected` + `custom`!
        let ask_gate = snap
            .gates
            .iter()
            .find(|g| g.gate_type == GateType::Ask && g.status == GateStatus::Pending)
            .unwrap();
        app.modal = Some(ActiveModal::Gate(crate::app::GateModalState::from_gate(
            ask_gate,
        )));
        assert!(app.handle_key(key(KeyCode::Enter)).is_none());

        // Toggle option ON then OFF (single-select deselect), then Tab to custom and type answer
        app.handle_key(key(KeyCode::Char(' ')));
        app.handle_key(key(KeyCode::Char(' ')));
        app.handle_key(key(KeyCode::Tab));
        for ch in "4000 lines custom".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        let ask_cmd = app.handle_key(key(KeyCode::Enter)).unwrap();
        let AppCommand::ResolveGate { response, .. } = ask_cmd else {
            panic!("expected ResolveGate");
        };
        let q_id = match &ask_gate.request {
            GatePayload::Ask { questions } => questions[0].id.clone(),
            _ => unreachable!(),
        };
        assert_eq!(
            response["answers"][&q_id]["selected"],
            serde_json::json!([])
        );
        assert_eq!(response["answers"][&q_id]["custom"], "4000 lines custom");
        app.submitting = false;

        // 2. P0-2: Brief gate exposes structured chunk/summary questions and refuses empty submission!
        let brief_gate = snap
            .gates
            .iter()
            .find(|g| g.gate_type == GateType::Brief && g.status == GateStatus::Pending)
            .unwrap();
        app.modal = Some(ActiveModal::Gate(crate::app::GateModalState::from_gate(
            brief_gate,
        )));
        // Untouched Brief with structured question refuses Enter
        assert!(app.handle_key(key(KeyCode::Enter)).is_none());
        // Select the structured Brief question's recommended option via Space, then Enter
        app.handle_key(key(KeyCode::Char(' ')));
        let brief_cmd = app.handle_key(key(KeyCode::Enter)).unwrap();
        let AppCommand::ResolveGate {
            response: brief_resp,
            ..
        } = brief_cmd
        else {
            panic!("expected Brief ResolveGate");
        };
        let answers_obj = brief_resp["answers"].as_object().unwrap();
        assert!(
            !answers_obj.is_empty(),
            "Brief submission must serialize structured question answers instead of empty map"
        );
    }

    #[tokio::test]
    async fn p1_1_p1_6_p1_7_p2_5_p2_6_regressions_stale_refresh_scrolling_tiny_terminal_and_context()
     {
        let client = DemoTuiClient::new().unwrap();
        let snap1 = client.fetch_state().await.unwrap();
        let mut snap2 = snap1.clone();
        snap2.gates.retain(|g| g.id != "gate-gw-web-pr-signoff");

        let mut app = App::new(snap1.clone(), ThemeKind::Macchiato, true, "demo".into());

        // P2-6: Manual refresh toast clears automatically on StateLoaded(Ok)
        let _ = app.handle_key(key(KeyCode::Char('r')));
        assert!(app.toast.as_ref().is_some_and(|t| t.is_refresh_progress));

        // P1-1: Out-of-order older refresh (seq=1) arriving AFTER newer refresh (seq=2) is discarded!
        let seq1 = app.next_refresh_seq();
        let seq2 = app.next_refresh_seq();
        app.apply_command_result(CommandResult::StateLoaded {
            seq: seq2,
            result: Ok(Box::new(snap2)),
        });
        assert!(
            app.toast.is_none(),
            "refresh progress toast must clear on Ok"
        );
        assert!(
            !app.pending_gates()
                .iter()
                .any(|g| g.id == "gate-gw-web-pr-signoff")
        );

        app.apply_command_result(CommandResult::StateLoaded {
            seq: seq1,
            result: Ok(Box::new(snap1)),
        });
        assert!(
            !app.pending_gates()
                .iter()
                .any(|g| g.id == "gate-gw-web-pr-signoff"),
            "stale seq=1 snapshot must NEVER resurrect already-resolved gate!"
        );

        // P1-6: At minimum 60x16 terminal, selecting the 7th (last) run keeps its `▶` marker visible!
        for _ in 0..10 {
            app.handle_key(key(KeyCode::Char('j')));
        }
        let mut min_term = Terminal::new(TestBackend::new(60, 16)).unwrap();
        min_term.draw(|f| render(f, &app)).unwrap();
        let min_buf: String = min_term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            min_buf.contains("▶ [DONE]"),
            "stateful ListState must scroll the 7th run into view at 60x16"
        );
        assert!(
            min_buf.contains("● DEMO"),
            "DEMO mode badge must remain visible at 60x16 width"
        );

        // P1-7: Below minimum dimensions, destructive keys ('g', 'f', 'x') are ignored!
        app.update_terminal_size(40, 10);
        app.handle_key(key(KeyCode::Char('g')));
        assert!(app.modal.is_none());
        app.handle_key(key(KeyCode::Char('f')));
        assert!(app.modal.is_none());
        app.update_terminal_size(120, 36);

        // P2-5: On Gates tab, feedback & Rex focus target the SELECTED GATE's run/attempt, not `selected_run()`
        app.selected_run_id = Some("run-m0-domain".into());
        app.handle_key(key(KeyCode::Char('2')));
        let expected_gate = app.selected_gate().unwrap().clone();
        assert_ne!(expected_gate.run_id, "run-m0-domain");
        app.handle_key(key(KeyCode::Char('f')));
        if let Some(ActiveModal::Feedback(ref fb)) = app.modal {
            assert_eq!(fb.run_id.as_deref(), Some(expected_gate.run_id.as_str()));
        } else {
            panic!("expected Feedback modal");
        }
        app.handle_key(key(KeyCode::Esc));

        let rex_cmd = app.handle_key(key(KeyCode::Char('x'))).unwrap();
        let AppCommand::FocusRex { attempt_id } = rex_cmd else {
            panic!("expected FocusRex command");
        };
        assert_eq!(attempt_id, expected_gate.attempt_id);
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

        let (sse_tx, mut sse_rx) = mpsc::unbounded_channel();
        let (shut_tx, shut_rx) = watch::channel(false);
        let sse_handle = client.spawn_sse_listener(sse_tx, shut_rx);

        let connected = tokio::time::timeout(Duration::from_secs(3), sse_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(connected, SseSignal::Connected);

        let snap = client.fetch_state().await.unwrap();
        assert!(snap.demo_mode);
        assert_eq!(snap.runs.len(), 7);

        // P1-3: Connecting to `factoryd --demo` displays DEMO-DAEMON badge, NOT misleading LIVE SSE!
        let mut live_app = App::new(
            snap.clone(),
            ThemeKind::Macchiato,
            false,
            client.endpoint_label(),
        );
        live_app.sse_connected = true;
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        term.draw(|f| render(f, &live_app)).unwrap();
        let hdr: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .take(120 * 3)
            .map(|c| c.symbol())
            .collect();
        assert!(hdr.contains("DEMO-DAEMON SSE"));

        // P1-5: Compare standalone DemoTuiClient vs real factoryd --demo after identical gate resolution!
        let demo_client = DemoTuiClient::new().unwrap();
        let gate_payload = serde_json::json!({ "transition": "approve" });
        let http_res = client
            .resolve_gate("gate-gw-web-pr-signoff", gate_payload.clone())
            .await
            .unwrap();
        let demo_res = demo_client
            .resolve_gate("gate-gw-web-pr-signoff", gate_payload)
            .await
            .unwrap();
        assert_eq!(http_res, demo_res);
        let http_after = client.fetch_state().await.unwrap();
        let demo_after = demo_client.fetch_state().await.unwrap();
        let http_run = http_after
            .runs
            .iter()
            .find(|r| r.id == "run-atlas-stacked-v2")
            .unwrap();
        let demo_run = demo_after
            .runs
            .iter()
            .find(|r| r.id == "run-atlas-stacked-v2")
            .unwrap();
        assert_eq!(http_run.status, demo_run.status);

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

        let focus = client.focus_rex("att-m1b-tui-impl-1", None).await.unwrap();
        assert!(matches!(focus, FocusOutcome::ManualHint { .. }));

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

        // P2-2: Assert clean prompt SSE shutdown (do not ignore timeout result!)
        let _ = shut_tx.send(true);
        tokio::time::timeout(Duration::from_secs(2), sse_handle)
            .await
            .expect("SSE listener must terminate promptly on shutdown")
            .expect("SSE task must not panic");
        server_task.abort();
    }

    #[test]
    fn url_and_identifier_validation_rejects_malformed_inputs() {
        assert!(normalize_daemon_url("http://127.0.0.1:4170/").is_ok());
        assert!(normalize_daemon_url("https://[::1]:8443").is_ok());
        assert!(normalize_daemon_url("ftp://127.0.0.1:4170").is_err());
        assert!(normalize_daemon_url("http://").is_err());
        assert!(normalize_daemon_url("http://:4170").is_err());
        assert!(normalize_daemon_url("http://127.0.0.1:4170?foo=1").is_err());
        assert!(normalize_daemon_url("http://127.0.0.1:4170#frag").is_err());
        assert!(normalize_daemon_url("http://user@127.0.0.1:4170").is_err());

        assert!(validate_safe_path_id("gate-gw-web-pr-signoff").is_ok());
        assert!(validate_safe_path_id("../escape").is_err());
        assert!(validate_safe_path_id("bad/id").is_err());
        assert!(validate_safe_path_id("").is_err());
    }

    #[tokio::test]
    async fn pass3_regressions_questionless_brief_jk_typing_all_untouched_gates_and_60x16_scrolling()
     {
        let client = DemoTuiClient::new().unwrap();
        let snap = client.fetch_state().await.unwrap();
        let mut app = App::new(snap.clone(), ThemeKind::Macchiato, true, "demo".into());

        // 1. P0: Questionless Brief refuses untouched Enter; explicit Space acknowledge succeeds!
        let questionless_brief = GateRecord {
            id: "gate-qless-brief".into(),
            run_id: "run-m2-ssh".into(),
            attempt_id: "att-m2-ssh-plan-1".into(),
            gate_type: GateType::Brief,
            status: GateStatus::Pending,
            request: GatePayload::Brief {
                title: "Architecture Summary".into(),
                goal: "Confirm outbound-only SSH design".into(),
                tray: None,
                chunks: vec![BriefChunk {
                    title: "Zero Inbound".into(),
                    main_point: "Coordinator always initiates SSH ControlMaster.".into(),
                    purpose: None,
                    key_points: vec!["No open worker ports".into()],
                    details: None,
                    remember: vec![],
                    questions: vec![],
                }],
                summary_questions: vec![],
            },
            response: None,
            created_at_ms: 1,
            resolved_at_ms: None,
        };
        assert!(questionless_brief.request.validate().is_ok());
        app.modal = Some(ActiveModal::Gate(crate::app::GateModalState::from_gate(
            &questionless_brief,
        )));
        assert!(
            app.handle_key(key(KeyCode::Enter)).is_none(),
            "untouched questionless Brief MUST NOT submit on instant Enter"
        );
        app.handle_key(key(KeyCode::Char(' '))); // explicitly acknowledge Brief
        assert!(app.handle_key(key(KeyCode::Enter)).is_some());
        app.submitting = false;
        app.modal = None;

        // 2. P1: Multi-question Brief (chunk optionless custom-only Q + summary choice Q) preserves 'j'/'k' & all Q IDs!
        let multi_brief = GateRecord {
            id: "gate-multi-brief".into(),
            run_id: "run-m2-ssh".into(),
            attempt_id: "att-m2-ssh-plan-1".into(),
            gate_type: GateType::Brief,
            status: GateStatus::Pending,
            request: GatePayload::Brief {
                title: "Multi-Q Brief".into(),
                goal: "Test chunk + summary questions".into(),
                tray: None,
                chunks: vec![BriefChunk {
                    title: "Chunk 1".into(),
                    main_point: "Custom open question".into(),
                    purpose: None,
                    key_points: vec![],
                    details: None,
                    remember: vec![],
                    questions: vec![AskQuestion {
                        id: "q-chunk-open".into(),
                        question: "Any constraints?".into(),
                        context: None,
                        multi_select: false,
                        options: vec![], // custom-only open question -> must focus QuestionCustom(0) directly!
                    }],
                }],
                summary_questions: vec![AskQuestion {
                    id: "q-summary-choice".into(),
                    question: "Proceed?".into(),
                    context: None,
                    multi_select: false,
                    options: vec![
                        AskOption {
                            label: "Yes".into(),
                            description: None,
                            recommended: true,
                            tradeoffs: vec![],
                        },
                        AskOption {
                            label: "Revise".into(),
                            description: None,
                            recommended: false,
                            tradeoffs: vec![],
                        },
                    ],
                }],
            },
            response: None,
            created_at_ms: 2,
            resolved_at_ms: None,
        };
        assert!(multi_brief.request.validate().is_ok());
        app.modal = Some(ActiveModal::Gate(crate::app::GateModalState::from_gate(
            &multi_brief,
        )));
        // Initial focus must land directly on QuestionCustom(0) because q-chunk-open has no options!
        for ch in "keep jobs".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        // Tab -> QuestionOptions(1), Space selects "Yes", Tab -> QuestionCustom(1), Tab -> Notes
        app.handle_key(key(KeyCode::Tab));
        app.handle_key(key(KeyCode::Char(' ')));
        app.handle_key(key(KeyCode::Tab));
        app.handle_key(key(KeyCode::Tab));
        for ch in "keep jobs in queue".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        let multi_cmd = app.handle_key(key(KeyCode::Enter)).unwrap();
        let AppCommand::ResolveGate { response, .. } = multi_cmd else {
            panic!("expected ResolveGate");
        };
        assert_eq!(response["answers"]["q-chunk-open"]["custom"], "keep jobs");
        assert_eq!(
            response["answers"]["q-summary-choice"]["selected"],
            serde_json::json!(["Yes"])
        );
        assert_eq!(response["notes"], "keep jobs in queue");
        app.submitting = false;
        app.modal = None;

        // 3. P2: Untouched StageApproval AND untouched Grill both refuse instant Enter!
        let stage_gate = snap
            .gates
            .iter()
            .find(|g| g.gate_type == GateType::StageApproval && g.status == GateStatus::Pending)
            .unwrap();
        app.modal = Some(ActiveModal::Gate(crate::app::GateModalState::from_gate(
            stage_gate,
        )));
        assert!(app.handle_key(key(KeyCode::Enter)).is_none());
        app.handle_key(key(KeyCode::Char('a')));
        let stage_cmd = app.handle_key(key(KeyCode::Enter)).unwrap();
        if let AppCommand::ResolveGate { response, .. } = stage_cmd {
            assert_eq!(response["approved"], true);
        } else {
            panic!("expected ResolveGate");
        }
        app.submitting = false;

        let grill_gate = snap
            .gates
            .iter()
            .find(|g| g.gate_type == GateType::Grill && g.status == GateStatus::Pending)
            .unwrap();
        app.modal = Some(ActiveModal::Gate(crate::app::GateModalState::from_gate(
            grill_gate,
        )));
        assert!(app.handle_key(key(KeyCode::Enter)).is_none());
        app.handle_key(key(KeyCode::Char(' ')));
        assert!(app.handle_key(key(KeyCode::Enter)).is_some());
        app.submitting = false;
        app.modal = None;

        // 4. P1/P2: Feedback modal at 60x16 renders Kind, Title, Notes (with long wrapped end), error, AND compact action bar!
        app.handle_key(key(KeyCode::Char('f')));
        // Trigger validation error on empty Title
        assert!(app.handle_key(key(KeyCode::Enter)).is_none());
        let mut term60 = Terminal::new(TestBackend::new(60, 16)).unwrap();
        term60.draw(|f| render(f, &app)).unwrap();
        let title_screen: String = term60
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(title_screen.contains("Error: Title is required"));
        assert!(title_screen.contains("▶ Title:"));
        assert!(title_screen.contains("Tab:Field Enter:Save Esc:Cancel"));

        // Switch to Notes: verify focused `▶ Notes` indicator, then type long text ending in ZZZEND
        app.handle_key(key(KeyCode::Tab));
        term60.draw(|f| render(f, &app)).unwrap();
        let notes_focus_screen: String = term60
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(notes_focus_screen.contains("▶ Notes:"));
        for ch in "Long feedback note wrapping across several rows at 60 cols ZZZEND".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        term60.draw(|f| render(f, &app)).unwrap();
        let notes_screen: String = term60
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(notes_screen.contains("ZZZEND"));

        // Tab -> Kind field must visibly show `▶ Kind`
        app.handle_key(key(KeyCode::Tab));
        term60.draw(|f| render(f, &app)).unwrap();
        let kind_screen: String = term60
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(kind_screen.contains("▶ Kind"));
        app.handle_key(key(KeyCode::Esc));

        // 5. P1: Ratatui native `exact_wrapped_rows` handles boundary spaces & combining grapheme clusters identically!
        let boundary = format!("{} {}", "a".repeat(46), "b".repeat(46));
        assert_eq!(
            exact_wrapped_rows(&[ratatui::text::Line::from(boundary)], 46),
            2,
            "boundary separator space must not add a phantom 3rd row"
        );
        let combining = "e\u{0301}".repeat(46);
        assert_eq!(
            exact_wrapped_rows(&[ratatui::text::Line::from(combining)], 46),
            1,
            "46 combining grapheme clusters must measure as 46 display columns (1 row)"
        );

        // 6. P1: Long single-chunk questionless Brief lets user read BOTH START_ANCHOR and END_ANCHOR at 60x16!
        let long_brief = GateRecord {
            id: "gate-long-brief".into(),
            run_id: "run-m2-ssh".into(),
            attempt_id: "att-m2-ssh-plan-1".into(),
            gate_type: GateType::Brief,
            status: GateStatus::Pending,
            request: GatePayload::Brief {
                title: "Long Single-Chunk Brief".into(),
                goal: "Inspect full wrapped chunk".into(),
                tray: None,
                chunks: vec![BriefChunk {
                    title: "Spec".into(),
                    main_point: format!(
                        "START_ANCHOR {} END_ANCHOR",
                        "middle details word ".repeat(16)
                    ),
                    purpose: None,
                    key_points: vec![],
                    details: None,
                    remember: vec![],
                    questions: vec![],
                }],
                summary_questions: vec![],
            },
            response: None,
            created_at_ms: 3,
            resolved_at_ms: None,
        };
        app.modal = Some(ActiveModal::Gate(crate::app::GateModalState::from_gate(
            &long_brief,
        )));
        term60.draw(|f| render(f, &app)).unwrap();
        let brief_top: String = term60
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            brief_top.contains("START_ANCHOR"),
            "Beginning of long Brief chunk must be visible BEFORE scrolling"
        );
        assert!(
            brief_top.contains("Acknowledge Brief"),
            "Acknowledge control must remain visible simultaneously"
        );
        for _ in 0..25 {
            app.handle_key(key(KeyCode::Down));
        }
        term60.draw(|f| render(f, &app)).unwrap();
        let brief_bottom: String = term60
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            brief_bottom.contains("END_ANCHOR"),
            "End of long single-chunk Brief must be reachable by visual-row scrolling"
        );
        app.handle_key(key(KeyCode::Esc));

        // 6b. P1/P2: Brief with 2 open-ended questions (Q2 spanning 8+ wrapped rows) + purpose/details/remember
        // makes Q2_BEGIN, Q2_MID, and Q2_END ALL reachable via scrolling at 60x16!
        let long_q_brief = GateRecord {
            id: "gate-long-q-brief".into(),
            run_id: "run-m2-ssh".into(),
            attempt_id: "att-m2-ssh-plan-1".into(),
            gate_type: GateType::Brief,
            status: GateStatus::Pending,
            request: GatePayload::Brief {
                title: "Two Open Questions".into(),
                goal: "Verify long structured question reachability".into(),
                tray: None,
                chunks: vec![BriefChunk {
                    title: "Transport".into(),
                    main_point: "Outbound SSH".into(),
                    purpose: Some("PURPOSE_SENTINEL".into()),
                    key_points: vec![],
                    details: Some("DETAILS_SENTINEL".into()),
                    remember: vec!["REMEMBER_SENTINEL".into()],
                    questions: vec![
                        AskQuestion {
                            id: "q-open-1".into(),
                            question: "First open question?".into(),
                            context: None,
                            multi_select: false,
                            options: vec![],
                        },
                        AskQuestion {
                            id: "q-open-2".into(),
                            question: format!(
                                "Q2_BEGIN {} Q2_MID {} Q2_END",
                                "alpha beta gamma delta ".repeat(7),
                                "epsilon zeta eta theta ".repeat(7),
                            ),
                            context: None,
                            multi_select: false,
                            options: vec![],
                        },
                    ],
                }],
                summary_questions: vec![],
            },
            response: None,
            created_at_ms: 4,
            resolved_at_ms: None,
        };
        app.modal = Some(ActiveModal::Gate(crate::app::GateModalState::from_gate(
            &long_q_brief,
        )));
        // Tab from Q1 custom to Q2 custom, then scroll through preview with Down arrow
        app.handle_key(key(KeyCode::Tab));
        let mut saw_purpose = false;
        let mut saw_details = false;
        let mut saw_remember = false;
        let mut saw_q2_begin = false;
        let mut saw_q2_mid = false;
        let mut saw_q2_end = false;
        for _ in 0..40 {
            term60.draw(|f| render(f, &app)).unwrap();
            let s: String = term60
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect();
            saw_purpose |= s.contains("PURPOSE_SENTINEL");
            saw_details |= s.contains("DETAILS_SENTINEL");
            saw_remember |= s.contains("REMEMBER_SENTINEL");
            saw_q2_begin |= s.contains("Q2_BEGIN");
            saw_q2_mid |= s.contains("Q2_MID");
            saw_q2_end |= s.contains("Q2_END");
            app.handle_key(key(KeyCode::Down));
        }
        assert!(saw_purpose && saw_details && saw_remember);
        assert!(
            saw_q2_begin && saw_q2_mid && saw_q2_end,
            "All anchors of an 8+ row structured Brief question must be reachable at 60x16"
        );
        app.handle_key(key(KeyCode::Esc));

        // 7. P1: Rex fallback modal keeps full copyable command visible even with 300-char stderr reason at 60x16!
        app.apply_command_result(CommandResult::RexFocused {
            attempt_id: "att-long-reason".into(),
            result: Ok(FocusOutcome::ManualHint {
                reason: format!(
                    "Multiple Rex clients connected: {}",
                    "client-node-alpha, ".repeat(18)
                ),
                cli_command:
                    "rex focus -s rex-sess-long --client prod-macbook --final-arg-sentinel".into(),
            }),
        });
        term60.draw(|f| render(f, &app)).unwrap();
        let rex_long_buf: String = term60
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            rex_long_buf.contains("--final-arg-sentinel"),
            "Rex fallback command must stay visible even when reason exceeds 300 chars at 60x16"
        );
        app.handle_key(key(KeyCode::Esc));

        // 8. P1: DAG scrolling at 60x16 uses exact wrapped bounds so the final DAG blocker row is reachable!
        app.selected_run_id = Some("run-atlas-stacked-v2".into());
        app.dag_scroll = 0;
        term60.draw(|f| render(f, &app)).unwrap();
        for _ in 0..80 {
            app.handle_key(key(KeyCode::Char('J')));
        }
        term60.draw(|f| render(f, &app)).unwrap();
        let bottom_dag: String = term60
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            bottom_dag.contains("wait-gw-sdk-102"),
            "Wrapped DAG scrolling at 60x16 must reach the final wrapped row (`wait-gw-sdk-102`)"
        );
    }

    #[tokio::test]
    async fn export_tui_visual_proof_svgs_when_requested() {
        let Ok(dir) = std::env::var("FACTORY_EXPORT_TUI_SVGS") else {
            return;
        };
        let client = DemoTuiClient::new().unwrap();
        let out = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&out).unwrap();
        let fresh = client.fetch_state().await.unwrap();
        let mut term = Terminal::new(TestBackend::new(146, 44)).unwrap();

        let export_pair = |term: &mut Terminal<TestBackend>, app: &mut App, stem: &str| {
            app.theme = ThemeKind::Macchiato;
            term.draw(|f| render(f, app)).unwrap();
            std::fs::write(
                out.join(format!("{stem}-dark.svg")),
                buffer_to_svg(term.backend().buffer(), app.palette()),
            )
            .unwrap();

            app.theme = ThemeKind::Latte;
            term.draw(|f| render(f, app)).unwrap();
            std::fs::write(
                out.join(format!("{stem}-light.svg")),
                buffer_to_svg(term.backend().buffer(), app.palette()),
            )
            .unwrap();
        };

        // 1. Runs + ASCII Branching Task-History DAG
        let mut vis = App::new(
            fresh.clone(),
            ThemeKind::Macchiato,
            true,
            "standalone --demo".into(),
        );
        vis.selected_run_id = Some("run-atlas-stacked-v2".into());
        export_pair(&mut term, &mut vis, "tui-runs-dag");

        // 2. Pending Gates Queue + Preview
        vis.active_tab = ActiveTab::Gates;
        export_pair(&mut term, &mut vis, "tui-gates");

        // 3. Interactive HumanStageDecision Gate Modal (with explicit selection)
        vis.active_tab = ActiveTab::Runs;
        vis.selected_run_id = Some("run-atlas-stacked-v2".into());
        vis.handle_key(key(KeyCode::Char('g')));
        vis.handle_key(key(KeyCode::Char(' ')));
        export_pair(&mut term, &mut vis, "tui-gate-modal");
        vis.modal = None;

        // 4. Global Local Feedback Modal (`f`)
        vis.selected_run_id = Some("run-m1b-tui".into());
        vis.handle_key(key(KeyCode::Char('f')));
        for ch in "Add keyboard filter on Runs list".chars() {
            vis.handle_key(key(KeyCode::Char(ch)));
        }
        export_pair(&mut term, &mut vis, "tui-feedback-modal");
        vis.modal = None;

        // 5. Copyable RexFallback Modal (`x` on run-m1b-tui)
        let focus_res = client.focus_rex("att-m1b-tui-impl-1", None).await;
        vis.apply_command_result(CommandResult::RexFocused {
            attempt_id: "att-m1b-tui-impl-1".into(),
            result: focus_res.map_err(|e| e.to_string()),
        });
        export_pair(&mut term, &mut vis, "tui-rex-fallback");
        vis.modal = None;

        // 6. Compact Factory Hub Summary
        vis.active_tab = ActiveTab::Hub;
        export_pair(&mut term, &mut vis, "tui-hub");
    }

    #[tokio::test]
    async fn tui_backlog_start_modal_requires_explicit_selection_across_multiple_projects() {
        let client = DemoTuiClient::new().unwrap();
        let mut snap = client.fetch_state().await.unwrap();
        snap.requirements.push(Requirement {
            ephemeral: false,
            id: "req-q-proj1".into(),
            project_id: "proj-atlas".into(),
            slug: "q-proj1".into(),
            title: "First queued item (Atlas)".into(),
            description: "desc".into(),
            target_repo_ids: vec![],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Queued,
            external_ref: None,
            work_kind: RequirementWorkKind::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 100,
            preferred_workflow_params: Default::default(),
        });
        snap.requirements.push(Requirement {
            ephemeral: false,
            id: "req-q-proj2".into(),
            project_id: "proj-factory".into(),
            slug: "q-proj2".into(),
            title: "Second queued item (Factory)".into(),
            description: "desc".into(),
            target_repo_ids: vec![],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Queued,
            external_ref: None,
            work_kind: RequirementWorkKind::default(),
            priority: RequirementPriority::High,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 50,
            preferred_workflow_params: Default::default(),
        });

        let mut app = App::new(
            snap,
            ThemeKind::Macchiato,
            false,
            "http://127.0.0.1:4170".into(),
        );

        // Pressing `S` opens the explicit selector modal and emits ZERO commands immediately!
        assert!(app.handle_key(key(KeyCode::Char('S'))).is_none());
        assert!(matches!(app.modal, Some(ActiveModal::BacklogStart { .. })));

        // Navigate down (`j`) to select the second queued requirement from the second project, then confirm (`Enter`)!
        assert!(app.handle_key(key(KeyCode::Char('j'))).is_none());
        let cmd = app.handle_key(key(KeyCode::Enter)).unwrap();
        assert_eq!(
            cmd,
            AppCommand::StartQueuedRequirement {
                requirement_id: "req-q-proj2".into()
            }
        );

        // P1 #5: Overflow rendering on tiny 60x16 terminal scrolls via `ListState` so the 12th item is visible!
        let mut overflow_snap = client.fetch_state().await.unwrap();
        for i in 1..=12 {
            overflow_snap.requirements.push(Requirement {
                ephemeral: false,
                id: format!("req-ov-{i}"),
                project_id: "proj-atlas".into(),
                slug: format!("ov-{i}"),
                title: format!("OverflowItem-{i:02}"),
                description: "desc".into(),
                target_repo_ids: vec![],
                workflow_family: "feature-sdlc".into(),
                status: RequirementStatus::Queued,
                external_ref: None,
                work_kind: RequirementWorkKind::default(),
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: None,
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: 1000 - i,
                preferred_workflow_params: Default::default(),
            });
        }
        let mut ov_app = App::new(
            overflow_snap,
            ThemeKind::Macchiato,
            false,
            "http://127.0.0.1:4170".into(),
        );
        ov_app.handle_key(key(KeyCode::Char('S')));
        for _ in 0..11 {
            ov_app.handle_key(key(KeyCode::Char('j')));
        }
        let backend = TestBackend::new(60, 16);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| render(f, &ov_app)).unwrap();
        let buf = term.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                rendered.push_str(buf[(x, y)].symbol());
            }
            rendered.push('\n');
        }
        assert!(
            rendered.contains("OverflowItem-12"),
            "expected selected 12th overflow backlog item to be scrolled into view, rendered:\n{rendered}"
        );
    }

    #[tokio::test]
    async fn tui_human_stage_modal_scrolls_many_blockers_and_guards_acknowledgment_key() {
        let client = DemoTuiClient::new().unwrap();
        let mut snap = client.fetch_state().await.unwrap();
        snap.gates.push(GateRecord {
            id: "gate-conc-scroll".into(),
            run_id: snap.runs[0].id.clone(),
            attempt_id: snap.stage_attempts[0].id.clone(),
            gate_type: GateType::HumanStageDecision,
            status: GateStatus::Pending,
            request: GatePayload::HumanStageDecision {
                stage_id: "plan_signoff".into(),
                stage_label: Some("Plan Signoff".into()),
                prompt: Some("Review BMAD concurrency findings".into()),
                artifact_ids: vec![],
                transitions: vec!["approve".into(), "revise".into()],
                allow_plan_edit: true,
                concurrency_review_required: true,
            },
            response: None,
            created_at_ms: 100,
            resolved_at_ms: None,
        });
        let mut app = App::new(
            snap,
            ThemeKind::Macchiato,
            false,
            "http://127.0.0.1:4170".into(),
        );
        app.handle_key(key(KeyCode::Char('2')));
        // Select the new pending gate & open modal
        while app.selected_gate().map(|g| g.id.as_str()) != Some("gate-conc-scroll") {
            app.handle_key(key(KeyCode::Char('j')));
        }
        let cmd = app.handle_key(key(KeyCode::Enter));
        assert!(matches!(
            cmd,
            Some(AppCommand::LoadConcurrencyReport { .. })
        ));

        // P1 #7: Pressing 'b' BEFORE report loads MUST NOT enable `acknowledge_blockers`!
        app.handle_key(key(KeyCode::Char('b')));
        if let Some(ActiveModal::Gate(ref gm)) = app.modal
            && let crate::app::GateModalKind::HumanStageDecision {
                acknowledge_blockers,
                ..
            } = gm.kind
        {
            assert!(!acknowledge_blockers);
        } else {
            panic!("expected HumanStageDecision modal");
        }

        // Deliver a report with 10 distinct Blockers (exceeds 18-row bounded terminal viewport!)
        let findings: Vec<PlanConcurrencyFinding> = (1..=10)
            .map(|i| PlanConcurrencyFinding {
                severity: ConcurrencyFindingSeverity::Blocker,
                kind: ConcurrencyFindingKind::SameRepoPathOverlap,
                change_ids: vec![format!("ch-{i}"), format!("ch-{}", i + 1)],
                detail: format!("Blocker-{i:02} overlaps migration file"),
                suggested_action: "Add depends_on".into(),
            })
            .collect();
        app.apply_command_result(CommandResult::ConcurrencyReportLoaded {
            gate_id: "gate-conc-scroll".into(),
            result: Ok(PlanConcurrencyReport {
                waves: vec![vec!["ch-1".into(), "ch-2".into()]],
                theoretical_max_parallelism: 2,
                effective_max_parallelism: 2,
                findings,
            }),
        });

        // Press '[' (or PageUp) to scroll to top of modal & verify Blocker-01 is visible on 80x18 terminal!
        app.handle_key(key(KeyCode::Char('[')));
        let mut term = Terminal::new(TestBackend::new(80, 18)).unwrap();
        term.draw(|f| render(f, &app)).unwrap();
        let buf = term.backend().buffer();
        let mut rendered = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                rendered.push_str(buf[(x, y)].symbol());
            }
            rendered.push('\n');
        }
        assert!(
            rendered.contains("Blocker-01"),
            "expected Blocker-01 visible after scrolling up in bounded 80x18 viewport:\n{rendered}"
        );

        // Now pressing 'b' DOES toggle `acknowledge_blockers` because loaded report has Blockers!
        app.handle_key(key(KeyCode::Char('b')));
        if let Some(ActiveModal::Gate(ref gm)) = app.modal
            && let crate::app::GateModalKind::HumanStageDecision {
                acknowledge_blockers,
                ..
            } = gm.kind
        {
            assert!(acknowledge_blockers);
        }
    }

    #[tokio::test]
    async fn tui_harness_selection_modal_requires_explicit_selection_and_submits_on_enter() {
        let client = DemoTuiClient::new().unwrap();
        let mut snap = client.fetch_state().await.unwrap();
        let run_id = snap.runs[0].id.clone();
        let att_id = snap.stage_attempts[0].id.clone();
        snap.gates.push(GateRecord {
            id: "gate-hsel-tui".into(),
            run_id,
            attempt_id: att_id,
            gate_type: GateType::HarnessSelection,
            request: GatePayload::HarnessSelection {
                stage_id: "discover".into(),
                stage_label: Some("Discover".into()),
                persona_id: "staff-explorer".into(),
                blocked_harness_id: "pi-gw".into(),
                reason: HarnessSelectionReason::DeclinedPersona,
                compatible_harness_ids: vec!["pi-plain".into()],
                node_id: NodeId::local(),
                allow_apply_to_run: true,
            },
            response: None,
            status: GateStatus::Pending,
            created_at_ms: 100,
            resolved_at_ms: None,
        });

        let mut app = App::new(
            snap,
            ThemeKind::Macchiato,
            false,
            "http://127.0.0.1:4170".into(),
        );
        let gate = app
            .snapshot
            .gates
            .iter()
            .find(|g| g.id == "gate-hsel-tui")
            .unwrap()
            .clone();
        app.modal = Some(ActiveModal::Gate(crate::app::GateModalState::from_gate(
            &gate,
        )));

        // Enter before Space shows validation error and submits nothing.
        assert!(app.handle_key(key(KeyCode::Enter)).is_none());
        if let Some(ActiveModal::Gate(ref gm)) = app.modal {
            assert!(gm.error.is_some());
        } else {
            panic!("modal should remain open on validation error");
        }

        // Space selects `pi-plain`, 'r' toggles apply_to_run=true, Enter emits ResolveGate!
        assert!(app.handle_key(key(KeyCode::Char(' '))).is_none());
        assert!(app.handle_key(key(KeyCode::Char('r'))).is_none());
        let cmd = app.handle_key(key(KeyCode::Enter));
        match cmd {
            Some(AppCommand::ResolveGate { gate_id, response }) => {
                assert_eq!(gate_id, "gate-hsel-tui");
                assert_eq!(response["harness_id"], "pi-plain");
                assert_eq!(response["apply_to_run"], true);
            }
            other => panic!("expected AppCommand::ResolveGate, got {other:?}"),
        }
    }
}
