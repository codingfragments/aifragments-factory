//! End-to-end runtime verification for the 5 methodology Workflow v2 playbooks:
//! - Stage prompt & expected-artifact delivery (`StageLaunchConfig.initial_prompt`)
//! - Live 6-dimension `compile_memory_slice_v2` + `stage.memory.write` task-memory handoffs
//!   with strict Change isolation and byte-budget caps
//! - `ralph-oracle-v2` (and custom `plan_invalidated`) automatic replanning (`auto_replan_v2`)
//!   on `backtrack_plan` without an attached replacement `plan.yaml` draft
//! - Full conflict-recovery chain (`conflict_resolve` -> `merge_verify` -> `test_review`
//!   -> backtrack to `implement` with revised commit -> automatic re-route through `merge_verify`
//!   -> `test_review` -> human sign-off -> `push_pr` clearing conflict on the revised head).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use factory_domain::*;
use factory_engine::*;
use factory_harness::{HarnessAdapter, HarnessResult, PiHarnessAdapter, PreparedLaunch};
use factory_memory::sha256_hex;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::{LocalTransport, NodeTransport};
use uuid::Uuid;

struct FakeMux;

impl FakeMux {
    fn new() -> Arc<Self> {
        Arc::new(Self)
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
            version: Some("fake".into()),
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
            window_id: "win-1".into(),
            block_id: format!("blk-{}", Uuid::new_v4().simple()),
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
        _handle: &MuxHandle,
    ) -> MuxResult<FocusOutcome> {
        Ok(FocusOutcome::Focused {
            client_id: "fake-client".into(),
        })
    }
}

#[derive(Debug, Clone)]
struct RecordedLaunch {
    attempt_id: String,
    persona_id: String,
    bundle_dir: String,
    initial_prompt: String,
    memory_slice_markdown: String,
}

struct RecordingHarness {
    inner: PiHarnessAdapter,
    launches: Mutex<Vec<RecordedLaunch>>,
}

impl RecordingHarness {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: PiHarnessAdapter::new().with_host_agent_dir(None),
            launches: Mutex::new(Vec::new()),
        })
    }

    fn take_launches(&self) -> Vec<RecordedLaunch> {
        self.launches.lock().unwrap().clone()
    }
}

#[async_trait]
impl HarnessAdapter for RecordingHarness {
    fn id(&self) -> &'static str {
        self.inner.id()
    }
    fn tier(&self) -> HarnessTier {
        self.inner.tier()
    }
    async fn prepare_env(
        &self,
        transport: &dyn NodeTransport,
        cfg: &StageLaunchConfig,
        memory_slice_markdown: &str,
    ) -> HarnessResult<PreparedLaunch> {
        self.launches.lock().unwrap().push(RecordedLaunch {
            attempt_id: cfg.stage_run_id.clone(),
            persona_id: cfg.persona.id.clone(),
            bundle_dir: cfg.bundle_dir.clone(),
            initial_prompt: cfg.initial_prompt.clone(),
            memory_slice_markdown: memory_slice_markdown.to_string(),
        });
        self.inner
            .prepare_env(transport, cfg, memory_slice_markdown)
            .await
    }
    fn build_spawn_spec(
        &self,
        cfg: &StageLaunchConfig,
        prepared: &PreparedLaunch,
        session_label: &str,
        window_label: &str,
    ) -> HarnessResult<SpawnSpec> {
        self.inner
            .build_spawn_spec(cfg, prepared, session_label, window_label)
    }
    async fn send_command(
        &self,
        transport: &dyn NodeTransport,
        mux: &dyn MultiplexerAdapter,
        handle: &MuxHandle,
        stage_dir: &Path,
        envelope: &HarnessCommandEnvelope,
    ) -> HarnessResult<()> {
        self.inner
            .send_command(transport, mux, handle, stage_dir, envelope)
            .await
    }
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git invocation");
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn seed_builtin_personas(store: &FactoryStore) {
    for &id in BUILTIN_PERSONA_IDS {
        store
            .upsert_persona(&ResolvedPersona {
                id: id.into(),
                name: id.into(),
                role: format!("Role {id}"),
                system_instructions: format!("Instructions for {id}"),
                models: vec![ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Medium,
                }],
                max_transient_errors_before_failover: 2,
                stage_budget_cap_usd: Some(2.0),
                skills: vec![],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
    }
}

struct TestEnv {
    tmp: PathBuf,
    work_root: PathBuf,
    repo_dir: PathBuf,
    store: Mutex<FactoryStore>,
    harness: Arc<RecordingHarness>,
    engine: FactoryEngine,
}

fn setup_env(tag: &str) -> TestEnv {
    let tmp = std::env::temp_dir().join(format!("factory-meth-{tag}-{}", Uuid::new_v4().simple()));
    let work_root = tmp.join("work");
    let origin_dir = tmp.join("origin.git");
    let repo_dir = tmp.join("repo-api");
    fs::create_dir_all(&work_root).unwrap();
    fs::create_dir_all(&origin_dir).unwrap();
    fs::create_dir_all(&repo_dir).unwrap();

    run_git(&origin_dir, &["init", "--bare", "-b", "main"]);
    run_git(&repo_dir, &["init", "-b", "main"]);
    run_git(&repo_dir, &["config", "user.email", "test@factory.local"]);
    run_git(&repo_dir, &["config", "user.name", "Factory Test"]);
    run_git(
        &repo_dir,
        &["remote", "add", "origin", origin_dir.to_str().unwrap()],
    );
    fs::write(repo_dir.join("README.md"), "initial\n").unwrap();
    run_git(&repo_dir, &["add", "."]);
    run_git(&repo_dir, &["commit", "-m", "init"]);
    run_git(&repo_dir, &["push", "-u", "origin", "main"]);

    let store_inner = FactoryStore::open_in_memory().unwrap();
    store_inner
        .upsert_node(&Node {
            id: NodeId::local(),
            label: "Local Node".into(),
            transport_kind: TransportKind::Local,
            mux_kind: MuxKind::Rex,
            ssh_host: None,
            work_root: work_root.to_string_lossy().into_owned(),
            projects_root: None,
            max_concurrent_stages: None,
            provided_harnesses: vec![],
            health: NodeHealth {
                status: NodeStatus::Online,
                git_available: true,
                mux_available: true,
                harness_available: true,
                message: None,
                checked_at_ms: 1,
            },
        })
        .unwrap();
    seed_builtin_personas(&store_inner);
    store_inner
        .upsert_project(&Project {
            id: "proj-test".into(),
            slug: "test-proj".into(),
            name: "Test Project".into(),
            workflow_id: "feature-sdlc-v2".into(),
            memory_root: tmp.join("memory").to_string_lossy().into_owned(),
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
            id: "repo-api".into(),
            project_id: "proj-test".into(),
            slug: "api".into(),
            git_url: None,
            rel_path: None,
            local_path: repo_dir.to_string_lossy().into_owned(),
            default_branch: "main".into(),
            arch_role: "api-service".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: RepositoryDeliveryMode::RemotePr,
            pr_plugin_id: None,
        })
        .unwrap();

    let harness = RecordingHarness::new();
    let engine = FactoryEngine::new(
        Arc::new(LocalTransport::local()),
        FakeMux::new(),
        harness.clone(),
        work_root.clone(),
        None,
    );

    TestEnv {
        tmp,
        work_root,
        repo_dir,
        store: Mutex::new(store_inner),
        harness,
        engine,
    }
}

fn write_stage_artifact(work_root: &Path, attempt_id: &str, name: &str, content: &str) {
    let dir = work_root.join("stages").join(attempt_id).join("artifacts");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(name), content).unwrap();
}

