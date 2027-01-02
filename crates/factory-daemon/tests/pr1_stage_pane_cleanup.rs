use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir, watcher};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct RecordingMux {
    killed_blocks: Arc<Mutex<Vec<String>>>,
    ansi_output: String,
}

#[async_trait]
impl MultiplexerAdapter for RecordingMux {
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
        Ok(BlockStatus::Running)
    }
    async fn capture(
        &self,
        _handle: &MuxHandle,
        _format: CaptureFormat,
        _trim: bool,
    ) -> MuxResult<String> {
        Ok(self.ansi_output.clone())
    }
    async fn send_input(&self, _handle: &MuxHandle, _text: &str, _submit: bool) -> MuxResult<()> {
        Ok(())
    }
    async fn send_key(&self, _handle: &MuxHandle, _key: &str) -> MuxResult<()> {
        Ok(())
    }
    async fn kill_block(&self, handle: &MuxHandle) -> MuxResult<()> {
        self.killed_blocks
            .lock()
            .unwrap()
            .push(handle.block_id.clone());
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

const TWO_STAGE_V2: &str = r#"id: two-stage-cleanup-v2
version: 2
workflow_family: feature-sdlc
description: Two-stage v2 workflow testing completed-stage Rex cleanup & scrollback archival
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 2
  stacked:
    start_next_after: push_pr
    restack_timing: on_parent_merge
stages:
  - id: discover
    kind: harness
    board_column: discover
    label: Discovery
    persona: staff-explorer
    max_retries: 2
    outputs: [discovery.md]
    transitions:
      pass: discuss
  - id: discuss
    kind: harness
    board_column: plan
    label: Discussion
    persona: staff-architect
    max_retries: 2
    outputs: [decisions.md]
    transitions:
      pass: $completed
"#;

#[tokio::test]
async fn pr1_completed_stage_archives_ansi_scrollback_kills_rex_block_and_respects_takeover() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-pr1-cleanup-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo(&repo_dir);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let killed = Arc::new(Mutex::new(Vec::new()));
    let sample_ansi = "\x1b[32m✓ Discovery complete\x1b[0m\nSTAGE COMPLETE (pass) — HANDING OFF\n";
    let mux = Arc::new(RecordingMux {
        killed_blocks: killed.clone(),
        ansi_output: sample_ansi.into(),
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
                        slug: "demo".into(),
                        name: "Demo".into(),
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
    assert_eq!(r_proj.status(), StatusCode::OK);
    let created: CreateProjectResponse = json_body(r_proj).await;

    // 1. Start Run -> complete `discover` -> advances to `discuss` AND archives terminal.ansi + kills old Rex pane!
    let r_start = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: created.project.id.clone(),
                        title: "Verify completed stage cleanup".into(),
                        description:
                            "Ensure old stage panes are cleaned up with ANSI scrollback archived"
                                .into(),
                        target_repo_ids: vec![created.repositories[0].id.clone()],
                        work_kind: Some(RequirementWorkKind::Feature),
                        workflow_yaml: Some(TWO_STAGE_V2.to_string()),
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
    let started: StartRequirementResponse = json_body(r_start).await;
    let discover_att_id = started.attempt_id.clone();

    let discover_block_id = {
        let store = state.store.lock().unwrap();
        store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == discover_att_id)
            .unwrap()
            .mux_handle
            .unwrap()
            .block_id
    };

    let now_ms = chrono::Utc::now().timestamp_millis();
    let discover_dir = work_root.join("stages").join(&discover_att_id);
    std::fs::write(
        discover_dir.join("events.jsonl"),
        format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: Some("pass".into()),
                summary: "Discovered repo".into(),
                ts_ms: now_ms,
            })
            .unwrap()
        ),
    )
    .unwrap();

    watcher::reconcile_stage_dir(&state, &discover_att_id, false)
        .await
        .unwrap();

    // Verify `terminal.ansi` was archived AND `kill_block` was called for `discover_block_id`!
    let archived = std::fs::read_to_string(discover_dir.join("terminal.ansi"))
        .expect("terminal.ansi must be archived on stage completion cleanup");
    assert_eq!(archived, sample_ansi);
    assert_eq!(killed.lock().unwrap().as_slice(), &[discover_block_id]);
    {
        let store = state.store.lock().unwrap();
        assert!(store.is_attempt_process_exited(&discover_att_id).unwrap());
    }
    // Re-running sweep is strictly idempotent (zero duplicate kills).
    assert_eq!(
        watcher::reconcile_completed_stage_panes(&state)
            .await
            .unwrap(),
        0
    );

    // 2. Verify active Human Takeover in `bridge-cursor.json` blocks cleanup of `discuss` pane!
    let discuss_att_id = {
        let store = state.store.lock().unwrap();
        store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "discuss")
            .expect("discuss stage must have launched")
            .id
    };
    let discuss_dir = work_root.join("stages").join(&discuss_att_id);
    std::fs::write(
        discuss_dir.join("bridge-cursor.json"),
        serde_json::json!({
            "inboxOffset": 0,
            "lastProcessedSeq": 0,
            "initialPromptSent": true,
            "takeoverActive": true,
            "stageCompleted": false,
            "completedVerdict": null,
            "pendingCompletion": null,
            "cumulativeCostUsd": 0.0,
            "budgetExhausted": false,
            "aborted": false,
            "modelIndex": 0,
            "failoverExhausted": false
        })
        .to_string(),
    )
    .unwrap();
    // Simulate `discuss` already completed+consumed in SQLite, but cursor says takeoverActive=true:
    std::fs::write(
        discuss_dir.join("events.jsonl"),
        format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: Some("pass".into()),
                summary: "Done".into(),
                ts_ms: now_ms + 50,
            })
            .unwrap()
        ),
    )
    .unwrap();
    watcher::reconcile_stage_dir(&state, &discuss_att_id, false)
        .await
        .unwrap();

    // Even after completion, takeoverActive=true MUST prevent kill_block on `discuss`!
    assert_eq!(
        killed.lock().unwrap().len(),
        1,
        "completed stage with takeoverActive=true must NOT be killed"
    );
    {
        let store = state.store.lock().unwrap();
        assert!(!store.is_attempt_process_exited(&discuss_att_id).unwrap());
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

type CaptureHook = Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>;

struct ConfigurableMux {
    killed_blocks: Arc<Mutex<Vec<String>>>,
    fail_kill: Arc<Mutex<bool>>,
    status_override: Arc<Mutex<BlockStatus>>,
    on_capture: CaptureHook,
}

#[async_trait]
impl MultiplexerAdapter for ConfigurableMux {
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
        Ok(self.status_override.lock().unwrap().clone())
    }
    async fn capture(
        &self,
        _handle: &MuxHandle,
        _format: CaptureFormat,
        _trim: bool,
    ) -> MuxResult<String> {
        if let Some(cb) = self.on_capture.lock().unwrap().as_ref() {
            cb();
        }
        Ok("\x1b[36mcaptured output\x1b[0m\n".into())
    }
    async fn send_input(&self, _handle: &MuxHandle, _text: &str, _submit: bool) -> MuxResult<()> {
        Ok(())
    }
    async fn send_key(&self, _handle: &MuxHandle, _key: &str) -> MuxResult<()> {
        Ok(())
    }
    async fn kill_block(&self, handle: &MuxHandle) -> MuxResult<()> {
        if *self.fail_kill.lock().unwrap() {
            return Err(factory_mux::MuxError::CommandFailed {
                command: "kill_block".into(),
                exit_code: 1,
                stderr: "transient rex error".into(),
            });
        }
        self.killed_blocks
            .lock()
            .unwrap()
            .push(handle.block_id.clone());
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

#[tokio::test]
async fn pr1_cleanup_negative_paths_mid_capture_takeover_retained_exited_and_controller_pane() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-pr1-neg-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo(&repo_dir);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let killed = Arc::new(Mutex::new(Vec::new()));
    let fail_kill = Arc::new(Mutex::new(false));
    let status_override = Arc::new(Mutex::new(BlockStatus::Running));
    let on_capture: CaptureHook = Arc::new(Mutex::new(None));

    let mux = Arc::new(ConfigurableMux {
        killed_blocks: killed.clone(),
        fail_kill: fail_kill.clone(),
        status_override: status_override.clone(),
        on_capture: on_capture.clone(),
    });

    let work_root = cfg_dir.join("work");
    let db_path = cfg_dir.join("state.db");
    let store = FactoryStore::open(&db_path).unwrap();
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
                        slug: "neg".into(),
                        name: "Neg".into(),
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
                        title: "Mid-capture takeover & retained pane".into(),
                        description: "Exercise negative paths".into(),
                        target_repo_ids: vec![created.repositories[0].id.clone()],
                        work_kind: Some(RequirementWorkKind::Feature),
                        workflow_yaml: Some(TWO_STAGE_V2.to_string()),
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
    let started: StartRequirementResponse = json_body(r_start).await;
    let now_ms = chrono::Utc::now().timestamp_millis();

    // Mark attempt completed+consumed in SQLite so cleanup is eligible.
    {
        let store = state.store.lock().unwrap();
        let mut att = store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started.attempt_id)
            .unwrap();
        att.status = StageAttemptStatus::Succeeded;
        att.verdict = Some(StageVerdict::Pass);
        att.ended_at_ms = Some(now_ms);
        store.upsert_stage_attempt(&att).unwrap();
        store
            .transition_completed_attempt_terminal(
                &started.run_id,
                &started.attempt_id,
                RunStatus::Running,
                RequirementStatus::Active,
                None,
                &[],
                &[],
                now_ms,
            )
            .unwrap();
    }

    // 1. P0 #1: SQLite transitions to `PausedForTakeover` DURING `mux.capture` -> MUST NOT call kill_block!
    let db_for_cb = db_path.clone();
    let run_id_for_cb = started.run_id.clone();
    *on_capture.lock().unwrap() = Some(Box::new(move || {
        let s = FactoryStore::open(&db_for_cb).unwrap();
        s.update_run_status(
            &run_id_for_cb,
            RunStatus::PausedForTakeover,
            None,
            chrono::Utc::now().timestamp_millis(),
        )
        .unwrap();
    }));
    let cleaned_during_takeover = state
        .engine
        .cleanup_completed_stage_pane(&state.store, &started.attempt_id)
        .await
        .unwrap();
    assert!(!cleaned_during_takeover);
    assert!(
        killed.lock().unwrap().is_empty(),
        "mid-capture SQLite takeover MUST abort kill_block"
    );

    // Clear callback and release takeover back to Running.
    *on_capture.lock().unwrap() = None;
    {
        let store = state.store.lock().unwrap();
        store
            .update_run_status(&started.run_id, RunStatus::Running, None, now_ms + 10)
            .unwrap();
    }

    // 1b. P0 #1 (r2): Mid-capture MuxHandle session_id replacement (same block_id, different session_id)
    //     MUST abort kill_block so cleanup never kills a stale handle!
    let db_for_handle_cb = db_path.clone();
    let run_id_for_h = started.run_id.clone();
    let att_id_for_h = started.attempt_id.clone();
    let orig_handle = {
        let store = state.store.lock().unwrap();
        store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started.attempt_id)
            .unwrap()
            .mux_handle
            .unwrap()
    };
    *on_capture.lock().unwrap() = Some(Box::new(move || {
        let s = FactoryStore::open(&db_for_handle_cb).unwrap();
        let mut att = s
            .list_stage_attempts(Some(&run_id_for_h))
            .unwrap()
            .into_iter()
            .find(|a| a.id == att_id_for_h)
            .unwrap();
        if let Some(ref mut h) = att.mux_handle {
            h.session_id = "sess-replaced-different-session".into();
        }
        s.upsert_stage_attempt(&att).unwrap();
    }));
    let cleaned_handle_replaced = state
        .engine
        .cleanup_completed_stage_pane(&state.store, &started.attempt_id)
        .await
        .unwrap();
    assert!(!cleaned_handle_replaced);
    assert!(
        killed.lock().unwrap().is_empty(),
        "mid-capture MuxHandle session_id replacement MUST abort kill_block"
    );
    *on_capture.lock().unwrap() = None;
    {
        let store = state.store.lock().unwrap();
        let mut att = store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started.attempt_id)
            .unwrap();
        att.mux_handle = Some(orig_handle);
        store.upsert_stage_attempt(&att).unwrap();
    }

    // 2. P1 #3: `kill_block` fails while pane is still retained `BlockStatus::Exited` (--keep-open)
    //    -> MUST return Ok(false) and NOT mark `process_exited_at_ms` so future sweeps retry!
    *fail_kill.lock().unwrap() = true;
    *status_override.lock().unwrap() = BlockStatus::Exited { exit_code: Some(0) };
    let cleaned_retained = state
        .engine
        .cleanup_completed_stage_pane(&state.store, &started.attempt_id)
        .await
        .unwrap();
    assert!(!cleaned_retained);
    {
        let store = state.store.lock().unwrap();
        assert!(
            !store
                .is_attempt_process_exited(&started.attempt_id)
                .unwrap(),
            "retained --keep-open Exited pane after failed kill_block must NOT be marked closed"
        );
    }

    // Once kill_block succeeds on next sweep, cleanup finishes cleanly!
    *fail_kill.lock().unwrap() = false;
    let cleaned_ok = state
        .engine
        .cleanup_completed_stage_pane(&state.store, &started.attempt_id)
        .await
        .unwrap();
    assert!(cleaned_ok);
    assert_eq!(killed.lock().unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[derive(Default)]
struct SessionTrackingMux {
    killed_blocks: Arc<Mutex<Vec<String>>>,
    killed_sessions: Arc<Mutex<Vec<String>>>,
    fail_kill_session: Arc<Mutex<bool>>,
}

#[async_trait]
impl MultiplexerAdapter for SessionTrackingMux {
    fn kind(&self) -> MuxKind {
        MuxKind::Rex
    }
    async fn check_available(&self) -> MuxResult<MuxHealth> {
        Ok(MuxHealth {
            kind: MuxKind::Rex,
            available: true,
            version: Some("1.0.2".into()),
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
        Ok(BlockStatus::Exited { exit_code: Some(0) })
    }
    async fn capture(
        &self,
        _handle: &MuxHandle,
        _format: CaptureFormat,
        _trim: bool,
    ) -> MuxResult<String> {
        Ok("captured terminal output\n".into())
    }
    async fn send_input(&self, _handle: &MuxHandle, _text: &str, _submit: bool) -> MuxResult<()> {
        Ok(())
    }
    async fn send_key(&self, _handle: &MuxHandle, _key: &str) -> MuxResult<()> {
        Ok(())
    }
    async fn kill_block(&self, handle: &MuxHandle) -> MuxResult<()> {
        self.killed_blocks
            .lock()
            .unwrap()
            .push(handle.block_id.clone());
        Ok(())
    }
    async fn kill_session(&self, session_id: &str) -> MuxResult<()> {
        if *self.fail_kill_session.lock().unwrap() {
            return Err(factory_mux::MuxError::CommandFailed {
                command: "rex kill".into(),
                exit_code: 1,
                stderr: "transient rex kill error".into(),
            });
        }
        self.killed_sessions
            .lock()
            .unwrap()
            .push(session_id.to_string());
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
    async fn list_clients(&self) -> MuxResult<Vec<MuxClientInfo>> {
        Ok(vec![])
    }
}

#[tokio::test]
async fn finished_run_kills_enclosing_rex_session_with_takeover_shared_session_and_retry_guards() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-rex-session-cleanup-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo");
    let mem_dir = tmp.join("memory");
    let work_dir = tmp.join("work");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&mem_dir).unwrap();
    std::fs::create_dir_all(&work_dir).unwrap();
    init_git_repo(&repo_dir);

    let store = FactoryStore::open_in_memory().unwrap();
    let mux = Arc::new(SessionTrackingMux::default());
    let killed_sessions = mux.killed_sessions.clone();
    let fail_kill_session = mux.fail_kill_session.clone();

    let state = AppState::new(
        store,
        Arc::new(LocalTransport::local()),
        mux,
        Arc::new(PiHarnessAdapter::new()),
        work_dir.clone(),
        false,
    );
    state.ensure_live_defaults().unwrap();
    let app = build_app(state.clone());

    let create_resp = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "slug": "sess-proj",
                        "name": "Session Proj",
                        "memory_root": mem_dir.to_string_lossy(),
                        "repositories": [{
                            "slug": "app",
                            "local_path": repo_dir.to_string_lossy(),
                            "default_branch": "main",
                            "arch_role": "app"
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

    let start_resp = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": created.project.id,
                        "title": "Cleanup session test",
                        "description": "Verify Rex session teardown when Run completes",
                        "target_repo_ids": [created.repositories[0].id],
                        "workflow_id": "default-sdlc-v1"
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

    let session_id = {
        let s = state.store.lock().unwrap();
        let att = s
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started.attempt_id)
            .unwrap();
        att.mux_handle.unwrap().session_id
    };

    // 1. Non-terminal Run (`Running`) -> MUST NOT kill enclosing Rex session even after attempt pane exits!
    {
        let s = state.store.lock().unwrap();
        let mut att = s
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started.attempt_id)
            .unwrap();
        att.status = StageAttemptStatus::Succeeded;
        att.verdict = Some(StageVerdict::Pass);
        att.ended_at_ms = Some(1000);
        s.upsert_stage_attempt(&att).unwrap();
        s.transition_completed_attempt_terminal(
            &started.run_id,
            &att.id,
            RunStatus::Running,
            RequirementStatus::Active,
            None,
            &[],
            &[],
            1001,
        )
        .unwrap();
    }
    assert!(
        state
            .engine
            .cleanup_completed_stage_pane(&state.store, &started.attempt_id)
            .await
            .unwrap()
    );
    assert!(
        killed_sessions.lock().unwrap().is_empty(),
        "non-terminal Running run MUST NOT tear down its Rex session"
    );

    // 2. Mark Run Completed while a sibling non-terminal Run shares the same requirement_id -> MUST block kill_session!
    let sibling_run_id = "run-sibling-active".to_string();
    {
        let s = state.store.lock().unwrap();
        let mut run = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        let sibling = Run {
            ephemeral: false,
            id: sibling_run_id.clone(),
            status: RunStatus::Running,
            ..run.clone()
        };
        run.status = RunStatus::Completed;
        s.upsert_run(&run).unwrap();
        s.upsert_run(&sibling).unwrap();
    }
    assert!(
        !state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started.run_id)
            .await
            .unwrap()
    );
    assert!(
        killed_sessions.lock().unwrap().is_empty(),
        "sibling non-terminal Run sharing requirement_id MUST block Rex session teardown"
    );

    let valid_cursor = |takeover: bool| {
        serde_json::json!({
            "inboxOffset": 0,
            "lastProcessedSeq": 0,
            "initialPromptSent": true,
            "takeoverActive": takeover,
            "stageCompleted": true,
            "completedVerdict": "pass",
            "pendingCompletion": null,
            "cumulativeCostUsd": 0.0,
            "budgetExhausted": false,
            "aborted": false,
            "modelIndex": 0,
            "failoverExhausted": false
        })
        .to_string()
    };

    // Mark sibling terminal too, and attach a cleaned handled attempt on the sibling sharing
    // the exact same `session_id` with `takeoverActive: true` in its cursor -> P0 #2 MUST block!
    let sibling_att_id = "att-sibling-shared-sess".to_string();
    {
        let s = state.store.lock().unwrap();
        let mut sib = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == sibling_run_id)
            .unwrap();
        sib.status = RunStatus::Completed;
        s.upsert_run(&sib).unwrap();
        let orig_att = s
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started.attempt_id)
            .unwrap();
        let sib_att = StageAttempt {
            id: sibling_att_id.clone(),
            run_id: sibling_run_id.clone(),
            status: StageAttemptStatus::Succeeded,
            ..orig_att
        };
        s.upsert_stage_attempt(&sib_att).unwrap();
        s.mark_attempt_pane_cleaned(&sibling_att_id, 1005).unwrap();
    }
    let sib_stage_dir = work_dir.join("stages").join(&sibling_att_id);
    std::fs::create_dir_all(&sib_stage_dir).unwrap();
    std::fs::write(sib_stage_dir.join("bridge-cursor.json"), valid_cursor(true)).unwrap();
    assert!(
        !state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started.run_id)
            .await
            .unwrap()
    );
    assert!(
        killed_sessions.lock().unwrap().is_empty(),
        "P0 #2: sibling Run sharing session_id with takeoverActive=true MUST block teardown!"
    );
    // Flip sibling cursor to valid `takeoverActive: false` -> sibling no longer vetoes!
    std::fs::write(
        sib_stage_dir.join("bridge-cursor.json"),
        valid_cursor(false),
    )
    .unwrap();

    // P0 #1: Aborted handle-less ambiguous spawn (`spawn_started_at_ms` set, `mux_handle: None`)
    // MUST block teardown even when an earlier handled attempt is already cleaned!
    let ambig_att_id = "att-ambig-spawn-no-handle".to_string();
    {
        let s = state.store.lock().unwrap();
        let mut orig_att = s
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started.attempt_id)
            .unwrap();
        orig_att.id = ambig_att_id.clone();
        orig_att.attempt_no = 2;
        orig_att.status = StageAttemptStatus::Queued;
        orig_att.mux_handle = None;
        orig_att.ended_at_ms = None;
        s.upsert_stage_attempt(&orig_att).unwrap();
        // Temporarily mark run Running to enter spawn_started_at_ms via canonical store API, then abort.
        let mut run = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        run.status = RunStatus::Running;
        s.upsert_run(&run).unwrap();
        let admitted = s
            .try_admit_harness_attempt_atomic(
                &started.run_id,
                &ambig_att_id,
                "local",
                None,
                None,
                None,
                None,
                false,
                &[],
                1009,
            )
            .unwrap();
        assert_eq!(admitted, factory_store::HarnessAdmissionOutcome::Admitted);
        let spawn_marked = s
            .mark_harness_spawn_started_atomic(&started.run_id, &ambig_att_id, 1010)
            .unwrap();
        assert_eq!(spawn_marked, factory_store::SpawnStartOutcome::Marked);
        orig_att.status = StageAttemptStatus::Aborted;
        orig_att.ended_at_ms = Some(1011);
        s.upsert_stage_attempt(&orig_att).unwrap();
        run.status = RunStatus::Completed;
        s.upsert_run(&run).unwrap();
        assert_eq!(
            s.list_started_spawn_attempt_ids(&started.run_id).unwrap(),
            vec![ambig_att_id.clone()]
        );
    }
    assert!(
        !state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started.run_id)
            .await
            .unwrap()
    );
    assert!(
        killed_sessions.lock().unwrap().is_empty(),
        "P0 #1: aborted handle-less ambiguous spawn MUST block session teardown!"
    );
    // Resolve the ambiguous spawn exit so we can verify the remaining guards cleanly.
    state
        .store
        .lock()
        .unwrap()
        .mark_attempt_process_exited_only(&ambig_att_id, 1012)
        .unwrap();

    // P2: Valid bridge-cursor with `takeoverActive: true` blocks teardown; malformed cursor ALSO
    // blocks teardown; identical valid cursor with `takeoverActive: false` allows teardown!
    let stage_dir = work_dir.join("stages").join(&started.attempt_id);
    std::fs::create_dir_all(&stage_dir).unwrap();
    std::fs::write(stage_dir.join("bridge-cursor.json"), valid_cursor(true)).unwrap();
    assert!(
        !state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started.run_id)
            .await
            .unwrap()
    );
    assert!(
        killed_sessions.lock().unwrap().is_empty(),
        "valid bridge-cursor takeoverActive=true MUST block Rex session teardown"
    );
    std::fs::write(stage_dir.join("bridge-cursor.json"), "{\"corrupt\":true}").unwrap();
    assert!(
        !state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started.run_id)
            .await
            .unwrap(),
        "schema-invalid JSON cursor MUST block teardown"
    );
    std::fs::write(stage_dir.join("bridge-cursor.json"), "{\"inboxOffset\": 0").unwrap();
    assert!(
        !state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started.run_id)
            .await
            .unwrap(),
        "syntactically malformed truncated JSON cursor MUST block teardown"
    );
    // Restore valid `takeoverActive: false` cursor -> now eligible!
    std::fs::write(stage_dir.join("bridge-cursor.json"), valid_cursor(false)).unwrap();

    // 3. Transient `kill_session` failure MUST NOT mark run closed -> allows retry!
    *fail_kill_session.lock().unwrap() = true;
    assert!(
        !state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started.run_id)
            .await
            .unwrap()
    );
    assert!(
        !state
            .store
            .lock()
            .unwrap()
            .is_run_mux_session_closed(&started.run_id)
            .unwrap(),
        "transient kill_session error must keep mux_session_closed_at_ms NULL for retry"
    );

    // 4. Once `kill_session` succeeds, session is killed ONCE and subsequent sweeps are no-ops!
    *fail_kill_session.lock().unwrap() = false;
    assert!(
        state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started.run_id)
            .await
            .unwrap()
    );
    assert_eq!(killed_sessions.lock().unwrap().as_slice(), &[session_id]);
    assert!(
        state
            .store
            .lock()
            .unwrap()
            .is_run_mux_session_closed(&started.run_id)
            .unwrap()
    );

    // Second call is an idempotent no-op!
    assert!(
        !state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started.run_id)
            .await
            .unwrap()
    );
    assert_eq!(killed_sessions.lock().unwrap().len(), 1);

    // 5. P1 #2 & P1 #3: Real operator `POST /api/runs/{id}/abort` leaves an unconsumed Aborted
    //    attempt with a retained `Exited` pane (and no `pane_cleaned_at_ms`). Calling
    //    `cleanup_finished_run_mux_sessions` MUST archive `terminal.ansi`, close the block, AND
    //    kill the enclosing Rex session!
    let start2_resp = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": created.project.id,
                        "title": "Aborted run cleanup test",
                        "description": "Verify operator abort archives pane and kills Rex session",
                        "target_repo_ids": [created.repositories[0].id],
                        "workflow_id": "default-sdlc-v1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start2_resp.status(), StatusCode::OK);
    let started2: StartRequirementResponse = serde_json::from_slice(
        &axum::body::to_bytes(start2_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let abort_session_id = {
        let s = state.store.lock().unwrap();
        s.list_stage_attempts(Some(&started2.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started2.attempt_id)
            .unwrap()
            .mux_handle
            .unwrap()
            .session_id
    };
    let abort_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/abort", started2.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"reason":"operator test abort"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(abort_resp.status(), StatusCode::OK);
    // Simulate unexpected-exit marker set WITHOUT `pane_cleaned_at_ms` (retained Exited pane — P1 #2)!
    state
        .store
        .lock()
        .unwrap()
        .mark_attempt_process_exited_only(&started2.attempt_id, 2000)
        .unwrap();

    assert!(
        state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started2.run_id)
            .await
            .unwrap(),
        "aborted run with retained Exited pane MUST archive terminal.ansi, close block, and kill session!"
    );
    let abort_ansi = work_dir
        .join("stages")
        .join(&started2.attempt_id)
        .join("terminal.ansi");
    assert!(
        abort_ansi.is_file(),
        "P1 #2: retained Exited pane scrollback MUST be archived BEFORE killing enclosing session!"
    );
    assert!(
        killed_sessions.lock().unwrap().contains(&abort_session_id),
        "P1 #3: aborted run enclosing Rex session MUST be killed!"
    );

    // 6. P0 #1 Zero-Handle Fast Path + Ambiguous Sibling: a terminal Run with ZERO mux handles
    //    MUST NOT be marked `mux_session_closed_at_ms` while a same-requirement sibling has an
    //    unresolved ambiguous handle-less spawn!
    let zero_handle_run_id = "run-zero-handle-target".to_string();
    let ambig_sib_run_id = "run-ambig-sibling".to_string();
    let ambig_sib_att_id = "att-ambig-sibling-spawn".to_string();
    {
        let s = state.store.lock().unwrap();
        let base_run = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started2.run_id)
            .unwrap();
        let base_att = s
            .list_stage_attempts(Some(&started2.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started2.attempt_id)
            .unwrap();
        let zero_run = Run {
            ephemeral: false,
            id: zero_handle_run_id.clone(),
            status: RunStatus::Cancelled,
            ..base_run.clone()
        };
        let mut ambig_sib = Run {
            ephemeral: false,
            id: ambig_sib_run_id.clone(),
            status: RunStatus::Running,
            ..base_run
        };
        s.upsert_run(&zero_run).unwrap();
        s.upsert_run(&ambig_sib).unwrap();
        let mut sib_att = StageAttempt {
            id: ambig_sib_att_id.clone(),
            run_id: ambig_sib_run_id.clone(),
            attempt_no: 1,
            status: StageAttemptStatus::Queued,
            mux_handle: None,
            ended_at_ms: None,
            ..base_att
        };
        s.upsert_stage_attempt(&sib_att).unwrap();
        let adm = s
            .try_admit_harness_attempt_atomic(
                &ambig_sib_run_id,
                &ambig_sib_att_id,
                "local",
                None,
                None,
                None,
                None,
                false,
                &[],
                2100,
            )
            .unwrap();
        assert_eq!(adm, factory_store::HarnessAdmissionOutcome::Admitted);
        let mk = s
            .mark_harness_spawn_started_atomic(&ambig_sib_run_id, &ambig_sib_att_id, 2101)
            .unwrap();
        assert_eq!(mk, factory_store::SpawnStartOutcome::Marked);
        sib_att.status = StageAttemptStatus::Aborted;
        sib_att.ended_at_ms = Some(2102);
        s.upsert_stage_attempt(&sib_att).unwrap();
        ambig_sib.status = RunStatus::Cancelled;
        s.upsert_run(&ambig_sib).unwrap();
    }
    assert!(
        !state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &zero_handle_run_id)
            .await
            .unwrap()
    );
    assert!(
        !state
            .store
            .lock()
            .unwrap()
            .is_run_mux_session_closed(&zero_handle_run_id)
            .unwrap(),
        "P0 #1: zero-handle terminal Run MUST NOT be marked closed while same-requirement sibling has ambiguous spawn!"
    );

    // 7. P1 Recovered Historical `NeedsIntervention` Attempt: unexpected exit -> retry -> Completed
    //    Run MUST reconcile the consumed historical `NeedsIntervention` attempt and tear down its Rex session!
    let start3_resp = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "project_id": created.project.id,
                        "title": "Recovered NeedsIntervention cleanup test",
                        "description": "Verify historical recovered NeedsIntervention does not block session cleanup",
                        "target_repo_ids": [created.repositories[0].id],
                        "workflow_id": "default-sdlc-v1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start3_resp.status(), StatusCode::OK);
    let started3: StartRequirementResponse = serde_json::from_slice(
        &axum::body::to_bytes(start3_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let rec_session_id = {
        let s = state.store.lock().unwrap();
        let mut att1 = s
            .list_stage_attempts(Some(&started3.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started3.attempt_id)
            .unwrap();
        let sid = att1.mux_handle.as_ref().unwrap().session_id.clone();
        // Simulate unexpected exit -> NeedsIntervention + process_exited_at_ms + consumed by retry!
        att1.status = StageAttemptStatus::NeedsIntervention;
        att1.ended_at_ms = Some(3000);
        s.upsert_stage_attempt(&att1).unwrap();
        s.mark_attempt_process_exited_only(&att1.id, 3001).unwrap();
        s.transition_completed_attempt_terminal(
            &started3.run_id,
            &att1.id,
            RunStatus::Completed,
            RequirementStatus::Completed,
            None,
            &[],
            &[],
            3002,
        )
        .unwrap();
        // Add a second retry attempt that succeeded & already completed pane cleanup.
        let retry_att_id = "att-retry-recovered-ok".to_string();
        let retry_att = StageAttempt {
            id: retry_att_id.clone(),
            attempt_no: 2,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            ended_at_ms: Some(3005),
            ..att1
        };
        s.upsert_stage_attempt(&retry_att).unwrap();
        s.mark_attempt_pane_cleaned(&retry_att_id, 3006).unwrap();
        sid
    };
    assert!(
        state
            .engine
            .cleanup_finished_run_mux_sessions(&state.store, &started3.run_id)
            .await
            .unwrap(),
        "P1: Completed Run with consumed historical NeedsIntervention attempt MUST clean up & kill Rex session!"
    );
    assert!(
        killed_sessions.lock().unwrap().contains(&rec_session_id),
        "P1: recovered Run enclosing Rex session MUST be killed!"
    );
    assert!(
        work_dir
            .join("stages")
            .join(&started3.attempt_id)
            .join("terminal.ansi")
            .is_file(),
        "P1: historical NeedsIntervention attempt scrollback MUST be archived before killing session!"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
