use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use factory_daemon::{AppState, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;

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

fn build_test_state(tmp: &Path) -> (Arc<AppState>, std::path::PathBuf) {
    let cfg_dir = tmp.join("cfg");
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();
    let work_root = cfg_dir.join("work");
    std::fs::create_dir_all(&work_root).unwrap();
    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir).unwrap();
    state.ensure_live_defaults().unwrap();
    (state, work_root)
}

#[allow(clippy::too_many_arguments)]
fn make_attempt(
    id: &str,
    run_id: &str,
    change_id: Option<&str>,
    stage_id: &str,
    stage_kind: StageKind,
    board_column: SemanticBoardColumn,
    attempt_no: u32,
    persona_id: Option<&str>,
    status: StageAttemptStatus,
    verdict: Option<StageVerdict>,
    outcome_transition: Option<&str>,
    transition_reason: Option<&str>,
    parent_attempt_id: Option<&str>,
    started_at_ms: i64,
    ended_at_ms: Option<i64>,
) -> StageAttempt {
    StageAttempt {
        id: id.into(),
        run_id: run_id.into(),
        change_id: change_id.map(str::to_string),
        stage_id: stage_id.into(),
        stage_kind,
        board_column,
        stage_label: Some(stage_id.into()),
        attempt_no,
        persona_id: persona_id.map(str::to_string),
        harness_id: Some("pi-plain".into()),
        node_id: Some(NodeId::local()),
        status,
        mux_handle: None,
        last_event_offset: 0,
        verdict,
        outcome_transition: outcome_transition.map(str::to_string),
        parent_attempt_id: parent_attempt_id.map(str::to_string),
        transition_reason: transition_reason.map(str::to_string),
        started_at_ms,
        ended_at_ms,
        intervention_reason: None,
    }
}

const D1_TEST_WORKFLOW_V2: &str = r#"
id: d1-test-v2
version: 2
workflow_family: d1-test
summary: Phase D1 Test Workflow
delivery:
  delivery_mode: local_branch
  branch_strategy: rebase_on_main
stages:
  - id: review
    kind: harness
    persona: adversarial-reviewer
    label: Review
    board_column: verify
    max_retries: 2
    checks:
      - cross-arch
      - living-docs
    outputs:
      - memory-proposals.json
    memory:
      read:
        - scope: project
          budget_tokens: 1200
      propose_promotions:
        - repository
        - project
    transitions:
      pass: signoff
      fail: implement
  - id: implement
    kind: harness
    persona: careful-implementer
    label: Implement
    board_column: implement
    max_retries: 2
    outputs:
      - summary.md
    transitions:
      pass: review
  - id: signoff
    kind: human
    label: Signoff
    board_column: verify
    max_cycles: 3
    transitions:
      approve: $completed
      revise: implement
"#;

