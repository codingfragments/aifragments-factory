use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_plugins::{
    PluginResult, PrMergeRequest, PrMergeResponse, PrPollRequest, PrPollResponse,
    PrRetargetBaseRequest, PrSensorPlugin,
};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct DummyMux;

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
    async fn block_status(&self, _handle: &MuxHandle) -> MuxResult<BlockStatus> {
        Ok(BlockStatus::Running)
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

struct ToggleablePrPlugin {
    approved_on_merge: Arc<Mutex<bool>>,
}

#[async_trait]
impl PrSensorPlugin for ToggleablePrPlugin {
    fn plugin_id(&self) -> &str {
        "pr-sensor"
    }
    fn program_display(&self) -> Option<String> {
        Some("/plugins/factory-plugin-github.mjs".into())
    }
    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        let approved = *self.approved_on_merge.lock().unwrap();
        Ok(PrPollResponse {
            mergeable_state: None,
            events: vec![ExternalEvent::PrMerged {
                change_id: req.change_id.clone(),
                repo_id: req.repo_id.clone(),
                pr_number: req.pr_number,
                external_event_id: format!("merged:{}:sha-head-1", req.pr_number),
                merge_commit_sha: "merge-commit-1".into(),
                merged_into_branch: "main".into(),
                merged_by: Some("leika".into()),
                ts_ms: chrono::Utc::now().timestamp_millis(),
            }],
            next_cursor_json: "{}".into(),
            live_head_sha: Some("sha-head-1".into()),
            live_base_branch: Some("main".into()),
            live_state: Some(ChangePrState::Merged),
            approved_and_green_for_head_and_base: approved,
            pr_title: None,
            checks_summary: None,
            checks_green: None,
            review_status: None,
        })
    }
    async fn retarget_base(&self, _req: &PrRetargetBaseRequest) -> PluginResult<()> {
        Ok(())
    }
    async fn merge_pr(&self, _req: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        Ok(PrMergeResponse {
            merged: true,
            already_merged_externally: false,
            pending: false,
            merge_commit_sha: Some("merge-commit-1".into()),
            merged_into_branch: Some("main".into()),
            head_sha: Some("sha-head-1".into()),
        })
    }
}

