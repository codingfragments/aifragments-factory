use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct CountingMux {
    spawns: AtomicUsize,
}

impl CountingMux {
    fn new() -> Self {
        Self {
            spawns: AtomicUsize::new(0),
        }
    }
    fn spawn_count(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl MultiplexerAdapter for CountingMux {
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
        self.spawns.fetch_add(1, Ordering::SeqCst);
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
        Ok(String::new())
    }
    async fn send_input(&self, _handle: &MuxHandle, _text: &str, _submit: bool) -> MuxResult<()> {
        Ok(())
    }
    async fn send_key(&self, _handle: &MuxHandle, _key: &str) -> MuxResult<()> {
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
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success());
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "test@example.test"]);
    run(&["config", "user.name", "Test"]);
    std::fs::write(dir.join("README.md"), "# Repo\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
}

fn sample_pi_profile(id: &str, declined_personas: Vec<&str>, with_models: bool) -> HarnessProfile {
    HarnessProfile {
        id: id.into(),
        name: id.into(),
        description: String::new(),
        kind: HarnessKind::Pi,
        binary: "pi".into(),
        builtin: false,
        agent_dir_mode: HarnessAgentDirMode::HostSymlink,
        managed_agent_dir: None,
        host_symlinks: vec![],
        extra_extensions: vec![],
        extra_skills: vec![],
        declined_skills: vec![],
        declined_extensions: vec![],
        declined_mcp_servers: vec![],
        declined_personas: declined_personas.into_iter().map(str::to_string).collect(),
        stage_env: BTreeMap::new(),
        env_passthrough: vec![],
        mcp_allowlist: McpAllowlist::default(),
        enabled_models: vec![],
        default_models: if with_models {
            vec![ModelSpec {
                provider: "anthropic".into(),
                id: "claude-sonnet-4-6".into(),
                thinking: ThinkingLevel::Medium,
            }]
        } else {
            vec![]
        },
        persona_models: BTreeMap::new(),
        writable_dirs: vec![],
        catalog_refresh: None,
    }
}

async fn json_body<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "JSON decode error: {e}; body={}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

