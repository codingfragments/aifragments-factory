use std::collections::BTreeMap;
use std::process::Command;
use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

#[derive(Default)]
struct RecordingMux {
    spawned: StdMutex<Vec<SpawnSpec>>,
}

#[async_trait]
impl MultiplexerAdapter for RecordingMux {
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
        let label = spec.session_label.clone();
        self.spawned.lock().unwrap().push(spec);
        Ok(MuxHandle {
            node_id: NodeId::local(),
            mux_kind: MuxKind::Rex,
            session_id: session_id.to_string(),
            session_label: label,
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
    for args in [
        &["init", "-b", "main"][..],
        &["config", "user.email", "test@example.test"],
        &["config", "user.name", "Test"],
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
    std::fs::write(dir.join("README.md"), "# Repo\n").unwrap();
    assert!(
        Command::new("git")
            .args(["add", "."])
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        Command::new("git")
            .args(["commit", "-m", "initial"])
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success()
    );
}

fn sample_pi_profile(id: &str, declined_personas: Vec<&str>) -> HarnessProfile {
    HarnessProfile {
        id: id.into(),
        name: id.into(),
        description: String::new(),
        kind: HarnessKind::Pi,
        binary: "pi".into(),
        builtin: false,
        agent_dir_mode: HarnessAgentDirMode::HostSymlink,
        managed_agent_dir: None,
        host_symlinks: vec![],
        extra_extensions: vec![],
        extra_skills: vec![],
        declined_skills: vec![],
        declined_extensions: vec![],
        declined_mcp_servers: vec![],
        declined_personas: declined_personas.into_iter().map(str::to_string).collect(),
        stage_env: BTreeMap::new(),
        env_passthrough: vec![],
        mcp_allowlist: McpAllowlist::default(),
        enabled_models: vec![],
        default_models: vec![ModelSpec {
            provider: "anthropic".into(),
            id: "claude-sonnet-4-6".into(),
            thinking: ThinkingLevel::Medium,
        }],
        persona_models: BTreeMap::new(),
        writable_dirs: vec![],
        catalog_refresh: None,
    }
}

async fn json_body<T: serde::de::DeserializeOwned>(resp: axum::response::Response) -> T {
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or_else(|e| {
        panic!(
            "JSON decode error: {e}; body={}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

#[tokio::test]
async fn phase_c_node_groups_fallback_rules_and_memory_injected_skills() {
    let tmp = std::env::temp_dir().join(format!(
        "factoryd-phase-c-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let repo_dir = tmp.join("repo");
    init_git_repo(&repo_dir);

    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();

    let db_path = cfg_dir.join("state.db");
    let work_root = cfg_dir.join("work");
    let mux = Arc::new(RecordingMux::default());
    let store = FactoryStore::open(&db_path).unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        mux.clone(),
        Arc::new(PiHarnessAdapter::new()),
        work_root,
        false,
        None,
    );
    state.configure_local_config_dir(cfg_dir.clone()).unwrap();
    state.ensure_live_defaults().unwrap();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_harness_profile(&sample_pi_profile("pi-gw", vec!["test-verifier"]))
            .unwrap();
        store
            .upsert_harness_profile(&sample_pi_profile("pi-alt", vec![]))
            .unwrap();
        store
            .upsert_harness_profile(&sample_pi_profile("pi-solo", vec![]))
            .unwrap();
        let mut codex = sample_pi_profile("codex-pty", vec![]);
        codex.kind = HarnessKind::Codex;
        codex.binary = "codex".into();
        store.upsert_harness_profile(&codex).unwrap();
    }

    let app = build_app(state.clone());

    // Create Project + seed a Memory-Injected Skill and a secret-containing skill (which MUST be rejected).
    let r_proj = app
        .clone()
        .oneshot(
            Request::post("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "gamma".into(),
                        name: "Gamma".into(),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        workflow_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "repo".into(),
                            local_path: repo_dir.to_string_lossy().into_owned(),
                            git_url: None,
                            rel_path: None,
                            default_branch: "main".into(),
                            arch_role: "app".into(),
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
    let created_proj: CreateProjectResponse = json_body(r_proj).await;
    let project_id = created_proj.project.id.clone();
    let project_memory_root = std::path::PathBuf::from(&created_proj.project.memory_root);
    let repo_id = created_proj.repositories[0].id.clone();

    // P0 #1 & P0 #2: Write genuine files into a REAL Git-backed Factory Memory repository and
    // scan them through production `MemoryRepository::scan_all` (zero synthetic paths!).
    {
        std::fs::create_dir_all(&project_memory_root).unwrap();
        let proj_skills_dir = project_memory_root
            .join("projects")
            .join("gamma")
            .join("skills");
        std::fs::create_dir_all(&proj_skills_dir).unwrap();
        std::fs::write(
            proj_skills_dir.join("rust-safety.md"),
            "# Rust Safety Playbook\nAlways run clippy with -D warnings.\n",
        )
        .unwrap();
        std::fs::write(
            proj_skills_dir.join("bad-secret.md"),
            "# Leaked Secret\napi_key=sk-live-do-not-inject\n",
        )
        .unwrap();
        // P0 regression: overlong 65-char slug containing a secret MUST ALSO be excluded from
        // skill dir, persona-memory.md, AND immutable bundle memory-slice.md!
        std::fs::write(
            proj_skills_dir.join(format!("{}.md", "x".repeat(65))),
            "# Overlong Secret\napi_key=sk-live-overlong-never-leak\n",
        )
        .unwrap();
        let mem_repo = factory_memory::MemoryRepository::open(&project_memory_root).unwrap();
        let scanned = mem_repo
            .scan_all_with_owners(&[factory_memory::RepoOwnerHint {
                project_id: project_id.clone(),
                project_slug: "gamma".into(),
                repo_id: repo_id.clone(),
                repo_slug: "repo".into(),
            }])
            .unwrap();
        assert!(
            scanned
                .iter()
                .any(|d| d.rel_path == "projects/gamma/skills/rust-safety.md"),
            "production scanner must discover projects/gamma/skills/rust-safety.md; got {:?}",
            scanned.iter().map(|d| &d.rel_path).collect::<Vec<_>>()
        );
        let store = state.store.lock().unwrap();
        for doc in scanned {
            store.upsert_memory_doc(&doc).unwrap();
        }
    }

    // Mark `local` node Online so online-only admission succeeds cleanly.
    {
        let store = state.store.lock().unwrap();
        let mut local_n = store
            .list_nodes()
            .unwrap()
            .into_iter()
            .find(|n| n.id == NodeId::local())
            .unwrap();
        local_n.health.status = NodeStatus::Online;
        store.upsert_node(&local_n).unwrap();
    }

    // 1. NodeGroup CRUD + sole-harness delete protection + `(NodeGroup, Harness)` admission.
    let r_ng1 = app
        .clone()
        .oneshot(
            Request::post("/api/node-groups")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&NodeGroup {
                        id: "local-pool".into(),
                        name: "Local Pool".into(),
                        description: "Primary local worker".into(),
                        node_ids: vec![NodeId::local()],
                        provided_harnesses: vec!["pi-plain".into(), "pi-alt".into()],
                        work_root: None,
                        projects_root: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ng1.status(), StatusCode::OK);

    let r_ng_solo = app
        .clone()
        .oneshot(
            Request::post("/api/node-groups")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&NodeGroup {
                        id: "solo-pool".into(),
                        name: "Solo Pool".into(),
                        description: String::new(),
                        node_ids: vec![NodeId::local()],
                        provided_harnesses: vec!["pi-solo".into()],
                        work_root: None,
                        projects_root: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_ng_solo.status(), StatusCode::OK);

    // Deleting `pi-solo` MUST fail with 409 because it's the sole harness on `solo-pool`!
    let r_del_solo = app
        .clone()
        .oneshot(
            Request::delete("/api/harnesses/pi-solo")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del_solo.status(), StatusCode::CONFLICT);

    // Specifying BOTH `node_id` and `node_group_id` -> 400 BadRequest
    let r_both = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Both Node and Group".into(),
                        description: "Invalid".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-alt".into()),
                        node_id: Some("local".into()),
                        node_group_id: Some("local-pool".into()),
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
    assert_eq!(r_both.status(), StatusCode::BAD_REQUEST);

    // Starting on `local-pool` with disallowed `pi-gw` -> 400 BadRequest
    let r_disallowed = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Disallowed by Group".into(),
                        description: "pi-gw not in local-pool".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-gw".into()),
                        node_id: None,
                        node_group_id: Some("local-pool".into()),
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
    assert_eq!(r_disallowed.status(), StatusCode::BAD_REQUEST);

    // Starting on `local-pool` with allowed `pi-alt` -> 200 OK + Memory-Injected Skill materialized!
    let r_ok_group = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Group Allowed + Memory Skill".into(),
                        description: "Should bind local + pi-alt + inject rust-safety skill".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-alt".into()),
                        node_id: None,
                        node_group_id: Some("local-pool".into()),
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
    assert_eq!(r_ok_group.status(), StatusCode::OK);
    let started_group: StartRequirementResponse = json_body(r_ok_group).await;

    // Verify Memory-Injected Skill `rust-safety` was materialized & passed via `--skill`,
    // and `bad-secret` was rejected across ALL generated artifacts (skill dir, system prompt, AND immutable bundle)!
    let stage_dir_group = state
        .work_root
        .join("stages")
        .join(&started_group.attempt_id);
    let safe_skill_path = stage_dir_group
        .join("memory-skills")
        .join("rust-safety")
        .join("SKILL.md");
    assert!(safe_skill_path.is_file());
    assert!(
        std::fs::read_to_string(&safe_skill_path)
            .unwrap()
            .contains("# Rust Safety Playbook")
    );
    assert!(
        !stage_dir_group
            .join("memory-skills")
            .join("bad-secret")
            .exists()
    );
    let persona_mem = std::fs::read_to_string(stage_dir_group.join("persona-memory.md")).unwrap();
    assert!(
        !persona_mem.contains("sk-live-do-not-inject")
            && !persona_mem.contains("sk-live-overlong-never-leak"),
        "rejected secret-bearing skills (incl. overlong slugs) MUST NEVER leak into stage persona-memory.md"
    );
    let bundle_dir_name = &started_group.bundle_hash[..16.min(started_group.bundle_hash.len())];
    let bundle_slice = state
        .work_root
        .join("bundles")
        .join(bundle_dir_name)
        .join("memory-slice.md");
    assert!(
        bundle_slice.is_file(),
        "expected published bundle memory-slice.md at {}",
        bundle_slice.display()
    );
    let slice_text = std::fs::read_to_string(&bundle_slice).unwrap();
    assert!(
        !slice_text.contains("sk-live-do-not-inject")
            && !slice_text.contains("sk-live-overlong-never-leak"),
        "rejected secret-bearing skills (incl. overlong slugs) MUST NEVER leak into immutable Execution Bundle memory-slice.md"
    );
    {
        let spawned = mux.spawned.lock().unwrap();
        assert_eq!(spawned.len(), 1);
        let safe_str = safe_skill_path.to_string_lossy().into_owned();
        assert!(
            spawned[0].command.iter().any(|arg| arg == &safe_str),
            "expected Pi spawn command to include --skill {safe_str}, got {:?}",
            spawned[0].command
        );
    }

    // 2. Declarative Fallback Rules: reject non-Pi target (400), then add Pi rule and verify auto-fallback!
    let r_bad_rule = app
        .clone()
        .oneshot(
            Request::post("/api/harness-rules")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&HarnessFallbackRule {
                        id: "bad-codex-rule".into(),
                        priority: 10,
                        persona_id: "*".into(),
                        from_harness_id: None,
                        target_harness_ids: vec!["codex-pty".into()],
                        enabled: true,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_bad_rule.status(), StatusCode::BAD_REQUEST);

    let rule = HarnessFallbackRule {
        id: "explorer-gw-to-alt".into(),
        priority: 10,
        persona_id: "test-verifier".into(),
        from_harness_id: Some("pi-gw".into()),
        target_harness_ids: vec!["pi-alt".into()],
        enabled: true,
    };
    let r_add_rule = app
        .clone()
        .oneshot(
            Request::post("/api/harness-rules")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&rule).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_add_rule.status(), StatusCode::OK);

    // Start Run on `pi-gw` (which declines `staff-explorer`): rule auto-resolves to `pi-alt`
    // with ZERO human gates injected!
    let r_auto = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Rule Auto-Fallback".into(),
                        description: "Should auto-resolve pi-gw -> pi-alt via rule".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-gw".into()),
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
    assert_eq!(r_auto.status(), StatusCode::OK);
    let started_auto: StartRequirementResponse = json_body(r_auto).await;
    assert_eq!(mux.spawned.lock().unwrap().len(), 2);
    {
        let store = state.store.lock().unwrap();
        let att = store
            .list_stage_attempts(Some(&started_auto.run_id))
            .unwrap()
            .into_iter()
            .find(|a| a.id == started_auto.attempt_id)
            .unwrap();
        assert_eq!(att.harness_id.as_deref(), Some("pi-alt"));
        assert_eq!(att.status, StageAttemptStatus::Running);
        let gates: Vec<_> = store
            .list_gates(true)
            .unwrap()
            .into_iter()
            .filter(|g| g.run_id == started_auto.run_id)
            .collect();
        assert!(gates.is_empty(), "enabled rule must bypass human gate");
    }

    // Disable rule -> next Run on `pi-gw` falls back to injecting `HarnessSelection` human gate!
    let mut disabled_rule = rule.clone();
    disabled_rule.enabled = false;
    let r_dis = app
        .clone()
        .oneshot(
            Request::put("/api/harness-rules/explorer-gw-to-alt")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&disabled_rule).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_dis.status(), StatusCode::OK);

    let r_gated = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Disabled Rule Escalates".into(),
                        description: "Should inject HarnessSelection human gate".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-gw".into()),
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
    assert_eq!(r_gated.status(), StatusCode::OK);
    let started_gated: StartRequirementResponse = json_body(r_gated).await;
    assert_eq!(mux.spawned.lock().unwrap().len(), 2);
    {
        let store = state.store.lock().unwrap();
        let gates: Vec<_> = store
            .list_gates(true)
            .unwrap()
            .into_iter()
            .filter(|g| g.run_id == started_gated.run_id)
            .collect();
        assert_eq!(gates.len(), 1);
        assert_eq!(gates[0].gate_type, GateType::HarnessSelection);
    }

    // 3. P1 #4: Automatic fallback MUST NEVER escape the Run's selected NodeGroup allowlist!
    //    `strict-gw-group` permits ONLY `["pi-gw"]` while `local` permits all harnesses.
    //    With `explorer-gw-to-alt` re-enabled, starting on `strict-gw-group` with `pi-gw` MUST NOT
    //    fall back to `pi-alt` — it injects `HarnessSelection` with `compatible_harness_ids == []`!
    let r_re_enable = app
        .clone()
        .oneshot(
            Request::put("/api/harness-rules/explorer-gw-to-alt")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&rule).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_re_enable.status(), StatusCode::OK);

    let r_strict_ng = app
        .clone()
        .oneshot(
            Request::post("/api/node-groups")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&NodeGroup {
                        id: "strict-gw-group".into(),
                        name: "Strict GW Group".into(),
                        description: "Only allows pi-gw".into(),
                        node_ids: vec![NodeId::local()],
                        provided_harnesses: vec!["pi-gw".into()],
                        work_root: None,
                        projects_root: None,
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_strict_ng.status(), StatusCode::OK);

    let spawns_before_strict = mux.spawned.lock().unwrap().len();
    let r_strict_run = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Group Enforces Allowlist On Fallback".into(),
                        description: "Fallback rule must not escape strict-gw-group".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                        workflow_id: None,
                        harness_id: Some("pi-gw".into()),
                        node_id: None,
                        node_group_id: Some("strict-gw-group".into()),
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
    assert_eq!(r_strict_run.status(), StatusCode::OK);
    let started_strict: StartRequirementResponse = json_body(r_strict_run).await;
    assert_eq!(
        mux.spawned.lock().unwrap().len(),
        spawns_before_strict,
        "fallback rule MUST NOT escape strict-gw-group to spawn pi-alt"
    );
    {
        let store = state.store.lock().unwrap();
        let g = store
            .list_gates(true)
            .unwrap()
            .into_iter()
            .find(|g| g.run_id == started_strict.run_id)
            .unwrap();
        assert!(matches!(
            g.request,
            GatePayload::HarnessSelection {
                ref compatible_harness_ids,
                ..
            } if compatible_harness_ids.is_empty()
        ));
    }
    // Active Run bound to `strict-gw-group` blocks DELETE /api/node-groups/strict-gw-group (409)!
    let r_del_active_ng = app
        .clone()
        .oneshot(
            Request::delete("/api/node-groups/strict-gw-group")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_del_active_ng.status(), StatusCode::CONFLICT);

    // 4. P1 #3: Offline / Reconnecting nodes MUST be rejected cleanly by group & explicit admission
    //    with ZERO persisted runs!
    for bad_status in [NodeStatus::Offline, NodeStatus::Reconnecting] {
        {
            let store = state.store.lock().unwrap();
            let mut local_n = store
                .list_nodes()
                .unwrap()
                .into_iter()
                .find(|n| n.id == NodeId::local())
                .unwrap();
            local_n.health.status = bad_status;
            store.upsert_node(&local_n).unwrap();
        }
        let runs_before = state.store.lock().unwrap().list_runs().unwrap().len();
        let r_off_group = app
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: project_id.clone(),
                            title: "Offline Group Admission".into(),
                            description: "Must fail cleanly".into(),
                            target_repo_ids: vec![repo_id.clone()],
                            work_kind: Some(RequirementWorkKind::Bug),
                            workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                            workflow_id: None,
                            harness_id: Some("pi-plain".into()),
                            node_id: None,
                            node_group_id: Some("local-pool".into()),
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
        assert_eq!(r_off_group.status(), StatusCode::BAD_REQUEST);
        let r_off_explicit = app
            .clone()
            .oneshot(
                Request::post("/api/requirements/start")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&StartRequirementRequest {
                            project_id: project_id.clone(),
                            title: "Offline Explicit Node Admission".into(),
                            description: "Must fail cleanly".into(),
                            target_repo_ids: vec![repo_id.clone()],
                            work_kind: Some(RequirementWorkKind::Bug),
                            workflow_yaml: Some(factory_engine::BUGFIX_FAST_V2_YAML.into()),
                            workflow_id: None,
                            harness_id: Some("pi-plain".into()),
                            node_id: Some("local".into()),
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
        assert_eq!(r_off_explicit.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            state.store.lock().unwrap().list_runs().unwrap().len(),
            runs_before
        );
    }

    // 4b. P1: Transactional run creation rejects a concurrently deleted NodeGroup!
    {
        let store = state.store.lock().unwrap();
        let ws_g = RequirementWorkspace::new(
            tmp.join("ghost-ng-ws").to_string_lossy(),
            vec![RepoWorktree {
                repo_id: repo_id.clone(),
                slug: "repo".into(),
                path: repo_dir.to_string_lossy().into_owned(),
                branch: "main".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap();
        let req_g = Requirement {
            ephemeral: false,
            id: "req-deleted-ng".into(),
            project_id: project_id.clone(),
            slug: "req-deleted-ng".into(),
            title: "Deleted NG".into(),
            description: "desc".into(),
            target_repo_ids: vec![repo_id.clone()],
            workflow_family: "bugfix-fast".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: RequirementWorkKind::Bug,
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 9000,
            preferred_workflow_params: Default::default(),
        };
        let run_g = Run {
            ephemeral: false,
            id: "run-deleted-ng".into(),
            requirement_id: "req-deleted-ng".into(),
            workflow_id: "bugfix-fast-v2".into(),
            workflow_yaml: factory_engine::BUGFIX_FAST_V2_YAML.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: Some("group-vanished-concurrently".into()),
            pinned_work_root: None,
            status: RunStatus::Queued,
            current_stage: "reproduce".into(),
            intervention_reason: None,
            workspace: ws_g,
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 9000,
            updated_at_ms: 9000,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        };
        let att_g = StageAttempt {
            id: "att-deleted-ng".into(),
            run_id: "run-deleted-ng".into(),
            change_id: None,
            stage_id: "reproduce".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Discover,
            stage_label: Some("Reproduce".into()),
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: Some(DEFAULT_HARNESS_ID.into()),
            persona_id: Some("staff-explorer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 9000,
            ended_at_ms: None,
        };
        let err_ng = store
            .persist_requirement_start_v2_atomic(&req_g, &run_g, None, &att_g, None, None, 9000)
            .unwrap_err();
        assert!(matches!(
            err_ng,
            factory_store::StoreError::TransitionConflict(_)
        ));
    }

    // 4c. P1: Zero-byte `stage.memory.read` rule (`max_bytes: 0` on project) excludes project skills!
    {
        let store = state.store.lock().unwrap();
        let mut local_n = store
            .list_nodes()
            .unwrap()
            .into_iter()
            .find(|n| n.id == NodeId::local())
            .unwrap();
        local_n.health.status = NodeStatus::Online;
        store.upsert_node(&local_n).unwrap();
    }
    let mut wf_zero_budget =
        factory_engine::parse_and_validate_workflow_v2(factory_engine::BUGFIX_FAST_V2_YAML)
            .unwrap();
    wf_zero_budget.stages[0].memory = Some(StageMemoryConfig {
        read: vec![StageMemoryReadRule {
            scope: MemoryLayer::Project,
            max_bytes: Some(0),
            keys: vec![],
        }],
        write: vec![],
        propose_promotions: vec![],
        in_repo_memory_editable: false,
    });
    let r_zero = app
        .clone()
        .oneshot(
            Request::post("/api/requirements/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&StartRequirementRequest {
                        project_id: project_id.clone(),
                        title: "Zero Budget Excludes Skill".into(),
                        description: "max_bytes=0 must not inject project skill".into(),
                        target_repo_ids: vec![repo_id.clone()],
                        work_kind: Some(RequirementWorkKind::Bug),
                        workflow_yaml: Some(serde_yaml::to_string(&wf_zero_budget).unwrap()),
                        workflow_id: None,
                        harness_id: Some("pi-plain".into()),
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
    assert_eq!(r_zero.status(), StatusCode::OK);
    let started_zero: StartRequirementResponse = json_body(r_zero).await;
    assert!(
        !state
            .work_root
            .join("stages")
            .join(&started_zero.attempt_id)
            .join("memory-skills")
            .join("rust-safety")
            .exists(),
        "zero-byte project memory read rule must NOT inject project skill"
    );

    // 5. P2 #8: Deleting a custom persona prunes its persona-specific fallback rules while keeping `"*"` wildcard rules!
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_persona(&ResolvedPersona {
                id: "temp-custom".into(),
                name: "Temp Custom".into(),
                role: "Temp".into(),
                system_instructions: "Temp".into(),
                models: vec![],
                max_transient_errors_before_failover: 1,
                stage_budget_cap_usd: None,
                skills: vec![],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
        store
            .upsert_harness_fallback_rule(&HarnessFallbackRule {
                id: "rule-temp-custom".into(),
                priority: 0,
                persona_id: "temp-custom".into(),
                from_harness_id: None,
                target_harness_ids: vec!["pi-plain".into()],
                enabled: true,
            })
            .unwrap();
        store
            .upsert_harness_fallback_rule(&HarnessFallbackRule {
                id: "rule-wildcard".into(),
                priority: 50,
                persona_id: "*".into(),
                from_harness_id: None,
                target_harness_ids: vec!["pi-plain".into()],
                enabled: true,
            })
            .unwrap();
        let outcome = store.delete_persona_if_unreferenced("temp-custom").unwrap();
        assert_eq!(outcome, factory_store::PersonaDeleteOutcome::Deleted);
        let rules_after = store.list_harness_fallback_rules().unwrap();
        assert!(!rules_after.iter().any(|r| r.id == "rule-temp-custom"));
        assert!(rules_after.iter().any(|r| r.id == "rule-wildcard"));
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
