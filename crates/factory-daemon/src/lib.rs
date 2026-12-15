pub mod error;
pub mod routes;
pub mod state;
pub mod watcher;

use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderValue, Method, header};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;

pub use state::{AppState, DaemonSseEvent};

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
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use factory_domain::*;
    use factory_harness::PiHarnessAdapter;
    use factory_mux::RexAdapter;
    use factory_store::{FactoryStore, demo};
    use factory_transport::LocalTransport;
    use tower::ServiceExt;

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

    #[tokio::test]
    async fn demo_api_serves_health_snapshot_gate_resolution_and_feedback() {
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

        // 4. POST /api/gates/{id}/resolve resolves idempotently and rejects conflicting second answer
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

        // 5. POST /api/feedback + GET /api/feedback/export.md
        let fb_resp = app
            .clone()
            .oneshot(
                Request::post("/api/feedback")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"polish","title":"Add dark contrast","notes":"More contrast on pills","route":"/board"}"#,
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
        let md = String::from_utf8(md_bytes.to_vec()).unwrap();
        assert!(md.contains("Add dark contrast"));
    }

    #[tokio::test]
    async fn watcher_reconciles_events_jsonl_and_gate_requests_and_writes_res_file() {
        let tmp = std::env::temp_dir().join(format!(
            "factory-daemon-watcher-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        let state = AppState::new(
            store,
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.clone(),
            false,
        );

        // Seed an attempt with offset 0 so watcher tails from byte 0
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
        let evt = HarnessEvent::HumanTakeoverStarted {
            trigger: "rex_pane_keyboard_input".into(),
            ts_ms: 500,
        };
        state
            .transport
            .append_line(
                &stage_dir.join("events.jsonl"),
                &serde_json::to_string(&evt).unwrap(),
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
        state
            .transport
            .write_file_atomic(
                &stage_dir.join("gates/gate-live-ask-1.req.json"),
                serde_json::to_string(&gate_req).unwrap().as_bytes(),
            )
            .await
            .unwrap();

        let count = watcher::reconcile_stage_dir(&state, attempt_id)
            .await
            .unwrap();
        assert_eq!(count, 1);

        // Verify gate registered and resolving it via HTTP writes `.res.json` atomically!
        let app = build_app(state.clone());
        let resp = app
            .oneshot(
                Request::post("/api/gates/gate-live-ask-1/resolve")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"response":{"selected":["Yes"]}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let res_file = stage_dir.join("gates/gate-live-ask-1.res.json");
        assert!(res_file.exists());
        let res_content = std::fs::read_to_string(res_file).unwrap();
        assert!(res_content.contains("Yes"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
