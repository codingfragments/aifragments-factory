use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use factory_daemon::{AppState, config_dir};
use factory_domain::*;
use factory_engine::{
    BMAD_AGILE_V2_YAML, BUGFIX_FAST_V2_YAML, FEATURE_SDLC_V2_YAML, OPENSPEC_BROWNFIELD_V2_YAML,
    RESEARCH_SPIKE_V2_YAML, parse_and_validate_workflow_v2,
};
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
    std::fs::write(dir.join("README.md"), "# d4 test\n").unwrap();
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

#[test]
fn phase_d4_builtin_persona_roster_thinking_defaults_and_workflow_bindings() {
    assert!(is_builtin_persona_id("spec-analyst"));
    assert_eq!(BUILTIN_PERSONA_IDS.len(), 10);

    let tmp = std::env::temp_dir().join(format!(
        "factory-phase-d4-roster-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let (state, _) = build_test_state(&tmp);
    let personas = state.store.lock().unwrap().list_personas().unwrap();
    assert_eq!(personas.len(), 10);
    let by_id: BTreeMap<&str, &ResolvedPersona> =
        personas.iter().map(|p| (p.id.as_str(), p)).collect();

    // #18: Tuned thinking defaults
    assert_eq!(
        by_id["careful-implementer"].models[0].thinking,
        ThinkingLevel::Medium
    );
    assert_eq!(
        by_id["release-operator"].models[0].thinking,
        ThinkingLevel::Low
    );
    assert_eq!(by_id["docs-curator"].models[0].thinking, ThinkingLevel::Low);
    assert_eq!(
        by_id["spec-analyst"].models[0].thinking,
        ThinkingLevel::Medium
    );
    assert_eq!(
        by_id["adversarial-reviewer"].models[0].thinking,
        ThinkingLevel::High
    );

    // #20: Stale legacy v1 artifact filenames removed from persona prompts!
    assert!(
        !by_id["staff-architect"]
            .system_instructions
            .contains("plan.md")
    );
    assert!(
        !by_id["adversarial-reviewer"]
            .system_instructions
            .contains("memory-proposals.json")
    );
    assert!(
        !by_id["adversarial-reviewer"]
            .system_instructions
            .contains("docs-diff.md")
    );

    // Workflow v2 catalog bindings:
    let feat = parse_and_validate_workflow_v2(FEATURE_SDLC_V2_YAML).unwrap();
    let discuss = feat.stages.iter().find(|s| s.id == "discuss").unwrap();
    assert_eq!(discuss.persona.as_deref(), Some("staff-architect"));
    assert!(
        discuss
            .instructions
            .as_deref()
            .is_some_and(|i| !i.is_empty())
    );

    let cl = feat
        .stages
        .iter()
        .find(|s| s.id == "execute_changes")
        .unwrap();
    let tr = cl.stages.iter().find(|s| s.id == "test_review").unwrap();
    let tr_mem = tr
        .memory
        .as_ref()
        .expect("#25 test_review must read memory");
    assert!(
        tr_mem.read.iter().any(|r| r.scope == MemoryLayer::Project)
            && tr_mem
                .read
                .iter()
                .any(|r| r.scope == MemoryLayer::Repository),
        "#25 test_review must read both project and repo memory"
    );
    assert!(tr.outputs.iter().any(|o| o == "verification-report.md"));
    let signoff = cl.stages.iter().find(|s| s.id == "pr_signoff").unwrap();
    assert!(
        signoff
            .review_artifacts
            .iter()
            .any(|a| a == "verification-report.md"),
        "#19 pr_signoff must surface verification-report.md"
    );

    let bugfix = parse_and_validate_workflow_v2(BUGFIX_FAST_V2_YAML).unwrap();
    assert_eq!(
        bugfix
            .stages
            .iter()
            .find(|s| s.id == "reproduce")
            .unwrap()
            .persona
            .as_deref(),
        Some("test-verifier")
    );

    let spike = parse_and_validate_workflow_v2(RESEARCH_SPIKE_V2_YAML).unwrap();
    assert_eq!(
        spike
            .stages
            .iter()
            .find(|s| s.id == "discuss")
            .unwrap()
            .persona
            .as_deref(),
        Some("spec-analyst")
    );

    let openspec = parse_and_validate_workflow_v2(OPENSPEC_BROWNFIELD_V2_YAML).unwrap();
    assert_eq!(
        openspec
            .stages
            .iter()
            .find(|s| s.id == "author_spec_delta")
            .unwrap()
            .persona
            .as_deref(),
        Some("spec-analyst")
    );

    let bmad = parse_and_validate_workflow_v2(BMAD_AGILE_V2_YAML).unwrap();
    assert_eq!(
        bmad.stages
            .iter()
            .find(|s| s.id == "analyst_brief")
            .unwrap()
            .persona
            .as_deref(),
        Some("spec-analyst")
    );
    assert_eq!(
        bmad.stages
            .iter()
            .find(|s| s.id == "pm_prd")
            .unwrap()
            .persona
            .as_deref(),
        Some("spec-analyst")
    );

    // P1-4: Verify EVERY built-in workflow's `test_review` stage reads BOTH `project` & `repo` memory!
    for wf in factory_engine::builtin_workflow_catalog() {
        for st in wf
            .stages
            .iter()
            .flat_map(|s| std::iter::once(s).chain(s.stages.iter()))
        {
            if st.id == "test_review" {
                let mem = st.memory.as_ref().unwrap_or_else(|| {
                    panic!("workflow `{}` test_review missing memory.read", wf.id)
                });
                assert!(
                    mem.read.iter().any(|r| r.scope == MemoryLayer::Project)
                        && mem.read.iter().any(|r| r.scope == MemoryLayer::Repository),
                    "workflow `{}` test_review must read both project and repo memory",
                    wf.id
                );
            }
        }
    }

    // P1-6: `release-operator` stays decoupled from `pr-result.json` so it works on `merge` too!
    assert!(
        !by_id["release-operator"]
            .system_instructions
            .contains("pr-result.json")
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn phase_d4_cumulative_verification_report_footer_and_zero_inbound_worker_context_staging() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-phase-d4-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo-app");
    let _head = init_git_repo(&repo_dir);
    Command::new("git")
        .args(["checkout", "-b", "factory/d4-1"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();
    std::fs::create_dir_all(repo_dir.join("src")).unwrap();
    std::fs::write(
        repo_dir.join("src/lib.rs"),
        "pub fn answer() -> i32 { 42 }\n",
    )
    .unwrap();
    Command::new("git")
        .args(["add", "src/lib.rs"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "add answer()"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();

    let (state, work_root) = build_test_state(&tmp);
    let now = chrono::Utc::now().timestamp_millis();

    let proj_id = "proj-d4".to_string();
    let repo_id = "repo-d4".to_string();
    let req_id = "req-d4".to_string();
    let run_id = "run-d4".to_string();
    let plan_id = "plan-d4".to_string();
    let ch_id = "ch-d4".to_string();
    let tr_att_id = "att-d4-tr1".to_string();

    let ws = RequirementWorkspace::new(
        repo_dir.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: "app".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            branch: "factory/d4-1".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_project(&Project {
                id: proj_id.clone(),
                name: "D4 Project".into(),
                slug: "d4proj".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: tmp.join("mem").to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                workflow_param_defaults: BTreeMap::new(),
                created_at_ms: now,
            })
            .unwrap();
        store
            .upsert_repository(&Repository {
                id: repo_id.clone(),
                project_id: proj_id.clone(),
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
                project_id: proj_id.clone(),
                slug: "d4-story".into(),
                title: "D4 Cumulative Verify & Context Story".into(),
                description: "Verify footer + stage-context.json staging".into(),
                target_repo_ids: vec![repo_id.clone()],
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
                workflow_yaml: FEATURE_SDLC_V2_YAML.into(),
                workflow_params: BTreeMap::new(),
                pinned_delivery_modes: BTreeMap::from([(
                    repo_id.clone(),
                    DeliveryMode::LocalBranch,
                )]),
                auto_merge_when_green: false,
                harness_id: "pi-plain".into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: Some(work_root.to_string_lossy().into_owned()),
                status: RunStatus::Running,
                current_stage: "test_review".into(),
                intervention_reason: None,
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
                summary: "1 change".into(),
                plan_yaml: "plan_version: 1\nsummary: one\nchanges:\n  - id: ch-1\n    title: Change 1\n    target_repos: [app]\n".into(),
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
                target_repos: vec![repo_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws,
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::Running,
                current_stage: Some("test_review".into()),
                review_cycle_count: 0,
                created_at_ms: now,
                updated_at_ms: now,
                merged_at_ms: None,
            })
            .unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: tr_att_id.clone(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "test_review".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Verify,
                stage_label: Some("Test, Review & Arch Check".into()),
                attempt_no: 1,
                persona_id: Some("adversarial-reviewer".into()),
                harness_id: Some("pi-plain".into()),
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::Succeeded,
                mux_handle: None,
                last_event_offset: 0,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                parent_attempt_id: None,
                transition_reason: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: now,
                ended_at_ms: Some(now + 100),
            })
            .unwrap();
    }

    // Emit initial agent `verification-report.md` and register its SHA-256!
    let agent_report = "# Verification Report\n\n- Unit tests: PASS\n- Code review: clean\n";
    let tr_art_dir = work_root.join("stages").join(&tr_att_id).join("artifacts");
    std::fs::create_dir_all(&tr_art_dir).unwrap();
    std::fs::write(tr_art_dir.join("verification-report.md"), agent_report).unwrap();
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_artifact(&ArtifactRecord {
                id: "art-vrep-agent".into(),
                attempt_id: tr_att_id.clone(),
                name: "verification-report.md".into(),
                sha256: factory_memory::sha256_hex(agent_report.as_bytes()),
                rel_path: "artifacts/verification-report.md".into(),
                mime_type: "text/markdown".into(),
                created_at_ms: now + 50,
            })
            .unwrap();
    }

    // 1. Advance `test_review -> pr_signoff`: verify deterministic Engine Checks Summary footer
    // is appended to `verification-report.md`, its SHA-256 is updated atomically, AND `pr_signoff`
    // attaches `verification-report.md`!
    let outcome = state
        .engine
        .advance_after_stage_completion(&state.store, &run_id, &tr_att_id, None, None, None)
        .await
        .expect("test_review advance to pr_signoff should succeed");
    let open_gate = outcome.opened_gate.expect("pr_signoff gate should open");

    let stored_vrep = {
        let store = state.store.lock().unwrap();
        store
            .list_artifacts()
            .unwrap()
            .into_iter()
            .find(|a| a.attempt_id == tr_att_id && a.name == "verification-report.md")
            .expect("verification-report.md artifact record must exist")
    };
    // P0-1: Finalized report lives at an immutable content-addressed path; original agent file untouched!
    assert!(
        stored_vrep
            .rel_path
            .starts_with("artifacts/verification-report-")
            && stored_vrep.rel_path.ends_with(".md"),
        "expected content-addressed rel_path, got {}",
        stored_vrep.rel_path
    );
    let original_agent_file =
        std::fs::read_to_string(tr_art_dir.join("verification-report.md")).unwrap();
    assert_eq!(
        original_agent_file, agent_report,
        "original agent verification-report.md must never be overwritten pre-commit"
    );
    let finalized_report = std::fs::read_to_string(
        work_root
            .join("stages")
            .join(&tr_att_id)
            .join(&stored_vrep.rel_path),
    )
    .unwrap();
    assert!(
        finalized_report.contains("<!-- factory:engine-checks-start -->")
            && finalized_report.contains("## Engine Verification Summary (Coordinator-Verified)")
            && finalized_report.contains("### Cross-Architecture Check")
            && finalized_report.contains("### Living Documentation Check")
            && finalized_report.contains("<!-- factory:engine-checks-end -->"),
        "verification-report.md missing bounded engine checks footer:\n{finalized_report}"
    );
    let expected_sha = factory_memory::sha256_hex(finalized_report.as_bytes());
    assert_eq!(
        stored_vrep.sha256, expected_sha,
        "artifact SHA-256 must match finalized report with engine footer"
    );
    if let GatePayload::HumanStageDecision { artifact_ids, .. } = &open_gate.request {
        assert!(
            artifact_ids.contains(&stored_vrep.id),
            "pr_signoff gate must reference verification-report.md"
        );
    } else {
        panic!("expected HumanStageDecision gate");
    }

    // 2. Resolve `pr_signoff` with `revise` + sentinel secret in unallowlisted key & note -> launches `implement` #2!
    // Verify `<stage_dir>/inputs/stage-context.json` scrubs secrets, drops unallowlisted keys,
    // stages `<stage_dir>/inputs/prior-artifacts/verification-report.md`, and includes `stage.instructions`!
    {
        let store = state.store.lock().unwrap();
        store
            .resolve_gate(
                &open_gate.id,
                &serde_json::json!({
                    "transition": "revise",
                    "note": "Add doc comment on answer()\nghp_SENTINEL_SECRET_TOKEN_99999",
                    "unallowlisted_secret_blob": "SHOULD_NEVER_APPEAR_IN_CONTEXT"
                }),
                now + 200,
            )
            .unwrap();
    }
    let revise_out = state
        .engine
        .advance_after_human_stage_decision(&state.store, &run_id, &open_gate.id)
        .await
        .expect("revise should launch implement");
    let impl_att = revise_out
        .launched_attempt
        .expect("implement should launch");

    let impl_dir = work_root.join("stages").join(&impl_att.id);
    let ctx_raw = std::fs::read_to_string(impl_dir.join("inputs/stage-context.json"))
        .expect("stage-context.json must be staged under inputs/");
    assert!(ctx_raw.len() <= 128 * 1024);
    assert!(
        !ctx_raw.contains("ghp_SENTINEL_SECRET_TOKEN_99999")
            && !ctx_raw.contains("SHOULD_NEVER_APPEAR_IN_CONTEXT"),
        "P0-3: sensitive tokens and unallowlisted gate keys MUST NOT reach stage-context.json:\n{ctx_raw}"
    );
    let ctx_json: serde_json::Value = serde_json::from_str(&ctx_raw).unwrap();
    assert_eq!(ctx_json["schema_version"], 1);
    assert_eq!(ctx_json["run"]["run_id"], run_id);
    assert_eq!(ctx_json["run"]["stage_id"], "implement");
    assert_eq!(ctx_json["plan"]["plan_id"], plan_id);
    assert!(
        ctx_json["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "verification-report.md"),
        "stage-context.json must index staged verification-report.md"
    );

    let staged_prior_vrep =
        std::fs::read_to_string(impl_dir.join("inputs/prior-artifacts/verification-report.md"))
            .expect("prior verification-report.md must be staged under inputs/prior-artifacts/");
    assert_eq!(staged_prior_vrep, finalized_report);

    let stage_prompt = std::fs::read_to_string(impl_dir.join("stage-prompt.md")).unwrap();
    assert!(
        stage_prompt.contains("## Stage Instructions")
            && stage_prompt.contains("factory_get_feedback")
            && stage_prompt.contains("factory_get_run_context"),
        "stage-prompt.md must include Workflow v2 stage.instructions & context tools hint:\n{stage_prompt}"
    );

    // P1-7: Verify upgrading an existing pre-D4 `pi-plain` profile adds `spec-analyst` and
    // updates unchanged legacy chains while preserving custom overrides!
    {
        let store = state.store.lock().unwrap();
        let mut legacy_plain = store
            .get_harness_profile(DEFAULT_HARNESS_ID)
            .unwrap()
            .unwrap();
        legacy_plain.persona_models.remove("spec-analyst");
        legacy_plain.persona_models.insert(
            "careful-implementer".into(),
            vec![
                ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::High,
                },
                ModelSpec {
                    provider: "openai".into(),
                    id: "gpt-6.3-astra".into(),
                    thinking: ThinkingLevel::Medium,
                },
            ],
        );
        legacy_plain.persona_models.insert(
            "release-operator".into(),
            vec![ModelSpec {
                provider: "openai".into(),
                id: "gpt-6.3-astra".into(),
                thinking: ThinkingLevel::High,
            }],
        );
        store.upsert_harness_profile(&legacy_plain).unwrap();
    }
    state.ensure_live_defaults().unwrap();
    {
        let store = state.store.lock().unwrap();
        let upgraded = store
            .get_harness_profile(DEFAULT_HARNESS_ID)
            .unwrap()
            .unwrap();
        assert!(upgraded.persona_models.contains_key("spec-analyst"));
        assert_eq!(
            upgraded.persona_models["careful-implementer"][0].thinking,
            ThinkingLevel::Medium
        );
        assert_eq!(
            upgraded.persona_models["release-operator"][0].id, "gpt-6.3-astra",
            "user-customized chain must be preserved on upgrade"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
