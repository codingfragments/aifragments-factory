use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, watcher};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxError, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_store::auth::{AuthStore, TokenScope};
use factory_transport::LocalTransport;
use tokio::sync::Notify;
use tower::ServiceExt;

#[derive(Default)]
struct MockMuxState {
    spawned: Vec<(String, SpawnSpec)>,
    sent_inputs: Vec<(MuxHandle, String, bool)>,
    focused: Vec<(Option<String>, MuxHandle)>,
    killed_blocks: Vec<MuxHandle>,
    killed_sessions: Vec<String>,
    block_statuses: BTreeMap<String, BlockStatus>,
    fail_spawn_block: bool,
    write_takeover_on_spawn: bool,
    fail_send_input: bool,
    fail_kill_block: bool,
    fail_kill_session: bool,
    pause_next_status_probe: Option<(Arc<Notify>, Arc<Notify>, BlockStatus)>,
    pause_next_kill_session: Option<(Arc<Notify>, Arc<Notify>)>,
    next_id: usize,
}

struct MockMux {
    inner: StdMutex<MockMuxState>,
}

impl MockMux {
    fn new() -> Self {
        Self {
            inner: StdMutex::new(MockMuxState::default()),
        }
    }

    fn set_block_status(&self, block_id: &str, status: BlockStatus) {
        self.inner
            .lock()
            .unwrap()
            .block_statuses
            .insert(block_id.to_string(), status);
    }

    fn set_kill_failures(&self, fail_block: bool, fail_session: bool) {
        let mut g = self.inner.lock().unwrap();
        g.fail_kill_block = fail_block;
        g.fail_kill_session = fail_session;
    }

    fn set_spawn_and_input_failures(&self, fail_spawn: bool, fail_input: bool) {
        let mut g = self.inner.lock().unwrap();
        g.fail_spawn_block = fail_spawn;
        g.fail_send_input = fail_input;
    }

    fn set_write_takeover_on_spawn(&self, enable: bool) {
        self.inner.lock().unwrap().write_takeover_on_spawn = enable;
    }

    fn pause_next_status_probe(
        &self,
        entered: Arc<Notify>,
        release: Arc<Notify>,
        return_status: BlockStatus,
    ) {
        self.inner.lock().unwrap().pause_next_status_probe =
            Some((entered, release, return_status));
    }

    fn pause_next_kill_session(&self, entered: Arc<Notify>, release: Arc<Notify>) {
        self.inner.lock().unwrap().pause_next_kill_session = Some((entered, release));
    }
}

#[async_trait]
impl MultiplexerAdapter for MockMux {
    fn kind(&self) -> MuxKind {
        MuxKind::Rex
    }

    async fn check_available(&self) -> MuxResult<MuxHealth> {
        Ok(MuxHealth {
            kind: MuxKind::Rex,
            available: true,
            version: Some("mock-1.0".into()),
            message: None,
        })
    }

    async fn ensure_session(&self, label: &str, _cwd: &str) -> MuxResult<String> {
        let mut guard = self.inner.lock().unwrap();
        guard.next_id += 1;
        Ok(format!("sess-{}-{}", label, guard.next_id))
    }

    async fn spawn_block(&self, session_id: &str, spec: SpawnSpec) -> MuxResult<MuxHandle> {
        let mut guard = self.inner.lock().unwrap();
        if guard.write_takeover_on_spawn
            && let Some(stage_dir) = spec.env.get("FACTORY_STAGE_DIR")
        {
            let cursor_path = std::path::Path::new(stage_dir).join("bridge-cursor.json");
            std::fs::write(cursor_path, valid_bridge_cursor_json(true)).unwrap();
        }
        if guard.fail_spawn_block {
            return Err(MuxError::InvalidJson {
                command: "rex window new --json".into(),
                message: "simulated post-window-create JSON decode error".into(),
            });
        }
        guard.next_id += 1;
        let id = guard.next_id;
        let block_id = format!("blk-{id}");
        guard
            .block_statuses
            .insert(block_id.clone(), BlockStatus::Running);
        guard.spawned.push((session_id.to_string(), spec.clone()));
        Ok(MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: session_id.to_string(),
            session_label: spec.session_label,
            window_id: format!("win-{id}"),
            block_id,
        })
    }

    async fn block_status(&self, handle: &MuxHandle) -> MuxResult<BlockStatus> {
        let paused = self.inner.lock().unwrap().pause_next_status_probe.take();
        if let Some((entered, release, return_status)) = paused {
            entered.notify_one();
            release.notified().await;
            return Ok(return_status);
        }
        let guard = self.inner.lock().unwrap();
        Ok(guard
            .block_statuses
            .get(&handle.block_id)
            .cloned()
            .unwrap_or(BlockStatus::Missing))
    }

    async fn capture(
        &self,
        _handle: &MuxHandle,
        _format: CaptureFormat,
        _trim: bool,
    ) -> MuxResult<String> {
        Ok(String::new())
    }

    async fn send_input(&self, handle: &MuxHandle, text: &str, submit: bool) -> MuxResult<()> {
        let mut guard = self.inner.lock().unwrap();
        if guard.fail_send_input {
            return Err(MuxError::CommandFailed {
                command: "rex send".into(),
                exit_code: 1,
                stderr: "simulated PTY send_input failure".into(),
            });
        }
        guard
            .sent_inputs
            .push((handle.clone(), text.to_string(), submit));
        Ok(())
    }

    async fn send_key(&self, _handle: &MuxHandle, _key: &str) -> MuxResult<()> {
        Ok(())
    }

    async fn kill_block(&self, handle: &MuxHandle) -> MuxResult<()> {
        let mut guard = self.inner.lock().unwrap();
        if guard.fail_kill_block {
            return Err(MuxError::CommandFailed {
                command: "rex kill-block".into(),
                exit_code: 1,
                stderr: "simulated mux kill_block error".into(),
            });
        }
        guard.killed_blocks.push(handle.clone());
        // Mirror real Rex `block close`: once closed, the block itself probes as `Missing`
        // even though the enclosing Rex session still exists until `kill_session` succeeds!
        guard
            .block_statuses
            .insert(handle.block_id.clone(), BlockStatus::Missing);
        Ok(())
    }

    async fn kill_session(&self, session_id: &str) -> MuxResult<()> {
        let paused = self.inner.lock().unwrap().pause_next_kill_session.take();
        if let Some((entered, release)) = paused {
            entered.notify_one();
            release.notified().await;
        }
        let mut guard = self.inner.lock().unwrap();
        if guard.fail_kill_session {
            return Err(MuxError::CommandFailed {
                command: "rex kill-session".into(),
                exit_code: 1,
                stderr: "simulated mux kill_session error".into(),
            });
        }
        guard.killed_sessions.push(session_id.to_string());
        Ok(())
    }

    async fn focus_client(
        &self,
        client_id: Option<&str>,
        handle: &MuxHandle,
    ) -> MuxResult<FocusOutcome> {
        self.inner
            .lock()
            .unwrap()
            .focused
            .push((client_id.map(ToOwned::to_owned), handle.clone()));
        Ok(FocusOutcome::Focused {
            client_id: client_id.unwrap_or("rex-client-1").to_string(),
        })
    }
}

