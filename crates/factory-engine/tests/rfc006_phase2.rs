use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use factory_domain::*;
use factory_engine::{NodeRepoResolver, WorktreeManager};
use factory_store::FactoryStore;
use factory_store::auth::{AuthStore, TokenScope};
use factory_store::portability::{ExportBundleOptions, ImportBundleOptions};
use factory_transport::LocalTransport;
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

#[test]
fn rfc006_phase2_validates_credential_free_git_urls_rel_paths_and_5tier_node_resolver() {
    // 1. Credential-free git_url enforcement (RFC-006 §3.4)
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
        "https://alice:secret@github.com/org/repo.git",
        "http://ghp_token@github.com/org/repo.git",
        "ssh://git:password@github.com/org/repo.git",
        "git:password@github.com:org/repo.git",
        "-uext::sh",
        "file:///tmp/repo.git",
        "/local/path/repo",
        "",
    ] {
        assert!(
            validate_credential_free_git_url(bad_url).is_err(),
            "expected rejected url: {bad_url}"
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
        assert!(
            validate_portable_rel_path(bad_rel).is_err(),
            "expected rejected rel_path: {bad_rel}"
        );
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
        created_at_ms: 1,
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
    };
    let mut ssh_node = Node {
        id: NodeId::from("devbox-linux"),
        label: "Linux SSH".into(),
        transport_kind: TransportKind::Ssh,
        mux_kind: MuxKind::Rex,
        ssh_host: Some("ssh://devbox".into()),
        work_root: "/home/dev/work".into(),
        projects_root: Some("/home/dev/projects".into()),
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

    // Tier 1 beats all
    let r1 = NodeRepoResolver::resolve(&ssh_node, &project, &repo, &pr, &ov).unwrap();
    assert_eq!(r1.git_dir, "/srv/custom-api");
    assert!(!r1.is_managed_mirror);

    // Tier 2 beats Tier 3/4/5
    let r2 = NodeRepoResolver::resolve(&ssh_node, &project, &repo, &pr, &[]).unwrap();
    assert_eq!(r2.git_dir, "/srv/atlas/services/api");
    assert!(!r2.is_managed_mirror);

    // Tier 3 beats Tier 4/5
    let r3 = NodeRepoResolver::resolve(&ssh_node, &project, &repo, &[], &[]).unwrap();
    assert_eq!(r3.git_dir, "/home/dev/projects/atlas/services/api");
    assert!(!r3.is_managed_mirror);

    // Tier 4: Managed bare mirror when `projects_root` is None
    ssh_node.projects_root = None;
    let r4 = NodeRepoResolver::resolve(&ssh_node, &project, &repo, &[], &[]).unwrap();
    assert_eq!(r4.git_dir, "/home/dev/work/mirrors/atlas/api.git");
    assert_eq!(r4.base_ref, "refs/remotes/origin/main");
    assert!(r4.is_managed_mirror);

    // Tier 5: Remote SSH node WITHOUT `git_url` MUST fail loudly (never trying `/Users/alice/...`!)
    let mut no_url_repo = repo.clone();
    no_url_repo.git_url = None;
    let err = NodeRepoResolver::resolve(&ssh_node, &project, &no_url_repo, &[], &[]).unwrap_err();
    assert!(
        err.to_string().contains("RepositoryPathUnresolvedOnNode"),
        "{err}"
    );

    // Local node falls back cleanly to `local_path` at Tier 5
    let local_node = Node {
        id: NodeId::local(),
        label: "Local".into(),
        transport_kind: TransportKind::Local,
        mux_kind: MuxKind::Rex,
        ssh_host: None,
        work_root: "/tmp/work".into(),
        projects_root: None,
        health: ssh_node.health.clone(),
    };
    let r5 = NodeRepoResolver::resolve(&local_node, &project, &no_url_repo, &[], &[]).unwrap();
    assert_eq!(r5.git_dir, "/Users/alice/src/atlas/services/api");
    assert!(!r5.is_managed_mirror);
}

#[tokio::test]
async fn rfc006_phase2_bare_mirror_refreshes_upstream_main_without_clobbering_factory_branches() {
    let root = std::env::temp_dir().join(format!(
        "factory-rfc006-p2-mirror-{}-{}",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    let _ = fs::remove_dir_all(&root);
    let upstream_bare = root.join("upstream/api.git");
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

    // Use a real local HTTP/SSH-style mirror? Since `validate_credential_free_git_url` rejects local paths
    // for production URLs, exercise `NodeRepoResolver` with a real bare mirror initialized from `upstream_bare`
    // using git's standard `origin` remote + `ensure_mirror_ready` fetch policy!
    let mirror_dir = work_root.join("mirrors/atlas/api.git");
    fs::create_dir_all(mirror_dir.parent().unwrap()).unwrap();
    run_git(
        &root,
        &[
            "clone",
            "--bare",
            "--no-tags",
            upstream_bare.to_str().unwrap(),
            mirror_dir.to_str().unwrap(),
        ],
    );
    run_git(
        &mirror_dir,
        &[
            "config",
            "remote.origin.fetch",
            factory_engine::MIRROR_FETCH_REFSPEC,
        ],
    );
    run_git(
        &mirror_dir,
        &[
            "fetch",
            "--prune",
            "origin",
            factory_engine::MIRROR_FETCH_REFSPEC,
        ],
    );

    let transport = LocalTransport::local();
    let wt_mgr = WorktreeManager::new(work_root.clone());
    let mirror_repo = Repository {
        id: "repo-api".into(),
        project_id: "proj-atlas".into(),
        slug: "api".into(),
        git_url: Some("https://github.com/atlas/api.git".into()),
        rel_path: None,
        local_path: mirror_dir.to_string_lossy().into_owned(),
        default_branch: "refs/remotes/origin/main".into(),
        arch_role: "api".into(),
        in_repo_memory_paths: vec![],
    };

    // 1. First worktree branches off `refs/remotes/origin/main` at c1!
    let ws1 = wt_mgr
        .prepare_workspace(
            &transport,
            "atlas",
            "req-1",
            "req-one",
            std::slice::from_ref(&mirror_repo),
            None,
        )
        .await
        .unwrap();
    let wt1_head = run_git(Path::new(&ws1.repos[0].path), &["rev-parse", "HEAD"]);
    assert_eq!(wt1_head, c1);

    // 2. Upstream `main` advances to c2!
    fs::write(seed_clone.join("version.txt"), "v2\n").unwrap();
    run_git(&seed_clone, &["add", "."]);
    run_git(&seed_clone, &["commit", "-m", "c2"]);
    run_git(&seed_clone, &["push", "origin", "main"]);
    let c2 = run_git(&seed_clone, &["rev-parse", "HEAD"]);
    assert_ne!(c1, c2);

    // Refresh mirror with the exact RFC-006 §3.3 explicit refspec!
    run_git(
        &mirror_dir,
        &[
            "fetch",
            "--prune",
            "origin",
            factory_engine::MIRROR_FETCH_REFSPEC,
        ],
    );

    // 3. Second worktree branches cleanly off refreshed `refs/remotes/origin/main` at c2,
    //    while first worktree's `factory/req-one` remains untouched at c1!
    let ws2 = wt_mgr
        .prepare_workspace(
            &transport,
            "atlas",
            "req-2",
            "req-two",
            &[mirror_repo],
            None,
        )
        .await
        .unwrap();
    let wt2_head = run_git(Path::new(&ws2.repos[0].path), &["rev-parse", "HEAD"]);
    assert_eq!(wt2_head, c2);
    assert_eq!(
        run_git(Path::new(&ws1.repos[0].path), &["rev-parse", "HEAD"]),
        c1
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rfc006_phase2_sqlite_online_backup_and_redacted_partial_bundle_export_import() {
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

    // Seed an auth token in separate `auth.db` to confirm online backup + bundle NEVER include auth material!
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
        skills: vec!["/Users/alice/private-skills/audit".into(), "owasp".into()],
        extensions: vec!["factory-bridge.ts".into()],
        mcp_allowlist: McpAllowlist {
            servers: vec![McpServerSpec {
                name: "local-sec".into(),
                command: Some("/Users/alice/bin/sec-mcp".into()),
                args: vec!["--config".into(), "/Users/alice/sec.json".into()],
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
            trust_project_pi: false,
            trust_project_workflows: false,
            strict_arch_blocking: false,
            created_at_ms: 100,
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
        }],
    )
    .unwrap();
    src.upsert_node_project_root(&NodeProjectRoot {
        node_id: NodeId::from("devbox-eu-1"),
        project_id: "proj-atlas".into(),
        root_path: "/srv/secret-atlas".into(),
    })
    .unwrap();

    // Seed an ACTIVE Running Run + StageAttempt + Pending Gate on `devbox-eu-1`!
    let active_ws = RequirementWorkspace::new(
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
        id: "req-1".into(),
        project_id: "proj-atlas".into(),
        slug: "req-1".into(),
        title: "Add billing webhook".into(),
        description: "desc".into(),
        target_repo_ids: vec!["repo-api".into()],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Active,
        external_ref: None,
        priority: RequirementPriority::High,
        labels: vec![],
        preferred_workflow_id: None,
        external_metadata_json: None,
        created_at_ms: 100,
    })
    .unwrap();
    src.upsert_run(&Run {
        id: "run-1".into(),
        requirement_id: "req-1".into(),
        workflow_id: "feature-sdlc-v2".into(),
        workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.into(),
        status: RunStatus::Running,
        current_stage: "discover".into(),
        workspace: active_ws,
        workspace_materialized: true,
        pr_set: vec![],
        created_at_ms: 101,
        updated_at_ms: 102,
    })
    .unwrap();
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
        persona_id: Some("sec-auditor".into()),
        mux_handle: Some(MuxHandle {
            node_id: NodeId::from("devbox-eu-1"),
            mux_kind: MuxKind::Rex,
            session_id: "sess-live".into(),
            session_label: "sess-live".into(),
            window_id: "win-1".into(),
            block_id: "blk-1".into(),
        }),
        last_event_offset: 0,
        status: StageAttemptStatus::Running,
        verdict: None,
        outcome_transition: None,
        started_at_ms: 102,
        ended_at_ms: None,
    })
    .unwrap();

    // 1. Private online SQLite backup succeeds, has 0600 perms, and contains ZERO auth token bytes!
    src.export_sqlite_online_backup(&backup_db).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&backup_db).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let backup_bytes = fs::read(&backup_db).unwrap();
    assert!(
        !backup_bytes
            .windows(tok.plaintext_token.len())
            .any(|w| w == tok.plaintext_token.as_bytes())
    );
    let reopened = FactoryStore::open(&backup_db).unwrap();
    assert_eq!(reopened.list_projects().unwrap().len(), 1);

    // 2. Partial sanitized bundle export with `--include-runs --redact-paths` redacts ALL local paths!
    let bundle = src
        .export_bundle(&ExportBundleOptions {
            projects: vec!["atlas".into()],
            entities: vec!["projects".into(), "runs".into(), "personas".into()],
            with_deps: true,
            include_runs: true,
            include_telemetry: false,
            redact_paths: true,
            factory_version: "0.2.0".into(),
            now_ms: 500,
        })
        .unwrap();
    let bundle_json = serde_json::to_string_pretty(&bundle).unwrap();
    assert!(
        !bundle_json.contains("/Users/alice"),
        "leaked machine path:\n{bundle_json}"
    );
    assert!(!bundle_json.contains("/srv/secret-atlas"));
    assert!(!bundle_json.contains("devbox.internal"));
    assert!(!bundle_json.contains(&tok.plaintext_token));
    assert!(bundle_json.contains("git@github.com:atlas/api.git"));
    assert!(bundle_json.contains("services/api"));
    assert!(bundle_json.contains(REDACTED_LOCAL_PATH_PLACEHOLDER));

    // 3. Dry-run import into a fresh DB previews counts & warnings WITHOUT mutating destination!
    let dest = FactoryStore::open(&dest_db).unwrap();
    let mut remap = BTreeMap::new();
    remap.insert("devbox-eu-1".to_string(), "devbox-us-2".to_string());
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
    assert!(dry.dry_run);
    assert_eq!(dry.projects.added, 1);
    assert_eq!(dry.runs.added, 1);
    assert!(!dry.warnings.is_empty());
    assert!(dest.list_projects().unwrap().is_empty());

    // 4. Real import with `--remap-node devbox-eu-1=devbox-us-2`:
    //    - Full FK closure succeeds on fresh DB
    //    - Active Run normalized to Cancelled (`workspace_materialized = false`)
    //    - Active StageAttempt normalized to Aborted (`mux_handle = None`, `node_id = devbox-us-2`)
    let applied = dest
        .import_bundle(
            &bundle,
            &ImportBundleOptions {
                dry_run: false,
                mode: ImportMode::Merge,
                remap_nodes: remap,
            },
        )
        .unwrap();
    assert_eq!(applied.projects.added, 1);
    assert_eq!(applied.runs.added, 1);

    let imported_runs = dest.list_runs().unwrap();
    assert_eq!(imported_runs.len(), 1);
    assert_eq!(imported_runs[0].status, RunStatus::Cancelled);
    assert!(!imported_runs[0].workspace_materialized);

    let imported_atts = dest.list_stage_attempts(Some("run-1")).unwrap();
    assert_eq!(imported_atts.len(), 1);
    assert_eq!(imported_atts[0].status, StageAttemptStatus::Aborted);
    assert!(imported_atts[0].mux_handle.is_none());
    assert_eq!(
        imported_atts[0].node_id.as_ref().map(|n| n.as_str()),
        Some("devbox-us-2")
    );
    let node_ids: BTreeSet<String> = dest
        .list_nodes()
        .unwrap()
        .into_iter()
        .map(|n| n.id.0)
        .collect();
    assert!(node_ids.contains("devbox-us-2"));

    let _ = fs::remove_dir_all(&root);
}