fn mark_attempt_done(store: &Mutex<FactoryStore>, attempt_id: &str, verdict: StageVerdict) {
    let s = store.lock().unwrap();
    let mut att = s
        .list_stage_attempts(None)
        .unwrap()
        .into_iter()
        .find(|a| a.id == attempt_id)
        .unwrap();
    att.status = StageAttemptStatus::Succeeded;
    att.verdict = Some(verdict);
    att.ended_at_ms = Some(2000);
    s.upsert_stage_attempt(&att).unwrap();
}

async fn resolve_human_gate(
    env: &TestEnv,
    run_id: &str,
    gate_id: &str,
    transition: &str,
) -> StageAdvanceOutcome {
    env.store
        .lock()
        .unwrap()
        .resolve_gate(
            gate_id,
            &serde_json::json!({ "transition": transition }),
            2100,
        )
        .unwrap();
    env.engine
        .advance_after_human_stage_decision(&env.store, run_id, gate_id)
        .await
        .unwrap()
}

#[tokio::test]
async fn superpowers_tdd_delivers_stage_prompt_outputs_and_task_memory_handoffs() {
    let env = setup_env("sp-tdd");
    let started = env
        .engine
        .start_requirement(
            &env.store,
            StartRequirementInput {
                project_id: "proj-test".into(),
                title: "RBAC verification".into(),
                description: "Verify token signatures strictly.".into(),
                target_repo_ids: vec!["repo-api".into()],
                work_kind: None,
                workflow_yaml: Some(SUPERPOWERS_TDD_V2_YAML.into()),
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

    // 1. Brainstorm receives its configured prompt & outputs and writes `design.md` -> `task.initiative.design`
    let bs_att = started.initial_attempt;
    assert_eq!(bs_att.stage_id, "brainstorm");
    write_stage_artifact(
        &env.work_root,
        &bs_att.id,
        "design.md",
        "INVARIANT: reject expired JWT tokens immediately.",
    );
    mark_attempt_done(&env.store, &bs_att.id, StageVerdict::Pass);
    let adv_plan = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &bs_att.id, None, None, None)
        .await
        .unwrap();
    let plan_att = adv_plan.launched_attempt.unwrap();
    assert_eq!(plan_att.stage_id, "micro_plan");

    // Verify `micro_plan` received `task.initiative.design` via `compile_memory_slice_v2`!
    let plan_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == plan_att.id)
        .unwrap();
    assert!(
        plan_launch
            .memory_slice_markdown
            .contains("INVARIANT: reject expired JWT tokens immediately."),
        "micro_plan must receive ingested initiative.design task memory"
    );

    // 2. `micro_plan` emits `plan.yaml` -> `plan_signoff` -> approve -> `write_failing_tests` (Red phase)
    let plan_yaml = r#"plan_version: 1
summary: RBAC TDD plan
changes:
  - id: ch-rbac
    title: RBAC verifier
    target_repos: [api]
    depends_on: []
    acceptance_criteria:
      - Reject expired tokens with 401
"#;
    write_stage_artifact(&env.work_root, &plan_att.id, "plan.yaml", plan_yaml);
    mark_attempt_done(&env.store, &plan_att.id, StageVerdict::Pass);
    let adv_signoff = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &plan_att.id, None, None, None)
        .await
        .unwrap();
    let gate = adv_signoff.opened_gate.unwrap();
    let adv_red = resolve_human_gate(&env, &run_id, &gate.id, "approve").await;
    let red_att = adv_red.launched_attempt.unwrap();
    assert_eq!(red_att.stage_id, "write_failing_tests");

    // Assert `StageLaunchConfig.initial_prompt` for Red phase includes Superpowers stage prompt + expected artifact!
    let red_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == red_att.id)
        .unwrap();
    assert_eq!(red_launch.persona_id, "test-verifier");
    assert!(
        red_launch
            .initial_prompt
            .contains("Author failing unit/integration tests directly from acceptance_criteria"),
        "Superpowers Red stage must deliver stage.prompt in initial_prompt: {}",
        red_launch.initial_prompt
    );
    assert!(
        red_launch.initial_prompt.contains("`failing-tests.md`"),
        "Superpowers Red stage must include expected outputs in initial_prompt"
    );

    // 3. Red writes `failing-tests.md` -> Green (`implement`) receives it -> `test_review` -> `code_quality_review`
    write_stage_artifact(
        &env.work_root,
        &red_att.id,
        "failing-tests.md",
        "RED_TEST_MARKER: test_expired_jwt_returns_401",
    );
    mark_attempt_done(&env.store, &red_att.id, StageVerdict::Pass);
    let adv_green = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &red_att.id, None, None, None)
        .await
        .unwrap();
    let green_att = adv_green.launched_attempt.unwrap();
    assert_eq!(green_att.stage_id, "implement");
    let green_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == green_att.id)
        .unwrap();
    assert!(
        green_launch
            .memory_slice_markdown
            .contains("RED_TEST_MARKER: test_expired_jwt_returns_401"),
        "Green implement stage must receive change.failing_tests task memory"
    );

    let _ = fs::remove_dir_all(&env.tmp);
}

