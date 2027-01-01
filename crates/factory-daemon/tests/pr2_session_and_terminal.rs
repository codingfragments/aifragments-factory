use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_store::auth::{AuthStore, TokenScope};
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct TermRecordingMux {
    sent_inputs: Arc<Mutex<Vec<(String, bool)>>>,
    sent_keys: Arc<Mutex<Vec<String>>>,
    status: Arc<Mutex<BlockStatus>>,
    ansi_output: String,
}

#[async_trait]
impl MultiplexerAdapter for TermRecordingMux {
    fn kind(&self) -> MuxKind {
        MuxKind::Rex
    }
    async fn check_available(&self) -> MuxResult<MuxHealth> {
        Ok(MuxHealth {
            kind: MuxKind::Rex,
            available: true,
            version: Some("stub".into()),
            message: None,
        })
    }
    async fn ensure_session(&self, label: &str, _cwd: &str) -> MuxResult<String> {
        Ok(format!("sess-{label}"))
    }
    async fn spawn_block(&self, session_id: &str, spec: SpawnSpec) -> MuxResult<MuxHandle> {
        Ok(MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: session_id.to_string(),
            session_label: spec.session_label,
            window_id: "win-1".into(),
            block_id: format!("blk-{}", uuid::Uuid::new_v4().simple()),
        })
    }
    async fn block_status(&self, _handle: &MuxHandle) -> MuxResult<BlockStatus> {
        Ok(self.status.lock().unwrap().clone())
    }
    async fn capture(
        &self,
        _handle: &MuxHandle,
        _format: CaptureFormat,
        _trim: bool,
    ) -> MuxResult<String> {
        Ok(self.ansi_output.clone())
    }
    async fn send_input(&self, _handle: &MuxHandle, text: &str, submit: bool) -> MuxResult<()> {
        self.sent_inputs
            .lock()
            .unwrap()
            .push((text.to_string(), submit));
        Ok(())
    }
    async fn send_key(&self, _handle: &MuxHandle, key: &str) -> MuxResult<()> {
        self.sent_keys.lock().unwrap().push(key.to_string());
        Ok(())
    }
    async fn kill_block(&self, _handle: &MuxHandle) -> MuxResult<()> {
        Ok(())
    }
    async fn kill_session(&self, _session_id: &str) -> MuxResult<()> {
        Ok(())
    }
    async fn focus_client(
        &self,
        client_id: Option<&str>,
        _handle: &MuxHandle,
    ) -> MuxResult<FocusOutcome> {
        Ok(FocusOutcome::Focused {
            client_id: client_id.unwrap_or("c1").into(),
        })
    }
}

fn init_git_repo(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.email", "test@example.test"],
        &["config", "user.name", "Test"],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(dir.join("README.md"), "# Demo\n").unwrap();
    for args in [&["add", "."][..], &["commit", "-m", "init"]] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
    }
}