fn setup_test_app_with_mux(
    tmp: &std::path::Path,
    mux: Arc<MockMux>,
    demo_mode: bool,
) -> Arc<AppState> {
    let db_path = tmp.join("state.db");
    let work_root = tmp.join("work");
    std::fs::create_dir_all(&work_root).unwrap();

    let store = FactoryStore::open(&db_path).unwrap();
    store
        .upsert_node(&Node {
            id: NodeId::local(),
            label: "Local Machine".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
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
                checked_at_ms: 0,
            },
        })
        .unwrap();
    store
        .upsert_persona(&ResolvedPersona {
            id: "staff-explorer".into(),
            name: "Staff Explorer".into(),
            role: "explorer".into(),
            system_instructions: "Explore repositories carefully.".into(),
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
    let transport = Arc::new(LocalTransport::new(NodeId::local()));
    let harness = Arc::new(PiHarnessAdapter::new());
    AppState::new_with_pr_plugin(store, transport, mux, harness, work_root, demo_mode, None)
}

fn setup_test_app(
    name: &str,
    demo_mode: bool,
) -> (Arc<AppState>, Arc<MockMux>, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-harness-test-{name}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let mux = Arc::new(MockMux::new());
    let state = setup_test_app_with_mux(&tmp, mux.clone(), demo_mode);
    (state, mux, tmp)
}

async fn json_body<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "failed to decode JSON: {e}; body={}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

fn valid_bridge_cursor_json(takeover_active: bool) -> String {
    serde_json::json!({
        "inboxOffset": 0,
        "lastProcessedSeq": 0,
        "initialPromptSent": false,
        "takeoverActive": takeover_active,
        "stageCompleted": false,
        "completedVerdict": null,
        "pendingCompletion": null,
        "cumulativeCostUsd": 0.0,
        "budgetExhausted": false,
        "aborted": false,
        "modelIndex": 0,
        "failoverExhausted": false
    })
    .to_string()
}

fn collect_files_recursive(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_files_recursive(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[tokio::test]
async fn pi_harness_test_full_lifecycle_and_board_isolation() {
    let (state, mux, tmp) = setup_test_app("pi-lifecycle", false);
    let app = build_app(state.clone());

    let start_req = StartHarnessTestRequest {
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: "local".into(),
        persona_id: "staff-explorer".into(),
        cwd: None,
        prompt: None,
        trust_project_pi: None,
    };
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&start_req).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let started: StartHarnessTestResponse = json_body(resp).await;
    assert!(started.ok);
    assert_eq!(started.session.harness_id, DEFAULT_HARNESS_ID);
    assert_eq!(started.session.harness_kind, HarnessKind::Pi);
    assert_eq!(started.session.tier, HarnessTier::Structured);
    assert_eq!(started.session.persona_id, "staff-explorer");
    assert_eq!(started.session.status, HarnessTestStatus::Running);
    assert!(started.session.scratch_workspace);
    assert!(started.session.primary_model.is_some());
    assert!(!started.session.model_chain.is_empty());

    // Idle interactive mode: stage-prompt.md exists and is empty, and Rex pane uses keep_open=true.
    let prompt_file = std::path::Path::new(&started.session.stage_dir).join("stage-prompt.md");
    assert_eq!(std::fs::read_to_string(&prompt_file).unwrap(), "");
    {
        let guard = mux.inner.lock().unwrap();
        assert_eq!(guard.spawned.len(), 1);
        let (_, ref spec) = guard.spawned[0];
        assert!(spec.keep_open);
        assert!(spec.command.iter().any(|a| a == "--no-approve"));
        assert!(spec.env.contains_key("FACTORY_STAGE_DIR"));
        assert_eq!(spec.env.len(), 1);
    }

    // Zero Mission Board pollution (no Requirements or Runs created).
    {
        let store = state.store.lock().unwrap();
        assert!(store.list_requirements().unwrap().is_empty());
        assert!(store.list_runs().unwrap().is_empty());
    }

    // Flip block to Exited and verify GET /api/harness-tests refreshes status + exit_code.
    mux.set_block_status(
        &started.session.mux_handle.block_id,
        BlockStatus::Exited { exit_code: Some(1) },
    );
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/harness-tests")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let listed: ListHarnessTestsResponse = json_body(list_resp).await;
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].status, HarnessTestStatus::Exited);
    assert_eq!(listed.sessions[0].exit_code, Some(1));

    // Focus in Rex still works on Exited (keep_open pane lets user inspect errors).
    let focus_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/harness-tests/{}/focus-rex",
                    started.session.id
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(focus_resp.status(), StatusCode::OK);
    let focus_outcome: FocusOutcome = json_body(focus_resp).await;
    assert!(matches!(focus_outcome, FocusOutcome::Focused { .. }));

    // Stop kills block & session, cleans up scratch dir, and marks Stopped.
    let test_root = state.harness_test_dir(&started.session.id).unwrap();
    assert!(test_root.exists());
    let stop_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stop_resp.status(), StatusCode::OK);
    let stopped: StopHarnessTestResponse = json_body(stop_resp).await;
    assert_eq!(stopped.session.status, HarnessTestStatus::Stopped);
    assert!(!test_root.exists());
    {
        let guard = mux.inner.lock().unwrap();
        assert_eq!(guard.killed_blocks.len(), 1);
        assert_eq!(guard.killed_sessions.len(), 1);
    }

    // Focusing an already-stopped test returns 400.
    let focus_after_stop = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/harness-tests/{}/focus-rex",
                    started.session.id
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(focus_after_stop.status(), StatusCode::BAD_REQUEST);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn pty_fallback_harness_test_preserves_custom_cwd_sends_prompt_and_reports_honest_models() {
    let (state, mux, tmp) = setup_test_app("pty-fallback", false);
    let custom_repo = tmp.join("my-repo");
    std::fs::create_dir_all(&custom_repo).unwrap();
    let sentinel_file = custom_repo.join("README.md");
    std::fs::write(&sentinel_file, "keep me intact").unwrap();

    // Register a non-Pi Codex harness profile.
    {
        let store = state.store.lock().unwrap();
        let codex = HarnessProfile {
            id: "codex-local".into(),
            name: "Codex Local".into(),
            description: "Test Codex profile".into(),
            kind: HarnessKind::Codex,
            binary: "codex".into(),
            builtin: false,
            agent_dir_mode: HarnessAgentDirMode::HostSymlink,
            managed_agent_dir: None,
            host_symlinks: vec![],
            extra_extensions: vec![],
            extra_skills: vec![],
            declined_skills: vec![],
            declined_extensions: vec![],
            declined_mcp_servers: vec![],
            declined_personas: vec![],
            stage_env: BTreeMap::new(),
            env_passthrough: vec![],
            mcp_allowlist: McpAllowlist::default(),
            enabled_models: vec![],
            default_models: vec![],
            persona_models: BTreeMap::new(),
            writable_dirs: vec![],
            catalog_refresh: None,
        };
        store.upsert_harness_profile(&codex).unwrap();
    }

    let app = build_app(state.clone());
    let start_req = StartHarnessTestRequest {
        harness_id: "codex-local".into(),
        node_id: "local".into(),
        persona_id: "staff-explorer".into(),
        cwd: Some(custom_repo.to_string_lossy().into_owned()),
        prompt: Some("Say hello and print your model.".into()),
        trust_project_pi: None,
    };
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&start_req).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let started: StartHarnessTestResponse = json_body(resp).await;
    assert_eq!(started.session.harness_kind, HarnessKind::Codex);
    assert_eq!(started.session.tier, HarnessTier::PtyFallback);
    assert!(!started.session.scratch_workspace);
    assert_eq!(started.session.cwd, custom_repo.to_string_lossy());
    // Honest PTY reporting: GenericPtyHarnessAdapter does not pass model flags.
    assert!(started.session.primary_model.is_none());
    assert!(started.session.model_chain.is_empty());

    {
        let guard = mux.inner.lock().unwrap();
        assert_eq!(guard.spawned.len(), 1);
        assert_eq!(guard.spawned[0].1.command, vec!["codex".to_string()]);
        assert_eq!(guard.sent_inputs.len(), 1);
        assert!(
            guard.sent_inputs[0]
                .1
                .contains("Say hello and print your model.")
        );
        assert!(guard.sent_inputs[0].2);
    }

    // Stop cleans up ephemeral test_root without touching custom_repo!
    let stop_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stop_resp.status(), StatusCode::OK);
    assert!(sentinel_file.exists());
    assert_eq!(
        std::fs::read_to_string(&sentinel_file).unwrap(),
        "keep me intact"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn harness_test_enforces_persisted_project_trust_policy() {
    let (state, mux, tmp) = setup_test_app("trust-policy", false);
    let untrusted_repo = tmp.join("untrusted-repo");
    let trusted_repo = tmp.join("trusted-repo");
    std::fs::create_dir_all(&untrusted_repo).unwrap();
    std::fs::create_dir_all(&trusted_repo).unwrap();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_project(&Project {
                id: "proj-untrusted".into(),
                slug: "untrusted".into(),
                name: "Untrusted".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: tmp.join("mem1").to_string_lossy().into_owned(),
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
        store
            .upsert_repository(&Repository {
                id: "repo-untrusted".into(),
                project_id: "proj-untrusted".into(),
                slug: "untrusted-repo".into(),
                git_url: None,
                rel_path: None,
                local_path: untrusted_repo.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "app".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            })
            .unwrap();

        store
            .upsert_project(&Project {
                id: "proj-trusted".into(),
                slug: "trusted".into(),
                name: "Trusted".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: tmp.join("mem2").to_string_lossy().into_owned(),
                trust_project_pi: true,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: 2,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: Default::default(),
            })
            .unwrap();
        store
            .upsert_repository(&Repository {
                id: "repo-trusted".into(),
                project_id: "proj-trusted".into(),
                slug: "trusted-repo".into(),
                git_url: None,
                rel_path: None,
                local_path: trusted_repo.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "app".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            })
            .unwrap();
    }

    let app = build_app(state.clone());

    // 1. Scratch dir cannot enable --approve -> 400
    let r_scratch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: Some(true),
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_scratch.status(), StatusCode::BAD_REQUEST);

    // 2. Registered repo whose project has trust_project_pi=false MUST reject trust_project_pi=true -> 400
    let r_untrusted = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: Some(untrusted_repo.to_string_lossy().into_owned()),
                        prompt: None,
                        trust_project_pi: Some(true),
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_untrusted.status(), StatusCode::BAD_REQUEST);

    // 3. Registered repo whose project has trust_project_pi=true allows explicit opt-in -> --approve
    let r_trusted = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: Some(trusted_repo.to_string_lossy().into_owned()),
                        prompt: None,
                        trust_project_pi: Some(true),
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_trusted.status(), StatusCode::OK);
    {
        let guard = mux.inner.lock().unwrap();
        assert_eq!(guard.spawned.len(), 1);
        assert!(guard.spawned[0].1.command.iter().any(|a| a == "--approve"));
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn stop_preserves_state_and_files_on_mux_or_fs_failure_and_allows_retry() {
    let (state, mux, tmp) = setup_test_app("stop-failures", false);
    let app = build_app(state.clone());

    let start_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_resp.status(), StatusCode::OK);
    let started: StartHarnessTestResponse = json_body(start_resp).await;
    let test_root = state.harness_test_dir(&started.session.id).unwrap();
    assert!(test_root.exists());

    // 1. Fail kill_block while block is still Running -> 500, files preserved, session still Running!
    mux.set_kill_failures(true, false);
    let fail1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fail1.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(test_root.exists());
    assert_eq!(
        state
            .get_harness_test(&started.session.id)
            .unwrap()
            .unwrap()
            .status,
        HarnessTestStatus::Running
    );

    // 2. Allow kill_block (which leaves block_status == Missing, matching real Rex!),
    //    fail kill_session -> MUST STILL return 500 and preserve files & retryability!
    mux.set_kill_failures(false, true);
    let fail2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fail2.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(test_root.exists());
    assert_ne!(
        state
            .get_harness_test(&started.session.id)
            .unwrap()
            .unwrap()
            .status,
        HarnessTestStatus::Stopped
    );

    // 3. Filesystem cleanup failure (only asserted when the OS enforces 0o500 for current UID)
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        mux.set_kill_failures(false, false);
        let stage_dir = test_root.join("stage");
        std::fs::set_permissions(&stage_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let mode_enforced = std::fs::File::create(stage_dir.join(".perm-probe")).is_err();
        if mode_enforced {
            let fail_fs = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(fail_fs.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_ne!(
                state
                    .get_harness_test(&started.session.id)
                    .unwrap()
                    .unwrap()
                    .status,
                HarnessTestStatus::Stopped
            );
        }
        // Restore permissions so retry succeeds.
        std::fs::set_permissions(&stage_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_file(stage_dir.join(".perm-probe"));
    }

    // 4. Retry stop now succeeds cleanly and marks Stopped!
    mux.set_kill_failures(false, false);
    let ok_stop = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_stop.status(), StatusCode::OK);
    let stopped: StopHarnessTestResponse = json_body(ok_stop).await;
    assert_eq!(stopped.session.status, HarnessTestStatus::Stopped);
    assert!(!test_root.exists());

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn concurrent_get_refresh_never_resurrects_stopped_session() {
    let (state, mux, tmp) = setup_test_app("concurrent-get-stop", false);
    let app = build_app(state.clone());

    let start_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_resp.status(), StatusCode::OK);
    let started: StartHarnessTestResponse = json_body(start_resp).await;

    let probe_entered = Arc::new(Notify::new());
    let probe_release = Arc::new(Notify::new());
    mux.pause_next_status_probe(
        probe_entered.clone(),
        probe_release.clone(),
        BlockStatus::Missing,
    );

    // Start GET in background — it will observe Running and pause inside mux.block_status.
    let get_app = app.clone();
    let get_task = tokio::spawn(async move {
        get_app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/harness-tests")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    });

    probe_entered.notified().await;

    // While GET is suspended, STOP completes and marks the session Stopped.
    let stop_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stop_resp.status(), StatusCode::OK);

    // Release GET's stale probe returning BlockStatus::Missing.
    probe_release.notify_one();
    let get_resp = get_task.await.unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let listed: ListHarnessTestsResponse = json_body(get_resp).await;
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(
        listed.sessions[0].status,
        HarnessTestStatus::Stopped,
        "stale GET probe must NEVER resurrect a Stopped session"
    );
    assert_eq!(
        state
            .get_harness_test(&started.session.id)
            .unwrap()
            .unwrap()
            .status,
        HarnessTestStatus::Stopped
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn bundle_never_persists_interactive_prompt_and_missing_resource_leaks_no_scratch_dir() {
    let (state, _, tmp) = setup_test_app("bundle-isolation", false);
    let cfg_dir = tmp.join("cfg");
    std::fs::create_dir_all(cfg_dir.join("skills").join("demo-skill")).unwrap();
    std::fs::write(
        cfg_dir.join("skills").join("demo-skill").join("SKILL.md"),
        "# Demo Skill\n",
    )
    .unwrap();
    state.configure_local_config_dir(cfg_dir).unwrap();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_persona(&ResolvedPersona {
                id: "skilled-persona".into(),
                name: "Skilled Persona".into(),
                role: "explorer".into(),
                system_instructions: "Use demo-skill.".into(),
                models: vec![ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Low,
                }],
                max_transient_errors_before_failover: 1,
                stage_budget_cap_usd: None,
                skills: vec!["demo-skill".into()],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
        store
            .upsert_persona(&ResolvedPersona {
                id: "broken-persona".into(),
                name: "Broken Persona".into(),
                role: "explorer".into(),
                system_instructions: "Missing skill.".into(),
                models: vec![ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Low,
                }],
                max_transient_errors_before_failover: 1,
                stage_budget_cap_usd: None,
                skills: vec!["nonexistent-skill".into()],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
    }

    let app = build_app(state.clone());

    // 1. Missing skill fails BEFORE creating any `harness-tests/htest-*` directory!
    let bad_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "broken-persona".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    let leaked_dirs: Vec<_> = std::fs::read_dir(state.harness_tests_root())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .collect();
    assert!(
        leaked_dirs.is_empty(),
        "failed pre-spawn must leak zero harness-tests directories, found: {leaked_dirs:?}"
    );

    // 2. Resource-bearing persona publishes bundle WITHOUT the interactive operator prompt!
    let marker = "UNIQUE_INTERACTIVE_PROMPT_MARKER_998877";
    let ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "skilled-persona".into(),
                        cwd: None,
                        prompt: Some(marker.into()),
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let started: StartHarnessTestResponse = json_body(ok_resp).await;

    // Prompt IS in per-test stage-prompt.md
    let stage_prompt = std::fs::read_to_string(
        std::path::Path::new(&started.session.stage_dir).join("stage-prompt.md"),
    )
    .unwrap();
    assert_eq!(stage_prompt, marker);

    // Prompt MUST NOT appear anywhere under shared `<work_root>/bundles/`!
    let mut bundle_files = Vec::new();
    collect_files_recursive(&state.work_root.join("bundles"), &mut bundle_files);
    assert!(!bundle_files.is_empty(), "expected published bundle files");
    for bf in bundle_files {
        let content = std::fs::read_to_string(&bf).unwrap_or_default();
        assert!(
            !content.contains(marker),
            "interactive prompt leaked into immutable bundle file {}",
            bf.display()
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn daemon_restart_recovers_live_harness_test_without_killing_it() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-harness-test-restart-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let shared_mux = Arc::new(MockMux::new());

    // Daemon #1 launches a harness test.
    let started_id = {
        let state1 = setup_test_app_with_mux(&tmp, shared_mux.clone(), false);
        let app1 = build_app(state1);
        let resp = app1
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/harness-tests")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartHarnessTestRequest {
                            harness_id: DEFAULT_HARNESS_ID.into(),
                            node_id: "local".into(),
                            persona_id: "staff-explorer".into(),
                            cwd: None,
                            prompt: None,
                            trust_project_pi: None,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let started: StartHarnessTestResponse = json_body(resp).await;
        started.session.id
    };

    // Daemon #2 starts fresh against the same work_root + external Rex server.
    let state2 = setup_test_app_with_mux(&tmp, shared_mux.clone(), false);
    watcher::run_startup_reconciliation(&state2).await;

    // Startup recovery MUST preserve the live human-controlled Rex session (zero kills!).
    {
        let guard = shared_mux.inner.lock().unwrap();
        assert!(guard.killed_blocks.is_empty());
        assert!(guard.killed_sessions.is_empty());
    }

    let app2 = build_app(state2.clone());
    let list_resp = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/harness-tests")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let listed: ListHarnessTestsResponse = json_body(list_resp).await;
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].id, started_id);
    assert_eq!(listed.sessions[0].status, HarnessTestStatus::Running);

    // Recovered session can be focused AND stopped cleanly on Daemon #2!
    let focus_resp = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{started_id}/focus-rex"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(focus_resp.status(), StatusCode::OK);

    let stop_resp = app2
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{started_id}/stop"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stop_resp.status(), StatusCode::OK);
    let stopped: StopHarnessTestResponse = json_body(stop_resp).await;
    assert_eq!(stopped.session.status, HarnessTestStatus::Stopped);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn harness_test_validation_guards_and_token_auth() {
    // 1. Demo mode rejects live harness test start.
    let (demo_state, _, demo_tmp) = setup_test_app("demo-guard", true);
    let demo_app = build_app(demo_state);
    let req_body = serde_json::to_vec(&StartHarnessTestRequest {
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: "local".into(),
        persona_id: "staff-explorer".into(),
        cwd: None,
        prompt: None,
        trust_project_pi: None,
    })
    .unwrap();
    let resp = demo_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(req_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let _ = std::fs::remove_dir_all(&demo_tmp);

    // 2. Node provided_harnesses check, cwd traversal check, remote node check, and bearer token 403.
    let (state, _, tmp) = setup_test_app("guards", false);
    {
        let store = state.store.lock().unwrap();
        let alt = HarnessProfile {
            id: "pi-alt".into(),
            name: "Pi Alt".into(),
            description: String::new(),
            kind: HarnessKind::Pi,
            binary: "pi".into(),
            builtin: false,
            agent_dir_mode: HarnessAgentDirMode::HostSymlink,
            managed_agent_dir: None,
            host_symlinks: vec!["auth.json".into(), "models.json".into()],
            extra_extensions: vec![],
            extra_skills: vec![],
            declined_skills: vec![],
            declined_extensions: vec![],
            declined_mcp_servers: vec![],
            declined_personas: vec![],
            stage_env: BTreeMap::new(),
            env_passthrough: vec![],
            mcp_allowlist: McpAllowlist::default(),
            enabled_models: vec![],
            default_models: vec![],
            persona_models: BTreeMap::new(),
            writable_dirs: vec![],
            catalog_refresh: None,
        };
        store.upsert_harness_profile(&alt).unwrap();
        // Restrict local node to ONLY pi-plain so pi-alt is rejected.
        store
            .update_node_provided_harnesses("local", &[DEFAULT_HARNESS_ID.to_string()])
            .unwrap();
        // Insert a remote SSH node to verify non-local rejection.
        store
            .upsert_node(&Node {
                id: NodeId("ssh-worker-1".into()),
                label: "Remote Worker".into(),
                transport_kind: TransportKind::Ssh,
                mux_kind: MuxKind::Rex,
                ssh_host: Some("worker-1.example.test".into()),
                work_root: "/srv/factory".into(),
                projects_root: None,
                max_concurrent_stages: None,
                provided_harnesses: vec![],
                health: NodeHealth {
                    status: NodeStatus::Online,
                    message: None,
                    git_available: true,
                    mux_available: true,
                    harness_available: true,
                    checked_at_ms: 0,
                },
            })
            .unwrap();
    }

    let auth_store = AuthStore::open(tmp.join("auth.db")).unwrap();
    let issued = auth_store
        .create_token("ci", &[TokenScope::Read, TokenScope::IntakeWrite], 1)
        .unwrap();
    *state.auth_store.lock().unwrap() = Some(auth_store);

    let app = build_app(state.clone());

    // Node does not provide pi-alt -> 400
    let r1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: "pi-alt".into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::BAD_REQUEST);

    // Remote SSH node -> 400
    let r2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "ssh-worker-1".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::BAD_REQUEST);

    // Relative / traversal / non-existent cwd -> 400
    for bad_cwd in [
        "relative/path",
        "/tmp/../etc",
        "/nonexistent/factory-xyz-dir",
    ] {
        let r_cwd = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/harness-tests")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartHarnessTestRequest {
                            harness_id: DEFAULT_HARNESS_ID.into(),
                            node_id: "local".into(),
                            persona_id: "staff-explorer".into(),
                            cwd: Some(bad_cwd.into()),
                            prompt: None,
                            trust_project_pi: None,
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_cwd.status(), StatusCode::BAD_REQUEST, "cwd={bad_cwd}");
    }

    // Scoped bearer token cannot launch harness tests (403 Forbidden)
    let r_auth = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .header(
                    "authorization",
                    format!("Bearer {}", issued.plaintext_token),
                )
                .body(Body::from(req_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_auth.status(), StatusCode::FORBIDDEN);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn pi_takeover_blocks_destructive_stop_until_explicit_handback() {
    let (state, mux, tmp) = setup_test_app("takeover-stop", false);
    let app = build_app(state.clone());

    let start_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_resp.status(), StatusCode::OK);
    let started: StartHarnessTestResponse = json_body(start_resp).await;
    let stage_dir = std::path::PathBuf::from(&started.session.stage_dir);
    let cursor_path = stage_dir.join("bridge-cursor.json");
    let test_root = state.harness_test_dir(&started.session.id).unwrap();

    // 1. Human types in Rex -> factory-bridge persists full valid cursor with `takeoverActive: true`
    std::fs::write(&cursor_path, valid_bridge_cursor_json(true)).unwrap();

    // GET reflects `takeover_active: true`
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/harness-tests")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let listed: ListHarnessTestsResponse = json_body(list_resp).await;
    assert!(listed.sessions[0].takeover_active);

    // STOP MUST be rejected with 409 Conflict — ZERO mux kills, ZERO fs deletion!
    let stop_blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stop_blocked.status(), StatusCode::CONFLICT);
    assert!(test_root.exists());
    {
        let guard = mux.inner.lock().unwrap();
        assert!(guard.killed_blocks.is_empty());
        assert!(guard.killed_sessions.is_empty());
    }

    // 2. Corrupt JSON AND syntactically valid but schema-incomplete cursor MUST BOTH fail closed with 409!
    for invalid_cursor in ["{corrupt json", r#"{"takeoverActive": false}"#] {
        std::fs::write(&cursor_path, invalid_cursor).unwrap();
        let stop_invalid = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            stop_invalid.status(),
            StatusCode::CONFLICT,
            "invalid cursor `{invalid_cursor}` must fail closed with 409"
        );
        assert!(test_root.exists());
        let guard = mux.inner.lock().unwrap();
        assert!(guard.killed_blocks.is_empty());
        assert!(guard.killed_sessions.is_empty());
    }

    // 3. Explicit handback delivers `ResumeTakeover` to `inbox.jsonl`
    let hb_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/harness-tests/{}/handback",
                    started.session.id
                ))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"note":"done testing"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hb_resp.status(), StatusCode::OK);
    let inbox_raw = std::fs::read_to_string(stage_dir.join("inbox.jsonl")).unwrap();
    assert!(inbox_raw.contains("resume_takeover"));

    // 4. Bridge writes full valid cursor with `takeoverActive: false` -> Stop now succeeds cleanly!
    std::fs::write(&cursor_path, valid_bridge_cursor_json(false)).unwrap();
    let stop_ok = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stop_ok.status(), StatusCode::OK);
    assert!(!test_root.exists());

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn registry_persistence_failure_rolls_back_launch_and_propagates_on_reconciliation() {
    // Part A: Failed persistence on launch rolls back the spawned Rex session.
    let (state, mux, tmp) = setup_test_app("registry-write-fail", false);
    let reg_dir = state.harness_tests_registry_path();
    std::fs::create_dir_all(reg_dir.join("blocker")).unwrap();

    let app = build_app(state.clone());
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);

    {
        let guard = mux.inner.lock().unwrap();
        assert_eq!(guard.spawned.len(), 1);
        assert_eq!(guard.killed_blocks.len(), 1);
        assert_eq!(guard.killed_sessions.len(), 1);
    }
    assert!(state.list_harness_tests().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&tmp);

    // Part B: Failed persistence during GET reconciliation propagates 500 instead of returning stale 200.
    let (state2, mux2, tmp2) = setup_test_app("registry-reconcile-fail", false);
    let app2 = build_app(state2.clone());
    let start_ok = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_ok.status(), StatusCode::OK);
    let started: StartHarnessTestResponse = json_body(start_ok).await;

    // Replace `registry.json` with a non-empty directory so the next persistence write fails.
    let reg_path = state2.harness_tests_registry_path();
    std::fs::remove_file(&reg_path).unwrap();
    std::fs::create_dir_all(reg_path.join("blocker")).unwrap();

    mux2.set_block_status(
        &started.session.mux_handle.block_id,
        BlockStatus::Exited { exit_code: Some(1) },
    );
    let get_err = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/harness-tests")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_err.status(), StatusCode::INTERNAL_SERVER_ERROR);

    // Part C: If Stop removes `test_root` and then fails persisting `Stopped`, a subsequent
    // Handback MUST return 409 Conflict and NEVER recreate the deleted stage directory!
    let test_root2 = state2.harness_test_dir(&started.session.id).unwrap();
    let stop_persist_fail = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", started.session.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        stop_persist_fail.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(!test_root2.exists());

    let hb_after_delete = app2
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/harness-tests/{}/handback",
                    started.session.id
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hb_after_delete.status(), StatusCode::CONFLICT);
    assert!(
        !test_root2.exists(),
        "handback after failed Stop persistence must NEVER recreate deleted stage directory"
    );

    let _ = std::fs::remove_dir_all(&tmp2);
}

