use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_engine::FEATURE_SDLC_V2_YAML;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct DummyMux {
    exited_blocks: std::sync::Mutex<std::collections::BTreeSet<String>>,
}

impl DummyMux {
    fn new() -> Self {
        Self {
            exited_blocks: std::sync::Mutex::new(std::collections::BTreeSet::new()),
        }
    }
}

#[async_trait]
impl MultiplexerAdapter for DummyMux {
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
    async fn block_status(&self, handle: &MuxHandle) -> MuxResult<BlockStatus> {
        if self
            .exited_blocks
            .lock()
            .unwrap()
            .contains(&handle.block_id)
        {
            Ok(BlockStatus::Missing)
        } else {
            Ok(BlockStatus::Running)
        }
    }
    async fn capture(
        &self,
        _handle: &MuxHandle,
        _format: CaptureFormat,
        _trim: bool,
    ) -> MuxResult<String> {
        Ok("ok\n".into())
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

fn init_git_repo(dir: &Path) -> String {
    std::fs::create_dir_all(dir).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "test@factory.local"]);
    run(&["config", "user.name", "Factory Test"]);
    std::fs::write(dir.join("README.md"), "# test\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "initial"]);
    run(&["rev-parse", "HEAD"])
}

fn build_test_app(
    tmp: &Path,
) -> (
    Arc<AppState>,
    axum::Router,
    std::path::PathBuf,
    Arc<DummyMux>,
) {
    let cfg_dir = tmp.join("cfg");
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();
    let work_root = cfg_dir.join("work");
    std::fs::create_dir_all(&work_root).unwrap();
    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let mux = Arc::new(DummyMux::new());
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        mux.clone(),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir).unwrap();
    state.ensure_live_defaults().unwrap();
    let router = build_app(state.clone());
    (state, router, work_root, mux)
}

