use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use factory_daemon::{AppState, build_app};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::RexAdapter;
use factory_plugins::{
    PluginResult, PrMergeRequest, PrMergeResponse, PrPollRequest, PrPollResponse,
    PrRetargetBaseRequest, PrSensorPlugin,
};
use factory_store::{FactoryStore, demo::seed_demo};
use factory_transport::LocalTransport;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const RUN: &str = "run-atlas-stacked-v2";
const WAIT: &str = "wait-gw-sdk-102";
const ATT: &str = "att-gw-sdk-wait-1";

struct QuietSensor;
#[async_trait::async_trait]
impl PrSensorPlugin for QuietSensor {
    fn plugin_id(&self) -> &str {
        "test-sensor"
    }
    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        assert_eq!(req.pr_number, 102);
        Ok(serde_json::from_value(json!({"next_cursor_json":"{\"checked\":true}"})).unwrap())
    }
    async fn retarget_base(&self, _: &PrRetargetBaseRequest) -> PluginResult<()> {
        panic!("unexpected retarget")
    }
    async fn merge_pr(&self, _: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        panic!("unexpected merge")
    }
}

struct TestDir(std::path::PathBuf);
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn setup() -> (TestDir, Arc<AppState>, Router) {
    let dir = TestDir(std::env::temp_dir().join(format!("factory-diag-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0).unwrap();
    let store = FactoryStore::open_in_memory().unwrap();
    seed_demo(&store).unwrap();
    let mut run = store
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == RUN)
        .unwrap();
    run.workflow_yaml = factory_engine::FEATURE_SDLC_V2_YAML.into();
    store.upsert_run(&run).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::local()),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        dir.0.clone(),
        false,
        Some(Arc::new(QuietSensor)),
    );
    (dir, state.clone(), build_app(state))
}

