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
                        slug: "demo".into(),
                        name: "Demo".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "app".into(),
                            local_path: repo_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "web".into(),
                            in_repo_memory_paths: vec![],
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
