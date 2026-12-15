pub mod bundles;
pub mod checks;
pub mod dag;
pub mod error;
pub mod orchestrator;
pub mod worktrees;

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
pub use orchestrator::{FactoryEngine, StageAdvanceOutcome, StartRequirementInput, StartedRun};
pub use worktrees::{RepoDiffSnapshot, WorkspaceDiffReport, WorkspaceManifest, WorktreeManager};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use async_trait::async_trait;
    use factory_domain::*;
    use factory_harness::PiHarnessAdapter;
    use factory_memory::TopologyConfig;
    use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
    use factory_store::{FactoryStore, demo};
    use factory_transport::LocalTransport;

    use super::*;

    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "factory-engine-{tag}-{}-{}",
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

    struct FakeMux {
        spawned: std::sync::Mutex<Vec<SpawnSpec>>,
    }

    impl FakeMux {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                spawned: std::sync::Mutex::new(Vec::new()),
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
    async fn concurrent_requirements_get_isolated_git_worktrees_and_multi_repo_diffs() {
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
            local_path: repo_api_dir.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "backend".into(),
        };
        let sdk_repo = Repository {
            id: "r-sdk".into(),
            project_id: "p-atlas".into(),
            slug: "sdk".into(),
            local_path: repo_sdk_dir.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "client".into(),
        };

        let topo = TopologyConfig::parse_yaml(
            "project: atlas\nrepos:\n  - slug: sdk\n    depends_on: [api]\n  - slug: api\n",
            "topology.yaml",
        )
        .unwrap();

        // Requirement 1 (single-repo) & Requirement 2 (multi-repo) run concurrently on `api`!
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

        // 1-repo -> direct repo cwd; 2-repo -> parent root cwd
        assert_eq!(ws1.active_cwd, ws1.repos[0].path);
        assert_eq!(ws2.active_cwd, ws2.root);
        assert_ne!(ws1.repos[0].path, ws2.repos[0].path);

        // Independent edits in each worktree do not collide
        fs::write(
            Path::new(&ws1.repos[0].path).join("src/lib.rs"),
            "pub fn one() {}\n",
        )
        .unwrap();
        fs::write(
            Path::new(&ws2.repos[0].path).join("src/lib.rs"),
            "pub fn two() {}\n",
        )
        .unwrap();
        fs::write(
            Path::new(&ws2.repos[1].path).join("src/new.rs"),
            "pub fn sdk() {}\n",
        )
        .unwrap();

        let diff1 = mgr.collect_workspace_diffs(&transport, &ws1).await.unwrap();
        let diff2 = mgr.collect_workspace_diffs(&transport, &ws2).await.unwrap();
        assert_eq!(diff1.repos[0].changed_paths, vec!["src/lib.rs"]);
        assert!(diff1.repos[0].unified_diff.contains("pub fn one"));
        assert!(!diff1.repos[0].unified_diff.contains("pub fn two"));
        assert_eq!(diff2.dirty_repo_slugs(), vec!["api", "sdk"]);

        // Clean teardown of both worktrees
        mgr.cleanup_workspace(&transport, &ws1, std::slice::from_ref(&api_repo))
            .await
            .unwrap();
        mgr.cleanup_workspace(&transport, &ws2, &[api_repo, sdk_repo])
            .await
            .unwrap();
        assert!(!Path::new(&ws1.repos[0].path).exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn bundle_builder_hashes_deterministically_and_reuses_cache_without_mutation() {
        let tmp = make_tmp_dir("bundle");
        let transport = LocalTransport::local();
        let builder = BundleBuilder::new(tmp.join("work"), None);

        let persona = ResolvedPersona {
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
            skills: vec![],
            extensions: vec!["factory-bridge.ts".into()],
            mcp_allowlist: McpAllowlist::default(),
        };

        let first = builder
            .build_and_publish(&transport, &persona, "# Mem\nRule 1", "plan", "Draft plan")
            .await
            .unwrap();
        assert!(!first.cache_hit);
        assert_eq!(first.bundle_hash.len(), 64);
        assert!(
            first
                .remote_dir
                .join("extensions/factory-bridge.ts")
                .exists()
        );
        assert!(first.remote_dir.join("manifest.json").exists());

        let second = builder
            .build_and_publish(&transport, &persona, "# Mem\nRule 1", "plan", "Draft plan")
            .await
            .unwrap();
        assert!(second.cache_hit);
        assert_eq!(first.bundle_hash, second.bundle_hash);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dag_transitions_cover_full_6_stage_loop_retry_caps_takeover_and_arch_clamping() {
        let wf = parse_and_validate_workflow(DEFAULT_WORKFLOW_YAML).unwrap();

        // LLM attempting to spoof `DeclaredRule` MUST be clamped to `LlmInferred`!
        let spoofed = ArchCheckReport {
            verdict: ArchCheckVerdict::Fail,
            violations: vec![ArchViolation {
                severity: ArchViolationSeverity::HardBlocker,
                origin: ArchViolationOrigin::DeclaredRule, // spoof attempt!
                rule_ref: "fake".into(),
                repo: "core".into(),
                file: "src/lib.rs".into(),
                summary: "spoofed".into(),
                suggested_fix: "none".into(),
            }],
        };
        let checked = run_cross_arch_check(None, &[], Some(spoofed));
        assert_eq!(
            checked.violations[0].origin,
            ArchViolationOrigin::LlmInferred
        );
        assert!(!checked.should_auto_backtrack(false));

        // Discover pass -> AdvanceStage(plan)
        let mut att = StageAttempt {
            id: "a1".into(),
            run_id: "r1".into(),
            stage_id: "discover".into(),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: NodeId::local(),
            persona_id: "staff-explorer".into(),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Succeeded,
            verdict: Some(StageVerdict::Pass),
            started_at_ms: 1,
            ended_at_ms: Some(2),
        };
        assert_eq!(
            decide_stage_completion(&wf, &att, &[att.clone()], None, false).unwrap(),
            DagDecision::AdvanceStage {
                next_stage_id: "plan".into(),
                next_attempt_no: 1,
                reason: "discover_pass".into(),
            }
        );

        // Plan pass -> OpenStageGate(Interactive)
        att.stage_id = "plan".into();
        assert_eq!(
            decide_stage_completion(&wf, &att, &[att.clone()], None, false).unwrap(),
            DagDecision::OpenStageGate {
                stage_id: "plan".into(),
                mode: GateAfterMode::Interactive,
                on_revise: "plan".into(),
            }
        );

        // PausedForTakeover holds progression unconditionally
        att.status = StageAttemptStatus::PausedForTakeover;
        assert_eq!(
            decide_stage_completion(&wf, &att, &[att.clone()], None, false).unwrap(),
            DagDecision::HoldForTakeover
        );

        // Implement retry cap exhaustion (implement.max_retries == 3 -> max attempt_no == 4)
        att.status = StageAttemptStatus::Failed;
        att.stage_id = "test".into();
        att.verdict = Some(StageVerdict::BacktrackImplement);
        let mut prior_impls = Vec::new();
        for no in 1..=4 {
            let mut a = att.clone();
            a.id = format!("impl-{no}");
            a.stage_id = "implement".into();
            a.attempt_no = no;
            prior_impls.push(a);
        }
        assert!(matches!(
            decide_stage_completion(&wf, &att, &prior_impls, None, false).unwrap(),
            DagDecision::EscalateRetryExhausted {
                target_stage_id,
                max_retries: 3,
                ..
            } if target_stage_id == "implement"
        ));

        // Living docs check
        let docs_res = evaluate_living_docs(
            &[factory_memory::ChangedFileContent {
                repo_slug: "core".into(),
                rel_path: "src/lib.rs".into(),
                content: "fn x() {}".into(),
            }],
            Some("no_docs_impact: internal helper refactor"),
        );
        assert_eq!(docs_res.status, DocsCheckStatus::NoImpactJustified);

        // Memory proposals always forced Pending
        let props = parse_memory_proposals(
            r#"[{"target_layer":"project","scope_id":"p","target_path":"projects/p/contracts.md","rationale":"r","diff_markdown":"+ line"}]"#,
            "run-1",
            100,
        )
        .unwrap();
        assert_eq!(props[0].status, MemoryProposalStatus::Pending);
    }

    #[tokio::test]
    async fn engine_runs_end_to_end_requirement_start_stage_completion_and_gate_advancement() {
        let tmp = make_tmp_dir("e2e-engine");
        let repo_dir = tmp.join("origin/factory");
        init_git_repo(&repo_dir);

        let store = FactoryStore::open_in_memory().unwrap();
        demo::seed_demo(&store).unwrap();
        // Point demo repo-factory to our real temp git repo
        store
            .upsert_repository(&Repository {
                id: "repo-factory".into(),
                project_id: "proj-factory".into(),
                slug: "aifragments-factory".into(),
                local_path: repo_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "monorepo-core".into(),
            })
            .unwrap();

        let mux = FakeMux::new();
        let engine = FactoryEngine::new(
            Arc::new(LocalTransport::local()),
            mux.clone(),
            Arc::new(PiHarnessAdapter::new().with_host_agent_dir(None)),
            tmp.join("work"),
            None,
        );

        let started = engine
            .start_requirement(
                &store,
                StartRequirementInput {
                    project_id: "proj-factory".into(),
                    title: "Add DAG engine".into(),
                    description: "Implement state machine".into(),
                    target_repo_ids: vec!["repo-factory".into()],
                    workflow_yaml: None,
                },
            )
            .await
            .unwrap();

        assert_eq!(started.run.current_stage, "discover");
        assert_eq!(started.run.status, RunStatus::Running);
        assert_eq!(mux.spawned.lock().unwrap().len(), 1);

        // Complete Discover -> auto-launches Plan!
        let mut disc = started.initial_attempt.clone();
        disc.status = StageAttemptStatus::Succeeded;
        disc.verdict = Some(StageVerdict::Pass);
        store.upsert_stage_attempt(&disc).unwrap();

        let adv1 = engine
            .advance_after_stage_completion(&store, &started.run.id, &disc.id, None, None, None)
            .await
            .unwrap();
        let plan_att = adv1.launched_attempt.expect("plan launched");
        assert_eq!(plan_att.stage_id, "plan");
        assert_eq!(mux.spawned.lock().unwrap().len(), 2);

        // Complete Plan -> opens Gate 1 (`StageApproval`)!
        let mut plan_done = plan_att.clone();
        plan_done.status = StageAttemptStatus::Succeeded;
        plan_done.verdict = Some(StageVerdict::Pass);
        store.upsert_stage_attempt(&plan_done).unwrap();

        let adv2 = engine
            .advance_after_stage_completion(
                &store,
                &started.run.id,
                &plan_done.id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert!(adv2.opened_gate.is_some());
        assert_eq!(
            store
                .list_runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == started.run.id)
                .unwrap()
                .status,
            RunStatus::WaitingForHuman
        );

        // Approve Plan Gate -> auto-launches Implement!
        let adv3 = engine
            .advance_after_stage_gate(&store, &started.run.id, &plan_done.id, true)
            .await
            .unwrap();
        let impl_att = adv3.launched_attempt.expect("implement launched");
        assert_eq!(impl_att.stage_id, "implement");
        assert_eq!(mux.spawned.lock().unwrap().len(), 3);

        let _ = fs::remove_dir_all(&tmp);
    }
}