#[tokio::test]
async fn phase_b_declined_persona_and_missing_models_inject_harness_selection_gate() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-phase-b-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo(&repo_dir);

    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let mux = Arc::new(CountingMux::new());
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        mux.clone(),
        Arc::new(PiHarnessAdapter::new()),
        work_root,
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    // Seed harnesses:
    // - `pi-gw`: declines `staff-explorer`
    // - `pi-alt`: supports all personas
    // - `pi-nomodels`: has zero default_models & zero persona_models
    // - `codex-pty`: non-Pi profile (must never be offered or accepted!)
    {
        let store = state.store.lock().unwrap();
        let gw = sample_pi_profile("pi-gw", vec!["test-verifier"], true);
        let alt = sample_pi_profile("pi-alt", vec![], true);
        let nomodels = sample_pi_profile("pi-nomodels", vec![], false);
        let mut codex = sample_pi_profile("codex-pty", vec![], true);
        codex.kind = HarnessKind::Codex;
        codex.binary = "codex".into();

        store.upsert_harness_profile(&gw).unwrap();
        store.upsert_harness_profile(&alt).unwrap();
        store.upsert_harness_profile(&nomodels).unwrap();
        store.upsert_harness_profile(&codex).unwrap();

        // Add a custom persona with zero legacy models to exercise `NoModelsConfigured`.
        store
            .upsert_persona(&ResolvedPersona {
                id: "modeless-persona".into(),
                name: "Modeless Persona".into(),
                role: "Explorer".into(),
                system_instructions: "Explore.".into(),
                models: vec![],
                max_transient_errors_before_failover: 2,
                stage_budget_cap_usd: None,
                skills: vec![],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
    }

    let app = build_app(state.clone());
    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "beta".into(),
                        name: "Beta".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "repo".into(),
                            local_path: repo_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "app".into(),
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
    let created_proj: CreateProjectResponse = json_body(r_proj).await;
    let project_id = created_proj.project.id;
    let repo_id = created_proj.repositories[0].id.clone();

    // 1. Start Run #1 on `pi-gw` (which declines `staff-explorer`, first stage of BUGFIX_FAST_V2).
    //    MUST NOT crash, MUST spawn 0 Rex panes, and MUST inject a pending `HarnessSelection` gate!
    let r_start1 = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Declined Persona Test 1".into(),
                        description: "Should pause for HarnessSelection gate".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-gw".into()),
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
    assert_eq!(r_start1.status(), StatusCode::OK);
    let s1: StartRequirementResponse = json_body(r_start1).await;
    assert_eq!(mux.spawn_count(), 0, "blocked stage must spawn 0 Rex panes");

    let gate1 = {
        let store = state.store.lock().unwrap();
        let run1 = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == s1.run_id)
            .unwrap();
        assert_eq!(run1.status, RunStatus::WaitingForHuman);
        assert_eq!(run1.harness_id, "pi-gw");

        let att1 = store
            .list_stage_attempts(Some(&s1.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == s1.attempt_id)
            .unwrap();
        assert_eq!(att1.status, StageAttemptStatus::WaitingForHuman);
        assert!(att1.mux_handle.is_none());

        let gates: Vec<GateRecord> = store
            .list_gates(true)
            .unwrap()
            .into_iter()
            .filter(|g| g.run_id == s1.run_id)
            .collect();
        assert_eq!(gates.len(), 1);
        // P2: Flat singleton workflow (`bugfix-fast-v2`, no `change_loop`) MUST NOT emit `schedule_loop`!
        let sched_entries = store.list_task_memory_entries(&s1.run_id, None).unwrap();
        assert!(
            !sched_entries
                .iter()
                .any(|e| e.mem_key == "control/pending_action/schedule_loop"),
            "flat singleton workflow must never emit schedule_loop intent"
        );
        gates[0].clone()
    };
    assert_eq!(gate1.gate_type, GateType::HarnessSelection);
    match &gate1.request {
        GatePayload::HarnessSelection {
            persona_id,
            blocked_harness_id,
            reason,
            compatible_harness_ids,
            allow_apply_to_run,
            ..
        } => {
            assert_eq!(persona_id, "test-verifier");
            assert_eq!(blocked_harness_id, "pi-gw");
            assert_eq!(*reason, HarnessSelectionReason::DeclinedPersona);
            assert!(*allow_apply_to_run);
            assert!(compatible_harness_ids.contains(&"pi-alt".to_string()));
            assert!(compatible_harness_ids.contains(&"pi-plain".to_string()));
            assert!(!compatible_harness_ids.contains(&"pi-gw".to_string()));
            assert!(!compatible_harness_ids.contains(&"codex-pty".to_string()));
        }
        other => panic!("expected HarnessSelection payload, got {other:?}"),
    }

    // 2. Rejecting incompatible choices (declined `pi-gw` and non-Pi `codex-pty`) leaves gate Pending!
    for bad_hid in ["pi-gw", "codex-pty"] {
        let r_bad = app
            .clone()
            .oneshot(
                Request::post(format!("/api/gates/{}/resolve", gate1.id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "response": { "harness_id": bad_hid, "apply_to_run": false }
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r_bad.status(), StatusCode::BAD_REQUEST, "bad_hid={bad_hid}");
    }
    assert_eq!(mux.spawn_count(), 0);

    // 3. Resolve gate #1 with `pi-alt` & `apply_to_run: false` (this stage only):
    //    spawns 1 Rex pane, stamps `attempt.harness_id = Some("pi-alt")`, keeps `run.harness_id = "pi-gw"`!
    let r_ok1 = app
        .clone()
        .oneshot(
            Request::post(format!("/api/gates/{}/resolve", gate1.id))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "response": { "harness_id": "pi-alt", "apply_to_run": false }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ok1.status(), StatusCode::OK);
    assert_eq!(mux.spawn_count(), 1);
    {
        let store = state.store.lock().unwrap();
        // P0 #1: Resolved HarnessSelection gate MUST NOT enter worker delivery or block DAG advancement!
        assert!(
            store.list_undelivered_resolved_gates().unwrap().is_empty(),
            "HarnessSelection gate must never appear in undelivered worker gates"
        );
        assert!(
            store
                .list_outstanding_gate_ids(&s1.run_id)
                .unwrap()
                .is_empty(),
            "HarnessSelection gate must never appear in outstanding worker gates"
        );
        let res_file = state
            .work_root
            .join("stages")
            .join(&s1.attempt_id)
            .join("gates")
            .join(format!("{}.res.json", gate1.id));
        assert!(
            !res_file.exists(),
            "coordinator gate must never write .res.json"
        );

        let run1 = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == s1.run_id)
            .unwrap();
        assert_eq!(
            run1.harness_id, "pi-gw",
            "stage-only selection must NOT mutate run.harness_id"
        );
        let att1 = store
            .list_stage_attempts(Some(&s1.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == s1.attempt_id)
            .unwrap();
        assert_eq!(att1.harness_id.as_deref(), Some("pi-alt"));
        assert_eq!(att1.status, StageAttemptStatus::Running);
    }

    // P1 #6: Replay-safe idempotency — identical retry returns 200 with 0 duplicate spawns;
    // conflicting retry returns 409 Conflict!
    let r_replay_same = app
        .clone()
        .oneshot(
            Request::post(format!("/api/gates/{}/resolve", gate1.id))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "response": { "harness_id": "pi-alt", "apply_to_run": false }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_replay_same.status(), StatusCode::OK);
    assert_eq!(
        mux.spawn_count(),
        1,
        "idempotent replay must not spawn a second Rex pane"
    );

    let r_replay_conflict = app
        .clone()
        .oneshot(
            Request::post(format!("/api/gates/{}/resolve", gate1.id))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "response": { "harness_id": "pi-plain", "apply_to_run": true }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_replay_conflict.status(), StatusCode::CONFLICT);

    // P0 #1 (end-to-end): Completing the resumed attempt advances cleanly to `implement`!
    {
        let store = state.store.lock().unwrap();
        let mut att1 = store
            .list_stage_attempts(Some(&s1.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == s1.attempt_id)
            .unwrap();
        att1.status = StageAttemptStatus::Succeeded;
        att1.verdict = Some(StageVerdict::Pass);
        att1.outcome_transition = Some("pass".into());
        att1.ended_at_ms = Some(1000);
        store.upsert_stage_attempt(&att1).unwrap();
    }
    state
        .engine
        .advance_after_stage_completion(&state.store, &s1.run_id, &s1.attempt_id, None, None, None)
        .await
        .unwrap();
    {
        let store = state.store.lock().unwrap();
        let attempts1 = store.list_stage_attempts(Some(&s1.run_id)).unwrap();
        assert!(
            attempts1.iter().any(|a| a.stage_id == "implement"),
            "workflow must advance to `implement` after resolved HarnessSelection gate!"
        );
    }
    assert_eq!(mux.spawn_count(), 2);

    // 4. Start Run #2 on `pi-gw` and resolve with `apply_to_run: true` -> switches `run.harness_id` to `pi-alt`!
    let r_start2 = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Declined Persona Test 2".into(),
                        description: "Switch rest of run".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-gw".into()),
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
    assert_eq!(r_start2.status(), StatusCode::OK);
    let s2: StartRequirementResponse = json_body(r_start2).await;
    let gate2_id = state
        .store
        .lock()
        .unwrap()
        .list_gates(true)
        .unwrap()
        .into_iter()
        .find(|g| g.run_id == s2.run_id)
        .unwrap()
        .id;
    let r_ok2 = app
        .clone()
        .oneshot(
            Request::post(format!("/api/gates/{gate2_id}/resolve"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "response": { "harness_id": "pi-alt", "apply_to_run": true }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ok2.status(), StatusCode::OK);
    assert_eq!(mux.spawn_count(), 3);
    {
        let store = state.store.lock().unwrap();
        let run2 = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == s2.run_id)
            .unwrap();
        assert_eq!(
            run2.harness_id, "pi-alt",
            "apply_to_run=true MUST update run.harness_id"
        );
    }

    // 5. Missing models (`NoModelsConfigured`) ALSO injects `GateType::HarnessSelection`!
    let mut wf_nomodels =
        factory_engine::parse_and_validate_workflow_v2(factory_engine::BUGFIX_FAST_V2_YAML)
            .unwrap();
    wf_nomodels.stages[0].persona = Some("modeless-persona".into());
    let r_start3 = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Missing Models Test".into(),
                        description: "NoModelsConfigured should inject HarnessSelection".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(serde_yaml::to_string(&wf_nomodels).unwrap()),
                        workflow_id: None,
                        harness_id: Some("pi-nomodels".into()),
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
    assert_eq!(r_start3.status(), StatusCode::OK);
    let s3: StartRequirementResponse = json_body(r_start3).await;
    assert_eq!(
        mux.spawn_count(),
        3,
        "unmapped model must spawn 0 Rex panes"
    );
    let gate3 = state
        .store
        .lock()
        .unwrap()
        .list_gates(true)
        .unwrap()
        .into_iter()
        .find(|g| g.run_id == s3.run_id)
        .unwrap();
    assert!(matches!(
        gate3.request,
        GatePayload::HarnessSelection {
            reason: HarnessSelectionReason::NoModelsConfigured,
            ..
        }
    ));

    // 6. P1 #4: NeedsIntervention runs MUST reject HarnessSelection resolution without clearing quarantine!
    {
        let store = state.store.lock().unwrap();
        store
            .update_run_status(&s3.run_id, RunStatus::NeedsIntervention, None, 3000)
            .unwrap();
    }
    let r_quarantined = app
        .clone()
        .oneshot(
            Request::post(format!("/api/gates/{}/resolve", gate3.id))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "response": { "harness_id": "pi-alt", "apply_to_run": false }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_quarantined.status(), StatusCode::BAD_REQUEST);
    {
        let store = state.store.lock().unwrap();
        let run3 = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == s3.run_id)
            .unwrap();
        assert_eq!(run3.status, RunStatus::NeedsIntervention);
    }

    // 7. P0 #2 & P1 #5: Parked HarnessSelection consumes ZERO node slots (max_concurrent_stages = 1)
    //    AND a stage override unavailable on `local` (`NodeUnsupported`) passes preflight and opens a gate!
    {
        let store = state.store.lock().unwrap();
        for (req_id, rid) in [
            (&s1.requirement_id, &s1.run_id),
            (&s2.requirement_id, &s2.run_id),
            (&s3.requirement_id, &s3.run_id),
        ] {
            store
                .close_run_and_archive_requirement_atomic(req_id, Some(rid.as_str()), 4000)
                .unwrap();
        }
        let mut local_node = store
            .list_nodes()
            .unwrap()
            .into_iter()
            .find(|n| n.id == NodeId::local())
            .unwrap();
        local_node.max_concurrent_stages = Some(1);
        local_node.provided_harnesses = vec!["pi-plain".into()];
        store.upsert_node(&local_node).unwrap();
    }

    let mut wf_node_unsupported =
        factory_engine::parse_and_validate_workflow_v2(factory_engine::BUGFIX_FAST_V2_YAML)
            .unwrap();
    wf_node_unsupported.stages[0].harness = Some("pi-alt".into());
    let r_start4 = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Node Unsupported Stage".into(),
                        description: "Should park with NodeUnsupported and consume 0 slots".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(serde_yaml::to_string(&wf_node_unsupported).unwrap()),
                        workflow_id: None,
                        harness_id: Some("pi-plain".into()),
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
    assert_eq!(r_start4.status(), StatusCode::OK);
    let s4: StartRequirementResponse = json_body(r_start4).await;
    {
        let store = state.store.lock().unwrap();
        let g4 = store
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == s4.run_id)
            .unwrap();
        assert!(matches!(
            g4.request,
            GatePayload::HarnessSelection {
                reason: HarnessSelectionReason::NodeUnsupported,
                ..
            }
        ));
        assert_eq!(
            store
                .count_active_harness_attempts_on_node("local", None)
                .unwrap(),
            0,
            "pre-spawn HarnessSelection wait must occupy 0 node execution slots"
        );
    }

    let spawns_before_r5 = mux.spawn_count();
    let r_start5 = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Independent Compatible Run".into(),
                        description: "Must not be blocked by Run 4's pre-spawn selection gate"
                            .into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-plain".into()),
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
    assert_eq!(r_start5.status(), StatusCode::OK);
    assert_eq!(
        mux.spawn_count(),
        spawns_before_r5 + 1,
        "independent compatible run must spawn immediately despite Run 4 parked at HarnessSelection"
    );

    // 8. P1: Consecutive parked Changes in a ChangeLoop (max_concurrent_changes=1, 3 independent Changes):
    //    Change A parks -> records schedule_loop; reconciliation materializes Change B (clears A's intent),
    //    Change B ALSO parks -> records fresh schedule_loop (MUST NOT be deleted by outer reconciliation!);
    //    next reconciliation materializes Change C!
    let s5_res: StartRequirementResponse = json_body(r_start5).await;
    {
        let store = state.store.lock().unwrap();
        for (req_id, rid) in [
            (&s4.requirement_id, &s4.run_id),
            (&s5_res.requirement_id, &s5_res.run_id),
        ] {
            store
                .close_run_and_archive_requirement_atomic(req_id, Some(rid.as_str()), 5000)
                .unwrap();
        }
        let mut local_node = store
            .list_nodes()
            .unwrap()
            .into_iter()
            .find(|n| n.id == NodeId::local())
            .unwrap();
        local_node.max_concurrent_stages = None;
        local_node.provided_harnesses = vec![];
        store.upsert_node(&local_node).unwrap();

        // Create a `pi-decline-impl` harness that declines `careful-implementer` (the first ChangeLoop stage)
        let decl_impl = sample_pi_profile("pi-decline-impl", vec!["careful-implementer"], true);
        store.upsert_harness_profile(&decl_impl).unwrap();

        let mut dag_wf =
            factory_engine::parse_and_validate_workflow_v2(factory_engine::GSD_WAVES_V2_YAML)
                .unwrap();
        for st in &mut dag_wf.stages {
            if st.kind == StageKind::ChangeLoop {
                st.max_concurrent_changes = Some(1);
            }
        }
        let dag_wf_yaml = serde_yaml::to_string(&dag_wf).unwrap();

        let ws = RequirementWorkspace::new(
            tmp.join("dag-ws").to_string_lossy(),
            vec![RepoWorktree {
                repo_id: repo_id.clone(),
                slug: "repo".into(),
                path: repo_dir.to_string_lossy().into_owned(),
                branch: "main".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap();
        let req_dag = Requirement {
            ephemeral: false,
            id: "req-dag-replenish".into(),
            project_id: project_id.clone(),
            slug: "req-dag-replenish".into(),
            title: "DAG Replenish".into(),
            description: "3 independent changes".into(),
            target_repo_ids: vec![repo_id.clone()],
            workflow_family: "gsd-waves".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: RequirementWorkKind::Story,
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: Some("pi-decline-impl".into()),
            external_metadata_json: None,
            created_at_ms: 5100,
            preferred_workflow_params: Default::default(),
        };
        let run_dag = Run {
            ephemeral: false,
            id: "run-dag-replenish".into(),
            requirement_id: "req-dag-replenish".into(),
            workflow_id: dag_wf.id.clone(),
            workflow_yaml: dag_wf_yaml,
            auto_merge_when_green: false,
            harness_id: "pi-decline-impl".into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Running,
            current_stage: "execute_changes".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 5100,
            updated_at_ms: 5100,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        };
        let plan_yaml = "plan_version: 1\nsummary: 3 independent changes\nchanges:\n  - id: ch-a\n    title: Change A\n    target_repos: [repo]\n    depends_on: []\n    touched_paths: [\"repo:a.txt\"]\n  - id: ch-b\n    title: Change B\n    target_repos: [repo]\n    depends_on: []\n    touched_paths: [\"repo:b.txt\"]\n  - id: ch-c\n    title: Change C\n    target_repos: [repo]\n    depends_on: []\n    touched_paths: [\"repo:c.txt\"]\n";
        let plan_dag = Plan {
            id: "plan-dag-1".into(),
            run_id: "run-dag-replenish".into(),
            version: 1,
            implicit: false,
            status: PlanStatus::Active,
            summary: "3 independent changes".into(),
            plan_yaml: plan_yaml.into(),
            delivery_override_json: None,
            created_at_ms: 5100,
            approved_at_ms: Some(5100),
        };
        store.upsert_requirement(&req_dag).unwrap();
        store.upsert_run(&run_dag).unwrap();
        store.upsert_plan(&plan_dag).unwrap();
        // Seed initial schedule_loop intent to kick off Change A from plan_yaml
        store
            .upsert_task_memory_entry(&TaskMemoryEntry {
                id: "tm-sched-run-dag-replenish".into(),
                run_id: "run-dag-replenish".into(),
                change_id: None,
                scope_kind: TaskMemoryScopeKind::Initiative,
                mem_key: "control/pending_action/schedule_loop".into(),
                revision: 1,
                content_sha256: "b".repeat(64),
                content: r#"{"kind":"schedule_loop"}"#.into(),
                updated_at_ms: 5100,
            })
            .unwrap();
    }

    // Pass 1: materializes Change A -> A parks at HarnessSelection & writes fresh schedule_loop!
    state
        .engine
        .reconcile_pending_v2_control_actions_for_run(&state.store, "run-dag-replenish", 5200)
        .await
        .unwrap();
    // Pass 2: materializes Change B -> B parks at HarnessSelection & writes fresh schedule_loop!
    state
        .engine
        .reconcile_pending_v2_control_actions_for_run(&state.store, "run-dag-replenish", 5300)
        .await
        .unwrap();
    // Pass 3: MUST STILL find B's fresh schedule_loop intent and materialize Change C!
    state
        .engine
        .reconcile_pending_v2_control_actions_for_run(&state.store, "run-dag-replenish", 5400)
        .await
        .unwrap();

    {
        let store = state.store.lock().unwrap();
        let ch_states: Vec<(String, ChangeStatus)> = store
            .list_changes(Some("run-dag-replenish"), None)
            .unwrap()
            .into_iter()
            .map(|c| (c.slug, c.status))
            .collect();
        for slug in ["ch-a", "ch-b", "ch-c"] {
            assert!(
                ch_states
                    .iter()
                    .any(|(s, st)| s == slug && *st == ChangeStatus::WaitingForHuman),
                "expected {slug} materialized and parked at WaitingForHuman; states={ch_states:?}"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
