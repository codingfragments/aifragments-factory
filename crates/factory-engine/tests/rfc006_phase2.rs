use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use async_trait::async_trait;
use factory_domain::*;
use factory_engine::{NodeRepoResolver, WorktreeManager};
use factory_store::FactoryStore;
use factory_store::auth::{AuthStore, TokenScope};
use factory_store::portability::{ExportBundleOptions, ImportBundleOptions};
use factory_transport::{
    ExecOutput, ExecRawOutput, LocalTransport, NodeTransport, StageWatchHandle, TransportResult,
};
use uuid::Uuid;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Transport wrapper injecting `git -c url.<upstream_prefix>.insteadOf=https://mirror.test/`
/// so tests exercise the EXACT production `NodeRepoResolver::ensure_mirror_ready` &
/// `WorktreeManager::prepare_workspace_on_node` code paths with valid credential-free HTTPS URLs!
struct MirrorRewriteTransport {
    inner: LocalTransport,
    upstream_root: PathBuf,
}

#[async_trait]
impl NodeTransport for MirrorRewriteTransport {
    fn node_id(&self) -> &NodeId {
        self.inner.node_id()
    }

    fn kind(&self) -> TransportKind {
        self.inner.kind()
    }

    async fn health_check(&self) -> TransportResult<NodeHealth> {
        self.inner.health_check().await
    }