async fn call(app: &Router, path: &str, body: Value, expected: u16) -> Value {
    let req = if body.is_null() {
        Request::get(path).body(Body::empty())
    } else {
        Request::post(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
    }
    .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 8 * 1024 * 1024).await.unwrap();
    assert_eq!(
        status.as_u16(),
        expected,
        "{path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap()
}
async fn unblock(app: &Router, action: Value, expected: u16) -> Value {
    call(
        app,
        &format!("/api/runs/{RUN}/unblock"),
        json!({"action":action,"reason":"operator verification"}),
        expected,
    )
    .await
}

#[tokio::test]
async fn diagnostics_scope_before_limit_and_verified_artifact_bytes() {
    let (_dir, state, app) = setup();
    {
        let s = state.store.lock().unwrap();
        for i in 0..505 {
            s.record_external_event_if_new(&ExternalEventLedgerEntry {
                id: format!("e-{i}"),
                provider: "test".into(),
                repo_id: "repo-atlas-sdk".into(),
                pr_number: if i == 0 { 102 } else { 999 },
                external_event_id: format!("external-{i}"),
                event_type: "review".into(),
                head_sha: None,
                payload_json: "{}".into(),
                observed_at_ms: 1_900_000_000_000 + i,
                consumed_by_wait_id: None,
            })
            .unwrap();
        }
        let content = json!({"repo_id":"repo-atlas-sdk","pr_number":102,"authors":["reviewer"],"transition_key":"review_comment","trigger_head_sha":"abc"}).to_string();
        s.upsert_task_memory_entry(&TaskMemoryEntry {
            id: "feedback-test".into(),
            run_id: RUN.into(),
            change_id: None,
            scope_kind: TaskMemoryScopeKind::Initiative,
            mem_key: "control/pending_pr_feedback_reply/repo-atlas-sdk".into(),
            revision: 1,
            content_sha256: factory_memory::sha256_hex(content.as_bytes()),
            content,
            updated_at_ms: 123,
        })
        .unwrap();
    }
    let d = call(
        &app,
        &format!("/api/runs/{RUN}/diagnostics"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(d["external_events"][0]["id"], "e-0");
    assert_eq!(
        d["pending_pr_feedback_replies"][0]["authors"][0],
        "reviewer"
    );
    assert!(
        d["stage_attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["run_id"] == RUN && a["last_event_offset"].is_number())
    );
    let events = call(
        &app,
        &format!("/api/external-events?run_id={RUN}&repo_id=repo-atlas-sdk&pr_number=102&limit=1"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(events[0]["id"], "e-0");
    let waits = call(
        &app,
        &format!("/api/external-waits?run_id={RUN}&pending_only=true"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(waits[0]["id"], WAIT);
    let gates = call(
        &app,
        &format!("/api/gates?run_id={RUN}&pending_only=true"),
        Value::Null,
        200,
    )
    .await;
    let gate = call(
        &app,
        &format!("/api/gates/{}", gates[0]["id"].as_str().unwrap()),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(gate, gates[0]);
    assert!(gate["request"].is_object());
    assert!(call(&app, "/api/nodes/health", Value::Null, 200).await[0]["health"].is_object());
    let base = "/api/stages/att-gw-sdk-mv-1/artifacts";
    let records = call(&app, base, Value::Null, 200).await;
    assert_eq!(records[0]["name"], "merge-verify.md");
    let root = state
        .stage_dir("att-gw-sdk-mv-1")
        .unwrap()
        .join("artifacts");
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("merge-verify.md");
    let url = format!("{base}/merge-verify.md/content");
    std::fs::write(&file, b"4").unwrap();
    assert_eq!(call(&app, &url, Value::Null, 200).await["content"], "4");
    std::fs::write(&file, b"5").unwrap();
    call(&app, &url, Value::Null, 409).await;
    std::fs::write(&file, vec![0; 262145]).unwrap();
    call(&app, &url, Value::Null, 400).await;
}

#[tokio::test]
async fn wait_override_requires_reason_exact_transition_and_current_wait() {
    let (_dir, state, app) = setup();
    let action = json!({"kind":"override_wait","wait_id":WAIT,"transition_key":"review_comment"});
    call(
        &app,
        &format!("/api/runs/{RUN}/unblock"),
        json!({"action":action,"reason":"   "}),
        400,
    )
    .await;
    let error = unblock(
        &app,
        json!({"kind":"override_wait","wait_id":WAIT,"transition_key":"pass"}),
        400,
    )
    .await;
    assert!(error.to_string().contains("undeclared"), "{error}");
    let polled = unblock(&app, json!({"kind":"poll_wait","wait_id":WAIT}), 200).await;
    assert_eq!(polled["message"], "Still waiting");
    unblock(&app, action.clone(), 200).await;
    unblock(&app, action, 404).await;
    let s = state.store.lock().unwrap();
    assert!(
        s.list_stage_attempts(Some(RUN))
            .unwrap()
            .iter()
            .any(|a| a.parent_attempt_id.as_deref() == Some(ATT)
                && a.status == StageAttemptStatus::Queued)
    );
}

#[tokio::test]
async fn escalation_and_retry_reopen_wait_without_synthesizing_completion() {
    let (_dir, state, app) = setup();
    let response = unblock(&app, json!({"kind":"escalate"}), 200).await;
    assert_eq!(response["attempt_id"], ATT);
    unblock(&app, json!({"kind":"reingest"}), 409).await;
    unblock(&app, json!({"kind":"retry_stage"}), 200).await;
    assert!(
        state
            .store
            .lock()
            .unwrap()
            .list_external_waits(Some(RUN), true)
            .unwrap()
            .iter()
            .any(|w| w.id != WAIT)
    );
}

#[tokio::test]
async fn reingest_recorded_completion_opens_human_successor() {
    let (dir, state, app) = setup();
    let repo = dir.0.join("review");
    std::fs::create_dir(&repo).unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(&repo)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    {
        let s = state.store.lock().unwrap();
        let mut a = s
            .list_stage_attempts(Some(RUN))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-gw-web-tr-1")
            .unwrap();
        let mut change = s
            .list_changes(Some(RUN), None)
            .unwrap()
            .into_iter()
            .find(|c| Some(&c.id) == a.change_id.as_ref())
            .unwrap();
        change.workspace.root = dir.0.display().to_string();
        change.workspace.active_cwd = change.workspace.root.clone();
        for wt in &mut change.workspace.repos {
            wt.path = repo.display().to_string();
            wt.base_ref = "main".into();
        }
        s.upsert_change(&change).unwrap();
        a.id = "att-repaired-review".into();
        a.attempt_no += 1;
        a.started_at_ms += 100_000;
        a.ended_at_ms = Some(a.started_at_ms + 1);
        a.status = StageAttemptStatus::NeedsIntervention;
        a.verdict = Some(StageVerdict::Pass);
        a.outcome_transition = Some("pass".into());
        s.upsert_stage_attempt(&a).unwrap();
        s.park_operator_attempt(RUN, &a.id, "review repaired", a.started_at_ms + 2)
            .unwrap();
    }
    unblock(&app, json!({"kind":"reingest"}), 200).await;
    let s = state.store.lock().unwrap();
    assert!(s.list_stage_attempts(Some(RUN)).unwrap().iter().any(
        |a| a.parent_attempt_id.as_deref() == Some("att-repaired-review")
            && a.stage_kind == StageKind::Human
    ));
}

#[tokio::test]
async fn reconcile_complete_lines_and_cancel_only_target_harness() {
    let (_dir, state, app) = setup();
    let mut a = state
        .store
        .lock()
        .unwrap()
        .list_stage_attempts(Some(RUN))
        .unwrap()
        .into_iter()
        .find(|a| a.id == ATT)
        .unwrap();
    a.id = "att-stuck".into();
    a.attempt_no = 2;
    a.stage_kind = StageKind::Harness;
    a.node_id = Some(NodeId::local());
    a.persona_id = Some("careful-implementer".into());
    a.stage_id = "implement".into();
    a.status = StageAttemptStatus::Running;
    a.mux_handle = Some(MuxHandle {
        node_id: NodeId::local(),
        mux_kind: MuxKind::Rex,
        session_id: "session".into(),
        window_id: "window".into(),
        block_id: "block".into(),
        session_label: "test".into(),
    });
    a.last_event_offset = 0;
    a.started_at_ms += 100_000;
    state
        .store
        .lock()
        .unwrap()
        .upsert_stage_attempt(&a)
        .unwrap();
    let root = state.stage_dir(&a.id).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let line = serde_json::to_string(&HarnessEvent::AgentStarted { ts_ms: 100 }).unwrap();
    std::fs::write(root.join("events.jsonl"), format!("{line}\n{{")).unwrap();
    unblock(
        &app,
        json!({"kind":"reconcile_watcher","attempt_id":a.id}),
        200,
    )
    .await;
    unblock(
        &app,
        json!({"kind":"cancel_attempt","attempt_id":a.id}),
        200,
    )
    .await;
    let envelope: HarnessCommandEnvelope =
        serde_json::from_slice(&std::fs::read(root.join("inbox.jsonl")).unwrap()).unwrap();
    assert_eq!(envelope.seq, 1);
    assert!(matches!(
        envelope.command,
        HarnessCommand::Abort {
            close_run: true,
            ..
        }
    ));
    let s = state.store.lock().unwrap();
    let parked = s
        .list_stage_attempts(Some(RUN))
        .unwrap()
        .into_iter()
        .find(|p| p.id == a.id)
        .unwrap();
    assert_eq!(parked.last_event_offset, line.len() as u64 + 1);
    assert_eq!(parked.status, StageAttemptStatus::NeedsIntervention);
    assert!(s.is_run_advanceable(RUN).unwrap());
}

#[tokio::test]
async fn any_takeover_lease_vetoes_all_three_routes() {
    for scope in ["run", "change", "attempt"] {
        let (_dir, state, app) = setup();
        {
            let s = state.store.lock().unwrap();
            match scope {
                "run" => {
                    let mut r = s
                        .list_runs()
                        .unwrap()
                        .into_iter()
                        .find(|r| r.id == RUN)
                        .unwrap();
                    r.status = RunStatus::PausedForTakeover;
                    s.upsert_run(&r).unwrap();
                }
                "change" => {
                    let mut c = s.list_changes(Some(RUN), None).unwrap().remove(0);
                    c.status = ChangeStatus::PausedForTakeover;
                    s.upsert_change(&c).unwrap();
                }
                _ => {
                    let mut a = s.list_stage_attempts(Some(RUN)).unwrap().remove(0);
                    a.status = StageAttemptStatus::PausedForTakeover;
                    s.upsert_stage_attempt(&a).unwrap();
                }
            }
        }
        unblock(&app, json!({"kind":"escalate"}), 409).await;
        for action in [
            "escalate",
            "abort",
            "reingest_and_advance",
            "retry_stage",
            "spawn_controller",
        ] {
            call(
                &app,
                &format!("/api/runs/{RUN}/intervene"),
                json!({"action":action}),
                409,
            )
            .await;
        }
        let err = call(&app, &format!("/api/runs/{RUN}/poll-pr"), json!({}), 409).await;
        assert!(err.to_string().contains("PausedForTakeover"));
    }
}