fn init_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.email", "test@factory.local"][..],
        &["config", "user.name", "Factory Test"][..],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    std::fs::write(dir.join("README.md"), "# wait retry\n").unwrap();
    for args in [&["add", "."][..], &["commit", "-m", "init"][..]] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap()
                .status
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
async fn external_pr_plugin_surfaces_in_snapshot_and_wait_stage_retry_recovers_pr_review_wait() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-wait-retry-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo(&repo_dir);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let approved_flag = Arc::new(Mutex::new(false));
    let pr_plugin: Arc<dyn PrSensorPlugin> = Arc::new(ToggleablePrPlugin {
        approved_on_merge: approved_flag.clone(),
    });

    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root,
        false,
        Some(pr_plugin),
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();
    let app = build_app(state.clone());

    // 1. Fix 1: GET /api/state MUST surface the active external PR plugin (`builtin: false`, `stdio-rpc`)!
    let snap: FactorySnapshot = json_body(
        app.clone()
            .oneshot(Request::get("/api/state").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    let ext_plugin = snap
        .plugins
        .iter()
        .find(|p| p.id == "pr-sensor")
        .expect("active --pr-plugin MUST appear in snapshot.plugins");
    assert!(!ext_plugin.builtin);
    assert_eq!(ext_plugin.status, PluginStatus::Active);
    assert!(ext_plugin.capabilities.contains(&"pr.poll".to_string()));
    assert!(
        ext_plugin
            .message
            .as_deref()
            .unwrap_or("")
            .contains("factory-plugin-github.mjs")
    );

    // 2. Create project + Workflow v2 Run with Change 1 at `pr_review_wait` and Change 2 queued.
    let proj: CreateProjectResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/projects")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&CreateProjectRequest {
                            memory_templates: Vec::new(),
                            slug: "todo".into(),
                            name: "Todo".into(),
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
    let repo_id = proj.repositories[0].id.clone();

    let started: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "Stacked wait retry".into(),
                            description: "Test wait retry and escalation reason".into(),
                            target_repo_ids: vec![repo_id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: None,
                            workflow_id: Some("feature-sdlc-v2".into()),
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

    // Seed Active Plan + Change 1 at `pr_review_wait` (with open ChangeRepoPr #1) + Change 2 queued.
    let now_ms = chrono::Utc::now().timestamp_millis();
    let plan_id = "plan-v1".to_string();
    let ch1_id = "ch-1".to_string();
    let ch2_id = "ch-2".to_string();
    let wait_att_id = "att-wait-1".to_string();
    let wait_id = "wait-1".to_string();
    {
        let store = state.store.lock().unwrap();
        // Mark initial enqueue attempt succeeded & consumed
        let mut init_att = store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started.attempt_id)
            .unwrap();
        init_att.status = StageAttemptStatus::Succeeded;
        init_att.verdict = Some(StageVerdict::Pass);
        init_att.ended_at_ms = Some(now_ms);
        store.upsert_stage_attempt(&init_att).unwrap();
        let mut run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        run.status = RunStatus::WaitingForExternal;
        run.current_stage = "pr_review_wait".into();
        run.workspace_materialized = true;
        store.upsert_run(&run).unwrap();
        store
            .upsert_plan(&Plan {
                id: plan_id.clone(),
                run_id: started.run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "2-change plan".into(),
                plan_yaml: "plan_version: 1\nsummary: 2-change\nchanges:\n  - id: ch-1\n    title: One\n    target_repos: [todoapp]\n  - id: ch-2\n    title: Two\n    target_repos: [todoapp]\n    depends_on: [ch-1]\n".into(),
                delivery_override_json: None,
                created_at_ms: now_ms,
                approved_at_ms: Some(now_ms),
            })
            .unwrap();
        let ch_ws = RequirementWorkspace::new(
            repo_dir.to_string_lossy().into_owned(),
            vec![RepoWorktree {
                repo_id: repo_id.clone(),
                slug: "todoapp".into(),
                path: repo_dir.to_string_lossy().into_owned(),
                branch: "factory/ch-1".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap();
        store
            .upsert_change(&Change {
                id: ch1_id.clone(),
                plan_id: plan_id.clone(),
                run_id: started.run_id.clone(),
                slug: "ch-1".into(),
                title: "One".into(),
                depends_on: vec![],
                target_repos: vec![repo_id.clone()],
                acceptance_criteria: vec![],
                workspace: ch_ws.clone(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::WaitingForExternal,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                merged_at_ms: None,
            })
            .unwrap();
        store
            .upsert_change(&Change {
                id: ch2_id.clone(),
                plan_id: plan_id.clone(),
                run_id: started.run_id.clone(),
                slug: "ch-2".into(),
                title: "Two".into(),
                depends_on: vec![ch1_id.clone()],
                target_repos: vec![repo_id.clone()],
                acceptance_criteria: vec![],
                workspace: ch_ws,
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::Queued,
                current_stage: None,
                review_cycle_count: 0,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                merged_at_ms: None,
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-ch-1".into(),
                run_id: started.run_id.clone(),
                plan_id: plan_id.clone(),
                change_id: ch1_id.clone(),
                repo_id: repo_id.clone(),
                repo_slug: "todoapp".into(),
                branch: "factory/ch-1".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(1),
                pr_url: Some("https://github.com/example/todoapp/pull/1".into()),
                expected_head_sha: Some("sha-head-1".into()),
                remote_head_sha: Some("sha-head-1".into()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now_ms,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: wait_att_id.clone(),
                run_id: started.run_id.clone(),
                change_id: Some(ch1_id.clone()),
                stage_id: "pr_review_wait".into(),
                stage_kind: StageKind::Wait,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("PR Awaiting Review".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: Some("pass".into()),
                node_id: None,
                harness_id: None,
                persona_id: None,
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::WaitingForExternal,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: now_ms,
                ended_at_ms: None,
            })
            .unwrap();
        store
            .upsert_external_wait(&ExternalWait {
                id: wait_id.clone(),
                run_id: started.run_id.clone(),
                attempt_id: wait_att_id.clone(),
                plugin_id: "pr-sensor".into(),
                status: ExternalWaitStatus::Pending,
                sensor_config_json: r#"{"poll_interval_secs":0}"#.into(),
                created_at_ms: now_ms,
                resolved_at_ms: None,
                consumed_at_ms: None,
            })
            .unwrap();
    }

    // 3. Fix 2: First poll with `approved_on_merge = false` escalates to NeedsIntervention AND
    //    durably persists the non-final merge violation `intervention_reason` on Run & attempt!
    let _ = state
        .engine
        .poll_external_waits_for_run(&state.store, &started.run_id, now_ms + 1000)
        .await
        .unwrap();
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::NeedsIntervention);
        assert!(
            run.intervention_reason
                .as_deref()
                .unwrap_or("")
                .contains("approved_green=false"),
            "non_final_merge_violation reason MUST be persisted on Run: {:?}",
            run.intervention_reason
        );
        let att = store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == wait_att_id)
            .unwrap();
        assert_eq!(att.status, StageAttemptStatus::NeedsIntervention);
        assert!(
            att.intervention_reason
                .as_deref()
                .unwrap_or("")
                .contains("approved_green=false")
        );
    }

    // 4. Fix 3: Flip `approved_on_merge = true` and call `POST /api/runs/{id}/intervene` (`retry_stage`)
    //    on the stuck `kind: wait` stage (`pr_review_wait`)! Must NOT fail with `has no persona to retry`;
    //    must open a fresh ExternalWait, poll immediately, mark Change 1 Merged, and clear NeedsIntervention!
    *approved_flag.lock().unwrap() = true;
    let r_retry = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"retry_stage"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        r_retry.status(),
        StatusCode::OK,
        "RetryStage on kind:wait pr_review_wait MUST succeed"
    );
    let retry_resp: InterveneRunResponse = json_body(r_retry).await;
    assert!(retry_resp.ok);
    {
        let store = state.store.lock().unwrap();
        let ch1 = store
            .list_changes(Some(&started.run_id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch1_id)
            .unwrap();
        assert_eq!(
            ch1.status,
            ChangeStatus::Merged,
            "retrying pr_review_wait must immediately poll and mark Change 1 Merged"
        );
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert_ne!(run.status, RunStatus::NeedsIntervention);
        assert!(run.intervention_reason.is_none());
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[derive(Clone, Copy)]
enum ScriptedPrMode {
    ClosedWithoutMerge,
    OmittedLiveStateNoEvents,
    MergedUnapproved,
    MergedApproved,
}

struct ScriptedPrPlugin {
    mode: Arc<Mutex<ScriptedPrMode>>,
}

#[async_trait]
impl PrSensorPlugin for ScriptedPrPlugin {
    fn plugin_id(&self) -> &str {
        "pr-sensor"
    }
    fn program_display(&self) -> Option<String> {
        Some("/usr/local/bin/pr-plugin".into())
    }
    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        let mode = *self.mode.lock().unwrap();
        match mode {
            ScriptedPrMode::ClosedWithoutMerge => Ok(PrPollResponse {
                mergeable_state: None,
                events: vec![ExternalEvent::PrClosedWithoutMerge {
                    change_id: req.change_id.clone(),
                    repo_id: req.repo_id.clone(),
                    pr_number: req.pr_number,
                    external_event_id: format!("closed:{}:sha-head-2", req.pr_number),
                    ts_ms: chrono::Utc::now().timestamp_millis(),
                }],
                next_cursor_json: "{}".into(),
                live_head_sha: Some("sha-head-2".into()),
                live_base_branch: Some("main".into()),
                live_state: Some(ChangePrState::ClosedWithoutMerge),
                approved_and_green_for_head_and_base: false,
                pr_title: None,
                checks_summary: None,
                checks_green: None,
                review_status: None,
            }),
            ScriptedPrMode::OmittedLiveStateNoEvents => Ok(PrPollResponse {
                mergeable_state: None,
                events: vec![],
                next_cursor_json: "{}".into(),
                live_head_sha: Some("sha-head-2".into()),
                live_base_branch: Some("main".into()),
                live_state: None,
                approved_and_green_for_head_and_base: false,
                pr_title: None,
                checks_summary: None,
                checks_green: None,
                review_status: None,
            }),
            ScriptedPrMode::MergedUnapproved | ScriptedPrMode::MergedApproved => {
                let approved = matches!(mode, ScriptedPrMode::MergedApproved);
                Ok(PrPollResponse {
                    mergeable_state: None,
                    events: vec![ExternalEvent::PrMerged {
                        change_id: req.change_id.clone(),
                        repo_id: req.repo_id.clone(),
                        pr_number: req.pr_number,
                        external_event_id: format!("merged:{}:sha-head-2", req.pr_number),
                        merge_commit_sha: "merge-commit-2".into(),
                        merged_into_branch: "main".into(),
                        merged_by: Some("leika".into()),
                        ts_ms: chrono::Utc::now().timestamp_millis(),
                    }],
                    next_cursor_json: "{}".into(),
                    live_head_sha: Some("sha-head-2".into()),
                    live_base_branch: Some("main".into()),
                    live_state: Some(ChangePrState::Merged),
                    approved_and_green_for_head_and_base: approved,
                    pr_title: None,
                    checks_summary: None,
                    checks_green: None,
                    review_status: None,
                })
            }
        }
    }
    async fn retarget_base(&self, _req: &PrRetargetBaseRequest) -> PluginResult<()> {
        Ok(())
    }
    async fn merge_pr(&self, _req: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        Ok(PrMergeResponse {
            merged: true,
            already_merged_externally: false,
            pending: false,
            merge_commit_sha: Some("merge-commit-2".into()),
            merged_into_branch: Some("main".into()),
            head_sha: Some("sha-head-2".into()),
        })
    }
}

#[tokio::test]
async fn closed_pr_retry_re_escalates_stacked_merged_parent_stays_merged_and_controller_wait_retry_respects_max_cycles()
 {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-wait-edges-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo(&repo_dir);
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let mode = Arc::new(Mutex::new(ScriptedPrMode::ClosedWithoutMerge));
    let pr_plugin: Arc<dyn PrSensorPlugin> = Arc::new(ScriptedPrPlugin { mode: mode.clone() });

    let work_root = cfg_dir.join("work");
    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root,
        false,
        Some(pr_plugin),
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
                            slug: "stack".into(),
                            name: "Stack".into(),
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
    let repo_id = proj.repositories[0].id.clone();

    let started: StartRequirementResponse = json_body(
        app.clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: proj.project.id.clone(),
                            title: "Stacked edge cases".into(),
                            description: "Closed PR retry, stacked parent, controller wait retry"
                                .into(),
                            target_repo_ids: vec![repo_id.clone()],
                            work_kind: Some(RequirementWorkKind::Story),
                            workflow_yaml: None,
                            workflow_id: Some("feature-sdlc-v2".into()),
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

    let now_ms = chrono::Utc::now().timestamp_millis();
    let plan_id = "plan-stack-1".to_string();
    let ch1_id = "ch-parent".to_string();
    let ch2_id = "ch-child".to_string();
    let ch_ws = RequirementWorkspace::new(
        repo_dir.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: "todoapp".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            branch: "factory/ch-child".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();
    {
        let store = state.store.lock().unwrap();
        let mut init_att = store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started.attempt_id)
            .unwrap();
        init_att.status = StageAttemptStatus::Succeeded;
        init_att.verdict = Some(StageVerdict::Pass);
        init_att.ended_at_ms = Some(now_ms);
        store.upsert_stage_attempt(&init_att).unwrap();

        let mut run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        run.status = RunStatus::WaitingForExternal;
        run.current_stage = "pr_review_wait".into();
        run.workspace_materialized = true;
        store.upsert_run(&run).unwrap();

        store
            .upsert_plan(&Plan {
                id: plan_id.clone(),
                run_id: started.run_id.clone(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "stacked".into(),
                plan_yaml: "plan_version: 1\nsummary: stacked\nchanges:\n  - id: ch-parent\n    title: Parent\n    target_repos: [todoapp]\n  - id: ch-child\n    title: Child\n    target_repos: [todoapp]\n    depends_on: [ch-parent]\n".into(),
                delivery_override_json: None,
                created_at_ms: now_ms,
                approved_at_ms: Some(now_ms),
            })
            .unwrap();
        // Parent Change 1 is ALREADY cleanly Merged!
        store
            .upsert_change(&Change {
                id: ch1_id.clone(),
                plan_id: plan_id.clone(),
                run_id: started.run_id.clone(),
                slug: "ch-parent".into(),
                title: "Parent".into(),
                depends_on: vec![],
                target_repos: vec![repo_id.clone()],
                acceptance_criteria: vec![],
                workspace: ch_ws.clone(),
                branch_strategy: BranchStrategy::Stacked,
                status: ChangeStatus::Merged,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                merged_at_ms: Some(now_ms),
            })
            .unwrap();
        store
            .upsert_change(&Change {
                id: ch2_id.clone(),
                plan_id: plan_id.clone(),
                run_id: started.run_id.clone(),
                slug: "ch-child".into(),
                title: "Child".into(),
                depends_on: vec![ch1_id.clone()],
                target_repos: vec![repo_id.clone()],
                acceptance_criteria: vec![],
                workspace: ch_ws,
                branch_strategy: BranchStrategy::Stacked,
                status: ChangeStatus::WaitingForExternal,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: now_ms,
                updated_at_ms: now_ms,
                merged_at_ms: None,
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-parent".into(),
                run_id: started.run_id.clone(),
                plan_id: plan_id.clone(),
                change_id: ch1_id.clone(),
                repo_id: repo_id.clone(),
                repo_slug: "todoapp".into(),
                branch: "factory/ch-parent".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(1),
                pr_url: Some("https://github.com/example/todoapp/pull/1".into()),
                expected_head_sha: Some("sha-head-1".into()),
                remote_head_sha: Some("sha-head-1".into()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: Some("merge-1".into()),
                state: ChangePrState::Merged,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now_ms,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-child".into(),
                run_id: started.run_id.clone(),
                plan_id: plan_id.clone(),
                change_id: ch2_id.clone(),
                repo_id: repo_id.clone(),
                repo_slug: "todoapp".into(),
                branch: "factory/ch-child".into(),
                base_branch: "main".into(),
                merge_order: 1,
                pr_number: Some(2),
                pr_url: Some("https://github.com/example/todoapp/pull/2".into()),
                expected_head_sha: Some("sha-head-2".into()),
                remote_head_sha: Some("sha-head-2".into()),
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: Some(ch1_id.clone()),
                branch_point_sha: None,
                restack_state: RestackState::Idle,
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now_ms,
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                delivery_mode: Default::default(),
            })
            .unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-child-wait-1".into(),
                run_id: started.run_id.clone(),
                change_id: Some(ch2_id.clone()),
                stage_id: "pr_review_wait".into(),
                stage_kind: StageKind::Wait,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("PR Awaiting Review".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: Some("pass".into()),
                node_id: None,
                harness_id: None,
                persona_id: None,
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::WaitingForExternal,
                verdict: None,
                outcome_transition: None,
                intervention_reason: None,
                started_at_ms: now_ms,
                ended_at_ms: None,
            })
            .unwrap();
        store
            .upsert_external_wait(&ExternalWait {
                id: "wait-child-1".into(),
                run_id: started.run_id.clone(),
                attempt_id: "att-child-wait-1".into(),
                plugin_id: "pr-sensor".into(),
                status: ExternalWaitStatus::Pending,
                sensor_config_json: r#"{"poll_interval_secs":0}"#.into(),
                created_at_ms: now_ms,
                resolved_at_ms: None,
                consumed_at_ms: None,
            })
            .unwrap();
    }

    // 1. P1 #2 (Closed PR across two wait generations): PR #2 is ClosedWithoutMerge -> escalates
    //    with specific resolver diagnostic -> operator retries while still closed -> MUST immediately
    //    re-escalate to NeedsIntervention instead of hanging in WaitingForExternal!
    state
        .engine
        .poll_external_waits_for_run(&state.store, &started.run_id, now_ms + 1000)
        .await
        .unwrap();
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert_eq!(run.status, RunStatus::NeedsIntervention);
        assert!(
            run.intervention_reason
                .as_deref()
                .unwrap_or("")
                .contains("closed_without_merge"),
            "closed_without_merge escalation reason must be preserved: {:?}",
            run.intervention_reason
        );
    }
    let r_closed_retry = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"retry_stage"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_closed_retry.status(), StatusCode::OK);
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert_eq!(
            run.status,
            RunStatus::NeedsIntervention,
            "retrying an unchanged closed PR MUST re-escalate immediately, never hang in WaitingForExternal"
        );
    }

    // 1b. P1 r2 regression: if the PR was previously persisted as ClosedWithoutMerge, and a retry
    //     receives a response that OMITS `live_state: None`, sensor MUST NOT mistake stale persisted
    //     closure for live closure (stays WaitingForExternal cleanly)!
    *mode.lock().unwrap() = ScriptedPrMode::OmittedLiveStateNoEvents;
    let r_omitted = app
        .clone()
        .oneshot(
            Request::post(format!("/api/runs/{}/intervene", started.run_id))
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"retry_stage"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_omitted.status(), StatusCode::OK);
    {
        let store = state.store.lock().unwrap();
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert_eq!(
            run.status,
            RunStatus::WaitingForExternal,
            "poll response omitting live_state MUST NOT re-escalate from stale persisted ClosedWithoutMerge"
        );
    }

    // 2. P1 #3 (Stacked already-merged parent stays Merged!): Switch PR #2 to MergedUnapproved
    //    (and live state back to Open before poll), poll -> child escalates for approved_green=false,
    //    but ALREADY-MERGED parent Change 1 MUST stay `Merged` (never demoted to NeedsIntervention)!
    {
        let store = state.store.lock().unwrap();
        let mut pr2 = store
            .list_change_repo_prs(Some(&ch2_id))
            .unwrap()
            .into_iter()
            .find(|p| p.id == "pr-child")
            .unwrap();
        pr2.state = ChangePrState::Open;
        store.upsert_change_repo_pr(&pr2).unwrap();
    }
    *mode.lock().unwrap() = ScriptedPrMode::MergedUnapproved;
    state
        .engine
        .poll_external_waits_for_run(&state.store, &started.run_id, now_ms + 120_000)
        .await
        .unwrap();
    {
        let store = state.store.lock().unwrap();
        let ch1 = store
            .list_changes(Some(&started.run_id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch1_id)
            .unwrap();
        assert_eq!(
            ch1.status,
            ChangeStatus::Merged,
            "already-merged stacked parent MUST NOT be demoted to NeedsIntervention on child-only failure"
        );
        let ch2 = store
            .list_changes(Some(&started.run_id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch2_id)
            .unwrap();
        assert_eq!(ch2.status, ChangeStatus::NeedsIntervention);
    }

    // 3. P2 #6 (Controller wait retry below max_cycles AND exhausted max_cycles):
    //    First test controller `retry_stage` below max_cycles (attempt 4 <= 5) with MergedApproved!
    *mode.lock().unwrap() = ScriptedPrMode::MergedApproved;
    let ctrl_att_id = "att-ctrl-wait-retry".to_string();
    {
        let store = state.store.lock().unwrap();
        let stuck_wait_id = store
            .list_stage_attempts(Some(&started.run_id))
            .unwrap()
            .into_iter()
            .filter(|a| {
                a.change_id.as_deref() == Some(ch2_id.as_str()) && a.stage_id == "pr_review_wait"
            })
            .max_by_key(|a| a.attempt_no)
            .unwrap()
            .id;
        store
            .upsert_stage_attempt(&StageAttempt {
                id: ctrl_att_id.clone(),
                run_id: started.run_id.clone(),
                change_id: Some(ch2_id.clone()),
                stage_id: CONTROLLER_RECOVER_STAGE_ID.into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Controller".into()),
                attempt_no: 1,
                parent_attempt_id: Some(stuck_wait_id),
                transition_reason: Some("operator_controller_recover".into()),
                node_id: Some(NodeId::local()),
                harness_id: Some(DEFAULT_HARNESS_ID.into()),
                persona_id: Some("factory-controller".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("retry_stage".into()),
                intervention_reason: None,
                started_at_ms: now_ms + 5000,
                ended_at_ms: Some(now_ms + 5100),
            })
            .unwrap();
    }
    let ctrl_out = state
        .engine
        .advance_after_stage_completion(
            &state.store,
            &started.run_id,
            &ctrl_att_id,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        ctrl_out.decision,
        factory_engine::DagDecision::AdvanceStage { .. }
    ));
    {
        let store = state.store.lock().unwrap();
        let ch2 = store
            .list_changes(Some(&started.run_id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch2_id)
            .unwrap();
        assert_eq!(
            ch2.status,
            ChangeStatus::Merged,
            "controller retry_stage on kind:wait below max_cycles MUST consume controller and advance Change 2 to Merged"
        );
        // Verify controller attempt was directly consumed via `is_attempt_consumed`!
        assert!(
            store.is_attempt_consumed(&ctrl_att_id).unwrap(),
            "controller attempt MUST be durably marked consumed"
        );
    }

    // 4. Exhausted max_cycles (attempt_no 5 -> next 6 > 5): controller `retry_stage` MUST NOT create
    //    a replacement wait and MUST record max_cycles exhaustion diagnosis!
    let ctrl_cap_id = "att-ctrl-cap".to_string();
    {
        let store = state.store.lock().unwrap();
        // Put child back in NeedsIntervention at attempt_no = 5 (pr_review_wait max_cycles = 5)
        let mut ch2 = store
            .list_changes(Some(&started.run_id), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch2_id)
            .unwrap();
        ch2.status = ChangeStatus::NeedsIntervention;
        store.upsert_change(&ch2).unwrap();
        let mut run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        run.status = RunStatus::NeedsIntervention;
        store.upsert_run(&run).unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-child-wait-5".into(),
                run_id: started.run_id.clone(),
                change_id: Some(ch2_id.clone()),
                stage_id: "pr_review_wait".into(),
                stage_kind: StageKind::Wait,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("PR Awaiting Review".into()),
                attempt_no: 5,
                parent_attempt_id: None,
                transition_reason: Some("pass".into()),
                node_id: None,
                harness_id: None,
                persona_id: None,
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::NeedsIntervention,
                verdict: None,
                outcome_transition: None,
                intervention_reason: Some("capped".into()),
                started_at_ms: now_ms + 9000,
                ended_at_ms: Some(now_ms + 9000),
            })
            .unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: ctrl_cap_id.clone(),
                run_id: started.run_id.clone(),
                change_id: Some(ch2_id.clone()),
                stage_id: CONTROLLER_RECOVER_STAGE_ID.into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("Controller".into()),
                attempt_no: 2,
                parent_attempt_id: Some("att-child-wait-5".into()),
                transition_reason: Some("operator_controller_recover".into()),
                node_id: Some(NodeId::local()),
                harness_id: Some(DEFAULT_HARNESS_ID.into()),
                persona_id: Some("factory-controller".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("retry_stage".into()),
                intervention_reason: None,
                started_at_ms: now_ms + 10_000,
                ended_at_ms: Some(now_ms + 10_100),
            })
            .unwrap();
    }
    let total_waits_before = state
        .store
        .lock()
        .unwrap()
        .list_external_waits(Some(&started.run_id), false)
        .unwrap()
        .len();
    let cap_out = state
        .engine
        .advance_after_stage_completion(
            &state.store,
            &started.run_id,
            &ctrl_cap_id,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert!(matches!(
        cap_out.decision,
        factory_engine::DagDecision::EscalateUnroutableBlocker { .. }
    ));
    {
        let store = state.store.lock().unwrap();
        let total_waits_after = store
            .list_external_waits(Some(&started.run_id), false)
            .unwrap()
            .len();
        assert_eq!(
            total_waits_after, total_waits_before,
            "exhausted max_cycles MUST NOT create any replacement ExternalWait (pending or resolved)"
        );
        assert!(
            store.is_attempt_consumed(&ctrl_cap_id).unwrap(),
            "exhausted-cap controller attempt MUST be consumed"
        );
        let run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.run_id)
            .unwrap();
        assert!(
            run.intervention_reason
                .as_deref()
                .unwrap_or("")
                .contains("max_cycles"),
            "exhausted max_cycles diagnosis MUST be durably persisted on Run: {:?}",
            run.intervention_reason
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[derive(Clone)]
enum PendingCiMergeMode {
    Remote {
        approved: bool,
        head: String,
        merge: String,
        state: ChangePrState,
        base: String,
    },
    SoloPending,
    SoloFailed,
    SoloUnverifiable,
    StrictApprovedPendingWithComment,
    StrictApprovedGreenReplayOnly,
    StrictApprovedFailed,
}

struct PendingCiMergePlugin {
    mode: Arc<Mutex<PendingCiMergeMode>>,
}

#[async_trait]
impl PrSensorPlugin for PendingCiMergePlugin {
    fn plugin_id(&self) -> &str {
        "pr-sensor"
    }

    async fn poll_pr(&self, req: &PrPollRequest) -> PluginResult<PrPollResponse> {
        let mode = self.mode.lock().unwrap().clone();
        let (checks_green, review_status, checks_summary) = match mode {
            PendingCiMergeMode::SoloPending => (
                Some(false),
                Some(PrReviewStatus::None),
                Some(PrChecksSummary {
                    passed: 1,
                    failed: 0,
                    pending: 1,
                    total: 2,
                }),
            ),
            PendingCiMergeMode::SoloFailed => (
                Some(false),
                Some(PrReviewStatus::None),
                Some(PrChecksSummary {
                    passed: 1,
                    failed: 1,
                    pending: 0,
                    total: 2,
                }),
            ),
            PendingCiMergeMode::SoloUnverifiable => (Some(false), Some(PrReviewStatus::None), None),
            PendingCiMergeMode::StrictApprovedPendingWithComment => (
                Some(false),
                Some(PrReviewStatus::Approved),
                Some(PrChecksSummary {
                    passed: 1,
                    failed: 0,
                    pending: 1,
                    total: 2,
                }),
            ),
            PendingCiMergeMode::StrictApprovedGreenReplayOnly
            | PendingCiMergeMode::Remote { approved: true, .. } => (
                Some(true),
                Some(PrReviewStatus::Approved),
                Some(PrChecksSummary {
                    passed: 2,
                    failed: 0,
                    pending: 0,
                    total: 2,
                }),
            ),
            PendingCiMergeMode::StrictApprovedFailed
            | PendingCiMergeMode::Remote {
                approved: false, ..
            } => (
                Some(false),
                Some(PrReviewStatus::Approved),
                Some(PrChecksSummary {
                    passed: 1,
                    failed: 1,
                    pending: 0,
                    total: 2,
                }),
            ),
        };
        let (head, merge, state, base) = match &mode {
            PendingCiMergeMode::Remote {
                head,
                merge,
                state,
                base,
                ..
            } => (head.as_str(), merge.as_str(), *state, base.as_str()),
            _ => (
                "13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52",
                "4c22af2f3736c3ae80633ba417ca894e1ad6cf08",
                ChangePrState::Merged,
                "main",
            ),
        };
        let merged_ev = ExternalEvent::PrMerged {
            change_id: req.change_id.clone(),
            repo_id: req.repo_id.clone(),
            pr_number: req.pr_number,
            external_event_id: format!("merged-{}", req.pr_number),
            merged_by: Some("operator".into()),
            merged_into_branch: base.into(),
            merge_commit_sha: merge.into(),
            ts_ms: 1_798_825_415_000,
        };
        let events = match mode {
            // P2: Emit a competing PrReviewComment alongside deferred PrMerged on Poll #1 to verify
            // `deferred_merged_pr_ids` suppresses spurious review backtracks on already-merged PRs!
            PendingCiMergeMode::StrictApprovedPendingWithComment => vec![
                merged_ev,
                ExternalEvent::PrReviewComment {
                    change_id: req.change_id.clone(),
                    repo_id: req.repo_id.clone(),
                    pr_number: req.pr_number,
                    external_event_id: format!("comment-after-merge-{}", req.pr_number),
                    author: "reviewer".into(),
                    body: "post-merge note".into(),
                    path: None,
                    line: None,
                    comment_url: None,
                    head_sha: "13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52".into(),
                    ts_ms: 1_798_825_420_000,
                },
            ],
            // P2: Return ZERO new events on Poll #2 so advancing to Merged MUST come strictly from
            // durable replay of the unconsumed PrMerged ledger entry!
            PendingCiMergeMode::StrictApprovedGreenReplayOnly => vec![],
            _ => vec![merged_ev],
        };
        Ok(PrPollResponse {
            mergeable_state: None,
            events,
            next_cursor_json: "{}".into(),
            live_head_sha: Some(head.into()),
            live_base_branch: Some(base.into()),
            live_state: Some(state),
            approved_and_green_for_head_and_base: checks_green.unwrap_or(false),
            pr_title: Some("Hybrid merge test PR".into()),
            checks_summary,
            checks_green,
            review_status,
        })
    }

    async fn retarget_base(&self, _req: &PrRetargetBaseRequest) -> PluginResult<()> {
        Ok(())
    }

    async fn merge_pr(&self, _req: &PrMergeRequest) -> PluginResult<PrMergeResponse> {
        Ok(PrMergeResponse {
            merged: true,
            already_merged_externally: true,
            pending: false,
            merge_commit_sha: Some("4c22af2f3736c3ae80633ba417ca894e1ad6cf08".into()),
            merged_into_branch: Some("main".into()),
            head_sha: Some("13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52".into()),
        })
    }
}

#[tokio::test]
async fn hybrid_external_merge_handles_pending_ci_under_solo_and_require_approved_policies() {
    exercise_external_merge(MergeScenario::Policy).await;
}

#[tokio::test]
async fn pure_update_advances_but_direct_push_requires_audited_external_merge_acceptance() {
    exercise_external_merge(MergeScenario::HeadDrift).await;
}

#[tokio::test]
async fn external_merge_recovers_three_stacked_waits_parent_first() {
    exercise_external_merge(MergeScenario::Stack).await;
}

enum MergeScenario {
    Policy,
    HeadDrift,
    Stack,
}

async fn exercise_external_merge(scenario: MergeScenario) {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-hybrid-merge-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo");
    let mem_dir = tmp.join("memory");
    let work_dir = tmp.join("work");
    std::fs::create_dir_all(&repo_dir).unwrap();
    std::fs::create_dir_all(&mem_dir).unwrap();
    std::fs::create_dir_all(&work_dir).unwrap();
    init_git_repo(&repo_dir);

    let mode = Arc::new(Mutex::new(PendingCiMergeMode::SoloPending));
    let plugin: Arc<dyn PrSensorPlugin> = Arc::new(PendingCiMergePlugin { mode: mode.clone() });
    let state = AppState::new_with_pr_plugin(
        FactoryStore::open_in_memory().unwrap(),
        Arc::new(LocalTransport::local()),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        work_dir.clone(),
        false,
        Some(plugin),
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
                        "slug": "hybrid-proj",
                        "name": "Hybrid Proj",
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
    let created: CreateProjectResponse = json_body(create_resp).await;
    let repo_id = created.repositories[0].id.clone();

    let setup_wait_run = |title: &str, pr_num: u32, policy: RepoApprovalPolicy| {
        let state = state.clone();
        let app = app.clone();
        let proj_id = created.project.id.clone();
        let repo_id = repo_id.clone();
        let repo_dir = repo_dir.clone();
        let title = title.to_string();
        async move {
            {
                let s = state.store.lock().unwrap();
                let mut repo = s
                    .list_repositories()
                    .unwrap()
                    .into_iter()
                    .find(|r| r.id == repo_id)
                    .unwrap();
                repo.approval_policy = policy;
                s.upsert_repository(&repo).unwrap();
            }
            let r_start = app
                .oneshot(
                    Request::post("/api/requirements/start")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "project_id": proj_id,
                                "title": title,
                                "description": "Hybrid external merge test",
                                "target_repo_ids": [repo_id],
                                "workflow_id": "feature-sdlc-v2"
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(r_start.status(), StatusCode::OK);
            let started: StartRequirementResponse = json_body(r_start).await;
            let now_ms = chrono::Utc::now().timestamp_millis();
            let plan_id = format!("plan-{}", uuid::Uuid::new_v4().simple());
            let ch_id = format!("ch-{}", uuid::Uuid::new_v4().simple());
            let wait_att_id = format!("att-wait-{}", uuid::Uuid::new_v4().simple());
            let wait_id = format!("wait-{}", uuid::Uuid::new_v4().simple());
            let pr_id = format!("pr-{}", uuid::Uuid::new_v4().simple());
            {
                let s = state.store.lock().unwrap();
                let mut run = s
                    .list_runs()
                    .unwrap()
                    .into_iter()
                    .find(|r| r.id == started.run_id)
                    .unwrap();
                run.status = RunStatus::WaitingForExternal;
                run.current_stage = "pr_review_wait".into();
                s.upsert_run(&run).unwrap();
                s.upsert_plan(&Plan {
                    id: plan_id.clone(),
                    run_id: started.run_id.clone(),
                    version: 1,
                    implicit: false,
                    status: PlanStatus::Active,
                    summary: "Plan".into(),
                    plan_yaml: "plan_version: 1\nsummary: 1-change\nchanges:\n  - id: ch-1\n    title: Change 1\n    target_repos: [app]\n".into(),
                    delivery_override_json: None,
                    created_at_ms: now_ms,
                    approved_at_ms: Some(now_ms),
                })
                .unwrap();
                let ch_ws = RequirementWorkspace::new(
                    repo_dir.to_string_lossy().into_owned(),
                    vec![RepoWorktree {
                        repo_id: repo_id.clone(),
                        slug: "app".into(),
                        path: repo_dir.to_string_lossy().into_owned(),
                        branch: format!("factory/ch-{pr_num}"),
                        base_ref: "main".into(),
                    }],
                )
                .unwrap();
                s.upsert_change(&Change {
                    id: ch_id.clone(),
                    plan_id: plan_id.clone(),
                    run_id: started.run_id.clone(),
                    slug: "ch-1".into(),
                    title: "Change 1".into(),
                    depends_on: vec![],
                    target_repos: vec![repo_id.clone()],
                    acceptance_criteria: vec![],
                    workspace: ch_ws,
                    branch_strategy: BranchStrategy::RebaseOnMain,
                    status: ChangeStatus::WaitingForExternal,
                    current_stage: Some("pr_review_wait".into()),
                    review_cycle_count: 0,
                    created_at_ms: now_ms,
                    updated_at_ms: now_ms,
                    merged_at_ms: None,
                })
                .unwrap();
                s.upsert_change_repo_pr(&ChangeRepoPr {
                    id: pr_id.clone(),
                    run_id: started.run_id.clone(),
                    plan_id: plan_id.clone(),
                    change_id: ch_id.clone(),
                    repo_id: repo_id.clone(),
                    repo_slug: "app".into(),
                    delivery_mode: Default::default(),
                    branch: format!("factory/ch-{pr_num}"),
                    base_branch: "main".into(),
                    merge_order: 0,
                    pr_number: Some(pr_num),
                    pr_url: Some(format!("https://git.example.org/org/app/pull/{pr_num}")),
                    pr_title: Some("Test PR".into()),
                    checks_summary: None,
                    mergeable_state: None,
                    last_polled_at_ms: None,
                    last_poll_error: None,
                    expected_head_sha: Some("13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52".into()),
                    remote_head_sha: Some("13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52".into()),
                    pre_push_remote_sha: None,
                    pending_push_head_sha: None,
                    parent_change_id: None,
                    branch_point_sha: None,
                    restack_state: RestackState::Idle,
                    merge_commit_sha: None,
                    state: ChangePrState::Open,
                    cursor_json: "{}".into(),
                    hidden_at_ms: None,
                    updated_at_ms: now_ms,
                })
                .unwrap();
                s.upsert_stage_attempt(&StageAttempt {
                    id: wait_att_id.clone(),
                    run_id: started.run_id.clone(),
                    stage_id: "pr_review_wait".into(),
                    stage_label: Some("Waiting on PR Review".into()),
                    stage_kind: StageKind::Wait,
                    board_column: SemanticBoardColumn::PrAndMerge,
                    change_id: Some(ch_id.clone()),
                    attempt_no: 1,
                    parent_attempt_id: None,
                    node_id: None,
                    persona_id: None,
                    harness_id: None,
                    last_event_offset: 0,
                    status: StageAttemptStatus::WaitingForExternal,
                    verdict: None,
                    outcome_transition: None,
                    transition_reason: None,
                    intervention_reason: None,
                    mux_handle: None,
                    started_at_ms: now_ms,
                    ended_at_ms: None,
                })
                .unwrap();
                s.upsert_external_wait(&ExternalWait {
                    id: wait_id.clone(),
                    run_id: started.run_id.clone(),
                    attempt_id: wait_att_id.clone(),
                    plugin_id: "pr-sensor".into(),
                    status: ExternalWaitStatus::Pending,
                    sensor_config_json: r#"{"poll_interval_secs":0}"#.into(),
                    created_at_ms: now_ms,
                    resolved_at_ms: None,
                    consumed_at_ms: None,
                })
                .unwrap();
            }
            (started.run_id, ch_id, wait_id, now_ms)
        }
    };

    if matches!(scenario, MergeScenario::Stack) {
        let (run, root, _, now) =
            setup_wait_run("stack", 1, RepoApprovalPolicy::AllowGreenWithoutReviewRule).await;
        let ids = [root.clone(), "ch-middle".into(), "ch-leaf".into()];
        let key = format!("control/restack_target_base/{repo_id}");
        let mut pr = state
            .store
            .lock()
            .unwrap()
            .list_change_repo_prs(Some(&root))
            .unwrap()
            .remove(0);
        pr.restack_state = RestackState::PushedPendingRetarget;
        pr.pre_push_remote_sha = Some("abc1234".into());
        pr.pending_push_head_sha.clone_from(&pr.expected_head_sha);
        state
            .store
            .lock()
            .unwrap()
            .upsert_change_repo_pr(&pr)
            .unwrap();
        state
            .engine
            .poll_external_waits_for_run(&state.store, &run, now)
            .await
            .unwrap();
        {
            let s = state.store.lock().unwrap();
            let mut change = s.list_changes(Some(&run), None).unwrap().remove(0);
            assert_eq!(change.status, ChangeStatus::NeedsIntervention);
            let mut attempt = s
                .list_stage_attempts(Some(&run))
                .unwrap()
                .into_iter()
                .find(|a| a.change_id.as_ref() == Some(&root))
                .unwrap();
            s.upsert_task_memory_entry(&TaskMemoryEntry {
                id: "checkpoint".into(),
                run_id: run.clone(),
                change_id: Some(root.clone()),
                scope_kind: TaskMemoryScopeKind::Change,
                mem_key: key.clone(),
                revision: 1,
                content: "main".into(),
                content_sha256: "checkpoint".into(),
                updated_at_ms: now,
            })
            .unwrap();
            // Children were parked while their parents were still Open. Their historical
            // reasons must not override the current, successfully integrated parent rows.
            let mut child = pr.clone();
            for i in 1..=2 {
                let n = i + 1;
                change.id.clone_from(&ids[i]);
                change.slug = format!("ch-{n}");
                change.branch_strategy = BranchStrategy::Stacked;
                change.depends_on = vec![ids[i - 1].clone()];
                s.upsert_change(&change).unwrap();
                child.id = format!("pr-{n}");
                child.change_id.clone_from(&ids[i]);
                child.parent_change_id = Some(ids[i - 1].clone());
                child.pr_number = Some(n as u32);
                child.branch = format!("factory/ch-{n}");
                child.pr_url = Some(format!("https://git.example.org/org/app/pull/{n}"));
                child.restack_state = if i == 1 {
                    RestackState::Pending
                } else {
                    RestackState::Idle
                };
                s.upsert_change_repo_pr(&child).unwrap();
                attempt.id = format!("att-{n}");
                attempt.change_id = Some(ids[i].clone());
                attempt.started_at_ms += 1;
                attempt.intervention_reason = Some(format!(
                    "PR #{n} for repo `app` merged into `main` (expected `main`, parent_state=Some(Open), restack={:?}, live_head=`{}`, approved_green=true)",
                    child.restack_state,
                    child.remote_head_sha.as_ref().unwrap()
                ));
                s.upsert_stage_attempt(&attempt).unwrap();
            }
        }
        let post = |action: &str, id: Option<&str>| {
            let mut body = serde_json::json!({"action": action});
            if let Some(id) = id {
                body["change_id"] = id.into();
            }
            app.clone().oneshot(
                Request::post(format!("/api/runs/{run}/intervene"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
        };
        let accept = "accept_external_merge";
        for (action, id, status) in [
            ("abort", root.as_str(), StatusCode::BAD_REQUEST),
            (accept, "../bad", StatusCode::BAD_REQUEST),
            (accept, "absent", StatusCode::CONFLICT),
            (accept, &ids[1], StatusCode::CONFLICT),
            (accept, &ids[2], StatusCode::CONFLICT),
        ] {
            assert_eq!(post(action, Some(id)).await.unwrap().status(), status);
        }
        for blocked in [
            RestackState::Conflict,
            RestackState::RebasedPendingPush,
            RestackState::Pending,
            RestackState::Idle,
        ] {
            pr.restack_state = blocked;
            state
                .store
                .lock()
                .unwrap()
                .upsert_change_repo_pr(&pr)
                .unwrap();
            assert_eq!(
                post(accept, None).await.unwrap().status(),
                StatusCode::CONFLICT
            );
        }
        pr.restack_state = RestackState::PushedPendingRetarget;
        state
            .store
            .lock()
            .unwrap()
            .upsert_change_repo_pr(&pr)
            .unwrap();
        for (i, id) in ids.iter().enumerate() {
            let resp = post(accept, (i == 1).then_some(id.as_str())).await.unwrap();
            let status = resp.status();
            let result: serde_json::Value = json_body(resp).await;
            assert_eq!(status, StatusCode::OK, "{result}");
            let s = state.store.lock().unwrap();
            let saved = s.list_change_repo_prs(Some(id)).unwrap().remove(0);
            assert_eq!(saved.state, ChangePrState::Merged, "{result}");
            assert_eq!(saved.restack_state, RestackState::Idle);
            assert!(saved.pending_push_head_sha.is_none() && saved.pre_push_remote_sha.is_none());
            assert!(
                !s.list_task_memory_entries(&run, Some(id))
                    .unwrap()
                    .iter()
                    .any(|e| e.mem_key == key)
            );
            assert_eq!(s.list_run_comments(Some(&run)).unwrap().len(), i + 1);
            assert!(
                s.list_operator_audit(Some(&run))
                    .unwrap()
                    .iter()
                    .any(|a| a.outcome == "success"
                        && a.attempt_id.as_deref() == result["attempt_id"].as_str())
            );
        }
        let _ = std::fs::remove_dir_all(&tmp);
        return;
    }

    if matches!(scenario, MergeScenario::HeadDrift) {
        // Real integration commits: automatic branch update versus a direct unreviewed push.
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&repo_dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        git(&["remote", "add", "origin", "."]);
        for (number, prior_state) in [
            (120, None),
            (121, Some(ChangePrState::ChecksFailed)),
            (122, Some(ChangePrState::ChangesRequested)),
            (123, Some(ChangePrState::Open)),
        ] {
            let extra = prior_state.is_some();
            let branch = format!("factory/ch-{number}");
            git(&["checkout", "-b", &branch]);
            git(&["commit", "--allow-empty", "-m", "reviewed"]);
            let expected = git(&["rev-parse", "HEAD"]);
            git(&["checkout", "main"]);
            git(&["commit", "--allow-empty", "-m", "main update"]);
            git(&["checkout", &branch]);
            git(&["merge", "--no-edit", "main"]);
            if extra {
                git(&["commit", "--allow-empty", "-m", "extra"]);
            }
            let head = git(&["rev-parse", "HEAD"]);
            git(&["checkout", "main"]);
            git(&["merge", "--no-ff", "--no-edit", &branch]);
            let merge = git(&["rev-parse", "HEAD"]);
            let green = |state, base: &str, sha: &str| PendingCiMergeMode::Remote {
                approved: true,
                head: head.clone(),
                merge: sha.into(),
                state,
                base: base.into(),
            };
            *mode.lock().unwrap() = green(ChangePrState::Merged, "main", &merge);
            let (run, ch, _, _) =
                setup_wait_run(&branch, number, RepoApprovalPolicy::RequireApproved).await;
            let pr = || {
                state
                    .store
                    .lock()
                    .unwrap()
                    .list_change_repo_prs(Some(&ch))
                    .unwrap()
                    .remove(0)
            };
            let mut row = pr();
            if let Some(prior) = prior_state {
                row.state = prior;
            }
            if number == 123 {
                row.restack_state = RestackState::PushedPendingRetarget;
            }
            row.expected_head_sha = Some(expected.clone());
            row.remote_head_sha = Some(expected.clone());
            state
                .store
                .lock()
                .unwrap()
                .upsert_change_repo_pr(&row)
                .unwrap();
            state
                .engine
                .poll_external_waits_for_run(
                    &state.store,
                    &run,
                    chrono::Utc::now().timestamp_millis(),
                )
                .await
                .unwrap();
            if let Some(prior) = prior_state {
                assert_eq!(pr().state, prior);
                let accept = || {
                    app.clone().oneshot(
                        Request::post(format!("/api/runs/{run}/intervene"))
                            .header("content-type", "application/json")
                            .body(Body::from(
                                r#"{"action":"accept_external_merge","note":"  Reviewed fix  "}"#,
                            ))
                            .unwrap(),
                    )
                };
                let mut change = state
                    .store
                    .lock()
                    .unwrap()
                    .list_changes(Some(&run), None)
                    .unwrap()
                    .remove(0);
                assert_eq!(change.status, ChangeStatus::NeedsIntervention);
                change.status = ChangeStatus::PausedForTakeover;
                state.store.lock().unwrap().upsert_change(&change).unwrap();
                assert_eq!(accept().await.unwrap().status(), StatusCode::CONFLICT);
                change.status = ChangeStatus::NeedsIntervention;
                state.store.lock().unwrap().upsert_change(&change).unwrap();
                for invalid in [
                    PendingCiMergeMode::Remote {
                        approved: false,
                        state: ChangePrState::Merged,
                        base: "main".into(),
                        head: head.clone(),
                        merge: merge.clone(),
                    },
                    green(ChangePrState::Open, "main", &merge),
                    green(ChangePrState::Merged, "other", &merge),
                    green(ChangePrState::Merged, "main", " "),
                ] {
                    *mode.lock().unwrap() = invalid;
                    assert_eq!(accept().await.unwrap().status(), StatusCode::CONFLICT);
                    assert_eq!(pr().expected_head_sha.as_ref(), Some(&expected));
                }
                *mode.lock().unwrap() = green(ChangePrState::Merged, "main", &merge);
                // A missing audit row fails inside the transaction, after the new
                // wait, head and comment writes. All must roll back together.
                assert!(
                    state
                        .engine
                        .intervene_run_audited(
                            &state.store,
                            &run,
                            Some("missing"),
                            InterveneAction::AcceptExternalMerge,
                            None,
                            None,
                            None,
                            None,
                            None
                        )
                        .await
                        .is_err()
                );
                assert_eq!(pr().expected_head_sha.as_ref(), Some(&expected));
                assert_eq!(pr().state, prior);
                assert_eq!(pr().restack_state, row.restack_state);
                {
                    let s = state.store.lock().unwrap();
                    assert!(s.list_run_comments(Some(&run)).unwrap().is_empty());
                    assert!(s.list_external_waits(Some(&run), true).unwrap().is_empty());
                    assert_eq!(
                        s.list_operator_audit(Some(&run))
                            .unwrap()
                            .iter()
                            .filter(|a| a.action == "intervene:accept_external_merge"
                                && a.outcome == "rejected")
                            .count(),
                        5
                    );
                }
                let resp = accept().await.unwrap();
                let status = resp.status();
                let result: serde_json::Value = json_body(resp).await;
                assert_eq!(status, StatusCode::OK, "{result}");
                let s = state.store.lock().unwrap();
                assert!(s.list_run_comments(Some(&run)).unwrap().iter().any(|c| {
                    c.body.contains(&expected)
                        && c.body.contains(&head)
                        && c.body.ends_with("\nReviewed fix")
                }));
                let audit = s.list_operator_audit(Some(&run)).unwrap();
                assert!(
                    audit
                        .iter()
                        .any(|a| a.action == "intervene:accept_external_merge"
                            && a.outcome == "success"
                            && a.attempt_id.as_deref() == result["attempt_id"].as_str())
                );
                assert!(
                    s.list_stage_attempts(Some(&run))
                        .unwrap()
                        .iter()
                        .any(|a| a.id == result["attempt_id"] && a.attempt_no == 2)
                );
            }
            assert_eq!(pr().expected_head_sha, Some(head));
            assert_eq!(
                state
                    .store
                    .lock()
                    .unwrap()
                    .list_changes(Some(&run), None)
                    .unwrap()[0]
                    .status,
                ChangeStatus::Merged
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
        return;
    }

    // 1. Solo (`AllowGreenWithoutReviewRule`) + external merge while CI is IN_PROGRESS (`pending: 1, failed: 0`)
    //    -> MUST immediately accept the human merge with ZERO NeedsIntervention!
    *mode.lock().unwrap() = PendingCiMergeMode::SoloPending;
    let (run1, ch1, _, t1) = setup_wait_run(
        "Solo pending CI",
        100,
        RepoApprovalPolicy::AllowGreenWithoutReviewRule,
    )
    .await;
    state
        .engine
        .poll_external_waits_for_run(&state.store, &run1, t1 + 1000)
        .await
        .unwrap();
    {
        let s = state.store.lock().unwrap();
        let ch = s
            .list_changes(Some(&run1), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch1)
            .unwrap();
        assert_eq!(
            ch.status,
            ChangeStatus::Merged,
            "Solo policy MUST honor human external merge into default_branch even while CI is IN_PROGRESS"
        );
    }

    // 2. Solo (`AllowGreenWithoutReviewRule`) + external merge with ACTUAL failed CI (`failed: 1`)
    //    -> MUST still fail closed to NeedsIntervention!
    *mode.lock().unwrap() = PendingCiMergeMode::SoloFailed;
    let (run2, ch2, _, t2) = setup_wait_run(
        "Solo failed CI",
        101,
        RepoApprovalPolicy::AllowGreenWithoutReviewRule,
    )
    .await;
    state
        .engine
        .poll_external_waits_for_run(&state.store, &run2, t2 + 1000)
        .await
        .unwrap();
    {
        let s = state.store.lock().unwrap();
        let ch = s
            .list_changes(Some(&run2), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch2)
            .unwrap();
        assert_eq!(ch.status, ChangeStatus::NeedsIntervention);
    }

    // 2b. P1/P2 Solo (`AllowGreenWithoutReviewRule`) + unverifiable checks (`checks_summary: None, checks_green: false`)
    //     on a PR that previously had a green checks_summary -> MUST fail closed to NeedsIntervention
    //     AND clear the stale persisted green `checks_summary` in SQLite!
    *mode.lock().unwrap() = PendingCiMergeMode::SoloUnverifiable;
    let (run2b, ch2b, _, t2b) = setup_wait_run(
        "Solo unverifiable CI",
        104,
        RepoApprovalPolicy::AllowGreenWithoutReviewRule,
    )
    .await;
    {
        let s = state.store.lock().unwrap();
        let mut pr = s.list_change_repo_prs(Some(&ch2b)).unwrap().remove(0);
        pr.checks_summary = Some(PrChecksSummary {
            passed: 2,
            failed: 0,
            pending: 0,
            total: 2,
        });
        s.upsert_change_repo_pr(&pr).unwrap();
    }
    state
        .engine
        .poll_external_waits_for_run(&state.store, &run2b, t2b + 1000)
        .await
        .unwrap();
    {
        let s = state.store.lock().unwrap();
        let ch = s
            .list_changes(Some(&run2b), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch2b)
            .unwrap();
        assert_eq!(
            ch.status,
            ChangeStatus::NeedsIntervention,
            "unverifiable checks (checks_summary: None) MUST fail closed even under Solo policy"
        );
        let pr_after = s.list_change_repo_prs(Some(&ch2b)).unwrap().remove(0);
        assert_eq!(
            pr_after.checks_summary, None,
            "P2: explicitly unverifiable poll MUST clear stale green checks_summary in SQLite"
        );
    }

    // 3. Strict (`RequireApproved`) + Approved + external merge while CI is IN_PROGRESS (`pending: 1, failed: 0`)
    //    AND a competing PrReviewComment arrives:
    //    -> Poll #1 MUST suppress the review comment, keep ExternalWait Pending (`WaitingForExternal`),
    //       and keep PrMerged unconsumed in the ledger;
    //    -> Poll #2 returns green CI with EMPTY `events: []` -> MUST advance to `Merged` strictly via ledger replay!
    *mode.lock().unwrap() = PendingCiMergeMode::StrictApprovedPendingWithComment;
    let (run3, ch3, wait3, t3) = setup_wait_run(
        "Strict pending CI",
        102,
        RepoApprovalPolicy::RequireApproved,
    )
    .await;
    state
        .engine
        .poll_external_waits_for_run(&state.store, &run3, t3 + 1000)
        .await
        .unwrap();
    {
        let s = state.store.lock().unwrap();
        let run = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run3)
            .unwrap();
        assert_eq!(
            run.status,
            RunStatus::WaitingForExternal,
            "RequireApproved + pending CI on merged PR MUST suppress review comment & keep waiting"
        );
        let wait = s
            .list_external_waits(Some(&run3), false)
            .unwrap()
            .into_iter()
            .find(|w| w.id == wait3)
            .unwrap();
        assert_eq!(wait.status, ExternalWaitStatus::Pending);
        let unconsumed = s
            .list_unconsumed_external_events_for_pr("pr-sensor", &repo_id, 102)
            .unwrap();
        assert!(
            unconsumed
                .iter()
                .any(|e| e.external_event_id == "merged-102"),
            "deferred PrMerged ledger entry MUST remain unconsumed for replay"
        );
    }
    *mode.lock().unwrap() = PendingCiMergeMode::StrictApprovedGreenReplayOnly;
    state
        .engine
        .poll_external_waits_for_run(&state.store, &run3, t3 + 120_000)
        .await
        .unwrap();
    {
        let s = state.store.lock().unwrap();
        let ch = s
            .list_changes(Some(&run3), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch3)
            .unwrap();
        assert_eq!(
            ch.status,
            ChangeStatus::Merged,
            "once pending CI turns green under RequireApproved, deferred PrMerged must advance via ledger replay!"
        );
    }

    // 4. Strict (`RequireApproved`) + Approved + pending -> CI finishes FAILED -> escalates cleanly!
    *mode.lock().unwrap() = PendingCiMergeMode::StrictApprovedPendingWithComment;
    let (run4, ch4, _, t4) = setup_wait_run(
        "Strict pending then failed",
        103,
        RepoApprovalPolicy::RequireApproved,
    )
    .await;
    state
        .engine
        .poll_external_waits_for_run(&state.store, &run4, t4 + 1000)
        .await
        .unwrap();
    *mode.lock().unwrap() = PendingCiMergeMode::StrictApprovedFailed;
    state
        .engine
        .poll_external_waits_for_run(&state.store, &run4, t4 + 120_000)
        .await
        .unwrap();
    {
        let s = state.store.lock().unwrap();
        let ch = s
            .list_changes(Some(&run4), None)
            .unwrap()
            .into_iter()
            .find(|c| c.id == ch4)
            .unwrap();
        assert_eq!(ch.status, ChangeStatus::NeedsIntervention);
    }

    // 5. P1 End-to-End GitHub Plugin Rollup Verification: invoke real `factory-plugin-github.mjs`
    //    with a stub `gh` returning (a) unrecognized COMPLETED conclusion + genuinely IN_PROGRESS check,
    //    and (b) malformed check entry -> BOTH MUST return `checks_green: false` AND `checks_summary: null`!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let fake_bin = tmp.join("fake-gh-bin");
        std::fs::create_dir_all(&fake_bin).unwrap();
        let fake_gh = fake_bin.join("gh");
        std::fs::write(
            &fake_gh,
            r#"#!/bin/sh
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  if [ "$FAKE_GH_CASE" = "unknown_mixed" ]; then
    cat <<'JSON'
{"number":105,"title":"Unknown Mixed","state":"MERGED","headRefOid":"13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52","baseRefName":"main","reviewDecision":"","mergeCommit":{"oid":"4c22af2f3736c3ae80633ba417ca894e1ad6cf08"},"mergedAt":"2027-01-01T17:43:35Z","mergedBy":{"login":"op"},"reviews":[],"comments":[],"statusCheckRollup":[{"name":"ci-pending","status":"IN_PROGRESS","conclusion":""},{"name":"weird-check","status":"COMPLETED","conclusion":"UNRECOGNIZED"}]}
JSON
  elif [ "$FAKE_GH_CASE" = "contradictory_pending" ]; then
    cat <<'JSON'
{"number":107,"title":"Contradictory","state":"MERGED","headRefOid":"13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52","baseRefName":"main","reviewDecision":"","mergeCommit":{"oid":"4c22af2f3736c3ae80633ba417ca894e1ad6cf08"},"mergedAt":"2027-01-01T17:43:35Z","mergedBy":{"login":"op"},"reviews":[],"comments":[],"statusCheckRollup":[{"name":"weird-in-progress","status":"IN_PROGRESS","conclusion":"UNRECOGNIZED"}]}
JSON
  elif [ "$FAKE_GH_CASE" = "contradictory_cancelled" ]; then
    cat <<'JSON'
{"number":108,"title":"Contradictory Cancelled","state":"MERGED","headRefOid":"13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52","baseRefName":"main","reviewDecision":"","mergeCommit":{"oid":"4c22af2f3736c3ae80633ba417ca894e1ad6cf08"},"mergedAt":"2027-01-01T17:43:35Z","mergedBy":{"login":"op"},"reviews":[],"comments":[],"statusCheckRollup":[{"name":"cancelled-in-progress","status":"IN_PROGRESS","conclusion":"CANCELLED"}]}
JSON
  elif [ "$FAKE_GH_CASE" = "contradictory_completed_pending" ]; then
    cat <<'JSON'
{"number":109,"title":"Completed Pending","state":"MERGED","headRefOid":"13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52","baseRefName":"main","reviewDecision":"","mergeCommit":{"oid":"4c22af2f3736c3ae80633ba417ca894e1ad6cf08"},"mergedAt":"2027-01-01T17:43:35Z","mergedBy":{"login":"op"},"reviews":[],"comments":[],"statusCheckRollup":[{"name":"completed-pending","status":"COMPLETED","conclusion":"PENDING"}]}
JSON
  elif [ "$FAKE_GH_CASE" = "unknown_status" ]; then
    cat <<'JSON'
{"number":110,"title":"Unknown Status","state":"MERGED","headRefOid":"13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52","baseRefName":"main","reviewDecision":"","mergeCommit":{"oid":"4c22af2f3736c3ae80633ba417ca894e1ad6cf08"},"mergedAt":"2027-01-01T17:43:35Z","mergedBy":{"login":"op"},"reviews":[],"comments":[],"statusCheckRollup":[{"name":"mystery-status","status":"MYSTERY","conclusion":"SUCCESS"}]}
JSON
  elif [ "$FAKE_GH_CASE" = "malformed_field_type" ]; then
    cat <<'JSON'
{"number":111,"title":"Malformed Field Type","state":"MERGED","headRefOid":"13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52","baseRefName":"main","reviewDecision":"","mergeCommit":{"oid":"4c22af2f3736c3ae80633ba417ca894e1ad6cf08"},"mergedAt":"2027-01-01T17:43:35Z","mergedBy":{"login":"op"},"reviews":[],"comments":[],"statusCheckRollup":[{"name":"bad-bool-conclusion","status":"IN_PROGRESS","conclusion":false}]}
JSON
  elif [ "$FAKE_GH_CASE" = "conflicting_conclusion_state" ]; then
    cat <<'JSON'
{"number":112,"title":"Conflicting Conclusion State","state":"MERGED","headRefOid":"13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52","baseRefName":"main","reviewDecision":"","mergeCommit":{"oid":"4c22af2f3736c3ae80633ba417ca894e1ad6cf08"},"mergedAt":"2027-01-01T17:43:35Z","mergedBy":{"login":"op"},"reviews":[],"comments":[],"statusCheckRollup":[{"name":"conflicting-fields","status":"IN_PROGRESS","conclusion":"PENDING","state":"FAILURE"}]}
JSON
  else
    cat <<'JSON'
{"number":106,"title":"Malformed","state":"MERGED","headRefOid":"13a9413b5d5b4ff3cc0c29f9d5af5fad087c9b52","baseRefName":"main","reviewDecision":"","mergeCommit":{"oid":"4c22af2f3736c3ae80633ba417ca894e1ad6cf08"},"mergedAt":"2027-01-01T17:43:35Z","mergedBy":{"login":"op"},"reviews":[],"comments":[],"statusCheckRollup":[null,{"name":"ci-pending","status":"IN_PROGRESS","conclusion":""}]}
JSON
  fi
  exit 0
fi
echo "[]"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plugin_script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/factory-plugin-github/factory-plugin-github.mjs");
        let orig_path = std::env::var("PATH").unwrap_or_default();
        let merged_path = format!("{}:{orig_path}", fake_bin.display());
        for case_name in [
            "unknown_mixed",
            "malformed",
            "contradictory_pending",
            "contradictory_cancelled",
            "contradictory_completed_pending",
            "unknown_status",
            "malformed_field_type",
            "conflicting_conclusion_state",
        ] {
            let mut child = std::process::Command::new("node")
                .arg(&plugin_script)
                .env("PATH", &merged_path)
                .env("FAKE_GH_CASE", case_name)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            {
                use std::io::Write;
                let stdin = child.stdin.as_mut().unwrap();
                writeln!(
                    stdin,
                    "{}",
                    serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "pr.poll",
                        "params": {
                            "change_id": "ch-1",
                            "repo_id": "repo-1",
                            "repo_path": repo_dir.to_string_lossy(),
                            "pr_number": 105,
                            "cursor_json": "{}"
                        }
                    })
                )
                .unwrap();
            }
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "case {case_name} failed: {out:?}");
            let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let res = &parsed["result"];
            assert_eq!(
                res["checks_green"],
                serde_json::json!(false),
                "case {case_name}"
            );
            assert!(
                res["checks_summary"].is_null(),
                "P1: case {case_name} MUST emit null checks_summary when any check is unverifiable: {res}"
            );
        }
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