    async fn exec(
        &self,
        argv: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> TransportResult<ExecOutput> {
        if argv.first().map(String::as_str) == Some("git") {
            let mut rewritten = vec![
                "git".to_string(),
                "-c".to_string(),
                format!(
                    "url.{}/.insteadOf=https://mirror.test/",
                    self.upstream_root.display()
                ),
            ];
            rewritten.extend_from_slice(&argv[1..]);
            return self.inner.exec(&rewritten, cwd, timeout).await;
        }
        self.inner.exec(argv, cwd, timeout).await
    }

    async fn exec_raw(
        &self,
        argv: &[String],
        cwd: Option<&Path>,
        timeout: Duration,
    ) -> TransportResult<ExecRawOutput> {
        self.inner.exec_raw(argv, cwd, timeout).await
    }

    async fn exec_with_stdin(
        &self,
        cmd: &[String],
        cwd: Option<&Path>,
        stdin_bytes: &[u8],
        timeout: Duration,
    ) -> TransportResult<ExecOutput> {
        self.inner
            .exec_with_stdin(cmd, cwd, stdin_bytes, timeout)
            .await
    }

    async fn ensure_dir(&self, path: &Path) -> TransportResult<()> {
        self.inner.ensure_dir(path).await
    }

    async fn ensure_symlink(&self, target_path: &Path, link_path: &Path) -> TransportResult<()> {
        self.inner.ensure_symlink(target_path, link_path).await
    }

    async fn path_exists(&self, path: &Path) -> TransportResult<bool> {
        self.inner.path_exists(path).await
    }

    async fn push_path(&self, local: &Path, remote: &Path) -> TransportResult<()> {
        self.inner.push_path(local, remote).await
    }

    async fn push_dir_create_only(&self, local: &Path, remote: &Path) -> TransportResult<bool> {
        self.inner.push_dir_create_only(local, remote).await
    }

    async fn pull_path(&self, remote: &Path, local: &Path) -> TransportResult<()> {
        self.inner.pull_path(remote, local).await
    }

    async fn write_file_atomic(&self, path: &Path, bytes: &[u8]) -> TransportResult<()> {
        self.inner.write_file_atomic(path, bytes).await
    }

    async fn append_line(&self, path: &Path, line: &str) -> TransportResult<()> {
        self.inner.append_line(path, line).await
    }

    async fn read_from_offset(&self, path: &Path, offset: u64) -> TransportResult<(u64, Vec<u8>)> {
        self.inner.read_from_offset(path, offset).await
    }

    async fn read_bounded_contained_file(
        &self,
        root: &Path,
        rel_path: &str,
        max_bytes: usize,
    ) -> TransportResult<Option<(Vec<u8>, bool)>> {
        self.inner
            .read_bounded_contained_file(root, rel_path, max_bytes)
            .await
    }

    async fn list_dir(&self, remote: &Path) -> TransportResult<Vec<String>> {
        self.inner.list_dir(remote).await
    }

    async fn watch_stages(&self, stages_root: &Path) -> TransportResult<StageWatchHandle> {
        self.inner.watch_stages(stages_root).await
    }
}

#[test]
fn rfc006_phase2_validates_credential_free_git_urls_without_secret_disclosure_and_5tier_resolver() {
    // 1. P0 #1: Credential-free git_url enforcement NEVER echoes rejected secrets!
    let sentinel = "SUPER_SECRET_TOKEN_999";
    for ok_url in [
        "https://github.com/codingfragments/aifragments-factory.git",
        "git@github.com:codingfragments/aifragments-factory.git",
        "ssh://git@github.com/codingfragments/aifragments-factory.git",
        "git://git.internal.local/org/repo.git",
    ] {
        assert!(
            validate_credential_free_git_url(ok_url).is_ok(),
            "expected valid url: {ok_url}"
        );
    }
    for bad_url in [
        format!("https://alice:{sentinel}@github.com/org/repo.git"),
        format!("http://{sentinel}@github.com/org/repo.git"),
        format!("https://github.com/org/repo.git?token={sentinel}"),
        format!("https://github.com/org/repo.git#{sentinel}"),
        format!("ssh://git:{sentinel}@github.com/org/repo.git"),
        format!("git:{sentinel}@github.com:org/repo.git"),
        "-uext::sh".to_string(),
        "file:///tmp/repo.git".to_string(),
        "/local/path/repo".to_string(),
        "".to_string(),
    ] {
        let err = validate_credential_free_git_url(&bad_url).unwrap_err();
        assert!(
            !err.to_string().contains(sentinel),
            "credential leaked in error message: {err}"
        );
    }

    // 2. Portable rel_path validation
    for ok_rel in ["api", "services/api", "packages/web-ui"] {
        assert!(validate_portable_rel_path(ok_rel).is_ok());
    }
    for bad_rel in [
        "",
        "/abs/path",
        "../escape",
        "a/../b",
        "C:\\win\\repo",
        "a/./b",
    ] {
        assert!(validate_portable_rel_path(bad_rel).is_err());
    }

    // 3. 5-tier NodeRepoResolver precedence
    let project = Project {
        id: "proj-atlas".into(),
        slug: "atlas".into(),
        name: "Atlas".into(),
        workflow_id: "feature-sdlc-v2".into(),
        memory_root: "/mem".into(),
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
    };
    let repo = Repository {
        id: "repo-api".into(),
        project_id: "proj-atlas".into(),
        slug: "api".into(),
        git_url: Some("git@github.com:atlas/api.git".into()),
        rel_path: Some("services/api".into()),
        local_path: "/Users/alice/src/atlas/services/api".into(),
        default_branch: "main".into(),
        arch_role: "api".into(),
        in_repo_memory_paths: vec![],
        approval_policy: Default::default(),
        delivery_mode: Default::default(),
        pr_plugin_id: None,
    };
    let mut ssh_node = Node {
        id: NodeId::from("devbox-linux"),
        label: "Linux SSH".into(),
        transport_kind: TransportKind::Ssh,
        mux_kind: MuxKind::Rex,
        ssh_host: Some("ssh://devbox".into()),
        work_root: "/home/dev/work".into(),
        projects_root: Some("/home/dev/projects".into()),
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
    };
    let ov = vec![NodeRepoOverride {
        node_id: ssh_node.id.clone(),
        repo_id: repo.id.clone(),
        repo_path: "/srv/custom-api".into(),
    }];
    let pr = vec![NodeProjectRoot {
        node_id: ssh_node.id.clone(),
        project_id: project.id.clone(),
        root_path: "/srv/atlas".into(),
    }];

    assert_eq!(
        NodeRepoResolver::resolve(&ssh_node, &project, &repo, &pr, &ov)
            .unwrap()
            .git_dir,
        "/srv/custom-api"
    );
    assert_eq!(
        NodeRepoResolver::resolve(&ssh_node, &project, &repo, &pr, &[])
            .unwrap()
            .git_dir,
        "/srv/atlas/services/api"
    );
    assert_eq!(
        NodeRepoResolver::resolve(&ssh_node, &project, &repo, &[], &[])
            .unwrap()
            .git_dir,
        "/home/dev/projects/atlas/services/api"
    );

    ssh_node.projects_root = None;
    let r4 = NodeRepoResolver::resolve(&ssh_node, &project, &repo, &[], &[]).unwrap();
    assert_eq!(r4.git_dir, "/home/dev/work/mirrors/atlas/api.git");
    assert_eq!(r4.base_ref, "refs/remotes/origin/main");
    assert!(r4.is_managed_mirror);

    let mut no_url_repo = repo.clone();
    no_url_repo.git_url = None;
    assert!(
        NodeRepoResolver::resolve(&ssh_node, &project, &no_url_repo, &[], &[])
            .unwrap_err()
            .to_string()
            .contains("RepositoryPathUnresolvedOnNode")
    );
}

#[tokio::test]
async fn rfc006_phase2_production_bare_mirror_clone_refresh_and_origin_mismatch_guard() {
    let root = std::env::temp_dir().join(format!(
        "factory-rfc006-p2-prod-mirror-{}-{}",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let _ = fs::remove_dir_all(&root);
    let upstream_root = root.join("upstream");
    let upstream_bare = upstream_root.join("atlas/api.git");
    let seed_clone = root.join("seed-clone");
    let work_root = root.join("work");
    fs::create_dir_all(&upstream_bare).unwrap();
    fs::create_dir_all(&work_root).unwrap();

    run_git(&upstream_bare, &["init", "--bare", "-b", "main"]);
    run_git(
        &root,
        &[
            "clone",
            upstream_bare.to_str().unwrap(),
            seed_clone.to_str().unwrap(),
        ],
    );
    run_git(&seed_clone, &["config", "user.name", "Test"]);
    run_git(&seed_clone, &["config", "user.email", "test@factory.local"]);
    run_git(&seed_clone, &["checkout", "-B", "main"]);
    fs::write(seed_clone.join("version.txt"), "v1\n").unwrap();
    run_git(&seed_clone, &["add", "."]);
    run_git(&seed_clone, &["commit", "-m", "c1"]);
    run_git(&seed_clone, &["push", "-u", "origin", "main"]);
    let c1 = run_git(&seed_clone, &["rev-parse", "HEAD"]);

    // Exercise the EXACT production `NodeRepoResolver` + `WorktreeManager::prepare_workspace_on_node`!
    let transport = MirrorRewriteTransport {
        inner: LocalTransport::local(),
        upstream_root: upstream_root.clone(),
    };
    let node = Node {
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
    };
    let project = Project {
        id: "proj-atlas".into(),
        slug: "atlas".into(),
        name: "Atlas".into(),
        workflow_id: "feature-sdlc-v2".into(),
        memory_root: root.join("mem").to_string_lossy().into_owned(),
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
    };
    let repo = Repository {
        id: "repo-api".into(),
        project_id: "proj-atlas".into(),
        slug: "api".into(),
        git_url: Some("https://mirror.test/atlas/api.git".into()),
        rel_path: None,
        local_path: String::new(),
        default_branch: "main".into(),
        arch_role: "api".into(),
        in_repo_memory_paths: vec![],
        approval_policy: Default::default(),
        delivery_mode: Default::default(),
        pr_plugin_id: None,
    };

    let wt_mgr = WorktreeManager::new(work_root.clone());
    let (ws1, _) = wt_mgr
        .prepare_workspace_on_node(
            &transport,
            &node,
            &project,
            "req-1",
            "req-one",
            std::slice::from_ref(&repo),
            &[],
            &[],
            None,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        run_git(Path::new(&ws1.repos[0].path), &["rev-parse", "HEAD"]),
        c1
    );

    // Advance upstream `main` to c2 -> second `prepare_workspace_on_node` refreshes `origin/main` to c2
    // while leaving `ws1` (`factory/req-one`) untouched at c1!
    fs::write(seed_clone.join("version.txt"), "v2\n").unwrap();
    run_git(&seed_clone, &["add", "."]);
    run_git(&seed_clone, &["commit", "-m", "c2"]);
    run_git(&seed_clone, &["push", "origin", "main"]);
    let c2 = run_git(&seed_clone, &["rev-parse", "HEAD"]);
    assert_ne!(c1, c2);

    let (ws2, _) = wt_mgr
        .prepare_workspace_on_node(
            &transport,
            &node,
            &project,
            "req-2",
            "req-two",
            std::slice::from_ref(&repo),
            &[],
            &[],
            None,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        run_git(Path::new(&ws2.repos[0].path), &["rev-parse", "HEAD"]),
        c2
    );
    assert_eq!(
        run_git(Path::new(&ws1.repos[0].path), &["rev-parse", "HEAD"]),
        c1
    );

    // P1 #7: Changing `git_url` while keeping the same mirror path fails with origin-mismatch error!
    let mut mismatched_repo = repo.clone();
    mismatched_repo.git_url = Some("https://mirror.test/atlas/other-api.git".into());
    let mismatch_err = wt_mgr
        .prepare_workspace_on_node(
            &transport,
            &node,
            &project,
            "req-3",
            "req-three",
            &[mismatched_repo],
            &[],
            &[],
            None,
            &BTreeMap::new(),
        )
        .await
        .unwrap_err();
    assert!(
        mismatch_err.to_string().contains("origin mismatch"),
        "{mismatch_err}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rfc006_phase2_portability_history_inertness_replace_project_skip_existing_stacked_prs_and_remap()
{
    let root = std::env::temp_dir().join(format!(
        "factory-rfc006-p2-portability-{}-{}",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    let src_db = root.join("src-state.db");
    let auth_db = root.join("auth.db");
    let backup_db = root.join("backup-state.db");
    let dest_db = root.join("dest-state.db");

    let auth_store = AuthStore::open(&auth_db).unwrap();
    let tok = auth_store
        .create_token("secret-ci", &[TokenScope::IntakeWrite], 10)
        .unwrap();

    let src = FactoryStore::open(&src_db).unwrap();
    src.upsert_node(&Node {
        id: NodeId::from("devbox-eu-1"),
        label: "EU Devbox".into(),
        transport_kind: TransportKind::Ssh,
        mux_kind: MuxKind::Rex,
        ssh_host: Some("ssh://alice@devbox.internal".into()),
        work_root: "/Users/alice/.aifragments-factory/work".into(),
        projects_root: Some("/Users/alice/code".into()),
        max_concurrent_stages: None,
        provided_harnesses: vec![],
        health: NodeHealth {
            status: NodeStatus::Online,
            message: None,
            git_available: true,
            mux_available: true,
            harness_available: true,
            checked_at_ms: 100,
        },
    })
    .unwrap();
    src.upsert_persona(&ResolvedPersona {
        id: "sec-auditor".into(),
        name: "Sec Auditor".into(),
        role: "Audit".into(),
        system_instructions: "Audit carefully".into(),
        models: vec![ModelSpec {
            provider: "openai".into(),
            id: "gpt-6.3-astra".into(),
            thinking: ThinkingLevel::High,
        }],
        max_transient_errors_before_failover: 2,
        stage_budget_cap_usd: None,
        skills: vec!["owasp".into()],
        extensions: vec!["factory-bridge.ts".into()],
        mcp_allowlist: McpAllowlist {
            servers: vec![McpServerSpec {
                name: "local-sec".into(),
                command: Some("/Users/alice/bin/sec-mcp".into()),
                args: vec!["--config=/Users/alice/sec.json".into()],
                url: None,
                env_passthrough: vec!["SEC_TOKEN".into()],
            }],
        },
    })
    .unwrap();

    src.create_project_with_repositories(
        &Project {
            id: "proj-atlas".into(),
            slug: "atlas".into(),
            name: "Atlas".into(),
            workflow_id: "feature-sdlc-v2".into(),
            memory_root: "/Users/alice/memory/atlas".into(),
            trust_project_pi: true,
            trust_project_workflows: false,
            strict_arch_blocking: false,
            pr_auto_reply: true,
            default_harness_id: None,
            pr_plugin_id: None,
            created_at_ms: 100,
            memory_templates: Vec::new(),
            tracker_link: None,
            workflow_param_defaults: Default::default(),
        },
        &[Repository {
            id: "repo-api".into(),
            project_id: "proj-atlas".into(),
            slug: "api".into(),
            git_url: Some("git@github.com:atlas/api.git".into()),
            rel_path: Some("services/api".into()),
            local_path: "/Users/alice/code/atlas/services/api".into(),
            default_branch: "main".into(),
            arch_role: "api".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        }],
    )
    .unwrap();

    let ws = RequirementWorkspace::new(
        "/Users/alice/work/atlas/req-1",
        vec![RepoWorktree {
            repo_id: "repo-api".into(),
            slug: "api".into(),
            path: "/Users/alice/work/atlas/req-1/repos/api".into(),
            branch: "factory/req-1".into(),
            base_ref: "main".into(),
        }],
    )
    .unwrap();
    src.upsert_requirement(&Requirement {
        ephemeral: false,
        id: "req-1".into(),
        project_id: "proj-atlas".into(),
        slug: "req-1".into(),
        title: "Add billing webhook".into(),
        description: "desc".into(),
        target_repo_ids: vec!["repo-api".into()],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Completed,
        external_ref: None,
        work_kind: Default::default(),
        priority: RequirementPriority::High,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: 100,
        preferred_workflow_params: Default::default(),
    })
    .unwrap();
    src.upsert_run(&Run {
        ephemeral: false,
        id: "run-1".into(),
        requirement_id: "req-1".into(),
        workflow_id: "feature-sdlc-v2".into(),
        workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.into(),
        auto_merge_when_green: false,
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::Completed,
        current_stage: "discover".into(),
        intervention_reason: None,
        workspace: ws.clone(),
        workspace_materialized: true,
        pr_set: vec![PrSetEntry {
            repo_id: "repo-api".into(),
            repo_slug: "api".into(),
            branch: "factory/req-1".into(),
            pr_number: Some(10),
            url: Some("https://github.com/atlas/api/pull/10".into()),
            state: PrState::Merged,
            merge_order: 1,
        }],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: 101,
        updated_at_ms: 102,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
    })
    .unwrap();
    src.upsert_plan(&Plan {
        id: "plan-1".into(),
        run_id: "run-1".into(),
        version: 1,
        implicit: false,
        status: PlanStatus::Active,
        summary: "Stacked plan".into(),
        plan_yaml: "plan_version: 1\nsummary: x\nchanges: []\n".into(),
        delivery_override_json: None,
        created_at_ms: 101,
        approved_at_ms: Some(101),
    })
    .unwrap();
    // Stacked parent + child Changes & PRs where child sorts BEFORE parent alphabetically (`ch-a-child` < `ch-z-parent`)!
    for (cid, slug, dep) in [
        ("ch-z-parent", "z-parent", vec![]),
        ("ch-a-child", "a-child", vec!["ch-z-parent".to_string()]),
    ] {
        src.upsert_change(&Change {
            id: cid.into(),
            run_id: "run-1".into(),
            plan_id: "plan-1".into(),
            slug: slug.into(),
            title: cid.into(),
            target_repos: vec!["repo-api".into()],
            depends_on: dep,
            acceptance_criteria: vec![],
            workspace: ws.clone(),
            branch_strategy: BranchStrategy::Stacked,
            status: ChangeStatus::Merged,
            current_stage: Some("push_pr".into()),
            review_cycle_count: 0,
            created_at_ms: 101,
            updated_at_ms: 102,
            merged_at_ms: Some(103),
        })
        .unwrap();
    }
    src.upsert_change_repo_pr(&ChangeRepoPr {
        id: "pr-z-parent".into(),
        run_id: "run-1".into(),
        plan_id: "plan-1".into(),
        change_id: "ch-z-parent".into(),
        repo_id: "repo-api".into(),
        repo_slug: "api".into(),
        branch: "factory/parent".into(),
        base_branch: "main".into(),
        merge_order: 2,
        pr_number: Some(10),
        pr_url: None,
        expected_head_sha: None,
        remote_head_sha: None,
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: None,
        branch_point_sha: None,
        restack_state: RestackState::Idle,
        merge_commit_sha: None,
        state: ChangePrState::Merged,
        cursor_json: "{}".into(),
        hidden_at_ms: None,
        updated_at_ms: 102,
        pr_title: None,
        checks_summary: None,
        mergeable_state: None,
        last_polled_at_ms: None,
        last_poll_error: None,
        delivery_mode: Default::default(),
    })
    .unwrap();
    src.upsert_change_repo_pr(&ChangeRepoPr {
        id: "pr-a-child".into(),
        run_id: "run-1".into(),
        plan_id: "plan-1".into(),
        change_id: "ch-a-child".into(),
        repo_id: "repo-api".into(),
        repo_slug: "api".into(),
        branch: "factory/child".into(),
        base_branch: "factory/parent".into(),
        merge_order: 1, // Deliberately smaller merge_order so child exports BEFORE parent (P1 #11)!
        pr_number: Some(11),
        pr_url: None,
        expected_head_sha: None,
        remote_head_sha: None,
        pre_push_remote_sha: None,
        pending_push_head_sha: None,
        parent_change_id: Some("ch-z-parent".into()),
        branch_point_sha: None,
        restack_state: RestackState::Idle,
        merge_commit_sha: None,
        state: ChangePrState::Merged,
        cursor_json: "{}".into(),
        hidden_at_ms: None,
        updated_at_ms: 103,
        pr_title: None,
        checks_summary: None,
        mergeable_state: None,
        last_polled_at_ms: None,
        last_poll_error: None,
        delivery_mode: Default::default(),
    })
    .unwrap();
    // Completed attempt with verdict Pass (must be marked `consumed_at_ms` on import so recovery ignores it — P0 #3)!
    src.upsert_stage_attempt(&StageAttempt {
        id: "att-1".into(),
        run_id: "run-1".into(),
        change_id: None,
        stage_id: "discover".into(),
        stage_kind: StageKind::Harness,
        board_column: SemanticBoardColumn::Discover,
        stage_label: Some("Discover".into()),
        attempt_no: 1,
        parent_attempt_id: None,
        transition_reason: None,
        node_id: Some(NodeId::from("devbox-eu-1")),
        harness_id: None,
        persona_id: Some("sec-auditor".into()),
        mux_handle: None,
        last_event_offset: 0,
        status: StageAttemptStatus::Succeeded,
        verdict: Some(StageVerdict::Pass),
        outcome_transition: Some("pass".into()),
        intervention_reason: None,
        started_at_ms: 102,
        ended_at_ms: Some(105),
    })
    .unwrap();
    src.upsert_task_memory_entry(&TaskMemoryEntry {
        id: "tm-1".into(),
        run_id: "run-1".into(),
        change_id: None,
        scope_kind: TaskMemoryScopeKind::Initiative,
        mem_key: "notes".into(),
        revision: 1,
        content: "initial".into(),
        content_sha256: "abc".into(),
        updated_at_ms: 105,
    })
    .unwrap();

    // 1. Online SQLite backup succeeds cleanly & contains ZERO auth token bytes!
    src.export_sqlite_online_backup(&backup_db).unwrap();
    assert!(
        !fs::read(&backup_db)
            .unwrap()
            .windows(tok.plaintext_token.len())
            .any(|w| w == tok.plaintext_token.as_bytes())
    );

    // 2. P1 #14: Unknown entity name fails loudly; `--entities runs --with-deps=false` exports runs!
    assert!(
        src.export_bundle(&ExportBundleOptions {
            entities: vec!["nonexistent".into()],
            ..Default::default()
        })
        .is_err()
    );
    let runs_only = src
        .export_bundle(&ExportBundleOptions {
            projects: vec!["atlas".into()],
            entities: vec!["runs".into()],
            with_deps: false,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(runs_only.data.runs.len(), 1);
    assert!(runs_only.data.requirements.is_empty());

    // 3. Full redacted bundle export redacts `--config=/Users/alice/sec.json` too (P1 #12)!
    let bundle = src
        .export_bundle(&ExportBundleOptions {
            projects: vec!["atlas".into()],
            entities: vec!["projects".into(), "runs".into(), "personas".into()],
            with_deps: true,
            include_runs: true,
            include_telemetry: true,
            redact_paths: true,
            factory_version: "0.2.0".into(),
            now_ms: 500,
        })
        .unwrap();
    let json_s = serde_json::to_string_pretty(&bundle).unwrap();
    assert!(!json_s.contains("/Users/alice"), "leaked path:\n{json_s}");
    assert!(json_s.contains(&format!("--config={REDACTED_LOCAL_PATH_PLACEHOLDER}")));

    // 4. Destination already has a configured `devbox-us-2` node -> `--remap-node devbox-eu-1=devbox-us-2`
    //    MUST preserve `devbox-us-2`'s working config (P1 #13)!
    let dest = FactoryStore::open(&dest_db).unwrap();
    dest.upsert_node(&Node {
        id: NodeId::from("devbox-us-2"),
        label: "Real US Devbox".into(),
        transport_kind: TransportKind::Ssh,
        mux_kind: MuxKind::Rex,
        ssh_host: Some("ssh://prod-us-2".into()),
        work_root: "/srv/us-2/work".into(),
        projects_root: Some("/srv/us-2/projects".into()),
        max_concurrent_stages: None,
        provided_harnesses: vec![],
        health: NodeHealth {
            status: NodeStatus::Online,
            message: Some("Healthy".into()),
            git_available: true,
            mux_available: true,
            harness_available: true,
            checked_at_ms: 999,
        },
    })
    .unwrap();
    let mut remap = BTreeMap::new();
    remap.insert("devbox-eu-1".into(), "devbox-us-2".into());

    // Dry-run validates everything and rolls back cleanly (zero rows written!).
    let dry = dest
        .import_bundle(
            &bundle,
            &ImportBundleOptions {
                dry_run: true,
                mode: ImportMode::Merge,
                remap_nodes: remap.clone(),
            },
        )
        .unwrap();
    assert_eq!(dry.projects.added, 1);
    assert_eq!(dry.change_repo_prs.added, 2);
    assert!(dest.list_projects().unwrap().is_empty());

    // Real merge import succeeds (including child-before-parent stacked PRs — P1 #11)!
    dest.import_bundle(
        &bundle,
        &ImportBundleOptions {
            dry_run: false,
            mode: ImportMode::Merge,
            remap_nodes: remap.clone(),
        },
    )
    .unwrap();

    // P1 #13: Destination node `devbox-us-2` kept its exact working SSH config!
    let us2 = dest
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|n| n.id == NodeId::from("devbox-us-2"))
        .unwrap();
    assert_eq!(us2.work_root, "/srv/us-2/work");
    assert_eq!(us2.ssh_host.as_deref(), Some("ssh://prod-us-2"));

    // P0 #3: Imported Completed attempt is marked consumed (`list_unconsumed_completed_dag_attempts` is EMPTY)!
    assert!(
        dest.list_unconsumed_completed_dag_attempts()
            .unwrap()
            .is_empty()
    );

    // P1 #8: Repeated `SkipExisting` is 100% idempotent (zero updates, task-memory revision stays 1)!
    let skip_rep = dest
        .import_bundle(
            &bundle,
            &ImportBundleOptions {
                dry_run: false,
                mode: ImportMode::SkipExisting,
                remap_nodes: remap.clone(),
            },
        )
        .unwrap();
    assert_eq!(skip_rep.projects.updated, 0);
    assert_eq!(skip_rep.task_memory_entries.updated, 0);
    assert_eq!(skip_rep.task_memory_entries.skipped, 1);
    assert_eq!(
        dest.list_task_memory_entries("run-1", None).unwrap()[0].revision,
        1
    );

    // P0 #2: Config-only `ReplaceProject` updates project config while PRESERVING existing Runs!
    let cfg_only_bundle = src
        .export_bundle(&ExportBundleOptions {
            projects: vec!["atlas".into()],
            entities: vec!["projects".into(), "repositories".into()],
            with_deps: true,
            include_runs: false,
            include_telemetry: false,
            redact_paths: true,
            factory_version: "0.2.0".into(),
            now_ms: 600,
        })
        .unwrap();
    dest.import_bundle(
        &cfg_only_bundle,
        &ImportBundleOptions {
            dry_run: false,
            mode: ImportMode::ReplaceProject,
            remap_nodes: BTreeMap::new(),
        },
    )
    .unwrap();
    // Operational Run history MUST STILL EXIST after config-only `ReplaceProject`!
    assert_eq!(dest.list_runs().unwrap().len(), 1);
    assert_eq!(dest.list_stage_attempts(Some("run-1")).unwrap().len(), 1);

    // P0 #3: Importing over a LIVE `Running` local Run MUST fail with `StoreError::TransitionConflict`!
    dest.update_run_status("run-1", RunStatus::Running, None, 700)
        .unwrap();
    assert!(matches!(
        dest.import_bundle(
            &bundle,
            &ImportBundleOptions {
                dry_run: false,
                mode: ImportMode::Merge,
                remap_nodes: remap.clone(),
            },
        ),
        Err(factory_store::StoreError::TransitionConflict(_))
    ));
    // P0 #2 (Pass 2): Partial telemetry-only import referencing the LIVE local `run-1` MUST also fail with TransitionConflict!
    let partial_telemetry_bundle = ExportBundleV1 {
        schema_version: EXPORT_BUNDLE_SCHEMA_VERSION,
        exported_at_ms: 701,
        factory_version: "0.2.0".into(),
        scope: ExportBundleScope {
            projects: vec!["atlas".into()],
            entities: vec!["telemetry".into()],
            redacted_paths: false,
            include_runs: false,
            include_telemetry: true,
        },
        data: ExportBundleData {
            telemetry_events: vec![ExportTelemetryEvent {
                run_id: "run-1".into(),
                attempt_id: "att-1".into(),
                source_offset: 0,
                event_index: 0,
                event_kind: "token_usage".into(),
                event_json: "{}".into(),
                ts_ms: 701,
            }],
            ..Default::default()
        },
        warnings: vec![],
    };
    assert!(matches!(
        dest.import_bundle(
            &partial_telemetry_bundle,
            &ImportBundleOptions {
                dry_run: true,
                mode: ImportMode::Merge,
                remap_nodes: BTreeMap::new(),
            },
        ),
        Err(factory_store::StoreError::TransitionConflict(_))
    ));
    // And `replace-project` MUST also refuse with TransitionConflict while `run-1` is active!
    assert!(matches!(
        dest.import_bundle(
            &cfg_only_bundle,
            &ImportBundleOptions {
                dry_run: false,
                mode: ImportMode::ReplaceProject,
                remap_nodes: BTreeMap::new(),
            },
        ),
        Err(factory_store::StoreError::TransitionConflict(_))
    ));

    // P0 #1 (Pass 3): Artifact-only import referencing a COMPLETED attempt on a STILL-RUNNING Run,
    // AND conflicting artifact ID belonging to a different attempt -> BOTH rejected on dry_run=true & false!
    dest.upsert_artifact(&ArtifactRecord {
        id: "art-live-1".into(),
        attempt_id: "att-1".into(),
        name: "plan.md".into(),
        sha256: "a".repeat(64),
        rel_path: "artifacts/plan.md".into(),
        mime_type: "text/markdown".into(),
        created_at_ms: 105,
    })
    .unwrap();
    let indirect_art_bundle = ExportBundleV1 {
        schema_version: EXPORT_BUNDLE_SCHEMA_VERSION,
        exported_at_ms: 702,
        factory_version: "0.2.0".into(),
        scope: ExportBundleScope {
            projects: vec!["atlas".into()],
            entities: vec!["runs".into()],
            redacted_paths: false,
            include_runs: true,
            include_telemetry: false,
        },
        data: ExportBundleData {
            artifacts: vec![ArtifactRecord {
                id: "art-new-2".into(),
                attempt_id: "att-1".into(),
                name: "extra.md".into(),
                sha256: "b".repeat(64),
                rel_path: "artifacts/extra.md".into(),
                mime_type: "text/markdown".into(),
                created_at_ms: 702,
            }],
            ..Default::default()
        },
        warnings: vec![],
    };
    let stolen_art_bundle = ExportBundleV1 {
        schema_version: EXPORT_BUNDLE_SCHEMA_VERSION,
        exported_at_ms: 703,
        factory_version: "0.2.0".into(),
        scope: ExportBundleScope {
            projects: vec!["atlas".into()],
            entities: vec!["runs".into()],
            redacted_paths: false,
            include_runs: true,
            include_telemetry: false,
        },
        data: ExportBundleData {
            artifacts: vec![ArtifactRecord {
                id: "art-live-1".into(),
                attempt_id: "att-other".into(),
                name: "tampered.md".into(),
                sha256: "c".repeat(64),
                rel_path: "artifacts/tampered.md".into(),
                mime_type: "text/markdown".into(),
                created_at_ms: 703,
            }],
            ..Default::default()
        },
        warnings: vec![],
    };
    for dry_run in [true, false] {
        assert!(matches!(
            dest.import_bundle(
                &indirect_art_bundle,
                &ImportBundleOptions {
                    dry_run,
                    mode: ImportMode::Merge,
                    remap_nodes: BTreeMap::new(),
                },
            ),
            Err(factory_store::StoreError::TransitionConflict(_))
        ));
        assert!(matches!(
            dest.import_bundle(
                &stolen_art_bundle,
                &ImportBundleOptions {
                    dry_run,
                    mode: ImportMode::Merge,
                    remap_nodes: BTreeMap::new(),
                },
            ),
            Err(factory_store::StoreError::TransitionConflict(_))
        ));
    }
    assert_eq!(dest.list_artifacts().unwrap().len(), 1);
    assert_eq!(dest.list_artifacts().unwrap()[0].name, "plan.md");

    // P0 #1 & P1 #2 (Pass 3): `ReplaceProject` rejects foreign repo ID, foreign requirement ID,
    // foreign `node_repo_overrides`, AND foreign Run referencing Beta's requirement on BOTH dry_run=true & false!
    dest.update_run_status("run-1", RunStatus::Completed, None, 705)
        .unwrap();
    dest.create_project_with_repositories(
        &Project {
            id: "proj-beta".into(),
            slug: "beta".into(),
            name: "Beta".into(),
            workflow_id: "feature-sdlc-v2".into(),
            memory_root: "/mem/beta".into(),
            trust_project_pi: false,
            trust_project_workflows: false,
            strict_arch_blocking: false,
            pr_auto_reply: true,
            default_harness_id: None,
            pr_plugin_id: None,
            created_at_ms: 705,
            memory_templates: Vec::new(),
            tracker_link: None,
            workflow_param_defaults: Default::default(),
        },
        &[Repository {
            id: "repo-beta-owned".into(),
            project_id: "proj-beta".into(),
            slug: "beta-api".into(),
            git_url: None,
            rel_path: None,
            local_path: "/tmp/beta".into(),
            default_branch: "main".into(),
            arch_role: "api".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        }],
    )
    .unwrap();
    dest.upsert_requirement(&Requirement {
        ephemeral: false,
        id: "req-beta-owned".into(),
        project_id: "proj-beta".into(),
        slug: "beta-req".into(),
        title: "Beta req".into(),
        description: "desc".into(),
        target_repo_ids: vec!["repo-beta-owned".into()],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Queued,
        external_ref: None,
        work_kind: Default::default(),
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: 706,
        preferred_workflow_params: Default::default(),
    })
    .unwrap();
    dest.upsert_run(&Run {
        ephemeral: false,
        id: "run-beta-owned".into(),
        requirement_id: "req-beta-owned".into(),
        workflow_id: "feature-sdlc-v2".into(),
        workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.into(),
        auto_merge_when_green: false,
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::Completed,
        current_stage: "discover".into(),
        intervention_reason: None,
        workspace: ws.clone(),
        workspace_materialized: false,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: 706,
        updated_at_ms: 706,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
    })
    .unwrap();

    let mut hijack_bundle = cfg_only_bundle.clone();
    hijack_bundle.data.repositories.push(Repository {
        id: "repo-beta-owned".into(),
        project_id: "proj-atlas".into(),
        slug: "hijacked".into(),
        git_url: None,
        rel_path: None,
        local_path: "/tmp/hijack".into(),
        default_branch: "main".into(),
        arch_role: "api".into(),
        in_repo_memory_paths: vec![],
        approval_policy: Default::default(),
        delivery_mode: Default::default(),
        pr_plugin_id: None,
    });
    let mut foreign_req_bundle = cfg_only_bundle.clone();
    foreign_req_bundle.data.requirements.push(Requirement {
        ephemeral: false,
        id: "req-beta-owned".into(),
        project_id: "proj-atlas".into(),
        slug: "hijacked-req".into(),
        title: "Hijack".into(),
        description: "desc".into(),
        target_repo_ids: vec![],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Queued,
        external_ref: None,
        work_kind: Default::default(),
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: 707,
        preferred_workflow_params: Default::default(),
    });
    let mut foreign_run_bundle = cfg_only_bundle.clone();
    foreign_run_bundle.data.runs.push(Run {
        ephemeral: false,
        id: "run-sneaky-beta".into(),
        requirement_id: "req-beta-owned".into(),
        workflow_id: "feature-sdlc-v2".into(),
        workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.into(),
        auto_merge_when_green: false,
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::Completed,
        current_stage: "discover".into(),
        intervention_reason: None,
        workspace: ws.clone(),
        workspace_materialized: false,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: 708,
        updated_at_ms: 708,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
    });
    let mut bad_ov_bundle = cfg_only_bundle.clone();
    bad_ov_bundle
        .data
        .node_repo_overrides
        .push(NodeRepoOverride {
            node_id: NodeId::from("devbox-us-2"),
            repo_id: "repo-beta-owned".into(),
            repo_path: "/evil".into(),
        });
    let mut masked_run_id_bundle = cfg_only_bundle.clone();
    masked_run_id_bundle.data.runs.push(Run {
        ephemeral: false,
        id: "run-beta-owned".into(),
        requirement_id: "req-1".into(), // Atlas requirement ID trying to mask Beta's existing `run-beta-owned`!
        workflow_id: "feature-sdlc-v2".into(),
        workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.into(),
        auto_merge_when_green: false,
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::Completed,
        current_stage: "discover".into(),
        intervention_reason: None,
        workspace: ws.clone(),
        workspace_materialized: false,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: 709,
        updated_at_ms: 709,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
    });
    for dry_run in [true, false] {
        for bad_b in [
            &hijack_bundle,
            &foreign_req_bundle,
            &foreign_run_bundle,
            &masked_run_id_bundle,
            &bad_ov_bundle,
        ] {
            assert!(matches!(
                dest.import_bundle(
                    bad_b,
                    &ImportBundleOptions {
                        dry_run,
                        mode: ImportMode::ReplaceProject,
                        remap_nodes: BTreeMap::new(),
                    },
                ),
                Err(factory_store::StoreError::TransitionConflict(_))
            ));
        }
    }
    assert_eq!(
        dest.list_repositories()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "repo-beta-owned")
            .unwrap()
            .project_id,
        "proj-beta"
    );
    assert_eq!(dest.list_runs().unwrap().len(), 2);

    // P1 (Pass 5): Unknown requirement on colliding Run in `Merge` mode -> rejected with TransitionConflict!
    let mut unknown_req_run_bundle = cfg_only_bundle.clone();
    unknown_req_run_bundle.data.runs.push(Run {
        ephemeral: false,
        id: "run-beta-owned".into(),
        requirement_id: "req-does-not-exist".into(),
        workflow_id: "feature-sdlc-v2".into(),
        workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.into(),
        auto_merge_when_green: false,
        harness_id: DEFAULT_HARNESS_ID.into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::Completed,
        current_stage: "discover".into(),
        intervention_reason: None,
        workspace: ws.clone(),
        workspace_materialized: false,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: 710,
        updated_at_ms: 710,
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
    });
    for dry_run in [true, false] {
        assert!(matches!(
            dest.import_bundle(
                &unknown_req_run_bundle,
                &ImportBundleOptions {
                    dry_run,
                    mode: ImportMode::Merge,
                    remap_nodes: BTreeMap::new(),
                },
            ),
            Err(factory_store::StoreError::TransitionConflict(_))
        ));
    }

    // P1 (Pass 6): Distinct incoming projects resolving to the SAME destination project (one by ID,
    // one by slug) -> rejected cleanly with TransitionConflict before any writes!
    let mut ambiguous_proj_bundle = cfg_only_bundle.clone();
    ambiguous_proj_bundle.data.projects[0].slug = "renamed-atlas".into();
    let mut second_proj = cfg_only_bundle.data.projects[0].clone();
    second_proj.id = "proj-atlas-other".into();
    second_proj.slug = "atlas".into();
    ambiguous_proj_bundle.data.projects.push(second_proj);
    for dry_run in [true, false] {
        assert!(matches!(
            dest.import_bundle(
                &ambiguous_proj_bundle,
                &ImportBundleOptions {
                    dry_run,
                    mode: ImportMode::Merge,
                    remap_nodes: BTreeMap::new(),
                },
            ),
            Err(factory_store::StoreError::TransitionConflict(_))
        ));
    }

    // P1 (Pass 7): Requirement split ID/slug conflict (`req-1` with slug of sibling `req-atlas-2`) -> TransitionConflict!
    dest.upsert_requirement(&Requirement {
        ephemeral: false,
        id: "req-atlas-2".into(),
        project_id: "proj-atlas".into(),
        slug: "atlas-second".into(),
        title: "Second Atlas req".into(),
        description: "desc".into(),
        target_repo_ids: vec!["repo-api".into()],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Queued,
        external_ref: None,
        work_kind: Default::default(),
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: 711,
        preferred_workflow_params: Default::default(),
    })
    .unwrap();
    let mut split_req_bundle = cfg_only_bundle.clone();
    split_req_bundle.data.requirements.push(Requirement {
        ephemeral: false,
        id: "req-1".into(),
        project_id: "proj-atlas".into(),
        slug: "atlas-second".into(),
        title: "Split collision".into(),
        description: "desc".into(),
        target_repo_ids: vec![],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Queued,
        external_ref: None,
        work_kind: Default::default(),
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: 712,
        preferred_workflow_params: Default::default(),
    });
    for dry_run in [true, false] {
        assert!(matches!(
            dest.import_bundle(
                &split_req_bundle,
                &ImportBundleOptions {
                    dry_run,
                    mode: ImportMode::Merge,
                    remap_nodes: BTreeMap::new(),
                },
            ),
            Err(factory_store::StoreError::TransitionConflict(_))
        ));
    }

    // P1 (Pass 5): Duplicate incoming project IDs in a bundle -> rejected with CorruptRecord!
    let mut dup_proj_bundle = cfg_only_bundle.clone();
    let dup_p = dup_proj_bundle.data.projects[0].clone();
    dup_proj_bundle.data.projects.push(dup_p);
    assert!(matches!(
        dest.import_bundle(
            &dup_proj_bundle,
            &ImportBundleOptions {
                dry_run: true,
                mode: ImportMode::Merge,
                remap_nodes: BTreeMap::new(),
            },
        ),
        Err(factory_store::StoreError::CorruptRecord(_))
    ));

    // P0 #4 (Pass 2 & 3): Credential-bearing query string AND fragment in MCP URL are rejected!
    assert!(!is_valid_credential_free_http_url(
        "https://mcp.example.org/sse?token=SUPER_SECRET_MCP_999"
    ));
    assert!(!is_valid_credential_free_http_url(
        "https://mcp.example.org/sse#secret_frag"
    ));

    // P1 #5 (Pass 2): Origin comparison lowercases scheme+host while preserving repository path case!
    assert_eq!(
        factory_engine::normalize_git_remote_for_compare("HTTPS://GitHub.COM/Org/Repo.git"),
        "https://github.com/Org/Repo"
    );
    assert_ne!(
        factory_engine::normalize_git_remote_for_compare("https://github.com/Org/Repo.git"),
        factory_engine::normalize_git_remote_for_compare("https://github.com/org/repo.git")
    );

    // P1 #10 (Pass 2): Documented `--entities projects,repositories,personas,mcp,requirements` succeeds!
    let mcp_sel = src
        .export_bundle(&ExportBundleOptions {
            projects: vec!["atlas".into()],
            entities: vec![
                "projects".into(),
                "repositories".into(),
                "personas".into(),
                "mcp".into(),
                "requirements".into(),
            ],
            with_deps: true,
            include_runs: false,
            include_telemetry: false,
            redact_paths: true,
            factory_version: "0.2.0".into(),
            now_ms: 710,
        })
        .unwrap();
    assert_eq!(mcp_sel.data.personas.len(), 1);

    // P1 #8 & #9 (Pass 2): Nested workspace `repo_id` remapping on slug match AND non-redacted
    // `--remap-node` preserving destination `node_project_roots`!
    let slug_dest_db = root.join("slug-dest.db");
    let slug_dest = FactoryStore::open(&slug_dest_db).unwrap();
    slug_dest
        .upsert_node(&Node {
            id: NodeId::from("devbox-us-2"),
            label: "US2".into(),
            transport_kind: TransportKind::Ssh,
            mux_kind: MuxKind::Rex,
            ssh_host: Some("ssh://us2".into()),
            work_root: "/srv/us2/work".into(),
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
    slug_dest
        .create_project_with_repositories(
            &Project {
                id: "proj-atlas-local".into(),
                slug: "atlas".into(),
                name: "Atlas Local".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: "/srv/us2/mem".into(),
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
            &[Repository {
                id: "repo-api-local".into(),
                project_id: "proj-atlas-local".into(),
                slug: "api".into(),
                git_url: Some("git@github.com:atlas/api.git".into()),
                rel_path: Some("services/api".into()),
                local_path: "/srv/us2/atlas/api".into(),
                default_branch: "main".into(),
                arch_role: "api".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            }],
        )
        .unwrap();
    slug_dest
        .upsert_node_project_root(&NodeProjectRoot {
            node_id: NodeId::from("devbox-us-2"),
            project_id: "proj-atlas-local".into(),
            root_path: "/srv/us2/keep-this-root".into(),
        })
        .unwrap();
    slug_dest
        .upsert_node_repo_override(&NodeRepoOverride {
            node_id: NodeId::from("devbox-us-2"),
            repo_id: "repo-api-local".into(),
            repo_path: "/srv/us2/keep-this-override".into(),
        })
        .unwrap();

    // Non-redacted export carrying conflicting `node_project_roots` & `node_repo_overrides` on `devbox-eu-1`!
    src.upsert_node_project_root(&NodeProjectRoot {
        node_id: NodeId::from("devbox-eu-1"),
        project_id: "proj-atlas".into(),
        root_path: "/Users/alice/source-root".into(),
    })
    .unwrap();
    src.upsert_node_repo_override(&NodeRepoOverride {
        node_id: NodeId::from("devbox-eu-1"),
        repo_id: "repo-api".into(),
        repo_path: "/Users/alice/source-override".into(),
    })
    .unwrap();
    let non_redacted = src
        .export_bundle(&ExportBundleOptions {
            projects: vec!["atlas".into()],
            entities: vec![
                "projects".into(),
                "nodes".into(),
                "runs".into(),
                "personas".into(),
            ],
            with_deps: true,
            include_runs: true,
            include_telemetry: false,
            redact_paths: false,
            factory_version: "0.2.0".into(),
            now_ms: 720,
        })
        .unwrap();
    slug_dest
        .import_bundle(
            &non_redacted,
            &ImportBundleOptions {
                dry_run: false,
                mode: ImportMode::Merge,
                remap_nodes: remap,
            },
        )
        .unwrap();
    // Remapped nested `Run.workspace`, `Run.pr_set`, and `Change.workspace` MUST reference `repo-api-local`!
    let imported_run = slug_dest.list_runs().unwrap().pop().unwrap();
    assert_eq!(imported_run.workspace.repos[0].repo_id, "repo-api-local");
    assert_eq!(imported_run.pr_set[0].repo_id, "repo-api-local");
    let imported_changes = slug_dest
        .list_changes(Some(&imported_run.id), None)
        .unwrap();
    assert!(
        imported_changes
            .iter()
            .all(|c| c.workspace.repos[0].repo_id == "repo-api-local")
    );
    // Destination `node_project_roots` & `node_repo_overrides` for `devbox-us-2` MUST remain intact!
    let us2_root = slug_dest
        .list_node_project_roots()
        .unwrap()
        .into_iter()
        .find(|m| m.node_id == NodeId::from("devbox-us-2"))
        .unwrap();
    assert_eq!(us2_root.root_path, "/srv/us2/keep-this-root");
    let us2_ov = slug_dest
        .list_node_repo_overrides()
        .unwrap()
        .into_iter()
        .find(|m| m.node_id == NodeId::from("devbox-us-2"))
        .unwrap();
    assert_eq!(us2_ov.repo_path, "/srv/us2/keep-this-override");

    // P1 #11 (Pass 2): Missing stacked parent PR fails loudly with CorruptRecord!
    let mut broken_stack = bundle.clone();
    broken_stack
        .data
        .change_repo_prs
        .retain(|p| p.id == "pr-a-child");
    let fresh_stack_db = FactoryStore::open_in_memory().unwrap();
    assert!(matches!(
        fresh_stack_db.import_bundle(
            &broken_stack,
            &ImportBundleOptions {
                dry_run: false,
                mode: ImportMode::Merge,
                remap_nodes: BTreeMap::new(),
            },
        ),
        Err(factory_store::StoreError::CorruptRecord(_))
    ));

    let _ = fs::remove_dir_all(&root);
}
