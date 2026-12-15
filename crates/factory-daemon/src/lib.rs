pub mod error;
pub mod lifecycle;
pub mod routes;
pub mod state;
pub mod watcher;

use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderValue, Method, header};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;

pub use factory_domain::DaemonSseEvent;
pub use state::AppState;

/// Build the full Axum application router with strict localhost-only CORS.
pub fn build_app(state: Arc<AppState>) -> Router {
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
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::OPTIONS])
        .allow_headers([header::CONTENT_TYPE, header::ACCEPT]);

    routes::api_router(state)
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
        assert_eq!(snap.runs.len(), 6);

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
                stage_id: "implement".into(),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: Some("test".into()),
                node_id: NodeId::local(),
                persona_id: "careful-implementer".into(),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Running,
                verdict: None,
                started_at_ms: 100,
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

    #[test]
    fn lifecycle_reducer_handles_cross_batch_multi_gates_and_handback_with_pending_gate() {
        let base_attempt = StageAttempt {
            id: "a1".into(),
            run_id: "r1".into(),
            stage_id: "plan".into(),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: NodeId::local(),
            persona_id: "p".into(),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Running,
            verdict: None,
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
            strict_arch_blocking: true,
            created_at_ms: 1,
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
            strict_arch_blocking: false,
            created_at_ms: 2,
        };
        let repo = Repository {
            id: "repo-custom-app".into(),
            project_id: "proj-custom".into(),
            slug: "app".into(),
            local_path: "/repos/app".into(),
            default_branch: "main".into(),
            arch_role: "workspace".into(),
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
            id: "req-1".into(),
            project_id: "proj-custom".into(),
            slug: "deploy-step".into(),
            title: "Deploy".into(),
            description: "Run pr_deploy".into(),
            target_repo_ids: vec![repo.id.clone()],
            status: RequirementStatus::Active,
            created_at_ms: 2,
        };
        let run = Run {
            id: "run-1".into(),
            requirement_id: "req-1".into(),
            workflow_id: "strict-wf-v2".into(),
            workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
            status: RunStatus::Running,
            current_stage: "pr_deploy".into(),
            workspace: ws,
            pr_set: vec![],
            created_at_ms: 2,
            updated_at_ms: 2,
        };
        let att = StageAttempt {
            id: "att-pr-deploy-1".into(),
            run_id: "run-1".into(),
            stage_id: "pr_deploy".into(),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: NodeId::local(),
            persona_id: "release-operator".into(),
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
            started_at_ms: 2,
            ended_at_ms: None,
        };

        // P1-8 & P2-14: Existing project policy is preserved and `pr_deploy` stage ID stays exact!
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

        // P1-4: Stranded Queued launch intent with no mux_handle is reconciled on startup!
        let mut att_stranded = att.clone();
        att_stranded.id = "att-stranded-1".into();
        att_stranded.stage_id = "test".into();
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
                strict_arch_blocking: false,
                created_at_ms: 1,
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
}