#[tokio::test]
async fn phase_d1_v2_ingests_memory_proposals_runs_checks_injects_steering_and_clarifies_artifacts_cwd()
 {
    let tmp = std::env::temp_dir().join(format!(
        "factory-phase-d1-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo-app");
    let _head = init_git_repo(&repo_dir);
    Command::new("git")
        .args(["checkout", "-b", "factory/d1-1"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();
    std::fs::create_dir_all(repo_dir.join("src")).unwrap();
    std::fs::write(repo_dir.join("src/app.rs"), "pub fn hello() {}\n").unwrap();
    Command::new("git")
        .args(["add", "src/app.rs"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "add src/app.rs"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();

    let (state, work_root) = build_test_state(&tmp);
    let now = chrono::Utc::now().timestamp_millis();

    let project_id = "proj-d1".to_string();
    let repo_id = "repo-d1".to_string();
    let req_id = "req-d1".to_string();
    let run_id = "run-d1".to_string();
    let review_att_id = "att-d1-review".to_string();

    let ws = RequirementWorkspace::new(
        repo_dir.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: "app".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            branch: "factory/d1-1".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_project(&Project {
                id: project_id.clone(),
                name: "D1 Project".into(),
                slug: "d1proj".into(),
                workflow_id: "d1-test-v2".into(),
                memory_root: tmp.join("mem").to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                default_harness_id: None,
                created_at_ms: now,
                workflow_param_defaults: BTreeMap::new(),
            })
            .unwrap();
        store
            .upsert_repository(&Repository {
                id: repo_id.clone(),
                project_id: project_id.clone(),
                slug: "app".into(),
                git_url: None,
                rel_path: None,
                local_path: repo_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "service".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::LocalBranch,
            })
            .unwrap();
        store
            .upsert_requirement(&Requirement {
                id: req_id.clone(),
                project_id: project_id.clone(),
                slug: "d1-story".into(),
                title: "D1 Story".into(),
                description: "Verify v2 memory, checks, steering".into(),
                target_repo_ids: vec![repo_id.clone()],
                workflow_family: "d1-test-v2".into(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: RequirementWorkKind::Feature,
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: Some("d1-test-v2".into()),
                preferred_workflow_params: BTreeMap::new(),
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: now,
            })
            .unwrap();
        store
            .upsert_run(&Run {
                id: run_id.clone(),
                requirement_id: req_id.clone(),
                workflow_id: "d1-test-v2".into(),
                workflow_yaml: D1_TEST_WORKFLOW_V2.into(),
                workflow_params: BTreeMap::new(),
                pinned_delivery_modes: BTreeMap::from([(
                    repo_id.clone(),
                    DeliveryMode::LocalBranch,
                )]),
                auto_merge_when_green: false,
                harness_id: "pi-plain".into(),
                node_id: NodeId::local(),
                node_group_id: None,
                status: RunStatus::Running,
                current_stage: "review".into(),
                intervention_reason: None,
                workspace: ws,
                workspace_materialized: true,
                pr_set: Vec::new(),
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: now,
                updated_at_ms: now,
            })
            .unwrap();
        store
            .upsert_stage_attempt(&make_attempt(
                &review_att_id,
                &run_id,
                None,
                "review",
                StageKind::Harness,
                SemanticBoardColumn::Verify,
                1,
                Some("adversarial-reviewer"),
                StageAttemptStatus::Succeeded,
                Some(StageVerdict::Pass),
                Some("pass"),
                None,
                None,
                now,
                Some(now + 100),
            ))
            .unwrap();
    }

    // Write verified `memory-proposals.json` to stage artifacts/ (1 allowed repo layer,
    // 1 allowed project layer, 1 disallowed global layer to prove `propose_promotions` filtering).
    let proposals_json = serde_json::json!([
        {
            "target_layer": "repository",
            "scope_id": "app",
            "target_path": "repos/app/conventions.md",
            "rationale": "Durable repo convention",
            "diff_markdown": "## Conventions\n- Always run cargo check."
        },
        {
            "target_layer": "project",
            "scope_id": "d1proj",
            "target_path": "projects/d1proj/architecture.md",
            "rationale": "Durable project invariant",
            "diff_markdown": "## Architecture\n- Keep handlers pure."
        },
        {
            "target_layer": "global",
            "scope_id": "global",
            "target_path": "global/ignored.md",
            "rationale": "Not permitted by stage propose_promotions",
            "diff_markdown": "## Ignored\n- Should be filtered out."
        }
    ])
    .to_string();

    let stage_art_dir = work_root
        .join("stages")
        .join(&review_att_id)
        .join("artifacts");
    std::fs::create_dir_all(&stage_art_dir).unwrap();
    std::fs::write(stage_art_dir.join("memory-proposals.json"), &proposals_json).unwrap();

    // Advance after `review` completion (passing `None` for memory_proposals_json to verify
    // automatic disk fallback + deterministic `cross-arch` and `living-docs` checks!).
    let outcome = state
        .engine
        .advance_after_stage_completion(&state.store, &run_id, &review_att_id, None, None, None)
        .await
        .expect("v2 advance should succeed");

    // #27: Deterministic checks ran & returned on StageAdvanceOutcome + stored as artifacts!
    assert!(
        outcome.arch_report.is_some(),
        "expected cross-arch check report on v2 outcome"
    );
    assert!(
        outcome.docs_summary.is_some(),
        "expected living-docs summary on v2 outcome"
    );

    let (proposals, artifacts, open_gate) = {
        let store = state.store.lock().unwrap();
        let props: Vec<MemoryProposal> = store
            .list_memory_proposals()
            .unwrap()
            .into_iter()
            .filter(|p| p.run_id == run_id)
            .collect();
        let arts = store.list_artifacts().unwrap();
        let gate = store
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == run_id)
            .expect("signoff gate should be open");
        (props, arts, gate)
    };

    // #24: Allowed proposals persisted (`repository` + `project`), disallowed `global` filtered out.
    assert_eq!(proposals.len(), 2, "expected 2 allowed memory proposals");
    assert!(
        proposals
            .iter()
            .any(|p| p.target_layer == MemoryLayer::Repository)
    );
    assert!(
        proposals
            .iter()
            .any(|p| p.target_layer == MemoryLayer::Project)
    );

    // #27: Artifacts persisted with exact expected names.
    assert!(
        artifacts
            .iter()
            .any(|a| a.attempt_id == review_att_id && a.name == "engine-arch-check.json"),
        "expected engine-arch-check.json artifact"
    );
    assert!(
        artifacts
            .iter()
            .any(|a| a.attempt_id == review_att_id && a.name == "docs-check.json"),
        "expected docs-check.json artifact"
    );

    // #6: Resolve the `signoff` human_stage_decision gate with `revise` + operator steering note!
    let steering_note = "Rename hello() to greet_user() and add a unit test.";
    {
        let store = state.store.lock().unwrap();
        store
            .resolve_gate(
                &open_gate.id,
                &serde_json::json!({
                    "transition": "revise",
                    "note": steering_note
                }),
                now + 200,
            )
            .unwrap();
    }

    let revise_outcome = state
        .engine
        .advance_after_human_stage_decision(&state.store, &run_id, &open_gate.id)
        .await
        .expect("revise transition should launch implement");
    let launched = revise_outcome
        .launched_attempt
        .expect("implement attempt should launch");
    assert_eq!(launched.stage_id, "implement");

    // Verify `stage-prompt.md` on disk contains BOTH `#6` operator guidance AND `#29` artifacts/ CWD note!
    let stage_prompt = std::fs::read_to_string(
        work_root
            .join("stages")
            .join(&launched.id)
            .join("stage-prompt.md"),
    )
    .expect("stage-prompt.md should exist");
    assert!(
        stage_prompt.contains("## Operator Guidance from `signoff` (revise)"),
        "stage-prompt.md missing Operator Guidance header:\n{stage_prompt}"
    );
    assert!(
        stage_prompt.contains(steering_note),
        "stage-prompt.md missing steering note:\n{stage_prompt}"
    );
    assert!(
        stage_prompt.contains("factory_emit_artifact")
            && stage_prompt.contains("do NOT look for an `artifacts/` folder inside the git repo"),
        "stage-prompt.md missing #29 artifacts/ CWD clarification:\n{stage_prompt}"
    );

    // Verify `RunComment` AND `recovery_context_json` also persisted the operator guidance!
    {
        let store = state.store.lock().unwrap();
        let comments = store.list_run_comments(Some(&run_id)).unwrap();
        assert!(
            comments.iter().any(|c| c.body.contains(steering_note)),
            "expected RunComment recording steering note"
        );
        let saved_prompt = store
            .get_attempt_recovery_prompt(&launched.id)
            .unwrap()
            .expect("recovery_context_json should hold enriched prompt");
        assert!(saved_prompt.contains(steering_note));
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn phase_d1_change_transitions_sync_runs_current_stage_and_increment_review_cycle_count() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-phase-d1-store-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&tmp).unwrap();
    let (state, _work_root) = build_test_state(&tmp);
    let store = state.store.lock().unwrap();
    let now = chrono::Utc::now().timestamp_millis();

    let project_id = "proj-c".to_string();
    let req_id = "req-c".to_string();
    let run_id = "run-c".to_string();
    let plan_id = "plan-c".to_string();
    let ch_id = "ch-c".to_string();

    let ws = RequirementWorkspace::new(
        tmp.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: "repo-c".into(),
            slug: "app".into(),
            path: tmp.to_string_lossy().into_owned(),
            branch: "factory/ch-1".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    store
        .upsert_project(&Project {
            id: project_id.clone(),
            name: "C Project".into(),
            slug: "cproj".into(),
            workflow_id: "feature-sdlc-v2".into(),
            memory_root: tmp.join("mem").to_string_lossy().into_owned(),
            trust_project_pi: false,
            trust_project_workflows: false,
            strict_arch_blocking: false,
            default_harness_id: None,
            created_at_ms: now,
            workflow_param_defaults: BTreeMap::new(),
        })
        .unwrap();
    store
        .upsert_requirement(&Requirement {
            id: req_id.clone(),
            project_id: project_id.clone(),
            slug: "c-story".into(),
            title: "C Story".into(),
            description: "Test review cycle count + current_stage sync".into(),
            target_repo_ids: vec!["repo-c".into()],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Active,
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
            id: run_id.clone(),
            requirement_id: req_id.clone(),
            workflow_id: "feature-sdlc-v2".into(),
            workflow_yaml: D1_TEST_WORKFLOW_V2.into(),
            workflow_params: BTreeMap::new(),
            pinned_delivery_modes: BTreeMap::new(),
            auto_merge_when_green: false,
            harness_id: "pi-plain".into(),
            node_id: NodeId::local(),
            node_group_id: None,
            status: RunStatus::Running,
            current_stage: "plan_signoff".into(),
            intervention_reason: None,
            workspace: ws.clone(),
            workspace_materialized: true,
            pr_set: Vec::new(),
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
            plan_yaml: "plan_version: 1\nsummary: one\nchanges: []\n".into(),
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
            slug: "ch-1".into(),
            title: "Change 1".into(),
            target_repos: vec!["repo-c".into()],
            depends_on: vec![],
            acceptance_criteria: vec![],
            workspace: ws,
            branch_strategy: BranchStrategy::RebaseOnMain,
            status: ChangeStatus::Running,
            current_stage: Some("implement".into()),
            review_cycle_count: 0,
            created_at_ms: now,
            updated_at_ms: now,
            merged_at_ms: None,
        })
        .unwrap();

    // 1. Complete `test_review` -> `backtrack_implement` (`transition_completed_attempt_to_next`)
    let review_att = make_attempt(
        "att-rev-1",
        &run_id,
        Some(&ch_id),
        "test_review",
        StageKind::Harness,
        SemanticBoardColumn::Verify,
        1,
        Some("adversarial-reviewer"),
        StageAttemptStatus::Succeeded,
        Some(StageVerdict::BacktrackImplement),
        Some("backtrack_implement"),
        Some("pass"),
        None,
        now,
        Some(now + 10),
    );
    store.upsert_stage_attempt(&review_att).unwrap();

    let backtrack_att = make_attempt(
        "att-impl-2",
        &run_id,
        Some(&ch_id),
        "implement",
        StageKind::Harness,
        SemanticBoardColumn::Implement,
        2,
        Some("careful-implementer"),
        StageAttemptStatus::Queued,
        None,
        None,
        Some("backtrack_implement"),
        Some(&review_att.id),
        now + 20,
        None,
    );
    store
        .transition_completed_attempt_to_next(
            &run_id,
            &review_att.id,
            &backtrack_att,
            None,
            &[],
            &[],
            now + 20,
        )
        .unwrap();

    let run = store
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == run_id)
        .unwrap();
    let ch = store
        .list_changes(Some(&run_id), None)
        .unwrap()
        .into_iter()
        .find(|c| c.id == ch_id)
        .unwrap();
    assert_eq!(
        run.current_stage, "implement",
        "#8 run.current_stage synced"
    );
    assert_eq!(
        ch.review_cycle_count, 1,
        "#28 backtrack_implement increments review_cycle_count"
    );

    // 2. External PR wait (`sensor:review_comment`) -> `implement` remediation cycle!
    let wait_att = make_attempt(
        "att-wait-1",
        &run_id,
        Some(&ch_id),
        "pr_review_wait",
        StageKind::Wait,
        SemanticBoardColumn::PrAndMerge,
        1,
        None,
        StageAttemptStatus::WaitingForExternal,
        None,
        None,
        Some("pass"),
        Some(&backtrack_att.id),
        now + 30,
        None,
    );
    store.upsert_stage_attempt(&wait_att).unwrap();
    let wait = ExternalWait {
        id: "wait-1".into(),
        run_id: run_id.clone(),
        attempt_id: wait_att.id.clone(),
        plugin_id: "github".into(),
        status: ExternalWaitStatus::Pending,
        sensor_config_json: "{}".into(),
        created_at_ms: now + 30,
        resolved_at_ms: None,
        consumed_at_ms: None,
    };
    store.upsert_external_wait(&wait).unwrap();

    let pr_fix_att = make_attempt(
        "att-impl-3",
        &run_id,
        Some(&ch_id),
        "implement",
        StageKind::Harness,
        SemanticBoardColumn::Implement,
        3,
        Some("careful-implementer"),
        StageAttemptStatus::Queued,
        None,
        None,
        Some("sensor:review_comment"),
        Some(&wait_att.id),
        now + 40,
        None,
    );
    store
        .commit_external_wait_evaluation_atomic(
            &run_id,
            &wait.id,
            &wait_att.id,
            &ch_id,
            &[],
            &[],
            &[],
            None,
            None,
            Some("review_comment"),
            Some(&pr_fix_att),
            None,
            None,
            &[],
            None,
            now + 40,
        )
        .unwrap();

    let run2 = store
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == run_id)
        .unwrap();
    let ch2 = store
        .list_changes(Some(&run_id), None)
        .unwrap()
        .into_iter()
        .find(|c| c.id == ch_id)
        .unwrap();
    assert_eq!(run2.current_stage, "implement");
    assert_eq!(
        ch2.review_cycle_count, 2,
        "#28 sensor:review_comment remediation increments review_cycle_count"
    );

    // #26: Verify PiHarnessAdapter ships built-in fallback pricing rates for AI Gateway models.
    let adapter = PiHarnessAdapter::new();
    assert!(
        adapter.fallback_rates().contains_key("claude-opus")
            && adapter.fallback_rates().contains_key("gpt-6")
            && adapter.fallback_rates().contains_key("gemini"),
        "#26 PiHarnessAdapter should ship default fallback pricing rates"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
