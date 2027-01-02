use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use factory_domain::*;
use factory_engine::{FactoryEngine, WorktreeManager};
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use uuid::Uuid;

struct MockMux;

#[async_trait]
impl MultiplexerAdapter for MockMux {
    fn kind(&self) -> MuxKind {
        MuxKind::Rex
    }

    async fn check_available(&self) -> MuxResult<MuxHealth> {
        Ok(MuxHealth {
            kind: MuxKind::Rex,
            available: true,
            version: Some("mock".into()),
            message: None,
        })
    }

    async fn ensure_session(&self, label: &str, _cwd: &str) -> MuxResult<String> {
        Ok(format!("sess-{label}"))
    }

    async fn spawn_block(&self, session_id: &str, _spec: SpawnSpec) -> MuxResult<MuxHandle> {
        Ok(MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: session_id.to_string(),
            session_label: session_id.to_string(),
            window_id: "win-1".to_string(),
            block_id: format!("blk-{}", &Uuid::new_v4().simple().to_string()[..8]),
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
        _client_id: Option<&str>,
        handle: &MuxHandle,
    ) -> MuxResult<FocusOutcome> {
        Ok(FocusOutcome::ManualHint {
            reason: "mock".into(),
            cli_command: format!("rex focus -s {} {}", handle.session_id, handle.block_id),
        })
    }
}

fn init_git_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Factory Test"],
        vec!["config", "user.email", "test@factory.local"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {:?}", out);
    }
    fs::write(dir.join("README.md"), "# test\n").unwrap();
    for args in [vec!["add", "."], vec!["commit", "-m", "init"]] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {:?}", out);
    }
}

const ENQUEUE_WORKFLOW_YAML: &str = r#"id: enqueue-test-v2
version: 2
workflow_family: feature-sdlc
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 2
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
stages:
  - id: enqueue
    label: "Confirm Scope & Repos"
    kind: human
    board_column: intake
    transitions:
      start: discover
      cancel: $cancelled
  - id: discover
    label: "Discover"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    transitions:
      pass: $completed
"#;

