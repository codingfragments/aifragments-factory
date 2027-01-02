use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_engine::{
    LOCAL_MERGE_GATE_STAGE_ID, LocalMergeBlockKind, LocalRepoDeliveryOutcome,
    deliver_single_local_repo, parse_and_validate_workflow_v2,
};
use factory_harness::PiHarnessAdapter;
use factory_mux::{BlockStatus, MultiplexerAdapter, MuxHealth, MuxResult};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct TakeoverOnFinalReadTransport {
    inner: Arc<LocalTransport>,
    source_path_marker: String,
    trigger_on_worktree_list: bool,
    takeover_tripped: Arc<AtomicBool>,
    saw_final_mutating_cmd: Arc<AtomicBool>,
}

#[async_trait]
impl factory_transport::NodeTransport for TakeoverOnFinalReadTransport {
    fn node_id(&self) -> &NodeId {
        self.inner.node_id()
    }
    fn kind(&self) -> TransportKind {
        self.inner.kind()
    }
    async fn health_check(&self) -> factory_transport::TransportResult<NodeHealth> {
        self.inner.health_check().await
    }
    async fn exec(
        &self,
        argv: &[String],
        cwd: Option<&Path>,
        timeout: std::time::Duration,
    ) -> factory_transport::TransportResult<factory_transport::ExecOutput> {
        if argv.iter().any(|a| a == "--ff-only" || a == "update-ref") {
            self.saw_final_mutating_cmd.store(true, Ordering::SeqCst);
        }
        let res = self.inner.exec(argv, cwd, timeout).await;
        if self.trigger_on_worktree_list {
            if argv.iter().any(|a| a == "worktree") && argv.iter().any(|a| a == "list") {
                self.takeover_tripped.store(true, Ordering::SeqCst);
            }
        } else if argv.iter().any(|a| a == &self.source_path_marker)
            && argv.iter().any(|a| a == "rev-parse")
            && argv.iter().any(|a| a == "HEAD")
        {
            // Trip takeover EXCLUSIVELY on the final `git -C <source_path> rev-parse HEAD`
            // right before `merge --ff-only` (after `symbolic-ref` & `status --untracked-files=all`)!
            self.takeover_tripped.store(true, Ordering::SeqCst);
        }
        res
    }
    async fn exec_with_stdin(
        &self,
        argv: &[String],
        cwd: Option<&Path>,
        stdin_bytes: &[u8],
        timeout: std::time::Duration,
    ) -> factory_transport::TransportResult<factory_transport::ExecOutput> {
        self.inner
            .exec_with_stdin(argv, cwd, stdin_bytes, timeout)
            .await
    }
    async fn ensure_dir(&self, path: &Path) -> factory_transport::TransportResult<()> {
        self.inner.ensure_dir(path).await
    }
    async fn ensure_symlink(
        &self,
        target: &Path,
        link: &Path,
    ) -> factory_transport::TransportResult<()> {
        self.inner.ensure_symlink(target, link).await
    }
    async fn push_dir_create_only(
        &self,
        local_src: &Path,
        remote_dst: &Path,
    ) -> factory_transport::TransportResult<bool> {
        self.inner.push_dir_create_only(local_src, remote_dst).await
    }
    async fn push_path(
        &self,
        local_src: &Path,
        remote_dst: &Path,
    ) -> factory_transport::TransportResult<()> {
        self.inner.push_path(local_src, remote_dst).await
    }
    async fn pull_path(
        &self,
        remote_src: &Path,
        local_dst: &Path,
    ) -> factory_transport::TransportResult<()> {
        self.inner.pull_path(remote_src, local_dst).await
    }
    async fn write_file_atomic(
        &self,
        path: &Path,
        bytes: &[u8],
    ) -> factory_transport::TransportResult<()> {
        self.inner.write_file_atomic(path, bytes).await
    }
    async fn append_line(&self, path: &Path, line: &str) -> factory_transport::TransportResult<()> {
        self.inner.append_line(path, line).await
    }
    async fn read_from_offset(
        &self,
        remote: &Path,
        offset: u64,
    ) -> factory_transport::TransportResult<(u64, Vec<u8>)> {
        self.inner.read_from_offset(remote, offset).await
    }
    async fn read_bounded_contained_file(
        &self,
        root: &Path,
        rel: &str,
        max_bytes: usize,
    ) -> factory_transport::TransportResult<Option<(Vec<u8>, bool)>> {
        self.inner
            .read_bounded_contained_file(root, rel, max_bytes)
            .await
    }
    async fn list_dir(&self, path: &Path) -> factory_transport::TransportResult<Vec<String>> {
        self.inner.list_dir(path).await
    }
    async fn path_exists(&self, path: &Path) -> factory_transport::TransportResult<bool> {
        self.inner.path_exists(path).await
    }
    async fn watch_stages(
        &self,
        stages_root: &Path,
    ) -> factory_transport::TransportResult<factory_transport::StageWatchHandle> {
        self.inner.watch_stages(stages_root).await
    }
}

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
        None,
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
        pr_auto_reply: true,
        default_harness_id: None,
        pr_plugin_id: None,
        memory_templates: Vec::new(),
        tracker_link: None,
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
        pr_plugin_id: None,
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
        pr_plugin_id: None,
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
    assert_eq!(
        eff.repositories
            .iter()
            .find(|r| r.repo_id == "repo-local")
            .unwrap()
            .resolved_mode,
        DeliveryMode::LocalMerge
    );
    assert_eq!(
        eff.repositories
            .iter()
            .find(|r| r.repo_id == "repo-remote")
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
            "workflow_param_defaults": { "merge_mode": "rebase" }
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
            "workflow_params": { "skip_plan_signoff": true }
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
    let compiled_wf = parse_and_validate_workflow_v2(&run.workflow_yaml).unwrap();
    assert_eq!(compiled_wf.delivery.merge_mode, MergeMode::Rebase);
    assert!(!compiled_wf.stages.iter().any(|s| s.id == "plan_signoff"));

    // P2 #18: Archiving a completed Run MUST preserve its pinned `workflow_params` in the response!
    {
        let s = app_state.store.lock().unwrap();
        s.update_run_status(&run.id, RunStatus::Completed, None, now_ms + 5)
            .unwrap();
    }
    let (st, body) = send_json(
        &app,
        "POST",
        &format!("/api/runs/{}/archive", run.id),
        Some(serde_json::json!({ "unarchive": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let archived_resp: ArchiveRunResponse = serde_json::from_value(body).unwrap();
    assert_eq!(
        archived_resp.run.workflow_params.get("merge_mode"),
        Some(&WorkflowParamValue::String("rebase".into()))
    );

    // P1 #14 & P1 #15: Queued Requirement persists `preferred_workflow_params`, and explicit
    // queued-start `delivery_override` wins over workflow defaults & syncs `run.workflow_params`!
    let (st, body) = send_json(
        &app,
        "POST",
        "/api/requirements",
        Some(serde_json::json!({
            "project_id": "proj-2b",
            "title": "Queued param test",
            "description": "Persists preferred params",
            "target_repo_ids": ["repo-local"],
            "preferred_workflow_id": "feature-sdlc-v2",
            "preferred_workflow_params": { "merge_mode": "merge", "delivery_mode": "local_branch" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let created_q: CreateRequirementResponse = serde_json::from_value(body).unwrap();
    assert_eq!(
        created_q
            .requirement
            .preferred_workflow_params
            .get("merge_mode"),
        Some(&WorkflowParamValue::String("merge".into()))
    );

    let del_ov = DeliveryConfig {
        merge_mode: MergeMode::Rebase,
        ..Default::default()
    };
    let (st, body) = send_json(
        &app,
        "POST",
        &format!("/api/requirements/{}/start", created_q.requirement.id),
        Some(serde_json::json!({
            "target_repo_ids": ["repo-local"],
            "delivery_override": del_ov
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let started_q: StartRequirementResponse = serde_json::from_value(body).unwrap();
    let run_q = app_state
        .store
        .lock()
        .unwrap()
        .list_runs()
        .unwrap()
        .into_iter()
        .find(|r| r.id == started_q.run_id)
        .unwrap();
    assert_eq!(
        parse_and_validate_workflow_v2(&run_q.workflow_yaml)
            .unwrap()
            .delivery
            .merge_mode,
        MergeMode::Rebase
    );
    assert_eq!(
        run_q.workflow_params.get("merge_mode"),
        Some(&WorkflowParamValue::String("rebase".into()))
    );
    assert_eq!(
        run_q.workflow_params.get("delivery_mode"),
        Some(&WorkflowParamValue::String("auto".into()))
    );

    // 3. Hardened Local Git Delivery tests:
    //    - Dirty Change worktree rejected (P0 #3)
    //    - Hidden untracked file caught despite `status.showUntrackedFiles=no` (P0 #2)
    //    - Isolated integration-branch merge preserves dirty `main`
    //    - Clean squash + crash-idempotent squash replay (P1 #7)
    //    - True linear rebase on diverged `main` (P1 #11)
    let source_path_s = local_repo_dir.to_string_lossy().into_owned();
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

    // 3a. Dirty Change worktree MUST fail closed (P0 #3)!
    std::fs::write(wt_dir.join("uncommitted.txt"), "forgot to commit\n").unwrap();
    let dirty_wt_out = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &source_path_s,
        &wt,
        DeliveryMode::LocalMerge,
        MergeMode::Squash,
        None,
        0,
        now_ms,
        || Ok(()),
    )
    .await
    .unwrap();
    assert!(matches!(
        dirty_wt_out,
        LocalRepoDeliveryOutcome::NeedsHumanGate {
            kind: LocalMergeBlockKind::DirtyChangeWorktree,
            ..
        }
    ));
    std::fs::remove_file(wt_dir.join("uncommitted.txt")).unwrap();

    // 3b. Hidden untracked file with `status.showUntrackedFiles=no` STILL caught & NEVER deleted (P0 #2)!
    run_git_cmd(
        &local_repo_dir,
        &["config", "status.showUntrackedFiles", "no"],
    );
    std::fs::write(local_repo_dir.join("my-personal-notes.txt"), "keep me!\n").unwrap();
    let hidden_untracked_out = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &source_path_s,
        &wt,
        DeliveryMode::LocalMerge,
        MergeMode::Squash,
        None,
        0,
        now_ms,
        || Ok(()),
    )
    .await
    .unwrap();
    let integration_branch = match hidden_untracked_out {
        LocalRepoDeliveryOutcome::NeedsHumanGate {
            kind,
            integration_branch,
            ..
        } => {
            assert_eq!(kind, LocalMergeBlockKind::DirtyWorkingTree);
            integration_branch
        }
        other => panic!("expected DirtyWorkingTree gate, got {other:?}"),
    };
    assert_eq!(
        std::fs::read_to_string(local_repo_dir.join("my-personal-notes.txt")).unwrap(),
        "keep me!\n"
    );

    // 3b2. P0 #2: Refusing to `update-ref` a branch checked out in ANOTHER linked worktree!
    let other_wt_dir = tmp.join("other-linked-wt");
    run_git_cmd(
        &local_repo_dir,
        &[
            "worktree",
            "add",
            "-b",
            "other-checked-out",
            other_wt_dir.to_str().unwrap(),
            "main",
        ],
    );
    let linked_wt_out = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &source_path_s,
        &wt,
        DeliveryMode::LocalMerge,
        MergeMode::Squash,
        Some("other-checked-out"),
        0,
        now_ms,
        || Ok(()),
    )
    .await
    .unwrap();
    assert!(matches!(
        linked_wt_out,
        LocalRepoDeliveryOutcome::NeedsHumanGate {
            kind: LocalMergeBlockKind::DirtyWorkingTree,
            ..
        }
    ));
    run_git_cmd(
        &local_repo_dir,
        &[
            "worktree",
            "remove",
            "--force",
            other_wt_dir.to_str().unwrap(),
        ],
    );

    // 3c. Integration-branch delivery succeeds cleanly while personal untracked file stays intact!
    let int_out = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &source_path_s,
        &wt,
        DeliveryMode::LocalMerge,
        MergeMode::Squash,
        Some(&integration_branch),
        0,
        now_ms + 1,
        || Ok(()),
    )
    .await
    .unwrap();
    assert!(matches!(
        int_out,
        LocalRepoDeliveryOutcome::Delivered { ref pr_record }
            if pr_record.base_branch == integration_branch && pr_record.state == ChangePrState::Merged
    ));
    assert!(local_repo_dir.join("my-personal-notes.txt").exists());

    // 3c2. P0 #4: Takeover triggered DURING the final read-only git check aborts BEFORE the single
    //      mutating git command on BOTH the checked-out (`--ff-only`) AND CAS (`update-ref`) paths!
    std::fs::remove_file(local_repo_dir.join("my-personal-notes.txt")).unwrap();
    let main_before_takeover = run_git_cmd(&local_repo_dir, &["rev-parse", "HEAD"]);
    for (label, target_override, trigger_wl) in [
        ("checked-out", None, false),
        ("cas-branch", Some("factory/cas-takeover-branch"), true),
    ] {
        let tripped = Arc::new(AtomicBool::new(false));
        let mutated = Arc::new(AtomicBool::new(false));
        let spy = TakeoverOnFinalReadTransport {
            inner: transport.clone(),
            source_path_marker: source_path_s.clone(),
            trigger_on_worktree_list: trigger_wl,
            takeover_tripped: tripped.clone(),
            saw_final_mutating_cmd: mutated.clone(),
        };
        let t_check = tripped.clone();
        let err = deliver_single_local_repo(
            &spy,
            &work_root,
            &run.id,
            "build-local-todo",
            &ch,
            &repo_local,
            &source_path_s,
            &wt,
            DeliveryMode::LocalMerge,
            MergeMode::Squash,
            target_override,
            0,
            now_ms + 1,
            move || {
                if t_check.load(Ordering::SeqCst) {
                    Err(factory_engine::EngineError::InvalidState(
                        "takeover tripped during final read-only check".into(),
                    ))
                } else {
                    Ok(())
                }
            },
        )
        .await;
        assert!(
            tripped.load(Ordering::SeqCst),
            "{label}: expected final read-only check to trip takeover"
        );
        assert!(
            err.is_err(),
            "{label}: expected before_integrate to abort final mutation"
        );
        assert!(
            !mutated.load(Ordering::SeqCst),
            "{label}: final mutating git command must NEVER execute after takeover!"
        );
    }
    assert_eq!(
        run_git_cmd(&local_repo_dir, &["rev-parse", "HEAD"]),
        main_before_takeover,
        "mid-check takeover MUST NOT advance main!"
    );

    // 3d. Clean Squash + Crash-Idempotent Squash Replay EVEN AFTER an intervening commit on `main` (P1 #7)!
    let sq1 = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &source_path_s,
        &wt,
        DeliveryMode::LocalMerge,
        MergeMode::Squash,
        None,
        0,
        now_ms + 2,
        || Ok(()),
    )
    .await
    .unwrap();
    let sq1_sha = match sq1 {
        LocalRepoDeliveryOutcome::Delivered { pr_record } => pr_record.merge_commit_sha.unwrap(),
        other => panic!("expected squash Delivered, got {other:?}"),
    };
    std::fs::write(local_repo_dir.join("intervening.txt"), "human commit\n").unwrap();
    run_git_cmd(&local_repo_dir, &["add", "intervening.txt"]);
    run_git_cmd(
        &local_repo_dir,
        &["commit", "-m", "chore: intervening commit"],
    );

    let sq2 = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch,
        &repo_local,
        &source_path_s,
        &wt,
        DeliveryMode::LocalMerge,
        MergeMode::Squash,
        None,
        0,
        now_ms + 3,
        || Ok(()),
    )
    .await
    .unwrap();
    let sq2_sha = match sq2 {
        LocalRepoDeliveryOutcome::Delivered { pr_record } => pr_record.merge_commit_sha.unwrap(),
        other => panic!("expected idempotent squash replay Delivered, got {other:?}"),
    };
    assert_eq!(
        sq1_sha, sq2_sha,
        "squash replay MUST find original squashed commit across intervening commits!"
    );

    // 3d2. P0 #2: `--no-overwrite-ignore` protects personal ignored file when incoming commit adds it!
    std::fs::write(local_repo_dir.join(".gitignore"), "local.env\n").unwrap();
    run_git_cmd(&local_repo_dir, &["add", ".gitignore"]);
    run_git_cmd(
        &local_repo_dir,
        &["commit", "-m", "chore: ignore local.env"],
    );
    let wt_ign_dir = tmp.join("wt-ch-ign");
    run_git_cmd(
        &local_repo_dir,
        &[
            "worktree",
            "add",
            "-b",
            "feat/local-ign",
            wt_ign_dir.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(wt_ign_dir.join("local.env"), "TRACKED_TEMPLATE=1\n").unwrap();
    run_git_cmd(&wt_ign_dir, &["add", "-f", "local.env"]);
    run_git_cmd(
        &wt_ign_dir,
        &["commit", "-m", "feat: force-track local.env"],
    );
    std::fs::write(local_repo_dir.join("local.env"), "MY_SECRET=keep\n").unwrap();
    let wt_ign = RepoWorktree {
        repo_id: repo_local.id.clone(),
        slug: repo_local.slug.clone(),
        path: wt_ign_dir.to_string_lossy().into_owned(),
        branch: "feat/local-ign".into(),
        base_ref: "main".into(),
    };
    let ch_ign = Change {
        id: "ch-local-ign".into(),
        slug: "ign-test".into(),
        title: "Ign Test".into(),
        workspace: RequirementWorkspace::new(wt_ign.path.clone(), vec![wt_ign.clone()]).unwrap(),
        ..ch.clone()
    };
    let ign_out = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch_ign,
        &repo_local,
        &source_path_s,
        &wt_ign,
        DeliveryMode::LocalMerge,
        MergeMode::Rebase,
        None,
        0,
        now_ms + 3,
        || Ok(()),
    )
    .await
    .unwrap();
    assert!(matches!(
        ign_out,
        LocalRepoDeliveryOutcome::NeedsHumanGate {
            kind: LocalMergeBlockKind::DirtyWorkingTree,
            ..
        }
    ));
    assert_eq!(
        std::fs::read_to_string(local_repo_dir.join("local.env")).unwrap(),
        "MY_SECRET=keep\n",
        "--no-overwrite-ignore MUST protect user's ignored file!"
    );
    std::fs::remove_file(local_repo_dir.join("local.env")).unwrap();

    // 3e. True linear `MergeMode::Rebase` on diverged `main` (P1 #11 — single parent, NEVER merge commit)!
    let wt_rb_dir = tmp.join("wt-ch-rebase");
    run_git_cmd(
        &local_repo_dir,
        &[
            "worktree",
            "add",
            "-b",
            "feat/local-rebase",
            wt_rb_dir.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(local_repo_dir.join("main-side.txt"), "main moved\n").unwrap();
    run_git_cmd(&local_repo_dir, &["add", "main-side.txt"]);
    run_git_cmd(&local_repo_dir, &["commit", "-m", "chore: advance main"]);

    std::fs::write(wt_rb_dir.join("rebase-side.txt"), "rebased work\n").unwrap();
    run_git_cmd(&wt_rb_dir, &["add", "rebase-side.txt"]);
    run_git_cmd(&wt_rb_dir, &["commit", "-m", "feat: add rebase-side"]);

    let wt_rb = RepoWorktree {
        repo_id: repo_local.id.clone(),
        slug: repo_local.slug.clone(),
        path: wt_rb_dir.to_string_lossy().into_owned(),
        branch: "feat/local-rebase".into(),
        base_ref: "main".into(),
    };
    let ch_rb = Change {
        id: "ch-local-rb".into(),
        slug: "rebase-test".into(),
        title: "Rebase Test".into(),
        workspace: RequirementWorkspace::new(wt_rb.path.clone(), vec![wt_rb.clone()]).unwrap(),
        ..ch.clone()
    };
    let rb_out = deliver_single_local_repo(
        transport.as_ref(),
        &work_root,
        &run.id,
        "build-local-todo",
        &ch_rb,
        &repo_local,
        &source_path_s,
        &wt_rb,
        DeliveryMode::LocalMerge,
        MergeMode::Rebase,
        None,
        0,
        now_ms + 4,
        || Ok(()),
    )
    .await
    .unwrap();
    assert!(matches!(rb_out, LocalRepoDeliveryOutcome::Delivered { .. }));
    let parents_line = run_git_cmd(
        &local_repo_dir,
        &["rev-list", "--parents", "-n", "1", "HEAD"],
    );
    let tokens: Vec<&str> = parents_line.split_whitespace().collect();
    assert_eq!(
        tokens.len(),
        2,
        "MergeMode::Rebase MUST produce a 1-parent linear commit, got: {parents_line}"
    );

    // 4. Real Engine Orchestration E2E: Default `feature-sdlc-v2` with `pr_signoff` retained (P0 #1),
    //    dirty-tree `local_merge_gate` opening, takeover protection (P0 #4), and `merge_integration_branch` completion!
    let e2e_repo_dir = tmp.join("e2e-local-repo");
    init_local_git_repo(&e2e_repo_dir);
    let e2e_repo = Repository {
        id: "repo-e2e-local".into(),
        project_id: project.id.clone(),
        slug: "e2e-local".into(),
        git_url: None,
        rel_path: None,
        local_path: e2e_repo_dir.to_string_lossy().into_owned(),
        default_branch: "main".into(),
        arch_role: "app".into(),
        in_repo_memory_paths: vec![],
        approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
        delivery_mode: RepositoryDeliveryMode::LocalMerge,
        pr_plugin_id: None,
    };
    let e2e_wt_dir = tmp.join("e2e-wt-1");
    run_git_cmd(
        &e2e_repo_dir,
        &[
            "worktree",
            "add",
            "-b",
            "feat/e2e-ch1",
            e2e_wt_dir.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(e2e_wt_dir.join("app.rs"), "fn main() {}\n").unwrap();
    run_git_cmd(&e2e_wt_dir, &["add", "."]);
    run_git_cmd(&e2e_wt_dir, &["commit", "-m", "feat: add app.rs"]);

    // Dirty `main` on `e2e_repo_dir` so `pr_signoff -> approve` hits `local_merge_gate`!
    std::fs::write(e2e_repo_dir.join("README.md"), "# DIRTY USER EDIT\n").unwrap();

    let e2e_wt = RepoWorktree {
        repo_id: e2e_repo.id.clone(),
        slug: e2e_repo.slug.clone(),
        path: e2e_wt_dir.to_string_lossy().into_owned(),
        branch: "feat/e2e-ch1".into(),
        base_ref: "main".into(),
    };
    let e2e_ws = RequirementWorkspace::new(e2e_wt.path.clone(), vec![e2e_wt.clone()]).unwrap();
    let e2e_req = Requirement {
        ephemeral: false,
        id: "req-e2e-local".into(),
        project_id: project.id.clone(),
        slug: "e2e-local-flow".into(),
        title: "E2E Local Signoff Flow".into(),
        description: "Verify pr_signoff approve routes to local delivery".into(),
        target_repo_ids: vec![e2e_repo.id.clone()],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Active,
        external_ref: None,
        work_kind: RequirementWorkKind::Feature,
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_workflow_params: Default::default(),
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: now_ms,
    };
    let e2e_run = Run {
        ephemeral: false,
        id: "run-e2e-local".into(),
        requirement_id: e2e_req.id.clone(),
        workflow_id: "feature-sdlc-v2".into(),
        workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.to_string(),
        auto_merge_when_green: false,
        workflow_params: Default::default(),
        harness_id: "pi-plain".into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::WaitingForHuman,
        current_stage: "pr_signoff".into(),
        intervention_reason: None,
        workspace: e2e_ws.clone(),
        workspace_materialized: true,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        pinned_delivery_modes: Default::default(),
    };
    let e2e_plan = Plan {
        id: "plan-e2e-local".into(),
        run_id: e2e_run.id.clone(),
        version: 1,
        implicit: false,
        status: PlanStatus::Active,
        summary: "single local change".into(),
        plan_yaml: "plan_version: 2\nsummary: single local change\nchanges:\n  - id: ch-e2e-1\n    slug: add-app-rs\n    title: Add app.rs\n    target_repos: [e2e-local]\n".into(),
        delivery_override_json: None,
        created_at_ms: now_ms,
        approved_at_ms: Some(now_ms),
    };
    let e2e_ch = Change {
        id: "ch-e2e-1".into(),
        run_id: e2e_run.id.clone(),
        plan_id: e2e_plan.id.clone(),
        slug: "add-app-rs".into(),
        title: "Add app.rs".into(),
        target_repos: vec![e2e_repo.id.clone()],
        depends_on: vec![],
        acceptance_criteria: vec![],
        workspace: e2e_ws.clone(),
        branch_strategy: BranchStrategy::RebaseOnMain,
        status: ChangeStatus::WaitingForHuman,
        current_stage: Some("pr_signoff".into()),
        review_cycle_count: 0,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        merged_at_ms: None,
    };
    let e2e_signoff_att = StageAttempt {
        id: "att-e2e-signoff".into(),
        run_id: e2e_run.id.clone(),
        change_id: Some(e2e_ch.id.clone()),
        stage_id: "pr_signoff".into(),
        stage_kind: StageKind::Human,
        board_column: SemanticBoardColumn::PrAndMerge,
        stage_label: Some("Pre-PR Sign-Off".into()),
        attempt_no: 1,
        persona_id: None,
        harness_id: None,
        node_id: Some(NodeId::local()),
        status: StageAttemptStatus::WaitingForHuman,
        mux_handle: None,
        last_event_offset: 0,
        verdict: None,
        outcome_transition: None,
        transition_reason: None,
        intervention_reason: None,
        parent_attempt_id: None,
        started_at_ms: now_ms,
        ended_at_ms: None,
    };
    let e2e_signoff_gate = GateRecord {
        id: "gate-e2e-signoff".into(),
        run_id: e2e_run.id.clone(),
        attempt_id: e2e_signoff_att.id.clone(),
        gate_type: GateType::HumanStageDecision,
        request: GatePayload::HumanStageDecision {
            stage_id: "pr_signoff".into(),
            stage_label: Some("Pre-PR Sign-Off".into()),
            prompt: None,
            artifact_ids: vec![],
            transitions: vec!["approve".into(), "revise".into()],
            allow_plan_edit: false,
            concurrency_review_required: false,
        },
        status: GateStatus::Pending,
        response: None,
        created_at_ms: now_ms,
        resolved_at_ms: None,
    };
    {
        let s = app_state.store.lock().unwrap();
        s.upsert_repository(&e2e_repo).unwrap();
        s.upsert_requirement(&e2e_req).unwrap();
        s.upsert_run(&e2e_run).unwrap();
        s.upsert_plan(&e2e_plan).unwrap();
        s.upsert_change(&e2e_ch).unwrap();
        s.upsert_stage_attempt(&e2e_signoff_att).unwrap();
        s.register_gate_request(&e2e_signoff_gate).unwrap();
    }

    // Approve `pr_signoff` via real HTTP route -> MUST intercept `push_pr` into local delivery and open `local_merge_gate`!
    let (st, body) = send_json(
        &app,
        "POST",
        "/api/gates/gate-e2e-signoff/resolve",
        Some(serde_json::json!({ "response": { "transition": "approve" } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "pr_signoff resolve failed: {body}");

    let local_gate = app_state
        .store
        .lock()
        .unwrap()
        .list_gates(true)
        .unwrap()
        .into_iter()
        .find(|g| {
            g.run_id == e2e_run.id
                && matches!(
                    &g.request,
                    GatePayload::HumanStageDecision { stage_id, .. }
                        if stage_id == LOCAL_MERGE_GATE_STAGE_ID
                )
        })
        .expect(
            "default pr_signoff approval on dirty local repo MUST open local_merge_gate (P0 #1)!",
        );

    // Resolve `local_merge_gate` with `merge_integration_branch` -> completes Change atomically without touching dirty `main`!
    let (st, body) = send_json(
        &app,
        "POST",
        &format!("/api/gates/{}/resolve", local_gate.id),
        Some(serde_json::json!({ "response": { "transition": "merge_integration_branch" } })),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "local_merge_gate resolve failed: {body}"
    );

    let ch_after = app_state
        .store
        .lock()
        .unwrap()
        .list_changes(Some(&e2e_run.id), None)
        .unwrap()
        .into_iter()
        .find(|c| c.id == e2e_ch.id)
        .unwrap();
    assert_eq!(ch_after.status, ChangeStatus::Merged);
    assert_eq!(
        std::fs::read_to_string(e2e_repo_dir.join("README.md")).unwrap(),
        "# DIRTY USER EDIT\n"
    );

    // 5. P1 #10: Divergent mixed parents (Parent A delivered to `factory/int` + Parent B merged
    //    into `main`) -> materializing Child C depending on BOTH MUST fail closed instead of
    //    silently picking Parent A and dropping Parent B's work!
    let mix_repo_dir = tmp.join("mix-parent-repo");
    init_local_git_repo(&mix_repo_dir);
    let mix_repo = Repository {
        id: "repo-mix-parents".into(),
        project_id: project.id.clone(),
        slug: "mix-parents".into(),
        git_url: None,
        rel_path: None,
        local_path: mix_repo_dir.to_string_lossy().into_owned(),
        default_branch: "main".into(),
        arch_role: "app".into(),
        in_repo_memory_paths: vec![],
        approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
        delivery_mode: RepositoryDeliveryMode::LocalMerge,
        pr_plugin_id: None,
    };
    // Create divergent branch A (`factory/int-a`) and advance `main` with Parent B commit
    run_git_cmd(&mix_repo_dir, &["checkout", "-b", "factory/int-a"]);
    std::fs::write(mix_repo_dir.join("a.txt"), "parent A\n").unwrap();
    run_git_cmd(&mix_repo_dir, &["add", "a.txt"]);
    run_git_cmd(&mix_repo_dir, &["commit", "-m", "feat: parent A"]);
    let sha_a = run_git_cmd(&mix_repo_dir, &["rev-parse", "HEAD"])
        .trim()
        .to_string();

    run_git_cmd(&mix_repo_dir, &["checkout", "main"]);
    std::fs::write(mix_repo_dir.join("b.txt"), "parent B\n").unwrap();
    run_git_cmd(&mix_repo_dir, &["add", "b.txt"]);
    run_git_cmd(&mix_repo_dir, &["commit", "-m", "feat: parent B"]);
    let sha_b = run_git_cmd(&mix_repo_dir, &["rev-parse", "HEAD"])
        .trim()
        .to_string();

    let mix_wt = RepoWorktree {
        repo_id: mix_repo.id.clone(),
        slug: mix_repo.slug.clone(),
        path: mix_repo_dir.to_string_lossy().into_owned(),
        branch: "main".into(),
        base_ref: "main".into(),
    };
    let mix_ws = RequirementWorkspace::new(mix_wt.path.clone(), vec![mix_wt]).unwrap();
    let mix_req = Requirement {
        ephemeral: false,
        id: "req-mix".into(),
        project_id: project.id.clone(),
        slug: "mix-parents".into(),
        title: "Mixed Divergent Parents".into(),
        description: "Verify P1 #10 fail-closed".into(),
        target_repo_ids: vec![mix_repo.id.clone()],
        workflow_family: "feature-sdlc".into(),
        status: RequirementStatus::Active,
        external_ref: None,
        work_kind: RequirementWorkKind::Feature,
        priority: RequirementPriority::Normal,
        labels: vec![],
        preferred_workflow_id: None,
        preferred_workflow_params: Default::default(),
        preferred_harness_id: None,
        external_metadata_json: None,
        created_at_ms: now_ms,
    };
    let mix_run = Run {
        ephemeral: false,
        id: "run-mix".into(),
        requirement_id: mix_req.id.clone(),
        workflow_id: "feature-sdlc-v2".into(),
        workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.to_string(),
        workflow_params: Default::default(),
        pinned_delivery_modes: Default::default(),
        auto_merge_when_green: false,
        harness_id: "pi-plain".into(),
        node_id: NodeId::local(),
        node_group_id: None,
        pinned_work_root: None,
        status: RunStatus::Running,
        current_stage: "execute_changes".into(),
        intervention_reason: None,
        workspace: mix_ws.clone(),
        workspace_materialized: true,
        pr_set: vec![],
        archived_at_ms: None,
        parent_run_id: None,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    let mix_plan_yaml = "plan_version: 2\nsummary: mix\nchanges:\n  - id: ch-mix-a\n    slug: ch-mix-a\n    title: Parent A\n    target_repos: [mix-parents]\n  - id: ch-mix-b\n    slug: ch-mix-b\n    title: Parent B\n    target_repos: [mix-parents]\n  - id: ch-mix-c\n    slug: ch-mix-c\n    title: Child C\n    target_repos: [mix-parents]\n    depends_on: [ch-mix-a, ch-mix-b]\n";
    let mix_plan = Plan {
        id: "plan-mix".into(),
        run_id: mix_run.id.clone(),
        version: 1,
        implicit: false,
        status: PlanStatus::Active,
        summary: "mix".into(),
        plan_yaml: mix_plan_yaml.into(),
        delivery_override_json: None,
        created_at_ms: now_ms,
        approved_at_ms: Some(now_ms),
    };
    let mk_ch = |id: &str, slug: &str, deps: Vec<String>, status: ChangeStatus| Change {
        id: id.into(),
        run_id: mix_run.id.clone(),
        plan_id: mix_plan.id.clone(),
        slug: slug.into(),
        title: slug.into(),
        target_repos: vec![mix_repo.id.clone()],
        depends_on: deps,
        acceptance_criteria: vec![],
        workspace: mix_ws.clone(),
        branch_strategy: BranchStrategy::RebaseOnMain,
        status,
        current_stage: None,
        review_cycle_count: 0,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        merged_at_ms: if status == ChangeStatus::Merged {
            Some(now_ms)
        } else {
            None
        },
    };
    {
        let s = app_state.store.lock().unwrap();
        s.upsert_repository(&mix_repo).unwrap();
        s.upsert_requirement(&mix_req).unwrap();
        s.upsert_run(&mix_run).unwrap();
        s.upsert_plan(&mix_plan).unwrap();
        s.upsert_change(&mk_ch("ch-mix-a", "ch-mix-a", vec![], ChangeStatus::Merged))
            .unwrap();
        s.upsert_change(&mk_ch("ch-mix-b", "ch-mix-b", vec![], ChangeStatus::Merged))
            .unwrap();
        // Parent A: LocalMerge to non-default `factory/int-a`
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "pr-mix-a".into(),
            run_id: mix_run.id.clone(),
            plan_id: mix_plan.id.clone(),
            change_id: "ch-mix-a".into(),
            repo_id: mix_repo.id.clone(),
            repo_slug: mix_repo.slug.clone(),
            delivery_mode: DeliveryMode::LocalMerge,
            branch: "feat/a".into(),
            base_branch: "factory/int-a".into(),
            merge_order: 0,
            pr_number: None,
            pr_url: None,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: Some(now_ms),
            last_poll_error: None,
            expected_head_sha: Some(sha_a.clone()),
            remote_head_sha: Some(sha_a.clone()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: None,
            restack_state: RestackState::Idle,
            merge_commit_sha: Some(sha_a),
            state: ChangePrState::Merged,
            cursor_json: "{}".into(),
            hidden_at_ms: None,
            updated_at_ms: now_ms,
        })
        .unwrap();
        // Parent B: LocalMerge to default `main`
        s.upsert_change_repo_pr(&ChangeRepoPr {
            id: "pr-mix-b".into(),
            run_id: mix_run.id.clone(),
            plan_id: mix_plan.id.clone(),
            change_id: "ch-mix-b".into(),
            repo_id: mix_repo.id.clone(),
            repo_slug: mix_repo.slug.clone(),
            delivery_mode: DeliveryMode::LocalMerge,
            branch: "feat/b".into(),
            base_branch: "main".into(),
            merge_order: 0,
            pr_number: None,
            pr_url: None,
            pr_title: None,
            checks_summary: None,
            mergeable_state: None,
            last_polled_at_ms: Some(now_ms),
            last_poll_error: None,
            expected_head_sha: Some(sha_b.clone()),
            remote_head_sha: Some(sha_b.clone()),
            pre_push_remote_sha: None,
            pending_push_head_sha: None,
            parent_change_id: None,
            branch_point_sha: None,
            restack_state: RestackState::Idle,
            merge_commit_sha: Some(sha_b),
            state: ChangePrState::Merged,
            cursor_json: "{}".into(),
            hidden_at_ms: None,
            updated_at_ms: now_ms,
        })
        .unwrap();
        s.upsert_task_memory_entry(&TaskMemoryEntry {
            id: "tm-mix-sched".into(),
            run_id: mix_run.id.clone(),
            change_id: None,
            scope_kind: TaskMemoryScopeKind::Initiative,
            mem_key: "control/pending_action/schedule_loop".into(),
            content: r#"{"kind":"schedule_loop"}"#.into(),
            content_sha256: "mixsched".into(),
            revision: 1,
            updated_at_ms: now_ms,
        })
        .unwrap();
    }
    let sched_err = app_state
        .engine
        .reconcile_pending_v2_control_actions_for_run(&app_state.store, &mix_run.id, now_ms + 10)
        .await;
    assert!(
        sched_err.is_err(),
        "materializing Child C with divergent mixed parents (factory/int-a vs main) MUST fail closed!"
    );
}
