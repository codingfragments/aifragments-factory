pub mod cli;
pub mod config_dir;
pub mod error;
pub mod lifecycle;
pub mod routes;
pub mod session_parser;
pub mod state;
pub mod watcher;
pub mod web_assets;

use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderValue, Method, header};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;

pub use factory_domain::DaemonSseEvent;
pub use state::AppState;
pub use web_assets::WebAssetsConfig;

/// Build the full Axum application router with strict localhost-only CORS and embedded Web UI (when compiled with `--features embed-web`).
pub fn build_app(state: Arc<AppState>) -> Router {
    build_app_with_web(state, WebAssetsConfig::embedded_default())
}

/// Build the full Axum application router with an explicit `WebAssetsConfig` (embedded, on-disk `--web-dir`, or disabled).
pub fn build_app_with_web(state: Arc<AppState>, web_assets: WebAssetsConfig) -> Router {
    let allowed_origins = [
        HeaderValue::from_static("http://localhost:5173"),
        HeaderValue::from_static("http://127.0.0.1:5173"),
        HeaderValue::from_static("http://localhost:4173"),
        HeaderValue::from_static("http://127.0.0.1:4173"),
        HeaderValue::from_static("http://localhost:4170"),
        HeaderValue::from_static("http://127.0.0.1:4170"),
    ];

    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(allowed_origins))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::CONTENT_TYPE, header::ACCEPT]);

    web_assets::attach_web_assets(routes::api_router(state), web_assets)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use factory_domain::*;
    use factory_harness::PiHarnessAdapter;
    use factory_mux::RexAdapter;
    use factory_store::{FactoryStore, demo};
    use factory_transport::{
        ExecOutput, LocalTransport, NodeTransport, StageWatchHandle, TransportError,
        TransportResult,
    };
    use tower::ServiceExt;

    use super::*;

    fn demo_app() -> (Router, Arc<AppState>) {
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            std::env::temp_dir().join("factory-daemon-demo-test"),
            true,
        );
        (build_app(state.clone()), state)
    }

    struct DelayedOrFailingTransport {
        inner: LocalTransport,
        delay_first_append_ms: u64,
        append_calls: AtomicUsize,
        fail_reads: AtomicBool,
        fail_atomic_writes: AtomicBool,
        fail_after_append_once: AtomicBool,
    }

    impl DelayedOrFailingTransport {
        fn new(delay_first_append_ms: u64) -> Self {
            Self {
                inner: LocalTransport::local(),
                delay_first_append_ms,
                append_calls: AtomicUsize::new(0),
                fail_reads: AtomicBool::new(false),
                fail_atomic_writes: AtomicBool::new(false),
                fail_after_append_once: AtomicBool::new(false),
            }
        }
    }

    #[async_trait]
    impl NodeTransport for DelayedOrFailingTransport {
        fn node_id(&self) -> &NodeId {
            self.inner.node_id()
        }
        fn kind(&self) -> TransportKind {
            self.inner.kind()
        }
        async fn health_check(&self) -> TransportResult<NodeHealth> {
            self.inner.health_check().await
        }
        async fn exec(
            &self,
            cmd: &[String],
            cwd: Option<&Path>,
            timeout: Duration,
        ) -> TransportResult<ExecOutput> {
            self.inner.exec(cmd, cwd, timeout).await
        }
        async fn exec_with_stdin(
            &self,
            cmd: &[String],
            cwd: Option<&Path>,
            stdin_bytes: &[u8],
            timeout: Duration,
        ) -> TransportResult<ExecOutput> {
            self.inner
                .exec_with_stdin(cmd, cwd, stdin_bytes, timeout)
                .await
        }
        async fn ensure_dir(&self, remote: &Path) -> TransportResult<()> {
            self.inner.ensure_dir(remote).await
        }
        async fn ensure_symlink(&self, target: &Path, link: &Path) -> TransportResult<()> {
            self.inner.ensure_symlink(target, link).await
        }
        async fn path_exists(&self, remote: &Path) -> TransportResult<bool> {
            self.inner.path_exists(remote).await
        }
        async fn push_path(&self, local: &Path, remote: &Path) -> TransportResult<()> {
            self.inner.push_path(local, remote).await
        }
        async fn push_dir_create_only(&self, local: &Path, remote: &Path) -> TransportResult<bool> {
            self.inner.push_dir_create_only(local, remote).await
        }
        async fn pull_path(&self, remote: &Path, local: &Path) -> TransportResult<()> {
            self.inner.pull_path(remote, local).await
        }
        async fn write_file_atomic(&self, remote: &Path, bytes: &[u8]) -> TransportResult<()> {
            if self.fail_atomic_writes.load(Ordering::SeqCst) {
                return Err(TransportError::Io(std::io::Error::other(
                    "simulated write failure",
                )));
            }
            self.inner.write_file_atomic(remote, bytes).await
        }
        async fn append_line(&self, remote: &Path, line: &str) -> TransportResult<()> {
            let n = self.append_calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 && self.delay_first_append_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.delay_first_append_ms)).await;
            }
            self.inner.append_line(remote, line).await?;
            if self.fail_after_append_once.swap(false, Ordering::SeqCst) {
                return Err(TransportError::Io(std::io::Error::other(
                    "simulated flush failure after write",
                )));
            }
            Ok(())
        }
        async fn read_from_offset(
            &self,
            remote: &Path,
            offset: u64,
        ) -> TransportResult<(u64, Vec<u8>)> {
            if self.fail_reads.load(Ordering::SeqCst) {
                return Err(TransportError::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated read error",
                )));
            }
            self.inner.read_from_offset(remote, offset).await
        }
        async fn read_bounded_contained_file(
            &self,
            root_dir: &Path,
            rel_path: &str,
            max_bytes: usize,
        ) -> TransportResult<Option<(Vec<u8>, bool)>> {
            if self.fail_reads.load(Ordering::SeqCst) {
                return Err(TransportError::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated read error",
                )));
            }
            self.inner
                .read_bounded_contained_file(root_dir, rel_path, max_bytes)
                .await
        }
        async fn list_dir(&self, remote: &Path) -> TransportResult<Vec<String>> {
            self.inner.list_dir(remote).await
        }
        async fn watch_stages(&self, stages_root: &Path) -> TransportResult<StageWatchHandle> {
            self.inner.watch_stages(stages_root).await
        }
    }

    #[tokio::test]
    async fn demo_api_serves_health_snapshot_gates_feedback_and_terminal_guards() {
        let (app, _state) = demo_app();

        // 1. GET /api/health
        let resp = app
            .clone()
            .oneshot(Request::get("/api/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // 2. GET /api/state returns full FactorySnapshot
        let resp = app
            .clone()
            .oneshot(Request::get("/api/state").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let snap: FactorySnapshot = serde_json::from_slice(&body).unwrap();
        assert!(snap.demo_mode);
        assert_eq!(snap.projects.len(), 2);
        assert_eq!(snap.runs.len(), 7);
        assert_eq!(snap.plans.len(), 2);

        // 3. POST /api/stages/launch rejected cleanly in demo mode
        let launch_resp = app
            .clone()
            .oneshot(
                Request::post("/api/stages/launch")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"repo_path":"/tmp","title":"t","prompt":"p"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(launch_resp.status(), StatusCode::BAD_REQUEST);

        // 4. Steering or handing back a completed attempt is rejected with 409 Conflict (P2-15 & P1-5)
        let steer_done = app
            .clone()
            .oneshot(
                Request::post("/api/stages/att-m0-domain-pr-1/steer")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"steer","message":"hello"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(steer_done.status(), StatusCode::CONFLICT);

        let handback_done = app
            .clone()
            .oneshot(
                Request::post("/api/stages/att-m0-domain-pr-1/handback")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(handback_done.status(), StatusCode::CONFLICT);

        // 5. Gate resolution + conflict check
        let gate_body = r#"{"response":{"selected":["2,000 lines (Recommended)"]}}"#;
        let g1 = app
            .clone()
            .oneshot(
                Request::post("/api/gates/gate-m2-herder-ask/resolve")
                    .header("content-type", "application/json")
                    .body(Body::from(gate_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(g1.status(), StatusCode::OK);

        let g2_conflict = app
            .clone()
            .oneshot(
                Request::post("/api/gates/gate-m2-herder-ask/resolve")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"response":{"selected":["10,000 lines"]}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(g2_conflict.status(), StatusCode::CONFLICT);

        // 6. Feedback CRUD + Markdown export
        let fb_resp = app
            .clone()
            .oneshot(
                Request::post("/api/feedback")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"polish","title":"Add dark contrast","notes":"More contrast on pills","route":"/"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(fb_resp.status(), StatusCode::OK);

        let md_resp = app
            .clone()
            .oneshot(
                Request::get("/api/feedback/export.md")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(md_resp.status(), StatusCode::OK);
        let md_bytes = axum::body::to_bytes(md_resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(
            String::from_utf8(md_bytes.to_vec())
                .unwrap()
                .contains("Add dark contrast")
        );
    }

    #[tokio::test]
    async fn concurrent_inbox_delivery_is_strictly_ordered_and_cold_recovery_fails_closed() {
        let tmp =
            std::env::temp_dir().join(format!("factory-daemon-inbox-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let transport = Arc::new(DelayedOrFailingTransport::new(60));
        let store = FactoryStore::open_in_memory().unwrap();
        let state = AppState::new(
            store,
            transport.clone(),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.clone(),
            false,
        );
        let handle = MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: "s".into(),
            window_id: "w".into(),
            block_id: "b".into(),
            session_label: "l".into(),
        };

        // P0-1: Two concurrent dispatches where first append is delayed 60ms MUST still write seq 1 before seq 2!
        let s1 = state.clone();
        let s2 = state.clone();
        let h1 = handle.clone();
        let h2 = handle.clone();
        let (r1, r2) = tokio::join!(
            s1.dispatch_inbox_command(
                "att-order-1",
                &h1,
                HarnessCommand::Steer {
                    message: "first".into()
                }
            ),
            s2.dispatch_inbox_command(
                "att-order-1",
                &h2,
                HarnessCommand::Steer {
                    message: "second".into()
                }
            ),
        );
        assert_eq!(r1.unwrap(), 1);
        assert_eq!(r2.unwrap(), 2);

        let inbox_path = state.stage_dir("att-order-1").unwrap().join("inbox.jsonl");
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(&inbox_path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["seq"], 1);
        assert_eq!(lines[1]["seq"], 2);

        // P0-1: Ambiguous append failure (wrote seq=3 to disk, then returned error) MUST invalidate
        // cached seq so the next dispatch recovers seq=3 from disk and writes seq=4 (never reusing 3!).
        transport
            .fail_after_append_once
            .store(true, Ordering::SeqCst);
        assert!(
            state
                .dispatch_inbox_command(
                    "att-order-1",
                    &handle,
                    HarnessCommand::Steer {
                        message: "ambiguous".into()
                    }
                )
                .await
                .is_err()
        );
        let seq4 = state
            .dispatch_inbox_command(
                "att-order-1",
                &handle,
                HarnessCommand::Steer {
                    message: "after-ambiguous".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(seq4, 4);

        // P0-2: Cold restart recovers seq=4 and dispatches seq=5
        let state_restart = AppState::new(
            FactoryStore::open_in_memory().unwrap(),
            transport.clone(),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.clone(),
            false,
        );
        let seq5 = state_restart
            .dispatch_inbox_command("att-order-1", &handle, HarnessCommand::Shutdown)
            .await
            .unwrap();
        assert_eq!(seq5, 5);

        // P0-2: Transport read error fails closed (does NOT seed seq=0!)
        let state_read_err = AppState::new(
            FactoryStore::open_in_memory().unwrap(),
            transport.clone(),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.clone(),
            false,
        );
        transport.fail_reads.store(true, Ordering::SeqCst);
        assert!(
            state_read_err
                .dispatch_inbox_command("att-order-1", &handle, HarnessCommand::Shutdown)
                .await
                .is_err()
        );
        transport.fail_reads.store(false, Ordering::SeqCst);

        // P0-2: Torn trailing JSON record refuses delivery with Conflict
        let mut raw = std::fs::read(&inbox_path).unwrap();
        raw.extend_from_slice(br#"{"seq":4,"partial":true"#);
        std::fs::write(&inbox_path, raw).unwrap();
        let state_torn = AppState::new(
            FactoryStore::open_in_memory().unwrap(),
            transport.clone(),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.clone(),
            false,
        );
        let err = state_torn
            .dispatch_inbox_command("att-order-1", &handle, HarnessCommand::Shutdown)
            .await
            .unwrap_err();
        assert!(matches!(err, crate::error::ApiError::Conflict(_)));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn takeover_survives_gates_and_failed_gate_delivery_repairs_on_reconcile() {
        let tmp =
            std::env::temp_dir().join(format!("factory-daemon-watcher-p0-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let transport = Arc::new(DelayedOrFailingTransport::new(0));
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let state = AppState::new(
            store,
            transport.clone(),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.clone(),
            false,
        );

        let attempt_id = "att-live-watch-1";
        {
            let s = state.store.lock().unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: attempt_id.into(),
                run_id: "run-m2-ssh".into(),
                change_id: None,
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: None,
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: Some("test".into()),
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("careful-implementer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Running,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: chrono::Utc::now().timestamp_millis(),
                ended_at_ms: None,
            })
            .unwrap();
        }

        let stage_dir = state.stage_dir(attempt_id).unwrap();
        // Write HumanTakeoverStarted + StageCompleted in same batch: takeover MUST remain authoritative!
        let e1 = HarnessEvent::HumanTakeoverStarted {
            trigger: "rex_pane_keyboard_input".into(),
            ts_ms: 500,
        };
        let e2 = HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: None,
            summary: "blocked by takeover".into(),
            ts_ms: 510,
        };
        transport
            .append_line(
                &stage_dir.join("events.jsonl"),
                &serde_json::to_string(&e1).unwrap(),
            )
            .await
            .unwrap();
        transport
            .append_line(
                &stage_dir.join("events.jsonl"),
                &serde_json::to_string(&e2).unwrap(),
            )
            .await
            .unwrap();

        let gate_req = serde_json::json!({
            "id": "gate-live-ask-1",
            "gate_type": "ask",
            "request": {
                "type": "ask",
                "questions": [{
                    "id": "q1",
                    "question": "Proceed?",
                    "options": [{"label": "Yes"}, {"label": "No"}]
                }]
            },
            "created_at_ms": 600
        });
        transport
            .write_file_atomic(
                &stage_dir.join("gates/gate-live-ask-1.req.json"),
                serde_json::to_string(&gate_req).unwrap().as_bytes(),
            )
            .await
            .unwrap();

        let count = watcher::reconcile_stage_dir(&state, attempt_id, false)
            .await
            .unwrap();
        assert_eq!(count, 2);

        // Both attempt and run MUST remain PausedForTakeover (P0-3 & P1-5)
        {
            let snap = state.store.lock().unwrap().load_snapshot(false).unwrap();
            let att = snap
                .stage_attempts
                .iter()
                .find(|a| a.id == attempt_id)
                .unwrap();
            let run = snap.runs.iter().find(|r| r.id == "run-m2-ssh").unwrap();
            assert_eq!(att.status, StageAttemptStatus::PausedForTakeover);
            assert_eq!(run.status, RunStatus::PausedForTakeover);
        }

        // P0-4: Simulate file write failure during POST /api/gates/{id}/resolve
        transport.fail_atomic_writes.store(true, Ordering::SeqCst);
        let app = build_app(state.clone());
        let resp = app
            .oneshot(
                Request::post("/api/gates/gate-live-ask-1/resolve")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"response":{"answers":{"q1":"Yes"}}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let res_file = stage_dir.join("gates/gate-live-ask-1.res.json");
        assert!(!res_file.exists());
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_undelivered_resolved_gates()
                .unwrap()
                .len(),
            1
        );

        // Now filesystem recovers -> startup/periodic reconcile delivers `.res.json` automatically
        // WITHOUT requiring a second operator submission!
        transport.fail_atomic_writes.store(false, Ordering::SeqCst);
        let repaired = watcher::reconcile_undelivered_gates(&state).await.unwrap();
        assert_eq!(repaired, 1);
        assert!(res_file.exists());
        assert!(std::fs::read_to_string(&res_file).unwrap().contains("Yes"));
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_undelivered_resolved_gates()
                .unwrap()
                .is_empty()
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn ask_gate_timeout_resolves_only_expired_enabled_pending_ask_gates() {
        let tmp =
            std::env::temp_dir().join(format!("factory-daemon-ask-timeout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let transport = Arc::new(DelayedOrFailingTransport::new(0));
        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let state = AppState::new(
            store,
            transport.clone(),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.clone(),
            false,
        );

        let now_ms = chrono::Utc::now().timestamp_millis();
        // Run A: timeout enabled (300s) + WaitingForHuman attempt hosting an expired, a fresh, and
        // a delivery-failure ask gate. Run B: timeout disabled (0). Run C: timeout enabled but
        // attempt ALREADY PausedForTakeover in SQLite. Run D: timeout enabled, attempt still
        // Running in SQLite but with an UN-INGESTED HumanTakeoverStarted event in events.jsonl
        // (simulates a takeover written while the daemon was offline).
        let run_specs = [
            ("run-ask-timeout-a", 300i64),
            ("run-ask-timeout-b", 0),
            ("run-ask-timeout-c", 300),
            ("run-ask-timeout-d", 300),
        ];
        {
            let s = state.store.lock().unwrap();
            let base_run = s
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == "run-m2-ssh")
                .unwrap();
            for (run_id, timeout_secs) in &run_specs {
                let mut run = base_run.clone();
                run.id = (*run_id).into();
                run.status = RunStatus::Running;
                run.current_stage = "discuss".into();
                run.workflow_params = std::collections::BTreeMap::from([(
                    "ask_gate_timeout_secs".to_string(),
                    WorkflowParamValue::Int(*timeout_secs),
                )]);
                s.upsert_run(&run).unwrap();
            }
            let mk_attempt = |id: &str, run_id: &str, status: StageAttemptStatus| StageAttempt {
                id: id.into(),
                run_id: run_id.into(),
                change_id: None,
                stage_id: "discuss".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Discover,
                stage_label: None,
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: Some("test".into()),
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("staff-architect".into()),
                mux_handle: None,
                last_event_offset: 0,
                status,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: now_ms,
                ended_at_ms: None,
            };
            s.upsert_stage_attempt(&mk_attempt(
                "att-ask-timeout-a",
                "run-ask-timeout-a",
                StageAttemptStatus::WaitingForHuman,
            ))
            .unwrap();
            s.upsert_stage_attempt(&mk_attempt(
                "att-ask-timeout-b",
                "run-ask-timeout-b",
                StageAttemptStatus::WaitingForHuman,
            ))
            .unwrap();
            s.upsert_stage_attempt(&mk_attempt(
                "att-ask-timeout-c",
                "run-ask-timeout-c",
                StageAttemptStatus::PausedForTakeover,
            ))
            .unwrap();
            s.upsert_stage_attempt(&mk_attempt(
                "att-ask-timeout-d",
                "run-ask-timeout-d",
                StageAttemptStatus::WaitingForHuman,
            ))
            .unwrap();
        }

        let ask_req = |gate_id: &str, created_at_ms: i64| {
            serde_json::json!({
                "id": gate_id,
                "gate_type": "ask",
                "request": {
                    "type": "ask",
                    "questions": [{
                        "id": "q1",
                        "question": "Proceed with option A or B?",
                        "options": [{"label": "A", "recommended": true}, {"label": "B"}]
                    }]
                },
                "created_at_ms": created_at_ms
            })
        };
        let gates = [
            ("att-ask-timeout-a", "gate-ask-expired-a", now_ms - 600_000),
            ("att-ask-timeout-a", "gate-ask-fresh-a", now_ms),
            (
                "att-ask-timeout-a",
                "gate-ask-delivery-fail-a",
                now_ms - 600_000,
            ),
            ("att-ask-timeout-b", "gate-ask-disabled-b", now_ms - 600_000),
            ("att-ask-timeout-c", "gate-ask-paused-c", now_ms - 600_000),
            (
                "att-ask-timeout-d",
                "gate-ask-uningested-takeover-d",
                now_ms - 600_000,
            ),
        ];
        for (attempt_id, gate_id, created_at_ms) in &gates {
            let stage_dir = state.stage_dir(attempt_id).unwrap();
            transport
                .write_file_atomic(&stage_dir.join("events.jsonl"), b"".as_slice())
                .await
                .unwrap();
            transport
                .write_file_atomic(
                    &stage_dir.join(format!("gates/{gate_id}.req.json")),
                    serde_json::to_string(&ask_req(gate_id, *created_at_ms))
                        .unwrap()
                        .as_bytes(),
                )
                .await
                .unwrap();
            watcher::reconcile_stage_dir(&state, attempt_id, false)
                .await
                .unwrap();
        }
        for (_, gate_id, _) in &gates {
            assert_eq!(
                state
                    .store
                    .lock()
                    .unwrap()
                    .list_gates(false)
                    .unwrap()
                    .into_iter()
                    .find(|g| g.id == *gate_id)
                    .expect("gate row must exist")
                    .status,
                GateStatus::Pending,
                "{gate_id} must start Pending"
            );
        }

        // Inject the un-ingested offline takeover for run D AFTER gate reconciliation so the
        // takeover event sits in events.jsonl while SQLite still says WaitingForHuman.
        let takeover_event = serde_json::to_string(&HarnessEvent::HumanTakeoverStarted {
            trigger: "rex_pane_keyboard_input".into(),
            ts_ms: now_ms,
        })
        .unwrap();
        transport
            .append_line(
                &state
                    .stage_dir("att-ask-timeout-d")
                    .unwrap()
                    .join("events.jsonl"),
                &takeover_event,
            )
            .await
            .unwrap();

        // P0-1 regression setup: force response-file writes to fail for the FIRST sweep so the
        // delivery-fail gate resolves but stays undelivered (repairable).
        transport.fail_atomic_writes.store(true, Ordering::SeqCst);

        // Sweep 1: ONLY the expired, enabled, non-paused ask gates auto-resolve (expired-a and
        // delivery-fail-a; both count as timed out even though delivery-fail's write fails).
        assert_eq!(
            watcher::timeout_expired_ask_gates(&state).await.unwrap(),
            2,
            "exactly the two expired enabled ask gates must time out"
        );

        let gate_status = |gate_id: &str| {
            state
                .store
                .lock()
                .unwrap()
                .list_gates(false)
                .unwrap()
                .into_iter()
                .find(|g| g.id == gate_id)
                .unwrap()
        };
        // P0-1: with writes failing, BOTH resolved timeout gates stay resolved-but-undelivered
        // (repairable) — never marked delivered without a successful atomic write.
        for gate_id in ["gate-ask-expired-a", "gate-ask-delivery-fail-a"] {
            let g = gate_status(gate_id);
            assert_eq!(g.status, GateStatus::Resolved, "{gate_id}");
            let resp = g.response.expect("timeout response recorded");
            assert_eq!(resp["timeout"], serde_json::json!(true));
            assert_eq!(resp["timeout_secs"], serde_json::json!(300));
            assert!(
                resp["answers"]["q1"]["custom"]
                    .as_str()
                    .unwrap()
                    .contains("TIMEOUT"),
                "{gate_id}: per-question answer must instruct proceed-on-defaults"
            );
            let res_file = state
                .stage_dir("att-ask-timeout-a")
                .unwrap()
                .join(format!("gates/{gate_id}.res.json"));
            assert!(
                !res_file.exists(),
                "{gate_id}: failed write leaves no res.json"
            );
        }
        let mut undelivered_ids: Vec<String> = state
            .store
            .lock()
            .unwrap()
            .list_undelivered_resolved_gates()
            .unwrap()
            .into_iter()
            .map(|g| g.id)
            .collect();
        undelivered_ids.sort();
        assert_eq!(
            undelivered_ids,
            vec![
                "gate-ask-delivery-fail-a".to_string(),
                "gate-ask-expired-a".to_string()
            ],
            "both failed-delivery gates must remain undelivered for reconcile repair"
        );

        for (gate_id, reason) in [
            ("gate-ask-fresh-a", "fresh gate within window"),
            ("gate-ask-disabled-b", "timeout disabled (0)"),
            (
                "gate-ask-paused-c",
                "PausedForTakeover freezes auto-resolve",
            ),
            (
                "gate-ask-uningested-takeover-d",
                "un-ingested takeover event freezes auto-resolve",
            ),
        ] {
            assert_eq!(
                gate_status(gate_id).status,
                GateStatus::Pending,
                "{gate_id} must stay Pending ({reason})"
            );
        }
        // P0-2: the sweep's event drain must have ingested the offline takeover for attempt D.
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_stage_attempts(Some("run-ask-timeout-d"))
                .unwrap()
                .into_iter()
                .find(|a| a.id == "att-ask-timeout-d")
                .unwrap()
                .status,
            StageAttemptStatus::PausedForTakeover,
            "sweep must drain pending takeover events before deciding"
        );

        // P0 (recovery interaction): an operator takes over BEFORE the repair pass. The undelivered
        // synthetic timeout responses MUST NOT be delivered while paused - inject an un-ingested
        // takeover on attempt A (hosting both undelivered timeout gates) and retry the repair.
        // Writes are healthy here so a zero-repair result can ONLY be the takeover guard itself,
        // not the failing transport.
        transport.fail_atomic_writes.store(false, Ordering::SeqCst);
        let res_file = state
            .stage_dir("att-ask-timeout-a")
            .unwrap()
            .join("gates/gate-ask-expired-a.res.json");
        let failed_res_file = state
            .stage_dir("att-ask-timeout-a")
            .unwrap()
            .join("gates/gate-ask-delivery-fail-a.res.json");
        transport
            .append_line(
                &state
                    .stage_dir("att-ask-timeout-a")
                    .unwrap()
                    .join("events.jsonl"),
                &takeover_event,
            )
            .await
            .unwrap();
        assert_eq!(
            watcher::reconcile_undelivered_gates(&state).await.unwrap(),
            0,
            "timeout-delivery repair must be deferred during Human Takeover"
        );
        assert!(!res_file.exists(), "no res.json may appear while paused");
        assert!(
            !failed_res_file.exists(),
            "no res.json may appear while paused"
        );
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_stage_attempts(Some("run-ask-timeout-a"))
                .unwrap()
                .into_iter()
                .find(|a| a.id == "att-ask-timeout-a")
                .unwrap()
                .status,
            StageAttemptStatus::PausedForTakeover,
            "repair pass must have drained the takeover event"
        );

        // Explicit handback: after HumanTakeoverReleased, the deferred repair succeeds.
        transport
            .append_line(
                &state
                    .stage_dir("att-ask-timeout-a")
                    .unwrap()
                    .join("events.jsonl"),
                &serde_json::to_string(&HarnessEvent::HumanTakeoverReleased {
                    note: Some("operator_handback".into()),
                    ts_ms: now_ms + 1,
                })
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            watcher::reconcile_undelivered_gates(&state).await.unwrap(),
            2,
            "reconcile must repair both interrupted timeout deliveries after handback"
        );
        assert!(
            res_file.exists(),
            "repair must write the res.json after handback"
        );
        assert!(
            std::fs::read_to_string(&res_file)
                .unwrap()
                .contains("TIMEOUT")
        );
        assert!(
            failed_res_file.exists(),
            "repair must write the res.json after handback"
        );
        assert!(
            std::fs::read_to_string(&failed_res_file)
                .unwrap()
                .contains("TIMEOUT")
        );
        assert_eq!(
            gate_status("gate-ask-delivery-fail-a").response.unwrap()["timeout"],
            serde_json::json!(true),
            "repair must not overwrite the synthetic timeout response"
        );
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_undelivered_resolved_gates()
                .unwrap()
                .is_empty(),
            "repair must clear the undelivered records"
        );

        // Sweep 2: idempotent — nothing left to time out.
        assert_eq!(
            watcher::timeout_expired_ask_gates(&state).await.unwrap(),
            0,
            "second sweep must be a no-op"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lifecycle_reducer_handles_cross_batch_multi_gates_and_handback_with_pending_gate() {
        let base_attempt = StageAttempt {
            id: "a1".into(),
            run_id: "r1".into(),
            change_id: None,
            stage_id: "plan".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: None,
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("p".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Running,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 1,
            ended_at_ms: None,
        };

        // Same-batch two simultaneous gates; resolving only g1 keeps WaitingForHuman
        let empty = std::collections::BTreeSet::new();
        let p1 = watcher::project_lifecycle(
            &base_attempt,
            &[
                HarnessEvent::GateRequested {
                    gate_id: "g1".into(),
                    gate_type: GateType::Ask,
                    ts_ms: 10,
                },
                HarnessEvent::GateRequested {
                    gate_id: "g2".into(),
                    gate_type: GateType::Grill,
                    ts_ms: 11,
                },
                HarnessEvent::GateResolved {
                    gate_id: "g1".into(),
                    ts_ms: 12,
                },
            ],
            &empty,
            0,
        )
        .unwrap();
        assert_eq!(p1.attempt_status, StageAttemptStatus::WaitingForHuman);

        // P1-3 Cross-batch: SQLite already resolved & delivered g1, leaving only {g2} outstanding;
        // ingesting late GateResolved(g1) MUST NOT decrement g2 or flip to Running!
        let mut waiting_att = base_attempt.clone();
        waiting_att.status = StageAttemptStatus::WaitingForHuman;
        let mut only_g2 = std::collections::BTreeSet::new();
        only_g2.insert("g2".to_string());
        let p_cross = watcher::project_lifecycle(
            &waiting_att,
            &[HarnessEvent::GateResolved {
                gate_id: "g1".into(),
                ts_ms: 15,
            }],
            &only_g2,
            0,
        );
        assert!(p_cross.is_none());

        // Takeover released while g2 is still pending -> WaitingForHuman (not Running!)
        let mut takeover_att = base_attempt.clone();
        takeover_att.status = StageAttemptStatus::PausedForTakeover;
        let p2 = watcher::project_lifecycle(
            &takeover_att,
            &[HarnessEvent::HumanTakeoverReleased {
                note: None,
                ts_ms: 20,
            }],
            &only_g2,
            0,
        )
        .unwrap();
        assert_eq!(p2.attempt_status, StageAttemptStatus::WaitingForHuman);
        assert_eq!(p2.run_status, RunStatus::WaitingForHuman);

        // NeedsHuman verdict still honors HumanTakeoverStarted & HumanTakeoverReleased without
        // clearing verdict or reviving automation to Running!
        let mut nh_att = base_attempt.clone();
        nh_att.status = StageAttemptStatus::WaitingForHuman;
        nh_att.verdict = Some(StageVerdict::NeedsHuman);
        let p_nh_takeover = watcher::project_lifecycle(
            &nh_att,
            &[HarnessEvent::HumanTakeoverStarted {
                trigger: "rex_pane_keyboard_input".into(),
                ts_ms: 30,
            }],
            &empty,
            0,
        )
        .unwrap();
        assert_eq!(
            p_nh_takeover.attempt_status,
            StageAttemptStatus::PausedForTakeover
        );
        assert_eq!(p_nh_takeover.verdict, Some(StageVerdict::NeedsHuman));

        nh_att.status = StageAttemptStatus::PausedForTakeover;
        let p_nh_release = watcher::project_lifecycle(
            &nh_att,
            &[HarnessEvent::HumanTakeoverReleased {
                note: Some("checked".into()),
                ts_ms: 40,
            }],
            &empty,
            0,
        )
        .unwrap();
        assert_eq!(
            p_nh_release.attempt_status,
            StageAttemptStatus::WaitingForHuman
        );
        assert_eq!(p_nh_release.run_status, RunStatus::WaitingForHuman);
        assert_eq!(p_nh_release.verdict, Some(StageVerdict::NeedsHuman));
    }

    #[tokio::test]
    async fn launch_intent_preserves_project_policy_and_pr_deploy_and_watcher_detects_exited_mux() {
        let store = FactoryStore::open_in_memory().unwrap();
        // Seed an existing project with strict custom policy
        let custom_proj = Project {
            id: "proj-custom".into(),
            slug: "custom".into(),
            name: "Custom Policy Project".into(),
            workflow_id: "strict-wf-v2".into(),
            memory_root: "/custom/mem".into(),
            trust_project_pi: true,
            trust_project_workflows: false,
            strict_arch_blocking: true,
            pr_auto_reply: true,
            default_harness_id: None,
            pr_plugin_id: None,
            created_at_ms: 1,
            memory_templates: Vec::new(),
            tracker_link: None,
            workflow_param_defaults: Default::default(),
        };
        store.upsert_project(&custom_proj).unwrap();
        store
            .upsert_node(&Node {
                id: NodeId::local(),
                label: "local".into(),
                transport_kind: TransportKind::Local,
                mux_kind: MuxKind::Rex,
                ssh_host: None,
                work_root: "/tmp".into(),
                projects_root: None,
                max_concurrent_stages: None,
                provided_harnesses: vec![],
                health: NodeHealth {
                    status: NodeStatus::Online,
                    message: None,
                    git_available: true,
                    mux_available: true,
                    harness_available: true,
                    checked_at_ms: 1,
                },
            })
            .unwrap();

        let default_proj = Project {
            id: "proj-default-new".into(),
            slug: "custom".into(),
            name: "Ignored".into(),
            workflow_id: "default-sdlc-v1".into(),
            memory_root: "/tmp/mem".into(),
            trust_project_pi: false,
            trust_project_workflows: false,
            strict_arch_blocking: false,
            pr_auto_reply: true,
            default_harness_id: None,
            pr_plugin_id: None,
            created_at_ms: 2,
            memory_templates: Vec::new(),
            tracker_link: None,
            workflow_param_defaults: Default::default(),
        };
        let repo = Repository {
            id: "repo-custom-app".into(),
            project_id: "proj-custom".into(),
            slug: "app".into(),
            git_url: None,
            rel_path: None,
            local_path: "/repos/app".into(),
            default_branch: "main".into(),
            arch_role: "workspace".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        };
        let ws = RequirementWorkspace::new(
            "/work/custom/req-1",
            vec![RepoWorktree {
                repo_id: repo.id.clone(),
                slug: "app".into(),
                path: "/repos/app".into(),
                branch: "HEAD".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap();
        let req = Requirement {
            ephemeral: false,
            id: "req-1".into(),
            project_id: "proj-custom".into(),
            slug: "deploy-step".into(),
            title: "Deploy".into(),
            description: "Run pr_deploy".into(),
            target_repo_ids: vec![repo.id.clone()],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 2,
            preferred_workflow_params: Default::default(),
        };
        let run = Run {
            ephemeral: false,
            id: "run-1".into(),
            requirement_id: "req-1".into(),
            workflow_id: "strict-wf-v2".into(),
            workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Running,
            current_stage: "pr_deploy".into(),
            intervention_reason: None,
            workspace: ws,
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 2,
            updated_at_ms: 2,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        };
        let att = StageAttempt {
            id: "att-pr-deploy-1".into(),
            run_id: "run-1".into(),
            change_id: None,
            stage_id: "pr_deploy".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Implement,
            stage_label: None,
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("release-operator".into()),
            mux_handle: Some(MuxHandle {
                node_id: NodeId::local(),
                mux_kind: MuxKind::Rex,
                session_id: "s1".into(),
                window_id: "w1".into(),
                block_id: "b1".into(),
                session_label: "lbl".into(),
            }),
            last_event_offset: 0,
            status: StageAttemptStatus::Running,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 2,
            ended_at_ms: None,
        };

        // P1-8 & P2-14: Existing project policy is preserved and `pr_deploy` stage ID stays exact!
        store
            .upsert_persona(&ResolvedPersona {
                id: "release-operator".into(),
                name: "Release Operator".into(),
                role: "Release".into(),
                system_instructions: String::new(),
                models: vec![ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Medium,
                }],
                max_transient_errors_before_failover: 2,
                stage_budget_cap_usd: None,
                skills: vec![],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
        let resolved = store
            .persist_launch_intent(&default_proj, &repo, &req, &run, &att)
            .unwrap();
        assert_eq!(resolved.id, "proj-custom");
        assert!(resolved.trust_project_pi);
        assert!(resolved.strict_arch_blocking);
        assert_eq!(resolved.workflow_id, "strict-wf-v2");
        assert_eq!(store.list_runs().unwrap()[0].current_stage, "pr_deploy");

        // P0-2: finalize_stage_launch MUST NOT overwrite an already-ingested PausedForTakeover!
        let mut att_takeover = att.clone();
        att_takeover.id = "att-race-1".into();
        att_takeover.stage_id = "implement".into();
        att_takeover.status = StageAttemptStatus::PausedForTakeover;
        att_takeover.mux_handle = None;
        store.upsert_stage_attempt(&att_takeover).unwrap();
        store
            .update_run_status("run-1", RunStatus::PausedForTakeover, None, 3)
            .unwrap();
        let attached_handle = MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: "s-race".into(),
            window_id: "w-race".into(),
            block_id: "b-race".into(),
            session_label: "lbl".into(),
        };
        store
            .finalize_stage_launch("run-1", "att-race-1", &attached_handle, 4)
            .unwrap();
        let after_finalize = store
            .list_stage_attempts(Some("run-1"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-race-1")
            .unwrap();
        assert_eq!(after_finalize.status, StageAttemptStatus::PausedForTakeover);
        assert_eq!(after_finalize.mux_handle, Some(attached_handle));

        // P1-4: Stranded manual M0 Queued launch intent with no mux_handle is reconciled on startup!
        let mut att_stranded = att.clone();
        att_stranded.id = "att-stranded-1".into();
        att_stranded.stage_id = "test".into();
        att_stranded.transition_reason = Some("manual_m0_launch".into());
        att_stranded.status = StageAttemptStatus::Queued;
        att_stranded.mux_handle = None;
        store.upsert_stage_attempt(&att_stranded).unwrap();

        // P1-5: NeedsHuman verdict (status=WaitingForHuman, verdict=Some(NeedsHuman)) blocks steering!
        let mut att_needs_human = att.clone();
        att_needs_human.id = "att-needs-human-1".into();
        att_needs_human.stage_id = "review".into();
        att_needs_human.status = StageAttemptStatus::WaitingForHuman;
        att_needs_human.verdict = Some(StageVerdict::NeedsHuman);
        store.upsert_stage_attempt(&att_needs_human).unwrap();

        store
            .update_run_status("run-1", RunStatus::Running, None, 5)
            .unwrap();

        // P1-7: Watcher detects exited Rex block via mock runner and marks NeedsIntervention!
        struct ExitedRexRunner;
        #[async_trait]
        impl factory_mux::RexRunner for ExitedRexRunner {
            async fn run(
                &self,
                _binary: &str,
                _args: &[String],
                _stdin: Option<&[u8]>,
                _timeout: Duration,
            ) -> factory_mux::MuxResult<factory_mux::rex::RunnerOutput> {
                Ok(factory_mux::rex::RunnerOutput {
                    exit_code: 0,
                    stdout: r#"{"last_exit":{"exit_code":137,"error":"signal: killed"}}"#.into(),
                    stderr: String::new(),
                })
            }
        }

        let state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::new(
                NodeId::local(),
                None,
                Arc::new(ExitedRexRunner),
            )),
            Arc::new(PiHarnessAdapter::new()),
            std::env::temp_dir().join("factory-daemon-exited-mux"),
            false,
        );
        assert_eq!(
            watcher::reconcile_stranded_launch_intents(&state).unwrap(),
            1
        );
        // Verify a fresh Queued launch arriving AFTER synchronous startup reconciliation is NOT
        // misclassified as stranded by the background watcher task!
        let mut att_fresh_queued = att.clone();
        att_fresh_queued.id = "att-fresh-queued-1".into();
        att_fresh_queued.stage_id = "discover".into();
        att_fresh_queued.status = StageAttemptStatus::Queued;
        att_fresh_queued.mux_handle = None;
        state
            .store
            .lock()
            .unwrap()
            .upsert_stage_attempt(&att_fresh_queued)
            .unwrap();
        watcher::reconcile_stage_dir(&state, "att-fresh-queued-1", true)
            .await
            .unwrap();
        let fresh_after = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some("run-1"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-fresh-queued-1")
            .unwrap();
        assert_eq!(fresh_after.status, StageAttemptStatus::Queued);

        watcher::reconcile_stage_dir(&state, "att-pr-deploy-1", true)
            .await
            .unwrap();

        // Verify NeedsHuman attempt rejects steering with 409 Conflict
        let app = build_app(state.clone());
        let nh_steer = app
            .oneshot(
                Request::post("/api/stages/att-needs-human-1/steer")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"steer","message":"nope"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(nh_steer.status(), StatusCode::CONFLICT);

        let snap = state.store.lock().unwrap().load_snapshot(false).unwrap();
        let pr_att = snap
            .stage_attempts
            .iter()
            .find(|a| a.id == "att-pr-deploy-1")
            .unwrap();
        let stranded_att = snap
            .stage_attempts
            .iter()
            .find(|a| a.id == "att-stranded-1")
            .unwrap();
        assert_eq!(pr_att.status, StageAttemptStatus::NeedsIntervention);
        assert_eq!(stranded_att.status, StageAttemptStatus::NeedsIntervention);
        assert_eq!(snap.runs[0].status, RunStatus::NeedsIntervention);
    }

    #[tokio::test]
    async fn m1a_api_serves_artifact_content_memory_search_and_real_git_memory_promotion() {
        // 1. Demo mode serves artifact content, FTS5 memory search, and proposal accept/reject
        let (app, _state) = demo_app();
        let art_resp = app
            .clone()
            .oneshot(
                Request::get("/api/artifacts/art-atlas-arch/content")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(art_resp.status(), StatusCode::OK);
        let art_body: ArtifactContentResponse = serde_json::from_slice(
            &axum::body::to_bytes(art_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(art_body.content.contains("advisory"));

        let search_resp = app
            .clone()
            .oneshot(
                Request::get("/api/memory/search?q=vendor%20neutral")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(search_resp.status(), StatusCode::OK);
        let search_body: MemorySearchResponse = serde_json::from_slice(
            &axum::body::to_bytes(search_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!search_body.results.is_empty());

        // 2. Live mode: accepting a MemoryProposal writes to disk atomically & re-indexes FTS5!
        let tmp =
            std::env::temp_dir().join(format!("factory-daemon-m1a-promo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let mem_root = tmp.join("memory");
        std::fs::create_dir_all(&mem_root).unwrap();

        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        store
            .upsert_project(&Project {
                id: "proj-atlas".into(),
                slug: "atlas-commerce".into(),
                name: "Atlas".into(),
                workflow_id: "default-sdlc-v1".into(),
                memory_root: mem_root.to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 1,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            })
            .unwrap();

        let live_state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.join("work"),
            false,
        );
        let live_app = build_app(live_state.clone());

        let accept_resp = live_app
            .clone()
            .oneshot(
                Request::post("/api/memory/proposals/mp-atlas-idempotency/accept")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(accept_resp.status(), StatusCode::OK);
        let promoted_file = mem_root.join("projects/atlas-commerce/contracts.md");
        assert!(promoted_file.exists());
        assert!(
            std::fs::read_to_string(&promoted_file)
                .unwrap()
                .contains("Idempotency-Key")
        );

        // Rejecting an already-accepted proposal MUST fail with 409 Conflict!
        let conflict_reject = live_app
            .clone()
            .oneshot(
                Request::post("/api/memory/proposals/mp-atlas-idempotency/reject")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(conflict_reject.status(), StatusCode::CONFLICT);

        // Immediately searchable via FTS5!
        let fts_resp = live_app
            .oneshot(
                Request::get("/api/memory/search?q=UUIDv7")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(fts_resp.status(), StatusCode::OK);
        let fts_body: MemorySearchResponse = serde_json::from_slice(
            &axum::body::to_bytes(fts_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(fts_body.results.len(), 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn m1a_regression_guards_symlinks_fts_keywords_projects_takeover_and_stage_approval() {
        let tmp =
            std::env::temp_dir().join(format!("factory-m1a-reg-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let mem_root = tmp.join("custom-memory");
        std::fs::create_dir_all(mem_root.join("global")).unwrap();
        let doc_path = mem_root.join("global/style.md");
        std::fs::write(
            &doc_path,
            "# Style\nNever bypass AND OR NOT rules in café.\n",
        )
        .unwrap();

        let store = FactoryStore::open_in_memory().unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.clone(),
            false,
        );
        // P1 #7: Existing DB with only 1 persona still receives all 6 default workflow personas!
        state.ensure_live_defaults().unwrap();
        {
            let personas = state.store.lock().unwrap().list_personas().unwrap();
            assert!(personas.len() >= 6);
            assert!(personas.iter().any(|p| p.id == "staff-explorer"));
            assert!(personas.iter().any(|p| p.id == "release-operator"));
        }

        let app = build_app(state.clone());

        // P1 #8: Create project with custom memory_root; reject duplicate slug & duplicate repo slug!
        let repo_dir = tmp.join("repo-a");
        std::fs::create_dir_all(&repo_dir).unwrap();
        let create_payload = serde_json::json!({
            "slug": "alpha",
            "name": "Alpha",
            "memory_root": mem_root.to_string_lossy(),
            "trust_project_pi": false,
            "strict_arch_blocking": false,
            "repositories": [{
                "slug": "api",
                "local_path": repo_dir.to_string_lossy(),
                "default_branch": "main",
                "arch_role": "api"
            }]
        });
        let r1 = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(create_payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);

        // Duplicate project slug -> 409 Conflict!
        let r_dup = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(create_payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_dup.status(), StatusCode::CONFLICT);

        // P1 #10: FTS5 reserved keywords (`AND`, `OR`, `NOT`) and Unicode (`café`) never return 500!
        for q in ["AND", "OR", "NOT", "AND%20OR%20NOT", "caf%C3%A9"] {
            let resp = app
                .clone()
                .oneshot(
                    Request::get(format!("/api/memory/search?q={q}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "query `{q}` must not 500");
        }

        // P1 #9: Deleting a file from custom memory_root and resyncing prunes it from SQLite FTS5!
        std::fs::remove_file(&doc_path).unwrap();
        state.sync_all_memory_roots().unwrap();
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_memory_docs()
                .unwrap()
                .is_empty()
        );

        // P0 #5: Artifact read rejects symlinks & digest mismatch and truncates oversized files!
        let seed_store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&seed_store).unwrap();
        let art_state = AppState::new(
            seed_store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.clone(),
            false,
        );
        let art_dir = art_state
            .stages_root()
            .join("att-atlas-rev-1")
            .join("artifacts");
        std::fs::create_dir_all(&art_dir).unwrap();
        let secret_file = tmp.join("secret.txt");
        std::fs::write(&secret_file, "TOP_SECRET").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&secret_file, art_dir.join("leak.txt")).unwrap();
        art_state
            .store
            .lock()
            .unwrap()
            .upsert_artifact(&ArtifactRecord {
                id: "art-symlink".into(),
                attempt_id: "att-atlas-rev-1".into(),
                name: "leak.txt".into(),
                sha256: factory_memory::sha256_hex(b"TOP_SECRET"),
                rel_path: "artifacts/leak.txt".into(),
                mime_type: "text/plain".into(),
                created_at_ms: 1,
            })
            .unwrap();
        let art_app = build_app(art_state.clone());
        #[cfg(unix)]
        {
            let leak_resp = art_app
                .clone()
                .oneshot(
                    Request::get("/api/artifacts/art-symlink/content")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_ne!(
                leak_resp.status(),
                StatusCode::OK,
                "symlink escape MUST be rejected"
            );
        }

        // P1 #11: Tampered artifact digest returns 409 Conflict!
        std::fs::write(art_dir.join("tampered.md"), "modified-content").unwrap();
        art_state
            .store
            .lock()
            .unwrap()
            .upsert_artifact(&ArtifactRecord {
                id: "art-tampered".into(),
                attempt_id: "att-atlas-rev-1".into(),
                name: "tampered.md".into(),
                sha256: factory_memory::sha256_hex(b"original-content"),
                rel_path: "artifacts/tampered.md".into(),
                mime_type: "text/markdown".into(),
                created_at_ms: 2,
            })
            .unwrap();
        let tamper_resp = art_app
            .clone()
            .oneshot(
                Request::get("/api/artifacts/art-tampered/content")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(tamper_resp.status(), StatusCode::CONFLICT);

        // P0 #3: StageApproval gate rejects missing boolean `approved` BEFORE mutating SQLite!
        let bad_gate = art_app
            .clone()
            .oneshot(
                Request::post("/api/gates/gate-atlas-pr/resolve")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"response":{"notes":"missing approved bool"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_gate.status(), StatusCode::BAD_REQUEST);
        assert!(
            art_state
                .store
                .lock()
                .unwrap()
                .list_gates(true)
                .unwrap()
                .iter()
                .any(|g| g.id == "gate-atlas-pr"),
            "invalid StageApproval payload MUST leave gate pending"
        );

        // P0 #3: reconcile_undelivered_gates MUST NOT touch StageApproval gates!
        assert_eq!(
            watcher::reconcile_undelivered_gates(&art_state)
                .await
                .unwrap(),
            0
        );

        // P0 #6: Same-batch [StageCompleted(Pass), HumanTakeoverStarted] projects to PausedForTakeover!
        let dummy_attempt = art_state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some("run-atlas-checkout"))
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let mut active_att = dummy_attempt.clone();
        active_att.status = StageAttemptStatus::Running;
        active_att.verdict = None;
        active_att.transition_reason = Some("initial_requirement".into());
        let proj = watcher::project_lifecycle(
            &active_att,
            &[
                HarnessEvent::StageCompleted {
                    verdict: StageVerdict::Pass,
                    transition: None,
                    summary: "done".into(),
                    ts_ms: 10,
                },
                HarnessEvent::HumanTakeoverStarted {
                    trigger: "operator_input".into(),
                    ts_ms: 11,
                },
            ],
            &std::collections::BTreeSet::new(),
            0,
        )
        .unwrap();
        assert_eq!(proj.attempt_status, StageAttemptStatus::PausedForTakeover);
        assert_eq!(proj.run_status, RunStatus::PausedForTakeover);
        assert_eq!(proj.verdict, Some(StageVerdict::Pass));

        // P0 #2: Intermediate DAG StageCompleted(Pass) keeps RunStatus::Running (not Completed)!
        let proj_mid = watcher::project_lifecycle(
            &active_att,
            &[HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: None,
                summary: "discover complete".into(),
                ts_ms: 12,
            }],
            &std::collections::BTreeSet::new(),
            0,
        )
        .unwrap();
        assert_eq!(proj_mid.attempt_status, StageAttemptStatus::Succeeded);
        assert_eq!(proj_mid.run_status, RunStatus::Running);

        // P0 #1: manual_m0_launch StageCompleted(Pass) DOES set RunStatus::Completed!
        let mut m0_att = active_att.clone();
        m0_att.transition_reason = Some("manual_m0_launch".into());
        let proj_m0 = watcher::project_lifecycle(
            &m0_att,
            &[HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: None,
                summary: "m0 done".into(),
                ts_ms: 13,
            }],
            &std::collections::BTreeSet::new(),
            0,
        )
        .unwrap();
        assert_eq!(proj_m0.run_status, RunStatus::Completed);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    struct FakeMux {
        counter: AtomicUsize,
    }

    impl FakeMux {
        fn new() -> Self {
            Self {
                counter: AtomicUsize::new(1),
            }
        }
    }

    #[async_trait]
    impl factory_mux::MultiplexerAdapter for FakeMux {
        fn kind(&self) -> MuxKind {
            MuxKind::Rex
        }
        async fn check_available(&self) -> factory_mux::MuxResult<factory_mux::MuxHealth> {
            Ok(factory_mux::MuxHealth {
                kind: MuxKind::Rex,
                available: true,
                version: Some("fake-1.0".into()),
                message: None,
            })
        }
        async fn ensure_session(&self, label: &str, _cwd: &str) -> factory_mux::MuxResult<String> {
            Ok(format!("sess-{label}"))
        }
        async fn spawn_block(
            &self,
            session_id: &str,
            _spec: SpawnSpec,
        ) -> factory_mux::MuxResult<MuxHandle> {
            let n = self.counter.fetch_add(1, Ordering::SeqCst);
            Ok(MuxHandle {
                node_id: NodeId::local(),
                mux_kind: MuxKind::Rex,
                session_id: session_id.to_string(),
                window_id: format!("w-{n}"),
                block_id: format!("b-{n}"),
                session_label: session_id.to_string(),
            })
        }
        async fn block_status(
            &self,
            _handle: &MuxHandle,
        ) -> factory_mux::MuxResult<factory_mux::BlockStatus> {
            Ok(factory_mux::BlockStatus::Running)
        }
        async fn capture(
            &self,
            _handle: &MuxHandle,
            _format: CaptureFormat,
            _trim: bool,
        ) -> factory_mux::MuxResult<String> {
            Ok(String::new())
        }
        async fn send_input(
            &self,
            _handle: &MuxHandle,
            _text: &str,
            _submit: bool,
        ) -> factory_mux::MuxResult<()> {
            Ok(())
        }
        async fn send_key(&self, _handle: &MuxHandle, _key: &str) -> factory_mux::MuxResult<()> {
            Ok(())
        }
        async fn kill_block(&self, _handle: &MuxHandle) -> factory_mux::MuxResult<()> {
            Ok(())
        }
        async fn kill_session(&self, _session_id: &str) -> factory_mux::MuxResult<()> {
            Ok(())
        }
        async fn focus_client(
            &self,
            _client_id: Option<&str>,
            handle: &MuxHandle,
        ) -> factory_mux::MuxResult<FocusOutcome> {
            Ok(FocusOutcome::ManualHint {
                reason: "fake".into(),
                cli_command: format!("rex focus -s {} {}", handle.session_id, handle.block_id),
            })
        }
    }

    fn init_temp_git_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.email", "test@factory.local"]);
        run_git(&["config", "user.name", "Factory Test"]);
        std::fs::write(dir.join("README.md"), "# Seed Repo\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "initial"]);
    }

    #[tokio::test]
    async fn m1a_recovery_concurrency_and_invariants_e2e() {
        let tmp = std::env::temp_dir().join(format!(
            "factory-m1a-e2e-reg-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let repo_dir = tmp.join("repo-api");
        init_temp_git_repo(&repo_dir);

        let mem_root_a = tmp.join("mem-a");
        let mem_root_b = tmp.join("mem-b");
        std::fs::create_dir_all(mem_root_a.join("global")).unwrap();
        std::fs::create_dir_all(mem_root_a.join("projects/alpha")).unwrap();
        std::fs::create_dir_all(mem_root_b.join("global")).unwrap();
        std::fs::write(
            mem_root_a.join("global/style.md"),
            "# Root A Style\nAlpha rules.\n",
        )
        .unwrap();
        std::fs::write(
            mem_root_a.join("projects/alpha/contracts.md"),
            "# Contracts\nInitial contract.\n",
        )
        .unwrap();
        std::fs::write(
            mem_root_b.join("global/style.md"),
            "# Root B Style\nBeta rules.\n",
        )
        .unwrap();

        let store = FactoryStore::open_in_memory().unwrap();
        // P1 #7: Seed legacy M0 `staff-engineer` BEFORE ensure_live_defaults!
        store
            .upsert_persona(&ResolvedPersona {
                id: "staff-engineer".into(),
                name: "Legacy Staff Engineer".into(),
                role: "implement".into(),
                system_instructions: "legacy".into(),
                models: vec![],
                max_transient_errors_before_failover: 2,
                stage_budget_cap_usd: Some(1.0),
                skills: vec![],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();

        let state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.join("work"),
            false,
        );
        state.ensure_live_defaults().unwrap();
        let app = build_app(state.clone());

        // P1 #8: Invalid memory_root (regular file) MUST fail BEFORE committing project!
        let bad_mem_file = tmp.join("not-a-dir.txt");
        std::fs::write(&bad_mem_file, "file").unwrap();
        let bad_proj_payload = serde_json::json!({
            "slug": "alpha",
            "name": "Alpha",
            "memory_root": bad_mem_file.to_string_lossy(),
            "trust_project_pi": false,
            "strict_arch_blocking": false,
            "repositories": [{
                "slug": "api",
                "local_path": repo_dir.to_string_lossy(),
                "default_branch": "main",
                "arch_role": "api"
            }]
        });
        let bad_resp = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(bad_proj_payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_projects()
                .unwrap()
                .is_empty(),
            "failed project creation MUST NOT leave a conflicting row behind"
        );

        // Retrying the exact same slug with a valid memory_root now succeeds!
        let good_proj_a = serde_json::json!({
            "slug": "alpha",
            "name": "Alpha",
            "memory_root": mem_root_a.to_string_lossy(),
            "trust_project_pi": false,
            "strict_arch_blocking": false,
            "repositories": [{
                "slug": "api",
                "local_path": repo_dir.to_string_lossy(),
                "default_branch": "main",
                "arch_role": "api"
            }]
        });
        let resp_a = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(good_proj_a.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp_a.status(), StatusCode::OK);
        let created_a: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(resp_a.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // Second project with distinct root containing identical rel_path `global/style.md` (P1 #4)!
        let good_proj_b = serde_json::json!({
            "slug": "beta",
            "name": "Beta",
            "memory_root": mem_root_b.to_string_lossy(),
            "trust_project_pi": false,
            "strict_arch_blocking": false,
            "repositories": [{
                "slug": "api",
                "local_path": repo_dir.to_string_lossy(),
                "default_branch": "main",
                "arch_role": "api"
            }]
        });
        let resp_b = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(good_proj_b.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp_b.status(), StatusCode::OK);
        state.sync_all_memory_roots_locked().await.unwrap();
        {
            let docs = state.store.lock().unwrap().list_memory_docs().unwrap();
            let style_docs: Vec<_> = docs
                .iter()
                .filter(|d| d.rel_path == "global/style.md")
                .collect();
            assert_eq!(
                style_docs.len(),
                2,
                "identical rel_path across two roots MUST coexist with distinct root-scoped IDs"
            );
        }

        // P1 #7 + P1 #9: Quick-launch on `alpha`/`api` succeeds (reusing UUID repo ID) AND picks `staff-explorer`!
        let ql_resp = app
            .clone()
            .oneshot(
                Request::post("/api/stages/launch")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "project_name": "alpha",
                            "repo_path": repo_dir.to_string_lossy(),
                            "title": "Quick probe",
                            "stage_id": "discover",
                            "persona_id": null,
                            "trust_project_pi": null,
                            "prompt": "Check repo"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            ql_resp.status(),
            StatusCode::OK,
            "quick-launch must reuse UUID repo ID without unique constraint failure"
        );
        let ql_body: LaunchStageResponse = serde_json::from_slice(
            &axum::body::to_bytes(ql_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        {
            let store = state.store.lock().unwrap();
            let att = store
                .list_stage_attempts(Some(&ql_body.run_id))
                .unwrap()
                .into_iter()
                .find(|a| a.id == ql_body.attempt_id)
                .unwrap();
            assert_eq!(
                att.persona_id.as_deref(),
                Some("staff-explorer"),
                "upgraded DB with legacy staff-engineer MUST still default to staff-explorer"
            );
            let run = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == ql_body.run_id)
                .unwrap();
            assert_eq!(run.workspace.repos[0].repo_id, created_a.repositories[0].id);
        }

        // Start a real 6-stage DAG requirement via POST /api/requirements/start
        // (with `max_retries: 2` on `plan` so `BacktrackPlan` spawns plan attempt #2)!
        let wf_with_plan_retries = DEFAULT_WORKFLOW_YAML.replace(
            "  - id: plan\n    persona: staff-architect\n",
            "  - id: plan\n    persona: staff-architect\n    max_retries: 2\n",
        );
        let start_resp = app
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "project_id": created_a.project.id,
                            "title": "Full E2E DAG",
                            "description": "Verify recovery, takeover, gates, and memory",
                            "target_repo_ids": [created_a.repositories[0].id],
                            "workflow_yaml": wf_with_plan_retries
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(start_resp.status(), StatusCode::OK);
        let started: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(start_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // P0 #6 + P2 #12: Same-batch [StageCompleted(Pass), HumanTakeoverStarted] defers DAG advance;
        // subsequent HumanTakeoverReleased triggers actual watcher advancement to `plan`!
        let discover_events = state
            .stages_root()
            .join(&started.attempt_id)
            .join("events.jsonl");
        let batch1 = format!(
            "{}\n{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: None,
                summary: "discover ok".into(),
                ts_ms: 100,
            })
            .unwrap(),
            serde_json::to_string(&HarnessEvent::HumanTakeoverStarted {
                trigger: "operator".into(),
                ts_ms: 101,
            })
            .unwrap()
        );
        std::fs::write(&discover_events, batch1).unwrap();
        watcher::reconcile_stage_dir(&state, &started.attempt_id, false)
            .await
            .unwrap();
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_stage_attempts(Some(&started.run_id))
                .unwrap()
                .len(),
            1,
            "same-batch takeover MUST defer DAG advancement"
        );

        // Release takeover -> watcher advances DAG to `plan`!
        let rel_line = format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::HumanTakeoverReleased {
                note: Some("proceed".into()),
                ts_ms: 102,
            })
            .unwrap()
        );
        state
            .transport
            .append_line(&discover_events, rel_line.trim_end())
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state, &started.attempt_id, false)
            .await
            .unwrap();
        let plan_attempt = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "plan")
            .expect("watcher MUST advance to plan after handback");

        // P0 #2: Late HumanTakeoverStarted on the ALREADY-CONSUMED `discover` attempt MUST NOT
        // overwrite the current run status (`Running` on `plan`)!
        let late_takeover = serde_json::to_string(&HarnessEvent::HumanTakeoverStarted {
            trigger: "stale_pane_input".into(),
            ts_ms: 105,
        })
        .unwrap();
        state
            .transport
            .append_line(&discover_events, &late_takeover)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state, &started.attempt_id, false)
            .await
            .unwrap();
        {
            let run = state
                .store
                .lock()
                .unwrap()
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == started.run_id)
                .unwrap();
            assert_eq!(
                run.status,
                RunStatus::Running,
                "late takeover on consumed attempt MUST NOT overwrite active run status"
            );
        }

        // Complete `plan` -> opens Gate 1 (`StageApproval`), putting run in WaitingForHuman!
        let plan_events = state
            .stages_root()
            .join(&plan_attempt.id)
            .join("events.jsonl");
        let plan_done = serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: None,
            summary: "plan ready".into(),
            ts_ms: 110,
        })
        .unwrap();
        state
            .transport
            .append_line(&plan_events, &plan_done)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state, &plan_attempt.id, false)
            .await
            .unwrap();
        let gate1 = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id && g.gate_type == GateType::StageApproval)
            .expect("Gate 1 StageApproval must open after plan");

        // P0 #3: Simulate crash between `resolve_gate` and engine consumption:
        // 1. `reconcile_undelivered_gates` MUST NOT write `.res.json` for resolved StageApproval!
        // 2. `reconcile_unconsumed_stage_approvals` recovers and spawns `implement`!
        // 3. Subsequent HTTP retry of POST /api/gates/{id}/resolve with identical payload returns 200 OK!
        state
            .store
            .lock()
            .unwrap()
            .resolve_gate(&gate1.id, &serde_json::json!({"approved": true}), 115)
            .unwrap();
        assert_eq!(
            watcher::reconcile_undelivered_gates(&state).await.unwrap(),
            0,
            "resolved StageApproval MUST be excluded from worker .res.json delivery reconciliation"
        );
        assert_eq!(
            watcher::reconcile_unconsumed_stage_approvals(&state)
                .await
                .unwrap(),
            1,
            "crash-recovered StageApproval MUST advance DAG to implement"
        );
        let retry_gate1 = app
            .clone()
            .oneshot(
                Request::post(format!("/api/gates/{}/resolve", gate1.id))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"response":{"approved":true}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            retry_gate1.status(),
            StatusCode::OK,
            "identical retry on already-consumed StageApproval MUST be idempotent 200 OK"
        );

        let impl_attempt = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "implement")
            .expect("implement attempt must be spawned after Gate 1 recovery");

        // Advance `implement` -> `test` via watcher!
        let impl_events = state
            .stages_root()
            .join(&impl_attempt.id)
            .join("events.jsonl");
        let impl_done = serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: None,
            summary: "implemented".into(),
            ts_ms: 118,
        })
        .unwrap();
        state
            .transport
            .append_line(&impl_events, &impl_done)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state, &impl_attempt.id, false)
            .await
            .unwrap();
        let test_attempt = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "test")
            .expect("test attempt must be spawned after implement");

        // P0 #1 (Part A): Simulate crash right after ingesting `BacktrackImplement` on `test`!
        // Projecting to Running (NOT NeedsIntervention) allows `reconcile_unconsumed_completions`
        // to recover the backtrack and spawn `implement` attempt 2!
        {
            let store = state.store.lock().unwrap();
            let bt_impl_evt = HarnessEvent::StageCompleted {
                verdict: StageVerdict::BacktrackImplement,
                transition: None,
                summary: "unit tests failed".into(),
                ts_ms: 119,
            };
            let proj = watcher::project_lifecycle(
                &test_attempt,
                std::slice::from_ref(&bt_impl_evt),
                &std::collections::BTreeSet::new(),
                0,
            )
            .unwrap();
            assert_eq!(
                proj.run_status,
                RunStatus::Running,
                "unconsumed DAG BacktrackImplement MUST project RunStatus::Running for crash recovery"
            );
            store
                .ingest_stage_events_with_transition(
                    &started.run_id,
                    &test_attempt.id,
                    0,
                    10,
                    &[bt_impl_evt],
                    Some(factory_store::EventLifecycleTransition {
                        attempt_status: proj.attempt_status,
                        verdict: proj.verdict,
                        outcome_transition: None,
                        intervention_reason: None,
                        ended_at_ms: proj.ended_at_ms,
                        run_status: proj.run_status,
                        updated_at_ms: 119,
                    }),
                )
                .unwrap();
        }
        assert_eq!(
            watcher::reconcile_unconsumed_completions(&state)
                .await
                .unwrap(),
            1,
            "reconcile_unconsumed_completions MUST recover BacktrackImplement after crash"
        );
        let impl_att2 = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "implement" && a.attempt_no == 2)
            .expect("implement attempt 2 must exist after BacktrackImplement recovery");

        // Advance `implement` #2 -> `test` #2 -> `review`!
        for (stage_att_id, ts) in [(impl_att2.id.clone(), 120)] {
            let ev_path = state.stages_root().join(&stage_att_id).join("events.jsonl");
            let line = serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: None,
                summary: "fixed".into(),
                ts_ms: ts,
            })
            .unwrap();
            state.transport.append_line(&ev_path, &line).await.unwrap();
            watcher::reconcile_stage_dir(&state, &stage_att_id, false)
                .await
                .unwrap();
        }
        let test_att2 = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "test" && a.attempt_no == 2)
            .expect("test attempt 2 must exist");
        let test2_ev = state.stages_root().join(&test_att2.id).join("events.jsonl");
        let test2_done = serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: None,
            summary: "tests pass".into(),
            ts_ms: 121,
        })
        .unwrap();
        state
            .transport
            .append_line(&test2_ev, &test2_done)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state, &test_att2.id, false)
            .await
            .unwrap();
        let review_att = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "review")
            .expect("review attempt must be spawned after test #2");

        // P0 #1 (Part B): Simulate crash right after ingesting `BacktrackPlan` on `review`!
        {
            let store = state.store.lock().unwrap();
            let bt_evt = HarnessEvent::StageCompleted {
                verdict: StageVerdict::BacktrackPlan,
                transition: None,
                summary: "need schema update".into(),
                ts_ms: 122,
            };
            let proj = watcher::project_lifecycle(
                &review_att,
                std::slice::from_ref(&bt_evt),
                &std::collections::BTreeSet::new(),
                0,
            )
            .unwrap();
            assert_eq!(
                proj.run_status,
                RunStatus::Running,
                "unconsumed DAG BacktrackPlan MUST project RunStatus::Running for crash recovery"
            );
            store
                .ingest_stage_events_with_transition(
                    &started.run_id,
                    &review_att.id,
                    0,
                    10,
                    &[bt_evt],
                    Some(factory_store::EventLifecycleTransition {
                        attempt_status: proj.attempt_status,
                        verdict: proj.verdict,
                        outcome_transition: None,
                        intervention_reason: None,
                        ended_at_ms: proj.ended_at_ms,
                        run_status: proj.run_status,
                        updated_at_ms: 122,
                    }),
                )
                .unwrap();
        }
        assert_eq!(
            watcher::reconcile_unconsumed_completions(&state)
                .await
                .unwrap(),
            1,
            "reconcile_unconsumed_completions MUST recover BacktrackPlan after crash"
        );
        let plan_att2 = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "plan" && a.attempt_no == 2)
            .expect("plan attempt 2 must exist after backtrack recovery");

        // P1 #6: Malformed ArtifactEmitted sha256 MUST NOT stall event ingestion or offset advancement!
        let plan2_events = state.stages_root().join(&plan_att2.id).join("events.jsonl");
        let corrupt_batch = format!(
            "{}\n{}\n",
            serde_json::to_string(&HarnessEvent::ArtifactEmitted {
                name: "bad.md".into(),
                rel_path: "artifacts/bad.md".into(),
                sha256: "not-a-valid-sha256".into(),
                ts_ms: 130,
            })
            .unwrap(),
            serde_json::to_string(&HarnessEvent::ToolEnded {
                tool_name: "read".into(),
                call_id: "c1".into(),
                is_error: false,
                duration_ms: 5,
                ts_ms: 131,
            })
            .unwrap()
        );
        std::fs::write(&plan2_events, &corrupt_batch).unwrap();
        let ingested = watcher::reconcile_stage_dir(&state, &plan_att2.id, false)
            .await
            .unwrap();
        assert_eq!(
            ingested, 2,
            "corrupt artifact digest MUST NOT stall ingestion"
        );
        {
            let att = state
                .store
                .lock()
                .unwrap()
                .list_stage_attempts(Some(&started.run_id))
                .unwrap()
                .into_iter()
                .find(|a| a.id == plan_att2.id)
                .unwrap();
            assert_eq!(att.last_event_offset, corrupt_batch.len() as u64);
        }

        // P0 #3: Watcher-level SHA-256 mismatch on a clean attempt escalates to NeedsIntervention!
        let start_clean_resp = app
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "project_id": created_a.project.id,
                            "title": "Digest Mismatch Check",
                            "description": "Verify watcher rejects tampered completion artifacts",
                            "target_repo_ids": [created_a.repositories[0].id],
                            "workflow_yaml": null
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(start_clean_resp.status(), StatusCode::OK);
        let clean_run: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(start_clean_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        {
            let store = state.store.lock().unwrap();
            let art_dir = state
                .stages_root()
                .join(&clean_run.attempt_id)
                .join("artifacts");
            std::fs::create_dir_all(&art_dir).unwrap();
            std::fs::write(
                art_dir.join("arch-check.json"),
                r#"{"verdict":"pass","violations":[]}"#,
            )
            .unwrap();
            store
                .upsert_artifact(&ArtifactRecord {
                    id: "art-clean-arch".into(),
                    attempt_id: clean_run.attempt_id.clone(),
                    name: "arch-check.json".into(),
                    sha256: factory_memory::sha256_hex(b"different-original-bytes"),
                    rel_path: "artifacts/arch-check.json".into(),
                    mime_type: "application/json".into(),
                    created_at_ms: 136,
                })
                .unwrap();
            // Also write an oversized artifact for HTTP bounded truncation test (P2 #11 & #12)!
            let big_bytes = vec![b'X'; 300 * 1024];
            std::fs::write(art_dir.join("big.log"), &big_bytes).unwrap();
            store
                .upsert_artifact(&ArtifactRecord {
                    id: "art-plan2-big".into(),
                    attempt_id: clean_run.attempt_id.clone(),
                    name: "big.log".into(),
                    sha256: factory_memory::sha256_hex(&big_bytes),
                    rel_path: "artifacts/big.log".into(),
                    mime_type: "text/plain".into(),
                    created_at_ms: 137,
                })
                .unwrap();
        }
        // HTTP oversized artifact returns truncated=true with strictly 256 KiB!
        let big_resp = app
            .clone()
            .oneshot(
                Request::get("/api/artifacts/art-plan2-big/content")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(big_resp.status(), StatusCode::OK);
        let big_body: ArtifactContentResponse = serde_json::from_slice(
            &axum::body::to_bytes(big_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(big_body.truncated);
        assert_eq!(big_body.content.len(), 256 * 1024);

        // Emit StageCompleted on clean_run -> watcher detects arch-check.json digest mismatch -> NeedsIntervention!
        let clean_events = state
            .stages_root()
            .join(&clean_run.attempt_id)
            .join("events.jsonl");
        let clean_done = serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: None,
            summary: "done".into(),
            ts_ms: 140,
        })
        .unwrap();
        state
            .transport
            .append_line(&clean_events, &clean_done)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state, &clean_run.attempt_id, false)
            .await
            .unwrap();
        {
            let run = state
                .store
                .lock()
                .unwrap()
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == clean_run.run_id)
                .unwrap();
            assert_eq!(
                run.status,
                RunStatus::NeedsIntervention,
                "watcher MUST reject tampered arch-check.json digest and escalate to NeedsIntervention"
            );
        }

        // P1 #4 + P1 #5: Promoting an already-indexed doc updates the EXACT same canonical ID (no duplicate!),
        // and concurrent Accept vs. Reject + concurrent full sync leaves strictly consistent state!
        let prop_update = MemoryProposal {
            id: "mp-update-existing".into(),
            run_id: started.run_id.clone(),
            target_layer: MemoryLayer::Project,
            scope_id: created_a.project.id.clone(),
            target_path: "projects/alpha/contracts.md".into(),
            rationale: "Append new rule".into(),
            diff_markdown: "Always use UUIDv7 keys.".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 150,
        };
        let prop_race = MemoryProposal {
            id: "mp-race-accept-reject".into(),
            run_id: started.run_id.clone(),
            target_layer: MemoryLayer::Project,
            scope_id: created_a.project.id.clone(),
            target_path: "projects/alpha/contracts.md".into(),
            rationale: "Concurrent race test".into(),
            diff_markdown: "Concurrent rule.".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 151,
        };
        {
            let store = state.store.lock().unwrap();
            store.upsert_memory_proposal(&prop_update).unwrap();
            store.upsert_memory_proposal(&prop_race).unwrap();
        }

        // Promote existing indexed `projects/alpha/contracts.md` concurrently with full sync!
        let accept_fut = app.clone().oneshot(
            Request::post("/api/memory/proposals/mp-update-existing/accept")
                .body(Body::empty())
                .unwrap(),
        );
        let sync_fut = state.sync_all_memory_roots_locked();
        let (acc_res, sync_res) = tokio::join!(accept_fut, sync_fut);
        assert_eq!(acc_res.unwrap().status(), StatusCode::OK);
        sync_res.unwrap();
        {
            let docs = state.store.lock().unwrap().list_memory_docs().unwrap();
            let contract_docs: Vec<_> = docs
                .iter()
                .filter(|d| d.rel_path == "projects/alpha/contracts.md")
                .collect();
            assert_eq!(
                contract_docs.len(),
                1,
                "promoting an already-scanned doc MUST update the same canonical ID without duplicates"
            );
            assert!(
                contract_docs[0].body.contains("UUIDv7"),
                "concurrent full sync MUST NOT overwrite accepted promotion with stale scan"
            );
        }

        // Concurrent Accept vs. Reject on the exact same proposal -> strictly one 200 OK & one 409 Conflict!
        let race_acc = app.clone().oneshot(
            Request::post("/api/memory/proposals/mp-race-accept-reject/accept")
                .body(Body::empty())
                .unwrap(),
        );
        let race_rej = app.clone().oneshot(
            Request::post("/api/memory/proposals/mp-race-accept-reject/reject")
                .body(Body::empty())
                .unwrap(),
        );
        let (r_acc, r_rej) = tokio::join!(race_acc, race_rej);
        let s1 = r_acc.unwrap().status();
        let s2 = r_rej.unwrap().status();
        assert!(
            (s1 == StatusCode::OK && s2 == StatusCode::CONFLICT)
                || (s1 == StatusCode::CONFLICT && s2 == StatusCode::OK),
            "concurrent accept/reject must yield strictly one 200 and one 409, got ({s1}, {s2})"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn m1a_real_restart_takeover_stale_artifact_and_shared_root_regressions() {
        let tmp = std::env::temp_dir().join(format!(
            "factory-m1a-restart-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let repo_dir = tmp.join("repo-main");
        init_temp_git_repo(&repo_dir);

        let shared_mem = tmp.join("shared-memory");
        std::fs::create_dir_all(shared_mem.join("global")).unwrap();
        std::fs::create_dir_all(shared_mem.join("projects/p1")).unwrap();
        std::fs::write(
            shared_mem.join("projects/p1/rules.md"),
            "# Rules\nBase rule.\n",
        )
        .unwrap();

        let db_path = tmp.join("factory.db");
        let work_root = tmp.join("work");

        // --- Phase 1: Boot daemon #1 on real file-backed SQLite ---
        let (project_id, repo_id, run_id, discover_att_id) = {
            let store = FactoryStore::open(&db_path).unwrap();
            let state = AppState::new(
                store,
                Arc::new(LocalTransport::local()),
                Arc::new(FakeMux::new()),
                Arc::new(PiHarnessAdapter::new()),
                work_root.clone(),
                false,
            );
            state.ensure_live_defaults().unwrap();
            let app = build_app(state.clone());

            // P1: Reject unusable non-existent memory_root beneath a regular file (`<file>/memory`)!
            let regular_file = tmp.join("blocking-file");
            std::fs::write(&regular_file, "i am a regular file").unwrap();
            let invalid_nested = regular_file.join("memory");
            assert!(!invalid_nested.exists());
            let bad_parent_resp = app
                .clone()
                .oneshot(
                    Request::post("/api/projects")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "slug": "p1",
                                "name": "Project One",
                                "memory_root": invalid_nested.to_string_lossy(),
                                "trust_project_pi": false,
                                "strict_arch_blocking": false,
                                "repositories": [{
                                    "slug": "main",
                                    "local_path": repo_dir.to_string_lossy(),
                                    "default_branch": "main",
                                    "arch_role": "api"
                                }]
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(bad_parent_resp.status(), StatusCode::BAD_REQUEST);
            assert!(
                state
                    .store
                    .lock()
                    .unwrap()
                    .list_projects()
                    .unwrap()
                    .is_empty(),
                "invalid parent memory_root MUST NOT commit a project row"
            );

            // Now create valid project `p1` with `shared_mem`!
            let p1_resp = app
                .clone()
                .oneshot(
                    Request::post("/api/projects")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "slug": "p1",
                                "name": "Project One",
                                "memory_root": shared_mem.to_string_lossy(),
                                "trust_project_pi": false,
                                "strict_arch_blocking": false,
                                "repositories": [{
                                    "slug": "main",
                                    "local_path": repo_dir.to_string_lossy(),
                                    "default_branch": "main",
                                    "arch_role": "api"
                                }]
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(p1_resp.status(), StatusCode::OK);
            let p1: CreateProjectResponse = serde_json::from_slice(
                &axum::body::to_bytes(p1_resp.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap();

            // Start requirement -> `discover` attempt!
            let start_resp = app
                .clone()
                .oneshot(
                    Request::post("/api/requirements/start")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "project_id": p1.project.id,
                                "title": "Restart Takeover Guard",
                                "description": "Test offline takeover before restart recovery",
                                "target_repo_ids": [p1.repositories[0].id],
                                "workflow_yaml": null
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(start_resp.status(), StatusCode::OK);
            let started: StartRequirementResponse = serde_json::from_slice(
                &axum::body::to_bytes(start_resp.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap();

            // Persist `StageCompleted(Pass)` on `discover`, simulating crash BEFORE DAG advance!
            let disc_events = work_root
                .join("stages")
                .join(&started.attempt_id)
                .join("events.jsonl");
            let comp_evt = HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: None,
                summary: "discover done".into(),
                ts_ms: 200,
            };
            let comp_line = format!("{}\n", serde_json::to_string(&comp_evt).unwrap());
            std::fs::write(&disc_events, &comp_line).unwrap();
            {
                let store = state.store.lock().unwrap();
                store
                    .ingest_stage_events_with_transition(
                        &started.run_id,
                        &started.attempt_id,
                        0,
                        comp_line.len() as u64,
                        &[comp_evt],
                        Some(factory_store::EventLifecycleTransition {
                            attempt_status: StageAttemptStatus::Succeeded,
                            verdict: Some(StageVerdict::Pass),
                            outcome_transition: None,
                            intervention_reason: None,
                            ended_at_ms: Some(200),
                            run_status: RunStatus::Running,
                            updated_at_ms: 200,
                        }),
                    )
                    .unwrap();
            }

            (
                p1.project.id,
                p1.repositories[0].id.clone(),
                started.run_id,
                started.attempt_id,
            )
            // Daemon #1 drops here (real crash boundary)!
        };

        // --- Offline window: human takes over the still-live Pi pane while daemon is down! ---
        let disc_events = work_root
            .join("stages")
            .join(&discover_att_id)
            .join("events.jsonl");
        let takeover_line = format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::HumanTakeoverStarted {
                trigger: "offline_human_input".into(),
                ts_ms: 210,
            })
            .unwrap()
        );
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&disc_events)
                .unwrap();
            f.write_all(takeover_line.as_bytes()).unwrap();
        }

        // --- Phase 2: Reopen file-backed SQLite in brand-new daemon #2 & run startup reconciliation! ---
        let store2 = FactoryStore::open(&db_path).unwrap();
        let state2 = AppState::new(
            store2,
            Arc::new(LocalTransport::local()),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
        );
        watcher::run_startup_reconciliation(&state2).await;

        // P0 assertion: Offline HumanTakeoverStarted MUST have been drained BEFORE completion recovery,
        // so NO `plan` attempt was spawned and run is durably PausedForTakeover!
        {
            let store = state2.store.lock().unwrap();
            let attempts = store.list_stage_attempts(Some(&run_id)).unwrap();
            assert_eq!(
                attempts.len(),
                1,
                "restart recovery MUST NOT advance DAG when HumanTakeoverStarted arrived offline"
            );
            assert_eq!(attempts[0].status, StageAttemptStatus::PausedForTakeover);
            let run = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == run_id)
                .unwrap();
            assert_eq!(run.status, RunStatus::PausedForTakeover);
        }

        // Now human releases takeover -> watcher advances cleanly to `plan`!
        let release_line = serde_json::to_string(&HarnessEvent::HumanTakeoverReleased {
            note: Some("handing back".into()),
            ts_ms: 220,
        })
        .unwrap();
        state2
            .transport
            .append_line(&disc_events, &release_line)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state2, &discover_att_id, false)
            .await
            .unwrap();
        let plan_att = state2
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "plan")
            .expect("plan must launch once offline takeover is released");

        // P1: Stale completion artifact error on ALREADY-CONSUMED `discover` MUST NOT overwrite active `plan` run!
        {
            let old_art_dir = work_root
                .join("stages")
                .join(&discover_att_id)
                .join("artifacts");
            std::fs::create_dir_all(&old_art_dir).unwrap();
            std::fs::write(old_art_dir.join("arch-check.json"), "{corrupt-json").unwrap();
            state2
                .store
                .lock()
                .unwrap()
                .upsert_artifact(&ArtifactRecord {
                    id: "art-old-corrupt".into(),
                    attempt_id: discover_att_id.clone(),
                    name: "arch-check.json".into(),
                    sha256: factory_memory::sha256_hex(b"mismatched-original"),
                    rel_path: "artifacts/arch-check.json".into(),
                    mime_type: "application/json".into(),
                    created_at_ms: 225,
                })
                .unwrap();
        }
        let late_rel = serde_json::to_string(&HarnessEvent::HumanTakeoverReleased {
            note: Some("late duplicate release".into()),
            ts_ms: 226,
        })
        .unwrap();
        state2
            .transport
            .append_line(&disc_events, &late_rel)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state2, &discover_att_id, false)
            .await
            .unwrap();
        {
            let run = state2
                .store
                .lock()
                .unwrap()
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == run_id)
                .unwrap();
            assert_eq!(
                run.status,
                RunStatus::Running,
                "stale consumed attempt with corrupt old artifact MUST NOT overwrite current run status"
            );
        }

        // P1: Invalid artifact metadata -> HumanTakeoverStarted -> separate HumanTakeoverReleased ->
        // clean StageCompleted(Pass) MUST restore & preserve NeedsIntervention across takeover/handback!
        let plan_events = work_root
            .join("stages")
            .join(&plan_att.id)
            .join("events.jsonl");
        // Batch 1: invalid ArtifactEmitted digest -> NeedsIntervention
        let bad_meta_line = serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "plan.md".into(),
            rel_path: "artifacts/plan.md".into(),
            sha256: "bad-digest".into(),
            ts_ms: 230,
        })
        .unwrap();
        state2
            .transport
            .append_line(&plan_events, &bad_meta_line)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state2, &plan_att.id, false)
            .await
            .unwrap();

        // Batch 2: HumanTakeoverStarted -> PausedForTakeover (human agency wins)
        let plan_tk = serde_json::to_string(&HarnessEvent::HumanTakeoverStarted {
            trigger: "inspect_corrupt_artifact".into(),
            ts_ms: 231,
        })
        .unwrap();
        state2
            .transport
            .append_line(&plan_events, &plan_tk)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state2, &plan_att.id, false)
            .await
            .unwrap();
        {
            let store = state2.store.lock().unwrap();
            let run = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == run_id)
                .unwrap();
            assert_eq!(run.status, RunStatus::PausedForTakeover);
        }

        // Batch 3 (separate batch): HumanTakeoverReleased -> MUST restore NeedsIntervention (NOT Running)!
        let plan_rel = serde_json::to_string(&HarnessEvent::HumanTakeoverReleased {
            note: Some("done looking".into()),
            ts_ms: 232,
        })
        .unwrap();
        state2
            .transport
            .append_line(&plan_events, &plan_rel)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state2, &plan_att.id, false)
            .await
            .unwrap();
        {
            let store = state2.store.lock().unwrap();
            let att = store
                .list_stage_attempts(Some(&run_id))
                .unwrap()
                .into_iter()
                .find(|a| a.id == plan_att.id)
                .unwrap();
            let run = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == run_id)
                .unwrap();
            assert_eq!(
                att.status,
                StageAttemptStatus::NeedsIntervention,
                "handback after invalid artifact MUST restore NeedsIntervention on attempt"
            );
            assert_eq!(
                run.status,
                RunStatus::NeedsIntervention,
                "handback after invalid artifact MUST restore NeedsIntervention on run"
            );
        }

        // Batch 4: clean StageCompleted(Pass) arrives -> MUST remain NeedsIntervention with NO gate/successor!
        let clean_comp_line = serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: None,
            summary: "trying to advance past invalid artifact".into(),
            ts_ms: 235,
        })
        .unwrap();
        state2
            .transport
            .append_line(&plan_events, &clean_comp_line)
            .await
            .unwrap();
        watcher::reconcile_stage_dir(&state2, &plan_att.id, false)
            .await
            .unwrap();
        {
            let store = state2.store.lock().unwrap();
            let att = store
                .list_stage_attempts(Some(&run_id))
                .unwrap()
                .into_iter()
                .find(|a| a.id == plan_att.id)
                .unwrap();
            let run = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == run_id)
                .unwrap();
            assert_eq!(att.status, StageAttemptStatus::NeedsIntervention);
            assert_eq!(
                run.status,
                RunStatus::NeedsIntervention,
                "invalid artifact -> takeover -> handback -> StageCompleted MUST stay NeedsIntervention"
            );
            assert!(
                store.list_gates(true).unwrap().is_empty(),
                "no Gate 1 or successor stage may open while invalid-artifact intervention is latched"
            );
        }

        // Also assert same-batch takeover + invalid artifact restores NeedsIntervention on release!
        let mut synthetic_paused = plan_att.clone();
        synthetic_paused.status = StageAttemptStatus::PausedForTakeover;
        synthetic_paused.verdict = None;
        let same_batch_proj = watcher::project_lifecycle_with_intervention(
            &synthetic_paused,
            &[
                HarnessEvent::ArtifactEmitted {
                    name: "bad.json".into(),
                    rel_path: "artifacts/bad.json".into(),
                    sha256: "short".into(),
                    ts_ms: 236,
                },
                HarnessEvent::HumanTakeoverReleased {
                    note: None,
                    ts_ms: 237,
                },
            ],
            &std::collections::BTreeSet::new(),
            0,
            false,
        )
        .unwrap();
        assert_eq!(
            same_batch_proj.attempt_status,
            StageAttemptStatus::NeedsIntervention
        );
        assert_eq!(same_batch_proj.run_status, RunStatus::NeedsIntervention);

        // P1 + P2: Deterministic lock-contention test proving POST /api/projects blocks while a
        // promotion holds `memory_sync_lock.read()`, then scans & publishes strictly AFTER release!
        let app2 = build_app(state2.clone());
        let prop = MemoryProposal {
            id: "mp-shared-root-race".into(),
            run_id: run_id.clone(),
            target_layer: MemoryLayer::Project,
            scope_id: project_id.clone(),
            target_path: "projects/p1/rules.md".into(),
            rationale: "Shared root race check".into(),
            diff_markdown: "PROMOTED_ATOMIC_TOKEN_991".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 240,
        };
        state2
            .store
            .lock()
            .unwrap()
            .upsert_memory_proposal(&prop)
            .unwrap();

        // Hold shared read lock (as an in-flight promotion does), spawn POST /api/projects,
        // verify it CANNOT complete while the read guard is held, then execute promotion & release!
        let read_guard = state2.memory_sync_lock.read().await;
        let app2_clone = app2.clone();
        let shared_mem_s = shared_mem.to_string_lossy().into_owned();
        let repo_dir_s = repo_dir.to_string_lossy().into_owned();
        let create_handle = tokio::spawn(async move {
            app2_clone
                .oneshot(
                    Request::post("/api/projects")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "slug": "p2-shared",
                                "name": "Project Two Shared Root",
                                "memory_root": shared_mem_s,
                                "trust_project_pi": false,
                                "strict_arch_blocking": false,
                                "repositories": [{
                                    "slug": "main",
                                    "local_path": repo_dir_s,
                                    "default_branch": "main",
                                    "arch_role": "api"
                                }]
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(
            !create_handle.is_finished(),
            "POST /api/projects MUST block on exclusive memory_sync_lock while a promotion holds read lock"
        );
        // Release the read guard so the queued exclusive writer (`POST /api/projects`) unblocks,
        // then run the promotion and verify both succeed with the promoted token indexed in FTS5!
        drop(read_guard);
        let r_accept = app2
            .clone()
            .oneshot(
                Request::post("/api/memory/proposals/mp-shared-root-race/accept")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let r_create = create_handle.await.unwrap();
        assert_eq!(r_create.status(), StatusCode::OK);
        assert_eq!(r_accept.status(), StatusCode::OK);

        // Verify FTS5 index has the promoted content (zero stale overwrite)!
        let search_resp = app2
            .oneshot(
                Request::get("/api/memory/search?q=PROMOTED_ATOMIC_TOKEN_991")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(search_resp.status(), StatusCode::OK);
        let search_body: MemorySearchResponse = serde_json::from_slice(
            &axum::body::to_bytes(search_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            search_body.results.len(),
            1,
            "shared-root project creation MUST NOT overwrite concurrent promotion with stale scan"
        );
        let _ = repo_id;

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn rfc004_pr1_gate_isolation_awareness_recovery_qualified_repo_and_default_branch_in_repo()
     {
        let tmp = std::env::temp_dir().join(format!(
            "factory-rfc004-pr1-e2e-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let db_path = tmp.join("factory.db");
        let work_root = tmp.join("work");
        let mem_root = tmp.join("memory-git");
        let repo_dir = tmp.join("repo-api");

        // Initialize real Git target repository with `AGENTS.md` on `main`, then switch checkout
        // to a dirty feature branch with unmerged edits (P1 #12)!
        init_temp_git_repo(&repo_dir);
        let run_git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        std::fs::write(
            repo_dir.join("AGENTS.md"),
            "# API Agents\nMAIN_ONLY_INVARIANT_77\n",
        )
        .unwrap();
        run_git(&repo_dir, &["add", "AGENTS.md"]);
        run_git(&repo_dir, &["commit", "-m", "add AGENTS.md on main"]);
        run_git(&repo_dir, &["checkout", "-b", "feat/dirty-unmerged"]);
        std::fs::write(
            repo_dir.join("AGENTS.md"),
            "# Dirty Feature\nFEATURE_UNMERGED_LEAK_88\n",
        )
        .unwrap();

        // Initialize real Git Factory Memory repository with project-qualified `repos/alpha/api/`!
        init_temp_git_repo(&mem_root);
        std::fs::create_dir_all(mem_root.join("repos/alpha/api")).unwrap();
        std::fs::create_dir_all(mem_root.join("personas/merge-verifier")).unwrap();
        std::fs::write(
            mem_root.join("repos/alpha/api/notes.md"),
            "# Alpha API Notes\nBase note.\n",
        )
        .unwrap();
        std::fs::write(
            mem_root.join("personas/merge-verifier/rules.md"),
            "# Merge Verifier\nCheck imports.\n",
        )
        .unwrap();
        run_git(&mem_root, &["add", "."]);
        run_git(&mem_root, &["commit", "-m", "seed memory"]);

        // --- Boot Daemon #1 on real file-backed SQLite ---
        let (run_id, aw_pending_id, aw_reverting_id) = {
            let store = FactoryStore::open(&db_path).unwrap();
            let state = AppState::new(
                store,
                Arc::new(LocalTransport::local()),
                Arc::new(FakeMux::new()),
                Arc::new(PiHarnessAdapter::new()),
                work_root.clone(),
                false,
            );
            state.ensure_live_defaults().unwrap();
            let app = build_app(state.clone());

            // P1 #12: POST /api/projects accepts `in_repo_memory_paths` and indexes ONLY `main`!
            let create_resp = app
                .clone()
                .oneshot(
                    Request::post("/api/projects")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "slug": "alpha",
                                "name": "Alpha",
                                "memory_root": mem_root.to_string_lossy(),
                                "trust_project_pi": false,
                                "strict_arch_blocking": false,
                                "repositories": [{
                                    "slug": "api",
                                    "local_path": repo_dir.to_string_lossy(),
                                    "default_branch": "main",
                                    "arch_role": "api",
                                    "in_repo_memory_paths": ["AGENTS.md"]
                                }]
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(create_resp.status(), StatusCode::OK);
            let created: CreateProjectResponse = serde_json::from_slice(
                &axum::body::to_bytes(create_resp.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap();
            let docs_after_create = state.store.lock().unwrap().list_memory_docs().unwrap();
            assert!(
                docs_after_create
                    .iter()
                    .any(|d| d.source_kind == MemorySourceKind::InRepo
                        && d.body.contains("MAIN_ONLY_INVARIANT_77")),
                "default-branch AGENTS.md must be indexed"
            );
            assert!(
                !docs_after_create
                    .iter()
                    .any(|d| d.body.contains("FEATURE_UNMERGED_LEAK_88")),
                "unmerged feature-branch AGENTS.md edits MUST NOT be indexed"
            );

            // Start requirement so we have a real Run & Attempt!
            let start_resp = app
                .clone()
                .oneshot(
                    Request::post("/api/requirements/start")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "project_id": created.project.id,
                                "title": "PR1 E2E Checks",
                                "description": "Test gates, qualified repo promotion, and awareness recovery",
                                "target_repo_ids": [created.repositories[0].id],
                                "workflow_yaml": null
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(start_resp.status(), StatusCode::OK);
            let started: StartRequirementResponse = serde_json::from_slice(
                &axum::body::to_bytes(start_resp.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap();

            // P0 #1: Worker-originated `HumanStageDecision` `.req.json` MUST be rejected by watcher!
            let gates_dir = work_root
                .join("stages")
                .join(&started.attempt_id)
                .join("gates");
            std::fs::create_dir_all(&gates_dir).unwrap();
            let rogue_gate_req = serde_json::json!({
                "id": "gate-rogue-hsd",
                "gate_type": "human_stage_decision",
                "request": {
                    "type": "human_stage_decision",
                    "stage_id": "plan_signoff",
                    "transitions": ["approve", "revise"]
                },
                "created_at_ms": 500
            });
            std::fs::write(
                gates_dir.join("gate-rogue-hsd.req.json"),
                rogue_gate_req.to_string(),
            )
            .unwrap();
            watcher::reconcile_stage_dir(&state, &started.attempt_id, false)
                .await
                .unwrap();
            assert!(
                state
                    .store
                    .lock()
                    .unwrap()
                    .list_gates(false)
                    .unwrap()
                    .is_empty(),
                "worker-originated HumanStageDecision MUST be rejected by watcher"
            );

            // P0 #1: Even if a coordinator-created HumanStageDecision exists in SQLite,
            // POST /api/gates/{id}/resolve MUST NOT write a worker `.res.json` file!
            // P0 #1 + RFC-004 §3.4: Coordinator-created HumanStageDecision:
            // 1. Undeclared transition key -> 400 Bad Request before mutation!
            // 2. Valid transition on a genuine `kind: human` attempt -> 200 OK, atomic consumption,
            //    idempotent retry, and ZERO `.res.json` file written!
            // Verify end-to-end production Workflow v2 (`feature-sdlc-v2`) execution:
            // 1. Starting a v2 Run opens zero-harness `enqueue` HumanStageDecision gate (NO worker .res.json, NO Rex pane!)
            let start_v2_resp = app
                .clone()
                .oneshot(
                    Request::post("/api/requirements/start")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::to_string(&StartRequirementRequest {
                                project_id: created.project.id.clone(),
                                title: "RFC-004 Production V2 Run".into(),
                                description: "Verify zero-harness enqueue -> discover -> discuss -> re_discover restart".into(),
                                target_repo_ids: vec![created.repositories[0].id.clone()],
                                work_kind: None,
                                workflow_yaml: Some(factory_engine::FEATURE_SDLC_V2_YAML.into()),
                                workflow_id: None,
                                harness_id: None,
                                node_id: None,
                                node_group_id: None,
                                parent_run_id: None,
                                workflow_preset: None,
                                workflow_params: None,
                            })
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(start_v2_resp.status(), StatusCode::OK);
            let start_v2_bytes = axum::body::to_bytes(start_v2_resp.into_body(), usize::MAX)
                .await
                .unwrap();
            let started_v2: StartRequirementResponse =
                serde_json::from_slice(&start_v2_bytes).unwrap();
            assert_eq!(
                state
                    .store
                    .lock()
                    .unwrap()
                    .list_runs()
                    .unwrap()
                    .into_iter()
                    .find(|r| r.id == started_v2.run_id)
                    .unwrap()
                    .current_stage,
                "enqueue"
            );

            let hsd_gate = state
                .store
                .lock()
                .unwrap()
                .list_gates(true)
                .unwrap()
                .into_iter()
                .find(|g| {
                    g.run_id == started_v2.run_id && g.gate_type == GateType::HumanStageDecision
                })
                .expect("zero-harness enqueue HumanStageDecision gate must be open");

            // 2. Reject undeclared transition key (400 Bad Request)
            let bad_hsd_resp = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", hsd_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"response":{"transition":"undeclared_key"}}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(bad_hsd_resp.status(), StatusCode::BAD_REQUEST);

            // 3. Resolving `enqueue` with `{"transition":"start"}` atomically transitions AND launches `discover`!
            let ok_hsd_resp = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", hsd_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"start"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(ok_hsd_resp.status(), StatusCode::OK);
            assert!(
                state
                    .store
                    .lock()
                    .unwrap()
                    .list_stage_attempts(Some(&started_v2.run_id))
                    .unwrap()
                    .iter()
                    .any(|a| a.stage_id == "discover"),
                "resolving zero-harness HumanStageDecision MUST atomically dispatch successor `discover`!"
            );

            // Idempotent retry on already-consumed HumanStageDecision returns 200 OK!
            let retry_hsd_resp = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", hsd_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"start"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(retry_hsd_resp.status(), StatusCode::OK);
            assert!(
                !gates_dir.join(format!("{}.res.json", hsd_gate.id)).exists(),
                "HumanStageDecision MUST NEVER write a worker .res.json file"
            );

            // 4. Acceptance Check #3 (Real Daemon Startup Reconciliation):
            //    Persist completed `discuss` attempt with `outcome_transition = "re_discover"`, then
            //    invoke `watcher::run_startup_reconciliation` -> MUST advance to `discover` attempt #2!
            let discuss_att_id = "att-v2-discuss-reconcile";
            let rec_now = chrono::Utc::now().timestamp_millis();
            {
                let s = state.store.lock().unwrap();
                s.upsert_stage_attempt(&StageAttempt {
                    id: discuss_att_id.into(),
                    run_id: started_v2.run_id.clone(),
                    change_id: None,
                    stage_id: "discuss".into(),
                    stage_kind: StageKind::Harness,
                    board_column: SemanticBoardColumn::Discover,
                    stage_label: Some("Architecture Discussion".into()),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    transition_reason: Some("pass".into()),
                    node_id: Some(NodeId::local()),
                    harness_id: None,
                    persona_id: Some("staff-architect".into()),
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::Running,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: rec_now,
                    ended_at_ms: None,
                })
                .unwrap();
                s.ingest_stage_events_with_transition(
                    &started_v2.run_id,
                    discuss_att_id,
                    0,
                    32,
                    &[HarnessEvent::StageCompleted {
                        verdict: StageVerdict::Pass,
                        transition: Some("re_discover".into()),
                        summary: "need deeper scan".into(),
                        ts_ms: rec_now + 1,
                    }],
                    Some(factory_store::EventLifecycleTransition {
                        attempt_status: StageAttemptStatus::Succeeded,
                        verdict: Some(StageVerdict::Pass),
                        outcome_transition: Some("re_discover".into()),
                        intervention_reason: None,
                        ended_at_ms: Some(rec_now + 1),
                        run_status: RunStatus::Running,
                        updated_at_ms: rec_now + 1,
                    }),
                )
                .unwrap();
            }
            crate::watcher::run_startup_reconciliation(&state).await;
            assert!(
                state
                    .store
                    .lock()
                    .unwrap()
                    .list_stage_attempts(Some(&started_v2.run_id))
                    .unwrap()
                    .iter()
                    .any(|a| a.stage_id == "discover" && a.attempt_no == 2),
                "real daemon startup reconciliation MUST resume durable `re_discover` into `discover` attempt #2!"
            );

            // Verify GET /api/workflows serves all 10 built-in Workflow v2 playbooks & 8 built-in personas!
            let wf_resp = app
                .clone()
                .oneshot(Request::get("/api/workflows").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(wf_resp.status(), StatusCode::OK);
            let wf_body: WorkflowCatalogResponse = serde_json::from_slice(
                &axum::body::to_bytes(wf_resp.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(wf_body.workflows.len(), 10);
            assert!(wf_body.workflows.iter().all(|w| {
                w.summary.as_deref().is_some_and(|s| !s.is_empty())
                    && w.description.as_deref().is_some_and(|s| !s.is_empty())
                    && w.best_use.as_deref().is_some_and(|s| !s.is_empty())
            }));
            let personas = state.store.lock().unwrap().list_personas().unwrap();
            assert!(personas.iter().any(|p| p.id == "merge-verifier"));
            assert!(personas.iter().any(|p| p.id == "docs-curator"));

            // P1 #10: Project-qualified `repos/alpha/api/notes.md` promotion via HTTP route succeeds
            // AND updates the EXACT same scanned MemoryDoc.id without creating duplicates!
            let prop_qual = MemoryProposal {
                id: "mp-qual-alpha-api".into(),
                run_id: started.run_id.clone(),
                target_layer: MemoryLayer::Repository,
                scope_id: created.repositories[0].id.clone(),
                target_path: "repos/alpha/api/notes.md".into(),
                rationale: "Qualified repo path".into(),
                diff_markdown: "+QUALIFIED_REPO_RULE_42".into(),
                status: MemoryProposalStatus::Pending,
                created_at_ms: 520,
            };
            state
                .store
                .lock()
                .unwrap()
                .upsert_memory_proposal(&prop_qual)
                .unwrap();
            let acc_qual = app
                .clone()
                .oneshot(
                    Request::post("/api/memory/proposals/mp-qual-alpha-api/accept")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                acc_qual.status(),
                StatusCode::OK,
                "project-qualified repos/alpha/api/notes.md promotion MUST succeed"
            );
            let matching_notes: Vec<_> = state
                .store
                .lock()
                .unwrap()
                .list_memory_docs()
                .unwrap()
                .into_iter()
                .filter(|d| d.rel_path == "repos/alpha/api/notes.md")
                .collect();
            assert_eq!(
                matching_notes.len(),
                1,
                "qualified promotion MUST update scanned doc in place without duplicates"
            );
            assert!(matching_notes[0].body.contains("QUALIFIED_REPO_RULE_42"));

            // P1 #4 (Acceptance Check #7 with REAL Git + REAL file-backed SQLite drop & reopen!):
            // Window A: Persist `PendingWrite`, execute Git commit (`Factory-Op`), then CRASH before SQLite `indexed`!
            let prop_crash_promote = MemoryProposal {
                id: "mp-aw-crash-1".into(),
                run_id: started.run_id.clone(),
                target_layer: MemoryLayer::Persona,
                scope_id: "merge-verifier".into(),
                target_path: "personas/merge-verifier/rules.md".into(),
                rationale: "Crash window A".into(),
                diff_markdown: "+CRASH_WINDOW_A_TOKEN".into(),
                status: MemoryProposalStatus::Pending,
                created_at_ms: 530,
            };
            state
                .store
                .lock()
                .unwrap()
                .upsert_memory_proposal(&prop_crash_promote)
                .unwrap();
            let mem_repo = factory_memory::MemoryRepository::open(&mem_root).unwrap();
            let prep_a = factory_memory::prepare_awareness_promotion(
                &mem_repo,
                &prop_crash_promote,
                "merge-verifier",
                "merge-verifier",
                "op-crash-a",
                MemoryGovernancePolicy::AutoWithAwareness,
            )
            .unwrap();
            let aw_pending = MemoryAwarenessEvent {
                id: "aw-crash-a".into(),
                operation_id: "op-crash-a".into(),
                revert_operation_id: None,
                proposal_id: prop_crash_promote.id.clone(),
                run_id: started.run_id.clone(),
                change_id: None,
                persona_id: Some("merge-verifier".into()),
                target_layer: MemoryLayer::Persona,
                scope_id: "merge-verifier".into(),
                rel_path: "personas/merge-verifier/rules.md".into(),
                before_file_sha256: prep_a.before_file_sha256.clone(),
                after_file_sha256: None,
                revert_expected_file_sha256: None,
                promoted_block_sha256: prep_a.promoted_block_sha256.clone(),
                edited_block_sha256: None,
                commit_sha: None,
                revert_commit_sha: None,
                diff_markdown: prop_crash_promote.diff_markdown.clone(),
                status: MemoryAwarenessStatus::PendingWrite,
                created_at_ms: 531,
                acknowledged_at_ms: None,
                reverted_at_ms: None,
            };
            state
                .store
                .lock()
                .unwrap()
                .upsert_memory_awareness_event(&aw_pending)
                .unwrap();
            // Commit to Git (`Factory-Op: op-crash-a`), then drop Daemon #1 BEFORE SQLite finalize!
            let _ = factory_memory::execute_awareness_write_and_commit(&mem_repo, &prep_a).unwrap();

            // Window B: Apply a second awareness promotion cleanly, prepare Revert (`Reverting`),
            // execute the Git revert commit (`Factory-Revert-Op`), then CRASH before SQLite `reverted`!
            let prop_crash_revert = MemoryProposal {
                id: "mp-aw-crash-2".into(),
                run_id: started.run_id.clone(),
                target_layer: MemoryLayer::Persona,
                scope_id: "merge-verifier".into(),
                target_path: "personas/merge-verifier/rules.md".into(),
                rationale: "Crash window B".into(),
                diff_markdown: "+CRASH_WINDOW_B_REVERT_ME".into(),
                status: MemoryProposalStatus::Pending,
                created_at_ms: 535,
            };
            state
                .store
                .lock()
                .unwrap()
                .upsert_memory_proposal(&prop_crash_revert)
                .unwrap();
            let aw_b = state
                .apply_awareness_promotion_durable(
                    &prop_crash_revert,
                    Some("merge-verifier".into()),
                    None,
                    MemoryGovernancePolicy::AutoWithAwareness,
                )
                .await
                .unwrap();
            assert_eq!(aw_b.status, MemoryAwarenessStatus::Indexed);
            let prep_rev_b = factory_memory::prepare_awareness_revert(
                &mem_repo,
                &aw_b,
                "merge-verifier",
                "revop-crash-b",
            )
            .unwrap()
            .unwrap();
            state
                .store
                .lock()
                .unwrap()
                .mark_awareness_reverting(
                    &aw_b.id,
                    &prep_rev_b.revert_operation_id,
                    &prep_rev_b.revert_expected_file_sha256,
                )
                .unwrap();
            let mut aw_b_rev = aw_b.clone();
            aw_b_rev.status = MemoryAwarenessStatus::Reverting;
            aw_b_rev.revert_operation_id = Some(prep_rev_b.revert_operation_id);
            aw_b_rev.revert_expected_file_sha256 = Some(prep_rev_b.revert_expected_file_sha256);
            let _ = factory_memory::execute_or_recover_awareness_revert(
                &mem_repo,
                &aw_b_rev,
                "merge-verifier",
                "merge-verifier",
            )
            .unwrap();

            (started.run_id, aw_pending.id, aw_b.id)
            // Daemon #1 crashes/drops here!
        };

        let commits_before_restart = String::from_utf8(
            std::process::Command::new("git")
                .args(["rev-list", "--count", "HEAD"])
                .current_dir(&mem_root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .parse::<usize>()
        .unwrap();

        // --- Boot Daemon #2 on reopened file-backed SQLite & run startup reconciliation! ---
        let store2 = FactoryStore::open(&db_path).unwrap();
        let state2 = AppState::new(
            store2,
            Arc::new(LocalTransport::local()),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
        );
        watcher::run_startup_reconciliation(&state2).await;

        let commits_after_restart = String::from_utf8(
            std::process::Command::new("git")
                .args(["rev-list", "--count", "HEAD"])
                .current_dir(&mem_root)
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .parse::<usize>()
        .unwrap();
        assert_eq!(
            commits_before_restart, commits_after_restart,
            "startup awareness recovery MUST NOT create duplicate Git commits"
        );

        let recovered_events = state2
            .store
            .lock()
            .unwrap()
            .list_memory_awareness_events()
            .unwrap();
        assert_eq!(recovered_events.len(), 2);
        let ev_a = recovered_events
            .iter()
            .find(|e| e.id == aw_pending_id)
            .unwrap();
        assert_eq!(ev_a.status, MemoryAwarenessStatus::Indexed);
        assert!(ev_a.commit_sha.is_some());
        let ev_b = recovered_events
            .iter()
            .find(|e| e.id == aw_reverting_id)
            .unwrap();
        assert_eq!(ev_b.status, MemoryAwarenessStatus::Reverted);
        assert!(ev_b.revert_commit_sha.is_some());

        // FTS5 reflects A applied and B reverted!
        let fts_a = state2
            .store
            .lock()
            .unwrap()
            .search_memory("\"CRASH_WINDOW_A_TOKEN\"", 5)
            .unwrap();
        assert_eq!(fts_a.len(), 1);
        let fts_b = state2
            .store
            .lock()
            .unwrap()
            .search_memory("\"CRASH_WINDOW_B_REVERT_ME\"", 5)
            .unwrap();
        assert!(fts_b.is_empty());

        // P1 #4 & P2: 100% deterministic lock-contended concurrent Revert (zero sleeps!) —
        // pin both futures and poll each directly to `Poll::Pending` while holding `held_guard`
        // so BOTH callers have provably read `Indexed` and queued on `_target_guard`, then release!
        let canon_mem = std::fs::canonicalize(&mem_root).unwrap();
        let target_key = state::canonical_memory_target_key(
            &canon_mem,
            MemoryLayer::Persona,
            "merge-verifier",
            "personas/merge-verifier/rules.md",
        );
        let held_lock = state2.memory_target_lock(&target_key).unwrap();
        let held_guard = held_lock.lock().await;
        let mut fut1 = Box::pin(state2.revert_awareness_event_durable(&aw_pending_id));
        let mut fut2 = Box::pin(state2.revert_awareness_event_durable(&aw_pending_id));
        {
            let waker = std::task::Waker::noop();
            let mut cx = std::task::Context::from_waker(waker);
            assert!(
                std::future::Future::poll(fut1.as_mut(), &mut cx).is_pending(),
                "fut1 must read Indexed and park on target_lock"
            );
            assert!(
                std::future::Future::poll(fut2.as_mut(), &mut cx).is_pending(),
                "fut2 must read Indexed and park on target_lock"
            );
        }
        drop(held_guard);
        let (conc_rev1, conc_rev2) = tokio::join!(fut1, fut2);
        assert_eq!(conc_rev1.unwrap().status, MemoryAwarenessStatus::Reverted);
        assert_eq!(conc_rev2.unwrap().status, MemoryAwarenessStatus::Reverted);
        let final_a = state2
            .store
            .lock()
            .unwrap()
            .list_memory_awareness_events()
            .unwrap()
            .into_iter()
            .find(|e| e.id == aw_pending_id)
            .unwrap();
        assert_eq!(final_a.status, MemoryAwarenessStatus::Reverted);

        // P1 #4: Unrecoverable `PendingWrite` (targeting hard-floored Global layer) transitions durably
        // to `MemoryAwarenessStatus::Failed` on startup recovery instead of stranding in `PendingWrite`!
        let prop_unrec = MemoryProposal {
            id: "mp-unrecoverable-global".into(),
            run_id: run_id.clone(),
            target_layer: MemoryLayer::Global,
            scope_id: "global".into(),
            target_path: "global/forbidden.md".into(),
            rationale: "unrecoverable".into(),
            diff_markdown: "+blocked".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 600,
        };
        {
            let store = state2.store.lock().unwrap();
            store.upsert_memory_proposal(&prop_unrec).unwrap();
            store
                .upsert_memory_awareness_event(&MemoryAwarenessEvent {
                    id: "aw-unrec".into(),
                    operation_id: "op-unrec".into(),
                    revert_operation_id: None,
                    proposal_id: prop_unrec.id.clone(),
                    run_id: run_id.clone(),
                    change_id: None,
                    persona_id: None,
                    target_layer: MemoryLayer::Global,
                    scope_id: "global".into(),
                    rel_path: "global/forbidden.md".into(),
                    before_file_sha256: None,
                    after_file_sha256: None,
                    revert_expected_file_sha256: None,
                    promoted_block_sha256: "a".repeat(64),
                    edited_block_sha256: None,
                    commit_sha: None,
                    revert_commit_sha: None,
                    diff_markdown: "+blocked".into(),
                    status: MemoryAwarenessStatus::PendingWrite,
                    created_at_ms: 601,
                    acknowledged_at_ms: None,
                    reverted_at_ms: None,
                })
                .unwrap();
        }
        let _ = state2.reconcile_pending_awareness_events().await.unwrap();
        let unrec_after = state2
            .store
            .lock()
            .unwrap()
            .list_memory_awareness_events()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "aw-unrec")
            .unwrap();
        assert_eq!(
            unrec_after.status,
            MemoryAwarenessStatus::Failed,
            "permanently unrecoverable PendingWrite MUST transition to Failed"
        );

        // P1 #10: Cross-project foreign ownership MUST be rejected on BOTH HTTP accept and durable awareness!
        let app2 = build_app(state2.clone());
        let create_beta = app2
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "beta",
                            "name": "Beta",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "beta-svc",
                                "local_path": repo_dir.to_string_lossy(),
                                "default_branch": "main",
                                "arch_role": "api"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_beta.status(), StatusCode::OK);
        let beta: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(create_beta.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let foreign_repo_prop = MemoryProposal {
            id: "mp-foreign-repo".into(),
            run_id: run_id.clone(), // originates in Project Alpha!
            target_layer: MemoryLayer::Repository,
            scope_id: beta.repositories[0].id.clone(), // Beta's repo ID!
            target_path: "repos/beta/beta-svc/notes.md".into(),
            rationale: "cross-project attempt".into(),
            diff_markdown: "+stolen".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 610,
        };
        let foreign_proj_prop = MemoryProposal {
            id: "mp-foreign-proj".into(),
            run_id: run_id.clone(), // originates in Project Alpha!
            target_layer: MemoryLayer::Project,
            scope_id: beta.project.id.clone(), // Beta's project ID!
            target_path: "projects/beta/adr.md".into(),
            rationale: "cross-project attempt".into(),
            diff_markdown: "+stolen".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 611,
        };
        {
            let store = state2.store.lock().unwrap();
            store.upsert_memory_proposal(&foreign_repo_prop).unwrap();
            store.upsert_memory_proposal(&foreign_proj_prop).unwrap();
        }
        let rej_repo = app2
            .clone()
            .oneshot(
                Request::post("/api/memory/proposals/mp-foreign-repo/accept")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rej_repo.status(), StatusCode::BAD_REQUEST);
        let rej_proj = app2
            .clone()
            .oneshot(
                Request::post("/api/memory/proposals/mp-foreign-proj/accept")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rej_proj.status(), StatusCode::BAD_REQUEST);
        assert!(
            state2
                .apply_awareness_promotion_durable(
                    &foreign_repo_prop,
                    None,
                    None,
                    MemoryGovernancePolicy::AutoWithAwareness
                )
                .await
                .is_err(),
            "durable awareness promotion MUST also reject foreign-project repo IDs"
        );
        assert!(
            state2
                .apply_awareness_promotion_durable(
                    &foreign_proj_prop,
                    None,
                    None,
                    MemoryGovernancePolicy::AutoWithAwareness
                )
                .await
                .is_err(),
            "durable awareness promotion MUST also reject foreign-project project IDs"
        );

        // P1 #1 (Legacy repo slug colliding with a project slug on the same memory root):
        // Register repo slug `beta` inside project `alpha` (while project `beta` exists on the SAME mem_root!).
        // A proposal from `alpha` targeting legacy `repos/beta/beta-svc/notes.md` MUST be rejected
        // on BOTH HTTP accept AND durable awareness promotion!
        let alpha_proj_id = state2
            .store
            .lock()
            .unwrap()
            .list_projects()
            .unwrap()
            .into_iter()
            .find(|p| p.slug == "alpha")
            .unwrap()
            .id;
        state2
            .store
            .lock()
            .unwrap()
            .upsert_repository(&Repository {
                id: "repo-alpha-named-beta".into(),
                project_id: alpha_proj_id,
                slug: "beta".into(),
                git_url: None,
                rel_path: None,
                local_path: repo_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "collision".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            })
            .unwrap();
        let colliding_legacy_prop = MemoryProposal {
            id: "mp-collide-proj-ns".into(),
            run_id: run_id.clone(), // Project `alpha`
            target_layer: MemoryLayer::Repository,
            scope_id: "repo-alpha-named-beta".into(), // alpha's own repo named `beta`!
            target_path: "repos/beta/beta-svc/notes.md".into(), // collides with project `beta`'s qualified namespace!
            rationale: "legacy collision check".into(),
            diff_markdown: "+should be rejected".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 615,
        };
        state2
            .store
            .lock()
            .unwrap()
            .upsert_memory_proposal(&colliding_legacy_prop)
            .unwrap();
        let rej_collide = app2
            .oneshot(
                Request::post("/api/memory/proposals/mp-collide-proj-ns/accept")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            rej_collide.status(),
            StatusCode::CONFLICT,
            "legacy repo path colliding with another project slug MUST be rejected"
        );
        assert!(
            state2
                .apply_awareness_promotion_durable(
                    &colliding_legacy_prop,
                    None,
                    None,
                    MemoryGovernancePolicy::AutoWithAwareness
                )
                .await
                .is_err(),
            "durable awareness promotion MUST reject legacy repo path colliding with project namespace"
        );

        // Regression: Single-repo project where `project.slug == repo.slug` (e.g. `aifactory-todoapp`)
        // accepting a legacy `repos/<slug>/conventions.md` proposal MUST cleanly auto-canonicalize to
        // `repos/<slug>/<slug>/conventions.md` so both Accept and strict memory scan succeed!
        let solo_proj_id = "proj-solo-todo".to_string();
        let solo_repo_id = "repo-solo-todo".to_string();
        let solo_run_id = "run-solo-todo".to_string();
        {
            let store = state2.store.lock().unwrap();
            let template_req = store.list_requirements().unwrap()[0].clone();
            let template_run = store.list_runs().unwrap()[0].clone();
            store
                .upsert_project(&Project {
                    id: solo_proj_id.clone(),
                    slug: "aifactory-todoapp".into(),
                    name: "Todo App".into(),
                    workflow_id: "feature-sdlc-v2".into(),
                    memory_root: mem_root.to_string_lossy().into_owned(),
                    trust_project_pi: false,
                    trust_project_workflows: false,
                    strict_arch_blocking: false,
                    pr_auto_reply: true,
                    default_harness_id: None,
                    pr_plugin_id: None,
                    created_at_ms: 700,
                    memory_templates: Vec::new(),
                    tracker_link: None,
                    workflow_param_defaults: Default::default(),
                })
                .unwrap();
            store
                .upsert_repository(&Repository {
                    id: solo_repo_id.clone(),
                    project_id: solo_proj_id.clone(),
                    slug: "aifactory-todoapp".into(),
                    git_url: None,
                    rel_path: None,
                    local_path: repo_dir.to_string_lossy().into_owned(),
                    default_branch: "main".into(),
                    arch_role: "app".into(),
                    in_repo_memory_paths: vec![],
                    approval_policy: Default::default(),
                    delivery_mode: Default::default(),
                    pr_plugin_id: None,
                })
                .unwrap();
            store
                .upsert_requirement(&Requirement {
                    ephemeral: false,
                    id: "req-solo-todo".into(),
                    project_id: solo_proj_id.clone(),
                    slug: "req-solo-todo".into(),
                    title: "Solo todo".into(),
                    description: "Solo todo".into(),
                    target_repo_ids: vec![solo_repo_id.clone()],
                    ..template_req
                })
                .unwrap();
            store
                .upsert_run(&Run {
                    ephemeral: false,
                    id: solo_run_id.clone(),
                    requirement_id: "req-solo-todo".into(),
                    workspace: RequirementWorkspace::new(
                        tmp.to_string_lossy(),
                        vec![RepoWorktree {
                            repo_id: solo_repo_id.clone(),
                            slug: "aifactory-todoapp".into(),
                            path: repo_dir.to_string_lossy().into_owned(),
                            branch: "main".into(),
                            base_ref: "main".into(),
                        }],
                    )
                    .unwrap(),
                    ..template_run
                })
                .unwrap();
            store
                .upsert_memory_proposal(&MemoryProposal {
                    id: "mp-solo-legacy-path".into(),
                    run_id: solo_run_id.clone(),
                    target_layer: MemoryLayer::Repository,
                    scope_id: "aifactory-todoapp".into(),
                    target_path: "repos/aifactory-todoapp/conventions.md".into(),
                    rationale: "single-repo legacy path should auto-qualify".into(),
                    diff_markdown: "## Conventions\n- Use strict types.".into(),
                    status: MemoryProposalStatus::Pending,
                    created_at_ms: 703,
                })
                .unwrap();
        }
        let app_solo = build_app(state2.clone());
        let accept_solo = app_solo
            .oneshot(
                Request::post("/api/memory/proposals/mp-solo-legacy-path/accept")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            accept_solo.status(),
            StatusCode::OK,
            "accepting legacy repos/<slug>/conventions.md on single-repo project MUST auto-qualify and succeed!"
        );
        let accept_body = axum::body::to_bytes(accept_solo.into_body(), usize::MAX)
            .await
            .unwrap();
        let accepted_resp: MemoryProposalDecisionResponse =
            serde_json::from_slice(&accept_body).unwrap();
        let doc = accepted_resp.updated_doc.expect("updated_doc");
        assert_eq!(
            doc.rel_path,
            "repos/aifactory-todoapp/aifactory-todoapp/conventions.md"
        );
        assert!(
            mem_root
                .join("repos/aifactory-todoapp/aifactory-todoapp/conventions.md")
                .is_file()
        );
        assert!(
            !mem_root
                .join("repos/aifactory-todoapp/conventions.md")
                .exists(),
            "must NOT write an ambiguous direct file under repos/<project_slug>/"
        );
        // Strict memory root scan MUST succeed cleanly on the updated directory!
        let (projs_after, repos_after) = {
            let s = state2.store.lock().unwrap();
            (s.list_projects().unwrap(), s.list_repositories().unwrap())
        };
        let hints = AppState::collect_owner_hints_for_root(&projs_after, &repos_after, &mem_root);
        factory_memory::MemoryRepository::open(&mem_root)
            .unwrap()
            .scan_all_with_owners(&hints)
            .expect("strict memory scan must succeed after single-repo auto-qualified promotion");

        // P1 Regression: A legacy `PendingWrite` awareness event carrying `repos/<slug>/...` on a
        // same-slug single-repo project MUST recover cleanly, persist its canonicalized `rel_path`
        // atomically at finalization, AND revert cleanly via `revert_awareness_event`!
        let legacy_aw_prop = MemoryProposal {
            id: "mp-solo-legacy-aw".into(),
            run_id: solo_run_id.clone(),
            target_layer: MemoryLayer::Repository,
            scope_id: "aifactory-todoapp".into(),
            target_path: "repos/aifactory-todoapp/notes.md".into(),
            rationale: "legacy awareness recovery + revert test".into(),
            diff_markdown: "## Recovery\n- Verified legacy PendingWrite recovery.".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 705,
        };
        let real_mem_repo = factory_memory::MemoryRepository::open(&mem_root).unwrap();
        let mut canon_for_prep = legacy_aw_prop.clone();
        canon_for_prep.target_path = "repos/aifactory-todoapp/aifactory-todoapp/notes.md".into();
        let prepped_for_hash = factory_memory::prepare_awareness_promotion(
            &real_mem_repo,
            &canon_for_prep,
            "aifactory-todoapp/aifactory-todoapp",
            &solo_repo_id,
            "op-solo-legacy-pending",
            MemoryGovernancePolicy::AutoWithAwareness,
        )
        .unwrap();
        let legacy_aw_ev = MemoryAwarenessEvent {
            id: "aw-solo-legacy-pending".into(),
            operation_id: "op-solo-legacy-pending".into(),
            revert_operation_id: None,
            proposal_id: legacy_aw_prop.id.clone(),
            run_id: solo_run_id.clone(),
            change_id: None,
            persona_id: None,
            target_layer: MemoryLayer::Repository,
            scope_id: solo_repo_id.clone(),
            rel_path: "repos/aifactory-todoapp/notes.md".into(),
            before_file_sha256: prepped_for_hash.before_file_sha256.clone(),
            after_file_sha256: None,
            revert_expected_file_sha256: None,
            promoted_block_sha256: prepped_for_hash.promoted_block_sha256.clone(),
            edited_block_sha256: None,
            commit_sha: None,
            revert_commit_sha: None,
            diff_markdown: legacy_aw_prop.diff_markdown.clone(),
            status: MemoryAwarenessStatus::PendingWrite,
            created_at_ms: 706,
            acknowledged_at_ms: None,
            reverted_at_ms: None,
        };
        {
            let s = state2.store.lock().unwrap();
            s.upsert_memory_proposal(&legacy_aw_prop).unwrap();
            s.upsert_memory_awareness_event(&legacy_aw_ev).unwrap();
        }
        state2.reconcile_pending_awareness_events().await.unwrap();
        let recovered_ev = state2
            .store
            .lock()
            .unwrap()
            .list_memory_awareness_events()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "aw-solo-legacy-pending")
            .expect("recovered awareness event");
        assert_eq!(recovered_ev.status, MemoryAwarenessStatus::Indexed);
        assert_eq!(
            recovered_ev.rel_path, "repos/aifactory-todoapp/aifactory-todoapp/notes.md",
            "recovery finalization MUST persist the canonicalized rel_path"
        );
        let reverted_ev = state2
            .revert_awareness_event_durable("aw-solo-legacy-pending")
            .await
            .expect("reconciled legacy awareness event MUST revert cleanly");
        assert_eq!(reverted_ev.status, MemoryAwarenessStatus::Reverted);

        // Manual Factory Memory Note CRUD (`POST /api/memory/docs` + `DELETE /api/memory/docs/{id}`):
        // 1. Create a Project Memory note via shorthand filename (`invariants.md`) -> auto-qualified & FTS5 searchable!
        let create_note_resp = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: None,
                            layer: MemoryLayer::Project,
                            scope_id: "aifactory-todoapp".into(),
                            rel_path: "invariants.md".into(),
                            content: "# Todoapp API & Testability Invariants\n\n- Every API response MUST include X-Todo-Protocol: v2.\n".into(),
                            project_id: None,
                            overwrite: false,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_note_resp.status(), StatusCode::OK);
        let created_note: MemoryDocActionResponse = serde_json::from_slice(
            &axum::body::to_bytes(create_note_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            created_note.doc.rel_path,
            "projects/aifactory-todoapp/invariants.md"
        );
        assert_eq!(created_note.doc.scope_id, solo_proj_id);
        assert!(
            mem_root
                .join("projects/aifactory-todoapp/invariants.md")
                .is_file()
        );

        // 2. Duplicate create with `overwrite: false` returns 409 Conflict!
        let dup_note_resp = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: None,
                            layer: MemoryLayer::Project,
                            scope_id: solo_proj_id.clone(),
                            rel_path: "invariants.md".into(),
                            content: "# Duplicate".into(),
                            project_id: None,
                            overwrite: false,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dup_note_resp.status(), StatusCode::CONFLICT);

        // 3. Edit by `doc_id` with `overwrite: true` updates disk + FTS5 immediately (searchable via /api/memory/search)!
        let edit_note_resp = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: Some(created_note.doc.id.clone()),
                            layer: MemoryLayer::Project,
                            scope_id: solo_proj_id.clone(),
                            rel_path: "projects/aifactory-todoapp/invariants.md".into(),
                            content:
                                "# Todoapp Invariants\n\n- CanaryToken9911 MUST appear in header.\n"
                                    .into(),
                            project_id: None,
                            overwrite: true,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(edit_note_resp.status(), StatusCode::OK);
        let search_resp = build_app(state2.clone())
            .oneshot(
                Request::get("/api/memory/search?q=CanaryToken9911")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(search_resp.status(), StatusCode::OK);
        let search_res: MemorySearchResponse = serde_json::from_slice(
            &axum::body::to_bytes(search_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(
            search_res
                .results
                .iter()
                .any(|d| d.id == created_note.doc.id),
            "edited manual memory note must be immediately searchable in FTS5"
        );

        // 4. Rejects path traversal, cross-layer prefix, hidden/scanner-reserved names, NUL bytes & >256 KiB!
        for (bad_rel, bad_body) in [
            ("../evil.md", "# Bad"),
            ("global/wrong-layer.md", "# Wrong layer prefix"),
            (".draft.tmp.md", "# Scanner-ignored temp file"),
            (".hidden/note.md", "# Hidden dir"),
            ("nul.md", "# Has \0 nul"),
        ] {
            let bad_resp = build_app(state2.clone())
                .oneshot(
                    Request::post("/api/memory/docs")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&UpsertMemoryDocRequest {
                                doc_id: None,
                                layer: MemoryLayer::Project,
                                scope_id: solo_proj_id.clone(),
                                rel_path: bad_rel.into(),
                                content: bad_body.into(),
                                project_id: None,
                                overwrite: true,
                            })
                            .unwrap(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                bad_resp.status(),
                StatusCode::BAD_REQUEST,
                "expected 400 BadRequest for `{bad_rel}`"
            );
        }

        // 4b. P1 256 KiB size boundary (exact 256 KiB with trailing `\n` OK; 256 KiB without `\n` -> 256 KiB+1 rejected!)
        let exact_256k_with_nl = format!("{}\n", "a".repeat(256 * 1024 - 1));
        assert_eq!(exact_256k_with_nl.len(), 256 * 1024);
        let ok_256k = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: None,
                            layer: MemoryLayer::Project,
                            scope_id: solo_proj_id.clone(),
                            rel_path: "boundary-256k.md".into(),
                            content: exact_256k_with_nl,
                            project_id: None,
                            overwrite: false,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_256k.status(), StatusCode::OK);
        let boundary_doc: MemoryDocActionResponse = serde_json::from_slice(
            &axum::body::to_bytes(ok_256k.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let over_by_nl = "a".repeat(256 * 1024); // becomes 256 KiB + 1 after newline normalization!
        let fail_256k_nl = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: None,
                            layer: MemoryLayer::Project,
                            scope_id: solo_proj_id.clone(),
                            rel_path: "over-nl.md".into(),
                            content: over_by_nl,
                            project_id: None,
                            overwrite: false,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(fail_256k_nl.status(), StatusCode::BAD_REQUEST);
        let _ = build_app(state2.clone())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/memory/docs/{}", boundary_doc.doc.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        // 5. Strict `scan_all_with_owners` produces the EXACT same canonical `MemoryDoc.id`!
        let scanned_after_manual = factory_memory::MemoryRepository::open(&mem_root)
            .unwrap()
            .scan_all_with_owners(&hints)
            .unwrap();
        assert!(
            scanned_after_manual
                .iter()
                .any(|d| d.id == created_note.doc.id && d.rel_path == created_note.doc.rel_path),
            "manual doc ID must match strict disk scan 1-for-1"
        );

        // 5b. P0 #1 & #2 Multi-Root Safety: two roots (`default` + `custom`) BOTH containing `global/shared-notes.md`!
        let custom_mem_root = tmp.join("custom-mem-root");
        std::fs::create_dir_all(&custom_mem_root).unwrap();
        {
            let s = state2.store.lock().unwrap();
            s.upsert_project(&Project {
                id: "proj-custom-root".into(),
                slug: "custom-root-proj".into(),
                name: "Custom Root Proj".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: custom_mem_root.to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 720,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            })
            .unwrap();
        }
        let default_global_resp = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: None,
                            layer: MemoryLayer::Global,
                            scope_id: "global".into(),
                            rel_path: "shared-notes.md".into(),
                            content: "# Default Root Content\n".into(),
                            project_id: None,
                            overwrite: true,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(default_global_resp.status(), StatusCode::OK);
        let default_global: MemoryDocActionResponse = serde_json::from_slice(
            &axum::body::to_bytes(default_global_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let custom_global_resp = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: None,
                            layer: MemoryLayer::Global,
                            scope_id: "global".into(),
                            rel_path: "shared-notes.md".into(),
                            content: "# Custom Root Original\n".into(),
                            project_id: Some("proj-custom-root".into()),
                            overwrite: false,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(custom_global_resp.status(), StatusCode::OK);
        let custom_global: MemoryDocActionResponse = serde_json::from_slice(
            &axum::body::to_bytes(custom_global_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_ne!(default_global.doc.id, custom_global.doc.id);

        // Edit `custom_global.doc.id` WITHOUT passing `project_id` -> MUST edit ONLY `custom_mem_root`!
        let edit_custom_resp = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: Some(custom_global.doc.id.clone()),
                            layer: MemoryLayer::Global,
                            scope_id: "global".into(),
                            rel_path: "global/shared-notes.md".into(),
                            content: "# Custom Root Edited\n".into(),
                            project_id: None,
                            overwrite: true,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(edit_custom_resp.status(), StatusCode::OK);
        assert!(
            std::fs::read_to_string(custom_mem_root.join("global/shared-notes.md"))
                .unwrap()
                .contains("Custom Root Edited")
        );
        let default_global_disk = state2.work_root.join("memory/global/shared-notes.md");
        assert!(
            std::fs::read_to_string(&default_global_disk)
                .unwrap()
                .contains("Default Root Content"),
            "P0 #2: editing custom-root doc MUST NEVER overwrite default-root doc!"
        );

        // Make `custom_mem_root` unavailable -> DELETE custom doc ID MUST fail closed with 409 Conflict!
        let moved_custom = tmp.join("custom-mem-root-unavailable");
        std::fs::rename(&custom_mem_root, &moved_custom).unwrap();
        let del_missing_root = build_app(state2.clone())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/memory/docs/{}", custom_global.doc.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            del_missing_root.status(),
            StatusCode::CONFLICT,
            "P0 #1: DELETE when original canonical root is unavailable MUST fail closed with 409!"
        );
        assert!(
            default_global_disk.is_file(),
            "P0 #1: default-root file MUST NEVER be deleted when custom root is unavailable!"
        );
        assert!(
            state2
                .store
                .lock()
                .unwrap()
                .list_memory_docs()
                .unwrap()
                .iter()
                .any(|d| d.id == custom_global.doc.id),
            "P0 #1: SQLite row MUST remain intact when DELETE fails closed"
        );

        // 5c. P1 #2 Legacy repository doc (`repos/legacy-svc/conventions.md`) edited via `doc_id` succeeds in place!
        let legacy_repo_id = "repo-legacy-edit".to_string();
        {
            let s = state2.store.lock().unwrap();
            s.upsert_repository(&Repository {
                id: legacy_repo_id.clone(),
                project_id: solo_proj_id.clone(),
                slug: "legacy-svc".into(),
                git_url: None,
                rel_path: None,
                local_path: repo_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "service".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            })
            .unwrap();
        }
        let legacy_disk_path = mem_root.join("repos/legacy-svc/conventions.md");
        std::fs::create_dir_all(legacy_disk_path.parent().unwrap()).unwrap();
        std::fs::write(&legacy_disk_path, "# Legacy Original\n").unwrap();
        let mem_repo_open = factory_memory::MemoryRepository::open(&mem_root).unwrap();
        let legacy_doc_id = crate::state::canonical_memory_doc_id(
            mem_repo_open.root(),
            &legacy_repo_id,
            MemoryLayer::Repository,
            "repos/legacy-svc/conventions.md",
        );
        state2
            .store
            .lock()
            .unwrap()
            .upsert_memory_doc(&MemoryDoc {
                id: legacy_doc_id.clone(),
                layer: MemoryLayer::Repository,
                source_kind: MemorySourceKind::FactoryRepo,
                scope_id: legacy_repo_id.clone(),
                rel_path: "repos/legacy-svc/conventions.md".into(),
                title: "Legacy Original".into(),
                body: "# Legacy Original\n".into(),
                content_sha256: "orig".into(),
                updated_at_ms: 725,
            })
            .unwrap();
        let edit_legacy_resp = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: Some(legacy_doc_id.clone()),
                            layer: MemoryLayer::Repository,
                            scope_id: legacy_repo_id.clone(),
                            rel_path: "repos/legacy-svc/conventions.md".into(),
                            content: "# Legacy Updated In Place\n".into(),
                            project_id: None,
                            overwrite: true,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(edit_legacy_resp.status(), StatusCode::OK);
        assert!(
            std::fs::read_to_string(&legacy_disk_path)
                .unwrap()
                .contains("Legacy Updated In Place")
        );

        // 5d. P1 Blank `doc_id` (`Some("   ")`) fails closed with 400 BadRequest (never falls through to default root!)
        let blank_doc_id_resp = build_app(state2.clone())
            .oneshot(
                Request::post("/api/memory/docs")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&UpsertMemoryDocRequest {
                            doc_id: Some("   ".into()),
                            layer: MemoryLayer::Global,
                            scope_id: "global".into(),
                            rel_path: "global/shared-notes.md".into(),
                            content: "# Should be rejected\n".into(),
                            project_id: None,
                            overwrite: true,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(blank_doc_id_resp.status(), StatusCode::BAD_REQUEST);

        // 6. DELETE /api/memory/docs/{id} removes both the file on disk and the SQLite/FTS5 row!
        let del_resp = build_app(state2.clone())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/memory/docs/{}", created_note.doc.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::OK);
        assert!(
            !mem_root
                .join("projects/aifactory-todoapp/invariants.md")
                .exists()
        );
        assert!(
            !state2
                .store
                .lock()
                .unwrap()
                .list_memory_docs()
                .unwrap()
                .iter()
                .any(|d| d.id == created_note.doc.id)
        );

        // 7. Refuses deleting read-only `in_repo` docs with 400 BadRequest!
        let ro_doc = MemoryDoc {
            id: "mem-in-repo-ro-1".into(),
            layer: MemoryLayer::Repository,
            source_kind: MemorySourceKind::InRepo,
            scope_id: solo_repo_id.clone(),
            rel_path: "AGENTS.md".into(),
            title: "AGENTS".into(),
            body: "# Agents".into(),
            content_sha256: "abc".into(),
            updated_at_ms: 710,
        };
        state2
            .store
            .lock()
            .unwrap()
            .upsert_memory_doc(&ro_doc)
            .unwrap();
        let del_ro = build_app(state2.clone())
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/memory/docs/mem-in-repo-ro-1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_ro.status(), StatusCode::BAD_REQUEST);

        // P1 #3: Retryable Git error during PendingWrite recovery MUST keep status `PendingWrite`
        // (NOT prematurely mark `Failed`), and succeed once Git is available again!
        let prop_retryable = MemoryProposal {
            id: "mp-retryable-git".into(),
            run_id: run_id.clone(),
            target_layer: MemoryLayer::Persona,
            scope_id: "merge-verifier".into(),
            target_path: "personas/merge-verifier/retryable.md".into(),
            rationale: "transient git error".into(),
            diff_markdown: "+ RETRYABLE_RECOVERED_TOKEN".into(),
            status: MemoryProposalStatus::Pending,
            created_at_ms: 620,
        };
        {
            let store = state2.store.lock().unwrap();
            store.upsert_memory_proposal(&prop_retryable).unwrap();
            store
                .upsert_memory_awareness_event(&MemoryAwarenessEvent {
                    id: "aw-retryable".into(),
                    operation_id: "op-retryable".into(),
                    revert_operation_id: None,
                    proposal_id: prop_retryable.id.clone(),
                    run_id: run_id.clone(),
                    change_id: None,
                    persona_id: Some("merge-verifier".into()),
                    target_layer: MemoryLayer::Persona,
                    scope_id: "merge-verifier".into(),
                    rel_path: "personas/merge-verifier/retryable.md".into(),
                    before_file_sha256: None,
                    after_file_sha256: None,
                    revert_expected_file_sha256: None,
                    promoted_block_sha256: factory_memory::sha256_hex(b"RETRYABLE_RECOVERED_TOKEN"),
                    edited_block_sha256: None,
                    commit_sha: None,
                    revert_commit_sha: None,
                    diff_markdown: prop_retryable.diff_markdown.clone(),
                    status: MemoryAwarenessStatus::PendingWrite,
                    created_at_ms: 621,
                    acknowledged_at_ms: None,
                    reverted_at_ms: None,
                })
                .unwrap();
        }
        // Temporarily move `.git` aside to simulate transient Git unavailability -> stays PendingWrite!
        let git_dir = mem_root.join(".git");
        let git_backup = tmp.join("git-backup");
        std::fs::rename(&git_dir, &git_backup).unwrap();
        let _ = state2.reconcile_pending_awareness_events().await.unwrap();
        let mid_retry = state2
            .store
            .lock()
            .unwrap()
            .list_memory_awareness_events()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "aw-retryable")
            .unwrap();
        assert_eq!(
            mid_retry.status,
            MemoryAwarenessStatus::PendingWrite,
            "transient Git error MUST leave PendingWrite retryable (not Failed)"
        );
        // Restore `.git` -> next reconciliation recovers cleanly to Indexed!
        std::fs::rename(&git_backup, &git_dir).unwrap();
        assert_eq!(
            state2.reconcile_pending_awareness_events().await.unwrap(),
            1
        );
        let after_retry = state2
            .store
            .lock()
            .unwrap()
            .list_memory_awareness_events()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "aw-retryable")
            .unwrap();
        assert_eq!(after_retry.status, MemoryAwarenessStatus::Indexed);

        // Verify HTTP Awareness Feed routes: POST /api/memory/awareness/{id}/acknowledge & /revert!
        let app_aw = build_app(state2.clone());
        let ack_resp = app_aw
            .clone()
            .oneshot(
                Request::post("/api/memory/awareness/aw-retryable/acknowledge")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ack_resp.status(), StatusCode::OK);
        let ack_body: MemoryAwarenessActionResponse = serde_json::from_slice(
            &axum::body::to_bytes(ack_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(ack_body.event.acknowledged_at_ms.is_some());

        let rev_http = app_aw
            .oneshot(
                Request::post("/api/memory/awareness/aw-retryable/revert")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rev_http.status(), StatusCode::OK);
        let rev_body: MemoryAwarenessActionResponse = serde_json::from_slice(
            &axum::body::to_bytes(rev_http.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(rev_body.event.status, MemoryAwarenessStatus::Reverted);

        // P1: A persisted `Reverting` event encountering a deterministic `ApiError::Memory(UnsafePath)`
        // MUST transition durably to `MemoryAwarenessStatus::Failed` (not remain stuck in `Reverting`)!
        let prop_bad_rev = MemoryProposal {
            id: "mp-bad-reverting-path".into(),
            run_id: run_id.clone(),
            target_layer: MemoryLayer::Persona,
            scope_id: "merge-verifier".into(),
            target_path: "personas/merge-verifier/../escape.md".into(),
            rationale: "unsafe revert path".into(),
            diff_markdown: "+x".into(),
            status: MemoryProposalStatus::Accepted,
            created_at_ms: 630,
        };
        {
            let store = state2.store.lock().unwrap();
            store.upsert_memory_proposal(&prop_bad_rev).unwrap();
            store
                .upsert_memory_awareness_event(&MemoryAwarenessEvent {
                    id: "aw-bad-reverting".into(),
                    operation_id: "op-bad-rev".into(),
                    revert_operation_id: Some("revop-bad-rev".into()),
                    proposal_id: prop_bad_rev.id.clone(),
                    run_id: run_id.clone(),
                    change_id: None,
                    persona_id: Some("merge-verifier".into()),
                    target_layer: MemoryLayer::Persona,
                    scope_id: "merge-verifier".into(),
                    rel_path: "personas/merge-verifier/../escape.md".into(),
                    before_file_sha256: None,
                    after_file_sha256: None,
                    revert_expected_file_sha256: Some("b".repeat(64)),
                    promoted_block_sha256: "a".repeat(64),
                    edited_block_sha256: None,
                    commit_sha: Some("deadbeef".into()),
                    revert_commit_sha: None,
                    diff_markdown: "+x".into(),
                    status: MemoryAwarenessStatus::Reverting,
                    created_at_ms: 631,
                    acknowledged_at_ms: None,
                    reverted_at_ms: None,
                })
                .unwrap();
        }
        let _ = state2.reconcile_pending_awareness_events().await.unwrap();
        let bad_rev_after = state2
            .store
            .lock()
            .unwrap()
            .list_memory_awareness_events()
            .unwrap()
            .into_iter()
            .find(|e| e.id == "aw-bad-reverting")
            .unwrap();
        assert_eq!(
            bad_rev_after.status,
            MemoryAwarenessStatus::Failed,
            "permanent ApiError::Memory(UnsafePath) during Reverting recovery MUST transition to Failed"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn rfc004_pr2_full_production_lifecycle_with_real_plugin_host() {
        use std::process::Command;

        let tmp = std::env::temp_dir().join(format!(
            "factory-e2e-v2-plugin-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let work_root = tmp.join("work");
        let bare = tmp.join("origin.git");
        let repo_dir = tmp.join("repo-api");
        let mem_root = tmp.join("mem");
        let stub_dir = tmp.join("stub-plugin");
        std::fs::create_dir_all(&work_root).unwrap();
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&stub_dir).unwrap();

        let git = |dir: &std::path::Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&bare, &["init", "--bare", "-b", "main"]);
        git(&tmp, &["clone", bare.to_str().unwrap(), "repo-api"]);
        git(&repo_dir, &["config", "user.email", "e2e@local"]);
        git(&repo_dir, &["config", "user.name", "E2E"]);
        std::fs::write(repo_dir.join("README.md"), "# API\n").unwrap();
        git(&repo_dir, &["add", "."]);
        git(&repo_dir, &["commit", "-m", "init"]);
        git(&repo_dir, &["push", "-u", "origin", "main"]);
        let head_sha = git(&repo_dir, &["rev-parse", "HEAD"]);

        std::fs::create_dir_all(&mem_root).unwrap();
        git(&mem_root, &["init", "-b", "main"]);
        git(&mem_root, &["config", "user.email", "e2e@local"]);
        git(&mem_root, &["config", "user.name", "E2E"]);
        std::fs::write(mem_root.join("README.md"), "# Memory\n").unwrap();
        git(&mem_root, &["add", "."]);
        git(&mem_root, &["commit", "-m", "init mem"]);

        // Real out-of-process JSON-RPC 2.0 stdio PR sensor provider script!
        let mode_file = stub_dir.join("mode.txt");
        let merge_log = stub_dir.join("merged.txt");
        std::fs::write(&mode_file, "comment").unwrap();
        let plugin_script = stub_dir.join("stub-pr-plugin.mjs");
        let script_src = format!(
            r#"import {{ readFileSync, writeFileSync }} from 'node:fs';
const input = readFileSync(0, 'utf8').trim();
const req = JSON.parse(input);
const mode = readFileSync({mode_path:?}, 'utf8').trim();
const headSha = {head_sha:?};
let result;
if (req.method === 'pr.poll') {{
  const p = req.params;
  if (mode === 'comment') {{
    result = {{
      events: [{{
        type: 'pr_review_comment',
        change_id: p.change_id,
        repo_id: p.repo_id,
        pr_number: p.pr_number,
        external_event_id: 'stub-c-1',
        head_sha: headSha,
        author: 'reviewer',
        body: 'add validation',
        path: 'src/api.rs',
        line: 10,
        ts_ms: Date.now()
      }}],
      next_cursor_json: JSON.stringify({{ phase: 'comment' }}),
      live_head_sha: headSha,
      live_base_branch: 'main',
      live_state: 'open',
      approved_and_green_for_head_and_base: false
    }};
  }} else {{
    result = {{
      events: [{{
        type: 'pr_approved_and_green',
        change_id: p.change_id,
        repo_id: p.repo_id,
        pr_number: p.pr_number,
        external_event_id: 'stub-green-1',
        head_sha: headSha,
        base_branch: 'main',
        ts_ms: Date.now()
      }}],
      next_cursor_json: JSON.stringify({{ phase: 'green' }}),
      live_head_sha: headSha,
      live_base_branch: 'main',
      live_state: 'approved',
      approved_and_green_for_head_and_base: true
    }};
  }}
}} else if (req.method === 'pr.merge') {{
  writeFileSync({merge_log:?}, String(req.params.pr_number));
  result = {{
    merged: true,
    already_merged_externally: false,
    pending: false,
    merge_commit_sha: 'merge-commit-abc123',
    merged_into_branch: 'main',
    head_sha: req.params.expected_head_sha
  }};
}} else if (req.method === 'pr.retarget_base') {{
  result = {{ ok: true }};
}}
process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: req.id, result }}) + '\n');
"#,
            mode_path = mode_file.to_string_lossy(),
            head_sha = head_sha,
            merge_log = merge_log.to_string_lossy()
        );
        std::fs::write(&plugin_script, script_src).unwrap();

        let store = FactoryStore::open(tmp.join("factory.db")).unwrap();
        let transport: Arc<dyn NodeTransport> = Arc::new(LocalTransport::local());
        let mux: Arc<dyn factory_mux::MultiplexerAdapter> = Arc::new(FakeMux::new());
        let harness = Arc::new(PiHarnessAdapter::new());
        let real_plugin: Arc<dyn factory_plugins::PrSensorPlugin> =
            Arc::new(factory_plugins::JsonRpcStdioPrPlugin::new(
                "stub-pr",
                "node",
                vec![plugin_script.to_string_lossy().into_owned()],
            ));
        let state = AppState::new_with_pr_plugin(
            store,
            transport,
            mux,
            harness,
            work_root.clone(),
            false,
            Some(real_plugin),
        );
        state.ensure_live_defaults().unwrap();
        let app = routes::api_router(state.clone());

        // 1. Create Project + Repo
        let create_resp = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "beta",
                            "name": "Beta",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "api",
                                "local_path": repo_dir.to_string_lossy(),
                                "default_branch": "main",
                                "arch_role": "api"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::OK);
        let created: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(create_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let repo_id = created.repositories[0].id.clone();

        // 2. Start explicit `feature-sdlc-v2` Run -> opens zero-harness `enqueue` HumanStageDecision!
        let start_resp = app
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_string(&StartRequirementRequest {
                            project_id: created.project.id.clone(),
                            title: "Full E2E V2 Lifecycle".into(),
                            description: "Prove plan_signoff -> Change -> push_pr -> sensor -> merge -> complete".into(),
                            target_repo_ids: vec![repo_id.clone()],
                            work_kind: None,
                            workflow_yaml: Some(factory_engine::FEATURE_SDLC_V2_YAML.into()),
                            workflow_id: None,
                            harness_id: None,
                            node_id: None,
                            node_group_id: None,
                            parent_run_id: None,
                            workflow_preset: None,
                            workflow_params: None,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(start_resp.status(), StatusCode::OK);
        let started: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(start_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // P0 #4: `enqueue` has allow_plan_edit=false -> submitting `plan_yaml` MUST fail 400 BEFORE resolving!
        let enqueue_gate = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .unwrap();
        let reject_edit = app
            .clone()
            .oneshot(
                Request::post(format!("/api/gates/{}/resolve", enqueue_gate.id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"response":{"transition":"start","plan_yaml":"plan_version: 1\nchanges: []\n"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reject_edit.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            state.store.lock().unwrap().list_gates(true).unwrap().len(),
            1,
            "rejected plan edit MUST NOT resolve or strand the gate"
        );

        // Helper to complete latest Running harness attempt of a stage and advance via engine
        let complete_stage = |run_id: &str, stage_id: &str, ts: i64| {
            let s = state.store.lock().unwrap();
            let att = s
                .list_stage_attempts(Some(run_id))
                .unwrap()
                .into_iter()
                .filter(|a| a.stage_id == stage_id)
                .max_by_key(|a| a.attempt_no)
                .unwrap();
            s.ingest_stage_events_with_transition(
                run_id,
                &att.id,
                0,
                16,
                &[HarnessEvent::StageCompleted {
                    verdict: StageVerdict::Pass,
                    transition: None,
                    summary: format!("completed {stage_id}"),
                    ts_ms: ts,
                }],
                Some(factory_store::EventLifecycleTransition {
                    attempt_status: StageAttemptStatus::Succeeded,
                    verdict: Some(StageVerdict::Pass),
                    outcome_transition: Some("pass".into()),
                    intervention_reason: None,
                    ended_at_ms: Some(ts),
                    run_status: RunStatus::Running,
                    updated_at_ms: ts,
                }),
            )
            .unwrap();
            att.id
        };

        // Resolve `enqueue` -> launches `discover`
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", enqueue_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"start"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let now = chrono::Utc::now().timestamp_millis();
        // discover -> discuss -> plan
        let disc_id = complete_stage(&started.run_id, "discover", now + 1);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &disc_id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let discuss_id = complete_stage(&started.run_id, "discuss", now + 2);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &discuss_id,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        // Emit REAL `plan.yaml` artifact from `plan` stage -> daemon ingests Draft Plan & opens `plan_signoff`!
        let plan_att_id = complete_stage(&started.run_id, "plan", now + 3);
        let plan_arts = work_root
            .join("stages")
            .join(&plan_att_id)
            .join("artifacts");
        std::fs::create_dir_all(&plan_arts).unwrap();
        let plan_yaml = format!(
            "plan_version: 1\nsummary: \"API feature\"\nchanges:\n  - id: ch-01-api\n    title: \"Implement API\"\n    target_repos: [\"{repo_id}\"]\n    depends_on: []\n"
        );
        std::fs::write(plan_arts.join("plan.yaml"), &plan_yaml).unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &plan_att_id,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        let signoff_gate = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .expect("plan_signoff gate must be open");

        // P0 #4 & P1 #2: Invalid YAML OR unknown repository on `plan_signoff` returns 400 AND leaves gate Pending!
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", signoff_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"response":{"transition":"approve","plan_yaml":"not: [valid"}}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", signoff_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "response": {
                                    "transition": "approve",
                                    "plan_yaml": "plan_version: 1\nsummary: bad\nchanges:\n  - id: c1\n    title: Bad\n    target_repos: [\"nonexistent-repo\"]\n"
                                }
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );

        // Approve `plan_signoff` -> atomically activates Plan v1, materializes REAL isolated git worktree,
        // enters `change_loop`, and launches `implement` in that Change's isolated worktree!
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", signoff_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let change = {
            let s = state.store.lock().unwrap();
            let active_plan = s.get_active_plan(&started.run_id).unwrap().unwrap();
            let chs = s
                .list_changes(Some(&started.run_id), Some(&active_plan.id))
                .unwrap();
            assert_eq!(chs.len(), 1);
            chs[0].clone()
        };
        // P1 #2: Isolated git worktree MUST exist on disk and be distinct from `run.workspace`!
        assert!(std::path::Path::new(&change.workspace.repos[0].path).exists());
        assert_ne!(
            change.workspace.active_cwd, started.workspace.active_cwd,
            "Change MUST run in its own isolated git worktree"
        );

        // implement -> test_review -> pr_signoff -> push_pr (emitting `pr-result.json`!) -> pr_review_wait
        let imp1 = complete_stage(&started.run_id, "implement", now + 4);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &imp1, None, None, None)
            .await
            .unwrap();
        let tr1 = complete_stage(&started.run_id, "test_review", now + 5);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &tr1, None, None, None)
            .await
            .unwrap();
        let pr_signoff_gate = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", pr_signoff_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let push_att = complete_stage(&started.run_id, "push_pr", now + 6);
        let push_arts = work_root.join("stages").join(&push_att).join("artifacts");
        std::fs::create_dir_all(&push_arts).unwrap();
        std::fs::write(
            push_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": repo_id,
                "branch": change.workspace.repos[0].branch,
                "base_branch": "main",
                "pr_number": 77,
                "head_sha": head_sha
            }])
            .to_string(),
        )
        .unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &push_att,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        // Verify `ChangeRepoPr` ingested AND `ExternalWait` opened atomically!
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_change_repo_prs(Some(&change.id))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_external_waits(Some(&started.run_id), true)
                .unwrap()
                .len(),
            1
        );

        // 3. Poll #1 through REAL `JsonRpcStdioPrPlugin`: `review_comment` -> atomically consumes wait
        //    AND commits + launches `implement` attempt #2!
        let polled1 = watcher::reconcile_external_waits_and_restacks(&state)
            .await
            .unwrap();
        assert!(polled1 >= 1);
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_stage_attempts(Some(&started.run_id))
                .unwrap()
                .iter()
                .any(|a| a.stage_id == "implement" && a.attempt_no == 2),
            "sensor `review_comment` MUST atomically commit and launch `implement` attempt #2!"
        );

        // Complete implement #2 -> test_review #2 -> pr_signoff #2 -> push_pr #2 -> pr_review_wait #2
        let imp2 = complete_stage(&started.run_id, "implement", now + 10);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &imp2, None, None, None)
            .await
            .unwrap();
        let tr2 = complete_stage(&started.run_id, "test_review", now + 11);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &tr2, None, None, None)
            .await
            .unwrap();
        let pr_sign2 = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", pr_sign2.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let push2 = complete_stage(&started.run_id, "push_pr", now + 12);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &push2, None, None, None)
            .await
            .unwrap();

        // 4. Poll #2 through REAL `JsonRpcStdioPrPlugin`: `approved_and_green` -> launches `merge` ->
        //    P0 #5: completing `merge` (`require_human_confirm: true`) MUST NOT invoke `pr.merge` yet;
        //    it opens a head-bound `merge_confirm` HumanStageDecision gate!
        std::fs::write(&mode_file, "green").unwrap();
        let polled2 = watcher::reconcile_external_waits_and_restacks(&state)
            .await
            .unwrap();
        assert!(polled2 >= 1);
        let merge_att = complete_stage(&started.run_id, "merge", now + 15);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &merge_att,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        assert!(
            !merge_log.exists(),
            "require_human_confirm: true MUST block `pr.merge` until human confirms!"
        );
        let confirm_gate = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id && g.gate_type == GateType::HumanStageDecision)
            .expect("head-bound merge_confirm gate MUST be open");

        // Resolve `merge_confirm` -> NOW live-verified `execute_ordered_change_merge` runs `pr.merge`
        // AND atomically launches `all_merged -> doc`!
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", confirm_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"confirm_merge"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        assert_eq!(
            std::fs::read_to_string(&merge_log).unwrap().trim(),
            "77",
            "production ordered merge MUST invoke real stdio plugin `pr.merge` for PR #77 after confirmation"
        );
        // `feature-sdlc-v2` transitions `change_loop.all_merged -> doc -> $completed`!
        let doc_att = complete_stage(&started.run_id, "doc", now + 18);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &doc_att,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        let final_run = state
            .store
            .lock()
            .unwrap()
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert_eq!(
            final_run.status,
            RunStatus::Completed,
            "full production Workflow v2 lifecycle MUST reach RunStatus::Completed!"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn rfc004_pr2_stacked_long_title_replan_bugfix_external_merge_and_crash_recovery() {
        use std::process::Command;

        let tmp = std::env::temp_dir().join(format!(
            "factory-e2e-v2-stacked-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let work_root = tmp.join("work");
        let bare = tmp.join("origin.git");
        let repo_dir = tmp.join("repo-api");
        let mem_root = tmp.join("mem");
        let db_path = tmp.join("factory.db");
        std::fs::create_dir_all(&work_root).unwrap();
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&mem_root).unwrap();

        let git = |dir: &std::path::Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&bare, &["init", "--bare", "-b", "main"]);
        git(&tmp, &["clone", bare.to_str().unwrap(), "repo-api"]);
        git(&repo_dir, &["config", "user.email", "st@local"]);
        git(&repo_dir, &["config", "user.name", "Stack"]);
        std::fs::write(repo_dir.join("lib.rs"), "pub fn v0() {}\n").unwrap();
        git(&repo_dir, &["add", "."]);
        git(&repo_dir, &["commit", "-m", "base"]);
        git(&repo_dir, &["push", "-u", "origin", "main"]);
        let base_sha = git(&repo_dir, &["rev-parse", "HEAD"]);

        git(&mem_root, &["init", "-b", "main"]);
        git(&mem_root, &["config", "user.email", "st@local"]);
        git(&mem_root, &["config", "user.name", "Stack"]);
        std::fs::write(mem_root.join("README.md"), "# Mem\n").unwrap();
        git(&mem_root, &["add", "."]);
        git(&mem_root, &["commit", "-m", "init"]);

        // Stub PR plugin supporting `merged_externally` for test 3 & 7
        let stub_script = tmp.join("stub.mjs");
        let stub_state = tmp.join("stub-state.json");
        std::fs::write(
            &stub_state,
            serde_json::json!({"merged": false}).to_string(),
        )
        .unwrap();
        std::fs::write(
            &stub_script,
            format!(
                r#"import {{ readFileSync }} from 'node:fs';
const req = JSON.parse(readFileSync(0, 'utf8').trim());
const st = JSON.parse(readFileSync({st_path:?}, 'utf8'));
let result = {{ ok: true }};
if (req.method === 'pr.poll') {{
  const p = req.params;
  if (st.merged) {{
    result = {{
      events: [{{
        type: 'pr_merged',
        change_id: p.change_id,
        repo_id: p.repo_id,
        pr_number: p.pr_number,
        external_event_id: 'ext-merged-' + p.pr_number,
        merged_into_branch: 'main',
        merge_commit_sha: 'real-merge-commit-999',
        merged_by: 'alice',
        ts_ms: Date.now()
      }}],
      next_cursor_json: '{{}}',
      live_head_sha: st.head_sha,
      live_base_branch: 'main',
      live_state: 'merged',
      approved_and_green_for_head_and_base: true
    }};
  }} else {{
    result = {{
      events: [],
      next_cursor_json: '{{}}',
      live_head_sha: st.head_sha || '',
      live_base_branch: 'main',
      live_state: 'open',
      approved_and_green_for_head_and_base: false
    }};
  }}
}} else if (req.method === 'pr.merge') {{
  result = {{
    merged: false,
    already_merged_externally: false,
    pending: true,
    merge_commit_sha: null,
    merged_into_branch: 'main',
    head_sha: req.params.expected_head_sha
  }};
}}
process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: req.id, result }}) + '\n');
"#,
                st_path = stub_state.to_string_lossy()
            ),
        )
        .unwrap();

        let mk_state = || {
            let store = FactoryStore::open(&db_path).unwrap();
            let plugin: Arc<dyn factory_plugins::PrSensorPlugin> =
                Arc::new(factory_plugins::JsonRpcStdioPrPlugin::new(
                    "stub-pr",
                    "node",
                    vec![stub_script.to_string_lossy().into_owned()],
                ));
            let s = AppState::new_with_pr_plugin(
                store,
                Arc::new(LocalTransport::local()),
                Arc::new(FakeMux::new()),
                Arc::new(PiHarnessAdapter::new()),
                work_root.clone(),
                false,
                Some(plugin),
            );
            s.ensure_live_defaults().unwrap();
            s
        };

        let state = mk_state();
        let app = routes::api_router(state.clone());

        let create_resp = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "gamma",
                            "name": "Gamma",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "api",
                                "local_path": repo_dir.to_string_lossy(),
                                "default_branch": "main",
                                "arch_role": "api"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let created: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(create_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let repo_id = created.repositories[0].id.clone();

        // --- Scenario A (P0 #1 & P0 #2): Two same-repo Changes under a LONG (65-char!) requirement title
        //     on `refactor-stacked-v2`: push_pr milestone immediately launches ch-02 branching from ch-01's head! ---
        let start_stacked = app
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_string(&StartRequirementRequest {
                            project_id: created.project.id.clone(),
                            title: "Refactor authentication token middleware and session cache across API".into(),
                            description: "Two stacked changes in one repo".into(),
                            target_repo_ids: vec![repo_id.clone()],
                            work_kind: None,
                            workflow_yaml: Some(factory_engine::REFACTOR_STACKED_V2_YAML.into()),
                            workflow_id: None,
                            harness_id: None,
                            node_id: None,
                            node_group_id: None,
                            parent_run_id: None,
                            workflow_preset: None,
                            workflow_params: None,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(start_stacked.status(), StatusCode::OK);
        let stacked_run: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(start_stacked.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let now = chrono::Utc::now().timestamp_millis();
        let complete_latest =
            |st: &AppState, run_id: &str, stage_id: &str, tr: Option<&str>, ts: i64| {
                let s = st.store.lock().unwrap();
                let att = s
                    .list_stage_attempts(Some(run_id))
                    .unwrap()
                    .into_iter()
                    .filter(|a| a.stage_id == stage_id && a.status == StageAttemptStatus::Running)
                    .max_by_key(|a| (a.started_at_ms, a.attempt_no))
                    .unwrap();
                s.ingest_stage_events_with_transition(
                    run_id,
                    &att.id,
                    0,
                    16,
                    &[HarnessEvent::StageCompleted {
                        verdict: StageVerdict::Pass,
                        transition: tr.map(str::to_string),
                        summary: format!("done {stage_id}"),
                        ts_ms: ts,
                    }],
                    Some(factory_store::EventLifecycleTransition {
                        attempt_status: StageAttemptStatus::Succeeded,
                        verdict: Some(StageVerdict::Pass),
                        outcome_transition: Some(tr.unwrap_or("pass").into()),
                        intervention_reason: None,
                        ended_at_ms: Some(ts),
                        run_status: RunStatus::Running,
                        updated_at_ms: ts,
                    }),
                )
                .unwrap();
                att
            };

        // `refactor-stacked-v2` starts at `discover` -> `plan` -> `plan_signoff`!
        let disc_att = complete_latest(&state, &stacked_run.run_id, "discover", None, now);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &disc_att.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        // Emit 2-Change stacked plan.yaml -> approve plan_signoff -> ONLY ch-01 starts!
        let plan_att = complete_latest(&state, &stacked_run.run_id, "plan", None, now + 1);
        let p_arts = work_root
            .join("stages")
            .join(&plan_att.id)
            .join("artifacts");
        std::fs::create_dir_all(&p_arts).unwrap();
        let two_ch_plan = format!(
            "plan_version: 1\nsummary: \"Stacked refactor\"\nchanges:\n  - id: ch-01-tokens\n    title: \"Tokens\"\n    target_repos: [\"{repo_id}\"]\n    depends_on: []\n  - id: ch-02-cache\n    title: \"Cache\"\n    target_repos: [\"{repo_id}\"]\n    depends_on: [\"ch-01-tokens\"]\n"
        );
        std::fs::write(p_arts.join("plan.yaml"), &two_ch_plan).unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &plan_att.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let ps_gate = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == stacked_run.run_id)
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", ps_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let (ch1, ch2_queued) = {
            let s = state.store.lock().unwrap();
            let ap = s.get_active_plan(&stacked_run.run_id).unwrap().unwrap();
            let chs = s
                .list_changes(Some(&stacked_run.run_id), Some(&ap.id))
                .unwrap();
            (
                chs.iter()
                    .find(|c| c.slug == "ch-01-tokens")
                    .unwrap()
                    .clone(),
                chs.iter()
                    .find(|c| c.slug == "ch-02-cache")
                    .unwrap()
                    .clone(),
            )
        };
        assert_eq!(ch1.status, ChangeStatus::Running);
        assert_eq!(ch2_queued.status, ChangeStatus::Queued);

        // Make a real commit in ch-01's worktree!
        let ch1_wt = std::path::PathBuf::from(&ch1.workspace.repos[0].path);
        git(&ch1_wt, &["config", "user.email", "st@local"]);
        git(&ch1_wt, &["config", "user.name", "Stack"]);
        std::fs::write(ch1_wt.join("tokens.rs"), "pub fn tok() {}\n").unwrap();
        git(&ch1_wt, &["add", "."]);
        git(&ch1_wt, &["commit", "-m", "ch-01 tokens"]);
        let ch1_head = git(&ch1_wt, &["rev-parse", "HEAD"]);
        assert_ne!(ch1_head, base_sha);

        // Advance ch-01: implement -> test_review -> pr_signoff -> push_pr (emitting pr-result.json) -> pr_review_wait!
        let c1_imp = complete_latest(&state, &stacked_run.run_id, "implement", None, now + 2);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &c1_imp.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let c1_tr = complete_latest(&state, &stacked_run.run_id, "test_review", None, now + 3);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &c1_tr.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let c1_prs = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == stacked_run.run_id)
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", c1_prs.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap()
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let c1_push = complete_latest(&state, &stacked_run.run_id, "push_pr", None, now + 4);
        let c1_push_arts = work_root.join("stages").join(&c1_push.id).join("artifacts");
        std::fs::create_dir_all(&c1_push_arts).unwrap();
        std::fs::write(
            c1_push_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": repo_id,
                "branch": ch1.workspace.repos[0].branch,
                "base_branch": "main",
                "pr_number": 501,
                "head_sha": ch1_head
            }])
            .to_string(),
        )
        .unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &c1_push.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        // P0 #1 & P0 #2 PROVEN: Completing ch-01's `push_pr` IMMEDIATELY started ch-02 in a non-colliding
        // branch whose base_ref IS `ch1_head` (and `tokens.rs` exists in ch-02's worktree)!
        let ch2_running = state
            .store
            .lock()
            .unwrap()
            .list_changes(Some(&stacked_run.run_id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.slug == "ch-02-cache")
            .unwrap();
        assert_eq!(
            ch2_running.status,
            ChangeStatus::Running,
            "push_pr milestone MUST immediately schedule overlapping stacked child ch-02!"
        );
        assert_ne!(
            ch1.workspace.repos[0].branch, ch2_running.workspace.repos[0].branch,
            "long requirement titles MUST produce collision-free Change branches!"
        );
        assert_eq!(
            ch2_running.workspace.repos[0].base_ref, ch1_head,
            "stacked child ch-02 MUST branch from ch-01's actual head commit!"
        );
        assert!(
            std::path::Path::new(&ch2_running.workspace.repos[0].path)
                .join("tokens.rs")
                .exists()
        );

        // --- Scenario B (P0 #6): Production `auto_replan_v2` via BOTH:
        //     (1) direct `$replan` (`plan_broken`) with `plan.yaml` (NO UNIQUE(run_id, version) collision!)
        //     (2) routing back to `plan` -> `plan_signoff` promoting Draft Plan v3 over Active Plan v2! ---
        let c2_imp = complete_latest(
            &state,
            &stacked_run.run_id,
            "implement",
            Some("plan_broken"),
            now + 6,
        );
        let c2_arts = work_root.join("stages").join(&c2_imp.id).join("artifacts");
        std::fs::create_dir_all(&c2_arts).unwrap();
        let plan_v2_yaml = format!(
            "plan_version: 2\nsummary: \"Direct replan v2\"\nchanges:\n  - id: ch-03-single\n    title: \"Consolidated\"\n    target_repos: [\"{repo_id}\"]\n    depends_on: []\n"
        );
        std::fs::write(c2_arts.join("plan.yaml"), &plan_v2_yaml).unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &c2_imp.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let active_v2 = state
            .store
            .lock()
            .unwrap()
            .get_active_plan(&stacked_run.run_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            active_v2.version, 2,
            "direct $replan with plan.yaml MUST promote to Plan v2 without UNIQUE(run_id, version) collision!"
        );
        let ch3_v2 = state
            .store
            .lock()
            .unwrap()
            .list_changes(Some(&stacked_run.run_id), Some(&active_v2.id))
            .unwrap()
            .into_iter()
            .find(|c| c.slug == "ch-03-single")
            .unwrap();
        assert!(
            std::path::Path::new(&ch3_v2.workspace.repos[0].path)
                .join(".git")
                .exists(),
            "replanned Change MUST have a real materialized git worktree on disk!"
        );

        // (2) Now trigger `$replan` WITHOUT an inline `plan.yaml` -> routes to `plan` -> emits Draft v3 ->
        //     `plan_signoff` approval promotes Draft v3 over Active v2 (superseding v2 cleanly)!
        let c3_replan_att = complete_latest(
            &state,
            &stacked_run.run_id,
            "implement",
            Some("plan_broken"),
            now + 7,
        );
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &c3_replan_att.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let plan_v3_att = complete_latest(&state, &stacked_run.run_id, "plan", None, now + 8);
        let p3_arts = work_root
            .join("stages")
            .join(&plan_v3_att.id)
            .join("artifacts");
        std::fs::create_dir_all(&p3_arts).unwrap();
        let plan_v3_yaml = format!(
            "plan_version: 3\nsummary: \"Plan signoff replan v3\"\nchanges:\n  - id: ch-04-final\n    title: \"Final consolidated\"\n    target_repos: [\"{repo_id}\"]\n    depends_on: []\n"
        );
        std::fs::write(p3_arts.join("plan.yaml"), &plan_v3_yaml).unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &plan_v3_att.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let ps3_gate = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == stacked_run.run_id)
            .expect("plan_signoff gate for Plan v3 must be open");
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", ps3_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let active_v3 = state
            .store
            .lock()
            .unwrap()
            .get_active_plan(&stacked_run.run_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            active_v3.version, 3,
            "approving plan_signoff MUST promote newer Draft Plan v3 over older Active Plan v2!"
        );
        let ch3 = state
            .store
            .lock()
            .unwrap()
            .list_changes(Some(&stacked_run.run_id), Some(&active_v3.id))
            .unwrap()
            .into_iter()
            .find(|c| c.slug == "ch-04-final")
            .unwrap();
        assert!(
            std::path::Path::new(&ch3.workspace.repos[0].path)
                .join(".git")
                .exists(),
            "Plan v3 Change MUST have a real materialized git worktree on disk!"
        );

        // --- Scenario C (P0 #3): Externally merged final Change commits `all_merged -> doc` INSIDE the
        //     sensor transaction; simulating a daemon restart launches `doc` automatically! ---
        let c3_imp = complete_latest(&state, &stacked_run.run_id, "implement", None, now + 8);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &c3_imp.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let c3_tr = complete_latest(&state, &stacked_run.run_id, "test_review", None, now + 9);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &c3_tr.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let c3_prs = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == stacked_run.run_id)
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", c3_prs.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap()
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let c3_push = complete_latest(&state, &stacked_run.run_id, "push_pr", None, now + 10);
        let c3_push_arts = work_root.join("stages").join(&c3_push.id).join("artifacts");
        std::fs::create_dir_all(&c3_push_arts).unwrap();
        std::fs::write(
            c3_push_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": repo_id,
                "branch": ch3.workspace.repos[0].branch,
                "base_branch": "main",
                "pr_number": 503,
                "head_sha": base_sha
            }])
            .to_string(),
        )
        .unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &stacked_run.run_id,
                &c3_push.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        // Trigger external merge via sensor ONLY (simulating crash right after commit, before launching `doc`!)
        std::fs::write(
            &stub_state,
            serde_json::json!({"merged": true, "head_sha": base_sha}).to_string(),
        )
        .unwrap();
        let wait_id = state
            .store
            .lock()
            .unwrap()
            .list_external_waits(Some(&stacked_run.run_id), true)
            .unwrap()[0]
            .id
            .clone();
        let plugin_direct = factory_plugins::JsonRpcStdioPrPlugin::new(
            "stub-pr",
            "node",
            vec![stub_script.to_string_lossy().into_owned()],
        );
        let sensor_res = factory_engine::poll_and_evaluate_external_wait(
            &state.store,
            &plugin_direct,
            &stacked_run.run_id,
            &wait_id,
            None,
            now + 12,
        )
        .await
        .unwrap();
        assert!(matches!(
            sensor_res,
            factory_engine::SensorEvaluationOutcome::TransitionTriggered {
                ref transition_key, ..
            } if transition_key == "merged_externally"
        ));

        // Simulate daemon restart (drop & reopen SQLite!) -> `run_startup_reconciliation` MUST launch `doc`!
        drop(app);
        drop(state);
        let state2 = mk_state();
        watcher::run_startup_reconciliation(&state2).await;
        assert!(
            state2
                .store
                .lock()
                .unwrap()
                .list_stage_attempts(Some(&stacked_run.run_id))
                .unwrap()
                .iter()
                .any(|a| a.stage_id == "doc" && a.status == StageAttemptStatus::Running),
            "after restart, externally merged final Change MUST automatically launch `all_merged -> doc`!"
        );

        // --- Scenario D (P0 #4): Singleton `bugfix-fast-v2` MUST NOT complete on harness verdict alone! ---
        let app2 = routes::api_router(state2.clone());
        let start_bf = app2
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_string(&StartRequirementRequest {
                            project_id: created.project.id.clone(),
                            title: "Urgent bugfix".into(),
                            description: "Verify singleton merge cannot complete without verified PR integration".into(),
                            target_repo_ids: vec![repo_id.clone()],
                            work_kind: None,
                            workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                            workflow_id: None,
                            harness_id: None,
                            node_id: None,
                            node_group_id: None,
                            parent_run_id: None,
                            workflow_preset: None,
                            workflow_params: None,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bf_run: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(start_bf.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        // Force a `merge` attempt completing with `pass` (`$completed`) while NO PR is merged -> MUST NOT complete!
        let bf_now = chrono::Utc::now().timestamp_millis() + 500;
        let bf_ch = state2
            .store
            .lock()
            .unwrap()
            .list_changes(Some(&bf_run.run_id), None)
            .unwrap()[0]
            .clone();
        {
            let s = state2.store.lock().unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-bf-merge-1".into(),
                run_id: bf_run.run_id.clone(),
                change_id: Some(bf_ch.id.clone()),
                stage_id: "merge".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Merge".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("release-operator".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: bf_now,
                ended_at_ms: Some(bf_now + 1),
            })
            .unwrap();
        }
        state2
            .engine
            .advance_after_stage_completion(
                &state2.store,
                &bf_run.run_id,
                "att-bf-merge-1",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let bf_after = state2
            .store
            .lock()
            .unwrap()
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == bf_run.run_id)
            .unwrap();
        assert_eq!(
            bf_after.status,
            RunStatus::NeedsIntervention,
            "bugfix-fast-v2 MUST NOT complete on harness verdict without verified merged PR!"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn rfc004_pr2_conflict_to_merge_replan_partial_merge_takeover_and_human_parity() {
        use std::process::Command;

        let tmp = std::env::temp_dir().join(format!(
            "factory-e2e-v2-reg8-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let work_root = tmp.join("work");
        let bare_a = tmp.join("origin-a.git");
        let bare_b = tmp.join("origin-b.git");
        let repo_a = tmp.join("repo-a");
        let repo_b = tmp.join("repo-b");
        let repo_other = tmp.join("repo-other");
        let mem_root = tmp.join("mem");
        let db_path = tmp.join("factory.db");
        std::fs::create_dir_all(&work_root).unwrap();
        std::fs::create_dir_all(&bare_a).unwrap();
        std::fs::create_dir_all(&bare_b).unwrap();
        std::fs::create_dir_all(&repo_other).unwrap();
        std::fs::create_dir_all(&mem_root).unwrap();

        let git = |dir: &std::path::Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let init_pair = |bare: &std::path::Path, dir: &std::path::Path, name: &str| {
            git(bare, &["init", "--bare", "-b", "main"]);
            git(&tmp, &["clone", bare.to_str().unwrap(), name]);
            git(dir, &["config", "user.email", "r@local"]);
            git(dir, &["config", "user.name", "Reg"]);
            std::fs::write(dir.join("shared.txt"), "base\n").unwrap();
            git(dir, &["add", "."]);
            git(dir, &["commit", "-m", "base"]);
            git(dir, &["push", "-u", "origin", "main"]);
            git(dir, &["rev-parse", "HEAD"])
        };
        let head_a = init_pair(&bare_a, &repo_a, "repo-a");
        let head_b = init_pair(&bare_b, &repo_b, "repo-b");
        git(&repo_other, &["init", "-b", "main"]);
        git(&repo_other, &["config", "user.email", "r@local"]);
        git(&repo_other, &["config", "user.name", "Reg"]);
        std::fs::write(repo_other.join("x.txt"), "x\n").unwrap();
        git(&repo_other, &["add", "."]);
        git(&repo_other, &["commit", "-m", "init"]);

        git(&mem_root, &["init", "-b", "main"]);
        git(&mem_root, &["config", "user.email", "r@local"]);
        git(&mem_root, &["config", "user.name", "Reg"]);
        std::fs::write(mem_root.join("README.md"), "# Mem\n").unwrap();
        git(&mem_root, &["add", "."]);
        git(&mem_root, &["commit", "-m", "init"]);

        // Stub PR plugin that logs every `pr.merge` call!
        let merge_log = tmp.join("merges.log");
        let stub_script = tmp.join("stub-reg.mjs");
        std::fs::write(
            &stub_script,
            format!(
                r#"import {{ appendFileSync, readFileSync }} from 'node:fs';
const req = JSON.parse(readFileSync(0, 'utf8').trim());
let result = {{ ok: true }};
if (req.method === 'pr.poll') {{
  const p = req.params;
  const h = p.pr_number === 601 ? {ha:?} : {hb:?};
  result = {{
    events: [],
    next_cursor_json: '{{}}',
    live_head_sha: h,
    live_base_branch: 'main',
    live_state: 'approved',
    approved_and_green_for_head_and_base: true
  }};
}} else if (req.method === 'pr.merge') {{
  appendFileSync({ml:?}, String(req.params.pr_number) + '\n');
  result = {{
    merged: true,
    already_merged_externally: false,
    pending: false,
    merge_commit_sha: 'mc-' + req.params.pr_number,
    merged_into_branch: 'main',
    head_sha: req.params.expected_head_sha
  }};
}}
process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: req.id, result }}) + '\n');
"#,
                ha = head_a,
                hb = head_b,
                ml = merge_log.to_string_lossy()
            ),
        )
        .unwrap();

        let mk_state = || {
            let store = FactoryStore::open(&db_path).unwrap();
            let plugin: Arc<dyn factory_plugins::PrSensorPlugin> =
                Arc::new(factory_plugins::JsonRpcStdioPrPlugin::new(
                    "stub-reg",
                    "node",
                    vec![stub_script.to_string_lossy().into_owned()],
                ));
            let s = AppState::new_with_pr_plugin(
                store,
                Arc::new(LocalTransport::local()),
                Arc::new(FakeMux::new()),
                Arc::new(PiHarnessAdapter::new()),
                work_root.clone(),
                false,
                Some(plugin),
            );
            s.ensure_live_defaults().unwrap();
            s
        };

        let state = mk_state();
        let app = routes::api_router(state.clone());

        // Create Project A (repo-a, repo-b) and Project B (repo-other) for cross-project isolation test!
        let create_a: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/projects")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::json!({
                                    "slug": "proj-a",
                                    "name": "Proj A",
                                    "memory_root": mem_root.to_string_lossy(),
                                    "trust_project_pi": false,
                                    "strict_arch_blocking": false,
                                    "repositories": [
                                        { "slug": "svc-a", "local_path": repo_a.to_string_lossy(), "default_branch": "main", "arch_role": "api" },
                                        { "slug": "svc-b", "local_path": repo_b.to_string_lossy(), "default_branch": "main", "arch_role": "web" }
                                    ]
                                })
                                .to_string(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let create_b: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/projects")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::json!({
                                    "slug": "proj-b",
                                    "name": "Proj B",
                                    "memory_root": mem_root.to_string_lossy(),
                                    "trust_project_pi": false,
                                    "strict_arch_blocking": false,
                                    "repositories": [
                                        { "slug": "other-repo", "local_path": repo_other.to_string_lossy(), "default_branch": "main", "arch_role": "api" }
                                    ]
                                })
                                .to_string(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let repo_a_id = create_a.repositories[0].id.clone();
        let repo_b_id = create_a.repositories[1].id.clone();
        let other_repo_id = create_b.repositories[0].id.clone();

        // Start a `refactor-stacked-v2` Run on Project A
        let started: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/requirements/start")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::to_string(&StartRequirementRequest {
                                    project_id: create_a.project.id.clone(),
                                    title: "Reg8 Stacked Replan & Conflict".into(),
                                    description: "Verify all 8 regression scenarios".into(),
                                    target_repo_ids: vec![repo_a_id.clone(), repo_b_id.clone()],
                                    work_kind: None,
                                    workflow_yaml: Some(
                                        factory_engine::REFACTOR_STACKED_V2_YAML.into(),
                                    ),
                                    workflow_id: None,
                                    harness_id: None,
                                    node_id: None,
                                    node_group_id: None,
                                    parent_run_id: None,
                                    workflow_preset: None,
                                    workflow_params: None,
                                })
                                .unwrap(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();

        let now = chrono::Utc::now().timestamp_millis();
        // Seed Active Plan v1 so we can test direct replan + crash recovery + revision cap!
        {
            let s = state.store.lock().unwrap();
            s.upsert_plan(&Plan {
                id: "plan-reg-v1".into(),
                run_id: started.run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "v1".into(),
                plan_yaml: format!(
                    "plan_version: 1\nsummary: v1\nchanges:\n  - id: c0\n    title: C0\n    target_repos: [\"{repo_a_id}\"]\n"
                ),
                delivery_override_json: None,
                created_at_ms: now,
                approved_at_ms: Some(now),
            })
            .unwrap();
        }

        // --- Regression #3 (P0 #2): Direct automatic replanning with repository SLUGS, two stacked
        //     replacement Changes inheriting `BranchStrategy::Stacked`, AND out-of-project repo rejection! ---
        let bad_cross_project = format!(
            "plan_version: 2\nsummary: bad\nchanges:\n  - id: x1\n    title: X1\n    target_repos: [\"{other_repo_id}\"]\n"
        );
        assert!(
            factory_engine::supersede_active_plan_with_optional_draft(
                &state.store,
                &started.run_id,
                &bad_cross_project,
                None,
                BranchStrategy::Stacked,
                3,
                now + 1,
            )
            .is_err(),
            "direct replan MUST reject repositories outside the Run's Project!"
        );

        let slug_stacked_plan = r#"plan_version: 2
summary: "Two stacked changes using repo slugs"
changes:
  - id: ch-s1
    title: "Stacked 1"
    target_repos: ["svc-a"]
    depends_on: []
  - id: ch-s2
    title: "Stacked 2"
    target_repos: ["svc-a"]
    depends_on: ["ch-s1"]
"#;
        let rep = factory_engine::supersede_active_plan_with_optional_draft(
            &state.store,
            &started.run_id,
            slug_stacked_plan,
            None,
            BranchStrategy::Stacked,
            3,
            now + 2,
        )
        .unwrap();
        let (v2_plan_id, ch_s1_id, ch_s2_id) = match rep {
            factory_engine::ReplanOutcome::SupersededToNewPlan {
                new_plan,
                new_changes,
                ..
            } => {
                assert_eq!(new_plan.version, 2);
                assert_eq!(new_changes.len(), 2);
                assert_eq!(
                    new_changes[0].target_repos,
                    vec![repo_a_id.clone()],
                    "repo slug `svc-a` MUST be normalized to canonical repo_id!"
                );
                assert_eq!(
                    new_changes[0].branch_strategy,
                    BranchStrategy::Stacked,
                    "direct replan MUST inherit workflow's BranchStrategy::Stacked!"
                );
                assert_eq!(new_changes[1].branch_strategy, BranchStrategy::Stacked);
                (
                    new_plan.id,
                    new_changes[0].id.clone(),
                    new_changes[1].id.clone(),
                )
            }
            other => panic!("expected SupersededToNewPlan, got {other:?}"),
        };

        // --- Regression #4 (P0 #3): Crash/restart IMMEDIATELY after supersession (BEFORE scheduling)! ---
        drop(app);
        drop(state);
        let state2 = mk_state();
        watcher::run_startup_reconciliation(&state2).await;
        assert!(
            state2
                .store
                .lock()
                .unwrap()
                .list_stage_attempts(Some(&started.run_id))
                .unwrap()
                .iter()
                .any(|a| a.change_id.as_deref() == Some(ch_s1_id.as_str())
                    && a.stage_id == "implement"
                    && a.status == StageAttemptStatus::Running),
            "restart immediately after direct supersession MUST automatically schedule & launch ch-s1!"
        );

        // --- Regression #1 (P0 #4): Parent `ch-s1` merges BEFORE child `ch-s2` publishes its first PR! ---
        {
            let s = state2.store.lock().unwrap();
            let mut c1 = s
                .list_changes(Some(&started.run_id), Some(&v2_plan_id))
                .unwrap()
                .into_iter()
                .find(|c| c.id == ch_s1_id)
                .unwrap();
            c1.status = ChangeStatus::Merged;
            c1.merged_at_ms = Some(now + 10);
            s.upsert_change(&c1).unwrap();
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-s1-a".into(),
                run_id: started.run_id.clone(),
                plan_id: v2_plan_id.clone(),
                change_id: ch_s1_id.clone(),
                repo_id: repo_a_id.clone(),
                repo_slug: "svc-a".into(),
                branch: "factory/ch-s1".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(600),
                pr_url: None,
                expected_head_sha: Some(head_a.clone()),
                remote_head_sha: Some(head_a.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: Some("mc-600".into()),
                state: ChangePrState::Merged,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now + 10,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
            // Seed coordinator `stack/parent_links` on `ch-s2` as if branched from `ch-s1` before `ch-s1` merged
            let links =
                serde_json::json!({ repo_a_id.clone(): [ch_s1_id.clone(), head_a.clone()] })
                    .to_string();
            s.upsert_task_memory_entry(&TaskMemoryEntry {
                id: "tm-s2-links".into(),
                run_id: started.run_id.clone(),
                change_id: Some(ch_s2_id.clone()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: "stack/parent_links".into(),
                revision: 1,
                content_sha256: "a".repeat(64),
                content: links,
                updated_at_ms: now + 11,
            })
            .unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-s2-push-1".into(),
                run_id: started.run_id.clone(),
                change_id: Some(ch_s2_id.clone()),
                stage_id: "push_pr".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Push PR".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("release-operator".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: now + 12,
                ended_at_ms: Some(now + 13),
            })
            .unwrap();
        }
        let s2_arts = work_root.join("stages/att-s2-push-1/artifacts");
        std::fs::create_dir_all(&s2_arts).unwrap();
        std::fs::write(
            s2_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": repo_a_id,
                "branch": "factory/ch-s2",
                "base_branch": "factory/ch-s1",
                "pr_number": 602,
                "head_sha": head_a
            }])
            .to_string(),
        )
        .unwrap();
        state2
            .engine
            .advance_after_stage_completion(
                &state2.store,
                &started.run_id,
                "att-s2-push-1",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let s2_pr = state2
            .store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some(&ch_s2_id))
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(
            s2_pr.restack_state,
            RestackState::Pending,
            "child PR published AFTER parent already merged MUST be initialized as RestackState::Pending!"
        );

        // --- Regression #2 (P0 #1): Genuine Conflict -> verified conflict-completion clears Conflict -> Idle! ---
        let t2 = chrono::Utc::now().timestamp_millis() + 200;
        {
            let s = state2.store.lock().unwrap();
            let mut pr = s2_pr.clone();
            pr.restack_state = RestackState::Conflict;
            s.upsert_change_repo_pr(&pr).unwrap();
            let ctx = serde_json::json!({
                "repo_id": repo_a_id,
                "new_base_branch": "main",
                "new_base_ref": "origin/main",
                "conflict_dir": tmp.join("cdir").to_string_lossy(),
                "manifest_sha256": "b".repeat(64),
                "verify_dir": null,
                "verify_manifest_sha256": null,
                "resolved_base_sha": head_a,
                "resolved_head_sha": head_a,
                "human_resolved": false,
                "merge_verified": true,
                "verified": true
            })
            .to_string();
            s.upsert_task_memory_entry(&TaskMemoryEntry {
                id: "tm-s2-cctx".into(),
                run_id: started.run_id.clone(),
                change_id: Some(ch_s2_id.clone()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: format!("conflict/repo/{repo_a_id}"),
                revision: 3,
                content_sha256: "c".repeat(64),
                content: ctx,
                updated_at_ms: t2,
            })
            .unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-s2-push-2".into(),
                run_id: started.run_id.clone(),
                change_id: Some(ch_s2_id.clone()),
                stage_id: "push_pr".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Push PR".into()),
                attempt_no: 2,
                parent_attempt_id: None,
                transition_reason: Some(format!("restack_conflict:{repo_a_id}")),
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("release-operator".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: t2 + 1,
                ended_at_ms: Some(t2 + 2),
            })
            .unwrap();
        }
        let s2_arts2 = work_root.join("stages/att-s2-push-2/artifacts");
        std::fs::create_dir_all(&s2_arts2).unwrap();
        std::fs::write(
            s2_arts2.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": repo_a_id,
                "branch": "factory/ch-s2",
                "base_branch": "main",
                "pr_number": 602,
                "head_sha": head_a
            }])
            .to_string(),
        )
        .unwrap();
        state2
            .engine
            .advance_after_stage_completion(
                &state2.store,
                &started.run_id,
                "att-s2-push-2",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let cleared_pr = state2
            .store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some(&ch_s2_id))
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(
            cleared_pr.restack_state,
            RestackState::Idle,
            "verified conflict-resolution repush MUST clear RestackState::Conflict -> Idle!"
        );
        assert_eq!(cleared_pr.base_branch, "main");
        let mut approved_after_conflict = cleared_pr.clone();
        approved_after_conflict.state = ChangePrState::Approved;
        assert!(approved_after_conflict.is_merge_eligible(
            Some(ChangePrState::Merged),
            "main",
            "main",
            &head_a,
            true
        ));

        // --- Regression #5 (P1 #1) & #6 (P0 #5): Two-repo ordered merge surviving partial-merge restart
        //     with unchanged full-set confirmation fingerprint, AND blocked during active Takeover! ---
        let ch_multi_id = "ch-multi-ab";
        {
            let s = state2.store.lock().unwrap();
            let ws_ab = RequirementWorkspace::new(
                tmp.to_string_lossy(),
                vec![
                    RepoWorktree {
                        repo_id: repo_a_id.clone(),
                        slug: "svc-a".into(),
                        path: repo_a.to_string_lossy().into_owned(),
                        branch: "feat/ab-a".into(),
                        base_ref: "main".into(),
                    },
                    RepoWorktree {
                        repo_id: repo_b_id.clone(),
                        slug: "svc-b".into(),
                        path: repo_b.to_string_lossy().into_owned(),
                        branch: "feat/ab-b".into(),
                        base_ref: "main".into(),
                    },
                ],
            )
            .unwrap();
            s.upsert_change(&Change {
                id: ch_multi_id.into(),
                run_id: started.run_id.clone(),
                plan_id: v2_plan_id.clone(),
                slug: "ch-multi-ab".into(),
                title: "Multi AB".into(),
                target_repos: vec![repo_a_id.clone(), repo_b_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws_ab,
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::PausedForTakeover, // Test P0 #5 takeover block FIRST!
                current_stage: Some("merge".into()),
                review_cycle_count: 0,
                created_at_ms: now + 30,
                updated_at_ms: now + 30,
                merged_at_ms: None,
            })
            .unwrap();
            // Repo A ALREADY merged before crash, Repo B still Open!
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-ab-a".into(),
                run_id: started.run_id.clone(),
                plan_id: v2_plan_id.clone(),
                change_id: ch_multi_id.into(),
                repo_id: repo_a_id.clone(),
                repo_slug: "svc-a".into(),
                branch: "feat/ab-a".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(601),
                pr_url: None,
                expected_head_sha: Some(head_a.clone()),
                remote_head_sha: Some(head_a.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: Some("mc-601".into()),
                state: ChangePrState::Merged,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now + 30,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-ab-b".into(),
                run_id: started.run_id.clone(),
                plan_id: v2_plan_id.clone(),
                change_id: ch_multi_id.into(),
                repo_id: repo_b_id.clone(),
                repo_slug: "svc-b".into(),
                branch: "feat/ab-b".into(),
                base_branch: "main".into(),
                merge_order: 1,
                pr_number: Some(602),
                pr_url: None,
                expected_head_sha: Some(head_b.clone()),
                remote_head_sha: Some(head_b.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Approved,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now + 30,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
        }

        // P0 #5: Active Takeover MUST block `execute_ordered_change_merge` with ZERO `pr.merge` call!
        assert!(
            !state2
                .engine
                .execute_ordered_change_merge(&state2.store, &started.run_id, ch_multi_id, now + 31)
                .await
                .unwrap()
        );
        assert!(
            !merge_log.exists(),
            "takeover MUST block pr.merge immediately before mutation!"
        );

        // Release takeover & confirm using full-set fingerprint computed BEFORE Repo A merged -> succeeds!
        let mut fp_parts = [
            format!("{repo_a_id}={head_a}"),
            format!("{repo_b_id}={head_b}"),
        ];
        fp_parts.sort();
        let full_fp = factory_memory::sha256_hex(fp_parts.join(";").as_bytes());
        {
            let s = state2.store.lock().unwrap();
            let mut ch = s
                .list_changes(Some(&started.run_id), Some(&v2_plan_id))
                .unwrap()
                .into_iter()
                .find(|c| c.id == ch_multi_id)
                .unwrap();
            ch.status = ChangeStatus::WaitingForHuman;
            s.upsert_change(&ch).unwrap();
            s.open_human_stage_and_gate_atomic(
                &StageAttempt {
                    id: "att-ab-confirm".into(),
                    run_id: started.run_id.clone(),
                    change_id: Some(ch_multi_id.into()),
                    stage_id: "merge_confirm".into(),
                    stage_kind: StageKind::Human,
                    board_column: SemanticBoardColumn::PrAndMerge,
                    stage_label: Some("Confirm".into()),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    transition_reason: None,
                    node_id: None,
                    harness_id: None,
                    persona_id: None,
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::WaitingForHuman,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: now + 35,
                    ended_at_ms: None,
                },
                &GateRecord {
                    id: "gate-ab-confirm".into(),
                    run_id: started.run_id.clone(),
                    attempt_id: "att-ab-confirm".into(),
                    gate_type: GateType::HumanStageDecision,
                    status: GateStatus::Pending,
                    request: GatePayload::HumanStageDecision {
                        stage_id: "merge_confirm".into(),
                        stage_label: Some("Confirm".into()),
                        prompt: Some(format!("Confirm AB [heads:{full_fp}]")),
                        transitions: vec!["confirm_merge".into(), "cancel_merge".into()],
                        artifact_ids: vec![],
                        allow_plan_edit: false,
                        concurrency_review_required: false,
                    },
                    response: None,
                    created_at_ms: now + 35,
                    resolved_at_ms: None,
                },
                now + 35,
            )
            .unwrap();
            s.resolve_gate(
                "gate-ab-confirm",
                &serde_json::json!({"transition": "confirm_merge"}),
                now + 36,
            )
            .unwrap();
        }
        state2
            .engine
            .advance_after_human_stage_decision(&state2.store, &started.run_id, "gate-ab-confirm")
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&merge_log).unwrap().trim(),
            "602",
            "partial ordered merge recovery MUST preserve full-set confirmation fingerprint and merge PR #602!"
        );

        // --- Regression #7 (P0 #6 & P1 #8): Human singleton `$completed` with unmerged PR blocked,
        //     AND `all_merged -> human` opens a HumanStageDecision gate cleanly! ---
        let human_wf_yaml = r#"id: human-parity-v2
version: 2
workflow_family: test
stages:
  - id: push_pr
    kind: harness
    persona: release-operator
    max_retries: 2
    transitions:
      pass: pr_wait
  - id: pr_wait
    kind: wait
    sensor:
      plugin: pr-sensor
      event_types: [pr_merged]
      poll_interval_secs: 60
      config: {}
    transitions:
      merged_externally: final_signoff
  - id: final_signoff
    kind: human
    transitions:
      done: $completed
"#;
        let app2 = routes::api_router(state2.clone());
        let h_start: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app2.clone()
                    .oneshot(
                        Request::post("/api/requirements/start")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::to_string(&StartRequirementRequest {
                                    project_id: create_a.project.id.clone(),
                                    title: "Human Singleton PR".into(),
                                    description: "Human $completed must verify PR integration"
                                        .into(),
                                    target_repo_ids: vec![repo_a_id.clone()],
                                    work_kind: None,
                                    workflow_yaml: Some(human_wf_yaml.into()),
                                    workflow_id: None,
                                    harness_id: None,
                                    node_id: None,
                                    node_group_id: None,
                                    parent_run_id: None,
                                    workflow_preset: None,
                                    workflow_params: None,
                                })
                                .unwrap(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let h_now = chrono::Utc::now().timestamp_millis() + 500;
        let h_ch_id = state2
            .store
            .lock()
            .unwrap()
            .list_changes(Some(&h_start.run_id), None)
            .unwrap()[0]
            .id
            .clone();
        {
            let s = state2.store.lock().unwrap();
            s.open_human_stage_and_gate_atomic(
                &StageAttempt {
                    id: "att-hs-final".into(),
                    run_id: h_start.run_id.clone(),
                    change_id: Some(h_ch_id),
                    stage_id: "final_signoff".into(),
                    stage_kind: StageKind::Human,
                    board_column: SemanticBoardColumn::PrAndMerge,
                    stage_label: Some("Final".into()),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    transition_reason: None,
                    node_id: None,
                    harness_id: None,
                    persona_id: None,
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::WaitingForHuman,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: h_now,
                    ended_at_ms: None,
                },
                &GateRecord {
                    id: "gate-hs-final".into(),
                    run_id: h_start.run_id.clone(),
                    attempt_id: "att-hs-final".into(),
                    gate_type: GateType::HumanStageDecision,
                    status: GateStatus::Pending,
                    request: GatePayload::HumanStageDecision {
                        stage_id: "final_signoff".into(),
                        stage_label: Some("Final".into()),
                        prompt: Some("Finish?".into()),
                        transitions: vec!["done".into()],
                        artifact_ids: vec![],
                        allow_plan_edit: false,
                        concurrency_review_required: false,
                    },
                    response: None,
                    created_at_ms: h_now,
                    resolved_at_ms: None,
                },
                h_now,
            )
            .unwrap();
        }
        assert_eq!(
            app2.clone()
                .oneshot(
                    Request::post("/api/gates/gate-hs-final/resolve")
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"done"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            state2
                .store
                .lock()
                .unwrap()
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == h_start.run_id)
                .unwrap()
                .status,
            RunStatus::NeedsIntervention,
            "human singleton `$completed` MUST NOT complete Run without verified merged PRs!"
        );

        // --- Regression #8 (P1 #2): Ordinary `plan_signoff` enforces `max_plan_revisions` cap! ---
        {
            let s = state2.store.lock().unwrap();
            let draft_v4 = Plan {
                id: "plan-reg-v4".into(),
                run_id: started.run_id.clone(),
                version: 4, // Exceeds `refactor-stacked-v2` `max_plan_revisions: 3`!
                implicit: false,
                status: PlanStatus::Draft,
                summary: "v4 over cap".into(),
                plan_yaml: slug_stacked_plan.into(),
                delivery_override_json: None,
                created_at_ms: h_now + 10,
                approved_at_ms: None,
            };
            s.upsert_plan(&draft_v4).unwrap();
            s.open_human_stage_and_gate_atomic(
                &StageAttempt {
                    id: "att-ps-cap".into(),
                    run_id: started.run_id.clone(),
                    change_id: None,
                    stage_id: "plan_signoff".into(),
                    stage_kind: StageKind::Human,
                    board_column: SemanticBoardColumn::Plan,
                    stage_label: Some("Plan Sign-Off".into()),
                    attempt_no: 2,
                    parent_attempt_id: None,
                    transition_reason: None,
                    node_id: None,
                    harness_id: None,
                    persona_id: None,
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::WaitingForHuman,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: h_now + 11,
                    ended_at_ms: None,
                },
                &GateRecord {
                    id: "gate-ps-cap".into(),
                    run_id: started.run_id.clone(),
                    attempt_id: "att-ps-cap".into(),
                    gate_type: GateType::HumanStageDecision,
                    status: GateStatus::Pending,
                    request: GatePayload::HumanStageDecision {
                        stage_id: "plan_signoff".into(),
                        stage_label: Some("Plan Sign-Off".into()),
                        prompt: Some("Approve v4?".into()),
                        transitions: vec!["approve".into(), "revise".into(), "cancel".into()],
                        artifact_ids: vec![],
                        allow_plan_edit: true,
                        concurrency_review_required: true,
                    },
                    response: None,
                    created_at_ms: h_now + 11,
                    resolved_at_ms: None,
                },
                h_now + 11,
            )
            .unwrap();
            s.resolve_gate(
                "gate-ps-cap",
                &serde_json::json!({"transition": "approve"}),
                h_now + 12,
            )
            .unwrap();
        }
        assert!(
            state2
                .engine
                .advance_after_human_stage_decision(&state2.store, &started.run_id, "gate-ps-cap")
                .await
                .is_err(),
            "ordinary `plan_signoff` activation MUST reject Plan v4 exceeding `max_plan_revisions: 3`!"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn rfc004_pr2_true_e2e_conflict_pipeline_3deep_cascade_tamper_human_gate_and_all_merged_human()
     {
        use std::process::Command;

        let tmp = std::env::temp_dir().join(format!(
            "factory-e2e-v2-true-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let work_root = tmp.join("work");
        let bare = tmp.join("origin.git");
        let wt_main = tmp.join("repo-api");
        let wt_c2 = tmp.join("wt-c2");
        let wt_c3 = tmp.join("wt-c3");
        let bare_b = tmp.join("origin-b.git");
        let repo_b = tmp.join("repo-b");
        let mem_root = tmp.join("mem");
        let db_path = tmp.join("factory.db");
        std::fs::create_dir_all(&work_root).unwrap();
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&bare_b).unwrap();
        std::fs::create_dir_all(&mem_root).unwrap();

        let git = |dir: &std::path::Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        // 1. Real 3-level Git stack: main -> feat/c1 (2 commits, squash-merged) -> feat/c2 -> feat/c3!
        git(&bare, &["init", "--bare", "-b", "main"]);
        git(&tmp, &["clone", bare.to_str().unwrap(), "repo-api"]);
        git(&wt_main, &["config", "user.email", "t@local"]);
        git(&wt_main, &["config", "user.name", "TrueE2E"]);
        std::fs::write(wt_main.join("shared.txt"), "base-line\n").unwrap();
        git(&wt_main, &["add", "."]);
        git(&wt_main, &["commit", "-m", "base"]);
        git(&wt_main, &["push", "-u", "origin", "main"]);

        git(&wt_main, &["checkout", "-b", "feat/c1"]);
        std::fs::write(wt_main.join("c1.txt"), "c1-a\n").unwrap();
        git(&wt_main, &["add", "."]);
        git(&wt_main, &["commit", "-m", "c1 a"]);
        std::fs::write(wt_main.join("c1.txt"), "c1-a\nc1-b\n").unwrap();
        git(&wt_main, &["add", "."]);
        git(&wt_main, &["commit", "-m", "c1 b"]);
        git(&wt_main, &["push", "-u", "origin", "feat/c1"]);
        let c1_head = git(&wt_main, &["rev-parse", "HEAD"]);

        git(
            &wt_main,
            &[
                "worktree",
                "add",
                "-b",
                "feat/c2",
                wt_c2.to_str().unwrap(),
                &c1_head,
            ],
        );
        std::fs::write(wt_c2.join("c2.txt"), "c2-body\n").unwrap();
        git(&wt_c2, &["add", "."]);
        git(&wt_c2, &["commit", "-m", "c2"]);
        git(&wt_c2, &["push", "-u", "origin", "feat/c2"]);
        let c2_old_head = git(&wt_c2, &["rev-parse", "HEAD"]);

        git(
            &wt_main,
            &[
                "worktree",
                "add",
                "-b",
                "feat/c3",
                wt_c3.to_str().unwrap(),
                &c2_old_head,
            ],
        );
        std::fs::write(wt_c3.join("shared.txt"), "c3-edit\n").unwrap();
        git(&wt_c3, &["add", "."]);
        git(&wt_c3, &["commit", "-m", "c3 shared"]);
        git(&wt_c3, &["push", "-u", "origin", "feat/c3"]);
        let c3_old_head = git(&wt_c3, &["rev-parse", "HEAD"]);

        // Squash-merge feat/c1 onto main!
        git(&wt_main, &["checkout", "main"]);
        git(&wt_main, &["merge", "--squash", "feat/c1"]);
        git(&wt_main, &["commit", "-m", "feat: c1 (#1)"]);
        git(&wt_main, &["push", "origin", "main"]);

        // Repo B for two-repo partial merge restart + all_merged -> human!
        git(&bare_b, &["init", "--bare", "-b", "main"]);
        git(&tmp, &["clone", bare_b.to_str().unwrap(), "repo-b"]);
        git(&repo_b, &["config", "user.email", "t@local"]);
        git(&repo_b, &["config", "user.name", "TrueE2E"]);
        std::fs::write(repo_b.join("b.txt"), "b\n").unwrap();
        git(&repo_b, &["add", "."]);
        git(&repo_b, &["commit", "-m", "b base"]);
        git(&repo_b, &["push", "-u", "origin", "main"]);
        let b_head = git(&repo_b, &["rev-parse", "HEAD"]);

        git(&mem_root, &["init", "-b", "main"]);
        git(&mem_root, &["config", "user.email", "t@local"]);
        git(&mem_root, &["config", "user.name", "TrueE2E"]);
        std::fs::write(mem_root.join("README.md"), "# Mem\n").unwrap();
        git(&mem_root, &["add", "."]);
        git(&mem_root, &["commit", "-m", "mem"]);

        // Configurable real stdio PR plugin (tracks retargets, merges, fail-second-merge flag)
        let plugin_cfg = tmp.join("plugin-cfg.json");
        let merge_log = tmp.join("merges.log");
        let retarget_log = tmp.join("retargets.log");
        std::fs::write(
            &plugin_cfg,
            serde_json::json!({"fail_pr": 0, "heads": {}}).to_string(),
        )
        .unwrap();
        let plugin_script = tmp.join("true-e2e-plugin.mjs");
        std::fs::write(
            &plugin_script,
            format!(
                r#"import {{ appendFileSync, readFileSync }} from 'node:fs';
const req = JSON.parse(readFileSync(0, 'utf8').trim());
const cfg = JSON.parse(readFileSync({cfg:?}, 'utf8'));
let result = {{ ok: true }};
if (req.method === 'pr.retarget_base') {{
  appendFileSync({rlog:?}, req.params.pr_number + ':' + req.params.new_base_branch + '\n');
  result = {{ ok: true }};
}} else if (req.method === 'pr.poll') {{
  const p = req.params;
  const h = cfg.heads[String(p.pr_number)] || '';
  result = {{
    events: [{{
      type: 'pr_approved_and_green',
      change_id: p.change_id,
      repo_id: p.repo_id,
      pr_number: p.pr_number,
      external_event_id: 'green-' + p.pr_number + '-' + h,
      head_sha: h,
      base_branch: 'main',
      ts_ms: Date.now()
    }}],
    next_cursor_json: '{{}}',
    live_head_sha: h,
    live_base_branch: 'main',
    live_state: 'approved',
    approved_and_green_for_head_and_base: true
  }};
}} else if (req.method === 'pr.merge') {{
  if (cfg.fail_pr === req.params.pr_number) {{
    process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: req.id, error: {{ code: -32000, message: 'simulated crash before PR ' + req.params.pr_number }} }}) + '\n');
    process.exit(0);
  }}
  appendFileSync({mlog:?}, String(req.params.pr_number) + '\n');
  result = {{
    merged: true,
    already_merged_externally: false,
    pending: false,
    merge_commit_sha: 'mc-' + req.params.pr_number,
    merged_into_branch: 'main',
    head_sha: req.params.expected_head_sha
  }};
}}
process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: req.id, result }}) + '\n');
"#,
                cfg = plugin_cfg.to_string_lossy(),
                rlog = retarget_log.to_string_lossy(),
                mlog = merge_log.to_string_lossy()
            ),
        )
        .unwrap();

        let mk_state = || {
            let store = FactoryStore::open(&db_path).unwrap();
            let plugin: Arc<dyn factory_plugins::PrSensorPlugin> =
                Arc::new(factory_plugins::JsonRpcStdioPrPlugin::new(
                    "true-e2e-pr",
                    "node",
                    vec![plugin_script.to_string_lossy().into_owned()],
                ));
            let s = AppState::new_with_pr_plugin(
                store,
                Arc::new(LocalTransport::local()),
                Arc::new(FakeMux::new()),
                Arc::new(PiHarnessAdapter::new()),
                work_root.clone(),
                false,
                Some(plugin),
            );
            s.ensure_live_defaults().unwrap();
            s
        };

        let state = mk_state();
        let app = routes::api_router(state.clone());
        let created: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/projects")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::json!({
                                    "slug": "true-e2e",
                                    "name": "True E2E",
                                    "memory_root": mem_root.to_string_lossy(),
                                    "trust_project_pi": false,
                                    "strict_arch_blocking": false,
                                    "repositories": [
                                        { "slug": "api", "local_path": wt_main.to_string_lossy(), "default_branch": "main", "arch_role": "api" },
                                        { "slug": "web", "local_path": repo_b.to_string_lossy(), "default_branch": "main", "arch_role": "web" }
                                    ]
                                })
                                .to_string(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let repo_a_id = created.repositories[0].id.clone();
        let repo_b_id = created.repositories[1].id.clone();

        let started: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/requirements/start")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::to_string(&StartRequirementRequest {
                                    project_id: created.project.id.clone(),
                                    title: "True 3-Deep Stack & Conflict Pipeline".into(),
                                    description: "Exercise full conflict-to-merge & restart".into(),
                                    target_repo_ids: vec![repo_a_id.clone()],
                                    work_kind: None,
                                    workflow_yaml: Some(
                                        factory_engine::REFACTOR_STACKED_V2_YAML.into(),
                                    ),
                                    workflow_id: None,
                                    harness_id: None,
                                    node_id: None,
                                    node_group_id: None,
                                    parent_run_id: None,
                                    workflow_preset: None,
                                    workflow_params: None,
                                })
                                .unwrap(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();

        let now = chrono::Utc::now().timestamp_millis();
        // Seed 3-deep stack Changes & PRs pointing at real git worktrees `wt_c2` and `wt_c3`
        {
            let s = state.store.lock().unwrap();
            s.upsert_plan(&Plan {
                id: "plan-3deep".into(),
                run_id: started.run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "3-deep".into(),
                plan_yaml: format!(
                    "plan_version: 1\nsummary: 3-deep\nchanges:\n  - id: c1\n    title: C1\n    target_repos: [\"{repo_a_id}\"]\n  - id: c2\n    title: C2\n    target_repos: [\"{repo_a_id}\"]\n    depends_on: [c1]\n  - id: c3\n    title: C3\n    target_repos: [\"{repo_a_id}\"]\n    depends_on: [c2]\n"
                ),
                delivery_override_json: None,
                created_at_ms: now,
                approved_at_ms: Some(now),
            })
            .unwrap();
            let mk_ch =
                |id: &str, slug: &str, wt: &std::path::Path, br: &str, st: ChangeStatus| Change {
                    id: id.into(),
                    run_id: started.run_id.clone(),
                    plan_id: "plan-3deep".into(),
                    slug: slug.into(),
                    title: slug.into(),
                    target_repos: vec![repo_a_id.clone()],
                    depends_on: vec![],
                    acceptance_criteria: vec![],
                    workspace: RequirementWorkspace::new(
                        wt.to_string_lossy(),
                        vec![RepoWorktree {
                            repo_id: repo_a_id.clone(),
                            slug: "api".into(),
                            path: wt.to_string_lossy().into_owned(),
                            branch: br.into(),
                            base_ref: "main".into(),
                        }],
                    )
                    .unwrap(),
                    branch_strategy: BranchStrategy::Stacked,
                    status: st,
                    current_stage: Some("pr_review_wait".into()),
                    review_cycle_count: 0,
                    created_at_ms: now,
                    updated_at_ms: now,
                    merged_at_ms: None,
                };
            s.upsert_change(&mk_ch(
                "td-c1",
                "c1",
                &wt_main,
                "feat/c1",
                ChangeStatus::Merged,
            ))
            .unwrap();
            s.upsert_change(&mk_ch(
                "td-c2",
                "c2",
                &wt_c2,
                "feat/c2",
                ChangeStatus::WaitingForExternal,
            ))
            .unwrap();
            s.upsert_change(&mk_ch(
                "td-c3",
                "c3",
                &wt_c3,
                "feat/c3",
                ChangeStatus::WaitingForExternal,
            ))
            .unwrap();
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "td-pr1".into(),
                run_id: started.run_id.clone(),
                plan_id: "plan-3deep".into(),
                change_id: "td-c1".into(),
                repo_id: repo_a_id.clone(),
                repo_slug: "api".into(),
                branch: "feat/c1".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(11),
                pr_url: None,
                expected_head_sha: Some(c1_head.clone()),
                remote_head_sha: Some(c1_head.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: Some("sq-11".into()),
                state: ChangePrState::Merged,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "td-pr2".into(),
                run_id: started.run_id.clone(),
                plan_id: "plan-3deep".into(),
                change_id: "td-c2".into(),
                repo_id: repo_a_id.clone(),
                repo_slug: "api".into(),
                branch: "feat/c2".into(),
                base_branch: "feat/c1".into(),
                merge_order: 0,
                pr_number: Some(12),
                pr_url: None,
                expected_head_sha: Some(c2_old_head.clone()),
                remote_head_sha: Some(c2_old_head.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: Some("td-c1".into()),
                branch_point_sha: Some(c1_head.clone()),
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "td-pr3".into(),
                run_id: started.run_id.clone(),
                plan_id: "plan-3deep".into(),
                change_id: "td-c3".into(),
                repo_id: repo_a_id.clone(),
                repo_slug: "api".into(),
                branch: "feat/c3".into(),
                base_branch: "feat/c2".into(),
                merge_order: 0,
                pr_number: Some(13),
                pr_url: None,
                expected_head_sha: Some(c3_old_head.clone()),
                remote_head_sha: Some(c3_old_head.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: Some("td-c2".into()),
                branch_point_sha: Some(c2_old_head.clone()),
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
        }

        // --- Test 1 (P0 #2): Restack `td-c2` -> ATOMICALLY marks `td-c3` Pending inside ONE tx ->
        //     DROP & REOPEN SQLite (crash between c2 and c3!) -> watcher recovers & restacks `td-c3`! ---
        let direct_plugin = factory_plugins::JsonRpcStdioPrPlugin::new(
            "true-e2e-pr",
            "node",
            vec![plugin_script.to_string_lossy().into_owned()],
        );
        let c2_res = factory_engine::restack_change_repo_pr(
            &state.store,
            state.transport.as_ref(),
            &direct_plugin,
            &started.run_id,
            "td-c2",
            &repo_a_id,
            "main",
            "origin/main",
            None,
            now + 5,
        )
        .await
        .unwrap();
        let c2_new_head = match c2_res {
            factory_engine::RestackOutcome::Completed { new_head_sha } => new_head_sha,
            other => panic!("expected c2 Completed, got {other:?}"),
        };
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_change_repo_prs(Some("td-c3"))
                .unwrap()[0]
                .restack_state,
            RestackState::Pending,
            "completing td-c2 MUST atomically mark grandchild td-c3 Pending inside the same tx!"
        );

        // Simulate daemon restart RIGHT between child and grandchild!
        drop(app);
        drop(state);
        let state2 = mk_state();
        let rec = watcher::reconcile_external_waits_and_restacks(&state2)
            .await
            .unwrap();
        assert!(rec >= 1);
        let pr3_after = state2
            .store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some("td-c3"))
            .unwrap()[0]
            .clone();
        assert_eq!(pr3_after.restack_state, RestackState::Idle);
        assert_eq!(
            pr3_after.branch_point_sha.as_deref(),
            Some(c2_new_head.as_str()),
            "after restart, grandchild td-c3 MUST automatically restack onto td-c2's new head!"
        );

        // --- Test 2 (P0 #1, P0 #3, P0 #4, P1 #1): Genuine conflict -> tamper escalation ->
        //     resolver -> verifier -> test_review -> pr_signoff -> push_pr -> fresh approval -> merge! ---
        // Introduce conflicting edit to `shared.txt` on `main` and trigger restack of `td-c3` onto `origin/main`!
        std::fs::write(wt_main.join("shared.txt"), "MAIN_CONFLICT\n").unwrap();
        git(&wt_main, &["add", "shared.txt"]);
        git(&wt_main, &["commit", "-m", "conflicting main"]);
        git(&wt_main, &["push", "origin", "main"]);
        // Mark td-c2 merged so td-c3 restacks onto `main` and hits a REAL merge conflict!
        {
            let s = state2.store.lock().unwrap();
            let mut pr2 = s.list_change_repo_prs(Some("td-c2")).unwrap()[0].clone();
            pr2.state = ChangePrState::Merged;
            pr2.merge_commit_sha = Some("sq-12".into());
            s.upsert_change_repo_pr(&pr2).unwrap();
            let mut c2 = s
                .list_changes(Some(&started.run_id), None)
                .unwrap()
                .into_iter()
                .find(|c| c.id == "td-c2")
                .unwrap();
            c2.status = ChangeStatus::Merged;
            s.upsert_change(&c2).unwrap();
        }
        let conflict_dir = work_root.join("stages/conflict-td-c3-api-true");
        let cres = factory_engine::restack_change_repo_pr(
            &state2.store,
            state2.transport.as_ref(),
            &direct_plugin,
            &started.run_id,
            "td-c3",
            &repo_a_id,
            "main",
            "origin/main",
            Some(&conflict_dir),
            now + 20,
        )
        .await
        .unwrap();
        assert!(matches!(
            cres,
            factory_engine::RestackOutcome::ConflictDetected { .. }
        ));

        // P1 #1: Tamper `manifest.json` -> `reconcile_queued_v2_harness_attempts` MUST catch
        // `BundleIntegrityConflict` and durably escalate attempt/Change/Run to `NeedsIntervention`!
        let orig_manifest = std::fs::read(conflict_dir.join("inputs/manifest.json")).unwrap();
        std::fs::write(conflict_dir.join("inputs/manifest.json"), b"{\"files\":{}}").unwrap();
        let _ = watcher::reconcile_queued_v2_harness_attempts(&state2)
            .await
            .unwrap();
        assert_eq!(
            state2
                .store
                .lock()
                .unwrap()
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == started.run_id)
                .unwrap()
                .status,
            RunStatus::NeedsIntervention,
            "tampered conflict manifest MUST escalate Run to NeedsIntervention instead of retrying forever!"
        );

        // Restore valid manifest & re-queue `conflict_resolve` to run the FULL real pipeline!
        std::fs::write(conflict_dir.join("inputs/manifest.json"), orig_manifest).unwrap();
        let cr_att_id = {
            let s = state2.store.lock().unwrap();
            s.update_run_status(
                &started.run_id,
                RunStatus::Running,
                Some("conflict_resolve"),
                now + 30,
            )
            .unwrap();
            let mut c3 = s
                .list_changes(Some(&started.run_id), None)
                .unwrap()
                .into_iter()
                .find(|c| c.id == "td-c3")
                .unwrap();
            c3.status = ChangeStatus::Queued;
            s.upsert_change(&c3).unwrap();
            let mut cr = s
                .list_stage_attempts(Some(&started.run_id))
                .unwrap()
                .into_iter()
                .find(|a| a.stage_id == "conflict_resolve")
                .unwrap();
            cr.status = StageAttemptStatus::Queued;
            cr.ended_at_ms = None;
            s.upsert_stage_attempt(&cr).unwrap();
            cr.id
        };
        assert!(
            state2
                .engine
                .launch_queued_v2_attempt(&state2.store, &started.run_id, &cr_att_id)
                .await
                .unwrap()
        );
        // Verify conflict inputs were genuinely materialized into `stages/<cr_att_id>/inputs/`!
        assert!(
            work_root
                .join("stages")
                .join(&cr_att_id)
                .join("inputs/original.diff")
                .exists()
        );

        // Resolve conflict in `wt_c3`, commit onto `origin/main`, push!
        git(&wt_c3, &["fetch", "origin"]);
        git(&wt_c3, &["reset", "--hard", "origin/main"]);
        std::fs::write(wt_c3.join("shared.txt"), "MAIN_CONFLICT\nc3-edit\n").unwrap();
        git(&wt_c3, &["add", "shared.txt"]);
        git(&wt_c3, &["commit", "-m", "resolved shared.txt"]);
        let resolved_c3_head = git(&wt_c3, &["rev-parse", "HEAD"]);

        let finish_running = |st: &AppState, run_id: &str, stage_id: &str, ts: i64| {
            let s = st.store.lock().unwrap();
            let att = s
                .list_stage_attempts(Some(run_id))
                .unwrap()
                .into_iter()
                .filter(|a| a.stage_id == stage_id && a.status == StageAttemptStatus::Running)
                .max_by_key(|a| a.attempt_no)
                .unwrap();
            s.ingest_stage_events_with_transition(
                run_id,
                &att.id,
                0,
                16,
                &[HarnessEvent::StageCompleted {
                    verdict: StageVerdict::Pass,
                    transition: None,
                    summary: format!("ok {stage_id}"),
                    ts_ms: ts,
                }],
                Some(factory_store::EventLifecycleTransition {
                    attempt_status: StageAttemptStatus::Succeeded,
                    verdict: Some(StageVerdict::Pass),
                    outcome_transition: Some("pass".into()),
                    intervention_reason: None,
                    ended_at_ms: Some(ts),
                    run_status: RunStatus::Running,
                    updated_at_ms: ts,
                }),
            )
            .unwrap();
            att.id
        };

        let t_pipe = chrono::Utc::now().timestamp_millis() + 100;
        // conflict_resolve -> merge_verify (verifying real 4-file `resolved.diff` delivered to `stages/<mv_att>/inputs/`!)
        let cr_done = finish_running(&state2, &started.run_id, "conflict_resolve", t_pipe);
        state2
            .engine
            .advance_after_stage_completion(
                &state2.store,
                &started.run_id,
                &cr_done,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let mv_att = state2
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "merge_verify")
            .expect("merge_verify must be launched after conflict_resolve");
        assert!(
            work_root
                .join("stages")
                .join(&mv_att.id)
                .join("inputs/resolved.diff")
                .exists(),
            "merge_verify MUST receive verified `resolved.diff` inside its real stage inputs dir!"
        );

        // merge_verify -> test_review -> pr_signoff -> push_pr (clears Conflict -> Idle & clears parent_change_id!)
        let mv_done = finish_running(&state2, &started.run_id, "merge_verify", t_pipe + 2);
        state2
            .engine
            .advance_after_stage_completion(
                &state2.store,
                &started.run_id,
                &mv_done,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let tr_done = finish_running(&state2, &started.run_id, "test_review", t_pipe + 4);
        state2
            .engine
            .advance_after_stage_completion(
                &state2.store,
                &started.run_id,
                &tr_done,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        let app2 = routes::api_router(state2.clone());
        let ps_gate = state2
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .unwrap();
        assert_eq!(
            app2.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", ps_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let push_done = finish_running(&state2, &started.run_id, "push_pr", t_pipe + 6);
        let push_arts = work_root.join("stages").join(&push_done).join("artifacts");
        std::fs::create_dir_all(&push_arts).unwrap();
        std::fs::write(
            push_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": repo_a_id,
                "branch": "feat/c3",
                "base_branch": "main",
                "pr_number": 13,
                "head_sha": resolved_c3_head
            }])
            .to_string(),
        )
        .unwrap();
        state2
            .engine
            .advance_after_stage_completion(
                &state2.store,
                &started.run_id,
                &push_done,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        // Verify `RestackState::Conflict -> Idle` AND `parent_change_id` cleared to `None`!
        let pr3_resolved = state2
            .store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some("td-c3"))
            .unwrap()[0]
            .clone();
        assert_eq!(pr3_resolved.restack_state, RestackState::Idle);
        assert_eq!(
            pr3_resolved.parent_change_id, None,
            "retargeting resolved conflict onto default_branch MUST persist parent_change_id = None!"
        );

        // Fresh sensor poll -> `approved_and_green` -> `merge` -> `confirm_merge` -> REAL `pr.merge` #13!
        std::fs::write(
            &plugin_cfg,
            serde_json::json!({"fail_pr": 0, "heads": {"13": resolved_c3_head}}).to_string(),
        )
        .unwrap();
        let _ = watcher::reconcile_external_waits_and_restacks(&state2)
            .await
            .unwrap();
        let m_done = finish_running(&state2, &started.run_id, "merge", t_pipe + 10);
        state2
            .engine
            .advance_after_stage_completion(
                &state2.store,
                &started.run_id,
                &m_done,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let c3_confirm = state2
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .unwrap();
        assert_eq!(
            app2.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", c3_confirm.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"confirm_merge"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert!(
            std::fs::read_to_string(&merge_log).unwrap().contains("13"),
            "full conflict-to-merge pipeline MUST successfully merge PR #13!"
        );

        // --- Test 3 (P1 #1 & P1 #8): Real two-repo partial ordered merge crash/restart BEFORE Repo B
        //     + `all_merged -> human` (`release_signoff`) opening a genuine HumanStageDecision gate! ---
        let two_repo_human_wf = r#"id: two-repo-human-all-merged
version: 2
workflow_family: test
stages:
  - id: plan
    kind: harness
    persona: staff-architect
    max_retries: 2
    transitions:
      pass: execute_changes
  - id: execute_changes
    kind: change_loop
    source: plan.yaml#changes
    execution: sequential
    transitions:
      all_merged: release_signoff
    stages:
      - id: merge
        kind: harness
        persona: release-operator
        require_human_confirm: true
        max_retries: 2
        transitions:
          pass: $change_done
  - id: release_signoff
    kind: human
    transitions:
      done: $completed
"#;
        let mr_start: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app2.clone()
                    .oneshot(
                        Request::post("/api/requirements/start")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::to_string(&StartRequirementRequest {
                                    project_id: created.project.id.clone(),
                                    title: "Two-Repo Partial Merge & Human AllMerged".into(),
                                    description: "Real crash after Repo A merge before Repo B"
                                        .into(),
                                    target_repo_ids: vec![repo_a_id.clone(), repo_b_id.clone()],
                                    work_kind: None,
                                    workflow_yaml: Some(two_repo_human_wf.into()),
                                    workflow_id: None,
                                    harness_id: None,
                                    node_id: None,
                                    node_group_id: None,
                                    parent_run_id: None,
                                    workflow_preset: None,
                                    workflow_params: None,
                                })
                                .unwrap(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();

        let mr_now = chrono::Utc::now().timestamp_millis() - 50;
        let a_main_head = git(&wt_main, &["rev-parse", "HEAD"]);
        // Fail PR #802 on first attempt so PR #801 genuinely merges and #802 simulates a crash!
        std::fs::write(
            &plugin_cfg,
            serde_json::json!({"fail_pr": 802, "heads": {"801": a_main_head, "802": b_head}})
                .to_string(),
        )
        .unwrap();
        {
            let s = state2.store.lock().unwrap();
            s.upsert_plan(&Plan {
                id: "plan-mr".into(),
                run_id: mr_start.run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "mr".into(),
                plan_yaml: format!(
                    "plan_version: 1\nsummary: mr\nchanges:\n  - id: mr-c1\n    title: MR\n    target_repos: [\"{repo_a_id}\", \"{repo_b_id}\"]\n"
                ),
                delivery_override_json: None,
                created_at_ms: mr_now,
                approved_at_ms: Some(mr_now),
            })
            .unwrap();
            s.upsert_change(&Change {
                id: "ch-mr-1".into(),
                run_id: mr_start.run_id.clone(),
                plan_id: "plan-mr".into(),
                slug: "mr-c1".into(),
                title: "MR".into(),
                target_repos: vec![repo_a_id.clone(), repo_b_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: RequirementWorkspace::new(
                    tmp.to_string_lossy(),
                    vec![
                        RepoWorktree {
                            repo_id: repo_a_id.clone(),
                            slug: "api".into(),
                            path: wt_main.to_string_lossy().into_owned(),
                            branch: "feat/mr-a".into(),
                            base_ref: "main".into(),
                        },
                        RepoWorktree {
                            repo_id: repo_b_id.clone(),
                            slug: "web".into(),
                            path: repo_b.to_string_lossy().into_owned(),
                            branch: "feat/mr-b".into(),
                            base_ref: "main".into(),
                        },
                    ],
                )
                .unwrap(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::Running,
                current_stage: Some("merge".into()),
                review_cycle_count: 0,
                created_at_ms: mr_now,
                updated_at_ms: mr_now,
                merged_at_ms: None,
            })
            .unwrap();
            for (pid, rid, slug, num, h, ord) in [
                ("mr-pr-a", &repo_a_id, "api", 801u32, &a_main_head, 0u32),
                ("mr-pr-b", &repo_b_id, "web", 802u32, &b_head, 1u32),
            ] {
                s.upsert_change_repo_pr(&ChangeRepoPr {
                    id: pid.into(),
                    run_id: mr_start.run_id.clone(),
                    plan_id: "plan-mr".into(),
                    change_id: "ch-mr-1".into(),
                    repo_id: rid.clone(),
                    repo_slug: slug.into(),
                    branch: format!("feat/mr-{slug}"),
                    base_branch: "main".into(),
                    merge_order: ord,
                    pr_number: Some(num),
                    pr_url: None,
                    expected_head_sha: Some(h.clone()),
                    remote_head_sha: Some(h.clone()),
                    pre_push_remote_sha: None,
                    pending_push_head_sha: None,
                    parent_change_id: None,
                    branch_point_sha: None,
                    restack_state: RestackState::Idle,
                    merge_commit_sha: None,
                    state: ChangePrState::Approved,
                    cursor_json: "{}".into(),
                    hidden_at_ms: None,
                    updated_at_ms: mr_now,
                    pr_title: None,
                    checks_summary: None,
                    mergeable_state: None,
                    last_polled_at_ms: None,
                    last_poll_error: None,
                    delivery_mode: Default::default(),
                })
                .unwrap();
            }
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-mr-merge".into(),
                run_id: mr_start.run_id.clone(),
                change_id: Some("ch-mr-1".into()),
                stage_id: "merge".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Merge".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("release-operator".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: mr_now + 1,
                ended_at_ms: Some(mr_now + 2),
            })
            .unwrap();
        }
        // Advancing `merge` opens the REAL head-bound confirmation gate!
        state2
            .engine
            .advance_after_stage_completion(
                &state2.store,
                &mr_start.run_id,
                "att-mr-merge",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let mr_confirm_gate = state2
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == mr_start.run_id)
            .expect("real head-bound merge_confirm gate opened");
        // Resolve confirmation gate -> Repo A (#801) GENUINELY merges, then Repo B (#802) fails (simulated crash)!
        state2
            .store
            .lock()
            .unwrap()
            .resolve_gate(
                &mr_confirm_gate.id,
                &serde_json::json!({"transition": "confirm_merge"}),
                mr_now + 5,
            )
            .unwrap();
        assert!(
            state2
                .engine
                .advance_after_human_stage_decision(
                    &state2.store,
                    &mr_start.run_id,
                    &mr_confirm_gate.id
                )
                .await
                .is_err(),
            "simulated crash on PR #802 must fail BEFORE consuming the confirmation gate"
        );
        // Confirm Repo A (#801) is durably `Merged` while Repo B (#802) is still `Approved`!
        let prs_mid = state2
            .store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some("ch-mr-1"))
            .unwrap();
        assert_eq!(
            prs_mid.iter().find(|p| p.id == "mr-pr-a").unwrap().state,
            ChangePrState::Merged
        );
        assert_eq!(
            prs_mid.iter().find(|p| p.id == "mr-pr-b").unwrap().state,
            ChangePrState::Approved
        );

        // Simulate daemon restart -> allow PR #802 to succeed -> startup reconciliation replays SAME
        // unconsumed confirmation gate -> merges #802 AND opens `all_merged -> release_signoff` human gate!
        drop(app2);
        drop(state2);
        std::fs::write(
            &plugin_cfg,
            serde_json::json!({"fail_pr": 0, "heads": {"801": a_main_head, "802": b_head}})
                .to_string(),
        )
        .unwrap();
        let state3 = mk_state();
        watcher::run_startup_reconciliation(&state3).await;
        let log_txt = std::fs::read_to_string(&merge_log).unwrap();
        assert!(log_txt.contains("801") && log_txt.contains("802"));
        assert!(
            state3
                .store
                .lock()
                .unwrap()
                .list_gates(true)
                .unwrap()
                .iter()
                .any(|g| g.run_id == mr_start.run_id
                    && matches!(g.request, GatePayload::HumanStageDecision { ref stage_id, .. } if stage_id == "release_signoff")),
            "all_merged -> human MUST open the `release_signoff` HumanStageDecision gate after restart!"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn rfc004_pr2_parent_merge_conflict_serialized_multi_repo_human_gate_and_late_grandchild()
    {
        use std::process::Command;

        let tmp = std::env::temp_dir().join(format!(
            "factory-e2e-v2-final-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let work_root = tmp.join("work");
        let bare_a = tmp.join("origin-a.git");
        let bare_b = tmp.join("origin-b.git");
        let wt_a_main = tmp.join("repo-a");
        let wt_b_main = tmp.join("repo-b");
        let wt_a_child = tmp.join("wt-a-child");
        let wt_b_child = tmp.join("wt-b-child");
        let mem_root = tmp.join("mem");
        let db_path = tmp.join("factory.db");
        std::fs::create_dir_all(&work_root).unwrap();
        std::fs::create_dir_all(&bare_a).unwrap();
        std::fs::create_dir_all(&bare_b).unwrap();
        std::fs::create_dir_all(&mem_root).unwrap();

        let git = |dir: &std::path::Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        let init_conflict_repo = |bare: &std::path::Path,
                                  main_dir: &std::path::Path,
                                  name: &str,
                                  child_dir: &std::path::Path| {
            git(bare, &["init", "--bare", "-b", "main"]);
            git(&tmp, &["clone", bare.to_str().unwrap(), name]);
            git(main_dir, &["config", "user.email", "f@local"]);
            git(main_dir, &["config", "user.name", "Final"]);
            std::fs::write(main_dir.join("shared.txt"), "base\n").unwrap();
            git(main_dir, &["add", "."]);
            git(main_dir, &["commit", "-m", "base"]);
            git(main_dir, &["push", "-u", "origin", "main"]);

            // Parent branch feat/p1
            git(main_dir, &["checkout", "-b", "feat/p1"]);
            std::fs::write(main_dir.join("p1.txt"), "p1\n").unwrap();
            git(main_dir, &["add", "."]);
            git(main_dir, &["commit", "-m", "p1"]);
            git(main_dir, &["push", "-u", "origin", "feat/p1"]);
            let p1_head = git(main_dir, &["rev-parse", "HEAD"]);

            // Child branch feat/c2 branched from feat/p1 modifying shared.txt!
            git(
                main_dir,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "feat/c2",
                    child_dir.to_str().unwrap(),
                    &p1_head,
                ],
            );
            std::fs::write(child_dir.join("shared.txt"), "child-edit\n").unwrap();
            git(child_dir, &["add", "."]);
            git(child_dir, &["commit", "-m", "c2 shared"]);
            git(child_dir, &["push", "-u", "origin", "feat/c2"]);
            let c2_head = git(child_dir, &["rev-parse", "HEAD"]);

            // Conflicting edit on main (so when parent merges & child rebases onto origin/main -> REAL CONFLICT!)
            git(main_dir, &["checkout", "main"]);
            std::fs::write(main_dir.join("shared.txt"), "main-conflict\n").unwrap();
            git(main_dir, &["add", "."]);
            git(main_dir, &["commit", "-m", "main conflict"]);
            git(main_dir, &["push", "origin", "main"]);
            (p1_head, c2_head)
        };

        let (p1_a_head, c2_a_head) = init_conflict_repo(&bare_a, &wt_a_main, "repo-a", &wt_a_child);
        let (p1_b_head, c2_b_head) = init_conflict_repo(&bare_b, &wt_b_main, "repo-b", &wt_b_child);

        git(&mem_root, &["init", "-b", "main"]);
        git(&mem_root, &["config", "user.email", "f@local"]);
        git(&mem_root, &["config", "user.name", "Final"]);
        std::fs::write(mem_root.join("README.md"), "# Mem\n").unwrap();
        git(&mem_root, &["add", "."]);
        git(&mem_root, &["commit", "-m", "mem"]);

        let plugin_script = tmp.join("final-plugin.mjs");
        std::fs::write(
            &plugin_script,
            format!(
                r#"import {{ readFileSync }} from 'node:fs';
const req = JSON.parse(readFileSync(0, 'utf8').trim());
let result = {{ ok: true }};
if (req.method === 'pr.poll') {{
  const p = req.params;
  const h = p.pr_number === 901 ? {p1a:?} : {p1b:?};
  result = {{
    events: [],
    next_cursor_json: '{{}}',
    live_head_sha: h,
    live_base_branch: 'main',
    live_state: 'approved',
    approved_and_green_for_head_and_base: true
  }};
}} else if (req.method === 'pr.merge') {{
  result = {{
    merged: true,
    already_merged_externally: false,
    pending: false,
    merge_commit_sha: 'mc-' + req.params.pr_number,
    merged_into_branch: 'main',
    head_sha: req.params.expected_head_sha
  }};
}}
process.stdout.write(JSON.stringify({{ jsonrpc: '2.0', id: req.id, result }}) + '\n');
"#,
                p1a = p1_a_head,
                p1b = p1_b_head
            ),
        )
        .unwrap();

        let store = FactoryStore::open(&db_path).unwrap();
        let plugin: Arc<dyn factory_plugins::PrSensorPlugin> =
            Arc::new(factory_plugins::JsonRpcStdioPrPlugin::new(
                "final-pr",
                "node",
                vec![plugin_script.to_string_lossy().into_owned()],
            ));
        let state = AppState::new_with_pr_plugin(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
            Some(plugin),
        );
        state.ensure_live_defaults().unwrap();
        let app = routes::api_router(state.clone());

        let created: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/projects")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::json!({
                                    "slug": "final-p",
                                    "name": "Final P",
                                    "memory_root": mem_root.to_string_lossy(),
                                    "trust_project_pi": false,
                                    "strict_arch_blocking": false,
                                    "repositories": [
                                        { "slug": "svc-a", "local_path": wt_a_main.to_string_lossy(), "default_branch": "main", "arch_role": "api" },
                                        { "slug": "svc-b", "local_path": wt_b_main.to_string_lossy(), "default_branch": "main", "arch_role": "web" }
                                    ]
                                })
                                .to_string(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let repo_a_id = created.repositories[0].id.clone();
        let repo_b_id = created.repositories[1].id.clone();

        // --- Test A (P0 #1) + Test B (P0 #2 & P1 #2):
        //     Confirm parent merge via HTTP gate endpoint while 2-repo child ALREADY completed
        //     `implement` attempt #1 AND hits SIMULTANEOUS conflicts in BOTH Repo A and Repo B! ---
        let started: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/requirements/start")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::to_string(&StartRequirementRequest {
                                    project_id: created.project.id.clone(),
                                    title: "Parent Merge Into Dual-Repo Conflict".into(),
                                    description:
                                        "Verify P0 #1 and P0 #2 serialized dual-repo conflict"
                                            .into(),
                                    target_repo_ids: vec![repo_a_id.clone(), repo_b_id.clone()],
                                    work_kind: None,
                                    workflow_yaml: Some(
                                        factory_engine::REFACTOR_STACKED_V2_YAML.into(),
                                    ),
                                    workflow_id: None,
                                    harness_id: None,
                                    node_id: None,
                                    node_group_id: None,
                                    parent_run_id: None,
                                    workflow_preset: None,
                                    workflow_params: None,
                                })
                                .unwrap(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();

        let now = chrono::Utc::now().timestamp_millis() - 50;
        {
            let s = state.store.lock().unwrap();
            s.upsert_plan(&Plan {
                id: "plan-dual".into(),
                run_id: started.run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "dual".into(),
                plan_yaml: format!(
                    "plan_version: 1\nsummary: dual\nchanges:\n  - id: p1\n    title: P1\n    target_repos: [\"{repo_a_id}\", \"{repo_b_id}\"]\n  - id: c2\n    title: C2\n    target_repos: [\"{repo_a_id}\", \"{repo_b_id}\"]\n    depends_on: [p1]\n"
                ),
                delivery_override_json: None,
                created_at_ms: now,
                approved_at_ms: Some(now),
            })
            .unwrap();
            let mk_ws = |a: &std::path::Path, b: &std::path::Path, br: &str| {
                RequirementWorkspace::new(
                    tmp.to_string_lossy(),
                    vec![
                        RepoWorktree {
                            repo_id: repo_a_id.clone(),
                            slug: "svc-a".into(),
                            path: a.to_string_lossy().into_owned(),
                            branch: br.into(),
                            base_ref: "main".into(),
                        },
                        RepoWorktree {
                            repo_id: repo_b_id.clone(),
                            slug: "svc-b".into(),
                            path: b.to_string_lossy().into_owned(),
                            branch: br.into(),
                            base_ref: "main".into(),
                        },
                    ],
                )
                .unwrap()
            };
            s.upsert_change(&Change {
                id: "ch-p1".into(),
                run_id: started.run_id.clone(),
                plan_id: "plan-dual".into(),
                slug: "p1".into(),
                title: "P1".into(),
                target_repos: vec![repo_a_id.clone(), repo_b_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: mk_ws(&wt_a_main, &wt_b_main, "feat/p1"),
                branch_strategy: BranchStrategy::Stacked,
                status: ChangeStatus::Running,
                current_stage: Some("merge".into()),
                review_cycle_count: 0,
                created_at_ms: now,
                updated_at_ms: now,
                merged_at_ms: None,
            })
            .unwrap();
            s.upsert_change(&Change {
                id: "ch-c2".into(),
                run_id: started.run_id.clone(),
                plan_id: "plan-dual".into(),
                slug: "c2".into(),
                title: "C2".into(),
                target_repos: vec![repo_a_id.clone(), repo_b_id.clone()],
                depends_on: vec!["p1".into()],
                acceptance_criteria: vec![],
                workspace: mk_ws(&wt_a_child, &wt_b_child, "feat/c2"),
                branch_strategy: BranchStrategy::Stacked,
                status: ChangeStatus::WaitingForExternal,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: now + 1,
                updated_at_ms: now + 1,
                merged_at_ms: None,
            })
            .unwrap();
            // P0 #1: Child `ch-c2` ALREADY has `implement` attempt #1!
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-c2-imp-1".into(),
                run_id: started.run_id.clone(),
                change_id: Some("ch-c2".into()),
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Implement".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("careful-implementer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: now,
                ended_at_ms: Some(now + 1),
            })
            .unwrap();
            for (pid, cid, rid, slug, num, br, base, h, par, bp, ord, st) in [
                (
                    "dp-p1-a",
                    "ch-p1",
                    &repo_a_id,
                    "svc-a",
                    901u32,
                    "feat/p1",
                    "main",
                    &p1_a_head,
                    None,
                    None,
                    0u32,
                    ChangePrState::Approved,
                ),
                (
                    "dp-p1-b",
                    "ch-p1",
                    &repo_b_id,
                    "svc-b",
                    902u32,
                    "feat/p1",
                    "main",
                    &p1_b_head,
                    None,
                    None,
                    1u32,
                    ChangePrState::Approved,
                ),
                (
                    "dp-c2-a",
                    "ch-c2",
                    &repo_a_id,
                    "svc-a",
                    903u32,
                    "feat/c2",
                    "feat/p1",
                    &c2_a_head,
                    Some("ch-p1"),
                    Some(&p1_a_head),
                    0u32,
                    ChangePrState::Open,
                ),
                (
                    "dp-c2-b",
                    "ch-c2",
                    &repo_b_id,
                    "svc-b",
                    904u32,
                    "feat/c2",
                    "feat/p1",
                    &c2_b_head,
                    Some("ch-p1"),
                    Some(&p1_b_head),
                    1u32,
                    ChangePrState::Open,
                ),
            ] {
                s.upsert_change_repo_pr(&ChangeRepoPr {
                    id: pid.into(),
                    run_id: started.run_id.clone(),
                    plan_id: "plan-dual".into(),
                    change_id: cid.into(),
                    repo_id: rid.clone(),
                    repo_slug: slug.into(),
                    branch: br.into(),
                    base_branch: base.into(),
                    merge_order: ord,
                    pr_number: Some(num),
                    pr_url: None,
                    expected_head_sha: Some(h.clone()),
                    remote_head_sha: Some(h.clone()),
                    pre_push_remote_sha: None,
                    pending_push_head_sha: None,
                    parent_change_id: par.map(str::to_string),
                    branch_point_sha: bp.cloned(),
                    restack_state: RestackState::Idle,
                    merge_commit_sha: None,
                    state: st,
                    cursor_json: "{}".into(),
                    hidden_at_ms: None,
                    updated_at_ms: now,
                    pr_title: None,
                    checks_summary: None,
                    mergeable_state: None,
                    last_polled_at_ms: None,
                    last_poll_error: None,
                    delivery_mode: Default::default(),
                })
                .unwrap();
            }
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-p1-merge".into(),
                run_id: started.run_id.clone(),
                change_id: Some("ch-p1".into()),
                stage_id: "merge".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Merge".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("release-operator".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: now + 2,
                ended_at_ms: Some(now + 3),
            })
            .unwrap();
        }

        // Open parent's real `merge_confirm` gate -> confirm via HTTP `POST /api/gates/{id}/resolve`!
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                "att-p1-merge",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let p1_confirm = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", p1_confirm.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"confirm_merge"}}"#))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK,
            "P0 #1: parent merge confirmation MUST succeed without colliding with child's existing implement attempt #1!"
        );

        // P0 #2 PROVEN: BOTH Repo A and Repo B hit `RestackState::Conflict`, yet ONLY ONE
        // `conflict_resolve` attempt (serialized!) was created on `ch-c2`!
        let c2_conflicts: Vec<StageAttempt> = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .filter(|a| a.change_id.as_deref() == Some("ch-c2") && a.stage_id == "conflict_resolve")
            .collect();
        assert_eq!(
            c2_conflicts.len(),
            1,
            "P0 #2: simultaneous dual-repo conflicts MUST serialize (exactly 1 active conflict_resolve attempt)!"
        );
        let first_repo_id = c2_conflicts[0]
            .transition_reason
            .as_deref()
            .unwrap()
            .strip_prefix("restack_conflict:")
            .unwrap()
            .to_string();
        let (first_wt, second_repo_id) = if first_repo_id == repo_a_id {
            (&wt_a_child, repo_b_id.clone())
        } else {
            (&wt_b_child, repo_a_id.clone())
        };

        // Launch & complete FIRST repo's conflict chain (`conflict_resolve -> merge_verify -> test_review -> pr_signoff -> push_pr`)!
        assert!(
            state
                .engine
                .launch_queued_v2_attempt(&state.store, &started.run_id, &c2_conflicts[0].id)
                .await
                .unwrap()
        );
        git(first_wt, &["fetch", "origin"]);
        git(first_wt, &["reset", "--hard", "origin/main"]);
        std::fs::write(first_wt.join("shared.txt"), "main-conflict\nchild-edit\n").unwrap();
        git(first_wt, &["add", "shared.txt"]);
        git(first_wt, &["commit", "-m", "resolved first repo"]);
        let first_resolved_head_v1 = git(first_wt, &["rev-parse", "HEAD"]);

        let finish_stage = |run_id: &str, stage_id: &str, ts: i64| {
            let s = state.store.lock().unwrap();
            let att = s
                .list_stage_attempts(Some(run_id))
                .unwrap()
                .into_iter()
                .filter(|a| {
                    a.change_id.as_deref() == Some("ch-c2")
                        && a.stage_id == stage_id
                        && a.status == StageAttemptStatus::Running
                })
                .max_by_key(|a| a.attempt_no)
                .unwrap();
            s.ingest_stage_events_with_transition(
                run_id,
                &att.id,
                0,
                16,
                &[HarnessEvent::StageCompleted {
                    verdict: StageVerdict::Pass,
                    transition: None,
                    summary: format!("ok {stage_id}"),
                    ts_ms: ts,
                }],
                Some(factory_store::EventLifecycleTransition {
                    attempt_status: StageAttemptStatus::Succeeded,
                    verdict: Some(StageVerdict::Pass),
                    outcome_transition: Some("pass".into()),
                    intervention_reason: None,
                    ended_at_ms: Some(ts),
                    run_status: RunStatus::Running,
                    updated_at_ms: ts,
                }),
            )
            .unwrap();
            att.id
        };

        let t_ser = chrono::Utc::now().timestamp_millis() + 50;
        let a1 = finish_stage(&started.run_id, "conflict_resolve", t_ser);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &a1, None, None, None)
            .await
            .unwrap();
        let a2 = finish_stage(&started.run_id, "merge_verify", t_ser + 2);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &a2, None, None, None)
            .await
            .unwrap();
        let a3 = finish_stage(&started.run_id, "test_review", t_ser + 4);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &a3, None, None, None)
            .await
            .unwrap();
        let c2_ps = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .unwrap();

        // P2 (Replay with STILL-ATTACHED direct child `parent_change_id == Some("ch-p1")`):
        // Verify precondition (`parent_change_id == Some("ch-p1")` & `restack_state == Conflict` & `verified == true`),
        // then replay `restack_dependent_changes_after_parent_merge` for `ch-p1` -> MUST preserve
        // `verified == true` and resolver identity untouched!
        {
            let pr_a_now = state
                .store
                .lock()
                .unwrap()
                .list_change_repo_prs(Some("ch-c2"))
                .unwrap()
                .into_iter()
                .find(|p| p.repo_id == first_repo_id)
                .unwrap();
            assert_eq!(pr_a_now.parent_change_id.as_deref(), Some("ch-p1"));
            assert_eq!(pr_a_now.restack_state, RestackState::Conflict);
        }
        let _ = state
            .engine
            .restack_dependent_changes_after_parent_merge(
                &state.store,
                &started.run_id,
                "ch-p1",
                t_ser + 5,
            )
            .await
            .unwrap();
        {
            let ctx_after_replay: factory_engine::ConflictRepoContext = serde_json::from_str(
                &state
                    .store
                    .lock()
                    .unwrap()
                    .list_task_memory_entries(&started.run_id, Some("ch-c2"))
                    .unwrap()
                    .into_iter()
                    .find(|e| e.mem_key == format!("conflict/repo/{first_repo_id}"))
                    .unwrap()
                    .content,
            )
            .unwrap();
            assert!(
                ctx_after_replay.verified && ctx_after_replay.merge_verified,
                "replaying parent-merge restack on an attached direct child in Conflict MUST preserve verification state!"
            );
        }

        // P0 #1 (Delayed second conflict during downstream `pr_signoff`!):
        // Simulate Repo B re-running restack and encountering a conflict WHILE Repo A is waiting
        // at `pr_signoff` -> MUST NOT insert a competing attempt or invalidate Repo A's gate!
        {
            let s = state.store.lock().unwrap();
            let mut pr_b = s
                .list_change_repo_prs(Some("ch-c2"))
                .unwrap()
                .into_iter()
                .find(|p| p.repo_id == second_repo_id)
                .unwrap();
            pr_b.restack_state = RestackState::Pending;
            s.upsert_change_repo_pr(&pr_b).unwrap();
        }
        let _ = watcher::reconcile_external_waits_and_restacks(&state)
            .await
            .unwrap();
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_stage_attempts(Some(&started.run_id))
                .unwrap()
                .into_iter()
                .filter(
                    |a| a.change_id.as_deref() == Some("ch-c2") && a.stage_id == "conflict_resolve"
                )
                .count(),
            1,
            "P0 #1: delayed second conflict during Repo A's downstream `pr_signoff` MUST defer without stealing latest attempt!"
        );

        // P1 #3 (Revised implementation inside conflict chain!):
        // Resolve `pr_signoff` with `revise` -> invalidates `verified` & `resolved_head_sha`, then
        // make a NEW commit in `first_wt`, complete `implement` -> MUST re-route through `merge_verify`!
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", c2_ps.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"revise"}}"#))
                        .unwrap()
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        {
            let ctx_entry = state
                .store
                .lock()
                .unwrap()
                .list_task_memory_entries(&started.run_id, Some("ch-c2"))
                .unwrap()
                .into_iter()
                .find(|e| e.mem_key == format!("conflict/repo/{first_repo_id}"))
                .unwrap();
            let ctx: factory_engine::ConflictRepoContext =
                serde_json::from_str(&ctx_entry.content).unwrap();
            assert!(!ctx.verified && ctx.resolved_head_sha.is_none());
        }
        std::fs::write(
            first_wt.join("shared.txt"),
            "main-conflict\nchild-edit-v2\n",
        )
        .unwrap();
        git(first_wt, &["add", "shared.txt"]);
        git(first_wt, &["commit", "-m", "revised conflict resolution"]);
        let first_resolved_head = git(first_wt, &["rev-parse", "HEAD"]);
        assert_ne!(first_resolved_head, first_resolved_head_v1);

        let imp_rev = finish_stage(&started.run_id, "implement", t_ser + 6);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &imp_rev,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let mv_rev = finish_stage(&started.run_id, "merge_verify", t_ser + 8);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &mv_rev,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let tr_rev = finish_stage(&started.run_id, "test_review", t_ser + 10);
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &tr_rev,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let c2_ps2 = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", c2_ps2.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap()
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let push_att_id = finish_stage(&started.run_id, "push_pr", t_ser + 12);
        let push_arts = work_root
            .join("stages")
            .join(&push_att_id)
            .join("artifacts");
        std::fs::create_dir_all(&push_arts).unwrap();

        // P1 #4 PROVEN: Passing conflict-bound `push_pr` with MISSING or EMPTY `pr-result.json` MUST FAIL CLOSED!
        assert!(
            state
                .engine
                .advance_after_stage_completion(
                    &state.store,
                    &started.run_id,
                    &push_att_id,
                    None,
                    None,
                    None
                )
                .await
                .is_err(),
            "P1 #4: missing pr-result.json on conflict-bound push_pr MUST fail closed!"
        );
        std::fs::write(push_arts.join("pr-result.json"), "[]").unwrap();
        assert!(
            state
                .engine
                .advance_after_stage_completion(
                    &state.store,
                    &started.run_id,
                    &push_att_id,
                    None,
                    None,
                    None
                )
                .await
                .is_err(),
            "P1 #4: empty pr-result.json on conflict-bound push_pr MUST fail closed!"
        );

        // P1 #2 PROVEN: Publishing a MISMATCHED head_sha (different from verified `first_resolved_head`) MUST FAIL CLOSED!
        std::fs::write(
            push_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": first_repo_id,
                "branch": "feat/c2",
                "base_branch": "main",
                "pr_number": 903,
                "head_sha": "unverified-wrong-head-sha"
            }])
            .to_string(),
        )
        .unwrap();
        assert!(
            state
                .engine
                .advance_after_stage_completion(
                    &state.store,
                    &started.run_id,
                    &push_att_id,
                    None,
                    None,
                    None
                )
                .await
                .is_err(),
            "P1 #2: mismatched head_sha MUST fail closed and NOT clear Conflict!"
        );

        // Now publish the EXACT verified `first_resolved_head` -> clears first repo AND automatically
        // queues + launches SECOND repo's `conflict_resolve` attempt!
        std::fs::write(
            push_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": first_repo_id,
                "branch": "feat/c2",
                "base_branch": "main",
                "pr_number": 903,
                "head_sha": first_resolved_head
            }])
            .to_string(),
        )
        .unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &push_att_id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_change_repo_prs(Some("ch-c2"))
                .unwrap()
                .into_iter()
                .find(|p| p.repo_id == first_repo_id)
                .unwrap()
                .restack_state,
            RestackState::Idle
        );
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_stage_attempts(Some(&started.run_id))
                .unwrap()
                .iter()
                .any(|a| a.stage_id == "conflict_resolve"
                    && a.transition_reason.as_deref()
                        == Some(format!("restack_conflict:{second_repo_id}").as_str())
                    && a.status == StageAttemptStatus::Running),
            "P0 #2: clearing first repo conflict MUST immediately launch second repo's serialized conflict_resolve!"
        );

        // Complete SECOND repository (`second_repo_id`) all the way through `push_pr -> pr_review_wait`!
        let second_wt = if second_repo_id == repo_a_id {
            &wt_a_child
        } else {
            &wt_b_child
        };
        git(second_wt, &["fetch", "origin"]);
        git(second_wt, &["reset", "--hard", "origin/main"]);
        std::fs::write(second_wt.join("shared.txt"), "main-conflict\nsecond-ok\n").unwrap();
        git(second_wt, &["add", "shared.txt"]);
        git(second_wt, &["commit", "-m", "resolved second repo"]);
        let second_resolved_head = git(second_wt, &["rev-parse", "HEAD"]);

        let b1 = finish_stage(&started.run_id, "conflict_resolve", t_ser + 20);
        // P1 #2 PROVEN: A non-publication stage (`conflict_resolve`) emitting `pr-result.json`
        // attempting to overwrite verified sibling Repo A's head MUST be ignored completely!
        let b1_arts = work_root.join("stages").join(&b1).join("artifacts");
        std::fs::create_dir_all(&b1_arts).unwrap();
        std::fs::write(
            b1_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": first_repo_id,
                "branch": "feat/c2",
                "base_branch": "main",
                "pr_number": 903,
                "head_sha": "rogue-head-from-conflict-resolve"
            }])
            .to_string(),
        )
        .unwrap();
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &b1, None, None, None)
            .await
            .unwrap();
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_change_repo_prs(Some("ch-c2"))
                .unwrap()
                .into_iter()
                .find(|p| p.repo_id == first_repo_id)
                .unwrap()
                .expected_head_sha
                .as_deref(),
            Some(first_resolved_head.as_str()),
            "P1 #2: non-publication stage (`conflict_resolve`) MUST NOT mutate sibling PR head via pr-result.json!"
        );
        let b2 = finish_stage(&started.run_id, "merge_verify", t_ser + 22);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &b2, None, None, None)
            .await
            .unwrap();
        let b3 = finish_stage(&started.run_id, "test_review", t_ser + 24);
        state
            .engine
            .advance_after_stage_completion(&state.store, &started.run_id, &b3, None, None, None)
            .await
            .unwrap();
        let b_ps = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id)
            .unwrap();
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", b_ps.id))
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"response":{"transition":"approve"}}"#))
                        .unwrap()
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let b_push = finish_stage(&started.run_id, "push_pr", t_ser + 26);
        let b_arts = work_root.join("stages").join(&b_push).join("artifacts");
        std::fs::create_dir_all(&b_arts).unwrap();
        // Prior P1 #3 PROVEN: Attempting to restore removed `parent_change_id: "ch-p1"` on first_repo_id MUST fail closed!
        std::fs::write(
            b_arts.join("pr-result.json"),
            serde_json::json!([
                {
                    "repo_id": first_repo_id,
                    "branch": "feat/c2",
                    "base_branch": "main",
                    "pr_number": 903,
                    "head_sha": first_resolved_head,
                    "parent_change_id": "ch-p1"
                },
                {
                    "repo_id": second_repo_id,
                    "branch": "feat/c2",
                    "base_branch": "main",
                    "pr_number": 904,
                    "head_sha": second_resolved_head
                }
            ])
            .to_string(),
        )
        .unwrap();
        assert!(
            state
                .engine
                .advance_after_stage_completion(
                    &state.store,
                    &started.run_id,
                    &b_push,
                    None,
                    None,
                    None
                )
                .await
                .is_err(),
            "restoring removed parent_change_id via pr-result.json on stacked Change MUST fail closed!"
        );
        // P1 #3 PROVEN: Sibling head replacement during Repo B's conflict `push_pr` MUST FAIL CLOSED
        // and preserve Repo A's previously verified `expected_head_sha`!
        std::fs::write(
            b_arts.join("pr-result.json"),
            serde_json::json!([
                {
                    "repo_id": first_repo_id,
                    "branch": "feat/c2",
                    "base_branch": "main",
                    "pr_number": 903,
                    "head_sha": "rogue-replaced-sibling-head"
                },
                {
                    "repo_id": second_repo_id,
                    "branch": "feat/c2",
                    "base_branch": "main",
                    "pr_number": 904,
                    "head_sha": second_resolved_head
                }
            ])
            .to_string(),
        )
        .unwrap();
        assert!(
            state
                .engine
                .advance_after_stage_completion(
                    &state.store,
                    &started.run_id,
                    &b_push,
                    None,
                    None,
                    None
                )
                .await
                .is_err(),
            "P1 #3: Repo B's conflict publication MUST reject replacing Repo A's verified head!"
        );
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_change_repo_prs(Some("ch-c2"))
                .unwrap()
                .into_iter()
                .find(|p| p.repo_id == first_repo_id)
                .unwrap()
                .expected_head_sha
                .as_deref(),
            Some(first_resolved_head.as_str())
        );

        // Valid publication clears Repo B -> BOTH repos Idle AND opens fresh `pr_review_wait`!
        std::fs::write(
            b_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": second_repo_id,
                "branch": "feat/c2",
                "base_branch": "main",
                "pr_number": 904,
                "head_sha": second_resolved_head
            }])
            .to_string(),
        )
        .unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                &b_push,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert!(
            state
                .store
                .lock()
                .unwrap()
                .list_change_repo_prs(Some("ch-c2"))
                .unwrap()
                .iter()
                .all(|p| p.restack_state == RestackState::Idle),
            "both dual-repo conflicts MUST now be Idle!"
        );
        assert!(
            !state
                .store
                .lock()
                .unwrap()
                .list_external_waits(Some(&started.run_id), true)
                .unwrap()
                .is_empty(),
            "completing the last serialized conflict MUST open a fresh pr_review_wait!"
        );

        // P0 #1 (Delayed conflict AFTER `pr_review_wait` opened — wait ancestry STILL contains `restack_conflict:`!):
        // Push a new conflicting commit to `first_repo_id`'s main & trigger a fresh restack on `ch-c2`:
        // MUST NOT treat `pr_review_wait` as an active conflict chain; MUST supersede wait & queue `conflict_resolve`!
        let (first_main_wt, first_child_wt) = if first_repo_id == repo_a_id {
            (&wt_a_main, &wt_a_child)
        } else {
            (&wt_b_main, &wt_b_child)
        };
        git(first_child_wt, &["push", "--force", "origin", "feat/c2"]);
        std::fs::write(
            first_main_wt.join("shared.txt"),
            "post-wait-main-conflict\n",
        )
        .unwrap();
        git(first_main_wt, &["add", "shared.txt"]);
        git(first_main_wt, &["commit", "-m", "post-wait conflict"]);
        git(first_main_wt, &["push", "origin", "main"]);
        let cr_count_before = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .filter(|a| a.change_id.as_deref() == Some("ch-c2") && a.stage_id == "conflict_resolve")
            .count();
        let direct_p_post = factory_plugins::JsonRpcStdioPrPlugin::new(
            "final-pr",
            "node",
            vec![plugin_script.to_string_lossy().into_owned()],
        );
        let post_wait_cdir = work_root.join("stages/conflict-post-wait");
        let pw_res = factory_engine::restack_change_repo_pr(
            &state.store,
            state.transport.as_ref(),
            &direct_p_post,
            &started.run_id,
            "ch-c2",
            &first_repo_id,
            "main",
            "origin/main",
            Some(&post_wait_cdir),
            t_ser + 28,
        )
        .await
        .unwrap();
        assert!(matches!(
            pw_res,
            factory_engine::RestackOutcome::ConflictDetected { .. }
        ));
        let cr_count_after = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .filter(|a| a.change_id.as_deref() == Some("ch-c2") && a.stage_id == "conflict_resolve")
            .count();
        assert_eq!(
            cr_count_after,
            cr_count_before + 1,
            "P0 #1: delayed conflict AFTER pr_review_wait opened MUST queue a new conflict_resolve (never strand behind wait ancestry)!"
        );

        // P1 #1 & P1 #2 PROVEN:
        // (a) Replaying `restack_dependent_changes_after_parent_merge` while child is already `Conflict`
        //     with `merge_verified = true` MUST NOT overwrite `merge_verified`!
        // (b) Startup recovery (`reconcile_queued_v2_harness_attempts`) launching a queued revised
        //     `implement` inside a conflict chain MUST idempotently invalidate `verified` & `resolved_head_sha`!
        let cr_post_id = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .filter(|a| a.change_id.as_deref() == Some("ch-c2") && a.stage_id == "conflict_resolve")
            .max_by_key(|a| a.attempt_no)
            .unwrap()
            .id;
        {
            let s = state.store.lock().unwrap();
            let ctx_key = format!("conflict/repo/{first_repo_id}");
            let mut ctx: factory_engine::ConflictRepoContext = serde_json::from_str(
                &s.list_task_memory_entries(&started.run_id, Some("ch-c2"))
                    .unwrap()
                    .into_iter()
                    .find(|e| e.mem_key == ctx_key)
                    .unwrap()
                    .content,
            )
            .unwrap();
            ctx.merge_verified = true;
            ctx.verified = true;
            ctx.resolved_head_sha = Some("stale-pre-crash-head".into());
            let j = serde_json::to_string(&ctx).unwrap();
            s.upsert_task_memory_entry(&TaskMemoryEntry {
                id: format!("tm-cctx-ch-c2-{first_repo_id}"),
                run_id: started.run_id.clone(),
                change_id: Some("ch-c2".into()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: ctx_key,
                revision: 9,
                content_sha256: "e".repeat(64),
                content: j,
                updated_at_ms: t_ser + 29,
            })
            .unwrap();
        }
        // Replaying parent-merge restack MUST preserve `merge_verified == true`!
        let _ = state
            .engine
            .restack_dependent_changes_after_parent_merge(
                &state.store,
                &started.run_id,
                "ch-p1",
                t_ser + 29,
            )
            .await
            .unwrap();
        {
            let ctx: factory_engine::ConflictRepoContext = serde_json::from_str(
                &state
                    .store
                    .lock()
                    .unwrap()
                    .list_task_memory_entries(&started.run_id, Some("ch-c2"))
                    .unwrap()
                    .into_iter()
                    .find(|e| e.mem_key == format!("conflict/repo/{first_repo_id}"))
                    .unwrap()
                    .content,
            )
            .unwrap();
            assert!(
                ctx.merge_verified,
                "P1 #1: replaying parent-merge restack MUST NOT clobber existing Conflict verification state!"
            );
        }
        // Simulate crash right after queuing revised `implement` BEFORE inline invalidation ->
        // startup recovery (`launch_queued_v2_attempt`) MUST invalidate `verified` & `resolved_head_sha`!
        {
            let s = state.store.lock().unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-c2-crash-rev-imp".into(),
                run_id: started.run_id.clone(),
                change_id: Some("ch-c2".into()),
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Implement".into()),
                attempt_no: 99,
                parent_attempt_id: Some(cr_post_id),
                transition_reason: Some("human:revise".into()),
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("careful-implementer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Queued,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: t_ser + 29,
                ended_at_ms: None,
            })
            .unwrap();
        }
        assert!(
            state
                .engine
                .launch_queued_v2_attempt(&state.store, &started.run_id, "att-c2-crash-rev-imp")
                .await
                .unwrap()
        );
        {
            let ctx: factory_engine::ConflictRepoContext = serde_json::from_str(
                &state
                    .store
                    .lock()
                    .unwrap()
                    .list_task_memory_entries(&started.run_id, Some("ch-c2"))
                    .unwrap()
                    .into_iter()
                    .find(|e| e.mem_key == format!("conflict/repo/{first_repo_id}"))
                    .unwrap()
                    .content,
            )
            .unwrap();
            assert!(
                !ctx.verified && ctx.resolved_head_sha.is_none(),
                "P1 #2: launching recovered revised `implement` MUST idempotently invalidate stale conflict verification!"
            );
        }

        // Prior P1 #5 PROVEN: Late grandchild C3 publishing against an OPEN parent (`ch-c2`) whose
        // `expected_head_sha` already moved ahead of C3's immutable `branch_point_sha` -> `Pending`!
        {
            let s = state.store.lock().unwrap();
            s.upsert_change(&Change {
                id: "ch-c3-late".into(),
                run_id: started.run_id.clone(),
                plan_id: "plan-dual".into(),
                slug: "c3-late".into(),
                title: "Late C3".into(),
                target_repos: vec![first_repo_id.clone()],
                depends_on: vec!["c2".into()],
                acceptance_criteria: vec![],
                workspace: RequirementWorkspace::new(
                    wt_a_child.to_string_lossy(),
                    vec![RepoWorktree {
                        repo_id: first_repo_id.clone(),
                        slug: "svc-a".into(),
                        path: wt_a_child.to_string_lossy().into_owned(),
                        branch: "feat/c3-late".into(),
                        base_ref: "feat/c2".into(),
                    }],
                )
                .unwrap(),
                branch_strategy: BranchStrategy::Stacked,
                status: ChangeStatus::Running,
                current_stage: Some("push_pr".into()),
                review_cycle_count: 0,
                created_at_ms: t_ser + 30,
                updated_at_ms: t_ser + 30,
                merged_at_ms: None,
            })
            .unwrap();
            // Coordinator seeded C3's branch point at C2's OLD head (`c2_a_head`, before C2 resolved!)
            let seed =
                serde_json::json!({ first_repo_id.clone(): ["ch-c2", c2_a_head] }).to_string();
            s.upsert_task_memory_entry(&TaskMemoryEntry {
                id: "tm-c3-seed".into(),
                run_id: started.run_id.clone(),
                change_id: Some("ch-c3-late".into()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: "stack/parent_links".into(),
                revision: 1,
                content_sha256: "d".repeat(64),
                content: seed,
                updated_at_ms: t_ser + 30,
            })
            .unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-c3-late-push".into(),
                run_id: started.run_id.clone(),
                change_id: Some("ch-c3-late".into()),
                stage_id: "push_pr".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Push PR".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("release-operator".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: t_ser + 31,
                ended_at_ms: Some(t_ser + 32),
            })
            .unwrap();
        }
        let c3l_arts = work_root.join("stages/att-c3-late-push/artifacts");
        std::fs::create_dir_all(&c3l_arts).unwrap();
        std::fs::write(
            c3l_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": first_repo_id,
                "branch": "feat/c3-late",
                "base_branch": "feat/c2",
                "pr_number": 909,
                "head_sha": c2_a_head
            }])
            .to_string(),
        )
        .unwrap();
        state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                "att-c3-late-push",
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_change_repo_prs(Some("ch-c3-late"))
                .unwrap()[0]
                .restack_state,
            RestackState::Pending,
            "late grandchild publishing against an already-restacked OPEN parent MUST be marked RestackState::Pending!"
        );

        // --- Test C (P1 #4): `ConflictPolicyMode::HumanGate` creates a real `WaitingForHuman` gate,
        //     and resolving `escalate_intervention` updates BOTH Change AND Run to `NeedsIntervention`! ---
        let hg_wf = r#"id: human-gate-conflict-v2
version: 2
workflow_family: test
delivery:
  branch_strategy: stacked
  conflict_policy:
    mode: human_gate
stages:
  - id: push_pr
    kind: harness
    persona: release-operator
    max_retries: 2
    transitions:
      pass: pr_wait
  - id: pr_wait
    kind: wait
    sensor:
      plugin: pr-sensor
      event_types: [pr_merged]
      poll_interval_secs: 60
      config: {}
    transitions:
      merged_externally: $completed
"#;
        let hg_start: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/requirements/start")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::to_string(&StartRequirementRequest {
                                    project_id: created.project.id.clone(),
                                    title: "HumanGate Conflict Policy".into(),
                                    description: "Verify P1 #2 and P1 #4".into(),
                                    target_repo_ids: vec![repo_a_id.clone()],
                                    work_kind: None,
                                    workflow_yaml: Some(hg_wf.into()),
                                    workflow_id: None,
                                    harness_id: None,
                                    node_id: None,
                                    node_group_id: None,
                                    parent_run_id: None,
                                    workflow_preset: None,
                                    workflow_params: None,
                                })
                                .unwrap(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let hg_ch = state
            .store
            .lock()
            .unwrap()
            .list_changes(Some(&hg_start.run_id), None)
            .unwrap()[0]
            .clone();
        // Create a fresh conflicting worktree `wt_hg` on repo-b (independent of resolved `wt_b_child`)!
        let wt_hg = tmp.join("wt-hg-conflict");
        git(
            &wt_b_main,
            &[
                "worktree",
                "add",
                "-b",
                "feat/hg-c",
                wt_hg.to_str().unwrap(),
                &p1_b_head,
            ],
        );
        std::fs::write(wt_hg.join("shared.txt"), "hg-child-conflict\n").unwrap();
        git(&wt_hg, &["add", "shared.txt"]);
        git(&wt_hg, &["commit", "-m", "hg conflict"]);
        git(&wt_hg, &["push", "-u", "origin", "feat/hg-c"]);
        let hg_head = git(&wt_hg, &["rev-parse", "HEAD"]);
        {
            let s = state.store.lock().unwrap();
            let mut ch = hg_ch.clone();
            ch.status = ChangeStatus::WaitingForExternal;
            ch.current_stage = Some("pr_wait".into());
            ch.target_repos = vec![repo_b_id.clone()];
            ch.workspace = RequirementWorkspace::new(
                wt_hg.to_string_lossy(),
                vec![RepoWorktree {
                    repo_id: repo_b_id.clone(),
                    slug: "svc-b".into(),
                    path: wt_hg.to_string_lossy().into_owned(),
                    branch: "feat/hg-c".into(),
                    base_ref: "feat/p1".into(),
                }],
            )
            .unwrap();
            s.upsert_change(&ch).unwrap();
            for mut att in s.list_stage_attempts(Some(&hg_start.run_id)).unwrap() {
                att.status = StageAttemptStatus::Succeeded;
                att.ended_at_ms = Some(now);
                s.upsert_stage_attempt(&att).unwrap();
            }
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-hg-b".into(),
                run_id: hg_start.run_id.clone(),
                plan_id: ch.plan_id.clone(),
                change_id: ch.id.clone(),
                repo_id: repo_b_id.clone(),
                repo_slug: "svc-b".into(),
                branch: "feat/hg-c".into(),
                base_branch: "feat/p1".into(),
                merge_order: 0,
                pr_number: Some(910),
                pr_url: None,
                expected_head_sha: Some(hg_head.clone()),
                remote_head_sha: Some(hg_head),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: Some(p1_b_head.clone()),
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
        }
        let direct_plugin = factory_plugins::JsonRpcStdioPrPlugin::new(
            "final-pr",
            "node",
            vec![plugin_script.to_string_lossy().into_owned()],
        );
        let hg_cdir = work_root.join("stages/conflict-hg-b");
        let hg_res = factory_engine::restack_change_repo_pr(
            &state.store,
            state.transport.as_ref(),
            &direct_plugin,
            &hg_start.run_id,
            &hg_ch.id,
            &repo_b_id,
            "main",
            "origin/main",
            Some(&hg_cdir),
            chrono::Utc::now().timestamp_millis(),
        )
        .await
        .unwrap();
        assert!(matches!(
            hg_res,
            factory_engine::RestackOutcome::ConflictDetected { .. }
        ));
        let hg_gate = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == hg_start.run_id)
            .expect("ConflictPolicyMode::HumanGate MUST open a real WaitingForHuman gate!");
        assert_eq!(
            app.clone()
                .oneshot(
                    Request::post(format!("/api/gates/{}/resolve", hg_gate.id))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"response":{"transition":"escalate_intervention"}}"#
                        ))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_changes(Some(&hg_start.run_id), None)
                .unwrap()[0]
                .status,
            ChangeStatus::NeedsIntervention,
            "P1 #4: escalating conflict_human_gate MUST update Change status to NeedsIntervention!"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn rfc004_pr2_poll_interval_non_local_node_and_non_passing_push_pr() {
        use std::process::Command;

        let tmp = std::env::temp_dir().join(format!(
            "factory-e2e-v2-poll-node-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let work_root = tmp.join("work");
        let bare = tmp.join("origin.git");
        let repo_dir = tmp.join("repo-api");
        let mem_root = tmp.join("mem");
        std::fs::create_dir_all(&work_root).unwrap();
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::create_dir_all(&mem_root).unwrap();

        let git = |dir: &std::path::Path, args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&bare, &["init", "--bare", "-b", "main"]);
        git(&tmp, &["clone", bare.to_str().unwrap(), "repo-api"]);
        git(&repo_dir, &["config", "user.email", "p@local"]);
        git(&repo_dir, &["config", "user.name", "Poll"]);
        std::fs::write(repo_dir.join("a.txt"), "a\n").unwrap();
        git(&repo_dir, &["add", "."]);
        git(&repo_dir, &["commit", "-m", "init"]);
        git(&repo_dir, &["push", "-u", "origin", "main"]);
        let head = git(&repo_dir, &["rev-parse", "HEAD"]);

        git(&mem_root, &["init", "-b", "main"]);
        git(&mem_root, &["config", "user.email", "p@local"]);
        git(&mem_root, &["config", "user.name", "Poll"]);
        std::fs::write(mem_root.join("README.md"), "# M\n").unwrap();
        git(&mem_root, &["add", "."]);
        git(&mem_root, &["commit", "-m", "m"]);

        let poll_count_file = tmp.join("polls.log");
        let mode_file = tmp.join("mode.txt");
        std::fs::write(&mode_file, "quiet").unwrap();
        let plugin_script = tmp.join("poll-count-plugin.mjs");
        std::fs::write(
            &plugin_script,
            format!(
                r#"import {{ appendFileSync, readFileSync }} from 'node:fs';
const req = JSON.parse(readFileSync(0, 'utf8').trim());
const mode = readFileSync({mf:?}, 'utf8').trim();
if (req.method === 'pr.poll') {{
  appendFileSync({pf:?}, '1\n');
  const p = req.params;
  let events = [];
  let state = 'open';
  let green = false;
  if (mode === 'comment') {{
    events = [{{
      type: 'pr_review_comment',
      change_id: p.change_id,
      repo_id: p.repo_id,
      pr_number: p.pr_number,
      external_event_id: 'c-remote-1',
      head_sha: {h:?},
      author: 'rev',
      body: 'fix',
      path: 'a.txt',
      line: 1,
      ts_ms: Date.now()
    }}];
  }} else if (mode === 'closed') {{
    state = 'closed_without_merge';
    events = [{{
      type: 'pr_closed_without_merge',
      change_id: p.change_id,
      repo_id: p.repo_id,
      pr_number: p.pr_number,
      external_event_id: 'closed-remote-1',
      ts_ms: Date.now()
    }}];
  }} else if (mode === 'merged') {{
    state = 'merged';
    green = true;
    events = [{{
      type: 'pr_merged',
      change_id: p.change_id,
      repo_id: p.repo_id,
      pr_number: p.pr_number,
      external_event_id: 'm-remote-1',
      merged_into_branch: 'main',
      merge_commit_sha: 'mc-remote-1',
      merged_by: 'alice',
      ts_ms: Date.now()
    }}];
  }}
  process.stdout.write(JSON.stringify({{
    jsonrpc: '2.0',
    id: req.id,
    result: {{
      events,
      next_cursor_json: '{{}}',
      live_head_sha: {h:?},
      live_base_branch: 'main',
      live_state: state,
      approved_and_green_for_head_and_base: green
    }}
  }}) + '\n');
}}
"#,
                mf = mode_file.to_string_lossy(),
                pf = poll_count_file.to_string_lossy(),
                h = head
            ),
        )
        .unwrap();

        // Non-local transport NodeId (`worker-eu-1`) to prove zero hardcoded `NodeId::local()`!
        let remote_node_id = NodeId("worker-eu-1".into());
        let store = FactoryStore::open(tmp.join("factory.db")).unwrap();
        let plugin: Arc<dyn factory_plugins::PrSensorPlugin> =
            Arc::new(factory_plugins::JsonRpcStdioPrPlugin::new(
                "poll-count",
                "node",
                vec![plugin_script.to_string_lossy().into_owned()],
            ));
        let state = AppState::new_with_pr_plugin(
            store,
            Arc::new(LocalTransport::new(remote_node_id.clone())),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
            Some(plugin),
        );
        state.ensure_live_defaults().unwrap();
        let app = routes::api_router(state.clone());

        let created: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/projects")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::json!({
                                    "slug": "poll-p",
                                    "name": "Poll P",
                                    "memory_root": mem_root.to_string_lossy(),
                                    "trust_project_pi": false,
                                    "strict_arch_blocking": false,
                                    "repositories": [{
                                        "slug": "api",
                                        "local_path": repo_dir.to_string_lossy(),
                                        "default_branch": "main",
                                        "arch_role": "api"
                                    }]
                                })
                                .to_string(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let repo_id = created.repositories[0].id.clone();

        // Start custom 45s-interval variant of `feature-sdlc-v2` (non-default interval proving pinned
        // `poll_interval_secs: 45` is honored rather than the 90s fallback — P2!)
        let wf_45s = factory_engine::FEATURE_SDLC_V2_YAML
            .replace("poll_interval_secs: 90", "poll_interval_secs: 45");
        let started: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/requirements/start")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::to_string(&StartRequirementRequest {
                                    project_id: created.project.id.clone(),
                                    title: "Poll Interval & Remote Node".into(),
                                    description: "Verify 45s throttling & remote node_id".into(),
                                    target_repo_ids: vec![repo_id.clone()],
                                    work_kind: None,
                                    workflow_yaml: Some(wf_45s),
                                    workflow_id: None,
                                    harness_id: None,
                                    node_id: None,
                                    node_group_id: None,
                                    parent_run_id: None,
                                    workflow_preset: None,
                                    workflow_params: None,
                                })
                                .unwrap(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();

        let t0 = chrono::Utc::now().timestamp_millis() + 1_000;
        {
            let s = state.store.lock().unwrap();
            s.upsert_node(&Node {
                id: remote_node_id.clone(),
                label: "EU Worker 1".into(),
                transport_kind: TransportKind::Ssh,
                mux_kind: MuxKind::Rex,
                ssh_host: Some("worker-eu-1.internal".into()),
                work_root: work_root.to_string_lossy().into_owned(),
                projects_root: None,
                max_concurrent_stages: None,
                provided_harnesses: vec![],
                health: NodeHealth {
                    status: NodeStatus::Online,
                    message: None,
                    git_available: true,
                    mux_available: true,
                    harness_available: true,
                    checked_at_ms: t0,
                },
            })
            .unwrap();
            s.upsert_plan(&Plan {
                id: "plan-pn".into(),
                run_id: started.run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "pn".into(),
                plan_yaml: format!(
                    "plan_version: 1\nsummary: pn\nchanges:\n  - id: c1\n    title: C1\n    target_repos: [\"{repo_id}\"]\n"
                ),
                delivery_override_json: None,
                created_at_ms: t0,
                approved_at_ms: Some(t0),
            })
            .unwrap();
            s.upsert_change(&Change {
                id: "ch-pn-1".into(),
                run_id: started.run_id.clone(),
                plan_id: "plan-pn".into(),
                slug: "c1".into(),
                title: "C1".into(),
                target_repos: vec![repo_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: RequirementWorkspace::new(
                    repo_dir.to_string_lossy(),
                    vec![RepoWorktree {
                        repo_id: repo_id.clone(),
                        slug: "api".into(),
                        path: repo_dir.to_string_lossy().into_owned(),
                        branch: "feat/c1".into(),
                        base_ref: "main".into(),
                    }],
                )
                .unwrap(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::WaitingForExternal,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: t0,
                updated_at_ms: t0,
                merged_at_ms: None,
            })
            .unwrap();
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-pn-1".into(),
                run_id: started.run_id.clone(),
                plan_id: "plan-pn".into(),
                change_id: "ch-pn-1".into(),
                repo_id: repo_id.clone(),
                repo_slug: "api".into(),
                branch: "feat/c1".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(42),
                pr_url: None,
                expected_head_sha: Some(head.clone()),
                remote_head_sha: Some(head.clone()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: t0,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
            s.open_wait_stage_and_external_wait_atomic(
                &StageAttempt {
                    id: "att-pn-wait-1".into(),
                    run_id: started.run_id.clone(),
                    change_id: Some("ch-pn-1".into()),
                    stage_id: "pr_review_wait".into(),
                    stage_kind: StageKind::Wait,
                    board_column: SemanticBoardColumn::PrAndMerge,
                    stage_label: Some("PR Wait".into()),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    transition_reason: None,
                    node_id: None,
                    harness_id: None,
                    persona_id: None,
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::WaitingForExternal,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: t0,
                    ended_at_ms: None,
                },
                &ExternalWait {
                    id: "wait-pn-1".into(),
                    run_id: started.run_id.clone(),
                    attempt_id: "att-pn-wait-1".into(),
                    plugin_id: "poll-count".into(),
                    status: ExternalWaitStatus::Pending,
                    sensor_config_json: r#"{"poll_interval_secs":90}"#.into(),
                    created_at_ms: t0,
                    resolved_at_ms: None,
                    consumed_at_ms: None,
                },
                t0,
            )
            .unwrap();
        }

        let poll_count = || {
            std::fs::read_to_string(&poll_count_file)
                .map(|s| s.lines().count())
                .unwrap_or(0)
        };

        // 1. P1 #1 & P2 PROVEN: Non-default 45s interval — poll at t0 -> 1 call; ticks at t0+2s
        //    and t0+44.999s -> STILL 1 call; tick at t0+45s -> 2nd call executes!
        assert_eq!(
            state
                .engine
                .poll_external_waits_for_run(&state.store, &started.run_id, t0)
                .await
                .unwrap(),
            0
        );
        assert_eq!(poll_count(), 1);
        let _ = state
            .engine
            .poll_external_waits_for_run(&state.store, &started.run_id, t0 + 2_000)
            .await
            .unwrap();
        let _ = state
            .engine
            .poll_external_waits_for_run(&state.store, &started.run_id, t0 + 44_999)
            .await
            .unwrap();
        assert_eq!(
            poll_count(),
            1,
            "P1 #1: repeated ticks before pinned 45s poll_interval_secs MUST NOT invoke sensor plugin!"
        );

        // 2. P1 #2 (Part A): At t0+45s, `review_comment` fires -> Change-scoped `implement` successor
        //    MUST persist `node_id == Some("worker-eu-1")` (NOT `NodeId::local()`)!
        std::fs::write(&mode_file, "comment").unwrap();
        assert_eq!(
            state
                .engine
                .poll_external_waits_for_run(&state.store, &started.run_id, t0 + 45_000)
                .await
                .unwrap(),
            1
        );
        assert_eq!(poll_count(), 2);
        let imp_att = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "implement")
            .expect("sensor review_comment must create implement successor");
        assert_eq!(
            imp_att.node_id,
            Some(remote_node_id.clone()),
            "P1 #2: Change-scoped sensor successor MUST use configured transport node_id!"
        );

        // 3. P2: Non-passing `push_pr` (`NeedsHuman`) emitting `pr-result.json` with a rogue head
        //    MUST NOT overwrite `pr-pn-1`'s `expected_head_sha`!
        let bad_push_ts = t0 + 100_000;
        {
            let s = state.store.lock().unwrap();
            s.upsert_stage_attempt(&StageAttempt {
                id: "att-pn-bad-push".into(),
                run_id: started.run_id.clone(),
                change_id: Some("ch-pn-1".into()),
                stage_id: "push_pr".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Push PR".into()),
                attempt_no: 1,
                parent_attempt_id: Some(imp_att.id),
                transition_reason: None,
                node_id: Some(remote_node_id.clone()),
                harness_id: None,
                persona_id: Some("release-operator".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::WaitingForHuman,
                verdict: Some(StageVerdict::NeedsHuman),
                outcome_transition: Some("needs_human".into()),
                intervention_reason: None,
                started_at_ms: bad_push_ts,
                ended_at_ms: Some(bad_push_ts + 1),
            })
            .unwrap();
        }
        let bad_arts = work_root.join("stages/att-pn-bad-push/artifacts");
        std::fs::create_dir_all(&bad_arts).unwrap();
        std::fs::write(
            bad_arts.join("pr-result.json"),
            serde_json::json!([{
                "repo_id": repo_id,
                "branch": "feat/c1",
                "base_branch": "main",
                "pr_number": 42,
                "head_sha": "rogue-head-from-non-passing-push"
            }])
            .to_string(),
        )
        .unwrap();
        let _ = state
            .engine
            .advance_after_stage_completion(
                &state.store,
                &started.run_id,
                "att-pn-bad-push",
                None,
                None,
                None,
            )
            .await;
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_change_repo_prs(Some("ch-pn-1"))
                .unwrap()[0]
                .expected_head_sha
                .as_deref(),
            Some(head.as_str()),
            "P2: non-passing push_pr MUST NOT mutate coordinator-owned PR head!"
        );

        // 4. P1 #2 (Part B): Outer `all_merged -> doc` successor from `merged_externally` MUST ALSO
        //    persist `node_id == Some("worker-eu-1")`!
        let w2_ts = bad_push_ts + 10;
        {
            let s = state.store.lock().unwrap();
            s.open_wait_stage_and_external_wait_atomic(
                &StageAttempt {
                    id: "att-pn-wait-2".into(),
                    run_id: started.run_id.clone(),
                    change_id: Some("ch-pn-1".into()),
                    stage_id: "pr_review_wait".into(),
                    stage_kind: StageKind::Wait,
                    board_column: SemanticBoardColumn::PrAndMerge,
                    stage_label: Some("PR Wait".into()),
                    attempt_no: 2,
                    parent_attempt_id: None,
                    transition_reason: None,
                    node_id: None,
                    harness_id: None,
                    persona_id: None,
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::WaitingForExternal,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: w2_ts,
                    ended_at_ms: None,
                },
                &ExternalWait {
                    id: "wait-pn-2".into(),
                    run_id: started.run_id.clone(),
                    attempt_id: "att-pn-wait-2".into(),
                    plugin_id: "poll-count".into(),
                    status: ExternalWaitStatus::Pending,
                    sensor_config_json: r#"{"poll_interval_secs":90}"#.into(),
                    created_at_ms: w2_ts,
                    resolved_at_ms: None,
                    consumed_at_ms: None,
                },
                w2_ts,
            )
            .unwrap();
        }
        std::fs::write(&mode_file, "merged").unwrap();
        assert_eq!(
            state
                .engine
                .poll_external_waits_for_run(&state.store, &started.run_id, w2_ts + 1)
                .await
                .unwrap(),
            1
        );
        let doc_att = state
            .store
            .lock()
            .unwrap()
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "doc")
            .expect("merged_externally on final Change must create outer `doc` successor");
        assert_eq!(
            doc_att.node_id,
            Some(remote_node_id.clone()),
            "P1 #2: outer `all_merged` sensor successor MUST use configured transport node_id!"
        );

        // 5. P1 (`closed_without_merge -> $needs_intervention` atomic consumption & zero re-poll!):
        let closed_start: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(
                app.clone()
                    .oneshot(
                        Request::post("/api/requirements/start")
                            .header("content-type", "application/json")
                            .body(Body::from(
                                serde_json::to_string(&StartRequirementRequest {
                                    project_id: created.project.id.clone(),
                                    title: "Closed PR Atomic Consumption".into(),
                                    description: "Verify closed_without_merge consumes wait once"
                                        .into(),
                                    target_repo_ids: vec![repo_id.clone()],
                                    work_kind: None,
                                    workflow_yaml: Some(
                                        factory_engine::FEATURE_SDLC_V2_YAML.into(),
                                    ),
                                    workflow_id: None,
                                    harness_id: None,
                                    node_id: None,
                                    node_group_id: None,
                                    parent_run_id: None,
                                    workflow_preset: None,
                                    workflow_params: None,
                                })
                                .unwrap(),
                            ))
                            .unwrap(),
                    )
                    .await
                    .unwrap()
                    .into_body(),
                usize::MAX,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        let ct = w2_ts + 1_000;
        {
            let s = state.store.lock().unwrap();
            s.upsert_plan(&Plan {
                id: "plan-cl".into(),
                run_id: closed_start.run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "cl".into(),
                plan_yaml: format!(
                    "plan_version: 1\nsummary: cl\nchanges:\n  - id: cl1\n    title: CL1\n    target_repos: [\"{repo_id}\"]\n"
                ),
                delivery_override_json: None,
                created_at_ms: ct,
                approved_at_ms: Some(ct),
            })
            .unwrap();
            s.upsert_change(&Change {
                id: "ch-cl-1".into(),
                run_id: closed_start.run_id.clone(),
                plan_id: "plan-cl".into(),
                slug: "cl1".into(),
                title: "CL1".into(),
                target_repos: vec![repo_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: RequirementWorkspace::new(
                    repo_dir.to_string_lossy(),
                    vec![RepoWorktree {
                        repo_id: repo_id.clone(),
                        slug: "api".into(),
                        path: repo_dir.to_string_lossy().into_owned(),
                        branch: "feat/cl1".into(),
                        base_ref: "main".into(),
                    }],
                )
                .unwrap(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::WaitingForExternal,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: ct,
                updated_at_ms: ct,
                merged_at_ms: None,
            })
            .unwrap();
            s.upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-cl-1".into(),
                run_id: closed_start.run_id.clone(),
                plan_id: "plan-cl".into(),
                change_id: "ch-cl-1".into(),
                repo_id: repo_id.clone(),
                repo_slug: "api".into(),
                branch: "feat/cl1".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(43),
                pr_url: None,
                expected_head_sha: Some(head.clone()),
                remote_head_sha: Some(head),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: ct,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
            s.open_wait_stage_and_external_wait_atomic(
                &StageAttempt {
                    id: "att-cl-wait-1".into(),
                    run_id: closed_start.run_id.clone(),
                    change_id: Some("ch-cl-1".into()),
                    stage_id: "pr_review_wait".into(),
                    stage_kind: StageKind::Wait,
                    board_column: SemanticBoardColumn::PrAndMerge,
                    stage_label: Some("PR Wait".into()),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    transition_reason: None,
                    node_id: None,
                    harness_id: None,
                    persona_id: None,
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::WaitingForExternal,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: ct,
                    ended_at_ms: None,
                },
                &ExternalWait {
                    id: "wait-cl-1".into(),
                    run_id: closed_start.run_id.clone(),
                    attempt_id: "att-cl-wait-1".into(),
                    plugin_id: "poll-count".into(),
                    status: ExternalWaitStatus::Pending,
                    sensor_config_json: r#"{"poll_interval_secs":90}"#.into(),
                    created_at_ms: ct,
                    resolved_at_ms: None,
                    consumed_at_ms: None,
                },
                ct,
            )
            .unwrap();
        }
        std::fs::write(&mode_file, "closed").unwrap();
        let before_closed_polls = poll_count();
        assert_eq!(
            state
                .engine
                .poll_external_waits_for_run(&state.store, &closed_start.run_id, ct + 1)
                .await
                .unwrap(),
            1
        );
        assert_eq!(poll_count(), before_closed_polls + 1);
        {
            let s = state.store.lock().unwrap();
            assert_eq!(
                s.list_changes(Some(&closed_start.run_id), None).unwrap()[0].status,
                ChangeStatus::NeedsIntervention
            );
            assert_eq!(
                s.list_runs()
                    .unwrap()
                    .into_iter()
                    .find(|r| r.id == closed_start.run_id)
                    .unwrap()
                    .status,
                RunStatus::NeedsIntervention
            );
            assert!(
                s.list_external_waits(Some(&closed_start.run_id), true)
                    .unwrap()
                    .is_empty(),
                "escalated wait MUST be consumed atomically (no longer pending)!"
            );
            assert!(
                !s.is_attempt_current_and_unconsumed(&closed_start.run_id, "att-cl-wait-1")
                    .unwrap(),
                "escalated wait attempt MUST be consumed atomically!"
            );
            assert!(
                s.list_unconsumed_external_events_for_pr("poll-count", &repo_id, 43)
                    .unwrap()
                    .is_empty(),
                "triggering PrClosedWithoutMerge ledger entry MUST be consumed atomically!"
            );
        }
        assert_eq!(
            state
                .engine
                .poll_external_waits_for_run(&state.store, &closed_start.run_id, ct + 2_000)
                .await
                .unwrap(),
            0
        );
        drop(app);
        drop(state);
        let state_reopened = AppState::new_with_pr_plugin(
            FactoryStore::open(tmp.join("factory.db")).unwrap(),
            Arc::new(LocalTransport::new(remote_node_id)),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
            Some(Arc::new(factory_plugins::JsonRpcStdioPrPlugin::new(
                "poll-count",
                "node",
                vec![plugin_script.to_string_lossy().into_owned()],
            ))),
        );
        assert_eq!(
            state_reopened
                .engine
                .poll_external_waits_for_run(
                    &state_reopened.store,
                    &closed_start.run_id,
                    ct + 100_000
                )
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            poll_count(),
            before_closed_polls + 1,
            "escalated closed_without_merge wait MUST NEVER invoke the plugin again even after engine restart!"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn m1b_persona_crud_validation_conflict_and_in_use_guards() {
        let store = FactoryStore::open_in_memory().unwrap();
        factory_store::demo::seed_demo(&store).unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::new(NodeId::local())),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            std::env::temp_dir().join("factory-persona-crud-test"),
            true,
        );
        let app = build_app(state.clone());

        // 0. P0-1: Browser CORS preflight must allow PUT & DELETE from supported Vite origins
        for method in ["PUT", "DELETE"] {
            let preflight = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("OPTIONS")
                        .uri("/api/personas/security-auditor")
                        .header("origin", "http://localhost:5173")
                        .header("access-control-request-method", method)
                        .header("access-control-request-headers", "content-type")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(preflight.status(), StatusCode::OK);
            let allowed = preflight
                .headers()
                .get("access-control-allow-methods")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            assert!(
                allowed.contains(method),
                "CORS preflight must allow {method}, got `{allowed}`"
            );
        }

        // 1. Seeded demo includes merge-verifier, docs-curator, all 6 memory dims, and 2 awareness events
        let snap_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/state")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(snap_resp.status(), StatusCode::OK);
        let snap: FactorySnapshot = serde_json::from_slice(
            &axum::body::to_bytes(snap_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(snap.personas.iter().any(|p| p.id == "merge-verifier"));
        assert!(snap.personas.iter().any(|p| p.id == "docs-curator"));
        assert_eq!(snap.memory_awareness_events.len(), 2);
        assert!(
            snap.memory_docs
                .iter()
                .any(|d| d.source_kind == MemorySourceKind::InRepo)
        );

        // 2. POST /api/personas creates a new custom persona
        let custom = ResolvedPersona {
            id: "security-auditor".into(),
            name: "Security Auditor".into(),
            role: "Audit auth boundaries and SSRF guards".into(),
            system_instructions: "Verify zero inbound network assumptions.".into(),
            models: vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::High,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(3.25),
            skills: vec!["threat-model".into()],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist {
                servers: vec![McpServerSpec {
                    name: "sec-ro".into(),
                    command: None,
                    args: vec![],
                    url: Some("https://mcp.internal.local/sec".into()),
                    env_passthrough: vec!["SEC_AUDIT_TOKEN".into()],
                }],
            },
        };
        let create_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&custom).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create_resp.status(), StatusCode::OK);
        let created: PersonaActionResponse = serde_json::from_slice(
            &axum::body::to_bytes(create_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(created.ok);
        assert_eq!(created.persona.id, "security-auditor");

        // 3. Duplicate POST returns 409 Conflict
        let dup_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&custom).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dup_resp.status(), StatusCode::CONFLICT);

        // 4. Invalid skill path traversal rejected with 400 Bad Request
        let mut bad_skill = custom.clone();
        bad_skill.id = "bad-skill-persona".into();
        bad_skill.skills = vec!["../escape".into()];
        let bad_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&bad_skill).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        // 5. PUT /api/personas/{id} updates existing persona; mismatched id returns 400; unknown returns 404
        let mut updated_payload = custom.clone();
        updated_payload.stage_budget_cap_usd = Some(4.00);
        let put_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/personas/security-auditor")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&updated_payload).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(put_resp.status(), StatusCode::OK);
        let put_body: PersonaActionResponse = serde_json::from_slice(
            &axum::body::to_bytes(put_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(put_body.persona.stage_budget_cap_usd, Some(4.00));

        let mismatch_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/personas/other-id")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&updated_payload).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(mismatch_resp.status(), StatusCode::BAD_REQUEST);

        let mut missing_payload = custom.clone();
        missing_payload.id = "does-not-exist".into();
        let not_found_put = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/personas/does-not-exist")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&missing_payload).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(not_found_put.status(), StatusCode::NOT_FOUND);

        // 6. P1-1: Built-in personas (even unreferenced `docs-curator`) are protected with 409 Conflict
        let builtin_del = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/personas/docs-curator")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(builtin_del.status(), StatusCode::CONFLICT);

        // Referenced persona (`merge-verifier`, used by att-gw-sdk-mv-1) also returns 409 Conflict
        let in_use_del = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/personas/merge-verifier")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(in_use_del.status(), StatusCode::CONFLICT);

        // P2-1 & P2-2: Reject single-dot skill, both command+url, invalid URL host, and url+args
        let mut dot_skill = custom.clone();
        dot_skill.id = "dot-skill-p".into();
        dot_skill.skills = vec![".".into()];
        let dot_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&dot_skill).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dot_resp.status(), StatusCode::BAD_REQUEST);

        let mut both_transport = custom.clone();
        both_transport.id = "both-transport-p".into();
        both_transport.mcp_allowlist.servers[0].command = Some("npx".into());
        let both_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&both_transport).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(both_resp.status(), StatusCode::BAD_REQUEST);

        for bad_url in [
            "https://",
            "https://[not-an-ip]/",
            "https://example.com:80:90/",
            "https://example.com:+80/",
        ] {
            let mut bad_url_p = custom.clone();
            bad_url_p.id = "bad-url-p".into();
            bad_url_p.mcp_allowlist.servers[0].url = Some(bad_url.into());
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/personas")
                        .header("content-type", "application/json")
                        .body(Body::from(serde_json::to_vec(&bad_url_p).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "expected 400 for malformed MCP URL `{bad_url}`"
            );
        }

        // P2-6: Reject comma in skill identifier and slash in model.provider
        let mut comma_skill = custom.clone();
        comma_skill.id = "comma-skill-p".into();
        comma_skill.skills = vec!["audit,review".into()];
        let comma_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&comma_skill).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(comma_resp.status(), StatusCode::BAD_REQUEST);

        let mut slash_provider = custom.clone();
        slash_provider.id = "slash-provider-p".into();
        slash_provider.models[0].provider = "org/openai".into();
        let slash_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&slash_provider).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(slash_resp.status(), StatusCode::BAD_REQUEST);

        // P2-8: Structurally invalid JSON returns 400 with structured `{ error, code: "bad_request" }`
        let bad_json_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"id":"x","name":"X","role":"R","system_instructions":"","models":[{"provider":"openai","id":"m","thinking":"ultra_invalid"}],"max_transient_errors_before_failover":-1,"stage_budget_cap_usd":null,"skills":[],"extensions":[],"mcp_allowlist":{"servers":[]}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_json_resp.status(), StatusCode::BAD_REQUEST);
        let bad_json_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(bad_json_resp.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(bad_json_body["code"], "bad_request");
        assert!(
            bad_json_body["error"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );

        // 7. DELETE unreferenced custom persona succeeds; second DELETE returns 404 Not Found
        let del_ok = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/personas/security-auditor")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_ok.status(), StatusCode::OK);
        let del_body: DeletePersonaResponse = serde_json::from_slice(
            &axum::body::to_bytes(del_ok.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(del_body.id, "security-auditor");

        // P1-2: Interleaved launch referencing a just-deleted persona fails atomically inside persist_launch_intent
        {
            let store = state.store.lock().unwrap();
            let race_proj = Project {
                id: "proj-race".into(),
                slug: "race".into(),
                name: "Race".into(),
                workflow_id: "default-sdlc-v1".into(),
                memory_root: "/tmp/race-mem".into(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 1,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            };
            let race_repo = Repository {
                id: "repo-race".into(),
                project_id: "proj-race".into(),
                slug: "race".into(),
                git_url: None,
                rel_path: None,
                local_path: "/tmp/race-repo".into(),
                default_branch: "main".into(),
                arch_role: "service".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            };
            let race_ws = RequirementWorkspace::new(
                "/tmp/race-repo",
                vec![RepoWorktree {
                    repo_id: "repo-race".into(),
                    slug: "race".into(),
                    path: "/tmp/race-repo".into(),
                    branch: "main".into(),
                    base_ref: "main".into(),
                }],
            )
            .unwrap();
            let race_req = Requirement {
                ephemeral: false,
                id: "req-race".into(),
                project_id: "proj-race".into(),
                slug: "race".into(),
                title: "Race".into(),
                description: "Race".into(),
                target_repo_ids: vec!["repo-race".into()],
                workflow_family: "feature-sdlc".into(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: Default::default(),
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: None,
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: 1,
                preferred_workflow_params: Default::default(),
            };
            let race_run = Run {
                ephemeral: false,
                id: "run-race".into(),
                requirement_id: "req-race".into(),
                workflow_id: "default-sdlc-v1".into(),
                workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
                auto_merge_when_green: false,
                harness_id: DEFAULT_HARNESS_ID.into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: None,
                status: RunStatus::Running,
                current_stage: "implement".into(),
                intervention_reason: None,
                workspace: race_ws,
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: 1,
                updated_at_ms: 1,
                workflow_params: Default::default(),
                pinned_delivery_modes: Default::default(),
            };
            let race_att = StageAttempt {
                id: "att-race-dangling".into(),
                run_id: "run-race".into(),
                change_id: None,
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: None,
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: None,
                persona_id: Some("security-auditor".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Running,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: 1,
                ended_at_ms: None,
            };
            let err = store
                .persist_launch_intent(&race_proj, &race_repo, &race_req, &race_run, &race_att)
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    factory_store::StoreError::NotFound {
                        entity: "persona",
                        ..
                    }
                ),
                "expected persona NotFound error on interleaved delete, got {err:?}"
            );

            // P1-2 (v2 path): persist_requirement_start_v2_atomic rolls back Requirement, Run, Plan & Change!
            store.upsert_project(&race_proj).unwrap();
            let v2_plan = Plan {
                id: "plan-race-v2".into(),
                run_id: "run-race".into(),
                version: 1,
                implicit: true,
                status: PlanStatus::Active,
                summary: "Race".into(),
                plan_yaml: "plan_version: 1\nsummary: Race\nchanges: []\n".into(),
                delivery_override_json: None,
                created_at_ms: 1,
                approved_at_ms: Some(1),
            };
            let v2_change = Change {
                id: "ch-race-v2".into(),
                run_id: "run-race".into(),
                plan_id: "plan-race-v2".into(),
                slug: "default".into(),
                title: "Race".into(),
                target_repos: vec!["repo-race".into()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: race_run.workspace.clone(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::Running,
                current_stage: Some("implement".into()),
                review_cycle_count: 0,
                created_at_ms: 1,
                updated_at_ms: 1,
                merged_at_ms: None,
            };
            let v2_err = store
                .persist_requirement_start_v2_atomic(
                    &race_req,
                    &race_run,
                    Some((&v2_plan, &v2_change)),
                    &race_att,
                    None,
                    None,
                    1,
                )
                .unwrap_err();
            assert!(
                matches!(
                    v2_err,
                    factory_store::StoreError::NotFound {
                        entity: "persona",
                        ..
                    }
                ),
                "expected persona NotFound on v2 atomic start, got {v2_err:?}"
            );
            assert!(
                !store
                    .list_requirements()
                    .unwrap()
                    .iter()
                    .any(|r| r.id == "req-race"),
                "rolled-back v2 start must leave zero partial Requirement rows"
            );
            assert!(
                !store
                    .list_runs()
                    .unwrap()
                    .iter()
                    .any(|r| r.id == "run-race"),
                "rolled-back v2 start must leave zero partial Run rows"
            );
            assert!(
                store.list_plans(Some("run-race")).unwrap().is_empty(),
                "rolled-back v2 start must leave zero partial Plan rows"
            );
            assert!(
                store
                    .list_changes(Some("run-race"), None)
                    .unwrap()
                    .is_empty(),
                "rolled-back v2 start must leave zero partial Change rows"
            );
        }

        let del_again = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/personas/security-auditor")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_again.status(), StatusCode::NOT_FOUND);

        // P2-4: --demo awareness revert transitions Indexed -> Reverted, second revert returns 409 Conflict
        let rev_ok = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/memory/awareness/aware-mv-01/revert")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rev_ok.status(), StatusCode::OK);
        let rev_body: MemoryAwarenessActionResponse = serde_json::from_slice(
            &axum::body::to_bytes(rev_ok.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(rev_body.event.status, MemoryAwarenessStatus::Reverted);
        assert!(rev_body.event.revert_commit_sha.is_some());

        let rev_again = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/memory/awareness/aware-mv-01/revert")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rev_again.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn rfc005_web_assets_embedded_disk_spa_api_isolation_and_traversal_guards() {
        static TEST_TABLE: &[(&str, &[u8])] = &[
            ("_app/immutable/app.js", b"console.log('factory');"),
            ("index.html", b"<!doctype html><title>Factory</title>"),
        ];

        let store = FactoryStore::open_in_memory().unwrap();
        factory_store::demo::seed_demo(&store).unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::new(NodeId::local())),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            std::env::temp_dir().join("factory-web-assets-test"),
            true,
        );
        let app = build_app_with_web(state.clone(), WebAssetsConfig::StaticTable(TEST_TABLE));

        // 1. Root & extensionless SPA routes serve index.html with no-cache + nosniff
        for uri in ["/", "/hub", "/runs/run-atlas-stacked-v2"] {
            let resp = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "expected 200 for {uri}");
            assert_eq!(
                resp.headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
                Some("text/html; charset=utf-8")
            );
            assert_eq!(
                resp.headers()
                    .get(header::CACHE_CONTROL)
                    .and_then(|v| v.to_str().ok()),
                Some("no-cache")
            );
            assert_eq!(
                resp.headers()
                    .get(header::X_CONTENT_TYPE_OPTIONS)
                    .and_then(|v| v.to_str().ok()),
                Some("nosniff")
            );
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            assert!(String::from_utf8_lossy(&bytes).contains("<title>Factory</title>"));
        }

        // 2. Immutable asset serves with JS MIME + immutable cache header
        let js_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/_app/immutable/app.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(js_resp.status(), StatusCode::OK);
        assert_eq!(
            js_resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/javascript; charset=utf-8")
        );
        assert!(
            js_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains("immutable"))
        );

        // 3. Missing asset with file extension returns 404 (never index.html!)
        let missing_js = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/_app/immutable/missing.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(missing_js.status(), StatusCode::NOT_FOUND);

        // 4. Unknown /api/* route returns structured JSON 404 (NEVER SPA HTML!)
        let api_404 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/does-not-exist")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(api_404.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            api_404
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let api_body: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(api_404.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(api_body["code"], "not_found");

        // 5. Existing /api/health still routes cleanly ahead of fallback
        let health = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);

        // 6. HEAD returns 200 with empty body; POST on UI route returns 405
        let head_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("HEAD")
                    .uri("/")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(head_resp.status(), StatusCode::OK);
        assert!(
            axum::body::to_bytes(head_resp.into_body(), usize::MAX)
                .await
                .unwrap()
                .is_empty()
        );

        let post_ui = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/hub")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(post_ui.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            post_ui
                .headers()
                .get(header::ALLOW)
                .and_then(|v| v.to_str().ok()),
            Some("GET, HEAD"),
            "405 on static UI fallback must include Allow: GET, HEAD"
        );

        // 6b. Disabled-build HEAD preserves exact GET Content-Length (P2 #7)
        let disabled_app = build_app_with_web(state.clone(), WebAssetsConfig::Disabled);
        let dis_get = disabled_app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let dis_get_len = axum::body::to_bytes(dis_get.into_body(), usize::MAX)
            .await
            .unwrap()
            .len();
        let dis_head = disabled_app
            .oneshot(
                Request::builder()
                    .method("HEAD")
                    .uri("/")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dis_head.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            dis_head
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some(dis_get_len.to_string().as_str())
        );
        assert!(
            axum::body::to_bytes(dis_head.into_body(), usize::MAX)
                .await
                .unwrap()
                .is_empty()
        );

        // 7. Literal traversal, encoded traversal (%2e%2e), encoded slash (%2f), and malformed %ZZ rejected with 400
        for bad_uri in [
            "/../etc/passwd",
            "/%2e%2e/etc/passwd",
            "/a%2fb.js",
            "/%ZZbad.js",
            "/trunc%2",
        ] {
            let resp = app
                .clone()
                .oneshot(Request::builder().uri(bad_uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "expected 400 for malformed/traversal URI `{bad_uri}`"
            );
        }

        // 8. On-disk --web-dir serving (incl. percent-encoded filename & HEAD metadata-only) + symlink escape rejection
        let tmp = std::env::temp_dir().join(format!("factory-web-disk-{}", uuid::Uuid::new_v4()));
        let web_dir = tmp.join("web");
        let outside = tmp.join("secret.txt");
        std::fs::create_dir_all(&web_dir).unwrap();
        std::fs::write(web_dir.join("index.html"), "<html>DiskUI</html>").unwrap();
        std::fs::write(web_dir.join("hello world.js"), "export const x = 1;").unwrap();
        std::fs::write(&outside, "TOP_SECRET").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, web_dir.join("escape.txt")).unwrap();

        let disk_app = build_app_with_web(state.clone(), WebAssetsConfig::Disk(web_dir.clone()));
        let encoded_js = disk_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/hello%20world.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(encoded_js.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(encoded_js.into_body(), usize::MAX)
                .await
                .unwrap()
                .as_ref(),
            b"export const x = 1;"
        );
        let encoded_head = disk_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("HEAD")
                    .uri("/hello%20world.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(encoded_head.status(), StatusCode::OK);
        assert_eq!(
            encoded_head
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok()),
            Some("19")
        );
        assert!(
            axum::body::to_bytes(encoded_head.into_body(), usize::MAX)
                .await
                .unwrap()
                .is_empty()
        );
        let ok_disk = disk_app
            .clone()
            .oneshot(Request::builder().uri("/hub").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(ok_disk.status(), StatusCode::OK);
        assert!(
            String::from_utf8_lossy(
                &axum::body::to_bytes(ok_disk.into_body(), usize::MAX)
                    .await
                    .unwrap()
            )
            .contains("DiskUI")
        );

        #[cfg(unix)]
        {
            let escaped = disk_app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/escape.txt")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                escaped.status(),
                StatusCode::NOT_FOUND,
                "symlink escaping --web-dir MUST be rejected"
            );
        }

        // 9. When compiled with `--features embed-web`, real `web/build` index.html is embedded!
        #[cfg(feature = "embed-web")]
        {
            let emb_app = build_app(state);
            let emb_resp = emb_app
                .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(emb_resp.status(), StatusCode::OK);
            let html = String::from_utf8_lossy(
                &axum::body::to_bytes(emb_resp.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .into_owned();
            assert!(html.contains("aifragments-factory"));
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rfc005_cli_plugin_forwarding_validation_and_log_tailer_edge_cases() {
        use clap::Parser;
        use std::io::Write;

        #[derive(Debug, Parser)]
        struct TestFactorydCli {
            #[command(subcommand)]
            cmd: cli::DaemonCommand,
        }

        #[derive(Debug, Parser)]
        struct TestUnifiedCli {
            #[command(subcommand)]
            top: TestTop,
        }
        #[derive(Debug, clap::Subcommand)]
        enum TestTop {
            Daemon {
                #[command(subcommand)]
                cmd: cli::DaemonCommand,
            },
        }

        // 1. P2 #6: Orphaned --pr-plugin-arg / --pr-plugin-id rejected by Clap; blank --pr-plugin rejected!
        assert!(
            TestFactorydCli::try_parse_from(["factoryd", "run", "--pr-plugin-arg", "foo.mjs"])
                .is_err()
        );
        assert!(
            TestFactorydCli::try_parse_from(["factoryd", "start", "--pr-plugin-id", "gh"]).is_err()
        );
        let blank_parsed =
            TestFactorydCli::try_parse_from(["factoryd", "run", "--pr-plugin", "   "]).unwrap();
        let cli::DaemonCommand::Run(blank_args) = blank_parsed.cmd else {
            unreachable!()
        };
        assert!(cli::resolve_pr_plugin_from_args(&blank_args).is_err());

        // 2. P1 #2 & P2 #9: Background argv preserves hyphen-prefixed args, spaces, repeated args, and subcommand prefix!
        let opts_standalone = lifecycle::StartBackgroundOptions {
            bind: "127.0.0.1:4170".parse().unwrap(),
            config_dir: None,
            db: None,
            work_root: None,
            web_dir: None,
            pr_plugin: Some("node".into()),
            pr_plugin_args: vec![
                "--no-warnings".into(),
                "path with spaces/plugin.mjs".into(),
                "-v".into(),
            ],
            pr_plugin_id: Some("github".into()),
            demo: true,
            pid_file: std::path::PathBuf::from("/tmp/p.pid"),
            log_file: std::path::PathBuf::from("/tmp/p.log"),
            subcommand_prefix: vec![],
            startup_timeout: std::time::Duration::from_secs(5),
        };
        let mut standalone_argv = vec![std::ffi::OsString::from("factoryd")];
        standalone_argv.extend(lifecycle::build_background_args(&opts_standalone));
        let parsed_standalone = TestFactorydCli::try_parse_from(&standalone_argv).unwrap();
        let cli::DaemonCommand::Run(run_standalone) = parsed_standalone.cmd else {
            unreachable!()
        };
        assert_eq!(run_standalone.pr_plugin.as_deref(), Some("node"));
        assert_eq!(
            run_standalone.pr_plugin_args,
            vec!["--no-warnings", "path with spaces/plugin.mjs", "-v"]
        );
        assert_eq!(run_standalone.pr_plugin_id.as_deref(), Some("github"));
        assert!(
            cli::resolve_pr_plugin_from_args(&run_standalone)
                .unwrap()
                .is_some()
        );

        let mut opts_prefixed = opts_standalone.clone();
        opts_prefixed.subcommand_prefix = vec!["daemon".into()];
        let mut prefixed_argv = vec![std::ffi::OsString::from("factory")];
        prefixed_argv.extend(lifecycle::build_background_args(&opts_prefixed));
        let parsed_prefixed = TestUnifiedCli::try_parse_from(&prefixed_argv).unwrap();
        let TestTop::Daemon {
            cmd: cli::DaemonCommand::Run(run_prefixed),
        } = parsed_prefixed.top
        else {
            unreachable!()
        };
        assert_eq!(
            run_prefixed.pr_plugin_args,
            vec!["--no-warnings", "path with spaces/plugin.mjs", "-v"]
        );

        // 3. P1 #3 & P2 #8: LogTailer (-n 0, empty file, missing trailing newline, non-UTF-8, append, truncation, rotation)
        let tmp = std::env::temp_dir().join(format!("factory-log-tail-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let log_path = tmp.join("factoryd.log");

        // Empty file
        std::fs::write(&log_path, b"").unwrap();
        let (mut empty_tailer, empty_init) =
            cli::LogTailer::open_with_tail(log_path.clone(), 10).unwrap();
        assert!(empty_init.is_empty());
        assert!(empty_tailer.poll_appended().unwrap().is_empty());

        // Non-UTF-8 + missing trailing newline + -n 0 vs -n 2
        std::fs::write(&log_path, b"line1\nline2-\xff\xfe\nline3-no-nl").unwrap();
        let (_, zero_init) = cli::LogTailer::open_with_tail(log_path.clone(), 0).unwrap();
        assert!(zero_init.is_empty());

        let (mut tailer, two_init) = cli::LogTailer::open_with_tail(log_path.clone(), 2).unwrap();
        assert_eq!(two_init, b"line2-\xff\xfe\nline3-no-nl");

        // Append immediately after open -> zero skipped bytes, zero duplicate bytes!
        {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&log_path)
                .unwrap();
            f.write_all(b"\nline4\n").unwrap();
        }
        assert_eq!(tailer.poll_appended().unwrap(), b"\nline4\n");
        assert!(tailer.poll_appended().unwrap().is_empty());

        // Truncation resets offset to 0
        std::fs::write(&log_path, b"short\n").unwrap();
        assert_eq!(tailer.poll_appended().unwrap(), b"short\n");

        // Unix replacement rotation with unread trailing bytes on the old descriptor AND a larger replacement file!
        #[cfg(unix)]
        {
            {
                let mut f = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&log_path)
                    .unwrap();
                f.write_all(b"last-before-rotation\n").unwrap();
            }
            let rotated = tmp.join("factoryd.log.new");
            std::fs::write(&rotated, b"first-after-rotation-bigger-than-before\n").unwrap();
            std::fs::rename(&rotated, &log_path).unwrap();
            assert_eq!(
                tailer.poll_appended().unwrap(),
                b"last-before-rotation\nfirst-after-rotation-bigger-than-before\n"
            );
            assert!(tailer.poll_appended().unwrap().is_empty());
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn project_branch_validation_gate_reopen_and_watcher_backoff() {
        use std::process::Command;

        let tmp = std::env::temp_dir().join(format!(
            "factory-branch-gate-fix-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let unborn_dir = tmp.join("unborn-app");
        let master_dir = tmp.join("dotfiles");
        let mem_root = tmp.join("memory");
        let work_root = tmp.join("work");
        std::fs::create_dir_all(&unborn_dir).unwrap();
        std::fs::create_dir_all(&master_dir).unwrap();
        std::fs::create_dir_all(&mem_root).unwrap();
        std::fs::create_dir_all(&work_root).unwrap();

        assert!(
            Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(&unborn_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["init", "-b", "master"])
                .current_dir(&master_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(master_dir.join("README.md"), "# dotfiles").unwrap();
        assert!(
            Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                .current_dir(&master_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-m",
                    "init",
                ])
                .current_dir(&master_dir)
                .output()
                .unwrap()
                .status
                .success()
        );

        let store = FactoryStore::open(tmp.join("state.db")).unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
        );
        state.ensure_live_defaults().unwrap();
        let app = build_app(state.clone());

        // 1. POST /api/projects rejects an unborn git repo with 400 Bad Request!
        let r_unborn = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "unborn",
                            "name": "Unborn",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "todoapp",
                                "local_path": unborn_dir.to_string_lossy(),
                                "default_branch": "main",
                                "arch_role": "service"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_unborn.status(), StatusCode::BAD_REQUEST);
        let unborn_body = String::from_utf8(
            axum::body::to_bytes(r_unborn.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            unborn_body.contains("has no commits yet (unborn HEAD)"),
            "expected unborn HEAD message, got: {unborn_body}"
        );

        // 2. POST /api/projects rejects `default_branch: "main"` on a `master`-only repo!
        let r_mismatch = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "dots",
                            "name": "Dots",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "dotfiles",
                                "local_path": master_dir.to_string_lossy(),
                                "default_branch": "main",
                                "arch_role": "workspace"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_mismatch.status(), StatusCode::BAD_REQUEST);
        let mismatch_body = String::from_utf8(
            axum::body::to_bytes(r_mismatch.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            mismatch_body.contains("detected default branch: `master`"),
            "expected master hint, got: {mismatch_body}"
        );

        // 3. POST /api/projects succeeds with `default_branch: "master"`.
        let r_ok = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "dots",
                            "name": "Dots",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "dotfiles",
                                "local_path": master_dir.to_string_lossy(),
                                "default_branch": "master",
                                "arch_role": "workspace"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_ok.status(), StatusCode::OK);
        let created: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_ok.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // 4. Quick-launch (`POST /api/stages/launch`) auto-detects `master` (never hardcodes `main`)
        //    and rejects an unborn git repo up front with 400 Bad Request!
        let r_launch_unborn = app
            .clone()
            .oneshot(
                Request::post("/api/stages/launch")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "project_name": "unborn-quick",
                            "repo_path": unborn_dir.to_string_lossy(),
                            "title": "Quick unborn",
                            "prompt": "do something"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_launch_unborn.status(), StatusCode::BAD_REQUEST);

        let r_launch_master = app
            .clone()
            .oneshot(
                Request::post("/api/stages/launch")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "project_name": "quick-dots",
                            "repo_path": master_dir.to_string_lossy(),
                            "title": "Quick master",
                            "prompt": "inspect dotfiles"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_launch_master.status(), StatusCode::OK);
        {
            let store = state.store.lock().unwrap();
            let quick_repo = store
                .list_repositories()
                .unwrap()
                .into_iter()
                .find(|r| r.id == "repo-quick-dots-dotfiles")
                .expect("quick-launch repo created");
            assert_eq!(
                quick_repo.default_branch, "master",
                "quick-launch MUST auto-detect `master` instead of hardcoding `main`"
            );
        }

        // 5. Simulate a repo whose `default_branch` becomes invalid AFTER registration (e.g. legacy DB),
        //    then enqueue a `feature-sdlc-v2` requirement and click `start` via `POST /api/gates/{id}/resolve`:
        //    the failure MUST reopen the unconsumed gate back to `Pending` (zero stranding, zero tight loop)!
        {
            let mut bad_repo = created.repositories[0].clone();
            bad_repo.default_branch = "nonexistent-branch".into();
            state
                .store
                .lock()
                .unwrap()
                .upsert_repository(&bad_repo)
                .unwrap();
        }
        let r_start_req = app
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_string(&StartRequirementRequest {
                            project_id: created.project.id.clone(),
                            title: "Test broken branch".into(),
                            description: "Verify gate reopens on worktree error".into(),
                            target_repo_ids: vec![created.repositories[0].id.clone()],
                            work_kind: None,
                            workflow_yaml: Some(factory_engine::FEATURE_SDLC_V2_YAML.into()),
                            workflow_id: None,
                            harness_id: None,
                            node_id: None,
                            node_group_id: None,
                            parent_run_id: None,
                            workflow_preset: None,
                            workflow_params: None,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_start_req.status(), StatusCode::OK);
        let started: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_start_req.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let enqueue_gate = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id && g.gate_type == GateType::HumanStageDecision)
            .expect("enqueue HumanStageDecision gate must exist");

        let r_resolve_fail = app
            .clone()
            .oneshot(
                Request::post(format!("/api/gates/{}/resolve", enqueue_gate.id))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"response":{"transition":"start"}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_resolve_fail.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let fail_body = String::from_utf8(
            axum::body::to_bytes(r_resolve_fail.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            fail_body.contains("base ref `nonexistent-branch` does not exist in `dotfiles`")
                && fail_body.contains("current HEAD branch is `master`"),
            "expected actionable worktree error, got: {fail_body}"
        );

        // Gate MUST be reopened back to `Pending` and NOT stranded in unconsumed resolved list!
        {
            let store = state.store.lock().unwrap();
            let g = store
                .list_gates(false)
                .unwrap()
                .into_iter()
                .find(|g| g.id == enqueue_gate.id)
                .unwrap();
            assert_eq!(g.status, GateStatus::Pending);
            assert!(g.response.is_none());
            assert!(
                store
                    .list_unconsumed_resolved_human_stage_decisions()
                    .unwrap()
                    .is_empty(),
                "failed synchronous resolve MUST NOT leave an unconsumed resolved gate"
            );
        }

        // 6. Simulate a crash-stranded unconsumed HumanStageDecision gate and verify watcher backoff!
        state
            .store
            .lock()
            .unwrap()
            .resolve_gate(
                &enqueue_gate.id,
                &serde_json::json!({"transition": "start"}),
                chrono::Utc::now().timestamp_millis(),
            )
            .unwrap();
        assert_eq!(
            watcher::reconcile_unconsumed_human_stage_decisions(&state)
                .await
                .unwrap(),
            0
        );
        assert!(
            !state.gate_reconcile_due(
                "human_stage_decision",
                &enqueue_gate.id,
                std::time::Instant::now()
            ),
            "watcher MUST apply exponential backoff after reconciliation failure"
        );

        // 7. P1 #3 regression: quick-launch rejects valid Git branch outside engine ref grammar (`topic+experiment`)!
        let plus_dir = tmp.join("plus-branch-repo");
        std::fs::create_dir_all(&plus_dir).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-b", "topic+experiment"])
                .current_dir(&plus_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(plus_dir.join("README.md"), "# plus").unwrap();
        assert!(
            Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                .current_dir(&plus_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-m",
                    "init",
                ])
                .current_dir(&plus_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        let r_launch_plus = app
            .clone()
            .oneshot(
                Request::post("/api/stages/launch")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "project_name": "plus-quick",
                            "repo_path": plus_dir.to_string_lossy(),
                            "title": "Quick plus",
                            "prompt": "inspect"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_launch_plus.status(), StatusCode::BAD_REQUEST);
        let plus_body = String::from_utf8(
            axum::body::to_bytes(r_launch_plus.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            plus_body.contains("is not a valid git ref"),
            "quick-launch MUST enforce engine git ref grammar, got: {plus_body}"
        );

        // 8. P1 regression: malformed bare repo MUST fail validation (never silently bypassed)!
        let bad_bare = tmp.join("broken-bare.git");
        std::fs::create_dir_all(bad_bare.join("objects")).unwrap();
        std::fs::write(bad_bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(bad_bare.join("config"), "[core\n\tbroken = true\n").unwrap();
        let r_bad_bare = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "bad-bare",
                            "name": "Bad Bare",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "bare",
                                "local_path": bad_bare.to_string_lossy(),
                                "default_branch": "main",
                                "arch_role": "service"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_bad_bare.status(), StatusCode::BAD_REQUEST);
        let bad_bare_body = String::from_utf8(
            axum::body::to_bytes(r_bad_bare.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            bad_bare_body.contains("bare git repository"),
            "malformed bare repo MUST return bare-repo validation error, got: {bad_bare_body}"
        );

        // 8b. P1 regression: malformed bare repo nested INSIDE a valid Git checkout MUST NOT
        //     silently discover the ancestor checkout and bypass validation!
        let nested_bad_bare = master_dir.join("nested-broken-bare.git");
        std::fs::create_dir_all(nested_bad_bare.join("objects")).unwrap();
        std::fs::write(nested_bad_bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(nested_bad_bare.join("config"), "[core\n\tbroken = true\n").unwrap();
        let r_nested_bad_bare = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "nested-bad-bare",
                            "name": "Nested Bad Bare",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "nested-bare",
                                "local_path": nested_bad_bare.to_string_lossy(),
                                "default_branch": "main",
                                "arch_role": "service"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_nested_bad_bare.status(), StatusCode::BAD_REQUEST);
        let nested_bad_bare_body = String::from_utf8(
            axum::body::to_bytes(r_nested_bad_bare.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            nested_bad_bare_body.contains("bare git repository"),
            "malformed bare repo nested inside a checkout MUST still fail validation, got: {nested_bad_bare_body}"
        );

        // 9. P1 regression: a tag named `main` on a feature-only repo with `origin/HEAD -> origin/main`
        //    MUST NOT masquerade as local branch `main` on POST /api/projects!
        let bare_origin = tmp.join("tag-origin.git");
        let seed_dir = tmp.join("tag-seed");
        let tag_clone = tmp.join("tag-clone");
        std::fs::create_dir_all(&seed_dir).unwrap();
        assert!(
            Command::new("git")
                .args([
                    "init",
                    "--bare",
                    "-b",
                    "main",
                    bare_origin.to_str().unwrap()
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(seed_dir.join("README.md"), "# tag").unwrap();
        assert!(
            Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-m",
                    "init",
                ])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["remote", "add", "origin", bare_origin.to_str().unwrap()])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["push", "-u", "origin", "main"])
                .current_dir(&seed_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "clone",
                    bare_origin.to_str().unwrap(),
                    tag_clone.to_str().unwrap(),
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["checkout", "-b", "feature/example"])
                .current_dir(&tag_clone)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["branch", "-D", "main"])
                .current_dir(&tag_clone)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args(["-c", "tag.gpgsign=false", "tag", "main"])
                .current_dir(&tag_clone)
                .output()
                .unwrap()
                .status
                .success()
        );
        let r_tag_masq = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "tag-masq",
                            "name": "Tag Masq",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "svc",
                                "local_path": tag_clone.to_string_lossy(),
                                "default_branch": "main",
                                "arch_role": "service"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_tag_masq.status(), StatusCode::BAD_REQUEST);
        let tag_masq_body = String::from_utf8(
            axum::body::to_bytes(r_tag_masq.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(
            tag_masq_body.contains("remote default branch `origin/main`")
                && tag_masq_body.contains("no local branch `main`"),
            "same-named tag `main` MUST NOT bypass missing local branch validation, got: {tag_masq_body}"
        );

        // 9b. P1 regression: qualified tag & remote refs MUST be rejected on POST /api/projects!
        for (idx, qualified) in ["refs/tags/main", "refs/remotes/origin/main"]
            .into_iter()
            .enumerate()
        {
            let r_qual = app
                .clone()
                .oneshot(
                    Request::post("/api/projects")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "slug": format!("qual-ref-{idx}"),
                                "name": "Qual Ref",
                                "memory_root": mem_root.to_string_lossy(),
                                "trust_project_pi": false,
                                "strict_arch_blocking": false,
                                "repositories": [{
                                    "slug": "svc",
                                    "local_path": tag_clone.to_string_lossy(),
                                    "default_branch": qualified,
                                    "arch_role": "service"
                                }]
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r_qual.status(), StatusCode::BAD_REQUEST);
            let qual_body = String::from_utf8(
                axum::body::to_bytes(r_qual.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap();
            assert!(
                qual_body.contains("must be a local branch name"),
                "qualified ref `{qualified}` MUST be rejected, got: {qual_body}"
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn run_comments_abort_on_human_step_and_archive_task() {
        use std::process::Command;

        let tmp = std::env::temp_dir().join(format!(
            "factory-comments-abort-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let repo_dir = tmp.join("todoapp");
        let mem_root = tmp.join("memory");
        let work_root = tmp.join("work");
        std::fs::create_dir_all(&repo_dir).unwrap();
        std::fs::create_dir_all(&mem_root).unwrap();
        std::fs::create_dir_all(&work_root).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(&repo_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(repo_dir.join("README.md"), "# todo").unwrap();
        assert!(
            Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                .current_dir(&repo_dir)
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-m",
                    "init"
                ])
                .current_dir(&repo_dir)
                .output()
                .unwrap()
                .status
                .success()
        );

        let store = FactoryStore::open(tmp.join("state.db")).unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
        );
        state.ensure_live_defaults().unwrap();
        let app = build_app(state.clone());

        let r_proj = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "todo-app",
                            "name": "Todo App",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [{
                                "slug": "todoapp",
                                "local_path": repo_dir.to_string_lossy(),
                                "default_branch": "main",
                                "arch_role": "service"
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_proj.status(), StatusCode::OK);
        let created: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_proj.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        let r_start = app
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_string(&StartRequirementRequest {
                            project_id: created.project.id.clone(),
                            title: "cratee a todo app".into(),
                            description: "First requirement on a fresh repo".into(),
                            target_repo_ids: vec![created.repositories[0].id.clone()],
                            work_kind: None,
                            workflow_yaml: Some(factory_engine::FEATURE_SDLC_V2_YAML.into()),
                            workflow_id: None,
                            harness_id: None,
                            node_id: None,
                            node_group_id: None,
                            parent_run_id: None,
                            workflow_preset: None,
                            workflow_params: None,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_start.status(), StatusCode::OK);
        let started: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_start.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let enqueue_gate = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started.run_id && g.gate_type == GateType::HumanStageDecision)
            .expect("enqueue HumanStageDecision gate must exist");

        // 1. Operator comment recorded at the human step, tagged with its stage.
        let r_comment = app
            .clone()
            .oneshot(
                Request::post(format!("/api/runs/{}/comments", started.run_id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "body": "  Use Postgres, never SQLite  ",
                            "attempt_id": enqueue_gate.attempt_id
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_comment.status(), StatusCode::OK);
        let comment: RunComment = serde_json::from_slice(
            &axum::body::to_bytes(r_comment.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(comment.body, "Use Postgres, never SQLite");
        assert_eq!(comment.stage_id.as_deref(), Some("enqueue"));
        assert_eq!(
            comment.attempt_id.as_deref(),
            Some(enqueue_gate.attempt_id.as_str())
        );

        let r_list = app
            .clone()
            .oneshot(
                Request::get(format!("/api/runs/{}/comments", started.run_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_list.status(), StatusCode::OK);
        let listed: ListRunCommentsResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_list.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(listed.comments.len(), 1);

        // Explicit `stage_id` that contradicts the bound attempt is rejected (provenance safety).
        let r_stage_mismatch = app
            .clone()
            .oneshot(
                Request::post(format!("/api/runs/{}/comments", started.run_id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "body": "wrong stage",
                            "attempt_id": enqueue_gate.attempt_id,
                            "stage_id": "implement"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_stage_mismatch.status(), StatusCode::BAD_REQUEST);

        // Empty comment bodies are rejected.
        let r_empty = app
            .clone()
            .oneshot(
                Request::post(format!("/api/runs/{}/comments", started.run_id))
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({ "body": "   " }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_empty.status(), StatusCode::BAD_REQUEST);

        // 2. Steering `abort` on a human attempt (NO mux handle) must close the Run, not 400.
        let r_steer_abort = app
            .clone()
            .oneshot(
                Request::post(format!("/api/stages/{}/steer", enqueue_gate.attempt_id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "mode": "abort", "message": "stop it" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_steer_abort.status(), StatusCode::OK);
        {
            let store = state.store.lock().unwrap();
            assert_eq!(
                store
                    .list_runs()
                    .unwrap()
                    .into_iter()
                    .find(|r| r.id == started.run_id)
                    .unwrap()
                    .status,
                RunStatus::Cancelled
            );
            let gate = store
                .list_gates(false)
                .unwrap()
                .into_iter()
                .find(|g| g.id == enqueue_gate.id)
                .unwrap();
            assert_eq!(gate.status, GateStatus::Cancelled);
        }

        // 3. Abort endpoint is idempotent and reports the archived requirement.
        let r_abort = app
            .clone()
            .oneshot(
                Request::post(format!("/api/runs/{}/abort", started.run_id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "reason": "scratch that" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_abort.status(), StatusCode::OK);
        let closed: CloseRunResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_abort.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(closed.requirement_status, RequirementStatus::Archived);
        assert_eq!(closed.cancelled_gates, 0);

        // Retried abort/archive never duplicate the recorded reason comment.
        let comments_after_first_abort = state
            .store
            .lock()
            .unwrap()
            .list_run_comments(Some(&started.run_id))
            .unwrap()
            .len();
        for _ in 0..2 {
            let r_repeat = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/runs/{}/abort", started.run_id))
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({ "reason": "scratch that" }).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r_repeat.status(), StatusCode::OK);
        }
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .list_run_comments(Some(&started.run_id))
                .unwrap()
                .len(),
            comments_after_first_abort,
            "idempotent abort retries must not duplicate the reason comment"
        );

        // 3b. A closed Run is skipped by automated recovery (external waits / restacks / control
        //     actions), so no late sensor event can spawn a successor attempt.
        {
            let store = state.store.lock().unwrap();
            store
                .upsert_external_wait(&ExternalWait {
                    id: "wait-after-abort".into(),
                    run_id: started.run_id.clone(),
                    attempt_id: enqueue_gate.attempt_id.clone(),
                    plugin_id: "stub-pr".into(),
                    status: ExternalWaitStatus::Pending,
                    sensor_config_json: "{}".into(),
                    created_at_ms: 10,
                    resolved_at_ms: None,
                    consumed_at_ms: None,
                })
                .unwrap();
        }
        assert_eq!(
            watcher::reconcile_external_waits_and_restacks(&state)
                .await
                .unwrap(),
            0,
            "closed Run must not resume automated recovery work"
        );

        // 4. Archiving a completed Requirement keeps the completed Run terminal.
        let completed_req = Requirement {
            ephemeral: false,
            id: "req-completed-archive".into(),
            project_id: created.project.id.clone(),
            slug: "completed-archive".into(),
            title: "Done already".into(),
            description: "stable final".into(),
            target_repo_ids: vec![created.repositories[0].id.clone()],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Completed,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 10,
            preferred_workflow_params: Default::default(),
        };
        {
            let store = state.store.lock().unwrap();
            store.upsert_requirement(&completed_req).unwrap();
            let mut run = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == started.run_id)
                .unwrap();
            run.id = "run-completed-archive".into();
            run.requirement_id = completed_req.id.clone();
            run.status = RunStatus::Completed;
            run.current_stage = "doc".into();
            store.upsert_run(&run).unwrap();
        }
        let r_archive = app
            .clone()
            .oneshot(
                Request::post(format!("/api/requirements/{}/archive", completed_req.id))
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_archive.status(), StatusCode::OK);
        let archived: CloseRunResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_archive.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!archived.run_cancelled);
        {
            let store = state.store.lock().unwrap();
            assert_eq!(
                store
                    .list_runs()
                    .unwrap()
                    .into_iter()
                    .find(|r| r.id == "run-completed-archive")
                    .unwrap()
                    .status,
                RunStatus::Completed
            );
            assert_eq!(
                store
                    .get_requirement(&completed_req.id)
                    .unwrap()
                    .unwrap()
                    .status,
                RequirementStatus::Archived
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn gate_not_reopened_after_partial_merge_or_post_workspace_commit_failure() {
        use std::process::Command;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct PartialFailPrPlugin {
            merge_101_calls: AtomicUsize,
            merge_102_calls: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl factory_plugins::PrSensorPlugin for PartialFailPrPlugin {
            fn plugin_id(&self) -> &str {
                "partial-fail-pr"
            }

            async fn poll_pr(
                &self,
                req: &factory_plugins::PrPollRequest,
            ) -> factory_plugins::PluginResult<factory_plugins::PrPollResponse> {
                let head = if req.pr_number == 101 {
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                } else {
                    "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                };
                Ok(factory_plugins::PrPollResponse {
                    mergeable_state: None,
                    events: vec![],
                    next_cursor_json: "{}".into(),
                    live_head_sha: Some(head.into()),
                    live_base_branch: Some("main".into()),
                    live_state: Some(ChangePrState::Approved),
                    approved_and_green_for_head_and_base: true,
                    pr_title: None,
                    checks_summary: None,
                    checks_green: None,
                    review_status: None,
                })
            }

            async fn retarget_base(
                &self,
                _req: &factory_plugins::PrRetargetBaseRequest,
            ) -> factory_plugins::PluginResult<()> {
                Ok(())
            }

            async fn merge_pr(
                &self,
                req: &factory_plugins::PrMergeRequest,
            ) -> factory_plugins::PluginResult<factory_plugins::PrMergeResponse> {
                if req.pr_number == 101 {
                    self.merge_101_calls.fetch_add(1, Ordering::SeqCst);
                    return Ok(factory_plugins::PrMergeResponse {
                        merged: true,
                        already_merged_externally: false,
                        pending: false,
                        merge_commit_sha: Some("1111111111111111111111111111111111111111".into()),
                        merged_into_branch: Some("main".into()),
                        head_sha: Some(req.expected_head_sha.clone()),
                    });
                }
                let prev = self.merge_102_calls.fetch_add(1, Ordering::SeqCst);
                if prev == 0 {
                    return Err(factory_plugins::PluginError::RpcError {
                        plugin_id: "partial-fail-pr".into(),
                        code: -32000,
                        message: "transient GitHub 502 on repo B".into(),
                    });
                }
                Ok(factory_plugins::PrMergeResponse {
                    merged: true,
                    already_merged_externally: false,
                    pending: false,
                    merge_commit_sha: Some("2222222222222222222222222222222222222222".into()),
                    merged_into_branch: Some("main".into()),
                    head_sha: Some(req.expected_head_sha.clone()),
                })
            }
        }

        let tmp = std::env::temp_dir().join(format!(
            "factory-no-reopen-side-effect-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let repo_a = tmp.join("repo-a");
        let repo_b = tmp.join("repo-b");
        let mem_root = tmp.join("memory");
        let work_root = tmp.join("work");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        std::fs::create_dir_all(&mem_root).unwrap();
        std::fs::create_dir_all(&work_root).unwrap();

        for dir in [&repo_a, &repo_b] {
            assert!(
                Command::new("git")
                    .args(["init", "-b", "main"])
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            std::fs::write(dir.join("README.md"), "# repo").unwrap();
            assert!(
                Command::new("git")
                    .args(["-c", "user.name=Test", "-c", "user.email=t@t", "add", "."])
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
            assert!(
                Command::new("git")
                    .args([
                        "-c",
                        "user.name=Test",
                        "-c",
                        "user.email=t@t",
                        "commit",
                        "-m",
                        "init",
                    ])
                    .current_dir(dir)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }

        let plugin = Arc::new(PartialFailPrPlugin {
            merge_101_calls: AtomicUsize::new(0),
            merge_102_calls: AtomicUsize::new(0),
        });
        let store = FactoryStore::open(tmp.join("state.db")).unwrap();
        let state = AppState::new_with_pr_plugin(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
            Some(plugin.clone()),
        );
        state.ensure_live_defaults().unwrap();
        let app = build_app(state.clone());

        let r_proj = app
            .clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "slug": "two-repo",
                            "name": "Two Repo",
                            "memory_root": mem_root.to_string_lossy(),
                            "trust_project_pi": false,
                            "strict_arch_blocking": false,
                            "repositories": [
                                {
                                    "slug": "svc-a",
                                    "local_path": repo_a.to_string_lossy(),
                                    "default_branch": "main",
                                    "arch_role": "api"
                                },
                                {
                                    "slug": "svc-b",
                                    "local_path": repo_b.to_string_lossy(),
                                    "default_branch": "main",
                                    "arch_role": "web"
                                }
                            ]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_proj.status(), StatusCode::OK);
        let created: CreateProjectResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_proj.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let id_a = created.repositories[0].id.clone();
        let id_b = created.repositories[1].id.clone();

        // --- Regression A (P1): Enqueue failure AFTER `apply_enqueue_workspace_transition_atomic`
        //     commits MUST NOT reopen the gate so conflicting `target_repo_ids` cannot be submitted! ---
        {
            let store = state.store.lock().unwrap();
            let mut ephemeral = store.list_personas().unwrap().into_iter().next().unwrap();
            ephemeral.id = "ephemeral-discover-persona".into();
            ephemeral.name = "Ephemeral Discover".into();
            store.upsert_persona(&ephemeral).unwrap();
        }
        let missing_persona_wf = r#"id: missing-persona-v2
version: 2
workflow_family: test
delivery:
  branch_strategy: rebase_on_main
  merge_mode: squash
stages:
  - id: enqueue
    kind: human
    board_column: intake
    transitions:
      start: discover
      cancel: $cancelled
  - id: discover
    kind: harness
    board_column: discover
    persona: ephemeral-discover-persona
    max_retries: 2
    transitions:
      pass: $completed
"#;
        let r_start_a = app
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_string(&StartRequirementRequest {
                            project_id: created.project.id.clone(),
                            title: "Post-workspace failure".into(),
                            description: "Missing persona after workspace commit".into(),
                            target_repo_ids: vec![id_a.clone(), id_b.clone()],
                            work_kind: None,
                            workflow_yaml: Some(missing_persona_wf.into()),
                            workflow_id: None,
                            harness_id: None,
                            node_id: None,
                            node_group_id: None,
                            parent_run_id: None,
                            workflow_preset: None,
                            workflow_params: None,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_start_a.status(), StatusCode::OK);
        let started_a: StartRequirementResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_start_a.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let enq_gate_a = state
            .store
            .lock()
            .unwrap()
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started_a.run_id && g.gate_type == GateType::HumanStageDecision)
            .unwrap();

        // Remove the persona AFTER enqueueing so workspace commit succeeds and persona lookup fails!
        let r_del = app
            .clone()
            .oneshot(
                Request::delete("/api/personas/ephemeral-discover-persona")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_del.status(), StatusCode::OK);

        let r_fail_persona = app
            .clone()
            .oneshot(
                Request::post(format!("/api/gates/{}/resolve", enq_gate_a.id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "response": {
                                "transition": "start",
                                "target_repo_ids": [id_a]
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_fail_persona.status(), StatusCode::NOT_FOUND);

        // Workspace was persisted -> gate MUST remain `Resolved` (NOT reopened!) so a contradictory
        // repo selection is rejected with 409 Conflict instead of silently ignored!
        {
            let store = state.store.lock().unwrap();
            let run_a = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == started_a.run_id)
                .unwrap();
            assert!(run_a.workspace_materialized);
            let gate_a = store
                .list_gates(false)
                .unwrap()
                .into_iter()
                .find(|g| g.id == enq_gate_a.id)
                .unwrap();
            assert_eq!(gate_a.status, GateStatus::Resolved);
        }
        let r_conflict_repos = app
            .clone()
            .oneshot(
                Request::post(format!("/api/gates/{}/resolve", enq_gate_a.id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "response": {
                                "transition": "start",
                                "target_repo_ids": [id_b]
                            }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_conflict_repos.status(), StatusCode::CONFLICT);

        // --- Regression B (P0): Two-repo merge where repo A merges and repo B returns a plugin
        //     error MUST preserve the resolved gate, reject contradictory decisions with 409, and
        //     let watcher reconciliation finish repo B WITHOUT repeating repo A's merge! ---
        let merge_wf = r#"id: two-repo-merge-v2
version: 2
workflow_family: test
delivery:
  branch_strategy: rebase_on_main
  merge_mode: squash
stages:
  - id: final_merge
    kind: human
    board_column: pr_and_merge
    require_human_confirm: false
    transitions:
      merge: $completed
      cancel: $cancelled
"#;
        let run_m_id = "run-partial-merge-p0";
        let req_m_id = "req-partial-merge-p0";
        let plan_m_id = "plan-partial-merge-p0";
        let ch_m_id = "ch-partial-merge-p0";
        let att_m_id = "att-partial-merge-p0";
        let gate_m_id = "gate-partial-merge-p0";
        let ws = RequirementWorkspace::new(
            tmp.to_string_lossy(),
            vec![
                RepoWorktree {
                    repo_id: id_a.clone(),
                    slug: "svc-a".into(),
                    path: repo_a.to_string_lossy().into_owned(),
                    branch: "factory/partial-merge".into(),
                    base_ref: "main".into(),
                },
                RepoWorktree {
                    repo_id: id_b.clone(),
                    slug: "svc-b".into(),
                    path: repo_b.to_string_lossy().into_owned(),
                    branch: "factory/partial-merge".into(),
                    base_ref: "main".into(),
                },
            ],
        )
        .unwrap();

        {
            let store = state.store.lock().unwrap();
            store
                .upsert_requirement(&Requirement {
                    ephemeral: false,
                    id: req_m_id.into(),
                    project_id: created.project.id.clone(),
                    slug: "partial-merge-p0".into(),
                    title: "Partial merge P0".into(),
                    description: "Verify partial multi-repo merge preserves gate".into(),
                    target_repo_ids: vec![id_a.clone(), id_b.clone()],
                    workflow_family: "feature-sdlc".into(),
                    status: RequirementStatus::Active,
                    external_ref: None,
                    work_kind: Default::default(),
                    priority: RequirementPriority::Normal,
                    labels: vec![],
                    preferred_workflow_id: None,
                    preferred_harness_id: None,
                    external_metadata_json: None,
                    created_at_ms: 100,
                    preferred_workflow_params: Default::default(),
                })
                .unwrap();
            store
                .upsert_run(&Run {
                    ephemeral: false,
                    id: run_m_id.into(),
                    requirement_id: req_m_id.into(),
                    workflow_id: "two-repo-merge-v2".into(),
                    workflow_yaml: merge_wf.into(),
                    auto_merge_when_green: false,
                    harness_id: DEFAULT_HARNESS_ID.into(),
                    node_id: NodeId::local(),
                    node_group_id: None,
                    pinned_work_root: None,
                    status: RunStatus::WaitingForHuman,
                    current_stage: "final_merge".into(),
                    intervention_reason: None,
                    workspace: ws.clone(),
                    workspace_materialized: true,
                    pr_set: vec![],
                    archived_at_ms: None,
                    parent_run_id: None,
                    created_at_ms: 100,
                    updated_at_ms: 100,
                    workflow_params: Default::default(),
                    pinned_delivery_modes: Default::default(),
                })
                .unwrap();
            store
                .upsert_plan(&Plan {
                    id: plan_m_id.into(),
                    run_id: run_m_id.into(),
                    version: 1,
                    implicit: true,
                    status: PlanStatus::Active,
                    summary: "implicit singleton".into(),
                    plan_yaml: String::new(),
                    delivery_override_json: None,
                    created_at_ms: 100,
                    approved_at_ms: Some(100),
                })
                .unwrap();
            store
                .upsert_change(&Change {
                    id: ch_m_id.into(),
                    run_id: run_m_id.into(),
                    plan_id: plan_m_id.into(),
                    slug: "partial-merge-p0".into(),
                    title: "Partial merge P0".into(),
                    target_repos: vec![id_a.clone(), id_b.clone()],
                    depends_on: vec![],
                    acceptance_criteria: vec![],
                    workspace: ws,
                    branch_strategy: BranchStrategy::RebaseOnMain,
                    status: ChangeStatus::WaitingForHuman,
                    current_stage: Some("final_merge".into()),
                    review_cycle_count: 0,
                    created_at_ms: 100,
                    updated_at_ms: 100,
                    merged_at_ms: None,
                })
                .unwrap();
            for (pr_id, rid, rslug, num, sha, order) in [
                (
                    "cpr-101",
                    id_a.clone(),
                    "svc-a",
                    101u32,
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    0u32,
                ),
                (
                    "cpr-102",
                    id_b.clone(),
                    "svc-b",
                    102u32,
                    "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    1u32,
                ),
            ] {
                store
                    .upsert_change_repo_pr(&ChangeRepoPr {
                        id: pr_id.into(),
                        run_id: run_m_id.into(),
                        plan_id: plan_m_id.into(),
                        change_id: ch_m_id.into(),
                        repo_id: rid,
                        repo_slug: rslug.into(),
                        branch: "factory/partial-merge".into(),
                        base_branch: "main".into(),
                        merge_order: order,
                        pr_number: Some(num),
                        pr_url: Some(format!("https://example.invalid/pr/{num}")),
                        expected_head_sha: Some(sha.into()),
                        remote_head_sha: Some(sha.into()),
                        merge_commit_sha: None,
                        state: ChangePrState::Approved,
                        parent_change_id: None,
                        restack_state: RestackState::Idle,
                        pre_push_remote_sha: None,
                        pending_push_head_sha: None,
                        branch_point_sha: None,
                        cursor_json: "{}".into(),
                        hidden_at_ms: None,
                        updated_at_ms: 100,
                        pr_title: None,
                        checks_summary: None,
                        mergeable_state: None,
                        last_polled_at_ms: None,
                        last_poll_error: None,
                        delivery_mode: Default::default(),
                    })
                    .unwrap();
            }
            store
                .upsert_stage_attempt(&StageAttempt {
                    id: att_m_id.into(),
                    run_id: run_m_id.into(),
                    change_id: Some(ch_m_id.into()),
                    stage_id: "final_merge".into(),
                    stage_kind: StageKind::Human,
                    board_column: SemanticBoardColumn::PrAndMerge,
                    stage_label: Some("Final Merge".into()),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    transition_reason: None,
                    node_id: Some(NodeId::local()),
                    harness_id: None,
                    persona_id: None,
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::WaitingForHuman,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: None,
                    started_at_ms: 100,
                    ended_at_ms: None,
                })
                .unwrap();
            store
                .register_gate_request(&GateRecord {
                    id: gate_m_id.into(),
                    run_id: run_m_id.into(),
                    attempt_id: att_m_id.into(),
                    gate_type: GateType::HumanStageDecision,
                    status: GateStatus::Pending,
                    request: GatePayload::HumanStageDecision {
                        stage_id: "final_merge".into(),
                        stage_label: Some("Final Merge".into()),
                        prompt: None,
                        artifact_ids: vec![],
                        transitions: vec!["merge".into(), "cancel".into()],
                        allow_plan_edit: false,
                        concurrency_review_required: false,
                    },
                    response: None,
                    created_at_ms: 100,
                    resolved_at_ms: None,
                })
                .unwrap();
        }

        // First call: repo A merges (101), repo B fails transiently (102) -> HTTP 500.
        let r_partial = app
            .clone()
            .oneshot(
                Request::post(format!("/api/gates/{gate_m_id}/resolve"))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"response":{"transition":"merge"}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_partial.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(plugin.merge_101_calls.load(Ordering::SeqCst), 1);
        assert_eq!(plugin.merge_102_calls.load(Ordering::SeqCst), 1);

        // Gate MUST remain Resolved & unconsumed (NOT reopened to Pending!).
        {
            let store = state.store.lock().unwrap();
            let g = store
                .list_gates(false)
                .unwrap()
                .into_iter()
                .find(|g| g.id == gate_m_id)
                .unwrap();
            assert_eq!(g.status, GateStatus::Resolved);
            let prs = store.list_change_repo_prs(Some(ch_m_id)).unwrap();
            let pr_a = prs.iter().find(|p| p.pr_number == Some(101)).unwrap();
            let pr_b = prs.iter().find(|p| p.pr_number == Some(102)).unwrap();
            assert_eq!(pr_a.state, ChangePrState::Merged);
            assert_eq!(pr_b.state, ChangePrState::Approved);
        }

        // Contradictory decision MUST be rejected with 409 Conflict!
        let r_contradict = app
            .clone()
            .oneshot(
                Request::post(format!("/api/gates/{gate_m_id}/resolve"))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"response":{"transition":"cancel"}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_contradict.status(), StatusCode::CONFLICT);

        // P0 regression: an identical idempotent retry that hits a Phase-A pre-mutation error
        // (here: temporarily invalid workflow_yaml) MUST NOT reopen the already-resolved gate!
        {
            let store = state.store.lock().unwrap();
            let mut corrupted = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == run_m_id)
                .unwrap();
            corrupted.workflow_yaml = "not: [valid: yaml".into();
            store.upsert_run(&corrupted).unwrap();
        }
        let r_idem_phase_a_err = app
            .clone()
            .oneshot(
                Request::post(format!("/api/gates/{gate_m_id}/resolve"))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"response":{"transition":"merge"}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_idem_phase_a_err.status(), StatusCode::BAD_REQUEST);
        {
            let store = state.store.lock().unwrap();
            let g = store
                .list_gates(false)
                .unwrap()
                .into_iter()
                .find(|g| g.id == gate_m_id)
                .unwrap();
            assert_eq!(
                g.status,
                GateStatus::Resolved,
                "idempotent retry hitting a Phase-A error MUST NOT reopen an already-resolved gate"
            );
            let mut restored = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == run_m_id)
                .unwrap();
            restored.workflow_yaml = merge_wf.into();
            store.upsert_run(&restored).unwrap();
        }

        // Watcher reconciliation resumes durably: skips already-merged repo A (calls stay 1!)
        // and completes repo B (calls become 2!), consuming the gate cleanly!
        assert_eq!(
            watcher::reconcile_unconsumed_human_stage_decisions(&state)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            plugin.merge_101_calls.load(Ordering::SeqCst),
            1,
            "reconciliation MUST NOT repeat already-merged repo A"
        );
        assert_eq!(plugin.merge_102_calls.load(Ordering::SeqCst), 2);
        {
            let store = state.store.lock().unwrap();
            let run_m = store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == run_m_id)
                .unwrap();
            assert_eq!(run_m.status, RunStatus::Completed);
            let prs = store.list_change_repo_prs(Some(ch_m_id)).unwrap();
            assert!(prs.iter().all(|p| p.state == ChangePrState::Merged));
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn harness_profiles_crud_import_export_catalog_refresh_and_node_bindings() {
        let tmp = std::env::temp_dir().join(format!(
            "factory-harness-api-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let work_root = tmp.join("work");
        let managed_agent = tmp.join("harnesses/pi-gw/agent");
        std::fs::create_dir_all(&work_root).unwrap();
        std::fs::create_dir_all(&managed_agent).unwrap();

        let store = FactoryStore::open(tmp.join("state.db")).unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new()),
            work_root.clone(),
            false,
        );
        state.set_live_data_root(tmp.clone());
        state.ensure_live_defaults().unwrap();
        let app = build_app(state.clone());

        // 1. Built-in `pi-plain` exists and cannot be deleted.
        let r_list = app
            .clone()
            .oneshot(Request::get("/api/harnesses").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r_list.status(), StatusCode::OK);
        let list: Vec<HarnessProfile> = serde_json::from_slice(
            &axum::body::to_bytes(r_list.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(list.iter().any(|h| h.id == DEFAULT_HARNESS_ID && h.builtin));

        let r_del_builtin = app
            .clone()
            .oneshot(
                Request::delete("/api/harnesses/pi-plain")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_del_builtin.status(), StatusCode::CONFLICT);

        // 2. Reject secret-looking `stage_env` on POST /api/harnesses.
        let mut bad_secret = builtin_pi_plain_profile();
        bad_secret.id = "pi-bad".into();
        bad_secret.builtin = false;
        bad_secret
            .stage_env
            .insert("MY_API_KEY".into(), "sk-secret123".into());
        let r_secret = app
            .clone()
            .oneshot(
                Request::post("/api/harnesses")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_string(&bad_secret).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_secret.status(), StatusCode::BAD_REQUEST);

        // 3. Create a tiny executable refresh script that writes models.json into PI_CODING_AGENT_DIR
        //    and prints structured JSON (`changed`, `added`, `removed`, `notices`).
        let refresh_script = tmp.join("refresh.mjs");
        std::fs::write(
            &refresh_script,
            r#"import fs from "node:fs";
import path from "node:path";
const dryRun = process.argv.includes("--dry-run");
const dir = process.env.PI_CODING_AGENT_DIR;
const target = path.join(dir, "models.json");
const doc = {
  providers: {
    "gw-alpha": {
      baseUrl: "https://gateway.example.invalid/v1",
      models: [
        { id: "vendor/model-x", name: "Model X", reasoning: true, contextWindow: 200000, maxTokens: 64000, cost: { input: 3, output: 15 } }
      ]
    }
  }
};
if (!dryRun) {
  fs.writeFileSync(target, JSON.stringify(doc, null, 2));
}
process.stdout.write(JSON.stringify({ changed: true, added: ["gw-alpha/vendor/model-x"], removed: [], notices: [dryRun ? "preview" : "written"] }));
"#,
        )
        .unwrap();

        // 4. Import a managed harness profile via YAML (`POST /api/harnesses/import`).
        let gw_profile = HarnessProfile {
            id: "pi-gw".into(),
            name: "Pi Gateway".into(),
            description: "Managed gateway profile".into(),
            kind: HarnessKind::Pi,
            binary: "pi".into(),
            builtin: false,
            agent_dir_mode: HarnessAgentDirMode::FactoryManaged,
            managed_agent_dir: Some(managed_agent.to_string_lossy().into_owned()),
            host_symlinks: vec![],
            extra_extensions: vec![],
            extra_skills: vec![],
            declined_skills: vec![],
            declined_extensions: vec![],
            declined_mcp_servers: vec![],
            declined_personas: vec![],
            stage_env: std::collections::BTreeMap::from([("GW_MODE".into(), "strict".into())]),
            env_passthrough: vec![],
            mcp_allowlist: McpAllowlist::default(),
            enabled_models: vec!["gw-alpha/vendor/model-x".into()],
            default_models: vec![],
            persona_models: Default::default(),
            writable_dirs: vec![],
            catalog_refresh: Some(HarnessCatalogRefreshSpec {
                command: vec!["node".into(), refresh_script.to_string_lossy().into_owned()],
                default_args: vec!["--json".into()],
                presets: vec!["default".into()],
                timeout_secs: 20,
            }),
        };
        let yaml_in = serde_yaml::to_string(&gw_profile).unwrap();
        let r_import = app
            .clone()
            .oneshot(
                Request::post("/api/harnesses/import")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_string(&ImportHarnessProfileRequest {
                            yaml: yaml_in,
                            overwrite: false,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_import.status(), StatusCode::OK);
        assert!(tmp.join("harnesses/pi-gw.yaml").is_file());

        // Export returns valid YAML for `pi-gw`.
        let r_export = app
            .clone()
            .oneshot(
                Request::get("/api/harnesses/pi-gw/export.yaml")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_export.status(), StatusCode::OK);
        let exported_yaml = String::from_utf8(
            axum::body::to_bytes(r_export.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(exported_yaml.contains("id: pi-gw"));

        // 5. Dry-run catalog refresh previews `added` without writing models.json; live refresh writes & discovers model!
        let r_dry = app
            .clone()
            .oneshot(
                Request::post("/api/harnesses/pi-gw/refresh-catalog")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"dry_run":true,"args":[]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_dry.status(), StatusCode::OK);
        let dry_resp: RefreshHarnessCatalogResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_dry.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(dry_resp.ok && dry_resp.dry_run && dry_resp.changed);
        assert_eq!(dry_resp.added, vec!["gw-alpha/vendor/model-x"]);
        assert!(!managed_agent.join("models.json").exists());

        let r_live = app
            .clone()
            .oneshot(
                Request::post("/api/harnesses/pi-gw/refresh-catalog")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"dry_run":false,"args":[]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_live.status(), StatusCode::OK);
        let live_resp: RefreshHarnessCatalogResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_live.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(live_resp.ok && !live_resp.dry_run);
        assert_eq!(live_resp.catalog.models.len(), 1);
        assert_eq!(
            live_resp.catalog.models[0].qualified_id,
            "gw-alpha/vendor/model-x"
        );

        // P1 #9 regression: secret-bearing interactive refresh arg MUST be rejected with 400!
        let r_bad_refresh_arg = app
            .clone()
            .oneshot(
                Request::post("/api/harnesses/pi-gw/refresh-catalog")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"dry_run":true,"args":["--token=sk-leak123"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_bad_refresh_arg.status(), StatusCode::BAD_REQUEST);

        // 5b. P0 #1 regression: manual launch (`POST /api/stages/launch`) MUST respect a managed
        //     persona's `default_harness_id` & `harness_model_overrides` (never symlinking host auth.json)!
        let host_fake_agent = tmp.join("fake-host-agent");
        std::fs::create_dir_all(&host_fake_agent).unwrap();
        std::fs::write(
            host_fake_agent.join("auth.json"),
            r#"{"openai":{"key":"sk-host"}}"#,
        )
        .unwrap();
        let state_manual = AppState::new(
            FactoryStore::open(tmp.join("state.db")).unwrap(),
            Arc::new(LocalTransport::local()),
            Arc::new(FakeMux::new()),
            Arc::new(PiHarnessAdapter::new().with_host_agent_dir(Some(host_fake_agent))),
            work_root.clone(),
            false,
        );
        state_manual.set_live_data_root(tmp.clone());
        {
            let store = state_manual.store.lock().unwrap();
            let mut hp = store.get_harness_profile("pi-gw").unwrap().unwrap();
            hp.persona_models.insert(
                "staff-explorer".into(),
                vec![ModelSpec {
                    provider: "gw-alpha".into(),
                    id: "vendor/model-x".into(),
                    thinking: ThinkingLevel::High,
                }],
            );
            store.upsert_harness_profile(&hp).unwrap();
            store.set_global_default_harness("pi-gw").unwrap();
        }
        let app_manual = build_app(state_manual.clone());
        // Also exercise `PUT /api/harness-types/pi` (writes `<config_dir>/harness-types/pi.yaml`)!
        let r_ht = app_manual
            .clone()
            .oneshot(
                Request::put("/api/harness-types/pi")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "kind": "pi",
                            "skills": ["/opt/shared-skills/search"],
                            "extensions": ["/opt/shared-ext/baseline.ts"],
                            "mcp_allowlist": { "servers": [] }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_ht.status(), StatusCode::OK);
        assert!(tmp.join("harness-types/pi.yaml").is_file());

        // P1 regression: harness-type `.yml` file update preserves `.yml` (no duplicate `.yaml`)!
        let ht_yml = tmp.join("harness-types/pi.yml");
        std::fs::rename(tmp.join("harness-types/pi.yaml"), &ht_yml).unwrap();
        let r_ht_yml = app_manual
            .clone()
            .oneshot(
                Request::put("/api/harness-types/pi")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "kind": "pi",
                            "skills": ["/opt/shared-skills/search"],
                            "extensions": ["/opt/shared-ext/baseline.ts"],
                            "mcp_allowlist": { "servers": [] }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_ht_yml.status(), StatusCode::OK);
        assert!(ht_yml.is_file());
        assert!(!tmp.join("harness-types/pi.yaml").exists());

        // P1 regression: harness-centric Persona payload omitting `models` deserializes cleanly!
        let r_omitted_models = app_manual
            .clone()
            .oneshot(
                Request::post("/api/personas")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "id": "harness-owned-persona",
                            "name": "Harness Owned Persona",
                            "role": "Uses harness-owned model mappings only",
                            "system_instructions": "Be concise.",
                            "max_transient_errors_before_failover": 2,
                            "stage_budget_cap_usd": null,
                            "skills": [],
                            "extensions": [],
                            "mcp_allowlist": { "servers": [] },
                            "default_harness_id": "pi-gw"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_omitted_models.status(), StatusCode::OK);
        let _ = app_manual
            .clone()
            .oneshot(
                Request::delete("/api/personas/harness-owned-persona")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let repo_manual = tmp.join("manual-repo");
        std::fs::create_dir_all(&repo_manual).unwrap();
        let r_manual_launch = app_manual
            .clone()
            .oneshot(
                Request::post("/api/stages/launch")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "project_name": "manual-gw-proj",
                            "repo_path": repo_manual.to_string_lossy(),
                            "title": "Manual gateway check",
                            "prompt": "inspect",
                            "persona_id": "staff-explorer"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_manual_launch.status(), StatusCode::OK);
        let launched_manual: LaunchStageResponse = serde_json::from_slice(
            &axum::body::to_bytes(r_manual_launch.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let manual_stage_dir = work_root.join("stages").join(&launched_manual.attempt_id);
        assert!(
            !manual_stage_dir.join("pi-agent/auth.json").exists(),
            "manual launch on gateway-only FactoryManaged profile MUST NOT symlink host auth.json"
        );
        assert!(manual_stage_dir.join("pi-agent/models.json").exists());
        let manual_env: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(manual_stage_dir.join("stage.env.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manual_env["models"][0]["provider"], "gw-alpha");
        assert_eq!(manual_env["models"][0]["id"], "vendor/model-x");
        assert_eq!(manual_env["stage_env"]["GW_MODE"], "strict");

        // P0 #1 regression B: manual launch rejected due to incompatible Node `provided_harnesses`
        // MUST NOT leak an admission slot or orphan Requirement!
        {
            let store = state_manual.store.lock().unwrap();
            let mut local_n = store
                .list_nodes()
                .unwrap()
                .into_iter()
                .find(|n| n.id.as_str() == "local")
                .unwrap();
            local_n.max_concurrent_stages = Some(1);
            local_n.provided_harnesses = vec!["pi-plain".into()];
            store.upsert_node(&local_n).unwrap();
            // Clear prior attempt so active count baseline is 0
            let _ = store.cleanup_manual_launch_atomic(
                &store
                    .list_runs()
                    .unwrap()
                    .into_iter()
                    .find(|r| r.id == launched_manual.run_id)
                    .unwrap()
                    .requirement_id,
                &launched_manual.run_id,
                &launched_manual.attempt_id,
                StageAttemptStatus::Aborted,
                RunStatus::Cancelled,
                RequirementStatus::Archived,
                chrono::Utc::now().timestamp_millis(),
            );
        }
        let reqs_before_reject = state_manual
            .store
            .lock()
            .unwrap()
            .list_requirements()
            .unwrap()
            .len();
        let r_manual_reject = app_manual
            .clone()
            .oneshot(
                Request::post("/api/stages/launch")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "project_name": "manual-gw-reject",
                            "repo_path": repo_manual.to_string_lossy(),
                            "title": "Incompatible harness",
                            "prompt": "should fail before admission",
                            "persona_id": "staff-explorer"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_manual_reject.status(), StatusCode::BAD_REQUEST);
        {
            let store = state_manual.store.lock().unwrap();
            assert_eq!(
                store
                    .count_active_harness_attempts_on_node("local", None)
                    .unwrap(),
                0,
                "rejected manual launch MUST NOT leak an admission slot"
            );
            assert_eq!(
                store.list_requirements().unwrap().len(),
                reqs_before_reject,
                "rejected manual launch MUST NOT persist an orphan Requirement"
            );
        }

        // P1 #12 regression: deleting the SOLE advertised harness on a restricted Node MUST be
        // rejected with 409 Conflict instead of silently broadening the Node to unrestricted `[]`!
        let r_node_sole = app
            .clone()
            .oneshot(
                Request::put("/api/nodes/local/harnesses")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"provided_harnesses":["pi-gw"]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_node_sole.status(), StatusCode::OK);
        {
            let store = state.store.lock().unwrap();
            store.set_global_default_harness("pi-plain").unwrap();
        }
        let r_del_sole = app
            .clone()
            .oneshot(
                Request::delete("/api/harnesses/pi-gw")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_del_sole.status(), StatusCode::CONFLICT);

        // P1 #6 regression: editing a `.yml` harness file preserves its `.yml` filename (no duplicate `.yaml`)!
        let yml_path = tmp.join("harnesses/pi-gw.yml");
        std::fs::rename(tmp.join("harnesses/pi-gw.yaml"), &yml_path).unwrap();
        let mut renamed_gw = gw_profile.clone();
        renamed_gw.name = "Pi Gateway Updated".into();
        let r_upd_yml = app
            .clone()
            .oneshot(
                Request::put("/api/harnesses/pi-gw")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_string(&renamed_gw).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_upd_yml.status(), StatusCode::OK);
        assert!(yml_path.is_file());
        assert!(
            !tmp.join("harnesses/pi-gw.yaml").exists(),
            "updating a .yml harness file MUST preserve its filename instead of creating a duplicate .yaml"
        );

        // 6. Bind `local` node to provide `pi-plain` + `pi-gw`, and bind a persona to `pi-gw`.
        let r_node = app
            .clone()
            .oneshot(
                Request::put("/api/nodes/local/harnesses")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"provided_harnesses":["pi-plain","pi-gw"]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_node.status(), StatusCode::OK);

        // Set `pi-gw` as Global Factory Default via PUT /api/settings/default-harness
        let r_set_def = app
            .clone()
            .oneshot(
                Request::put("/api/settings/default-harness")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"default_harness_id":"pi-gw"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_set_def.status(), StatusCode::OK);
        // Verify GET /api/settings reflects the new Global Default!
        let r_get_def = app
            .clone()
            .oneshot(Request::get("/api/settings").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r_get_def.status(), StatusCode::OK);
        let settings: FactorySettings = serde_json::from_slice(
            &axum::body::to_bytes(r_get_def.into_body(), 64 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(settings.default_harness_id, "pi-gw");

        // Active Global Default harness cannot be deleted (409 Conflict).
        let r_del_ref = app
            .clone()
            .oneshot(
                Request::delete("/api/harnesses/pi-gw")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_del_ref.status(), StatusCode::CONFLICT);

        // Switch Global Factory Default back to `pi-plain`, then delete `pi-gw` cleanly (also prunes Node binding).
        let r_reset_def = app
            .clone()
            .oneshot(
                Request::put("/api/settings/default-harness")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"default_harness_id":"pi-plain"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_reset_def.status(), StatusCode::OK);

        let r_del_ok = app
            .clone()
            .oneshot(
                Request::delete("/api/harnesses/pi-gw")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_del_ok.status(), StatusCode::OK);
        assert!(!tmp.join("harnesses/pi-gw.yaml").exists());
        assert!(!yml_path.exists());
        let local_node = state
            .store
            .lock()
            .unwrap()
            .list_nodes()
            .unwrap()
            .into_iter()
            .find(|n| n.id.as_str() == "local")
            .unwrap();
        assert_eq!(local_node.provided_harnesses, vec!["pi-plain".to_string()]);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
