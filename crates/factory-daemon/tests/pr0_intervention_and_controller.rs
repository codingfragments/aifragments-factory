use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir, watcher};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_store::auth::{AuthStore, TokenScope};
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct StubMux;

#[async_trait]
impl MultiplexerAdapter for StubMux {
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
        Ok("stub terminal output".into())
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
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success()
        );
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "test@example.test"]);
    run(&["config", "user.name", "Test"]);
    std::fs::write(dir.join("README.md"), "# TodoApp\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
}

async fn json_body<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "JSON decode error: {e}; body={}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

const PLAN_ONLY_V2_YAML: &str = r#"id: plan-autofix-test-v2
version: 2
workflow_family: feature-sdlc
description: Minimal v2 workflow starting at plan -> plan_signoff for PR 0 controller autofix tests
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 3
  stacked:
    start_next_after: push_pr
    restack_timing: on_parent_merge
stages:
  - id: plan
    kind: harness
    board_column: plan
    label: Multi-Change Planning
    persona: staff-architect
    max_retries: 4
    outputs:
      - plan.md
      - plan.yaml
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    kind: human
    board_column: plan
    label: Approve Plan
    max_cycles: 4
    review_artifacts:
      - plan.md
      - plan.yaml
    transitions:
      approve: $completed
      revise: plan
"#;

