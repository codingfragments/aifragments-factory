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

    // P2: Verify demo personas match Phase D4 thinking defaults (`careful-implementer: Medium`,
    // `release-operator: Low`, `docs-curator: Low`, and `spec-analyst` present).
    let demo_store = FactoryStore::open_in_memory().unwrap();
    factory_store::demo::seed_demo(&demo_store).unwrap();
    let demo_by_id: BTreeMap<String, ResolvedPersona> = demo_store
        .list_personas()
        .unwrap()
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();
    assert!(demo_by_id.contains_key("spec-analyst"));
    assert_eq!(
        demo_by_id["careful-implementer"].models[0].thinking,
        ThinkingLevel::Medium
    );
    assert_eq!(
        demo_by_id["release-operator"].models[0].thinking,
        ThinkingLevel::Low
    );
    for m in &demo_by_id["docs-curator"].models {
        assert_eq!(m.thinking, ThinkingLevel::Low);
    }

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
                pr_plugin_id: None,
                memory_templates: Vec::new(),
                tracker_link: None,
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
                pr_plugin_id: None,
            })
            .unwrap();
        store
            .upsert_requirement(&Requirement {
                ephemeral: false,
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
                ephemeral: false,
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

    // P1-7: Verify upgrading a DISK-BACKED pre-D4 `harnesses/pi-plain.yaml` upgrades unchanged
    // legacy chains + adds `spec-analyst` while preserving user-customized chains across restarts!
    {
        let mut legacy_plain = {
            let store = state.store.lock().unwrap();
            store
                .get_harness_profile(DEFAULT_HARNESS_ID)
                .unwrap()
                .unwrap()
        };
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
        let cfg_dir = state.live_data_root().expect("live data root");
        config_dir::write_harness_profile_yaml(&cfg_dir, &legacy_plain).unwrap();
    }
    // First restart MUST persist the upgraded profile back to `harnesses/pi-plain.yaml` on disk!
    state.ensure_live_defaults().unwrap();
    {
        let cfg_dir = state.live_data_root().expect("live data root");
        let on_disk = config_dir::load_config_harnesses(&cfg_dir)
            .unwrap()
            .into_iter()
            .find(|p| p.id == DEFAULT_HARNESS_ID)
            .expect("pi-plain.yaml must exist on disk");
        assert!(on_disk.persona_models.contains_key("spec-analyst"));
        assert_eq!(
            on_disk.persona_models["careful-implementer"][0].thinking,
            ThinkingLevel::Medium,
            "upgraded careful-implementer chain must be persisted to pi-plain.yaml"
        );
        assert_eq!(
            on_disk.persona_models["release-operator"][0].id, "gpt-6.3-astra",
            "user-customized chain must stay preserved on disk"
        );
    }
    // Second restart must keep both disk & SQLite upgraded!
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
            "user-customized chain must be preserved on disk-backed upgrade"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn phase_d4_regression_matrix_hardening_and_edge_cases() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-phase-d4-reg-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let repo_dir = tmp.join("repo-app");
    let _head = init_git_repo(&repo_dir);
    Command::new("git")
        .args(["checkout", "-b", "factory/d4-reg"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();
    std::fs::create_dir_all(repo_dir.join("src")).unwrap();
    std::fs::write(repo_dir.join("src/lib.rs"), "pub fn reg() -> i32 { 7 }\n").unwrap();
    Command::new("git")
        .args(["add", "src/lib.rs"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();
    Command::new("git")
        .args(["commit", "-m", "add reg()"])
        .current_dir(&repo_dir)
        .output()
        .unwrap();

    let (state, work_root) = build_test_state(&tmp);
    // Anchor synthetic history in the past: its positive offsets must never
    // outrank the engine's wall-clock remediation attempt on fast runners.
    let now: i64 = 1_700_000_000_000;

    let proj_id = "proj-reg".to_string();
    let repo_id = "repo-reg".to_string();
    let req_id = "req-reg".to_string();
    let run_id = "run-reg".to_string();
    let plan_id = "plan-reg".to_string();
    let ch_id = "ch-reg".to_string();

    let ws = RequirementWorkspace::new(
        repo_dir.to_string_lossy().into_owned(),
        vec![RepoWorktree {
            repo_id: repo_id.clone(),
            slug: "app".into(),
            path: repo_dir.to_string_lossy().into_owned(),
            branch: "factory/d4-reg".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();

    let mut wf_params = BTreeMap::new();
    wf_params.insert(
        "api_key".into(),
        WorkflowParamValue::String("PARAM_SECRET_SHOULD_DROP".into()),
    );
    wf_params.insert(
        "safe_mode".into(),
        WorkflowParamValue::String("standard".into()),
    );

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_project(&Project {
                id: proj_id.clone(),
                name: "Reg Project".into(),
                slug: "regproj".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: tmp.join("mem").to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: None,
                memory_templates: Vec::new(),
                tracker_link: None,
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
                pr_plugin_id: None,
            })
            .unwrap();
        store
            .upsert_requirement(&Requirement {
                ephemeral: false,
                id: req_id.clone(),
                project_id: proj_id.clone(),
                slug: "reg-matrix".into(),
                title: "Regression matrix".into(),
                description: "Verify D4 hardening edge cases".into(),
                target_repo_ids: vec![repo_id.clone()],
                workflow_family: "feature-sdlc".into(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: RequirementWorkKind::Feature,
                priority: RequirementPriority::High,
                labels: vec![],
                preferred_workflow_id: Some("feature-sdlc-v2".into()),
                preferred_workflow_params: wf_params.clone(),
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: now,
            })
            .unwrap();
        store
            .upsert_run(&Run {
                ephemeral: false,
                id: run_id.clone(),
                requirement_id: req_id.clone(),
                workflow_id: "feature-sdlc-v2".into(),
                workflow_yaml: FEATURE_SDLC_V2_YAML.into(),
                workflow_params: wf_params.clone(),
                pinned_delivery_modes: BTreeMap::from([(
                    repo_id.clone(),
                    DeliveryMode::LocalBranch,
                )]),
                auto_merge_when_green: false,
                harness_id: DEFAULT_HARNESS_ID.into(),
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
                summary: "S".repeat(150_000),
                plan_yaml: "plan_version: 1\nsummary: reg\nchanges:\n  - id: c1\n    title: C1\n    target_repos: [app]\n".into(),
                delivery_override_json: None,
                created_at_ms: now,
                approved_at_ms: Some(now),
            })
            .unwrap();
        store
            .upsert_change(&Change {
                id: ch_id.clone(),
                plan_id: plan_id.clone(),
                run_id: run_id.clone(),
                slug: "c1".into(),
                title: "C1".into(),
                target_repos: vec![repo_id.clone()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws.clone(),
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::Running,
                current_stage: Some("test_review".into()),
                review_cycle_count: 1,
                created_at_ms: now,
                updated_at_ms: now,
                merged_at_ms: None,
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-reg-1".into(),
                run_id: run_id.clone(),
                plan_id: plan_id.clone(),
                change_id: ch_id.clone(),
                repo_id: repo_id.clone(),
                repo_slug: "app".into(),
                delivery_mode: DeliveryMode::RemotePr,
                branch: "factory/d4-reg".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(42),
                pr_url: Some("https://github.com/org/app/pull/42?token=PR_URL_QUERY_SECRET".into()),
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                expected_head_sha: None,
                remote_head_sha: None,
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::default(),
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now,
            })
            .unwrap();

        // Seed our PR comments (including inline PEM opener, sensitive URL path/fragment/whitespace)
        // plus 205 newer unrelated PR events to verify run-scoped ledger + non-vacuous sanitization!
        store
            .record_external_event_if_new(&ExternalEventLedgerEntry {
                id: "ev-ours".into(),
                provider: "github".into(),
                repo_id: repo_id.clone(),
                pr_number: 42,
                external_event_id: "our-comment-1".into(),
                event_type: "review_comment".into(),
                head_sha: None,
                payload_json: serde_json::json!({
                    "change_id": ch_id,
                    "author": "bob ghp_AUTHOR_SECRET_LEAK",
                    "path": "src/lib.rs?password=PATH_SECRET_LEAK",
                    "body": "Fix it\nkey=\"-----BEGIN RSA PRIVATE KEY-----\nSENSITIVE_PEM_BODY_LINE_XYZ\n-----END RSA PRIVATE KEY-----\"\nAfter PEM",
                    "comment_url": "https://github.com/org/app/pull/42?token=QUERY_SECRET_999#discussion_r123"
                })
                .to_string(),
                observed_at_ms: now + 1,
                consumed_by_wait_id: None,
            })
            .unwrap();
        store
            .record_external_event_if_new(&ExternalEventLedgerEntry {
                id: "ev-ours-urls".into(),
                provider: "github".into(),
                repo_id: repo_id.clone(),
                pr_number: 42,
                external_event_id: "our-comment-2".into(),
                event_type: "review_comment".into(),
                head_sha: None,
                payload_json: serde_json::json!({
                    "change_id": ch_id,
                    "author": "alice",
                    "path": "src/main.rs",
                    "body": "Check anchor",
                    "comment_url": "https://github.com/org/app/pull/42#ghp_FRAG_SECRET_TOKEN"
                })
                .to_string(),
                observed_at_ms: now + 2,
                consumed_by_wait_id: None,
            })
            .unwrap();
        store
            .record_external_event_if_new(&ExternalEventLedgerEntry {
                id: "ev-ours-ws-url".into(),
                provider: "github".into(),
                repo_id: repo_id.clone(),
                pr_number: 42,
                external_event_id: "our-comment-3".into(),
                event_type: "review_comment".into(),
                head_sha: None,
                payload_json: serde_json::json!({
                    "change_id": ch_id,
                    "author": "carol",
                    "path": "src/ws.rs",
                    "body": "Whitespace URL",
                    "comment_url": " https://github.com/org/app/pull/42 "
                })
                .to_string(),
                observed_at_ms: now + 3,
                consumed_by_wait_id: None,
            })
            .unwrap();
        store
            .record_external_event_if_new(&ExternalEventLedgerEntry {
                id: "ev-ours-path-url".into(),
                provider: "github".into(),
                repo_id: repo_id.clone(),
                pr_number: 42,
                external_event_id: "our-comment-4".into(),
                event_type: "review_comment".into(),
                head_sha: None,
                payload_json: serde_json::json!({
                    "change_id": ch_id,
                    "author": "dave",
                    "path": "src/path.rs",
                    "body": "Path secret URL",
                    "comment_url": "https://github.com/org/ghp_PATH_SECRET_TOKEN/pull/42"
                })
                .to_string(),
                observed_at_ms: now + 4,
                consumed_by_wait_id: None,
            })
            .unwrap();
        for i in 0..205u32 {
            store
                .record_external_event_if_new(&ExternalEventLedgerEntry {
                    id: format!("ev-other-{i}"),
                    provider: "github".into(),
                    repo_id: repo_id.clone(),
                    pr_number: 900 + i,
                    external_event_id: format!("other-{i}"),
                    event_type: "review_comment".into(),
                    head_sha: None,
                    payload_json: r#"{"author":"stranger","body":"noise"}"#.into(),
                    observed_at_ms: now + 100 + i as i64,
                    consumed_by_wait_id: None,
                })
                .unwrap();
        }
    }

    // 1. P0-1: Tampered registered `verification-report.md` MUST fail with Err WITHOUT consuming
    //    the SQLite stage transition!
    let bad_att_id = "att-reg-tampered".to_string();
    let bad_art_dir = work_root.join("stages").join(&bad_att_id).join("artifacts");
    std::fs::create_dir_all(&bad_art_dir).unwrap();
    std::fs::write(bad_art_dir.join("verification-report.md"), "tampered").unwrap();
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: bad_att_id.clone(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "test_review".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Verify,
                stage_label: Some("Test & Review".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: Some(DEFAULT_HARNESS_ID.into()),
                persona_id: Some("adversarial-reviewer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: now,
                ended_at_ms: Some(now + 10),
            })
            .unwrap();
        store
            .upsert_artifact(&ArtifactRecord {
                id: "art-reg-tampered".into(),
                attempt_id: bad_att_id.clone(),
                name: "verification-report.md".into(),
                sha256: "0".repeat(64),
                rel_path: "artifacts/verification-report.md".into(),
                mime_type: "text/markdown".into(),
                created_at_ms: now + 5,
            })
            .unwrap();
    }
    let bad_res = state
        .engine
        .advance_after_stage_completion(&state.store, &run_id, &bad_att_id, None, None, None)
        .await;
    assert!(
        bad_res.is_err(),
        "P0-1: tampered verification-report.md MUST return Err, not silently overwrite"
    );
    assert_eq!(
        std::fs::read_to_string(bad_art_dir.join("verification-report.md")).unwrap(),
        "tampered",
        "tampered file must not be mutated on Err"
    );
    {
        let store = state.store.lock().unwrap();
        assert!(
            store.list_gates(true).unwrap().is_empty(),
            "failed advance must not open a gate or consume transition"
        );
    }

    // 2. P1-3 & P1-1: Explicit failed `test_review` with `BacktrackImplement` (whose report already
    //    has a bounded prior footer + narrative AFTER the footer) replaces ONLY the bounded footer,
    //    preserves the trailing narrative, AND stages `verification-report.md` into the remediation
    //    `implement` attempt while excluding an unrelated `Failed` crash attempt's artifact!
    let crash_att_id = "att-reg-crash".to_string();
    let crash_art_dir = work_root
        .join("stages")
        .join(&crash_att_id)
        .join("artifacts");
    std::fs::create_dir_all(&crash_art_dir).unwrap();
    let crash_bytes = b"should-not-stage";
    std::fs::write(crash_art_dir.join("crash-only.md"), crash_bytes).unwrap();

    let bt_att_id = "att-reg-bt".to_string();
    let bt_ended_at_ms = now + 40;
    let bt_art_dir = work_root.join("stages").join(&bt_att_id).join("artifacts");
    std::fs::create_dir_all(&bt_art_dir).unwrap();
    let prior_cycle_report = "# Verification Report\n\n## Cycle 1\nOld issue.\n\n<!-- factory:engine-checks-start -->\nOLD FOOTER\n<!-- factory:engine-checks-end -->\n\n## Cycle 2\nTrailing narrative must survive!\n";
    std::fs::write(
        bt_art_dir.join("verification-report.md"),
        prior_cycle_report,
    )
    .unwrap();
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: crash_att_id.clone(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "implement".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Implement,
                stage_label: Some("Implement".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: Some(DEFAULT_HARNESS_ID.into()),
                persona_id: Some("careful-implementer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Failed,
                verdict: None,
                outcome_transition: None,
                intervention_reason: Some("crashed".into()),
                started_at_ms: now + 20,
                ended_at_ms: Some(now + 25),
            })
            .unwrap();
        store
            .upsert_artifact(&ArtifactRecord {
                id: "art-reg-crash".into(),
                attempt_id: crash_att_id.clone(),
                name: "crash-only.md".into(),
                sha256: factory_memory::sha256_hex(crash_bytes),
                rel_path: "artifacts/crash-only.md".into(),
                mime_type: "text/markdown".into(),
                created_at_ms: now + 22,
            })
            .unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: bt_att_id.clone(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "test_review".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Verify,
                stage_label: Some("Test & Review".into()),
                attempt_no: 2,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: Some(DEFAULT_HARNESS_ID.into()),
                persona_id: Some("adversarial-reviewer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Failed,
                verdict: Some(StageVerdict::BacktrackImplement),
                outcome_transition: Some("backtrack_implement".into()),
                intervention_reason: None,
                started_at_ms: now + 30,
                ended_at_ms: Some(bt_ended_at_ms),
            })
            .unwrap();
        store
            .upsert_artifact(&ArtifactRecord {
                id: "art-reg-bt-vrep".into(),
                attempt_id: bt_att_id.clone(),
                name: "verification-report.md".into(),
                sha256: factory_memory::sha256_hex(prior_cycle_report.as_bytes()),
                rel_path: "artifacts/verification-report.md".into(),
                mime_type: "text/markdown".into(),
                created_at_ms: now + 35,
            })
            .unwrap();
    }

    let bt_out = state
        .engine
        .advance_after_stage_completion(&state.store, &run_id, &bt_att_id, None, None, None)
        .await
        .expect("BacktrackImplement advance should launch remediation implement");
    let rem_att = bt_out
        .launched_attempt
        .expect("remediation implement must launch");
    assert!(
        rem_att.started_at_ms >= bt_ended_at_ms,
        "remediation must start after the simulated backtrack completes"
    );
    let rem_dir = work_root.join("stages").join(&rem_att.id);

    let rem_vrep =
        std::fs::read_to_string(rem_dir.join("inputs/prior-artifacts/verification-report.md"))
            .expect("P1-1: BacktrackImplement verification-report.md must be staged");
    assert!(
        rem_vrep.contains("Trailing narrative must survive!"),
        "P1-1: BacktrackImplement report content must be staged into remediation implement:\n{rem_vrep}"
    );
    assert!(
        !rem_dir
            .join("inputs/prior-artifacts/crash-only.md")
            .exists(),
        "unrelated Failed attempt artifact must NOT be staged"
    );

    let rem_ctx_raw = std::fs::read_to_string(rem_dir.join("inputs/stage-context.json")).unwrap();
    assert!(
        rem_ctx_raw.len() <= 128 * 1024,
        "stage-context.json must stay <= 128 KiB, got {}",
        rem_ctx_raw.len()
    );
    let rem_ctx: serde_json::Value =
        serde_json::from_str(&rem_ctx_raw).expect("degraded stage-context.json must be valid JSON");
    assert!(
        !rem_ctx_raw.contains("PARAM_SECRET_SHOULD_DROP")
            && !rem_ctx_raw.contains("SENSITIVE_PEM_BODY_LINE_XYZ")
            && !rem_ctx_raw.contains("QUERY_SECRET_999")
            && !rem_ctx_raw.contains("PR_URL_QUERY_SECRET")
            && !rem_ctx_raw.contains("ghp_AUTHOR_SECRET_LEAK")
            && !rem_ctx_raw.contains("PATH_SECRET_LEAK"),
        "P0-3: sensitive values leaked into stage-context.json:\n{rem_ctx_raw}"
    );
    assert_eq!(rem_ctx["run"]["workflow_params"]["safe_mode"], "standard");
    assert!(rem_ctx["run"]["workflow_params"].get("api_key").is_none());

    // Shrink plan summary and spawn Controller Recovery to verify BOTH run-scoped PR feedback
    // AND exact `allowed_transitions` parity between `stage-context.json` and `launch-config.json`!
    {
        let store = state.store.lock().unwrap();
        let mut p = store.get_active_plan(&run_id).unwrap().unwrap();
        p.summary = "compact summary".into();
        store.upsert_plan(&p).unwrap();
        let mut stuck = rem_att.clone();
        stuck.status = StageAttemptStatus::NeedsIntervention;
        stuck.intervention_reason = Some("simulated stall".into());
        store.upsert_stage_attempt(&stuck).unwrap();
        let mut r = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        r.status = RunStatus::NeedsIntervention;
        r.intervention_reason = Some("simulated stall".into());
        store.upsert_run(&r).unwrap();
        // Resolved gate with nested sensitive key inside allowlisted `answers` object!
        store
            .register_gate_request(&GateRecord {
                id: "gate-reg-nested".into(),
                run_id: run_id.clone(),
                attempt_id: bt_att_id.clone(),
                gate_type: GateType::StageApproval,
                status: GateStatus::Pending,
                request: GatePayload::StageApproval {
                    stage_id: "test_review".into(),
                    artifact_ids: vec![],
                    memory_proposal_ids: vec![],
                },
                response: None,
                created_at_ms: now + 1,
                resolved_at_ms: None,
            })
            .unwrap();
        store
            .resolve_gate(
                "gate-reg-nested",
                &serde_json::json!({
                    "transition": "approve",
                    "note": "Looks good",
                    "answers": {
                        "safe_choice": "yes",
                        "api_token": "NESTED_GATE_SECRET_LEAK"
                    }
                }),
                now + 5,
            )
            .unwrap();
    }
    let ctrl_att = state
        .engine
        .spawn_controller_recovery_for_stuck_attempt(
            &state.store,
            &run_id,
            &rem_att.id,
            Some("inspect"),
            true,
        )
        .await
        .expect("controller recovery spawn")
        .expect("controller attempt created");
    let ctrl_dir = work_root.join("stages").join(&ctrl_att.id);
    let ctrl_ctx: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(ctrl_dir.join("inputs/stage-context.json")).unwrap(),
    )
    .unwrap();
    let ctrl_launch: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(ctrl_dir.join("stage.env.json")).unwrap())
            .unwrap();
    assert_eq!(
        ctrl_ctx["run"]["allowed_transitions"],
        serde_json::json!(["reingest", "retry_stage", "escalate"])
    );
    assert_eq!(
        ctrl_ctx["run"]["allowed_transitions"], ctrl_launch["allowed_transitions"],
        "controller stage-context.json and stage.env.json allowed_transitions must match"
    );
    let pr_comments = ctrl_ctx["feedback"]["pr_comments"].as_array().unwrap();
    assert_eq!(pr_comments.len(), 4);
    let by_body = |needle: &str| -> &serde_json::Value {
        pr_comments
            .iter()
            .find(|c| c["body"].as_str().unwrap_or("").contains(needle))
            .unwrap_or_else(|| panic!("expected PR comment containing `{needle}`: {pr_comments:?}"))
    };
    let c1 = by_body("After PEM");
    assert_eq!(c1["author"], "[REDACTED_SENSITIVE_LINE]");
    assert_eq!(c1["path"], "[REDACTED_SENSITIVE_LINE]");
    assert_eq!(
        c1["comment_url"],
        "https://github.com/org/app/pull/42#discussion_r123"
    );
    assert_eq!(
        c1["body"], "Fix it\n[REDACTED_PEM_BLOCK]\nAfter PEM",
        "inline PEM block must be replaced cleanly while preserving benign surrounding text: {c1:?}"
    );
    // Sensitive `#ghp_...` fragment stripped, keeping clean base URL!
    assert_eq!(
        by_body("Check anchor")["comment_url"],
        "https://github.com/org/app/pull/42"
    );
    // Raw whitespace URL rejected -> explicit JSON null property!
    assert_eq!(
        by_body("Whitespace URL").get("comment_url"),
        Some(&serde_json::Value::Null)
    );
    // Token-shaped URL path rejected -> explicit JSON null property!
    assert_eq!(
        by_body("Path secret URL").get("comment_url"),
        Some(&serde_json::Value::Null)
    );
    // Retained change PR URL has query stripped (non-vacuous check on retained `plan.changes[0].prs[0]`)!
    assert_eq!(
        ctrl_ctx["plan"]["changes"][0]["prs"][0]["pr_url"],
        "https://github.com/org/app/pull/42"
    );
    // Retained gate decision preserves benign `answers.safe_choice` while dropping `answers.api_token`!
    let gate_decs = ctrl_ctx["feedback"]["gate_decisions"].as_array().unwrap();
    assert_eq!(gate_decs.len(), 1);
    assert_eq!(gate_decs[0]["response"]["answers"]["safe_choice"], "yes");
    assert!(
        gate_decs[0]["response"]["answers"]
            .get("api_token")
            .is_none(),
        "nested sensitive gate answer key must be dropped"
    );
    let ctrl_ctx_str = serde_json::to_string(&ctrl_ctx).unwrap();
    for forbidden in [
        "PARAM_SECRET_SHOULD_DROP",
        "SENSITIVE_PEM_BODY_LINE_XYZ",
        "QUERY_SECRET_999",
        "PR_URL_QUERY_SECRET",
        "ghp_AUTHOR_SECRET_LEAK",
        "PATH_SECRET_LEAK",
        "ghp_FRAG_SECRET_TOKEN",
        "ghp_PATH_SECRET_TOKEN",
        "NESTED_GATE_SECRET_LEAK",
    ] {
        assert!(
            !ctrl_ctx_str.contains(forbidden),
            "forbidden secret `{forbidden}` leaked into compact controller stage-context.json"
        );
    }

    // P1: Exercise the FINAL minimal `<= 128 KiB` fallback directly (oversized `requirement.title`
    // > 130 KiB) and verify `truncated: true` STILL preserves controller `allowed_transitions`!
    {
        let store = state.store.lock().unwrap();
        let mut prev_ctrl = ctrl_att.clone();
        prev_ctrl.status = StageAttemptStatus::NeedsIntervention;
        prev_ctrl.ended_at_ms = Some(prev_ctrl.started_at_ms + 10);
        store.upsert_stage_attempt(&prev_ctrl).unwrap();
        store
            .mark_attempt_process_exited_only(&prev_ctrl.id, prev_ctrl.started_at_ms + 10)
            .unwrap();
        let mut req = store
            .list_requirements()
            .unwrap()
            .into_iter()
            .find(|r| r.id == req_id)
            .unwrap();
        req.title = "T".repeat(140_000);
        store.upsert_requirement(&req).unwrap();
    }
    let ctrl_min_att = state
        .engine
        .spawn_controller_recovery_for_stuck_attempt(
            &state.store,
            &run_id,
            &rem_att.id,
            Some("minimal fallback"),
            true,
        )
        .await
        .expect("controller recovery minimal fallback spawn")
        .expect("controller minimal attempt created");
    let ctrl_min_dir = work_root.join("stages").join(&ctrl_min_att.id);
    let ctrl_min_raw =
        std::fs::read_to_string(ctrl_min_dir.join("inputs/stage-context.json")).unwrap();
    assert!(ctrl_min_raw.len() <= 128 * 1024);
    let ctrl_min_ctx: serde_json::Value = serde_json::from_str(&ctrl_min_raw).unwrap();
    assert_eq!(ctrl_min_ctx["truncated"], true);
    assert_eq!(
        ctrl_min_ctx["run"]["allowed_transitions"],
        serde_json::json!(["reingest", "retry_stage", "escalate"]),
        "minimal fallback must preserve controller allowed_transitions parity"
    );
    // Restore short requirement title for the rest of the test.
    {
        let store = state.store.lock().unwrap();
        let mut req = store
            .list_requirements()
            .unwrap()
            .into_iter()
            .find(|r| r.id == req_id)
            .unwrap();
        req.title = "Regression matrix".into();
        store.upsert_requirement(&req).unwrap();
    }

    // P1-3: On a passing `test_review` carrying a prior bounded footer + trailing narrative,
    // `append_engine_checks_footer` replaces ONLY the bounded block and preserves trailing text!
    let pass_att_id = "att-reg-pass-footer".to_string();
    let pass_art_dir = work_root
        .join("stages")
        .join(&pass_att_id)
        .join("artifacts");
    std::fs::create_dir_all(&pass_art_dir).unwrap();
    std::fs::write(
        pass_art_dir.join("verification-report.md"),
        prior_cycle_report,
    )
    .unwrap();
    let pass_ts = ctrl_min_att.started_at_ms + 500;
    {
        let store = state.store.lock().unwrap();
        let mut r = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        r.status = RunStatus::Running;
        r.intervention_reason = None;
        store.upsert_run(&r).unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: pass_att_id.clone(),
                run_id: run_id.clone(),
                change_id: Some(ch_id.clone()),
                stage_id: "test_review".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Verify,
                stage_label: Some("Test & Review".into()),
                attempt_no: 3,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: Some(DEFAULT_HARNESS_ID.into()),
                persona_id: Some("adversarial-reviewer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::Succeeded,
                verdict: Some(StageVerdict::Pass),
                outcome_transition: Some("pass".into()),
                intervention_reason: None,
                started_at_ms: pass_ts,
                ended_at_ms: Some(pass_ts + 10),
            })
            .unwrap();
        store
            .upsert_artifact(&ArtifactRecord {
                id: "art-reg-pass-vrep".into(),
                attempt_id: pass_att_id.clone(),
                name: "verification-report.md".into(),
                sha256: factory_memory::sha256_hex(prior_cycle_report.as_bytes()),
                rel_path: "artifacts/verification-report.md".into(),
                mime_type: "text/markdown".into(),
                created_at_ms: pass_ts + 5,
            })
            .unwrap();
    }
    let _pass_out = state
        .engine
        .advance_after_stage_completion(&state.store, &run_id, &pass_att_id, None, None, None)
        .await
        .expect("passing test_review with prior bounded footer should succeed");
    let pass_stored_vrep = {
        let store = state.store.lock().unwrap();
        store
            .list_artifacts()
            .unwrap()
            .into_iter()
            .find(|a| a.attempt_id == pass_att_id && a.name == "verification-report.md")
            .expect("finalized pass verification-report.md record")
    };
    let pass_final_md = std::fs::read_to_string(
        work_root
            .join("stages")
            .join(&pass_att_id)
            .join(&pass_stored_vrep.rel_path),
    )
    .unwrap();
    assert!(
        pass_final_md.contains("Trailing narrative must survive!")
            && !pass_final_md.contains("OLD FOOTER")
            && pass_final_md.contains("<!-- factory:engine-checks-start -->")
            && pass_final_md.contains("## Engine Verification Summary (Coordinator-Verified)")
            && pass_final_md.contains("<!-- factory:engine-checks-end -->"),
        "P1-3: bounded footer replacement failed:\n{pass_final_md}"
    );

    // 3. P1: Legacy v1 operator retry MUST include `## Expected Artifacts` with declared outputs!
    let v1_run_id = "run-reg-v1".to_string();
    let v1_stuck_id = "att-reg-v1-rev".to_string();
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_run(&Run {
                ephemeral: false,
                id: v1_run_id.clone(),
                requirement_id: req_id.clone(),
                workflow_id: "feature-sdlc".into(),
                workflow_yaml: factory_domain::DEFAULT_WORKFLOW_YAML.into(),
                workflow_params: BTreeMap::new(),
                pinned_delivery_modes: BTreeMap::new(),
                auto_merge_when_green: false,
                harness_id: DEFAULT_HARNESS_ID.into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: Some(work_root.to_string_lossy().into_owned()),
                status: RunStatus::NeedsIntervention,
                current_stage: "review".into(),
                intervention_reason: Some("transient error".into()),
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
            .upsert_stage_attempt(&StageAttempt {
                id: v1_stuck_id.clone(),
                run_id: v1_run_id.clone(),
                change_id: None,
                stage_id: "review".into(),
                stage_kind: StageKind::Harness,
                board_column: SemanticBoardColumn::Verify,
                stage_label: Some("Review".into()),
                attempt_no: 1,
                parent_attempt_id: None,
                transition_reason: None,
                node_id: Some(NodeId::local()),
                harness_id: Some(DEFAULT_HARNESS_ID.into()),
                persona_id: Some("adversarial-reviewer".into()),
                mux_handle: None,
                last_event_offset: 0,
                status: StageAttemptStatus::NeedsIntervention,
                verdict: None,
                outcome_transition: None,
                intervention_reason: Some("transient error".into()),
                started_at_ms: now,
                ended_at_ms: Some(now + 10),
            })
            .unwrap();
    }
    let v1_retry = state
        .engine
        .intervene_run_with_verified_inputs(
            &state.store,
            &v1_run_id,
            InterveneAction::RetryStage,
            Some("try again"),
            None,
            None,
            None,
        )
        .await
        .expect("v1 operator retry should succeed");
    let v1_retry_att_id = v1_retry.attempt_id.expect("retry attempt id");
    let v1_prompt = std::fs::read_to_string(
        work_root
            .join("stages")
            .join(&v1_retry_att_id)
            .join("stage-prompt.md"),
    )
    .unwrap();
    assert!(
        v1_prompt.contains("## Expected Artifacts")
            && v1_prompt.contains("review.md")
            && v1_prompt.contains("arch-check.json"),
        "legacy v1 retry prompt must include declared stage outputs:\n{v1_prompt}"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
