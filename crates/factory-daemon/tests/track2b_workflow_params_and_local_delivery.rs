use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_engine::{
    LocalMergeBlockKind, LocalRepoDeliveryOutcome, deliver_single_local_repo,
    parse_and_validate_workflow_v2,
};
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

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

fn run_git_cmd(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} in {} failed: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn init_local_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    run_git_cmd(dir, &["init", "-b", "main"]);
    run_git_cmd(dir, &["config", "user.email", "test@example.com"]);
    run_git_cmd(dir, &["config", "user.name", "Test"]);
    std::fs::write(dir.join("README.md"), "# local repo\n").unwrap();
    run_git_cmd(dir, &["add", "."]);
    run_git_cmd(dir, &["commit", "-m", "initial"]);
}

async fn send_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let payload = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(serde_json::to_vec(&b).unwrap())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(payload).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| serde_json::json!({}));
    (status, val)
}

#[tokio::test]
async fn track2b_workflow_parameters_pinning_and_local_repo_delivery_dirty_tree_guard() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-track2b-test-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let local_repo_dir = tmp.join("local-only-app");
    let remote_repo_dir = tmp.join("has-remote-app");
    init_local_git_repo(&local_repo_dir);
    init_local_git_repo(&remote_repo_dir);
    run_git_cmd(
        &remote_repo_dir,
        &[
            "remote",
            "add",
            "origin",
            "https://example.com/org/repo.git",
        ],
    );

    let cfg_dir = tmp.join("cfg");
    config_dir::init_config_dir(&cfg_dir, &config_dir::ConfigInitOptions { empty: false }).unwrap();
    let work_root = cfg_dir.join("work");
    std::fs::create_dir_all(&work_root).unwrap();

    let store = FactoryStore::open(cfg_dir.join("state.db")).unwrap();
    let transport = Arc::new(LocalTransport::new(NodeId::local()));
    let app_state = AppState::new_with_pr_plugin(
        store,
        transport.clone(),
        Arc::new(DummyMux),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None, // No PR plugin configured!
    );
    app_state.configure_local_config_dir(cfg_dir).unwrap();
    app_state.ensure_live_defaults().unwrap();
    let app = build_app(app_state.clone());

    let now_ms = chrono::Utc::now().timestamp_millis();
    let project = Project {
        id: "proj-2b".into(),
        name: "Track 2B Local & Params".into(),
        slug: "track2b".into(),
        workflow_id: "feature-sdlc-v2".into(),
        memory_root: tmp.join("mem").to_string_lossy().into_owned(),
        trust_project_pi: false,
        trust_project_workflows: false,
        strict_arch_blocking: false,
        default_harness_id: None,
        workflow_param_defaults: Default::default(),
        created_at_ms: now_ms,
    };
    let repo_local = Repository {
        id: "repo-local".into(),
        project_id: project.id.clone(),
        slug: "local-app".into(),
        git_url: None,
        rel_path: None,
        local_path: local_repo_dir.to_string_lossy().into_owned(),
        default_branch: "main".into(),
        arch_role: "app".into(),
        in_repo_memory_paths: vec![],
        approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
        delivery_mode: RepositoryDeliveryMode::Auto,
    };
    let repo_remote_no_plugin = Repository {
        id: "repo-remote".into(),
        project_id: project.id.clone(),
        slug: "remote-app".into(),
        git_url: Some("https://example.com/org/repo.git".into()),
        rel_path: None,
        local_path: remote_repo_dir.to_string_lossy().into_owned(),
        default_branch: "main".into(),
        arch_role: "service".into(),
        in_repo_memory_paths: vec![],
        approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
        delivery_mode: RepositoryDeliveryMode::Auto,
    };
    {
        let s = app_state.store.lock().unwrap();
        s.upsert_project(&project).unwrap();
        s.upsert_repository(&repo_local).unwrap();
        s.upsert_repository(&repo_remote_no_plugin).unwrap();
    }

    // 1. Effective Delivery API resolves local-only repo -> `local_merge`, remote-without-plugin -> `local_branch`!
    let (st, body) = send_json(
        &app,
        "GET",
        "/api/projects/proj-2b/effective-delivery",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let eff: ResolveEffectiveDeliveryResponse = serde_json::from_value(body).unwrap();
    assert!(!eff.pr_plugin_active);
    let eff_local = eff
        .repositories
        .iter()
        .find(|r| r.repo_id == "repo-local")
        .unwrap();
    assert!(!eff_local.has_git_remote);
    assert_eq!(eff_local.resolved_mode, DeliveryMode::LocalMerge);
    let eff_remote = eff
        .repositories
        .iter()
        .find(|r| r.repo_id == "repo-remote")
        .unwrap();
    assert!(eff_remote.has_git_remote);
    assert_eq!(eff_remote.resolved_mode, DeliveryMode::LocalBranch);

    // Explicit repository `delivery_mode` setting persists through PUT /api/projects/{pid}/repositories/{rid}!
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/projects/proj-2b/repositories/repo-local",
        Some(serde_json::json!({ "delivery_mode": "local_branch" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, body) = send_json(
        &app,
        "GET",
        "/api/projects/proj-2b/effective-delivery",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let eff2: ResolveEffectiveDeliveryResponse = serde_json::from_value(body).unwrap();
    assert_eq!(
        eff2.repositories
            .iter()
            .find(|r| r.repo_id == "repo-local")
            .unwrap()
            .resolved_mode,
        DeliveryMode::LocalBranch
    );

    // 2. Project-level `workflow_param_defaults` + Preset + Run-start overrides compile & pin immutably on Run!
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/projects/proj-2b",
        Some(serde_json::json!({
            "workflow_param_defaults": {
                "merge_mode": "rebase"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, body) = send_json(
        &app,
        "POST",
        "/api/requirements/start",
        Some(serde_json::json!({
            "project_id": "proj-2b",
            "title": "Build local todo feature",
            "description": "Tests 3-layer workflow parameters & preset compilation.",
            "target_repo_ids": ["repo-local"],
            "workflow_id": "feature-sdlc-v2",
            "workflow_preset": "autopush-stacked",
            "workflow_params": {
                "skip_plan_signoff": true
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "start failed: {body}");
    let started: StartRequirementResponse = serde_json::from_value(body).unwrap();

    let run = app_state
        .store
        .lock()
        .unwrap()
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == started.run_id)
        .unwrap();
    assert_eq!(
        run.workflow_params.get("merge_mode"),
        Some(&WorkflowParamValue::String("rebase".into()))
    );
    assert_eq!(
        run.workflow_params.get("branch_strategy"),
        Some(&WorkflowParamValue::String("stacked".into()))
    );
    assert_eq!(
        run.workflow_params.get("auto_push_pr"),
        Some(&WorkflowParamValue::Bool(true))
    );
    assert_eq!(
        run.workflow_params.get("skip_plan_signoff"),
        Some(&WorkflowParamValue::Bool(true))
    );
    let compiled_wf = parse_and_validate_workflow_v2(&run.workflow_yaml).unwrap();
    assert_eq!(compiled_wf.delivery.merge_mode, MergeMode::Rebase);
    assert_eq!(
        compiled_wf.delivery.branch_strategy,
        BranchStrategy::Stacked
    );
    assert!(!compiled_wf.stages.iter().any(|s| s.id == "plan_signoff"));
    let loop_stage = compiled_wf
        .stages
        .iter()
        .find(|s| s.kind == StageKind::ChangeLoop)
        .unwrap();
    assert!(!loop_stage.stages.iter().any(|s| s.id == "pr_signoff"));

    // Mutating project defaults later MUST NOT alter the already-pinned Run!
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/projects/proj-2b",
        Some(serde_json::json!({
            "workflow_param_defaults": {
                "merge_mode": "squash"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let run_again = app_state
        .store
        .lock()
        .unwrap()
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == started.run_id)
        .unwrap();
    assert_eq!(
        run_again.workflow_params.get("merge_mode"),
        Some(&WorkflowParamValue::String("rebase".into()))
    );

    // 3. Direct Local Git Delivery tests: clean `local_merge`, dirty working tree fail-closed
    //    Human gate, and clean `merge_integration_branch` without touching dirty `main`!
    let wt_dir = tmp.join("wt-ch1");
    run_git_cmd(
        &local_repo_dir,
        &[
            "worktree",
            "add",
            "-b",
            "feat/local-ch1",
            wt_dir.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(wt_dir.join("feature.txt"), "hello local factory\n").unwrap();
    run_git_cmd(&wt_dir, &["add", "."]);
    run_git_cmd(&wt_dir, &["commit", "-m", "feat: add feature.txt"]);

    let wt = RepoWorktree {
        repo_id: repo_local.id.clone(),
        slug: repo_local.slug.clone(),
        path: wt_dir.to_string_lossy().into_owned(),
        branch: "feat/local-ch1".into(),
        base_ref: "main".into(),
    };
    let ws = RequirementWorkspace::new(wt.path.clone(), vec![wt.clone()]).unwrap();
    let ch = Change {
        id: "ch-local-1".into(),
        run_id: run.id.clone(),
        plan_id: "plan-local-1".into(),
        slug: "add-feature-txt".into(),
        title: "Add feature.txt".into(),
        target_repos: vec![repo_local.id.clone()],
        depends_on: vec![],
        acceptance_criteria: vec![],
        workspace: ws,
        branch_strategy: BranchStrategy::RebaseOnMain,
        status: ChangeStatus::Running,
        current_stage: Some("push_pr".into()),
        review_cycle_count: 0,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        merged_at_ms: None,
    };

    // 3a. Dirty source working tree on `main` MUST fail closed and leave uncommitted edits 100% intact!
    std::fs::write(
        local_repo_dir.join("README.md"),
        "# UNCOMMITTED IDE WORK — DO NOT CLOBBER\n",
    )
    .unwrap();
    let dirty_outcome = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &wt,
        DeliveryMode::LocalMerge,
        MergeMode::Squash,
        None,
        0,
        now_ms,
    )
    .await
    .unwrap();
    let integration_branch = match dirty_outcome {
        LocalRepoDeliveryOutcome::NeedsHumanGate {
            kind,
            integration_branch,
            ..
        } => {
            assert_eq!(kind, LocalMergeBlockKind::DirtyWorkingTree);
            integration_branch
        }
        other => panic!("expected dirty-tree NeedsHumanGate, got {other:?}"),
    };
    assert_eq!(
        std::fs::read_to_string(local_repo_dir.join("README.md")).unwrap(),
        "# UNCOMMITTED IDE WORK — DO NOT CLOBBER\n"
    );

    // 3b. Option 3 (`merge_integration_branch`): merges cleanly into `factory/<slug>` via temp worktree
    //     while dirty `main` stays 100% untouched!
    let int_outcome = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &wt,
        DeliveryMode::LocalMerge,
        MergeMode::Squash,
        Some(&integration_branch),
        0,
        now_ms + 1,
    )
    .await
    .unwrap();
    match int_outcome {
        LocalRepoDeliveryOutcome::Delivered { pr_record } => {
            assert_eq!(pr_record.delivery_mode, DeliveryMode::LocalMerge);
            assert_eq!(pr_record.base_branch, integration_branch);
            assert_eq!(pr_record.state, ChangePrState::Merged);
            assert!(pr_record.merge_commit_sha.is_some());
        }
        other => panic!("expected Delivered into integration branch, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(local_repo_dir.join("README.md")).unwrap(),
        "# UNCOMMITTED IDE WORK — DO NOT CLOBBER\n"
    );

    // 3c. Clean working tree: `local_merge` squashes cleanly onto `main`!
    run_git_cmd(&local_repo_dir, &["checkout", "--", "README.md"]);
    let clean_outcome = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &wt,
        DeliveryMode::LocalMerge,
        MergeMode::Squash,
        None,
        0,
        now_ms + 2,
    )
    .await
    .unwrap();
    match clean_outcome {
        LocalRepoDeliveryOutcome::Delivered { pr_record } => {
            assert_eq!(pr_record.delivery_mode, DeliveryMode::LocalMerge);
            assert_eq!(pr_record.base_branch, "main");
            assert_eq!(pr_record.state, ChangePrState::Merged);
        }
        other => panic!("expected clean Delivered onto main, got {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(local_repo_dir.join("feature.txt")).unwrap(),
        "hello local factory\n"
    );

    // 3d. `DeliveryMode::LocalBranch`: records verified local branch without mutating `main`!
    let br_outcome = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &wt,
        DeliveryMode::LocalBranch,
        MergeMode::Squash,
        None,
        0,
        now_ms + 3,
    )
    .await
    .unwrap();
    match br_outcome {
        LocalRepoDeliveryOutcome::Delivered { pr_record } => {
            assert_eq!(pr_record.delivery_mode, DeliveryMode::LocalBranch);
            assert_eq!(pr_record.state, ChangePrState::Merged);
            assert!(pr_record.pr_number.is_none());
        }
        other => panic!("expected LocalBranch Delivered, got {other:?}"),
    }
}