#[tokio::test]
async fn spawn_or_registration_rollback_halts_when_takeover_is_active() {
    // 1. Spawn error after window/bridge wrote an active takeover cursor MUST halt rollback!
    let (state, mux, tmp) = setup_test_app("rollback-takeover-spawn", false);
    mux.set_write_takeover_on_spawn(true);
    mux.set_spawn_and_input_failures(true, false);

    let app = build_app(state.clone());
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    {
        let guard = mux.inner.lock().unwrap();
        assert!(
            guard.killed_sessions.is_empty(),
            "active takeover must halt failed-spawn rollback"
        );
    }
    let sessions = state.list_harness_tests().unwrap();
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].takeover_active);
    assert!(std::path::Path::new(&sessions[0].stage_dir).exists());
    let _ = std::fs::remove_dir_all(&tmp);

    // 2. Registry persistence error after spawn when takeover is active MUST ALSO halt rollback!
    let (state2, mux2, tmp2) = setup_test_app("rollback-takeover-reg", false);
    std::fs::create_dir_all(state2.harness_tests_registry_path().join("blocker")).unwrap();
    mux2.set_write_takeover_on_spawn(true);

    let app2 = build_app(state2.clone());
    let resp2 = app2
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::CONFLICT);
    {
        let guard = mux2.inner.lock().unwrap();
        assert!(guard.killed_blocks.is_empty());
        assert!(guard.killed_sessions.is_empty());
    }
    let _ = std::fs::remove_dir_all(&tmp2);
}