#[tokio::test]
async fn pr0_plan_schema_prompt_auto_controller_reingest_and_operator_intervene() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-pr0-ctrl-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("todoapp");
    init_git_repo(&repo_dir);

    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(StubMux),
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

    // 1. Register project `todoapp`.
    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "todoapp".into(),
                        name: "Todo App".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "todoapp".into(),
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
    let project_id = created.project.id;
    let repo_id = created.repositories[0].id.clone();

    // 2. Start Run on `PLAN_ONLY_V2_YAML` -> verify stage prompt injects `plan.yaml` schema + `todoapp` slug!
    let r_start = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Build modern todo app".into(),
                        description: "SvelteKit + Catppuccin Macchiato + SQLite + SSE".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: Some(PLAN_ONLY_V2_YAML.to_string()),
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
    if r_start.status() != StatusCode::OK {
        let status = r_start.status();
        let body = String::from_utf8_lossy(
            &axum::body::to_bytes(r_start.into_body(), 64 * 1024)
                .await
                .unwrap(),
        )
        .to_string();
        panic!("expected 200 OK on start, got {status}: {body}");
    }
    let started: StartRequirementResponse = json_body(r_start).await;
    let run_id = started.run_id.clone();
    let plan_attempt_id = started.attempt_id.clone();

    let plan_stage_dir = work_root.join("stages").join(&plan_attempt_id);
    let plan_prompt = std::fs::read_to_string(plan_stage_dir.join("stage-prompt.md")).unwrap();
    assert!(
        plan_prompt.contains("plan_version: 1")
            && plan_prompt.contains("target_repos: [\"todoapp\"]"),
        "plan stage prompt must inject exact plan.yaml schema and valid repo slugs; got:\n{plan_prompt}"
    );

    // 3. Simulate malformed `plan.yaml` (missing `plan_version` & `target_repos` — reproducing live todoapp failure!)
    //    followed by `StageCompleted(verdict="pass")`.
    let bad_plan_yaml = "requirement_id: todoapp\ntitle: Modern Todo\nchanges:\n  - id: ch-1\n    title: Foundation\n";
    let bad_plan_path = plan_stage_dir.join("artifacts/plan.yaml");
    std::fs::create_dir_all(bad_plan_path.parent().unwrap()).unwrap();
    std::fs::write(&bad_plan_path, bad_plan_yaml).unwrap();
    let bad_sha = factory_memory::sha256_hex(bad_plan_yaml.as_bytes());
    let now_ms = chrono::Utc::now().timestamp_millis();
    let ev_lines = format!(
        "{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "plan.yaml".into(),
            rel_path: "artifacts/plan.yaml".into(),
            sha256: bad_sha,
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "Finished planning".into(),
            ts_ms: now_ms + 10,
        })
        .unwrap()
    );
    std::fs::write(plan_stage_dir.join("events.jsonl"), ev_lines).unwrap();

    // Watcher ingests completion -> `parse_and_validate_plan_yaml` fails -> persists `intervention_reason`
    // AND automatically spawns offside `$controller_recover` (`factory-controller`) attempt!
    watcher::reconcile_stage_dir(&state, &plan_attempt_id, false)
        .await
        .unwrap();

    let (stuck_att, controller_att) = {
        let store = state.store.lock().unwrap();
        let atts = store.list_stage_attempts(Some(&run_id)).unwrap();
        let stuck = atts
            .iter()
            .find(|a| a.id == plan_attempt_id)
            .cloned()
            .unwrap();
        let ctrl = atts
            .iter()
            .find(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID)
            .cloned()
            .expect("watcher must automatically spawn offside $controller_recover attempt");
        (stuck, ctrl)
    };
    assert!(
        stuck_att
            .intervention_reason
            .as_deref()
            .unwrap_or("")
            .contains("invalid plan.yaml"),
        "stuck plan attempt must persist exact plan.yaml error; got: {:?}",
        stuck_att.intervention_reason
    );
    assert_eq!(
        controller_att.persona_id.as_deref(),
        Some(FACTORY_CONTROLLER_PERSONA_ID)
    );
    assert_eq!(
        controller_att.parent_attempt_id.as_deref(),
        Some(plan_attempt_id.as_str())
    );

    // Controller prompt must include failure reason, existing broken plan.yaml, and valid target_repos!
    let ctrl_stage_dir = work_root.join("stages").join(&controller_att.id);
    let ctrl_prompt = std::fs::read_to_string(ctrl_stage_dir.join("stage-prompt.md")).unwrap();
    assert!(ctrl_prompt.contains("plan_version"));
    assert!(ctrl_prompt.contains("requirement_id: todoapp"));
    assert!(ctrl_prompt.contains("transition=\"reingest\""));

    // 4. Controller emits a digest-verified `plan.yaml` via `ArtifactEmitted` and calls `StageCompleted(verdict="pass", transition="reingest")`!
    let fixed_plan_yaml = "plan_version: 1\nsummary: Repaired TodoApp multi-change plan\nchanges:\n  - id: change-1-foundation\n    title: Foundation & DB\n    target_repos: [\"todoapp\"]\n    depends_on: []\n    acceptance_criteria: [\"tests pass\"]\n";
    let ctrl_fixed_path = ctrl_stage_dir.join("artifacts/plan.yaml");
    std::fs::create_dir_all(ctrl_fixed_path.parent().unwrap()).unwrap();
    std::fs::write(&ctrl_fixed_path, fixed_plan_yaml).unwrap();
    let fixed_sha = factory_memory::sha256_hex(fixed_plan_yaml.as_bytes());
    let ctrl_ev = format!(
        "{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "plan.yaml".into(),
            rel_path: "artifacts/plan.yaml".into(),
            sha256: fixed_sha,
            ts_ms: now_ms + 95,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("reingest".into()),
            summary: "Repaired plan.yaml with required plan_version, summary, and target_repos"
                .into(),
            ts_ms: now_ms + 100,
        })
        .unwrap()
    );
    std::fs::write(ctrl_stage_dir.join("events.jsonl"), ctrl_ev).unwrap();

    watcher::reconcile_stage_dir(&state, &controller_att.id, false)
        .await
        .unwrap();

    // Verify: workflow seamlessly ingested Draft Plan and advanced to `plan_signoff` gate with NO NeedsIntervention!
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        assert_eq!(run.current_stage, "plan_signoff");
        assert_eq!(run.status, RunStatus::WaitingForHuman);
        assert_eq!(run.intervention_reason, None);
        let plans = store.list_plans(Some(&run_id)).unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].summary, "Repaired TodoApp multi-change plan");
    }

    // 5. Verify bounded auto-controller escalation (`needs_human` diagnosis, zero infinite loops!),
    //    403 Forbidden for scoped bearer tokens, and loopback `POST /api/runs/{id}/intervene` (`retry_stage`)!
    let r_start2 = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Second todo run for diagnosis & retry".into(),
                        description: "Exercise needs_human controller diagnosis + operator retry"
                            .into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: Some(PLAN_ONLY_V2_YAML.to_string()),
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
    assert_eq!(r_start2.status(), StatusCode::OK);
    let started2: StartRequirementResponse = json_body(r_start2).await;
    let run2_id = started2.run_id.clone();
    let plan2_att_id = started2.attempt_id.clone();
    let plan2_dir = work_root.join("stages").join(&plan2_att_id);
    std::fs::create_dir_all(plan2_dir.join("artifacts")).unwrap();
    std::fs::write(plan2_dir.join("artifacts/plan.yaml"), bad_plan_yaml).unwrap();
    std::fs::write(
        plan2_dir.join("events.jsonl"),
        format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: Some("pass".into()),
                summary: "Done".into(),
                ts_ms: now_ms + 200,
            })
            .unwrap()
        ),
    )
    .unwrap();
    watcher::reconcile_stage_dir(&state, &plan2_att_id, false)
        .await
        .unwrap();

    let ctrl2_att_id = {
        let store = state.store.lock().unwrap();
        store
            .list_stage_attempts(Some(&run2_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID)
            .expect("auto controller should spawn once for stuck run2")
            .id
    };
    // Controller concludes human input is required (`needs_human`) with a crisp diagnosis!
    std::fs::write(
        work_root.join("stages").join(&ctrl2_att_id).join("events.jsonl"),
        format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::NeedsHuman,
                transition: None,
                summary: "plan.yaml omits target_repos and the repo layout is ambiguous; please specify target repos and retry.".into(),
                ts_ms: now_ms + 300,
            })
            .unwrap()
        ),
    )
    .unwrap();
    watcher::reconcile_stage_dir(&state, &ctrl2_att_id, false)
        .await
        .unwrap();

    // Run2 must be in NeedsIntervention with controller's clear plain-English diagnosis & ONLY 1 controller attempt!
    {
        let store = state.store.lock().unwrap();
        let r2 = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run2_id)
            .unwrap();
        assert_eq!(r2.status, RunStatus::NeedsIntervention);
        assert!(
            r2.intervention_reason
                .as_deref()
                .unwrap_or("")
                .contains("Controller diagnosis"),
            "expected controller diagnosis on run2, got {:?}",
            r2.intervention_reason
        );
        let ctrl_count = store
            .list_stage_attempts(Some(&run2_id))
            .unwrap()
            .iter()
            .filter(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID)
            .count();
        assert_eq!(ctrl_count, 1, "controller must never auto-loop recursively");
    }

    let r_tok = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{run2_id}/intervene"))
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {}", tok.plaintext_token))
                .body(Body::from(r#"{"action":"retry_stage"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_tok.status(), StatusCode::FORBIDDEN);

    let r_retry = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{run2_id}/intervene"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "action": "retry_stage",
                        "note": "Split CSS theme setup into its own focused change"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_retry.status(), StatusCode::OK);
    let retry_resp: InterveneRunResponse = json_body(r_retry).await;
    assert!(retry_resp.ok);
    let retried_att_id = retry_resp
        .attempt_id
        .expect("retry must return new attempt_id");
    let retried_prompt = std::fs::read_to_string(
        work_root
            .join("stages")
            .join(&retried_att_id)
            .join("stage-prompt.md"),
    )
    .unwrap();
    assert!(
        retried_prompt.contains("Split CSS theme setup into its own focused change"),
        "operator guidance must be included in retried stage prompt"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn pr0_regression_bounds_abort_parity_schema_roundtrip_and_guards() {
    // 1. P1 #12: Canonical prompt examples round-trip cleanly through the actual coordinator parsers!
    let sample_plan = factory_engine::render_canonical_plan_yaml_example(&["todoapp"]);
    let parsed_plan = factory_engine::parse_and_validate_plan_yaml(&sample_plan)
        .expect("canonical plan.yaml prompt example must pass parse_and_validate_plan_yaml");
    assert_eq!(parsed_plan.plan_version, 1);
    assert_eq!(parsed_plan.changes[0].target_repos, vec!["todoapp"]);

    let sample_pr = factory_engine::render_canonical_pr_result_example("repo-123");
    let parsed_pr = factory_engine::parse_pr_result_json(sample_pr.as_bytes()).expect(
        "canonical pr-result.json prompt example must pass production parse_pr_result_json",
    );
    assert_eq!(parsed_pr.len(), 1);
    assert_eq!(parsed_pr[0].repo_id, "repo-123");

    // 2. P2 #1: Reserved stage ID `factory-controller-recover` is rejected in workflow YAML!
    let colliding_yaml =
        PLAN_ONLY_V2_YAML.replace("id: plan\n", "id: factory-controller-recover\n");
    assert!(
        factory_engine::parse_and_validate_workflow_v2(&colliding_yaml).is_err(),
        "reserved controller stage id must be rejected in user workflow YAML"
    );

    let tmp = std::env::temp_dir().join(format!(
        "factoryd-pr0-reg-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("todoapp");
    init_git_repo(&repo_dir);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(StubMux),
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
                        slug: "todoapp".into(),
                        name: "Todo App".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "todoapp".into(),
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
    let project_id = created.project.id;
    let repo_id = created.repositories[0].id.clone();

    // 3. P0 #1: Lineage-bounded automatic controller:
    //    plan #1 fails -> auto controller #1 picks retry_stage -> plan #2 fails with bad plan.yaml
    //    -> MUST NOT spawn a 2nd automatic controller!
    let r_start = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Lineage bound test".into(),
                        description: "Ensure auto controller runs at most once across retries"
                            .into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: Some(PLAN_ONLY_V2_YAML.to_string()),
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
    let run_id = started.run_id.clone();
    let plan1_id = started.attempt_id.clone();
    let bad_plan_yaml = "requirement_id: bad\nchanges:\n  - id: c1\n    title: T\n";
    let now_ms = chrono::Utc::now().timestamp_millis();

    let p1_dir = work_root.join("stages").join(&plan1_id);
    std::fs::create_dir_all(p1_dir.join("artifacts")).unwrap();
    std::fs::write(p1_dir.join("artifacts/plan.yaml"), bad_plan_yaml).unwrap();
    std::fs::write(
        p1_dir.join("events.jsonl"),
        format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: Some("pass".into()),
                summary: "plan #1".into(),
                ts_ms: now_ms,
            })
            .unwrap()
        ),
    )
    .unwrap();
    watcher::reconcile_stage_dir(&state, &plan1_id, false)
        .await
        .unwrap();

    let ctrl1_id = {
        let store = state.store.lock().unwrap();
        store
            .list_stage_attempts(Some(&run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID)
            .expect("first auto controller must spawn")
            .id
    };

    // Controller #1 selects `retry_stage` -> creates plan #2!
    let ctrl1_dir = work_root.join("stages").join(&ctrl1_id);
    std::fs::write(
        ctrl1_dir.join("events.jsonl"),
        format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: Some("retry_stage".into()),
                summary: "Retry with proper schema".into(),
                ts_ms: now_ms + 50,
            })
            .unwrap()
        ),
    )
    .unwrap();
    watcher::reconcile_stage_dir(&state, &ctrl1_id, false)
        .await
        .unwrap();

    let plan2_id = {
        let store = state.store.lock().unwrap();
        store
            .list_stage_attempts(Some(&run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == "plan" && a.attempt_no == 2)
            .expect("controller retry_stage must launch plan #2")
            .id
    };

    // Plan #2 fails with bad plan.yaml again -> MUST stay in NeedsIntervention with ONLY 1 controller!
    let p2_dir = work_root.join("stages").join(&plan2_id);
    std::fs::create_dir_all(p2_dir.join("artifacts")).unwrap();
    std::fs::write(p2_dir.join("artifacts/plan.yaml"), bad_plan_yaml).unwrap();
    std::fs::write(
        p2_dir.join("events.jsonl"),
        format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: Some("pass".into()),
                summary: "plan #2".into(),
                ts_ms: now_ms + 100,
            })
            .unwrap()
        ),
    )
    .unwrap();
    watcher::reconcile_stage_dir(&state, &plan2_id, false)
        .await
        .unwrap();

    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::NeedsIntervention);
        let ctrl_count = store
            .list_stage_attempts(Some(&run_id))
            .unwrap()
            .iter()
            .filter(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID)
            .count();
        assert_eq!(
            ctrl_count, 1,
            "lineage-wide auto controller bound MUST prevent spawning controller #2 after retry_stage fails"
        );
    }

    // 4. P0 #3: ReingestAndAdvance refuses to manufacture a passing verdict when attempt has verdict=None!
    let r_start_crash = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Crash verdict guard".into(),
                        description: "Unexpected exit without verdict cannot be re-ingested".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: Some(PLAN_ONLY_V2_YAML.to_string()),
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
    let crash_started: StartRequirementResponse = json_body(r_start_crash).await;
    {
        let store = state.store.lock().unwrap();
        store
            .mark_attempt_process_exited_atomic(
                &crash_started.run_id,
                &crash_started.attempt_id,
                now_ms + 200,
            )
            .unwrap();
    }
    let r_bad_reingest = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", crash_started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"reingest_and_advance"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        r_bad_reingest.status().is_client_error(),
        "reingest_and_advance must refuse an attempt with verdict=None instead of manufacturing Pass"
    );

    // 5. P0 #7: InterveneAction::Abort performs full abort cleanup parity (archives Requirement,
    //    cancels Run, clears run.intervention_reason, aborts attempts)!
    let r_abort = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", crash_started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"action":"abort","note":"stopping crashed test"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_abort.status(), StatusCode::OK);
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == crash_started.run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::Cancelled);
        assert_eq!(run.intervention_reason, None);
        let req = store
            .get_requirement(&crash_started.requirement_id)
            .unwrap()
            .unwrap();
        assert_eq!(req.status, RequirementStatus::Archived);
    }

    // 6. P0 #1 (r2): Takeover active in `bridge-cursor.json` (`takeoverActive: true`) MUST veto
    //    operator retry teardown EVEN BEFORE SQLite has projected takeover!
    let r_tk = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Takeover cursor veto test".into(),
                        description: "Verify takeoverActive: true vetoes teardown".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: Some(PLAN_ONLY_V2_YAML.to_string()),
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
    let tk_started: StartRequirementResponse = json_body(r_tk).await;
    {
        let store = state.store.lock().unwrap();
        store
            .escalate_run_if_attempt_current_unconsumed(
                &tk_started.run_id,
                &tk_started.attempt_id,
                Some("stuck for takeover veto test"),
                now_ms + 300,
            )
            .unwrap();
    }
    let tk_stage_dir = work_root.join("stages").join(&tk_started.attempt_id);
    std::fs::write(
        tk_stage_dir.join("bridge-cursor.json"),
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
    let r_tk_retry = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", tk_started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"retry_stage"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        r_tk_retry.status().is_client_error(),
        "takeoverActive: true in bridge-cursor.json MUST veto teardown & retry publication"
    );
    {
        let store = state.store.lock().unwrap();
        assert_eq!(
            store
                .list_stage_attempts(Some(&tk_started.run_id))
                .unwrap()
                .len(),
            1,
            "no retry attempt may be published when bridge-cursor.json vetoes teardown"
        );
        assert!(
            !store
                .is_attempt_process_exited(&tk_started.attempt_id)
                .unwrap()
        );
    }

    // 7. P1 #1 & P1 #3 (r2): Unrecognized transition key auto-spawns controller; if controller
    //    crashes & exits, operator `retry_stage` cleanly retires the dead controller & launches attempt #2!
    let r_unr = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Unrecognized transition + crashed controller".into(),
                        description:
                            "Exercise EscalateRecoverableTransition & crashed controller recovery"
                                .into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Story),
                        workflow_yaml: Some(PLAN_ONLY_V2_YAML.to_string()),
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
    let unr_started: StartRequirementResponse = json_body(r_unr).await;
    let unr_dir = work_root.join("stages").join(&unr_started.attempt_id);
    std::fs::write(
        unr_dir.join("events.jsonl"),
        format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: Some("nonexistent_transition_key".into()),
                summary: "wrong key".into(),
                ts_ms: now_ms + 400,
            })
            .unwrap()
        ),
    )
    .unwrap();
    watcher::reconcile_stage_dir(&state, &unr_started.attempt_id, false)
        .await
        .unwrap();

    let dead_ctrl_id = {
        let store = state.store.lock().unwrap();
        store
            .list_stage_attempts(Some(&unr_started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID)
            .expect("unrecognized transition key must auto-spawn factory-controller")
            .id
    };
    // Simulate the controller crashing unexpectedly before completing!
    {
        let store = state.store.lock().unwrap();
        store
            .mark_attempt_process_exited_atomic(&unr_started.run_id, &dead_ctrl_id, now_ms + 450)
            .unwrap();
    }
    // Operator invokes `retry_stage` -> must retire the crashed controller and launch plan #2!
    let r_after_ctrl_crash = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", unr_started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"action":"retry_stage","note":"use transition=pass"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_after_ctrl_crash.status(),
        StatusCode::OK,
        "operator retry_stage must cleanly retire a crashed/exited controller instead of permanently blocking"
    );

    // 8. P0 #1 (r3): Malformed `bridge-cursor.json` (`takeoverActive: false` BUT `pendingCompletion: {}`)
    //    MUST fail closed and veto teardown just like `factory-bridge.ts`!
    std::fs::write(
        tk_stage_dir.join("bridge-cursor.json"),
        serde_json::json!({
            "inboxOffset": 0,
            "lastProcessedSeq": 0,
            "initialPromptSent": true,
            "takeoverActive": false,
            "stageCompleted": false,
            "completedVerdict": null,
            "pendingCompletion": {},
            "cumulativeCostUsd": 0.0,
            "budgetExhausted": false,
            "aborted": false,
            "modelIndex": 0,
            "failoverExhausted": false
        })
        .to_string(),
    )
    .unwrap();
    let r_malformed_cursor = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", tk_started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"retry_stage"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        r_malformed_cursor.status().is_client_error(),
        "malformed pendingCompletion: {{}} in bridge-cursor.json MUST fail closed and veto teardown"
    );

    // 8b. P0 #1 (r4): U+FEFF BOM-only `pendingCompletion.transition` matches JS String.trim() and vetoes teardown!
    std::fs::write(
        tk_stage_dir.join("bridge-cursor.json"),
        serde_json::json!({
            "inboxOffset": 0,
            "lastProcessedSeq": 0,
            "initialPromptSent": true,
            "takeoverActive": false,
            "stageCompleted": false,
            "completedVerdict": null,
            "pendingCompletion": {
                "verdict": "pass",
                "transition": "\u{FEFF}",
                "summary": "bom transition",
                "ts_ms": 1000
            },
            "cumulativeCostUsd": 0.0,
            "budgetExhausted": false,
            "aborted": false,
            "modelIndex": 0,
            "failoverExhausted": false
        })
        .to_string(),
    )
    .unwrap();
    let r_bom_cursor = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", tk_started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"retry_stage"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        r_bom_cursor.status().is_client_error(),
        "U+FEFF BOM-only pendingCompletion.transition MUST fail closed to match JS String.trim()"
    );

    // 9. P1 #4 (r4): Two-Change concurrent intervention — recovering Change B spawns a real mux
    //    handle while sibling Change A & aggregate Run remain in NeedsIntervention, and a second
    //    operator intervention cleanly selects and recovers sibling Change A!
    {
        let store = state.store.lock().unwrap();
        let mut r_mc = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        r_mc.id = "run-two-change".into();
        r_mc.status = RunStatus::NeedsIntervention;
        r_mc.intervention_reason = Some("Change B stuck".into());
        store.upsert_run(&r_mc).unwrap();

        let past_ms = chrono::Utc::now().timestamp_millis() - 10_000;
        let plan_mc = Plan {
            id: "plan-two-change".into(),
            run_id: r_mc.id.clone(),
            version: 1,
            implicit: false,
            status: PlanStatus::Active,
            summary: "Two-change plan".into(),
            plan_yaml: sample_plan.clone(),
            delivery_override_json: None,
            created_at_ms: past_ms - 3_000,
            approved_at_ms: Some(past_ms - 3_000),
        };
        store.upsert_plan(&plan_mc).unwrap();

        for (idx, (cid, slug, started)) in [
            ("ch-a", "change-a", past_ms - 2_000),
            ("ch-b", "change-b", past_ms - 1_000),
        ]
        .into_iter()
        .enumerate()
        {
            store
                .upsert_change(&Change {
                    id: cid.into(),
                    run_id: r_mc.id.clone(),
                    plan_id: plan_mc.id.clone(),
                    slug: slug.into(),
                    title: format!("Change {}", idx + 1),
                    target_repos: vec![repo_id.clone()],
                    depends_on: vec![],
                    acceptance_criteria: vec![],
                    status: ChangeStatus::NeedsIntervention,
                    workspace: r_mc.workspace.clone(),
                    branch_strategy: BranchStrategy::RebaseOnMain,
                    current_stage: Some("plan".into()),
                    review_cycle_count: 0,
                    created_at_ms: started,
                    updated_at_ms: started,
                    merged_at_ms: None,
                })
                .unwrap();
            store
                .upsert_stage_attempt(&StageAttempt {
                    id: format!("att-mc-{cid}"),
                    run_id: r_mc.id.clone(),
                    change_id: Some(cid.into()),
                    stage_id: "plan".into(),
                    stage_kind: StageKind::Harness,
                    board_column: SemanticBoardColumn::Plan,
                    stage_label: Some("Plan".into()),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    transition_reason: Some("initial".into()),
                    node_id: Some(NodeId::local()),
                    harness_id: Some("pi-plain".into()),
                    persona_id: Some("staff-architect".into()),
                    mux_handle: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::NeedsIntervention,
                    verdict: None,
                    outcome_transition: None,
                    intervention_reason: Some(format!("Stuck on {cid}")),
                    started_at_ms: started,
                    ended_at_ms: Some(started + 5),
                })
                .unwrap();
            store
                .mark_attempt_process_exited_only(&format!("att-mc-{cid}"), started + 5)
                .unwrap();
        }
    }
    // First intervention spawns controller for newer Change B -> MUST receive real mux_handle
    // while sibling Change A & aggregate Run STAY NeedsIntervention!
    let r_mc_1 = app
        .clone()
        .oneshot(
            Request::post("/api/runs/run-two-change/intervene")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"spawn_controller"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_mc_1.status(), StatusCode::OK);
    let mc1_resp: InterveneRunResponse = json_body(r_mc_1).await;
    let ctrl_b_id = mc1_resp
        .attempt_id
        .expect("Change B controller must launch");
    {
        let store = state.store.lock().unwrap();
        let ctrl_b = store
            .list_stage_attempts(Some("run-two-change"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == ctrl_b_id)
            .unwrap();
        assert_eq!(ctrl_b.change_id.as_deref(), Some("ch-b"));
        assert!(
            ctrl_b.mux_handle.is_some(),
            "Change B controller MUST actually spawn with a mux handle while sibling Change A keeps Run in NeedsIntervention"
        );
        let run_mc = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-two-change")
            .unwrap();
        assert_eq!(run_mc.status, RunStatus::NeedsIntervention);
        assert_eq!(run_mc.intervention_reason.as_deref(), Some("Stuck on ch-a"));

        // Mark Change B's controller as an unconsumed terminal `Succeeded` completion while sibling
        // Change A still keeps the aggregate Run in NeedsIntervention:
        // 1. `list_unconsumed_completed_dag_attempts` MUST still include `ctrl_b` for advancement!
        // 2. Operator intervention MUST still skip Change B (unconsumed terminal controller) and
        //    cleanly target sibling Change A!
        let mut ctrl_b_done = ctrl_b;
        ctrl_b_done.status = StageAttemptStatus::Succeeded;
        ctrl_b_done.verdict = Some(StageVerdict::Pass);
        ctrl_b_done.outcome_transition = Some("retry_stage".into());
        ctrl_b_done.ended_at_ms = Some(chrono::Utc::now().timestamp_millis());
        store.upsert_stage_attempt(&ctrl_b_done).unwrap();

        let unconsumed = store.list_unconsumed_completed_dag_attempts().unwrap();
        assert!(
            unconsumed
                .iter()
                .any(|(rid, aid)| rid == "run-two-change" && aid == &ctrl_b_id),
            "unconsumed Change-scoped controller completion must remain eligible for advancement while sibling Change A keeps Run in NeedsIntervention"
        );
    }
    // Second intervention MUST skip Change B (unconsumed terminal controller) and cleanly launch recovery for sibling Change A!
    let r_mc_2 = app
        .clone()
        .oneshot(
            Request::post("/api/runs/run-two-change/intervene")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"retry_stage"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_mc_2.status(), StatusCode::OK);
    let mc2_resp: InterveneRunResponse = json_body(r_mc_2).await;
    let retry_a_id = mc2_resp.attempt_id.expect("Change A retry must launch");
    {
        let store = state.store.lock().unwrap();
        let retry_a = store
            .list_stage_attempts(Some("run-two-change"))
            .unwrap()
            .into_iter()
            .find(|a| a.id == retry_a_id)
            .unwrap();
        assert_eq!(retry_a.change_id.as_deref(), Some("ch-a"));
        assert!(retry_a.mux_handle.is_some());
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

const ARCH_AND_PR_V2_YAML: &str = r#"
id: arch-and-pr-v2
version: 2
workflow_family: feature-sdlc
stages:
  - id: test_review
    label: "Test & Arch Review"
    kind: harness
    board_column: verify
    persona: adversarial-reviewer
    max_retries: 2
    outputs: [arch-check.json]
    transitions:
      pass: push_pr
  - id: push_pr
    label: "Push PR"
    kind: harness
    board_column: pr_and_merge
    persona: release-operator
    max_retries: 2
    outputs: [pr-result.json]
    transitions:
      pass: doc
  - id: doc
    label: "Closing Docs"
    kind: harness
    board_column: pr_and_merge
    persona: docs-curator
    max_retries: 1
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

const PUSH_PR_FIRST_V2_YAML: &str = r#"
id: push-pr-first-v2
version: 2
workflow_family: feature-sdlc
stages:
  - id: push_pr
    label: "Push PR"
    kind: harness
    board_column: pr_and_merge
    persona: release-operator
    max_retries: 2
    outputs: [pr-result.json]
    transitions:
      pass: pr_review_wait
  - id: pr_review_wait
    label: "PR Review Wait"
    kind: wait
    board_column: pr_and_merge
    max_cycles: 3
    sensor:
      plugin: pr-sensor
      poll_interval_secs: 90
      config: {}
    transitions:
      merged_externally: $completed
"#;

#[tokio::test]
async fn artifact_schema_prompt_roundtrip_and_typed_auto_controller_vs_tamper_guard() {
    // 1. Canonical rendered examples round-trip through the real production parsers!
    let arch_ex = factory_engine::render_canonical_arch_check_example("todoapp");
    let parsed_arch: ArchCheckReport =
        serde_json::from_str(&arch_ex).expect("canonical arch-check.json must deserialize cleanly");
    assert_eq!(parsed_arch.verdict, ArchCheckVerdict::Pass);
    assert_eq!(parsed_arch.violations.len(), 1);

    let mem_ex = factory_engine::render_canonical_memory_proposals_example("alpha", "todoapp");
    let parsed_mem = factory_engine::parse_memory_proposals(&mem_ex, "run-1", "att-1", 1000)
        .expect("canonical memory-proposals.json must parse cleanly");
    assert_eq!(parsed_mem.len(), 1);
    assert_eq!(
        parsed_mem[0].target_path, "repos/alpha/todoapp/conventions.md",
        "canonical repository memory proposal must use project-qualified repos/<project_slug>/<repo_slug>/... path"
    );
    // Verify canonical memory example actually promotes through real MemoryRepository validation!
    {
        let promo_tmp = std::env::temp_dir().join(format!(
            "factory-mem-promo-check-{}",
            uuid::Uuid::new_v4().simple()
        ));
        init_git_repo(&promo_tmp);
        let mem_repo = factory_memory::MemoryRepository::open(&promo_tmp).unwrap();
        let mut accepted = parsed_mem[0].clone();
        accepted.status = MemoryProposalStatus::Accepted;
        factory_memory::apply_memory_promotion(&mem_repo, &accepted, "alpha/todoapp").expect(
            "canonical memory-proposals.json example MUST pass real apply_memory_promotion",
        );
        let _ = std::fs::remove_dir_all(&promo_tmp);
    }

    let pr_ex = factory_engine::render_canonical_pr_result_example("repo-1");
    let parsed_pr = factory_engine::parse_pr_result_json(pr_ex.as_bytes())
        .expect("canonical pr-result.json must parse cleanly");
    assert_eq!(parsed_pr.len(), 1);

    // 2. Live daemon checks:
    //    - test_review stage-prompt.md injects canonical `arch-check.json` schema (`"verdict"`).
    //    - Valid-digest malformed `arch-check.json` (`{"status":"pass"}`) auto-spawns `factory-controller`!
    //    - SHA-256 tampered `arch-check.json` escalates to NeedsIntervention and NEVER auto-spawns controller!
    //    - Valid-digest malformed `pr-result.json` auto-spawns `factory-controller`, whereas
    //      foreign `repo_id` (`InvalidState`) NEVER auto-spawns controller!
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-arch-guard-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo(&repo_dir);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(StubMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();
    let app = build_app(state.clone());

    let proj: CreateProjectResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&CreateProjectRequest {
                            memory_templates: Vec::new(),
                            slug: "archg".into(),
                            name: "ArchGuard".into(),
                            memory_root: None,
                            trust_project_pi: false,
                            strict_arch_blocking: false,
                            default_harness_id: None,
                            workflow_id: None,
                            pr_plugin_id: None,
                            repositories: vec![CreateRepositoryInput {
                                slug: "todoapp".into(),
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
            .unwrap(),
    )
    .await;

    // 2a. Valid-digest malformed `arch-check.json` -> MUST auto-spawn `factory-controller`!
    let s_ok: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "Arch schema auto-controller".into(),
                            description:
                                "Verify prompt schema + auto-spawn on malformed arch-check.json"
                                    .into(),
                            target_repo_ids: vec![proj.repositories[0].id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: Some(ARCH_AND_PR_V2_YAML.to_string()),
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
            .unwrap(),
    )
    .await;

    let stage_dir_a = work_root.join("stages").join(&s_ok.attempt_id);
    let prompt_a = std::fs::read_to_string(stage_dir_a.join("stage-prompt.md")).unwrap();
    assert!(
        prompt_a.contains("Required `arch-check.json` Schema") && prompt_a.contains("\"verdict\""),
        "test_review stage-prompt.md MUST include canonical arch-check.json schema"
    );

    let bad_arch_bytes = br#"{"status":"pass","violations":[]}"#;
    std::fs::create_dir_all(stage_dir_a.join("artifacts")).unwrap();
    std::fs::write(
        stage_dir_a.join("artifacts/arch-check.json"),
        bad_arch_bytes,
    )
    .unwrap();
    let bad_sha = factory_memory::sha256_hex(bad_arch_bytes);
    let now_ms = chrono::Utc::now().timestamp_millis();
    let evs_a = format!(
        "{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "arch-check.json".into(),
            rel_path: "artifacts/arch-check.json".into(),
            sha256: bad_sha.clone(),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "done".into(),
            ts_ms: now_ms + 1,
        })
        .unwrap()
    );
    std::fs::write(stage_dir_a.join("events.jsonl"), evs_a).unwrap();
    let _ = watcher::reconcile_stage_dir(&state, &s_ok.attempt_id, false).await;

    {
        let store = state.store.lock().unwrap();
        let atts = store.list_stage_attempts(Some(&s_ok.run_id)).unwrap();
        assert!(
            atts.iter()
                .any(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID),
            "valid-digest malformed arch-check.json MUST automatically spawn factory-controller: {atts:?}"
        );
    }

    // 2b. SHA-256 TAMPERED `arch-check.json` -> MUST escalate to NeedsIntervention and NEVER auto-spawn controller!
    let s_tamper: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "Tampered arch-check guard".into(),
                            description: "Verify SHA-256 mismatch never auto-spawns controller"
                                .into(),
                            target_repo_ids: vec![proj.repositories[0].id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: Some(ARCH_AND_PR_V2_YAML.to_string()),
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
            .unwrap(),
    )
    .await;

    let stage_dir_b = work_root.join("stages").join(&s_tamper.attempt_id);
    std::fs::create_dir_all(stage_dir_b.join("artifacts")).unwrap();
    std::fs::write(
        stage_dir_b.join("artifacts/arch-check.json"),
        bad_arch_bytes,
    )
    .unwrap();
    let evs_b = format!(
        "{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "arch-check.json".into(),
            rel_path: "artifacts/arch-check.json".into(),
            sha256: "0".repeat(64),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "done".into(),
            ts_ms: now_ms + 1,
        })
        .unwrap()
    );
    std::fs::write(stage_dir_b.join("events.jsonl"), evs_b).unwrap();
    let _ = watcher::reconcile_stage_dir(&state, &s_tamper.attempt_id, false).await;

    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == s_tamper.run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::NeedsIntervention);
        let atts = store.list_stage_attempts(Some(&s_tamper.run_id)).unwrap();
        assert!(
            !atts
                .iter()
                .any(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID),
            "SHA-256 tampered arch-check.json MUST NOT auto-spawn factory-controller: {atts:?}"
        );
    }

    // 2c. Valid-digest malformed `pr-result.json` -> MUST auto-spawn `factory-controller`!
    let s_pr_bad: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "Malformed pr-result auto-controller".into(),
                            description: "Verify malformed pr-result.json auto-spawns controller"
                                .into(),
                            target_repo_ids: vec![proj.repositories[0].id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: Some(PUSH_PR_FIRST_V2_YAML.to_string()),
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
            .unwrap(),
    )
    .await;
    let stage_dir_c = work_root.join("stages").join(&s_pr_bad.attempt_id);
    let bad_pr_bytes = br#"{"wrong":true}"#;
    std::fs::create_dir_all(stage_dir_c.join("artifacts")).unwrap();
    std::fs::write(stage_dir_c.join("artifacts/pr-result.json"), bad_pr_bytes).unwrap();
    let evs_c = format!(
        "{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "pr-result.json".into(),
            rel_path: "artifacts/pr-result.json".into(),
            sha256: factory_memory::sha256_hex(bad_pr_bytes),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "done".into(),
            ts_ms: now_ms + 1,
        })
        .unwrap()
    );
    std::fs::write(stage_dir_c.join("events.jsonl"), evs_c).unwrap();
    let _ = watcher::reconcile_stage_dir(&state, &s_pr_bad.attempt_id, false).await;
    {
        let store = state.store.lock().unwrap();
        let atts = store.list_stage_attempts(Some(&s_pr_bad.run_id)).unwrap();
        assert!(
            atts.iter()
                .any(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID),
            "malformed pr-result.json MUST auto-spawn factory-controller: {atts:?}"
        );
    }

    // 2d. Foreign `repo_id` inside structurally valid `pr-result.json` -> `InvalidState` security
    //     violation MUST NOT auto-spawn `factory-controller`!
    let s_pr_foreign: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "Foreign repo_id pr-result guard".into(),
                            description: "Verify foreign repo_id never auto-spawns controller"
                                .into(),
                            target_repo_ids: vec![proj.repositories[0].id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: Some(PUSH_PR_FIRST_V2_YAML.to_string()),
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
            .unwrap(),
    )
    .await;
    let stage_dir_d = work_root.join("stages").join(&s_pr_foreign.attempt_id);
    let foreign_pr_bytes = br#"[{"repo_id":"repo-foreign","branch":"b","base_branch":"main","pr_number":1,"head_sha":"0123456789abcdef"}]"#;
    std::fs::create_dir_all(stage_dir_d.join("artifacts")).unwrap();
    std::fs::write(
        stage_dir_d.join("artifacts/pr-result.json"),
        foreign_pr_bytes,
    )
    .unwrap();
    let evs_d = format!(
        "{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "pr-result.json".into(),
            rel_path: "artifacts/pr-result.json".into(),
            sha256: factory_memory::sha256_hex(foreign_pr_bytes),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "done".into(),
            ts_ms: now_ms + 1,
        })
        .unwrap()
    );
    std::fs::write(stage_dir_d.join("events.jsonl"), evs_d).unwrap();
    let _ = watcher::reconcile_stage_dir(&state, &s_pr_foreign.attempt_id, false).await;
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == s_pr_foreign.run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::NeedsIntervention);
        let atts = store
            .list_stage_attempts(Some(&s_pr_foreign.run_id))
            .unwrap();
        assert!(
            !atts
                .iter()
                .any(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID),
            "foreign repo_id security error in pr-result.json MUST NOT auto-spawn factory-controller: {atts:?}"
        );
    }

    // 2e. P0 #1: SHA-256 TAMPERED `pr-result.json` -> MUST NOT auto-spawn `factory-controller`!
    let s_pr_tamper: StartRequirementResponse =
        json_body(
            app.clone()
                .oneshot(
                    Request::post("/api/requirements/start")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::to_vec(&StartRequirementRequest {
                                project_id: proj.project.id.clone(),
                                title: "Tampered pr-result guard".into(),
                                description:
                                    "Verify tampered pr-result.json never auto-spawns controller"
                                        .into(),
                                target_repo_ids: vec![proj.repositories[0].id.clone()],
                                work_kind: Some(RequirementWorkKind::Story),
                                workflow_yaml: Some(PUSH_PR_FIRST_V2_YAML.to_string()),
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
                .unwrap(),
        )
        .await;
    let stage_dir_e = work_root.join("stages").join(&s_pr_tamper.attempt_id);
    std::fs::create_dir_all(stage_dir_e.join("artifacts")).unwrap();
    std::fs::write(stage_dir_e.join("artifacts/pr-result.json"), bad_pr_bytes).unwrap();
    let evs_e = format!(
        "{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "pr-result.json".into(),
            rel_path: "artifacts/pr-result.json".into(),
            sha256: "f".repeat(64),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "done".into(),
            ts_ms: now_ms + 1,
        })
        .unwrap()
    );
    std::fs::write(stage_dir_e.join("events.jsonl"), evs_e).unwrap();
    let _ = watcher::reconcile_stage_dir(&state, &s_pr_tamper.attempt_id, false).await;
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == s_pr_tamper.run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::NeedsIntervention);
        assert!(
            run.intervention_reason
                .as_deref()
                .unwrap_or("")
                .contains("does not match recorded")
                || run
                    .intervention_reason
                    .as_deref()
                    .unwrap_or("")
                    .contains("SHA-256 digest mismatch"),
            "tampered pr-result.json reason must mention digest mismatch: {:?}",
            run.intervention_reason
        );
        let atts = store
            .list_stage_attempts(Some(&s_pr_tamper.run_id))
            .unwrap();
        assert!(
            !atts
                .iter()
                .any(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID),
            "tampered pr-result.json MUST NOT auto-spawn factory-controller"
        );
    }

    // 2f. P0 #2 & P0 #3: Unregistered malformed `arch-check.json` (NO ArtifactEmitted) AND mixed-error
    //     (valid-digest malformed `arch-check.json` + tampered-digest `memory-proposals.json`) MUST NOT auto-spawn!
    let s_unreg: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "Unregistered arch-check guard".into(),
                            description:
                                "Verify unregistered malformed arch-check.json never auto-spawns"
                                    .into(),
                            target_repo_ids: vec![proj.repositories[0].id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: Some(ARCH_AND_PR_V2_YAML.to_string()),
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
            .unwrap(),
    )
    .await;
    let stage_dir_f = work_root.join("stages").join(&s_unreg.attempt_id);
    std::fs::create_dir_all(stage_dir_f.join("artifacts")).unwrap();
    std::fs::write(
        stage_dir_f.join("artifacts/arch-check.json"),
        bad_arch_bytes,
    )
    .unwrap();
    let evs_f = format!(
        "{}\n",
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "done".into(),
            ts_ms: now_ms + 1,
        })
        .unwrap()
    );
    std::fs::write(stage_dir_f.join("events.jsonl"), evs_f).unwrap();
    let _ = watcher::reconcile_stage_dir(&state, &s_unreg.attempt_id, false).await;
    {
        let store = state.store.lock().unwrap();
        let atts = store.list_stage_attempts(Some(&s_unreg.run_id)).unwrap();
        assert!(
            !atts
                .iter()
                .any(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID),
            "unregistered malformed arch-check.json MUST NOT auto-spawn factory-controller"
        );
    }

    let s_mixed: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "Mixed error sibling tamper guard".into(),
                            description: "Verify sibling memory-proposals tamper overrides malformed arch-check".into(),
                            target_repo_ids: vec![proj.repositories[0].id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: Some(ARCH_AND_PR_V2_YAML.to_string()),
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
            .unwrap(),
    )
    .await;
    let stage_dir_g = work_root.join("stages").join(&s_mixed.attempt_id);
    std::fs::create_dir_all(stage_dir_g.join("artifacts")).unwrap();
    std::fs::write(
        stage_dir_g.join("artifacts/arch-check.json"),
        bad_arch_bytes,
    )
    .unwrap();
    std::fs::write(stage_dir_g.join("artifacts/memory-proposals.json"), b"[]").unwrap();
    let evs_g = format!(
        "{}\n{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "arch-check.json".into(),
            rel_path: "artifacts/arch-check.json".into(),
            sha256: bad_sha.clone(),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "memory-proposals.json".into(),
            rel_path: "artifacts/memory-proposals.json".into(),
            sha256: "e".repeat(64),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "done".into(),
            ts_ms: now_ms + 1,
        })
        .unwrap()
    );
    std::fs::write(stage_dir_g.join("events.jsonl"), evs_g).unwrap();
    let _ = watcher::reconcile_stage_dir(&state, &s_mixed.attempt_id, false).await;
    {
        let store = state.store.lock().unwrap();
        let atts = store.list_stage_attempts(Some(&s_mixed.run_id)).unwrap();
        assert!(
            !atts
                .iter()
                .any(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID),
            "sibling tampered memory-proposals.json MUST take precedence and block auto-controller"
        );
    }

    // 2g. P1 #4: Valid-digest malformed V2 `memory-proposals.json` (forbidden `task` layer) MUST
    //     reject V2 advancement and auto-spawn `factory-controller`!
    let s_mem_bad: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "V2 malformed memory-proposals guard".into(),
                            description: "Verify V2 stage rejects malformed memory-proposals.json and auto-spawns controller".into(),
                            target_repo_ids: vec![proj.repositories[0].id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: Some(ARCH_AND_PR_V2_YAML.to_string()),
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
            .unwrap(),
    )
    .await;
    let stage_dir_h = work_root.join("stages").join(&s_mem_bad.attempt_id);
    std::fs::create_dir_all(stage_dir_h.join("artifacts")).unwrap();
    let bad_mem_bytes = br#"[{"target_layer":"task","scope_id":"todoapp","target_path":"repos/todoapp/a.md","rationale":"r","diff_markdown":"d"}]"#;
    std::fs::write(
        stage_dir_h.join("artifacts/memory-proposals.json"),
        bad_mem_bytes,
    )
    .unwrap();
    let evs_h = format!(
        "{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "memory-proposals.json".into(),
            rel_path: "artifacts/memory-proposals.json".into(),
            sha256: factory_memory::sha256_hex(bad_mem_bytes),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "done".into(),
            ts_ms: now_ms + 1,
        })
        .unwrap()
    );
    std::fs::write(stage_dir_h.join("events.jsonl"), evs_h).unwrap();
    let _ = watcher::reconcile_stage_dir(&state, &s_mem_bad.attempt_id, false).await;
    {
        let store = state.store.lock().unwrap();
        let atts = store.list_stage_attempts(Some(&s_mem_bad.run_id)).unwrap();
        assert!(
            atts.iter()
                .any(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID),
            "valid-digest malformed V2 memory-proposals.json MUST auto-spawn factory-controller"
        );
    }
    // P1 r2: A no-op controller `reingest` (without repairing malformed V2 `memory-proposals.json`)
    // MUST remain strictly blocked and NEVER advance the parent V2 stage!
    {
        let ctrl_mem_id = {
            let store = state.store.lock().unwrap();
            store
                .list_stage_attempts(Some(&s_mem_bad.run_id))
                .unwrap()
                .into_iter()
                .find(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID)
                .unwrap()
                .id
        };
        let ctrl_dir = work_root.join("stages").join(&ctrl_mem_id);
        let ctrl_ev = format!(
            "{}\n",
            serde_json::to_string(&HarnessEvent::StageCompleted {
                verdict: StageVerdict::Pass,
                transition: Some("reingest".into()),
                summary: "noop reingest without repair".into(),
                ts_ms: now_ms + 50,
            })
            .unwrap()
        );
        std::fs::write(ctrl_dir.join("events.jsonl"), ctrl_ev).unwrap();
        let _ = watcher::reconcile_stage_dir(&state, &ctrl_mem_id, false).await;
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == s_mem_bad.run_id)
            .unwrap();
        assert_eq!(
            run.status,
            RunStatus::NeedsIntervention,
            "no-op controller reingest without repairing malformed V2 memory-proposals.json MUST stay blocked in NeedsIntervention"
        );
        assert!(
            run.intervention_reason
                .as_deref()
                .unwrap_or("")
                .contains("memory-proposals.json"),
            "no-op controller reingest must persist memory-proposals.json error: {:?}",
            run.intervention_reason
        );
        let atts_after = store.list_stage_attempts(Some(&s_mem_bad.run_id)).unwrap();
        assert!(
            !atts_after.iter().any(|a| a.stage_id == "push_pr"),
            "parent V2 stage MUST NOT advance to push_pr while memory-proposals.json remains malformed"
        );
    }

    // 2g-bis. P0 r2: Mixed-error publication stage (`push_pr` with valid-digest malformed
    //         `arch-check.json` + tampered-digest `pr-result.json`) MUST fail on integrity and
    //         NEVER auto-spawn `factory-controller`!
    let s_mixed_pr: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "Mixed push_pr tamper guard".into(),
                            description:
                                "Verify tampered pr-result.json overrides malformed arch-check.json"
                                    .into(),
                            target_repo_ids: vec![proj.repositories[0].id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: Some(PUSH_PR_FIRST_V2_YAML.to_string()),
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
            .unwrap(),
    )
    .await;
    let stage_dir_i = work_root.join("stages").join(&s_mixed_pr.attempt_id);
    std::fs::create_dir_all(stage_dir_i.join("artifacts")).unwrap();
    std::fs::write(
        stage_dir_i.join("artifacts/arch-check.json"),
        bad_arch_bytes,
    )
    .unwrap();
    std::fs::write(stage_dir_i.join("artifacts/pr-result.json"), bad_pr_bytes).unwrap();
    let evs_i = format!(
        "{}\n{}\n{}\n",
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "arch-check.json".into(),
            rel_path: "artifacts/arch-check.json".into(),
            sha256: bad_sha.clone(),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::ArtifactEmitted {
            name: "pr-result.json".into(),
            rel_path: "artifacts/pr-result.json".into(),
            sha256: "d".repeat(64),
            ts_ms: now_ms,
        })
        .unwrap(),
        serde_json::to_string(&HarnessEvent::StageCompleted {
            verdict: StageVerdict::Pass,
            transition: Some("pass".into()),
            summary: "done".into(),
            ts_ms: now_ms + 1,
        })
        .unwrap()
    );
    std::fs::write(stage_dir_i.join("events.jsonl"), evs_i).unwrap();
    let _ = watcher::reconcile_stage_dir(&state, &s_mixed_pr.attempt_id, false).await;
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == s_mixed_pr.run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::NeedsIntervention);
        let reason_low = run
            .intervention_reason
            .as_deref()
            .unwrap_or("")
            .to_lowercase();
        assert!(
            reason_low.contains("sha")
                || reason_low.contains("digest")
                || reason_low.contains("mismatch"),
            "mixed push_pr failure must record integrity intervention reason: {:?}",
            run.intervention_reason
        );
        let atts = store.list_stage_attempts(Some(&s_mixed_pr.run_id)).unwrap();
        assert!(
            !atts
                .iter()
                .any(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID),
            "tampered pr-result.json sibling MUST block auto-controller even when arch-check.json is malformed"
        );
    }

    // 2h. P2 #8: Manual `ReingestAndAdvance` on malformed `pr-result.json` MUST return HTTP 400 (NOT 500)!
    {
        let store = state.store.lock().unwrap();
        let ctrl_id = store
            .list_stage_attempts(Some(&s_pr_bad.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.stage_id == CONTROLLER_RECOVER_STAGE_ID)
            .unwrap()
            .id;
        store
            .commit_controller_diagnosis_atomic(
                &s_pr_bad.run_id,
                &ctrl_id,
                "push_pr",
                None,
                "diag",
                now_ms + 10,
            )
            .unwrap();
    }
    let r_reingest_400 = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", s_pr_bad.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"reingest_and_advance"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_reingest_400.status(),
        StatusCode::BAD_REQUEST,
        "manual ReingestAndAdvance on malformed pr-result.json MUST map InvalidArtifactSchema to HTTP 400 (not 500)"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