async fn json_body<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn pr2_session_transcript_terminal_tail_and_raw_input_guards() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-pr2-session-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo(&repo_dir);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let sent_inputs = Arc::new(Mutex::new(Vec::new()));
    let sent_keys = Arc::new(Mutex::new(Vec::new()));
    let block_status = Arc::new(Mutex::new(BlockStatus::Running));
    let live_ansi = "\x1b[32mLIVE\x1b[0m running tests...\n";
    let mux = Arc::new(TermRecordingMux {
        sent_inputs: sent_inputs.clone(),
        sent_keys: sent_keys.clone(),
        status: block_status.clone(),
        ansi_output: live_ansi.into(),
    });

    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        mux,
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    let auth_store = AuthStore::open(tmp.join("auth.db")).unwrap();
    let tok = auth_store
        .create_token("ci", &[TokenScope::Read, TokenScope::IntakeWrite], 1)
        .unwrap();
    *state.auth_store.lock().unwrap() = Some(auth_store);

    let app = build_app(state.clone());

    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "sess".into(),
                        name: "Sess".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "app".into(),
                            local_path: repo_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "web".into(),
                            in_repo_memory_paths: vec![],
                            delivery_mode: None,
                            pr_plugin_id: None,
                        }],
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let created: CreateProjectResponse = json_body(r_proj).await;

    let r_start = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: created.project.id.clone(),
                        title: "Session viewer test".into(),
                        description: "Verify Pi session JSONL + ANSI tail + raw input".into(),
                        target_repo_ids: vec![created.repositories[0].id.clone()],
                        work_kind: Some(RequirementWorkKind::Feature),
                        workflow_yaml: None,
                        workflow_id: Some("default-sdlc-v1".into()),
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
    let started: StartRequirementResponse = json_body(r_start).await;
    let att_id = started.attempt_id.clone();

    // 1. Write a real Pi session JSONL + inbox.jsonl steering message and verify GET /session parses all 6 kinds!
    let stage_dir = work_root.join("stages").join(&att_id);
    std::fs::create_dir_all(stage_dir.join("session")).unwrap();
    std::fs::write(
        stage_dir.join("inbox.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "seq": 1,
                "cmd_id": "c1",
                "type": "steer",
                "message": "Focus on SQLite migrations first",
                "ts_ms": 1000
            })
        ),
    )
    .unwrap();
    let session_jsonl = [
        serde_json::json!({
            "type": "message",
            "id": "m1",
            "timestamp": "2026-12-23T12:00:00.000Z",
            "message": {"role": "user", "content": [{"type": "text", "text": "Inspect the repo"}]}
        }),
        serde_json::json!({
            "type": "message",
            "id": "m2",
            "timestamp": "2026-12-23T12:00:01.000Z",
            "message": {
                "role": "assistant",
                "model": "claude-sonnet-4-6",
                "content": [
                    {"type": "thinking", "thinking": "Checking repository structure."},
                    {"type": "toolCall", "id": "tc1", "name": "read", "arguments": {"path": "/opt/skills/ui-sdk/SKILL.md"}},
                    {"type": "text", "text": "Ready to implement."}
                ]
            }
        }),
        serde_json::json!({
            "type": "message",
            "id": "m3",
            "timestamp": "2026-12-23T12:00:02.000Z",
            "message": {"role": "toolResult", "toolCallId": "tc1", "toolName": "read", "isError": false, "content": [{"type": "text", "text": "# Skill"}]}
        }),
    ]
    .iter()
    .map(|v| v.to_string())
    .collect::<Vec<_>>()
    .join("\n")
        + "\n{\"partial\":";
    std::fs::write(stage_dir.join("session/2026-12-23_pi.jsonl"), session_jsonl).unwrap();

    let r_sess = app
        .clone()
        .oneshot(
            Request::get(format!("/api/stages/{att_id}/session"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_sess.status(), StatusCode::OK);
    let sess: StageSessionTranscriptResponse = json_body(r_sess).await;
    assert_eq!(sess.source, "pi_session_jsonl");
    assert!(sess.loaded_skills.contains(&"ui-sdk".to_string()));
    for expected_kind in [
        SessionEntryKind::Input,
        SessionEntryKind::Thinking,
        SessionEntryKind::Tool,
        SessionEntryKind::Skill,
        SessionEntryKind::Output,
        SessionEntryKind::Steering,
    ] {
        assert!(
            sess.entries.iter().any(|e| e.kind == expected_kind),
            "expected entry kind {expected_kind:?} in parsed session"
        );
    }

    // 2. GET /terminal returns live colored VT output while running!
    let r_term_live = app
        .clone()
        .oneshot(
            Request::get(format!("/api/stages/{att_id}/terminal"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_term_live.status(), StatusCode::OK);
    let term_live: StageTerminalResponse = json_body(r_term_live).await;
    assert!(term_live.live);
    assert_eq!(term_live.ansi, live_ansi);

    // 3. POST /input security & validation:
    //    - Scoped bearer token -> 403 Forbidden
    //    - Disallowed key -> 400 BadRequest
    //    - Empty payload -> 400 BadRequest
    //    - Valid text & Ctrl+C -> 200 OK with Pi takeover_notice!
    let r_tok = app
        .clone()
        .oneshot(
            Request::post(format!("/api/stages/{att_id}/input"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {}", tok.plaintext_token))
                .body(Body::from(r#"{"text":"hi"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tok.status(), StatusCode::FORBIDDEN);

    let r_bad_key = app
        .clone()
        .oneshot(
            Request::post(format!("/api/stages/{att_id}/input"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"text":"","key":"rm -rf /"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_bad_key.status(), StatusCode::BAD_REQUEST);

    let r_empty = app
        .clone()
        .oneshot(
            Request::post(format!("/api/stages/{att_id}/input"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"text":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_empty.status(), StatusCode::BAD_REQUEST);

    let r_inp_ok = app
        .clone()
        .oneshot(
            Request::post(format!("/api/stages/{att_id}/input"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"text":"yes","submit":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_inp_ok.status(), StatusCode::OK);
    let inp_resp: StageSendInputResponse = json_body(r_inp_ok).await;
    assert!(inp_resp.ok);
    assert!(inp_resp.takeover_notice.is_some());
    assert_eq!(
        sent_inputs.lock().unwrap().as_slice(),
        &[("yes".to_string(), false)]
    );
    // P0 #1: Raw PTY input (even with submit=false!) MUST durably establish PausedForTakeover on BOTH attempt & Run!
    {
        let store = state.store.lock().unwrap();
        let att = store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == att_id)
            .unwrap();
        assert_eq!(att.status, StageAttemptStatus::PausedForTakeover);
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::PausedForTakeover);
    }

    let r_key_ok = app
        .clone()
        .oneshot(
            Request::post(format!("/api/stages/{att_id}/input"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"text":"","key":"Ctrl+C"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_key_ok.status(), StatusCode::OK);
    assert_eq!(
        sent_keys.lock().unwrap().as_slice(),
        &["Ctrl+C".to_string()]
    );

    // P1 #5: Retained Exited pane in Rex MUST report `live: false` on GET /terminal and return 409 on POST /input!
    *block_status.lock().unwrap() = BlockStatus::Exited { exit_code: Some(0) };
    let r_exited_term = app
        .clone()
        .oneshot(
            Request::get(format!("/api/stages/{att_id}/terminal"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_exited_term.status(), StatusCode::OK);
    let exited_term: StageTerminalResponse = json_body(r_exited_term).await;
    assert!(
        !exited_term.live,
        "retained exited Rex pane must report live=false"
    );
    let r_exited_inp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/stages/{att_id}/input"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"text":"still alive?"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_exited_inp.status(),
        StatusCode::CONFLICT,
        "POST /input against retained exited Rex pane must fail with 409 Conflict"
    );

    // 4. Once attempt is terminal and `terminal.ansi` is archived:
    //    - GET /terminal returns `live: false` with archived `terminal.ansi`!
    //    - POST /input returns `409 Conflict`!
    let archived_ansi = "\x1b[36mARCHIVED\x1b[0m final scrollback\n";
    std::fs::write(stage_dir.join("terminal.ansi"), archived_ansi).unwrap();
    {
        let store = state.store.lock().unwrap();
        let mut att = store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == att_id)
            .unwrap();
        att.status = StageAttemptStatus::Succeeded;
        att.verdict = Some(StageVerdict::Pass);
        att.ended_at_ms = Some(chrono::Utc::now().timestamp_millis());
        store.upsert_stage_attempt(&att).unwrap();
        store
            .mark_attempt_process_exited_only(&att_id, chrono::Utc::now().timestamp_millis())
            .unwrap();
    }

    let r_term_arch = app
        .clone()
        .oneshot(
            Request::get(format!("/api/stages/{att_id}/terminal"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_term_arch.status(), StatusCode::OK);
    let term_arch: StageTerminalResponse = json_body(r_term_arch).await;
    assert!(!term_arch.live);
    assert_eq!(term_arch.ansi, archived_ansi);

    let r_closed_inp = app
        .oneshot(
            Request::post(format!("/api/stages/{att_id}/input"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"text":"late"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_closed_inp.status(), StatusCode::CONFLICT);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn pr2_raw_key_takeover_survives_stale_watcher_projection_and_resumes_deferred_completion() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-pr2-takeover-race-{}",
        uuid::Uuid::new_v4()
    ));
    let repo_dir = tmp.join("repo");
    let cfg_dir = tmp.join("cfg");
    init_git_repo(&repo_dir);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let sent_keys = Arc::new(Mutex::new(Vec::new()));
    let mux = Arc::new(TermRecordingMux {
        sent_inputs: Arc::new(Mutex::new(Vec::new())),
        sent_keys: sent_keys.clone(),
        status: Arc::new(Mutex::new(BlockStatus::Running)),
        ansi_output: "running\n".into(),
    });

    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        mux,
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();
    let app = build_app(state.clone());

    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "race".into(),
                        name: "Race".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "app".into(),
                            local_path: repo_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "web".into(),
                            in_repo_memory_paths: vec![],
                            delivery_mode: None,
                            pr_plugin_id: None,
                        }],
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let created: CreateProjectResponse = json_body(r_proj).await;

    let r_start = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: created.project.id.clone(),
                        title: "Takeover race check".into(),
                        description: "Ensure raw Ctrl+C pauses atomically and survives stale watcher projection".into(),
                        target_repo_ids: vec![created.repositories[0].id.clone()],
                        work_kind: Some(RequirementWorkKind::Feature),
                        workflow_yaml: None,
                        workflow_id: Some("default-sdlc-v1".into()),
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
    let started: StartRequirementResponse = json_body(r_start).await;
    let att_id = started.attempt_id.clone();

    // 0. Production `POST /api/stages/{attempt_id}/steer` writes `ts_ms` on `inbox.jsonl` envelopes!
    let r_steer = app
        .clone()
        .oneshot(
            Request::post(format!("/api/stages/{att_id}/steer"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "mode": "steer",
                        "message": "Production steer with ts_ms",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_steer.status(), StatusCode::OK);
    let inbox_path = work_root.join("stages").join(&att_id).join("inbox.jsonl");
    let inbox_raw = std::fs::read_to_string(&inbox_path).unwrap();
    let parsed_env: serde_json::Value =
        serde_json::from_str(inbox_raw.lines().next().unwrap()).unwrap();
    assert!(
        parsed_env.get("ts_ms").and_then(|v| v.as_i64()).is_some(),
        "production steer envelope MUST persist ts_ms: {parsed_env}"
    );

    // 1. Key-only raw input (`Ctrl+C`) on a fresh Running Pi attempt establishes durable takeover!
    let r_key = app
        .clone()
        .oneshot(
            Request::post(format!("/api/stages/{att_id}/input"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"text":"","key":"Ctrl+C"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_key.status(), StatusCode::OK);
    assert_eq!(
        sent_keys.lock().unwrap().as_slice(),
        &["Ctrl+C".to_string()]
    );

    // 2. Simulate P0 #1 stale watcher projection: watcher snapshotted `Running` BEFORE raw input,
    //    then calls `ingest_stage_events_with_transition_and_artifacts` with a `StageCompleted`
    //    event projecting `Succeeded`. Transaction MUST preserve `PausedForTakeover` while
    //    durably recording `verdict = Some(Pass)` and `outcome_transition = Some("pass")`!
    let completed_ev = factory_domain::HarnessEvent::StageCompleted {
        verdict: StageVerdict::Pass,
        transition: Some("pass".into()),
        summary: "done".into(),
        ts_ms: 1000,
    };
    {
        let store = state.store.lock().unwrap();
        let applied = store
            .ingest_stage_events_with_transition_and_artifacts(
                &started.run_id,
                &att_id,
                0,
                128,
                &[completed_ev],
                Some(factory_store::EventLifecycleTransition {
                    attempt_status: StageAttemptStatus::Succeeded,
                    verdict: Some(StageVerdict::Pass),
                    outcome_transition: Some("pass".into()),
                    ended_at_ms: Some(1000),
                    run_status: RunStatus::Running,
                    intervention_reason: None,
                    updated_at_ms: 1000,
                }),
                &[],
            )
            .unwrap();
        assert_eq!(applied, 128);

        let att = store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == att_id)
            .unwrap();
        assert_eq!(
            att.status,
            StageAttemptStatus::PausedForTakeover,
            "stale watcher projection MUST NOT overwrite live PausedForTakeover"
        );
        assert_eq!(
            att.verdict,
            Some(StageVerdict::Pass),
            "deferred StageCompleted verdict MUST be preserved for post-handback"
        );
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::PausedForTakeover);

        // 3. Direct reducer regression (PR 2 P1 #1 / P2): starting from `PausedForTakeover`,
        //    projecting `StageCompleted` MUST keep `PausedForTakeover` while preserving
        //    `verdict`, `outcome_transition`, and `ended_at_ms`; subsequent `HumanTakeoverReleased`
        //    MUST restore the verdict-derived status across all verdict classes!
        let mut paused_att = att.clone();
        paused_att.verdict = None;
        paused_att.outcome_transition = None;
        paused_att.ended_at_ms = None;
        for (v, tr_key, expected_post_handback) in [
            (StageVerdict::Pass, "pass", StageAttemptStatus::Succeeded),
            (
                StageVerdict::BacktrackImplement,
                "backtrack_implement",
                StageAttemptStatus::Failed,
            ),
            (
                StageVerdict::NeedsHuman,
                "needs_human",
                StageAttemptStatus::WaitingForHuman,
            ),
        ] {
            let sc = factory_domain::HarnessEvent::StageCompleted {
                verdict: v,
                transition: Some(tr_key.into()),
                summary: format!("completed {tr_key}"),
                ts_ms: 1500,
            };
            let deferred = factory_daemon::watcher::project_lifecycle(
                &paused_att,
                &[sc],
                &std::collections::BTreeSet::new(),
                0,
            )
            .expect("StageCompleted while paused must record deferred completion");
            assert_eq!(
                deferred.attempt_status,
                StageAttemptStatus::PausedForTakeover
            );
            assert_eq!(deferred.verdict, Some(v));
            assert_eq!(deferred.outcome_transition.as_deref(), Some(tr_key));
            assert_eq!(deferred.ended_at_ms, Some(1500));

            let mut after_sc = paused_att.clone();
            after_sc.verdict = deferred.verdict;
            after_sc.outcome_transition = deferred.outcome_transition;
            after_sc.ended_at_ms = deferred.ended_at_ms;
            let released = factory_domain::HarnessEvent::HumanTakeoverReleased {
                note: None,
                ts_ms: 2000,
            };
            let projected = factory_daemon::watcher::project_lifecycle(
                &after_sc,
                &[released],
                &std::collections::BTreeSet::new(),
                0,
            )
            .expect("handback must project transition");
            assert_eq!(projected.attempt_status, expected_post_handback);
            assert_eq!(projected.verdict, Some(v));
        }
    }

    // 4. Legacy timestamp-less inbox records sort BEFORE newer session/telemetry records so
    //    they NEVER displace newer activity at `MAX_ENTRIES`!
    let legacy_line =
        r#"{"seq":1,"cmd_id":"legacy","type":"steer","message":"ancient legacy steer"}"#;
    std::fs::write(&inbox_path, format!("{legacy_line}\n{inbox_raw}")).unwrap();
    let sess_dir = work_root.join("stages").join(&att_id).join("session");
    std::fs::create_dir_all(&sess_dir).unwrap();
    let mut jsonl = String::new();
    let base_ts = chrono::Utc::now().timestamp_millis() + 10_000;
    for i in 0..1505 {
        jsonl.push_str(&format!(
            "{}\n",
            serde_json::json!({
                "type": "message",
                "id": format!("m{i}"),
                "timestamp": base_ts + i as i64,
                "message": {"role": "assistant", "content": [{"type": "text", "text": format!("msg-{i}")}]}
            })
        ));
    }
    std::fs::write(sess_dir.join("001.jsonl"), jsonl).unwrap();
    let r_sess = app
        .clone()
        .oneshot(
            Request::get(format!("/api/stages/{att_id}/session"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_sess.status(), StatusCode::OK);
    let sess: StageSessionTranscriptResponse = json_body(r_sess).await;
    assert!(sess.truncated);
    assert_eq!(sess.entries.len(), 1500);
    assert_eq!(
        sess.entries.last().map(|e| e.body.as_str()),
        Some("msg-1504"),
        "newest session message MUST be retained when evicting at MAX_ENTRIES"
    );
    assert!(
        !sess
            .entries
            .iter()
            .any(|e| e.body.contains("ancient legacy steer")),
        "legacy timestamp-less steer MUST NOT displace newer session entries"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
