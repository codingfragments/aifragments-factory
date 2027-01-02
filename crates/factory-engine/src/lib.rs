pub mod admission;
pub mod bundles;
pub mod checks;
pub mod dag;
pub mod error;
pub mod local_delivery;
pub mod orchestrator;
pub mod plan_v2;
pub mod repo_resolver;
pub mod restack;
pub mod sensor;
pub mod v2_runtime;
pub mod workflow_v2;
pub mod worktrees;

pub use admission::{AdmissionDecision, StageAdmissionController};
pub use bundles::{BundleBuilder, BundleManifest, BundleManifestEntry, PublishedBundle};
pub use checks::{
    DocsCheckStatus, DocsCheckSummary, evaluate_living_docs, parse_memory_proposals,
    run_cross_arch_check,
};
pub use dag::{
    DagDecision, decide_stage_completion, decide_stage_gate_resolution, find_stage,
    parse_and_validate_workflow, validate_workflow,
};
pub use error::{EngineError, EngineResult};
pub use local_delivery::{
    LOCAL_MERGE_GATE_STAGE_ID, LocalMergeBlockKind, LocalRepoDeliveryOutcome, RemoteProbeResult,
    deliver_single_local_repo, detect_repo_has_git_remote, integration_branch_for_run,
    probe_repo_git_remote, resolve_effective_repo_delivery_mode,
};
pub use orchestrator::{
    FactoryEngine, GateAdvanceFailure, PrResultEntryJson, StageAdvanceOutcome,
    StartRequirementInput, StartedRun, parse_pr_result_json, render_canonical_arch_check_example,
    render_canonical_memory_proposals_example, render_canonical_plan_yaml_example,
    render_canonical_pr_result_example,
};
pub use plan_v2::{
    PlanChangeSpecYaml, PlanDeliveryOverrideYaml, PlanSpecYaml, ReplanOutcome,
    analyze_plan_concurrency, apply_plan_delivery_override, build_change_workspace,
    effective_max_concurrent_changes, extract_plan_delivery_override, glob_patterns_may_overlap,
    order_changes_by_plan, parse_and_validate_plan_yaml, select_ready_changes,
    supersede_active_plan_for_replan, supersede_active_plan_with_optional_draft,
};
pub use repo_resolver::{
    MIRROR_FETCH_REFSPEC, NodeRepoResolver, ResolvedNodeRepo, normalize_git_remote_for_compare,
};
pub use restack::{
    ArtifactInputManifest, ConflictRepoContext, PinnedArtifactInputs, RestackOutcome,
    conflict_repo_id_from_attempt_chain, materialize_resolved_diff_for_merge_verifier,
    materialize_resolved_diff_pinned, restack_change_repo_pr, verify_required_artifact_inputs,
    write_verified_artifact_inputs,
};
pub use sensor::{
    SensorEvaluationOutcome, evaluate_poll_batch_in_store, evaluate_poll_batch_in_store_on_node,
    poll_and_evaluate_external_wait, poll_and_evaluate_external_wait_on_node,
};
pub use v2_runtime::{
    V2TransitionTarget, build_human_stage_and_gate, build_wait_stage_and_external_wait,
    find_stage_v2, open_human_stage_decision, resolve_attempt_v2_transition_target,
    resolve_transition_target_from_key, stage_requires_concurrency_review,
};
pub use workflow_v2::{
    BMAD_AGILE_V2_YAML, BUGFIX_FAST_V2_YAML, BUILTIN_WORKFLOW_YAMLS, CompiledWorkflowV2,
    DOC_SYNC_V2_YAML, FEATURE_SDLC_V2_YAML, GSD_WAVES_V2_YAML, OPENSPEC_BROWNFIELD_V2_YAML,
    RALPH_ORACLE_V2_YAML, REFACTOR_STACKED_V2_YAML, RESEARCH_SPIKE_V2_YAML,
    SUPERPOWERS_TDD_V2_YAML, adapt_v1_to_v2, builtin_workflow_catalog,
    compile_workflow_with_params, is_legacy_v1_yaml, load_builtin_workflow_yaml,
    load_workflows_from_dir, load_workflows_with_paths, parse_and_validate_workflow_v2,
    referenced_persona_ids, validate_workflow_v2, workflow_needs_implicit_singleton_change,
};
pub use worktrees::{
    ChangedPathEntry, ChangedPathKind, NewlyCreatedWorkspaceResources, RepoDiffSnapshot,
    WorkspaceDiffReport, WorkspaceManifest, WorktreeManager,
};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use async_trait::async_trait;
    use factory_domain::*;
    use factory_harness::PiHarnessAdapter;
    use factory_memory::TopologyConfig;
    use factory_mux::{BlockStatus, MultiplexerAdapter, MuxError, MuxHealth, MuxResult};
    use factory_store::{FactoryStore, StoreError, demo};
    use factory_transport::LocalTransport;

    use super::*;

    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "factory-engine-test-{tag}-{}-{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn init_git_repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.email", "test@factory.local"]);
        run_git(&["config", "user.name", "Factory Test"]);
        fs::write(dir.join("readme.md"), "# Test Repo\n").unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn hello() -> i32 { 1 }\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "initial"]);
    }

    fn seed_registry_for_demo_personas(reg_root: &Path) {
        for skill in [
            "repo-discovery",
            "adr-reader",
            "grill-me",
            "architecture-check",
            "rust-workspace",
            "sveltekit-tailwind",
            "cross-arch-check",
            "living-docs",
        ] {
            let dir = reg_root.join("skills").join(skill);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("SKILL.md"), format!("# {skill}\n")).unwrap();
        }
        fs::create_dir_all(reg_root.join("extensions")).unwrap();
    }

    struct FakeMux {
        spawned: std::sync::Mutex<Vec<SpawnSpec>>,
        fail_next_spawn: AtomicBool,
    }

    impl FakeMux {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                spawned: std::sync::Mutex::new(Vec::new()),
                fail_next_spawn: AtomicBool::new(false),
            })
        }
    }

    #[async_trait]
    impl MultiplexerAdapter for FakeMux {
        fn kind(&self) -> MuxKind {
            MuxKind::Rex
        }
        async fn check_available(&self) -> MuxResult<MuxHealth> {
            Ok(MuxHealth {
                kind: MuxKind::Rex,
                available: true,
                version: Some("test".into()),
                message: None,
            })
        }
        async fn ensure_session(&self, label: &str, _cwd: &str) -> MuxResult<String> {
            Ok(format!("session:{label}"))
        }
        async fn spawn_block(&self, session_id: &str, spec: SpawnSpec) -> MuxResult<MuxHandle> {
            if self.fail_next_spawn.swap(false, Ordering::SeqCst) {
                return Err(MuxError::CommandFailed {
                    command: "fake spawn".into(),
                    exit_code: 1,
                    stderr: "simulated mux spawn failure".into(),
                });
            }
            let idx = {
                let mut list = self.spawned.lock().unwrap();
                list.push(spec.clone());
                list.len()
            };
            Ok(MuxHandle {
                node_id: NodeId::local(),
                mux_kind: MuxKind::Rex,
                session_id: session_id.to_string(),
                window_id: format!("win:{idx}"),
                block_id: format!("blk:{idx}"),
                session_label: spec.session_label,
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
        async fn send_input(
            &self,
            _handle: &MuxHandle,
            _text: &str,
            _submit: bool,
        ) -> MuxResult<()> {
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
            _handle: &MuxHandle,
        ) -> MuxResult<FocusOutcome> {
            Ok(FocusOutcome::Focused {
                client_id: "fake".into(),
            })
        }
    }

    #[tokio::test]
    async fn worktrees_isolate_concurrent_runs_roll_back_on_partial_error_and_track_deletions() {
        let tmp = make_tmp_dir("git-wt");
        let repo_api_dir = tmp.join("origin/api");
        let repo_sdk_dir = tmp.join("origin/sdk");
        init_git_repo(&repo_api_dir);
        init_git_repo(&repo_sdk_dir);

        let transport = LocalTransport::local();
        let mgr = WorktreeManager::new(tmp.join("work"));

        let api_repo = Repository {
            id: "r-api".into(),
            project_id: "p-atlas".into(),
            slug: "api".into(),
            git_url: None,
            rel_path: None,
            local_path: repo_api_dir.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "backend".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        };
        let sdk_repo = Repository {
            id: "r-sdk".into(),
            project_id: "p-atlas".into(),
            slug: "sdk".into(),
            git_url: None,
            rel_path: None,
            local_path: repo_sdk_dir.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "client".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        };

        // P1 #4: Duplicate repo inputs fail BEFORE creating any worktree
        assert!(matches!(
            mgr.prepare_workspace(
                &transport,
                "atlas",
                "req-dup",
                "dup",
                &[api_repo.clone(), api_repo.clone()],
                None,
            )
            .await,
            Err(EngineError::Workspace(WorkspaceError::DuplicateRepoId(_)))
        ));
        assert!(!tmp.join("work/worktrees/atlas/req-dup").exists());

        // P1 #4: Failing on repo #2 rolls back repo #1's newly created worktree cleanly!
        let bad_repo = Repository {
            id: "r-bad".into(),
            project_id: "p-atlas".into(),
            slug: "bad".into(),
            git_url: None,
            rel_path: None,
            local_path: tmp
                .join("origin/nonexistent")
                .to_string_lossy()
                .into_owned(),
            default_branch: "main".into(),
            arch_role: "bad".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        };
        assert!(
            mgr.prepare_workspace(
                &transport,
                "atlas",
                "req-partial",
                "partial-fail",
                &[api_repo.clone(), bad_repo],
                None,
            )
            .await
            .is_err()
        );
        assert!(
            !tmp.join("work/worktrees/atlas/req-partial/repos/api")
                .exists()
        );

        // Two concurrent valid workspaces on the same `api` repo
        let topo = TopologyConfig::parse_yaml(
            "project: atlas\nrepos:\n  - slug: sdk\n    depends_on: [api]\n  - slug: api\n",
            "topology.yaml",
        )
        .unwrap();
        let ws1 = mgr
            .prepare_workspace(
                &transport,
                "atlas",
                "req-01",
                "feature-one",
                std::slice::from_ref(&api_repo),
                Some(&topo),
            )
            .await
            .unwrap();
        let ws2 = mgr
            .prepare_workspace(
                &transport,
                "atlas",
                "req-02",
                "feature-two",
                &[api_repo.clone(), sdk_repo.clone()],
                Some(&topo),
            )
            .await
            .unwrap();
        assert_eq!(ws1.active_cwd, ws1.repos[0].path);
        assert_eq!(ws2.active_cwd, ws2.root);

        // P1 #7: Deleting the only changed source file MUST show up in changed_entries & Living-Docs!
        fs::remove_file(Path::new(&ws1.repos[0].path).join("src/lib.rs")).unwrap();
        let diff1 = mgr.collect_workspace_diffs(&transport, &ws1).await.unwrap();
        assert_eq!(diff1.repos[0].changed_entries.len(), 1);
        assert_eq!(
            diff1.repos[0].changed_entries[0].kind,
            ChangedPathKind::Deleted
        );
        let docs_on_delete = evaluate_living_docs(&diff1.all_changed_entries(), None);
        assert_eq!(docs_on_delete.status, DocsCheckStatus::NeedsReview);
        assert_eq!(docs_on_delete.code_files_changed, 1);

        // File with spaces & untracked file both preserved cleanly via `-z`
        fs::write(
            Path::new(&ws2.repos[1].path).join("src/my file.rs"),
            "pub fn x() {}\n",
        )
        .unwrap();
        let diff2 = mgr.collect_workspace_diffs(&transport, &ws2).await.unwrap();
        assert_eq!(diff2.dirty_repo_slugs(), vec!["sdk"]);
        assert!(
            diff2.repos[1]
                .changed_paths
                .contains(&"src/my file.rs".to_string())
        );
        assert!(diff2.repos[1].unified_diff.contains("pub fn x"));

        // P1 #7: Renaming a code file into docs/ keeps the old code path as Deleted!
        let run_git_wt2 = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(&ws2.repos[0].path)
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        fs::create_dir_all(Path::new(&ws2.repos[0].path).join("docs")).unwrap();
        run_git_wt2(&["mv", "src/lib.rs", "docs/moved.md"]);
        run_git_wt2(&["commit", "-m", "rename code into docs"]);
        let diff_rename = mgr.collect_workspace_diffs(&transport, &ws2).await.unwrap();
        assert!(
            diff_rename.repos[0]
                .changed_entries
                .iter()
                .any(|e| { e.rel_path == "src/lib.rs" && e.kind == ChangedPathKind::Deleted })
        );
        assert!(diff_rename.repos[0].changed_entries.iter().any(|e| {
            e.rel_path == "docs/moved.md" && e.kind == ChangedPathKind::ModifiedOrAdded
        }));

        // P2: Replay-safe cleanup (calling twice succeeds!)
        mgr.cleanup_workspace(&transport, &ws1, std::slice::from_ref(&api_repo))
            .await
            .unwrap();
        mgr.cleanup_workspace(&transport, &ws1, std::slice::from_ref(&api_repo))
            .await
            .unwrap();
        mgr.cleanup_workspace(&transport, &ws2, &[api_repo, sdk_repo])
            .await
            .unwrap();

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn bundle_builder_is_strictly_immutable_and_rejects_missing_or_symlinked_resources() {
        let tmp = make_tmp_dir("bundle");
        let reg = tmp.join("registry");
        seed_registry_for_demo_personas(&reg);

        let transport = LocalTransport::local();
        let builder = BundleBuilder::new(tmp.join("work"), Some(reg.clone()));

        let mut persona = ResolvedPersona {
            id: "staff-architect".into(),
            name: "Staff Architect".into(),
            role: "Plan".into(),
            system_instructions: "Plan cleanly.".into(),
            models: vec![ModelSpec {
                provider: "anthropic".into(),
                id: "claude-opus-4-6".into(),
                thinking: ThinkingLevel::High,
            }],
            max_transient_errors_before_failover: 2,
            stage_budget_cap_usd: Some(3.0),
            skills: vec!["grill-me".into()],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        };

        let first = builder
            .build_and_publish(&transport, &persona, "# Mem", "plan", "Draft plan")
            .await
            .unwrap();
        assert!(!first.cache_hit);
        assert!(first.remote_dir.join("skills/grill-me/SKILL.md").exists());

        // Second call reuses immutable bundle
        let second = builder
            .build_and_publish(&transport, &persona, "# Mem", "plan", "Draft plan")
            .await
            .unwrap();
        assert!(second.cache_hit);

        // P1 #4: Tampering with a published bundle FILE while keeping manifest.json unchanged
        // MUST yield BundleIntegrityConflict (never blindly trust manifest header!)
        fs::write(first.remote_dir.join("persona.md"), "TAMPERED").unwrap();
        assert!(matches!(
            builder
                .build_and_publish(&transport, &persona, "# Mem", "plan", "Draft plan")
                .await,
            Err(EngineError::BundleIntegrityConflict { .. })
        ));

        // P1 #5: Tampering with published manifest MUST yield BundleIntegrityConflict (never overwrite!)
        fs::write(
            first.remote_dir.join("manifest.json"),
            r#"{"bundle_hash":"tampered","persona_id":"x","files":[]}"#,
        )
        .unwrap();
        assert!(matches!(
            builder
                .build_and_publish(&transport, &persona, "# Mem", "plan", "Draft plan")
                .await,
            Err(EngineError::BundleIntegrityConflict { .. })
        ));

        // P1 #6: Missing declared skill MUST fail explicitly!
        persona.skills.push("nonexistent-skill".into());
        assert!(matches!(
            builder
                .build_and_publish(&transport, &persona, "# Mem", "plan", "Draft plan")
                .await,
            Err(EngineError::InvalidBundleResource { .. })
        ));

        // P1 #6: Absent registry when persona declares skills MUST fail explicitly!
        let no_reg_builder = BundleBuilder::new(tmp.join("work2"), None);
        assert!(matches!(
            no_reg_builder
                .build_and_publish(&transport, &persona, "# Mem", "plan", "Draft plan")
                .await,
            Err(EngineError::InvalidBundleResource { .. })
        ));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn workflow_rejects_forward_cycles_unroutable_blockers_escalate_and_living_docs_requires_reason()
     {
        // P1 #9: Forward `next` cycle rejected
        let cyclic = r#"
id: bad-cycle
stages:
  - id: a
    persona: p
    next: b
  - id: b
    persona: p
    next: a
"#;
        assert!(matches!(
            parse_and_validate_workflow(cyclic),
            Err(EngineError::InvalidWorkflow { .. })
        ));

        // P1 #9: Cross-Arch blocker with no backtrack target escalates (never passes!)
        let no_backtrack_wf = parse_and_validate_workflow(
            "id: nb\nstages:\n  - id: review\n    persona: p\n    checks: [cross-arch]\n",
        )
        .unwrap();
        let att = StageAttempt {
            id: "a1".into(),
            run_id: "r1".into(),
            change_id: None,
            stage_id: "review".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Verify,
            stage_label: None,
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("p".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 1,
            ended_at_ms: Some(2),
        };
        let blocker = ArchCheckReport {
            verdict: ArchCheckVerdict::Fail,
            violations: vec![ArchViolation {
                severity: ArchViolationSeverity::HardBlocker,
                origin: ArchViolationOrigin::DeclaredRule,
                rule_ref: "r".into(),
                repo: "core".into(),
                file: "src/lib.rs".into(),
                summary: "bad".into(),
                suggested_fix: "fix".into(),
            }],
        };
        assert!(matches!(
            decide_stage_completion(
                &no_backtrack_wf,
                &att,
                std::slice::from_ref(&att),
                Some(&blocker),
                false
            )
            .unwrap(),
            DagDecision::EscalateUnroutableBlocker { .. }
                | DagDecision::EscalateRecoverableTransition { .. }
        ));

        // P2: Bare `no_docs_impact` or negated statement MUST NOT justify skipping docs!
        let entries = vec![ChangedPathEntry {
            repo_slug: "core".into(),
            rel_path: "src/lib.rs".into(),
            kind: ChangedPathKind::ModifiedOrAdded,
        }];
        assert_eq!(
            evaluate_living_docs(&entries, Some("not no_docs_impact")).status,
            DocsCheckStatus::NeedsReview
        );
        assert_eq!(
            evaluate_living_docs(&entries, Some("no_docs_impact:   ")).status,
            DocsCheckStatus::NeedsReview
        );
        assert_eq!(
            evaluate_living_docs(&entries, Some("no_docs_impact: internal refactor only")).status,
            DocsCheckStatus::NoImpactJustified
        );
    }

    #[tokio::test]
    async fn full_6_stage_e2e_enforces_durable_gates_replay_safety_takeover_and_launch_failures() {
        let tmp = make_tmp_dir("e2e-6stage");
        let repo_dir = tmp.join("origin/factory");
        let reg_dir = tmp.join("registry");
        let mem_dir = tmp.join("memory");
        init_git_repo(&repo_dir);
        seed_registry_for_demo_personas(&reg_dir);

        // Seed valid Layer 1 topology.yaml with a deterministic rule
        fs::create_dir_all(mem_dir.join("projects/aifragments-factory")).unwrap();
        fs::write(
            mem_dir.join("projects/aifragments-factory/topology.yaml"),
            "project: aifragments-factory\nrepos:\n  - slug: aifragments-factory\n    merge_order: 1\n",
        )
        .unwrap();

        let store_inner = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store_inner).unwrap();
        store_inner
            .upsert_project(&Project {
                id: "proj-factory".into(),
                slug: "aifragments-factory".into(),
                name: "aifragments-factory".into(),
                workflow_id: "default-sdlc-v1".into(),
                memory_root: mem_dir.to_string_lossy().into_owned(),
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
        store_inner
            .upsert_repository(&Repository {
                id: "repo-factory".into(),
                project_id: "proj-factory".into(),
                slug: "aifragments-factory".into(),
                git_url: None,
                rel_path: None,
                local_path: repo_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "monorepo-core".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            })
            .unwrap();
        let store = std::sync::Mutex::new(store_inner);

        let mux = FakeMux::new();
        let engine = FactoryEngine::new(
            Arc::new(LocalTransport::local()),
            mux.clone(),
            Arc::new(PiHarnessAdapter::new().with_host_agent_dir(None)),
            tmp.join("work"),
            Some(reg_dir.clone()),
        );

        // 1. Start requirement -> Stage 1: discover
        let started = engine
            .start_requirement(
                &store,
                StartRequirementInput {
                    project_id: "proj-factory".into(),
                    title: "Full six-stage E2E".into(),
                    description: "Walk discover, plan, implement, test, review, and pr_deploy"
                        .into(),
                    target_repo_ids: vec!["repo-factory".into()],
                    work_kind: None,
                    workflow_yaml: None,
                    workflow_preset: None,
                    workflow_params: Default::default(),
                    harness_id: None,
                    node_id: None,
                    node_group_id: None,
                    parent_run_id: None,
                },
            )
            .await
            .unwrap();
        let run_id = started.run.id.clone();

        // Helper to mark an attempt Succeeded/Pass
        let complete_att = |att: &StageAttempt| {
            let mut done = att.clone();
            done.status = StageAttemptStatus::Succeeded;
            done.verdict = Some(StageVerdict::Pass);
            done.ended_at_ms = Some(1000);
            store.lock().unwrap().upsert_stage_attempt(&done).unwrap();
        };

        // Stage 1: discover -> Stage 2: plan
        complete_att(&started.initial_attempt);
        let adv_plan = engine
            .advance_after_stage_completion(
                &store,
                &run_id,
                &started.initial_attempt.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        let plan_att = adv_plan.launched_attempt.unwrap();
        assert_eq!(plan_att.stage_id, "plan");

        // P0 #2: Replaying discover completion MUST be rejected with TransitionConflict!
        assert!(matches!(
            engine
                .advance_after_stage_completion(
                    &store,
                    &run_id,
                    &started.initial_attempt.id,
                    None,
                    None,
                    None
                )
                .await,
            Err(EngineError::Store(StoreError::TransitionConflict(_)))
        ));

        // Stage 2: plan -> test P0 #1: a resolved StageApproval gate on an UNCOMPLETED/UNCONSUMED
        // attempt MUST be rejected (cannot bypass completed-stage checks!)
        let forged_gate = GateRecord {
            id: "gate-forged-bypass".into(),
            run_id: run_id.clone(),
            attempt_id: plan_att.id.clone(),
            gate_type: GateType::StageApproval,
            status: GateStatus::Pending,
            request: GatePayload::StageApproval {
                stage_id: "plan".into(),
                artifact_ids: vec![],
                memory_proposal_ids: vec![],
            },
            response: None,
            created_at_ms: 1500,
            resolved_at_ms: None,
        };
        store
            .lock()
            .unwrap()
            .register_gate_request(&forged_gate)
            .unwrap();
        store
            .lock()
            .unwrap()
            .resolve_gate(
                &forged_gate.id,
                &serde_json::json!({"approved": true}),
                1501,
            )
            .unwrap();
        // Coordinator-only StageApproval gates MUST NOT enter worker `.res.json` delivery (RFC-004 §3.4)!
        assert!(matches!(
            store
                .lock()
                .unwrap()
                .mark_gate_delivered(&forged_gate.id, 1502),
            Err(StoreError::GateConflict { .. })
        ));
        assert!(matches!(
            engine
                .advance_after_stage_gate(&store, &run_id, &forged_gate.id)
                .await,
            Err(EngineError::Store(StoreError::TransitionConflict(_)))
        ));

        // Stage 2: plan -> opens Gate 1 (Plan Approval)
        complete_att(&plan_att);
        let adv_gate1 = engine
            .advance_after_stage_completion(&store, &run_id, &plan_att.id, None, None, None)
            .await
            .unwrap();
        let gate1 = adv_gate1.opened_gate.unwrap();

        // P0 #1: Attempting to advance BEFORE resolving gate1 MUST fail!
        assert!(matches!(
            engine
                .advance_after_stage_gate(&store, &run_id, &gate1.id)
                .await,
            Err(EngineError::Store(StoreError::TransitionConflict(_)))
        ));

        // Durably resolve gate1 as approved -> launches Stage 3: implement
        store
            .lock()
            .unwrap()
            .resolve_gate(&gate1.id, &serde_json::json!({ "approved": true }), 2000)
            .unwrap();
        let adv_impl = engine
            .advance_after_stage_gate(&store, &run_id, &gate1.id)
            .await
            .unwrap();
        let impl_att = adv_impl.launched_attempt.unwrap();
        assert_eq!(impl_att.stage_id, "implement");

        // P0 #1: Replaying gate1 consumption MUST fail!
        assert!(matches!(
            engine
                .advance_after_stage_gate(&store, &run_id, &gate1.id)
                .await,
            Err(EngineError::Store(StoreError::TransitionConflict(_)))
        ));

        // Make a real code edit inside the isolated worktree so PR Set reconciles dirty repo!
        fs::write(
            Path::new(&started.run.workspace.repos[0].path).join("src/lib.rs"),
            "pub fn hello() -> i32 { 42 }\n",
        )
        .unwrap();

        // Stage 3: implement -> Stage 4: test
        complete_att(&impl_att);
        let adv_test = engine
            .advance_after_stage_completion(&store, &run_id, &impl_att.id, None, None, None)
            .await
            .unwrap();
        let test_att = adv_test.launched_attempt.unwrap();
        assert_eq!(test_att.stage_id, "test");
        assert_eq!(test_att.persona_id.as_deref(), Some("test-verifier"));

        // Stage 4: test -> Stage 5: review
        complete_att(&test_att);
        let adv_rev = engine
            .advance_after_stage_completion(&store, &run_id, &test_att.id, None, None, None)
            .await
            .unwrap();
        let rev_att = adv_rev.launched_attempt.unwrap();
        assert_eq!(rev_att.stage_id, "review");

        // Stage 5: review -> persists arch-check + docs-check artifacts, reconciles dirty PR Set, opens Gate 2!
        complete_att(&rev_att);
        let adv_gate2 = engine
            .advance_after_stage_completion(
                &store,
                &run_id,
                &rev_att.id,
                None,
                Some("no_docs_impact: return value tweak"),
                Some(
                    r#"[{"target_layer":"project","scope_id":"proj-factory","target_path":"projects/aifragments-factory/contracts.md","rationale":"note","diff_markdown":"+ line"}]"#,
                ),
            )
            .await
            .unwrap();
        let gate2 = adv_gate2.opened_gate.unwrap();
        assert_eq!(
            adv_gate2.docs_summary.unwrap().status,
            DocsCheckStatus::NoImpactJustified
        );
        if let GatePayload::StageApproval {
            artifact_ids,
            memory_proposal_ids,
            ..
        } = &gate2.request
        {
            assert_eq!(artifact_ids.len(), 2); // persisted arch-check.json + docs-check.json!
            assert_eq!(memory_proposal_ids.len(), 1);
        } else {
            panic!("expected StageApproval gate");
        }
        let run_at_gate2 = store
            .lock()
            .unwrap()
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        assert_eq!(run_at_gate2.pr_set.len(), 1);
        assert_eq!(run_at_gate2.pr_set[0].repo_slug, "aifragments-factory");

        // Approve Gate 2 -> Stage 6: pr_deploy
        store
            .lock()
            .unwrap()
            .resolve_gate(&gate2.id, &serde_json::json!({ "approved": true }), 3000)
            .unwrap();
        let adv_pr = engine
            .advance_after_stage_gate(&store, &run_id, &gate2.id)
            .await
            .unwrap();
        let pr_att = adv_pr.launched_attempt.unwrap();
        assert_eq!(pr_att.stage_id, "pr_deploy");
        assert_eq!(pr_att.persona_id.as_deref(), Some("release-operator"));

        // Stage 6: pr_deploy -> CompleteRun (both Run & Requirement Completed!)
        complete_att(&pr_att);
        let adv_done = engine
            .advance_after_stage_completion(&store, &run_id, &pr_att.id, None, None, None)
            .await
            .unwrap();
        assert_eq!(adv_done.decision, DagDecision::CompleteRun);
        let final_run = store
            .lock()
            .unwrap()
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == run_id)
            .unwrap();
        let final_req = store
            .lock()
            .unwrap()
            .list_requirements()
            .unwrap()
            .into_iter()
            .find(|r| r.id == started.requirement.id)
            .unwrap();
        assert_eq!(final_run.status, RunStatus::Completed);
        assert_eq!(final_req.status, RequirementStatus::Completed);

        // P0 #3: Simulated mux spawn failure records attempt=Failed & run=NeedsIntervention cleanly
        mux.fail_next_spawn.store(true, Ordering::SeqCst);
        let failed_start = engine
            .start_requirement(
                &store,
                StartRequirementInput {
                    project_id: "proj-factory".into(),
                    title: "Spawn failure test".into(),
                    description: "Verify launch failure recorded cleanly".into(),
                    target_repo_ids: vec!["repo-factory".into()],
                    work_kind: None,
                    workflow_yaml: None,
                    workflow_preset: None,
                    workflow_params: Default::default(),
                    harness_id: None,
                    node_id: None,
                    node_group_id: None,
                    parent_run_id: None,
                },
            )
            .await;
        assert!(failed_start.is_err());
        assert!(
            store
                .lock()
                .unwrap()
                .list_runs()
                .unwrap()
                .iter()
                .any(|r| r.status == RunStatus::NeedsIntervention)
        );

        // P1 #8: Malformed topology.yaml MUST fail explicitly instead of silently disabling rules!
        fs::write(
            mem_dir.join("projects/aifragments-factory/topology.yaml"),
            "project: [unclosed",
        )
        .unwrap();
        assert!(matches!(
            engine
                .start_requirement(
                    &store,
                    StartRequirementInput {
                        project_id: "proj-factory".into(),
                        title: "Bad topo".into(),
                        description: "Must fail loudly".into(),
                        target_repo_ids: vec!["repo-factory".into()],
                        work_kind: None,
                        workflow_yaml: None,
                        workflow_preset: None,
                        workflow_params: Default::default(),
                        harness_id: None,
                        node_id: None,
                        node_group_id: None,
                        parent_run_id: None,
                    },
                )
                .await,
            Err(EngineError::Memory(_))
        ));

        let _ = fs::remove_dir_all(&tmp);
    }
}