#[tokio::test]
async fn rfc006_phase1_lazy_outer_worktree_editable_enqueue_and_safe_cancel() {
    let root = std::env::temp_dir().join(format!(
        "factory-rfc006-p1-lazy-ws-{}-{}",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let _ = fs::remove_dir_all(&root);
    let repo_api = root.join("repos-src/api");
    let repo_web = root.join("repos-src/web");
    let work_root = root.join("work");
    let mem_root = root.join("memory");
    init_git_repo(&repo_api);
    init_git_repo(&repo_web);
    fs::create_dir_all(&work_root).unwrap();
    fs::create_dir_all(&mem_root).unwrap();

    let store = Mutex::new(FactoryStore::open_in_memory().unwrap());
    {
        let s = store.lock().unwrap();
        s.upsert_node(&Node {
            id: NodeId::local(),
            label: "local".into(),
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
                checked_at_ms: 1,
            },
        })
        .unwrap();
        for pid in ["staff-explorer", "careful-implementer", "merge-verifier"] {
            s.upsert_persona(&ResolvedPersona {
                id: pid.into(),
                name: pid.into(),
                role: "test".into(),
                system_instructions: "test".into(),
                models: vec![ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::Low,
                }],
                max_transient_errors_before_failover: 2,
                stage_budget_cap_usd: None,
                skills: vec![],
                extensions: vec!["factory-bridge.ts".into()],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
        }
        s.create_project_with_repositories(
            &Project {
                id: "proj-1".into(),
                slug: "atlas".into(),
                name: "Atlas".into(),
                workflow_id: "enqueue-test-v2".into(),
                memory_root: mem_root.to_string_lossy().into_owned(),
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
            },
            &[
                Repository {
                    id: "repo-api".into(),
                    project_id: "proj-1".into(),
                    slug: "api".into(),
                    git_url: None,
                    rel_path: None,
                    local_path: repo_api.to_string_lossy().into_owned(),
                    default_branch: "main".into(),
                    arch_role: "api".into(),
                    in_repo_memory_paths: vec![],
                    approval_policy: Default::default(),
                    delivery_mode: Default::default(),
                    pr_plugin_id: None,
                },
                Repository {
                    id: "repo-web".into(),
                    project_id: "proj-1".into(),
                    slug: "web".into(),
                    git_url: None,
                    rel_path: None,
                    local_path: repo_web.to_string_lossy().into_owned(),
                    default_branch: "main".into(),
                    arch_role: "web".into(),
                    in_repo_memory_paths: vec![],
                    approval_policy: Default::default(),
                    delivery_mode: Default::default(),
                    pr_plugin_id: None,
                },
            ],
        )
        .unwrap();
    }

    let transport = Arc::new(LocalTransport::local());
    let engine = FactoryEngine::new(
        transport.clone(),
        Arc::new(MockMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        None,
    );

    // 1. Enqueue a pure `Queued` Requirement with empty `target_repo_ids` (0 runs, 0 worktrees).
    let req_cancel = Requirement {
        ephemeral: false,
        id: "req-cancel-1".into(),
        project_id: "proj-1".into(),
        slug: "cancel-at-enqueue".into(),
        title: "Cancel at enqueue".into(),
        description: "Should cancel safely without worktrees".into(),
        target_repo_ids: vec![],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Queued,
        external_ref: Some(ExternalRequirementRef {
            source_plugin: "mcp".into(),
            external_id: "ext-1".into(),
            external_key: Some("MCP-1".into()),
            external_url: None,
        }),
        work_kind: Default::default(),
        priority: RequirementPriority::Normal,
        labels: vec!["triage".into()],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: 10,
        preferred_workflow_params: Default::default(),
    };
    {
        let s = store.lock().unwrap();
        let (_, deduped, updated) = s
            .enqueue_or_upsert_requirement_atomic(&req_cancel, false)
            .unwrap();
        assert!(!deduped && !updated);
    }

    // Start into `enqueue` human gate -> workspace_materialized MUST be false and ZERO worktree dirs created!
    let started_cancel = engine
        .start_queued_requirement(
            &store,
            "req-cancel-1",
            &StartQueuedRequirementRequest {
                workflow_yaml: Some(ENQUEUE_WORKFLOW_YAML.into()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert!(!started_cancel.run.workspace_materialized);
    assert_eq!(started_cancel.run.workspace.repos.len(), 2);
    assert!(!PathBuf::from(&started_cancel.run.workspace.root).exists());

    // Starting the same Requirement a second time MUST fail cleanly (already Active)!
    assert!(
        engine
            .start_queued_requirement(
                &store,
                "req-cancel-1",
                &StartQueuedRequirementRequest {
                    workflow_yaml: Some(ENQUEUE_WORKFLOW_YAML.into()),
                    ..Default::default()
                },
                None,
            )
            .await
            .is_err()
    );

    // Resolve `enqueue` with `cancel` -> Run becomes Cancelled and safe cleanup is a no-op!
    let cancel_gate_id = {
        let s = store.lock().unwrap();
        let g = s
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started_cancel.run.id)
            .unwrap();
        s.resolve_gate(&g.id, &serde_json::json!({ "transition": "cancel" }), 20)
            .unwrap();
        g.id
    };
    engine
        .advance_after_human_stage_decision(&store, &started_cancel.run.id, &cancel_gate_id)
        .await
        .unwrap();
    let cancelled_run = store
        .lock()
        .unwrap()
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == started_cancel.run.id)
        .unwrap();
    assert_eq!(cancelled_run.status, RunStatus::Cancelled);
    assert!(!cancelled_run.workspace_materialized);
    // Safe cleanup on unmaterialized worktree succeeds as no-op!
    WorktreeManager::new(work_root.clone())
        .cleanup_workspace_if_materialized(
            transport.as_ref(),
            &cancelled_run.workspace,
            &[],
            cancelled_run.workspace_materialized,
        )
        .await
        .unwrap();

    // 2. Enqueue a second Requirement, park at `enqueue`, edit `target_repo_ids` -> ONLY `api`
    //    and override `delivery.branch_strategy: stacked`, then transition `start` -> `discover`!
    let req_edit = Requirement {
        ephemeral: false,
        id: "req-edit-2".into(),
        project_id: "proj-1".into(),
        slug: "edit-at-enqueue".into(),
        title: "Edit repos at enqueue".into(),
        description: "Narrow target_repo_ids to api and switch delivery strategy".into(),
        target_repo_ids: vec![],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Queued,
        external_ref: None,
        work_kind: Default::default(),
        priority: RequirementPriority::High,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: 30,
        preferred_workflow_params: Default::default(),
    };
    store.lock().unwrap().upsert_requirement(&req_edit).unwrap();

    let started_edit = engine
        .start_queued_requirement(
            &store,
            "req-edit-2",
            &StartQueuedRequirementRequest {
                workflow_yaml: Some(ENQUEUE_WORKFLOW_YAML.into()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert!(!started_edit.run.workspace_materialized);
    assert_eq!(started_edit.run.workspace.repos.len(), 2);
    assert!(!PathBuf::from(&started_edit.run.workspace.root).exists());

    let stacked_delivery = DeliveryConfig {
        branch_strategy: BranchStrategy::Stacked,
        ..Default::default()
    };
    let edit_gate_id = {
        let s = store.lock().unwrap();
        let g = s
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started_edit.run.id)
            .unwrap();
        s.resolve_gate(
            &g.id,
            &serde_json::json!({
                "transition": "start",
                "target_repo_ids": ["api"],
                "delivery_override": stacked_delivery,
            }),
            40,
        )
        .unwrap();
        g.id
    };
    let outcome = engine
        .advance_after_human_stage_decision(&store, &started_edit.run.id, &edit_gate_id)
        .await
        .unwrap();
    assert!(outcome.launched_attempt.is_some());

    let (updated_run, updated_req) = {
        let s = store.lock().unwrap();
        let r = s
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started_edit.run.id)
            .unwrap();
        let req = s.get_requirement("req-edit-2").unwrap().unwrap();
        (r, req)
    };
    assert!(updated_run.workspace_materialized);
    assert_eq!(updated_req.target_repo_ids, vec!["repo-api".to_string()]);
    assert_eq!(updated_run.workspace.repos.len(), 1);
    assert_eq!(updated_run.workspace.repos[0].slug, "api");
    assert!(PathBuf::from(&updated_run.workspace.repos[0].path).is_dir());
    let updated_wf =
        factory_engine::parse_and_validate_workflow_v2(&updated_run.workflow_yaml).unwrap();
    assert_eq!(updated_wf.delivery.branch_strategy, BranchStrategy::Stacked);

    // 3. P1 #3 & P1 #5: Human-first flat workflow WITH a wait stage (implicit singleton Plan + Change):
    //    - Preflight validation rejects invalid `target_repo_ids` BEFORE resolving the gate!
    //    - Valid `enqueue` edit updates BOTH `Run` AND the implicit singleton `Plan` + `Change`!
    const ENQUEUE_WITH_WAIT_YAML: &str = r#"id: enqueue-flat-wait-v2
version: 2
workflow_family: bugfix-fast
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 2
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
stages:
  - id: enqueue
    label: "Confirm Scope"
    kind: human
    board_column: intake
    transitions:
      start: discover
      cancel: $cancelled
  - id: discover
    label: "Discover"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    transitions:
      pass: pr_wait
  - id: pr_wait
    label: "PR Wait"
    kind: wait
    board_column: pr_and_merge
    max_cycles: 3
    sensor:
      plugin: pr-sensor
      poll_interval_secs: 60
      config: {}
    transitions:
      merged_externally: $completed
"#;

    let req_wait = Requirement {
        ephemeral: false,
        id: "req-wait-3".into(),
        project_id: "proj-1".into(),
        slug: "wait-singleton-edit".into(),
        title: "Wait singleton enqueue edit".into(),
        description: "Verify implicit singleton Plan/Change update on enqueue edit".into(),
        target_repo_ids: vec![],
        workflow_family: "bugfix-fast".into(),
        status: RequirementStatus::Queued,
        external_ref: None,
        work_kind: Default::default(),
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: 50,
        preferred_workflow_params: Default::default(),
    };
    store.lock().unwrap().upsert_requirement(&req_wait).unwrap();
    let started_wait = engine
        .start_queued_requirement(
            &store,
            "req-wait-3",
            &StartQueuedRequirementRequest {
                workflow_yaml: Some(ENQUEUE_WITH_WAIT_YAML.into()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
    assert!(!started_wait.run.workspace_materialized);

    // P1 #3: Preflight rejects unknown repo & empty repo list BEFORE `resolve_gate` commits!
    {
        let s = store.lock().unwrap();
        let g = s
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started_wait.run.id)
            .unwrap();
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                &started_wait.run.id,
                &g.id,
                &serde_json::json!({ "transition": "start", "target_repo_ids": ["nonexistent"] }),
            )
            .is_err()
        );
        assert!(
            FactoryEngine::preflight_validate_human_stage_decision(
                &s,
                &started_wait.run.id,
                &g.id,
                &serde_json::json!({ "transition": "start", "target_repo_ids": [] }),
            )
            .is_err()
        );
    }

    // Valid edit narrowing to ONLY `web` + `stacked` delivery updates BOTH Run AND singleton Plan/Change!
    let wait_gate_id = {
        let s = store.lock().unwrap();
        let g = s
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started_wait.run.id)
            .unwrap();
        let resp = serde_json::json!({
            "transition": "start",
            "target_repo_ids": ["web"],
            "delivery_override": stacked_delivery,
        });
        FactoryEngine::preflight_validate_human_stage_decision(
            &s,
            &started_wait.run.id,
            &g.id,
            &resp,
        )
        .unwrap();
        s.resolve_gate(&g.id, &resp, 60).unwrap();
        g.id
    };
    engine
        .advance_after_human_stage_decision(&store, &started_wait.run.id, &wait_gate_id)
        .await
        .unwrap();
    {
        let s = store.lock().unwrap();
        let plan = s.get_active_plan(&started_wait.run.id).unwrap().unwrap();
        assert!(plan.implicit);
        assert!(plan.plan_yaml.contains("repo-web"));
        assert!(!plan.plan_yaml.contains("repo-api"));
        let changes = s
            .list_changes(Some(&started_wait.run.id), Some(&plan.id))
            .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].target_repos, vec!["repo-web".to_string()]);
        assert_eq!(changes[0].workspace.repos.len(), 1);
        assert_eq!(changes[0].workspace.repos[0].slug, "web");
        assert_eq!(changes[0].branch_strategy, BranchStrategy::Stacked);
    }

    // 4. P1 #2: Pre-existing reused worktree is NOT removed when `prepare_workspace_tracked`
    //    returns `newly_created = []` and persistence fails!
    let pre_ws = WorktreeManager::new(work_root.clone())
        .prepare_workspace(
            transport.as_ref(),
            "atlas",
            "req-reuse-4",
            "reuse-wt",
            &[Repository {
                id: "repo-api".into(),
                project_id: "proj-1".into(),
                slug: "api".into(),
                git_url: None,
                rel_path: None,
                local_path: repo_api.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "api".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            }],
            None,
        )
        .await
        .unwrap();
    let reused_wt_path = PathBuf::from(&pre_ws.repos[0].path);
    fs::write(reused_wt_path.join("local-edit.txt"), "keep me\n").unwrap();
    let (_, newly_created) = WorktreeManager::new(work_root.clone())
        .prepare_workspace_tracked(
            transport.as_ref(),
            "atlas",
            "req-reuse-4",
            "reuse-wt",
            &[Repository {
                id: "repo-api".into(),
                project_id: "proj-1".into(),
                slug: "api".into(),
                git_url: None,
                rel_path: None,
                local_path: repo_api.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "api".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            }],
            None,
        )
        .await
        .unwrap();
    assert!(newly_created.is_empty());
    WorktreeManager::new(work_root.clone())
        .rollback_newly_created(transport.as_ref(), &newly_created)
        .await;
    assert_eq!(
        fs::read_to_string(reused_wt_path.join("local-edit.txt")).unwrap(),
        "keep me\n"
    );

    // 5. P1 #1: Optimistic CAS in `persist_queued_requirement_start_v2_atomic` rejects stale snapshot
    //    when a concurrent upsert changed `target_repo_ids` before persistence!
    {
        let s = store.lock().unwrap();
        let cas_req = Requirement {
            ephemeral: false,
            id: "req-cas-5".into(),
            project_id: "proj-1".into(),
            slug: "cas-check".into(),
            title: "CAS check".into(),
            description: "desc".into(),
            target_repo_ids: vec!["repo-web".into()],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Queued,
            external_ref: None,
            work_kind: Default::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 70,
            preferred_workflow_params: Default::default(),
        };
        s.upsert_requirement(&cas_req).unwrap();
        let cas_run = Run {
            ephemeral: false,
            id: "run-cas-5".into(),
            requirement_id: "req-cas-5".into(),
            workflow_id: "enqueue-test-v2".into(),
            workflow_yaml: ENQUEUE_WORKFLOW_YAML.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::WaitingForHuman,
            current_stage: "enqueue".into(),
            intervention_reason: None,
            workspace: pre_ws.clone(),
            workspace_materialized: false,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 71,
            updated_at_ms: 71,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        };
        let cas_att = StageAttempt {
            id: "att-cas-5".into(),
            run_id: "run-cas-5".into(),
            change_id: None,
            stage_id: "enqueue".into(),
            stage_kind: StageKind::Human,
            board_column: SemanticBoardColumn::Intake,
            stage_label: Some("Enqueue".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: None,
            harness_id: None,
            persona_id: None,
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::WaitingForHuman,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 71,
            ended_at_ms: None,
        };
        // Stale caller expected `["repo-api"]`, but DB now has `["repo-web"]` -> MUST reject!
        assert!(
            s.persist_queued_requirement_start_v2_atomic(
                "req-cas-5",
                &["repo-api".to_string()],
                None,
                &["repo-api".to_string()],
                "feature-sdlc",
                &cas_run,
                None,
                &cas_att,
                None,
                None,
                71,
            )
            .is_err()
        );
        // Requirement MUST still be `Queued` with `["repo-web"]` untouched!
        let intact = s.get_requirement("req-cas-5").unwrap().unwrap();
        assert_eq!(intact.status, RequirementStatus::Queued);
        assert_eq!(intact.target_repo_ids, vec!["repo-web".to_string()]);
    }

    // 6. P1 #1 (Pass 3): Preference mutation between daemon resolution and engine startup is rejected!
    {
        let s = store.lock().unwrap();
        let mut pref_req = s.get_requirement("req-cas-5").unwrap().unwrap();
        pref_req.preferred_workflow_id = Some("bugfix-fast-v2".into());
        s.upsert_requirement(&pref_req).unwrap();
    }
    let stale_pref_res = engine
        .start_queued_requirement_checked(
            &store,
            "req-cas-5",
            &StartQueuedRequirementRequest::default(),
            Some(ENQUEUE_WORKFLOW_YAML.into()),
            Some(Some("feature-sdlc-v2".into())),
        )
        .await;
    assert!(stale_pref_res.is_err());
    assert_eq!(
        store
            .lock()
            .unwrap()
            .get_requirement("req-cas-5")
            .unwrap()
            .unwrap()
            .status,
        RequirementStatus::Queued
    );

    let _ = fs::remove_dir_all(&root);
}