#[tokio::test]
async fn failed_spawn_with_failed_kill_session_preserves_recoverable_ownership_and_takeover_guard()
{
    let (state, mux, tmp) = setup_test_app("orphan-spawn", false);
    mux.set_spawn_and_input_failures(true, false);
    mux.set_kill_failures(false, true);

    let app = build_app(state.clone());
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);

    // Ownership record MUST be persisted and visible via GET so operator can retry Stop!
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/harness-tests")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let listed: ListHarnessTestsResponse = json_body(list_resp).await;
    assert_eq!(listed.sessions.len(), 1);
    let orphan = &listed.sessions[0];
    assert!(orphan.mux_handle.block_id.is_empty());
    assert!(
        !orphan.manual_focus_command.contains("kill"),
        "orphan focus hint must never be a destructive kill command: {}",
        orphan.manual_focus_command
    );
    let orphan_root = state.harness_test_dir(&orphan.id).unwrap();
    assert!(orphan_root.exists());

    // Even for an orphan with empty block_id, an active takeover cursor MUST block Stop!
    let orphan_cursor = std::path::Path::new(&orphan.stage_dir).join("bridge-cursor.json");
    std::fs::write(&orphan_cursor, valid_bridge_cursor_json(true)).unwrap();
    mux.set_kill_failures(false, false);
    let blocked_orphan_stop = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", orphan.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blocked_orphan_stop.status(), StatusCode::CONFLICT);
    assert!(orphan_root.exists());
    assert!(mux.inner.lock().unwrap().killed_sessions.is_empty());

    // Handback + clear takeover cursor -> Stop now cleans up the orphaned session and directory!
    let hb_orphan = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/handback", orphan.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hb_orphan.status(), StatusCode::OK);
    std::fs::write(&orphan_cursor, valid_bridge_cursor_json(false)).unwrap();

    let stop_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/harness-tests/{}/stop", orphan.id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stop_resp.status(), StatusCode::OK);
    let stopped: StopHarnessTestResponse = json_body(stop_resp).await;
    assert_eq!(stopped.session.status, HarnessTestStatus::Stopped);
    assert!(!orphan_root.exists());
    assert_eq!(mux.inner.lock().unwrap().killed_sessions.len(), 1);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn concurrent_handback_during_stop_never_recreates_stage_directory() {
    let (state, mux, tmp) = setup_test_app("concurrent-stop-handback", false);
    let app = build_app(state.clone());

    let start_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: DEFAULT_HARNESS_ID.into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: None,
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_resp.status(), StatusCode::OK);
    let started: StartHarnessTestResponse = json_body(start_resp).await;
    let test_root = state.harness_test_dir(&started.session.id).unwrap();

    let kill_entered = Arc::new(Notify::new());
    let kill_release = Arc::new(Notify::new());
    mux.pause_next_kill_session(kill_entered.clone(), kill_release.clone());

    let stop_app = app.clone();
    let stop_id = started.session.id.clone();
    let stop_task = tokio::spawn(async move {
        stop_app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/harness-tests/{stop_id}/stop"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    });

    // Wait until Stop holds the per-test lock and is paused inside kill_session.
    kill_entered.notified().await;

    // Launch Handback concurrently while Stop is in progress; it MUST serialize behind Stop!
    let hb_app = app.clone();
    let hb_id = started.session.id.clone();
    let hb_task = tokio::spawn(async move {
        hb_app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/harness-tests/{hb_id}/handback"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    });

    // Give Handback a brief turn to contend on the per-test lock, then release Stop.
    tokio::task::yield_now().await;
    kill_release.notify_one();

    let stop_resp = stop_task.await.unwrap();
    let hb_resp = hb_task.await.unwrap();
    assert_eq!(stop_resp.status(), StatusCode::OK);
    assert_eq!(
        hb_resp.status(),
        StatusCode::BAD_REQUEST,
        "handback arriving during Stop must see Stopped once Stop releases the lock"
    );
    assert!(
        !test_root.exists(),
        "concurrent handback must NEVER recreate stage/inbox.jsonl after Stop cleans up"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn pty_prompt_delivery_failure_surfaces_nonfatal_warning() {
    let (state, mux, tmp) = setup_test_app("pty-warn", false);
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_harness_profile(&HarnessProfile {
                id: "codex-warn".into(),
                name: "Codex Warn".into(),
                description: String::new(),
                kind: HarnessKind::Codex,
                binary: "codex".into(),
                builtin: false,
                agent_dir_mode: HarnessAgentDirMode::HostSymlink,
                managed_agent_dir: None,
                host_symlinks: vec![],
                extra_extensions: vec![],
                extra_skills: vec![],
                declined_skills: vec![],
                declined_extensions: vec![],
                declined_mcp_servers: vec![],
                declined_personas: vec![],
                stage_env: BTreeMap::new(),
                env_passthrough: vec![],
                mcp_allowlist: McpAllowlist::default(),
                enabled_models: vec![],
                default_models: vec![],
                persona_models: BTreeMap::new(),
                writable_dirs: vec![],
                catalog_refresh: None,
            })
            .unwrap();
    }
    mux.set_spawn_and_input_failures(false, true);

    let app = build_app(state.clone());
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/harness-tests")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartHarnessTestRequest {
                        harness_id: "codex-warn".into(),
                        node_id: "local".into(),
                        persona_id: "staff-explorer".into(),
                        cwd: None,
                        prompt: Some("Hello Codex".into()),
                        trust_project_pi: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let started: StartHarnessTestResponse = json_body(resp).await;
    assert_eq!(started.session.status, HarnessTestStatus::Running);
    assert!(
        started
            .warning
            .as_deref()
            .is_some_and(|w| w.contains("optional initial prompt could not be delivered")),
        "expected nonfatal prompt delivery warning, got {:?}",
        started.warning
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