#[tokio::test]
async fn batch_ab_item8_reingest_repairs_poisoned_outcome_transition_and_item12_guards_stale_pane_exit_and_deadlock()
 {
    let tmp = std::env::temp_dir().join(format!(
        "factory-batch-ab-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo-app");
    let head_sha = init_git_repo(&repo_dir);
    let (state, app, work_root, mux) = build_test_app(&tmp);
    let now = chrono::Utc::now().timestamp_millis();

    let run_id = "run-ab-1".to_string();
    let plan_id = "plan-ab-1".to_string();
    let ch_id = "ch-ab-1".to_string();
    let repo_id = "repo-ab-1".to_string();
    let ws = RequirementWorkspace::new(
        repo_dir.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: "app".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            branch: "factory/change-1".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    let persona_id = {
        let store = state.store.lock().unwrap();
        let pid = store.list_personas().unwrap()[0].id.clone();
        store
            .upsert_project(&Project {
                id: "proj-ab".into(),
                name: "Batch AB".into(),
                slug: "batch-ab".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: tmp.join("mem").to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                created_at_ms: now,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: BTreeMap::new(),
            })
            .unwrap();
        store
            .upsert_repository(&Repository {
                id: repo_id.clone(),
                project_id: "proj-ab".into(),
                slug: "app".into(),
                git_url: Some("https://github.com/test/app.git".into()),
                rel_path: None,
                local_path: repo_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "service".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::Auto,
                pr_plugin_id: None,
            })
            .unwrap();
        store
            .upsert_requirement(&Requirement {
                ephemeral: false,
                id: "req-ab".into(),
                project_id: "proj-ab".into(),
                slug: "batch-ab-story".into(),
                title: "Batch AB Recovery Story".into(),
                description: "Verify item #8 and item #12".into(),
                target_repo_ids: vec![repo_id.clone()],
                workflow_family: "feature-sdlc".into(),
                status: RequirementStatus::WaitingForHuman,
                external_ref: None,
                work_kind: RequirementWorkKind::Feature,
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: Some("feature-sdlc-v2".into()),
                preferred_workflow_params: BTreeMap::new(),
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: now,
            })
            .unwrap();
        store
            .upsert_run(&Run {
                ephemeral: false,
                id: run_id.clone(),
                requirement_id: "req-ab".into(),
                workflow_id: "feature-sdlc-v2".into(),
                workflow_yaml: FEATURE_SDLC_V2_YAML.to_string(),
                workflow_params: BTreeMap::new(),
                pinned_delivery_modes: BTreeMap::from([(repo_id.clone(), DeliveryMode::RemotePr)]),
                auto_merge_when_green: false,
                harness_id: "pi-plain".into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: None,
                status: RunStatus::NeedsIntervention,
                current_stage: "push_pr".into(),
                intervention_reason: Some(
                    "stage `push_pr` emitted unrecognized transition key `human:approve`".into(),
                ),
                workspace: ws.clone(),
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: now,
                updated_at_ms: now,
            })
            .unwrap();
        store
            .upsert_plan(&Plan {
                id: plan_id.clone(),
                run_id: run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "1-change plan".into(),
                plan_yaml: "plan_version: 1\nsummary: one\nchanges:\n  - id: change-1\n    title: Change 1\n    target_repos: [app]\n".into(),
                delivery_override_json: None,
                created_at_ms: now,
                approved_at_ms: Some(now),
            })
            .unwrap();
        store
            .upsert_change(&Change {
                id: ch_id.clone(),
                run_id: run_id.clone(),
                plan_id: plan_id.clone(),
                slug: "change-1".into(),
                title: "Change 1".into(),
                target_repos: vec![repo_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws.clone(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::NeedsIntervention,
                current_stage: Some("push_pr".into()),
                review_cycle_count: 0,
                created_at_ms: now,
                updated_at_ms: now,
                merged_at_ms: None,
            })
            .unwrap();
        // Seed stuck `push_pr` attempt with poisoned `outcome_transition = "human:approve"` + valid `pr-result.json`!
        let att_id = "att-poisoned-1".to_string();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: att_id.clone(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "push_pr".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Push & Open/Update PR".into()),
                attempt_no: 1,
                persona_id: Some(pid.clone()),
                harness_id: Some("pi-plain".into()),
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::NeedsIntervention,
                mux_handle: None,
                last_event_offset: 100,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("human:approve".into()),
                transition_reason: Some("human:approve".into()),
                intervention_reason: Some(
                    "stage `push_pr` emitted unrecognized transition key `human:approve`".into(),
                ),
                parent_attempt_id: None,
                started_at_ms: now + 10,
                ended_at_ms: Some(now + 20),
            })
            .unwrap();
        let arts_dir = work_root.join("stages").join(&att_id).join("artifacts");
        std::fs::create_dir_all(&arts_dir).unwrap();
        let pr_json = serde_json::json!([{
            "repo_id": repo_id,
            "branch": "factory/change-1",
            "base_branch": "main",
            "pr_number": 6,
            "pr_url": "https://github.com/test/app/pull/6",
            "head_sha": head_sha
        }])
        .to_string();
        std::fs::write(arts_dir.join("pr-result.json"), &pr_json).unwrap();
        pid
    };

    // 1. Item #8: Manual ReingestAndAdvance MUST normalize poisoned `human:approve` -> `pass` and advance to `pr_review_wait`!
    let resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{run_id}/intervene"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"reingest_and_advance"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    {
        let store = state.store.lock().unwrap();
        let ch = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch_id)
            .unwrap();
        assert_eq!(
            ch.status,
            ChangeStatus::WaitingForExternal,
            "Item #8: ReingestAndAdvance MUST repair poisoned human:approve and enter pr_review_wait"
        );
        // Pass 1 P1 #1: Repaired parent attempt MUST stay `Succeeded` with `outcome_transition = pass`
        // AND `intervention_reason = None`!
        let repaired_att = store
            .list_stage_attempts(Some(&run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-poisoned-1")
            .unwrap();
        assert_eq!(repaired_att.status, StageAttemptStatus::Succeeded);
        assert_eq!(repaired_att.outcome_transition.as_deref(), Some("pass"));
        assert_eq!(repaired_att.intervention_reason, None);
    }

    // 1b. Pass 1 P1 #1 (Controller path): Verify `commit_controller_reingest_atomic` ALSO repairs
    //     `outcome_transition` and clears `intervention_reason` atomically while restoring `Succeeded`!
    {
        let store = state.store.lock().unwrap();
        let t_ctrl = chrono::Utc::now().timestamp_millis() + 1_000;
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-ctrl-stuck".into(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "push_pr".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Push PR".into()),
                attempt_no: 90,
                persona_id: Some(persona_id.clone()),
                harness_id: Some("pi-plain".into()),
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::NeedsIntervention,
                mux_handle: None,
                last_event_offset: 100,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("human:approve".into()),
                transition_reason: Some("human:approve".into()),
                intervention_reason: Some("unrecognized transition key".into()),
                parent_attempt_id: None,
                started_at_ms: t_ctrl,
                ended_at_ms: Some(t_ctrl + 10),
            })
            .unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-ctrl-rec".into(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "factory-controller-recover".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Controller Recovery".into()),
                attempt_no: 1,
                persona_id: Some(persona_id.clone()),
                harness_id: Some("pi-plain".into()),
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::Succeeded,
                mux_handle: None,
                last_event_offset: 10,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("reingest".into()),
                transition_reason: Some("auto_controller_recover".into()),
                intervention_reason: None,
                parent_attempt_id: Some("att-ctrl-stuck".into()),
                started_at_ms: t_ctrl + 20,
                ended_at_ms: Some(t_ctrl + 30),
            })
            .unwrap();
        store
            .commit_controller_reingest_atomic(
                &run_id,
                "att-ctrl-rec",
                "att-ctrl-stuck",
                &[],
                Some("pass"),
                t_ctrl + 40,
            )
            .unwrap();
        let after_ctrl = store
            .list_stage_attempts(Some(&run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-ctrl-stuck")
            .unwrap();
        assert_eq!(after_ctrl.status, StageAttemptStatus::Succeeded);
        assert_eq!(after_ctrl.outcome_transition.as_deref(), Some("pass"));
        assert_eq!(after_ctrl.intervention_reason, None);
    }

    // 2. Item #12a: Stale/superseded attempt's pane exit MUST NEVER clobber a newer Running/Queued attempt!
    {
        let store = state.store.lock().unwrap();
        let mut ch = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch_id)
            .unwrap();
        ch.status = ChangeStatus::Running;
        store.upsert_change(&ch).unwrap();
        store
            .update_run_status(&run_id, RunStatus::Running, Some("push_pr"), now + 100)
            .unwrap();
        // Pass 1 P1 #2 & Pass 2 P1 #1: Prove THROUGH THE WATCHER (`reconcile_stage_dir` with
        // `BlockStatus::Missing`) that a superseded STILL-RUNNING parent attempt with a mux_handle
        // retires cleanly to `Aborted` (releasing node capacity!) while Run/Change stay `Running`!
        mux.exited_blocks
            .lock()
            .unwrap()
            .insert("blk-superseded-dead".into());
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-superseded-running".into(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "push_pr".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Push & Open/Update PR".into()),
                attempt_no: 2,
                persona_id: Some(persona_id.clone()),
                harness_id: Some("pi-plain".into()),
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::Running,
                mux_handle: Some(MuxHandle {
                    node_id: NodeId::local(),
                    mux_kind: MuxKind::Rex,
                    session_id: "sess-sup".into(),
                    session_label: "lbl-sup".into(),
                    window_id: "win-sup".into(),
                    block_id: "blk-superseded-dead".into(),
                }),
                last_event_offset: 0,
                verdict: None,
                outcome_transition: None,
                transition_reason: Some("operator_retry".into()),
                intervention_reason: None,
                parent_attempt_id: Some("att-poisoned-1".into()),
                started_at_ms: chrono::Utc::now().timestamp_millis() + 3_000,
                ended_at_ms: None,
            })
            .unwrap();
        std::fs::create_dir_all(work_root.join("stages/att-superseded-running")).unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-new-queued".into(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "push_pr".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Push & Open/Update PR".into()),
                attempt_no: 3,
                persona_id: Some(persona_id),
                harness_id: Some("pi-plain".into()),
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::Queued,
                mux_handle: None,
                last_event_offset: 0,
                verdict: None,
                outcome_transition: None,
                transition_reason: Some("operator_retry".into()),
                intervention_reason: None,
                parent_attempt_id: Some("att-superseded-running".into()),
                started_at_ms: chrono::Utc::now().timestamp_millis() + 5_000,
                ended_at_ms: None,
            })
            .unwrap();

        // Fire `mark_attempt_process_exited_atomic` on already-ended `att-poisoned-1`
        store
            .mark_attempt_process_exited_atomic(&run_id, "att-poisoned-1", now + 250)
            .unwrap();
    }

    // Exercise the REAL watcher path (`watcher::reconcile_stage_dir` seeing `BlockStatus::Missing`)
    // on superseded `att-superseded-running`!
    factory_daemon::watcher::reconcile_stage_dir(&state, "att-superseded-running", true)
        .await
        .unwrap();

    {
        let store = state.store.lock().unwrap();
        let run_after = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        assert_eq!(
            run_after.status,
            RunStatus::Running,
            "Item #12: stale attempt exit through watcher MUST NOT clobber Run status back to NeedsIntervention!"
        );
        let sup_after = store
            .list_stage_attempts(Some(&run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-superseded-running")
            .unwrap();
        assert_eq!(
            sup_after.status,
            StageAttemptStatus::Aborted,
            "Pass 2 P1 #1: watcher MUST retire dead superseded Running attempt to Aborted to release capacity!"
        );
        let ch_after = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch_id)
            .unwrap();
        assert_eq!(ch_after.status, ChangeStatus::Running);
    }

    // 3. Item #12b & Pass 1 P0: Orphan-queued fallback MUST reject `spawn_controller` (400) so an
    //    unstarted queued attempt can NEVER race alongside a recovery controller, while `retry_stage`
    //    cleanly breaks the deadlock and retires the orphaned queued attempt as `Aborted`!
    {
        let store = state.store.lock().unwrap();
        let mut ch = store
            .list_changes(Some(&run_id), Some(&plan_id))
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch_id)
            .unwrap();
        ch.status = ChangeStatus::NeedsIntervention;
        store.upsert_change(&ch).unwrap();
        store
            .update_run_status(
                &run_id,
                RunStatus::NeedsIntervention,
                Some("push_pr"),
                now + 300,
            )
            .unwrap();
    }
    let ctrl_on_orphan = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{run_id}/intervene"))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"spawn_controller"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        ctrl_on_orphan.status(),
        StatusCode::BAD_REQUEST,
        "Pass 1 P0: spawn_controller MUST reject orphaned-queued fallback (RetryStage only!)"
    );
    let retry_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{run_id}/intervene"))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"action":"retry_stage","note":"Recover orphaned queued attempt"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        retry_resp.status(),
        StatusCode::OK,
        "Item #12b: retry_stage MUST break orphaned-queued NeedsIntervention deadlock"
    );
    let retry_bytes = axum::body::to_bytes(retry_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let retry_json: InterveneRunResponse = serde_json::from_slice(&retry_bytes).unwrap();
    let new_att_id = retry_json.attempt_id.expect("new retry attempt id");

    {
        let store = state.store.lock().unwrap();
        let old_q = store
            .list_stage_attempts(Some(&run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == "att-new-queued")
            .unwrap();
        assert_eq!(
            old_q.status,
            StageAttemptStatus::Aborted,
            "orphaned queued attempt should be cleanly marked Aborted on retry"
        );
    }

    // Verify Item #8 on disk for the freshly launched retry attempt (`stage.env.json` + `stage-prompt.md`)!
    let stage_env_raw = std::fs::read_to_string(
        work_root
            .join("stages")
            .join(&new_att_id)
            .join("stage.env.json"),
    )
    .unwrap();
    let stage_env_val: serde_json::Value = serde_json::from_str(&stage_env_raw).unwrap();
    let allowed = stage_env_val["allowed_transitions"].as_array().unwrap();
    assert!(
        allowed.iter().any(|v| v.as_str() == Some("pass")),
        "stage.env.json MUST include allowed_transitions containing `pass`; got {stage_env_val}"
    );
    let prompt_raw = std::fs::read_to_string(
        work_root
            .join("stages")
            .join(&new_att_id)
            .join("stage-prompt.md"),
    )
    .unwrap();
    assert!(
        prompt_raw.contains("triggered by:"),
        "prompt should say `triggered by:` instead of misleading `transition:`; got:\n{prompt_raw}"
    );
    assert!(
        prompt_raw.contains("## Completion Transitions"),
        "prompt MUST include explicit Completion Transitions section"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