#[tokio::test]
async fn gsd_waves_parallel_change_task_memory_isolation_and_budget_cap() {
    let env = setup_env("gsd-mem");
    let started = env
        .engine
        .start_requirement(
            &env.store,
            StartRequirementInput {
                project_id: "proj-test".into(),
                title: "Parallel Wave Phase".into(),
                description:
                    "Run two wave-1 Changes concurrently with strict task-memory isolation.".into(),
                target_repo_ids: vec!["repo-api".into()],
                work_kind: None,
                workflow_yaml: Some(GSD_WAVES_V2_YAML.into()),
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

    // research_phase -> discuss_phase -> plan_waves -> plan_signoff -> execute_waves (2 concurrent wave-1 Changes)
    write_stage_artifact(
        &env.work_root,
        &started.initial_attempt.id,
        "research.md",
        "RESEARCH_FINDING_X",
    );
    mark_attempt_done(&env.store, &started.initial_attempt.id, StageVerdict::Pass);
    let disc_att = env
        .engine
        .advance_after_stage_completion(
            &env.store,
            &run_id,
            &started.initial_attempt.id,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    write_stage_artifact(
        &env.work_root,
        &disc_att.id,
        "context.md",
        "SHARED_INITIATIVE_CONTEXT",
    );
    mark_attempt_done(&env.store, &disc_att.id, StageVerdict::Pass);
    let plan_att = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &disc_att.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    let plan_yaml = r#"plan_version: 1
summary: Two parallel Wave-1 Changes
changes:
  - id: ch-wave-a
    title: Wave A
    target_repos: [api]
    depends_on: []
    acceptance_criteria: [Wave A passes]
  - id: ch-wave-b
    title: Wave B
    target_repos: [api]
    depends_on: []
    acceptance_criteria: [Wave B passes]
"#;
    write_stage_artifact(&env.work_root, &plan_att.id, "plan.yaml", plan_yaml);
    mark_attempt_done(&env.store, &plan_att.id, StageVerdict::Pass);
    let gate = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &plan_att.id, None, None, None)
        .await
        .unwrap()
        .opened_gate
        .unwrap();
    let _ = resolve_human_gate(&env, &run_id, &gate.id, "approve").await;

    // Both wave-1 Changes launched concurrently under `execution: dependency_dag`!
    let changes = env
        .store
        .lock()
        .unwrap()
        .list_changes(Some(&run_id), None)
        .unwrap();
    let ch_a = changes.iter().find(|c| c.slug == "ch-wave-a").unwrap();
    let ch_b = changes.iter().find(|c| c.slug == "ch-wave-b").unwrap();
    let attempts = env
        .store
        .lock()
        .unwrap()
        .list_stage_attempts(Some(&run_id))
        .unwrap();
    let imp_a = attempts
        .iter()
        .find(|a| a.change_id.as_deref() == Some(ch_a.id.as_str()) && a.stage_id == "implement")
        .expect("ch-wave-a must launch concurrently");
    let imp_b = attempts
        .iter()
        .find(|a| a.change_id.as_deref() == Some(ch_b.id.as_str()) && a.stage_id == "implement")
        .expect("ch-wave-b must launch concurrently");

    // Verify each parallel worker's initial_prompt explicitly identifies its OWN assigned Change!
    let all_launches = env.harness.take_launches();
    let imp_a_launch = all_launches
        .iter()
        .find(|l| l.attempt_id == imp_a.id)
        .unwrap();
    let imp_b_launch = all_launches
        .iter()
        .find(|l| l.attempt_id == imp_b.id)
        .unwrap();
    assert!(
        imp_a_launch.initial_prompt.contains("`ch-wave-a`")
            && imp_a_launch.initial_prompt.contains("Wave A passes")
            && !imp_a_launch.initial_prompt.contains("`ch-wave-b`"),
        "Change A launch prompt must explicitly identify ch-wave-a only: {}",
        imp_a_launch.initial_prompt
    );
    assert!(
        imp_b_launch.initial_prompt.contains("`ch-wave-b`")
            && imp_b_launch.initial_prompt.contains("Wave B passes")
            && !imp_b_launch.initial_prompt.contains("`ch-wave-a`"),
        "Change B launch prompt must explicitly identify ch-wave-b only: {}",
        imp_b_launch.initial_prompt
    );

    // Write distinct Change-local summaries (>7 KiB on A to verify the 6144-byte cap on test_review!)
    let big_a = format!("CHANGE_A_SECRET\n{}", "A".repeat(7500));
    let big_a_sha = sha256_hex(big_a.as_bytes());
    write_stage_artifact(&env.work_root, &imp_a.id, "summary.md", &big_a);
    write_stage_artifact(
        &env.work_root,
        &imp_b.id,
        "summary.md",
        "CHANGE_B_ONLY_SECRET",
    );

    // Complete BOTH `implement` stages -> each advances to its own `test_review`
    mark_attempt_done(&env.store, &imp_b.id, StageVerdict::Pass);
    let _ = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &imp_b.id, None, None, None)
        .await
        .unwrap();
    mark_attempt_done(&env.store, &imp_a.id, StageVerdict::Pass);
    let rev_a = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &imp_a.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(rev_a.stage_id, "test_review");

    let rev_a_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == rev_a.id)
        .unwrap();
    assert!(
        rev_a_launch
            .memory_slice_markdown
            .contains("CHANGE_A_SECRET"),
        "Change A test_review must see Change A's task.change.summary"
    );
    assert!(
        !rev_a_launch
            .memory_slice_markdown
            .contains("CHANGE_B_ONLY_SECRET"),
        "Change A test_review MUST NOT see Change B's task memory"
    );
    // Exact 6144-byte task budget enforcement (no global/project/repo docs exist in this test,
    // so total rendered slice must stay within the 6144-byte budget + tiny framing overhead)
    assert!(
        rev_a_launch.memory_slice_markdown.len() <= 6144 + 256,
        "Change A task memory slice must enforce the configured 6144-byte task budget (got {} bytes)",
        rev_a_launch.memory_slice_markdown.len()
    );

    // Verify `memory-provenance.json` is written into the immutable bundle & hashed in `manifest.json`
    // with the full untruncated `summary.md` SHA-256, revision, and `truncated: true`!
    let bundle_path = PathBuf::from(&rev_a_launch.bundle_dir);
    let manifest_raw = fs::read_to_string(bundle_path.join("manifest.json")).unwrap();
    let manifest: BundleManifest = serde_json::from_str(&manifest_raw).unwrap();
    assert!(
        manifest
            .files
            .iter()
            .any(|f| f.path == "memory-provenance.json"),
        "bundle manifest must hash memory-provenance.json"
    );
    let prov_raw = fs::read_to_string(bundle_path.join("memory-provenance.json")).unwrap();
    let prov: serde_json::Value = serde_json::from_str(&prov_raw).unwrap();
    let summary_prov = prov["task_entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["mem_key"] == "summary")
        .expect("memory-provenance.json must record task_entries provenance for `summary`");
    assert_eq!(summary_prov["revision"], 1);
    assert_eq!(summary_prov["content_sha256"], big_a_sha);
    assert_eq!(summary_prov["truncated"], true);

    let _ = fs::remove_dir_all(&env.tmp);
}

#[tokio::test]
async fn ralph_oracle_delivers_prompt_and_auto_replans_without_replacement_draft() {
    let env = setup_env("ralph-replan");
    let started = env
        .engine
        .start_requirement(
            &env.store,
            StartRequirementInput {
                project_id: "proj-test".into(),
                title: "Strict typing sweep".into(),
                description: "Migrate packages until oracle passes.".into(),
                target_repo_ids: vec!["repo-api".into()],
                work_kind: None,
                workflow_yaml: Some(RALPH_ORACLE_V2_YAML.into()),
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

    // discover_scope -> plan -> plan_signoff -> implement -> test_review (oracle)
    mark_attempt_done(&env.store, &started.initial_attempt.id, StageVerdict::Pass);
    let plan_att = env
        .engine
        .advance_after_stage_completion(
            &env.store,
            &run_id,
            &started.initial_attempt.id,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(plan_att.stage_id, "plan");

    let plan_yaml = r#"plan_version: 1
summary: Oracle checklist
changes:
  - id: ch-pkg-1
    title: Package 1
    target_repos: [api]
    depends_on: []
    acceptance_criteria: [ORIGINAL_STALE_ORACLE]
"#;
    // Make the operator-edited plan > 9 KiB (larger than the old shared 8192-byte task budget)
    // to prove `change.oracle_notes` has its own dedicated budget and is never starved by large checklists!
    let mut padded_criteria = String::new();
    for i in 1..=80 {
        padded_criteria.push_str(&format!(
            "      - \"Checklist requirement #{i:02}: ensure crate module_{i:02} passes strict clippy and unit tests without regressions\"\n"
        ));
    }
    let edited_plan_yaml = format!(
        r#"plan_version: 1
summary: Operator-edited large oracle checklist
changes:
  - id: ch-pkg-1
    title: Package 1
    target_repos: [api]
    depends_on: []
    acceptance_criteria:
      - "EDITED_ORACLE_CMD: cargo test --all-features"
{padded_criteria}"#
    );
    assert!(
        edited_plan_yaml.len() > 8192,
        "test fixture must exceed 8192 bytes (got {})",
        edited_plan_yaml.len()
    );
    write_stage_artifact(&env.work_root, &plan_att.id, "plan.yaml", plan_yaml);
    mark_attempt_done(&env.store, &plan_att.id, StageVerdict::Pass);
    let gate = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &plan_att.id, None, None, None)
        .await
        .unwrap()
        .opened_gate
        .unwrap();
    // Operator edits plan.yaml at `plan_signoff` (`allow_plan_edit: true`)!
    env.store
        .lock()
        .unwrap()
        .resolve_gate(
            &gate.id,
            &serde_json::json!({
                "transition": "approve",
                "plan_yaml": edited_plan_yaml,
            }),
            2100,
        )
        .unwrap();
    let imp_att = env
        .engine
        .advance_after_human_stage_decision(&env.store, &run_id, &gate.id)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(imp_att.stage_id, "implement");

    // Verify `implement` receives the OPERATOR-EDITED plan (both in prompt and task memory), NOT the stale draft!
    let imp_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == imp_att.id)
        .unwrap();
    assert!(
        imp_launch
            .initial_prompt
            .contains("EDITED_ORACLE_CMD: cargo test --all-features")
            && !imp_launch.initial_prompt.contains("ORIGINAL_STALE_ORACLE"),
        "implement prompt must carry operator-edited acceptance criteria"
    );
    assert!(
        imp_launch
            .memory_slice_markdown
            .contains("EDITED_ORACLE_CMD: cargo test --all-features")
            && !imp_launch
                .memory_slice_markdown
                .contains("ORIGINAL_STALE_ORACLE"),
        "implement task memory (`checklist_plan`) must reflect authoritative Active Plan, not stale draft"
    );

    mark_attempt_done(&env.store, &imp_att.id, StageVerdict::Pass);
    let oracle_att = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &imp_att.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(oracle_att.stage_id, "test_review");

    let oracle_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == oracle_att.id)
        .unwrap();
    assert!(
        oracle_launch
            .initial_prompt
            .contains("Run the exact deterministic build/typecheck/test oracle"),
        "Ralph oracle stage must deliver stage.prompt in initial_prompt"
    );
    assert!(oracle_launch.initial_prompt.contains("`test-report.json`"));
    assert!(
        oracle_launch.initial_prompt.contains("`oracle-notes.md`"),
        "Ralph oracle stage must explicitly request oracle-notes.md output"
    );

    // 1. Exercise ordinary oracle failure handoff: `test_review -> BacktrackImplement -> implement`!
    write_stage_artifact(
        &env.work_root,
        &oracle_att.id,
        "oracle-notes.md",
        "ORACLE_FAIL_LINE_42: mismatched trait bound in api::handler",
    );
    mark_attempt_done(&env.store, &oracle_att.id, StageVerdict::BacktrackImplement);
    let imp_retry = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &oracle_att.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(imp_retry.stage_id, "implement");
    let imp_retry_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == imp_retry.id)
        .unwrap();
    assert!(
        imp_retry_launch
            .memory_slice_markdown
            .contains("ORACLE_FAIL_LINE_42: mismatched trait bound in api::handler"),
        "next implement retry must receive oracle verifier's oracle-notes.md diagnostics"
    );

    // Advance retry to oracle again, then trigger `BacktrackPlan` (`$replan`) WITHOUT replacement draft!
    mark_attempt_done(&env.store, &imp_retry.id, StageVerdict::Pass);
    let oracle_att2 = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &imp_retry.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(oracle_att2.stage_id, "test_review");
    mark_attempt_done(&env.store, &oracle_att2.id, StageVerdict::BacktrackPlan);
    let replan_adv = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &oracle_att2.id, None, None, None)
        .await
        .unwrap();
    let replanned = replan_adv.launched_attempt.expect(
        "Ralph auto_replan_v2 without draft must launch outer `plan`, not NeedsIntervention",
    );
    assert_eq!(replanned.stage_id, "plan");
    assert!(replanned.change_id.is_none());

    // Also verify custom non-`plan` `plan_invalidated` target resolves dynamically via `resolve_replan_stage_v2`!
    let custom_yaml = RALPH_ORACLE_V2_YAML
        .replace("id: ralph-oracle-v2", "id: ralph-custom-replan-v2")
        .replace("pass: plan\n", "pass: custom_checklist_plan\n")
        .replace("  - id: plan\n", "  - id: custom_checklist_plan\n")
        .replace("revise: plan\n", "revise: custom_checklist_plan\n")
        .replace(
            "plan_invalidated: plan\n",
            "plan_invalidated: custom_checklist_plan\n",
        );
    let started2 = env
        .engine
        .start_requirement(
            &env.store,
            StartRequirementInput {
                project_id: "proj-test".into(),
                title: "Custom replan target".into(),
                description: "Verify dynamic plan_invalidated lookup.".into(),
                target_repo_ids: vec!["repo-api".into()],
                work_kind: None,
                workflow_yaml: Some(custom_yaml),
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
    let run2 = started2.run.id.clone();
    mark_attempt_done(&env.store, &started2.initial_attempt.id, StageVerdict::Pass);
    let p2 = env
        .engine
        .advance_after_stage_completion(
            &env.store,
            &run2,
            &started2.initial_attempt.id,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(p2.stage_id, "custom_checklist_plan");
    write_stage_artifact(&env.work_root, &p2.id, "plan.yaml", plan_yaml);
    mark_attempt_done(&env.store, &p2.id, StageVerdict::Pass);
    let g2 = env
        .engine
        .advance_after_stage_completion(&env.store, &run2, &p2.id, None, None, None)
        .await
        .unwrap()
        .opened_gate
        .unwrap();
    let imp2 = resolve_human_gate(&env, &run2, &g2.id, "approve")
        .await
        .launched_attempt
        .unwrap();
    mark_attempt_done(&env.store, &imp2.id, StageVerdict::Pass);
    let orc2 = env
        .engine
        .advance_after_stage_completion(&env.store, &run2, &imp2.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    mark_attempt_done(&env.store, &orc2.id, StageVerdict::BacktrackPlan);
    let rep2 = env
        .engine
        .advance_after_stage_completion(&env.store, &run2, &orc2.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .expect("custom plan_invalidated target must launch cleanly");
    assert_eq!(rep2.stage_id, "custom_checklist_plan");

    let _ = fs::remove_dir_all(&env.tmp);
}

#[tokio::test]
async fn methodology_workflow_conflict_recovery_through_revision_reverify_and_publish() {
    let env = setup_env("gsd-conflict");
    let started = env
        .engine
        .start_requirement(
            &env.store,
            StartRequirementInput {
                project_id: "proj-test".into(),
                title: "GSD conflict recovery".into(),
                description: "Verify full conflict_resolve -> merge_verify -> test_review -> revision -> re-verify -> publish."
                    .into(),
                target_repo_ids: vec!["repo-api".into()],
                work_kind: None,
                workflow_yaml: Some(GSD_WAVES_V2_YAML.into()),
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

    // Advance GSD outer stages to active Change `ch-conf`
    mark_attempt_done(&env.store, &started.initial_attempt.id, StageVerdict::Pass);
    let disc = env
        .engine
        .advance_after_stage_completion(
            &env.store,
            &run_id,
            &started.initial_attempt.id,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    mark_attempt_done(&env.store, &disc.id, StageVerdict::Pass);
    let plan_att = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &disc.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    let plan_yaml = r#"plan_version: 1
summary: Conflict recovery test
changes:
  - id: ch-conf
    title: Conflicted Wave Change
    target_repos: [api]
    depends_on: []
    acceptance_criteria: [Resolves conflict cleanly]
"#;
    write_stage_artifact(&env.work_root, &plan_att.id, "plan.yaml", plan_yaml);
    mark_attempt_done(&env.store, &plan_att.id, StageVerdict::Pass);
    let gate = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &plan_att.id, None, None, None)
        .await
        .unwrap()
        .opened_gate
        .unwrap();
    let imp0 = resolve_human_gate(&env, &run_id, &gate.id, "approve")
        .await
        .launched_attempt
        .unwrap();
    let change_id = imp0.change_id.clone().unwrap();
    let change = env
        .store
        .lock()
        .unwrap()
        .list_changes(Some(&run_id), None)
        .unwrap()
        .into_iter()
        .find(|c| c.id == change_id)
        .unwrap();
    let wt_path = PathBuf::from(&change.workspace.repos[0].path);
    let wt_branch = change.workspace.repos[0].branch.clone();
    let base_sha = run_git(&env.repo_dir, &["rev-parse", "main"]);

    // Seed an open conflicted ChangeRepoPr + pinned restack conflict artifacts + conflict_resolve attempt
    let conflict_dir = env
        .work_root
        .join("conflicts")
        .join(&change_id)
        .join("repo-api");
    let conflict_inputs_dir = conflict_dir.join("inputs");
    fs::create_dir_all(&conflict_inputs_dir).unwrap();
    let mut files = BTreeMap::new();
    for (fname, body) in [
        ("conflict-report.md", "# Conflict report\n"),
        ("original.diff", "diff --git a/f b/f\n"),
        ("parent-merge.diff", "diff --git a/p b/p\n"),
    ] {
        fs::write(conflict_inputs_dir.join(fname), body).unwrap();
        files.insert(fname.to_string(), sha256_hex(body.as_bytes()));
    }
    let manifest_json = serde_json::to_string_pretty(&ArtifactInputManifest { files }).unwrap();
    fs::write(conflict_inputs_dir.join("manifest.json"), &manifest_json).unwrap();
    let manifest_sha256 = sha256_hex(manifest_json.as_bytes());

    let conflict_ctx = ConflictRepoContext {
        repo_id: "repo-api".into(),
        new_base_branch: "main".into(),
        new_base_ref: "origin/main".into(),
        conflict_dir: conflict_dir.to_string_lossy().into_owned(),
        manifest_sha256,
        verify_dir: None,
        verify_manifest_sha256: None,
        resolved_base_sha: Some(base_sha.clone()),
        resolved_head_sha: None,
        human_resolved: false,
        merge_verified: false,
        verified: false,
    };
    // Use `imp0.started_at_ms` (never a future timestamp!): SQLite resolves latest attempt via
    // `ORDER BY started_at_ms DESC, rowid DESC LIMIT 1`, so `conflict_att` (higher rowid) strictly
    // follows `imp0`, and every subsequent real attempt (`mv1`, etc.) strictly follows `conflict_att`
    // regardless of host CPU speed!
    let conflict_ts = imp0.started_at_ms;
    mark_attempt_done(&env.store, &imp0.id, StageVerdict::Pass);
    let conflict_att = StageAttempt {
        id: format!("att-{}", Uuid::new_v4().simple()),
        run_id: run_id.clone(),
        change_id: Some(change_id.clone()),
        stage_id: "conflict_resolve".into(),
        stage_label: Some("Resolve Restack Conflict".into()),
        stage_kind: StageKind::Harness,
        board_column: SemanticBoardColumn::Implement,
        attempt_no: 1,
        status: StageAttemptStatus::Running,
        persona_id: Some("careful-implementer".into()),
        node_id: Some(NodeId::local()),
        harness_id: None,
        parent_attempt_id: Some(imp0.id.clone()),
        transition_reason: Some("restack_conflict:repo-api".into()),
        verdict: None,
        outcome_transition: None,
        intervention_reason: None,
        mux_handle: None,
        last_event_offset: 0,
        started_at_ms: conflict_ts,
        ended_at_ms: None,
    };
    {
        let s = env.store.lock().unwrap();
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "pr-conf-1".into(),
            run_id: run_id.clone(),
            plan_id: change.plan_id.clone(),
            change_id: change_id.clone(),
            repo_id: "repo-api".into(),
            repo_slug: "api".into(),
            branch: wt_branch.clone(),
            base_branch: "main".into(),
            merge_order: 1,
            pr_number: Some(42),
            pr_url: Some("https://example.test/pr/42".into()),
            expected_head_sha: Some(base_sha.clone()),
            remote_head_sha: Some(base_sha.clone()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: Some(base_sha.clone()),
            restack_state: RestackState::Conflict,
            merge_commit_sha: None,
            state: ChangePrState::Open,
            cursor_json: "{}".into(),
            hidden_at_ms: None,
            updated_at_ms: 3000,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: None,
            last_poll_error: None,
            delivery_mode: Default::default(),
        })
        .unwrap();
        let ctx_json = serde_json::to_string(&conflict_ctx).unwrap();
        s.upsert_task_memory_entry(&TaskMemoryEntry {
            id: format!("tm-cctx-{change_id}-repo-api"),
            run_id: run_id.clone(),
            change_id: Some(change_id.clone()),
            scope_kind: TaskMemoryScopeKind::Change,
            mem_key: "conflict/repo/repo-api".into(),
            revision: 1,
            content_sha256: sha256_hex(ctx_json.as_bytes()),
            content: ctx_json,
            updated_at_ms: 3000,
        })
        .unwrap();
        s.upsert_stage_attempt(&conflict_att).unwrap();
    }

    // 1. `conflict_resolve` commits resolution #1 -> advances to `merge_verify`
    fs::write(wt_path.join("resolved.txt"), "resolution v1\n").unwrap();
    run_git(&wt_path, &["add", "resolved.txt"]);
    run_git(&wt_path, &["commit", "-m", "conflict resolve v1"]);
    let head_v1 = run_git(&wt_path, &["rev-parse", "HEAD"]);
    mark_attempt_done(&env.store, &conflict_att.id, StageVerdict::Pass);
    let mv1 = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &conflict_att.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(mv1.stage_id, "merge_verify");

    // 2. `merge_verify` passes -> advances to canonical `test_review` (Goal-Backward Verification)
    mark_attempt_done(&env.store, &mv1.id, StageVerdict::Pass);
    let tr1 = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &mv1.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(tr1.stage_id, "test_review");

    // 3. `test_review` finds an issue and backtracks to `implement`!
    mark_attempt_done(&env.store, &tr1.id, StageVerdict::BacktrackImplement);
    let imp_rev = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &tr1.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(imp_rev.stage_id, "implement");

    // Launching revised `implement` MUST have invalidated prior verification!
    {
        let entries = env
            .store
            .lock()
            .unwrap()
            .list_task_memory_entries(&run_id, Some(&change_id))
            .unwrap();
        let ctx: ConflictRepoContext = serde_json::from_str(
            &entries
                .iter()
                .find(|e| e.mem_key == "conflict/repo/repo-api")
                .unwrap()
                .content,
        )
        .unwrap();
        assert!(!ctx.merge_verified && !ctx.verified);
    }

    // 4. Revised `implement` commits v2 -> MUST automatically re-route through `merge_verify`!
    fs::write(wt_path.join("resolved.txt"), "resolution v2 (fixed)\n").unwrap();
    run_git(&wt_path, &["add", "resolved.txt"]);
    run_git(&wt_path, &["commit", "-m", "conflict resolve v2"]);
    let head_v2 = run_git(&wt_path, &["rev-parse", "HEAD"]);
    assert_ne!(head_v1, head_v2);
    mark_attempt_done(&env.store, &imp_rev.id, StageVerdict::Pass);
    let mv2 = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &imp_rev.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(
        mv2.stage_id, "merge_verify",
        "revised implement in conflict chain must re-route through merge_verify"
    );

    // 5. `merge_verify` passes -> `test_review` passes (sets ctx.verified = true) -> `uat_signoff` -> `push_pr`
    mark_attempt_done(&env.store, &mv2.id, StageVerdict::Pass);
    let tr2 = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &mv2.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(tr2.stage_id, "test_review");
    mark_attempt_done(&env.store, &tr2.id, StageVerdict::Pass);
    let uat_gate = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &tr2.id, None, None, None)
        .await
        .unwrap()
        .opened_gate
        .unwrap();
    let push_att = resolve_human_gate(&env, &run_id, &uat_gate.id, "approve")
        .await
        .launched_attempt
        .unwrap();
    assert_eq!(push_att.stage_id, "push_pr");

    // 6. Push branch to origin & emit `pr-result.json` with `head_v2` -> conflict clears cleanly!
    run_git(&wt_path, &["push", "-u", "origin", &wt_branch]);
    let pr_result = serde_json::json!({
        "prs": [{
            "repo_id": "repo-api",
            "pr_number": 42,
            "pr_url": "https://example.test/pr/42",
            "head_sha": head_v2,
            "base_branch": "main",
            "branch": wt_branch
        }]
    });
    write_stage_artifact(
        &env.work_root,
        &push_att.id,
        "pr-result.json",
        &pr_result.to_string(),
    );
    mark_attempt_done(&env.store, &push_att.id, StageVerdict::Pass);
    let wait_adv = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &push_att.id, None, None, None)
        .await
        .unwrap();
    assert!(matches!(
        wait_adv.decision,
        DagDecision::AdvanceStage { ref next_stage_id, .. } if next_stage_id == "pr_review_wait"
    ));

    // Assert conflict cleared and PR head matches the verified revised commit `head_v2`!
    let s = env.store.lock().unwrap();
    let pr = s
        .list_change_repo_prs(Some(&change_id))
        .unwrap()
        .into_iter()
        .find(|p| p.repo_id == "repo-api")
        .unwrap();
    assert_eq!(pr.restack_state, RestackState::Idle);
    assert_eq!(pr.expected_head_sha.as_deref(), Some(head_v2.as_str()));
    let remaining_ctx = s
        .list_task_memory_entries(&run_id, Some(&change_id))
        .unwrap()
        .into_iter()
        .any(|e| e.mem_key == "conflict/repo/repo-api");
    assert!(
        !remaining_ctx,
        "conflict/repo/repo-api must be cleared after verified publication"
    );

    drop(s);
    let _ = fs::remove_dir_all(&env.tmp);
}

#[tokio::test]
async fn task_memory_validation_replay_idempotency_and_truncation_rejection() {
    // 1. Validator MUST reject coordinator-reserved/slash keys, outer->change writes, and inner->initiative writes!
    let bad_reserved_key = GSD_WAVES_V2_YAML.replace(
        "{ key: research, file: research.md }",
        "{ key: \"conflict/repo/r1\", file: research.md }",
    );
    assert!(
        parse_and_validate_workflow_v2(&bad_reserved_key).is_err(),
        "workflow declaring coordinator-style slash key MUST be rejected"
    );

    let bad_inner_init_write = GSD_WAVES_V2_YAML.replace(
        "write: [task.change.summary]",
        "write: [task.initiative.context]",
    );
    assert!(
        parse_and_validate_workflow_v2(&bad_inner_init_write).is_err(),
        "inner change_loop stage writing initiative task memory MUST be rejected"
    );

    let bad_outer_change_write = GSD_WAVES_V2_YAML.replace(
        "write: [task.initiative.research]",
        "write: [task.change.summary]",
    );
    assert!(
        parse_and_validate_workflow_v2(&bad_outer_change_write).is_err(),
        "outer stage writing change task memory MUST be rejected"
    );

    // 2. Oversized (> 256 KiB) task-memory artifact MUST fail closed (never silently persist partial UTF-8!)
    let env = setup_env("tm-guard");
    let started = env
        .engine
        .start_requirement(
            &env.store,
            StartRequirementInput {
                project_id: "proj-test".into(),
                title: "Task memory guard".into(),
                description: "Verify truncation failure and replay idempotency.".into(),
                target_repo_ids: vec!["repo-api".into()],
                work_kind: None,
                workflow_yaml: Some(GSD_WAVES_V2_YAML.into()),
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
    let att_id = started.initial_attempt.id.clone();

    let huge = "X".repeat(300 * 1024);
    write_stage_artifact(&env.work_root, &att_id, "research.md", &huge);
    mark_attempt_done(&env.store, &att_id, StageVerdict::Pass);
    let err = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &att_id, None, None, None)
        .await
        .expect_err("oversized >256 KiB task-memory artifact must fail closed");
    assert!(
        err.to_string().contains("exceeded maximum size"),
        "unexpected error: {err}"
    );
    // Nothing was persisted on failure
    assert!(
        env.store
            .lock()
            .unwrap()
            .list_task_memory_entries(&run_id, None)
            .unwrap()
            .is_empty()
    );

    // 3. Replay-idempotency: replace with valid artifact, advance once (rev=1), then simulate a
    //    crash-recovery replay of the SAME artifact content -> revision MUST stay 1!
    write_stage_artifact(&env.work_root, &att_id, "research.md", "CLEAN_RESEARCH_V1");
    let _ = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &att_id, None, None, None)
        .await
        .unwrap();
    let rev_after_first = env
        .store
        .lock()
        .unwrap()
        .list_task_memory_entries(&run_id, None)
        .unwrap()
        .into_iter()
        .find(|e| e.mem_key == "research")
        .unwrap()
        .revision;
    assert_eq!(rev_after_first, 1);

    // Simulate second attempt producing the exact same research.md content (e.g. re_research -> research_phase)
    // and verify identical content does not inflate revision!
    let disc_att = env
        .store
        .lock()
        .unwrap()
        .list_stage_attempts(Some(&run_id))
        .unwrap()
        .into_iter()
        .find(|a| a.stage_id == "discuss_phase")
        .unwrap();
    {
        let s = env.store.lock().unwrap();
        let mut d = disc_att.clone();
        d.status = StageAttemptStatus::Succeeded;
        d.verdict = Some(StageVerdict::Pass);
        d.outcome_transition = Some("re_research".into());
        d.ended_at_ms = Some(2500);
        s.upsert_stage_attempt(&d).unwrap();
    }
    let res_att2 = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &disc_att.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(res_att2.stage_id, "research_phase");
    write_stage_artifact(
        &env.work_root,
        &res_att2.id,
        "research.md",
        "CLEAN_RESEARCH_V1",
    );
    mark_attempt_done(&env.store, &res_att2.id, StageVerdict::Pass);
    let _ = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &res_att2.id, None, None, None)
        .await
        .unwrap();
    let rev_after_duplicate = env
        .store
        .lock()
        .unwrap()
        .list_task_memory_entries(&run_id, None)
        .unwrap()
        .into_iter()
        .find(|e| e.mem_key == "research")
        .unwrap()
        .revision;
    assert_eq!(
        rev_after_duplicate, 1,
        "identical task-memory content MUST NOT inflate revision"
    );

    let _ = fs::remove_dir_all(&env.tmp);
}

#[tokio::test]
async fn flat_singleton_workflow_task_prefix_reads_and_fallback_provenance() {
    let env = setup_env("flat-singleton");
    let flat_yaml = r#"id: bugfix-mem-v2
version: 2
workflow_family: bugfix-fast
summary: Flat singleton workflow with initiative task memory.
description: Tests outer initiative writes on implicit singleton Change runs, `task.`-prefixed read keys, and fallback bundle provenance.
best_use: Regression test for flat singleton workflows.
delivery:
  delivery_mode: remote_pr
task_memory:
  initiative:
    - { key: repro, file: repro.md }
stages:
  - id: reproduce
    label: "Reproduce Bug"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    memory:
      write: [task.initiative.repro]
    outputs: [repro.md]
    transitions:
      pass: implement
  - id: implement
    label: "Fix Bug"
    kind: harness
    board_column: implement
    persona: careful-implementer
    max_retries: 3
    memory:
      read:
        - { scope: task, keys: [task.initiative.repro], max_bytes: 4096 }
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
      pass: pr_review_wait
  - id: pr_review_wait
    label: "PR Awaiting Review"
    kind: wait
    board_column: pr_and_merge
    max_cycles: 3
    sensor:
      plugin: pr-sensor
      poll_interval_secs: 90
      config: {}
    transitions:
      merged_externally: $completed
      closed_without_merge: $needs_intervention
"#;
    let started = env
        .engine
        .start_requirement(
            &env.store,
            StartRequirementInput {
                project_id: "proj-test".into(),
                title: "Singleton task memory test".into(),
                description: "Verify initiative write on flat singleton workflow.".into(),
                target_repo_ids: vec!["repo-api".into()],
                work_kind: None,
                workflow_yaml: Some(flat_yaml.into()),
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
    let repro_att = started.initial_attempt;
    assert_eq!(repro_att.stage_id, "reproduce");
    // Implicit singleton workflow assigns a Change ID even on top-level outer stages!
    assert!(repro_att.change_id.is_some());

    write_stage_artifact(
        &env.work_root,
        &repro_att.id,
        "repro.md",
        "SINGLETON_REPRO_MARKER: panic at line 99",
    );
    mark_attempt_done(&env.store, &repro_att.id, StageVerdict::Pass);
    let imp_att = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &repro_att.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(imp_att.stage_id, "implement");

    // 1. Verify `repro.md` was ingested as Initiative task memory and delivered via `task.initiative.repro`!
    let imp_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == imp_att.id)
        .unwrap();
    assert!(
        imp_launch
            .memory_slice_markdown
            .contains("SINGLETON_REPRO_MARKER: panic at line 99"),
        "flat singleton `implement` must receive initiative `repro` via `task.initiative.repro` key: {}",
        imp_launch.memory_slice_markdown
    );

    // 2. Advance to `push_pr` (v2 stage with NO explicit `memory.read` rules) and verify fallback
    //    bundle STILL carries manifest-hashed `memory-provenance.json`!
    mark_attempt_done(&env.store, &imp_att.id, StageVerdict::Pass);
    let push_att = env
        .engine
        .advance_after_stage_completion(&env.store, &run_id, &imp_att.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(push_att.stage_id, "push_pr");
    let push_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == push_att.id)
        .unwrap();
    let push_bundle = PathBuf::from(&push_launch.bundle_dir);
    let push_manifest: BundleManifest =
        serde_json::from_str(&fs::read_to_string(push_bundle.join("manifest.json")).unwrap())
            .unwrap();
    assert!(
        push_manifest
            .files
            .iter()
            .any(|f| f.path == "memory-provenance.json"),
        "v2 fallback bundle without explicit memory.read rules must still emit manifest-hashed memory-provenance.json"
    );

    // 3. Matching outer & inner stage IDs: outer `check` (change_id=None) writes `task.initiative.outer_note`
    //    while inner `check` inside `change_loop` (change_id=Some) reads `initiative.outer_note` & writes `task.change.inner_note`!
    let same_id_yaml = r#"id: matching-outer-inner-id-v2
version: 2
workflow_family: custom-test
task_memory:
  initiative:
    - { key: outer_note, file: outer-note.md }
  change:
    - { key: inner_note, file: inner-note.md }
stages:
  - id: check
    label: "Outer Check"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    memory:
      write: [task.initiative.outer_note]
    outputs: [outer-note.md, plan.yaml]
    transitions:
      pass: loop_changes
  - id: loop_changes
    label: "Loop"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: sequential
    transitions:
      all_merged: $completed
      plan_invalidated: check
    stages:
      - id: check
        label: "Inner Check"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 2
        memory:
          read:
            - { scope: task, keys: [initiative.outer_note], max_bytes: 4096 }
          write: [task.change.inner_note]
        outputs: [inner-note.md]
        transitions:
          pass: $change_done
"#;
    let started_same = env
        .engine
        .start_requirement(
            &env.store,
            StartRequirementInput {
                project_id: "proj-test".into(),
                title: "Matching outer/inner stage IDs".into(),
                description: "Outer `check` must not be misclassified as inner `check`.".into(),
                target_repo_ids: vec!["repo-api".into()],
                work_kind: None,
                workflow_yaml: Some(same_id_yaml.into()),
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
    let run_same = started_same.run.id.clone();
    let outer_check = started_same.initial_attempt;
    assert_eq!(outer_check.stage_id, "check");
    assert!(outer_check.change_id.is_none());
    write_stage_artifact(
        &env.work_root,
        &outer_check.id,
        "outer-note.md",
        "OUTER_STAGE_NOTE_PRESERVED",
    );
    write_stage_artifact(
        &env.work_root,
        &outer_check.id,
        "plan.yaml",
        "plan_version: 1\nsummary: same-id\nchanges:\n  - id: ch-same\n    title: Same\n    target_repos: [api]\n",
    );
    mark_attempt_done(&env.store, &outer_check.id, StageVerdict::Pass);
    let inner_check = env
        .engine
        .advance_after_stage_completion(&env.store, &run_same, &outer_check.id, None, None, None)
        .await
        .unwrap()
        .launched_attempt
        .unwrap();
    assert_eq!(inner_check.stage_id, "check");
    assert!(inner_check.change_id.is_some());
    let inner_launch = env
        .harness
        .take_launches()
        .into_iter()
        .find(|l| l.attempt_id == inner_check.id)
        .unwrap();
    assert!(
        inner_launch
            .memory_slice_markdown
            .contains("OUTER_STAGE_NOTE_PRESERVED"),
        "outer `check` initiative write must persist and flow into inner `check` even when both share stage ID `check`"
    );

    let _ = fs::remove_dir_all(&env.tmp);
}
