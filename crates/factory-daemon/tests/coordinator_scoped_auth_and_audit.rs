use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use factory_daemon::{AppState, build_app};
use factory_harness::PiHarnessAdapter;
use factory_mux::RexAdapter;
use factory_store::{
    FactoryStore,
    auth::{AuthStore, TokenScope},
    demo::seed_demo,
};
use factory_transport::LocalTransport;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const RUN: &str = "/api/runs/run-atlas-stacked-v2";

async fn call(app: &Router, token: &str, path: &str, body: Value, expected: u16) -> Value {
    let req = if body.is_null() {
        Request::get(path)
    } else {
        Request::post(path)
    }
    .header("authorization", format!("Bearer {token}"))
    .header("content-type", "application/json")
    .body(Body::from(body.to_string()))
    .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = to_bytes(res.into_body(), 8 * 1024 * 1024).await.unwrap();
    assert_eq!(
        status.as_u16(),
        expected,
        "{path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn scope_matrix_and_audited_dispatch() {
    let store = FactoryStore::open_in_memory().unwrap();
    seed_demo(&store).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::local()),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        std::env::temp_dir(),
        false,
        None,
    );
    let auth = AuthStore::open_in_memory().unwrap();
    let [read, intake, operator, admin] = ["read", "intake:write", "operator", "admin"].map(|s| {
        auth.create_token(s, &[TokenScope::parse(s).unwrap()], 1)
            .unwrap()
            .plaintext_token
    });
    *state.auth_store.lock().unwrap() = Some(auth);
    let app = build_app(state.clone());
    let diag = format!("{RUN}/diagnostics");
    let unblock = format!("{RUN}/unblock");
    let action = json!({"action":{"kind":"escalate"},"reason":"review stalled work"});
    call(&app, &intake, &diag, Value::Null, 403).await;
    call(&app, &operator, &diag, Value::Null, 200).await;
    call(&app, &operator, "/api/projects", json!({}), 403).await;
    call(
        &app,
        &admin,
        "/api/projects",
        json!({"slug":"test","name":"","repositories":[]}),
        400,
    )
    .await;
    for token in [&read, &intake] {
        for path in [
            &unblock,
            &format!("{RUN}/abort"),
            &format!("{RUN}/intervene"),
            &format!("{RUN}/poll-pr"),
            "/api/stages/att-gw-sdk-wait-1/steer",
            "/api/stages/att-gw-sdk-wait-1/handback",
            "/api/gates/no-gate/resolve",
        ] {
            call(&app, token, path, action.clone(), 403).await;
        }
    }
    call(&app, &operator, &unblock, action, 200).await;
    let data = call(&app, &read, &diag, Value::Null, 200).await;
    let log = data["operator_audit_log"].as_array().unwrap();
    assert_eq!(log.len(), 13);
    assert_eq!(log[0]["actor_scope"], "read_only");
    assert_eq!(log[0]["outcome"], "rejected");
    assert_eq!(log[4]["attempt_id"], "att-gw-sdk-wait-1");
    let last = log.last().unwrap();
    assert_eq!(last["actor_label"], "operator");
    assert_eq!(last["attempt_id"], "att-gw-sdk-wait-1");
    assert_eq!(last["action"], "unblock:escalate");
    assert_eq!(last["reason"], "review stalled work");
    assert_eq!(last["outcome"], "success");
    let snapshot = call(&app, &admin, "/api/state", Value::Null, 200).await;
    assert_eq!(snapshot["operator_audit_log"].as_array().unwrap().len(), 15);
    assert!(!snapshot.to_string().contains(&operator));

    let mut run = state
        .store
        .lock()
        .unwrap()
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == "run-atlas-stacked-v2")
        .unwrap();
    run.status = factory_domain::RunStatus::PausedForTakeover;
    state.store.lock().unwrap().upsert_run(&run).unwrap();
    call(
        &app,
        &operator,
        &unblock,
        json!({"action":{"kind":"poll_wait","wait_id":"wait-gw-sdk-102"}}),
        409,
    )
    .await;
    let data = call(&app, &read, &diag, Value::Null, 200).await;
    let rejected = data["operator_audit_log"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(rejected["wait_id"], "wait-gw-sdk-102");
    assert_eq!(rejected["outcome"], "rejected");
    assert_eq!(rejected["details_json"], r#"{"http_status":409}"#);
}
