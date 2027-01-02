//! RFC-006 Phase 4 E2E tests (100% vendor-neutral core tests):
//! - Loopback-only enforcement on `/api/requirements/sync-tracker` and `/api/requirements/{id}/comment-pr-link`
//!   (scoped `intake:write` tokens receive 403 Forbidden on both!)
//! - Trusted plugin directory symlink containment & `<config_dir>/plugins/` precedence over `./plugins/`
//! - Exact dry-run parity via shared `merge_requirement_for_upsert` (omitted optional fields, URL changes, duplicates)
//! - End-to-end concurrent sync serialization (zero cursor regression & verified cursor propagation)
//! - End-to-end concurrent PR-link comment serialization (exactly 1 upstream write!)

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::RexAdapter;
use factory_plugins::{
    PluginResult, TrackerCommentPrLinkRequest, TrackerCommentPrLinkResponse, TrackerIssueItem,
    TrackerPlugin, TrackerPollIssuesRequest, TrackerPollIssuesResponse,
};
use factory_store::FactoryStore;
use factory_store::auth::{AuthStore, TokenScope};
use factory_transport::LocalTransport;
use tower::ServiceExt;

struct NeutralMockTrackerPlugin {
    id: String,
    received_cursors: Arc<StdMutex<Vec<String>>>,
    delay_first_poll: Arc<AtomicBool>,
    in_flight_polls: Arc<AtomicUsize>,
    max_in_flight_polls: Arc<AtomicUsize>,
    comment_posted: Arc<AtomicBool>,
    comment_writes: Arc<AtomicUsize>,
}

#[async_trait]
impl TrackerPlugin for NeutralMockTrackerPlugin {
    fn plugin_id(&self) -> &str {
        &self.id
    }

    async fn poll_issues(
        &self,
        req: &TrackerPollIssuesRequest,
    ) -> PluginResult<TrackerPollIssuesResponse> {
        let cur = self.in_flight_polls.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight_polls.fetch_max(cur, Ordering::SeqCst);
        self.received_cursors
            .lock()
            .unwrap()
            .push(req.cursor_json.clone());
        if self.delay_first_poll.swap(false, Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        self.in_flight_polls.fetch_sub(1, Ordering::SeqCst);
        if req.cursor_json.contains("\"seq\":") {
            Ok(TrackerPollIssuesResponse {
                issues: vec![TrackerIssueItem {
                    external_id: "mock:issue:42".into(),
                    external_key: "PROJ-42".into(),
                    external_url: Some("https://tracker.example.test/issues/PROJ-42".into()),
                    title: "Implement DLQ replay endpoint".into(),
                    description: "Add GET/POST DLQ replay with auth.".into(),
                    priority: Some(RequirementPriority::High),
                    labels: vec!["intake".into(), "priority:high".into()],
                    target_repo_slugs: vec![], // intentionally empty to test dry-run preservation!
                    preferred_workflow_id: None,
                    metadata_json: Some(serde_json::json!({ "seq": 2 })),
                }],
                next_cursor_json: r#"{"seq":2}"#.into(),
            })
        } else {
            Ok(TrackerPollIssuesResponse {
                issues: vec![TrackerIssueItem {
                    external_id: "mock:issue:42".into(),
                    external_key: "PROJ-42".into(),
                    external_url: Some("https://tracker.example.test/issues/PROJ-42".into()),
                    title: "Implement DLQ replay endpoint".into(),
                    description: "Add GET/POST DLQ replay with auth.".into(),
                    priority: Some(RequirementPriority::High),
                    labels: vec!["intake".into(), "priority:high".into()],
                    target_repo_slugs: vec!["api".into()],
                    preferred_workflow_id: Some("feature-sdlc-v2".into()),
                    metadata_json: Some(serde_json::json!({ "seq": 1 })),
                }],
                next_cursor_json: r#"{"seq":1}"#.into(),
            })
        }
    }

    async fn comment_pr_link(
        &self,
        req: &TrackerCommentPrLinkRequest,
    ) -> PluginResult<TrackerCommentPrLinkResponse> {
        assert_eq!(req.external_key, "PROJ-42");
        // Yield briefly to expose any missing concurrency lock between simultaneous requests!
        if !self.comment_posted.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            self.comment_posted.store(true, Ordering::SeqCst);
            self.comment_writes.fetch_add(1, Ordering::SeqCst);
            Ok(TrackerCommentPrLinkResponse {
                commented: true,
                already_linked: false,
                comment_url: Some("https://tracker.example.test/issues/PROJ-42#c1".into()),
            })
        } else {
            Ok(TrackerCommentPrLinkResponse {
                commented: false,
                already_linked: true,
                comment_url: Some("https://tracker.example.test/issues/PROJ-42#c1".into()),
            })
        }
    }
}

async fn send_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    bearer: Option<&str>,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = builder
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| serde_json::json!({}));
    (status, json)
}

#[tokio::test]
async fn rfc006_phase4_security_concurrency_dry_run_and_trusted_discovery() {
    let base = std::env::temp_dir().join(format!(
        "factory-phase4-e2e-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&base).unwrap();

    // 1. P0 #2: Trusted plugin discovery rejects symlinked folders and symlinked executables
    //    escaping the trusted directory, while accepting legitimate contained plugins!
    let trusted_dir = base.join("trusted-plugins");
    let outside_dir = base.join("outside-untrusted");
    std::fs::create_dir_all(trusted_dir.join("factory-plugin-legit")).unwrap();
    std::fs::write(
        trusted_dir.join("factory-plugin-legit/factory-plugin-legit.mjs"),
        "// legit\n",
    )
    .unwrap();
    std::fs::create_dir_all(outside_dir.join("factory-plugin-evil")).unwrap();
    std::fs::write(
        outside_dir.join("factory-plugin-evil/factory-plugin-evil.mjs"),
        "// evil\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            outside_dir.join("factory-plugin-evil"),
            trusted_dir.join("factory-plugin-escaped-dir"),
        )
        .unwrap();
        std::fs::create_dir_all(trusted_dir.join("factory-plugin-escaped-file")).unwrap();
        std::os::unix::fs::symlink(
            outside_dir.join("factory-plugin-evil/factory-plugin-evil.mjs"),
            trusted_dir.join("factory-plugin-escaped-file/factory-plugin-escaped-file.mjs"),
        )
        .unwrap();
    }
    let mut discovered = BTreeMap::new();
    factory_daemon::state::scan_trusted_tracker_plugins_dir(&trusted_dir, &mut discovered);
    assert!(discovered.contains_key("legit"));
    assert!(!discovered.contains_key("escaped-dir"));
    assert!(!discovered.contains_key("escaped-file"));

    // Pass 2 P1 #2 & Pass 3 P1 #3: A symlinked discovery root (bare OR with trailing `/`) MUST be rejected!
    #[cfg(unix)]
    {
        let symlinked_root = base.join("symlinked-plugins-root");
        std::os::unix::fs::symlink(&trusted_dir, &symlinked_root).unwrap();
        let mut from_symlink_root = BTreeMap::new();
        factory_daemon::state::scan_trusted_tracker_plugins_dir(
            &symlinked_root,
            &mut from_symlink_root,
        );
        assert!(from_symlink_root.is_empty());

        let symlinked_root_with_slash =
            std::path::PathBuf::from(format!("{}/", symlinked_root.display()));
        let mut from_slash_root = BTreeMap::new();
        factory_daemon::state::scan_trusted_tracker_plugins_dir(
            &symlinked_root_with_slash,
            &mut from_slash_root,
        );
        assert!(from_slash_root.is_empty());
    }

    let store = FactoryStore::open_in_memory().unwrap();
    store
        .create_project_with_repositories(
            &Project {
                id: "proj-atlas".into(),
                slug: "atlas".into(),
                name: "Atlas".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: base.join("mem").to_string_lossy().into_owned(),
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
                id: "repo-api".into(),
                project_id: "proj-atlas".into(),
                slug: "api".into(),
                local_path: base.join("api").to_string_lossy().into_owned(),
                git_url: Some("https://git.example.test/acme/api.git".into()),
                rel_path: Some("api".into()),
                default_branch: "main".into(),
                arch_role: "backend".into(),
                in_repo_memory_paths: vec![],
                approval_policy: Default::default(),
                delivery_mode: Default::default(),
                pr_plugin_id: None,
            }],
        )
        .unwrap();

    let state = AppState::new(
        store,
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        base.clone(),
        false,
    );
    let auth = AuthStore::open(base.join("auth.db")).unwrap();
    // Test with an INTAKE-ONLY write token (`TokenScope::IntakeWrite` alone!)
    let intake_only_token = auth
        .create_token("intake-only", &[TokenScope::IntakeWrite], 10)
        .unwrap()
        .plaintext_token;
    state.set_auth_store(auth);

    let received_cursors = Arc::new(StdMutex::new(Vec::new()));
    let delay_first_poll = Arc::new(AtomicBool::new(false));
    let in_flight_polls = Arc::new(AtomicUsize::new(0));
    let max_in_flight_polls = Arc::new(AtomicUsize::new(0));
    let comment_posted = Arc::new(AtomicBool::new(false));
    let comment_writes = Arc::new(AtomicUsize::new(0));
    state.register_tracker_plugin(Arc::new(NeutralMockTrackerPlugin {
        id: "mock-tracker".into(),
        received_cursors: received_cursors.clone(),
        delay_first_poll: delay_first_poll.clone(),
        in_flight_polls: in_flight_polls.clone(),
        max_in_flight_polls: max_in_flight_polls.clone(),
        comment_posted: comment_posted.clone(),
        comment_writes: comment_writes.clone(),
    }));
    let app = build_app(state.clone());

    // 2. P0 #1: Scoped `intake:write` token is strictly FORBIDDEN (403) on BOTH outbound
    //    coordinator-credentialed tracker sync AND outbound PR-link commenting!
    let (st_tok_sync, _) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        Some(&intake_only_token),
        serde_json::json!({
            "project_id": "atlas",
            "plugin_id": "mock-tracker",
            "config": { "scope": "PROJ" }
        }),
    )
    .await;
    assert_eq!(st_tok_sync, StatusCode::FORBIDDEN);

    // 3. Loopback dry-run previews without mutating SQLite or advancing cursor!
    let (st_dry, dry_body) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        None,
        serde_json::json!({
            "project_id": "atlas",
            "plugin_id": "mock-tracker",
            "config": { "scope": "PROJ", "labels": ["intake"] },
            "dry_run": true
        }),
    )
    .await;
    assert_eq!(st_dry, StatusCode::OK, "body={dry_body}");
    let dry_resp: SyncTrackerResponse = serde_json::from_value(dry_body).unwrap();
    assert!(dry_resp.dry_run);
    assert_eq!(dry_resp.created, 1);
    assert!(
        state
            .store
            .lock()
            .unwrap()
            .list_requirements()
            .unwrap()
            .is_empty()
    );

    // 4. P1 #4: Two CONCURRENT loopback syncs on the SAME scope (with reordered config keys!)
    //    serialize strictly so the second sync receives the FIRST sync's persisted `{"seq":1}` cursor!
    received_cursors.lock().unwrap().clear();
    delay_first_poll.store(true, Ordering::SeqCst);
    let app1 = app.clone();
    let app2 = app.clone();
    let (r1, r2) = tokio::join!(
        send_json(
            &app1,
            "POST",
            "/api/requirements/sync-tracker",
            None,
            serde_json::json!({
                "project_id": "atlas",
                "plugin_id": "mock-tracker",
                "config": { "labels": ["intake"], "scope": "PROJ" },
                "dry_run": false
            })
        ),
        send_json(
            &app2,
            "POST",
            "/api/requirements/sync-tracker",
            None,
            serde_json::json!({
                "project_id": "atlas",
                "plugin_id": "mock-tracker",
                "config": { "scope": "PROJ", "labels": ["intake"] },
                "dry_run": false
            })
        )
    );
    assert_eq!(r1.0, StatusCode::OK);
    assert_eq!(r2.0, StatusCode::OK);
    let cursors = received_cursors.lock().unwrap().clone();
    assert_eq!(cursors, vec!["".to_string(), r#"{"seq":1}"#.to_string()]);
    let stored_reqs = state.store.lock().unwrap().list_requirements().unwrap();
    assert_eq!(stored_reqs.len(), 1);
    let req_id = stored_reqs[0].id.clone();
    // P2 #9: Second sync omitted `target_repo_slugs` & `preferred_workflow_id`, so live merge preserved them!
    assert_eq!(stored_reqs[0].target_repo_ids, vec!["repo-api".to_string()]);
    assert_eq!(
        stored_reqs[0].preferred_workflow_id.as_deref(),
        Some("feature-sdlc-v2")
    );

    // Dry-run after sync also preserves omitted optional fields and reports 0 created / 0 updated / 1 skipped!
    let (st_dry2, dry2_body) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        None,
        serde_json::json!({
            "project_id": "atlas",
            "plugin_id": "mock-tracker",
            "config": { "scope": "PROJ", "labels": ["intake"] },
            "dry_run": true
        }),
    )
    .await;
    assert_eq!(st_dry2, StatusCode::OK);
    let dry2: SyncTrackerResponse = serde_json::from_value(dry2_body).unwrap();
    assert_eq!(dry2.created, 0);
    assert_eq!(dry2.updated, 0);
    assert_eq!(dry2.skipped, 1);
    assert_eq!(dry2.items[0].target_repo_ids, vec!["repo-api".to_string()]);

    // 4b. Pass 6 P1: Overlapping filter scopes on the SAME `(project_id, plugin_id)` (`labels=["intake"]`
    //     vs `{}`) MUST serialize strictly end-to-end (`max_in_flight_polls == 1`)!
    max_in_flight_polls.store(0, Ordering::SeqCst);
    delay_first_poll.store(true, Ordering::SeqCst);
    let (ov1, ov2) = tokio::join!(
        send_json(
            &app1,
            "POST",
            "/api/requirements/sync-tracker",
            None,
            serde_json::json!({
                "project_id": "atlas",
                "plugin_id": "mock-tracker",
                "config": { "scope": "PROJ", "labels": ["intake"] },
                "dry_run": false
            })
        ),
        send_json(
            &app2,
            "POST",
            "/api/requirements/sync-tracker",
            None,
            serde_json::json!({
                "project_id": "atlas",
                "plugin_id": "mock-tracker",
                "config": { "scope": "PROJ" },
                "dry_run": false
            })
        )
    );
    assert_eq!(ov1.0, StatusCode::OK);
    assert_eq!(ov2.0, StatusCode::OK);
    assert_eq!(
        max_in_flight_polls.load(Ordering::SeqCst),
        1,
        "overlapping scopes on the same (project_id, plugin_id) must never poll concurrently"
    );

    // 5. Scoped `intake:write` token is FORBIDDEN (403) on PR-link commenting!
    let (st_forbid, _) = send_json(
        &app,
        "POST",
        &format!("/api/requirements/{req_id}/comment-pr-link"),
        Some(&intake_only_token),
        serde_json::json!({ "pr_url": "https://git.example.test/acme/api/pull/99" }),
    )
    .await;
    assert_eq!(st_forbid, StatusCode::FORBIDDEN);

    // 6. P1 #5: Two SIMULTANEOUS loopback PR-link comment requests serialize cleanly -> EXACTLY 1 write!
    let uri = format!("/api/requirements/{req_id}/comment-pr-link");
    let (c1, c2) = tokio::join!(
        send_json(
            &app,
            "POST",
            &uri,
            None,
            serde_json::json!({
                "pr_url": "https://git.example.test/acme/api/pull/99",
                "pr_number": 99
            })
        ),
        send_json(
            &app,
            "POST",
            &uri,
            None,
            serde_json::json!({
                "pr_url": "https://git.example.test/acme/api/pull/99",
                "pr_number": 99
            })
        )
    );
    assert_eq!(c1.0, StatusCode::OK);
    assert_eq!(c2.0, StatusCode::OK);
    assert_eq!(comment_writes.load(Ordering::SeqCst), 1);
    let rc1: CommentTrackerPrLinkResponse = serde_json::from_value(c1.1).unwrap();
    let rc2: CommentTrackerPrLinkResponse = serde_json::from_value(c2.1).unwrap();
    assert_eq!(
        (rc1.commented as u8) + (rc2.commented as u8),
        1,
        "exactly one concurrent request should post the comment"
    );
    assert_eq!(
        (rc1.already_linked as u8) + (rc2.already_linked as u8),
        1,
        "the second concurrent request should observe already_linked=true"
    );

    // 7. Unknown plugin returns 404; path-traversal plugin ID returns 400!
    let (st_unk, _) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        None,
        serde_json::json!({ "project_id": "atlas", "plugin_id": "unknown-plugin" }),
    )
    .await;
    assert_eq!(st_unk, StatusCode::NOT_FOUND);

    let (st_unsafe, _) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        None,
        serde_json::json!({ "project_id": "atlas", "plugin_id": "../bin/sh" }),
    )
    .await;
    assert_eq!(st_unsafe, StatusCode::BAD_REQUEST);

    // 7b. Pass 9 & Pass 10 P2: Reject limit=0, limit=501, AND oversized plugin response (> requested limit)
    //     without mutating requirements or sync cursors!
    for bad_lim in [0u32, 501u32] {
        let (st_lim, _) = send_json(
            &app,
            "POST",
            "/api/requirements/sync-tracker",
            None,
            serde_json::json!({ "project_id": "atlas", "plugin_id": "mock-tracker", "limit": bad_lim }),
        )
        .await;
        assert_eq!(st_lim, StatusCode::BAD_REQUEST);
    }

    struct OversizedMockPlugin;
    #[async_trait]
    impl TrackerPlugin for OversizedMockPlugin {
        fn plugin_id(&self) -> &str {
            "oversized-mock"
        }
        async fn poll_issues(
            &self,
            _req: &TrackerPollIssuesRequest,
        ) -> PluginResult<TrackerPollIssuesResponse> {
            Ok(TrackerPollIssuesResponse {
                issues: vec![
                    TrackerIssueItem {
                        external_id: "ov:1".into(),
                        external_key: "OV-1".into(),
                        external_url: None,
                        title: "One".into(),
                        description: "d".into(),
                        priority: None,
                        labels: vec![],
                        target_repo_slugs: vec![],
                        preferred_workflow_id: None,
                        metadata_json: None,
                    },
                    TrackerIssueItem {
                        external_id: "ov:2".into(),
                        external_key: "OV-2".into(),
                        external_url: None,
                        title: "Two".into(),
                        description: "d".into(),
                        priority: None,
                        labels: vec![],
                        target_repo_slugs: vec![],
                        preferred_workflow_id: None,
                        metadata_json: None,
                    },
                ],
                next_cursor_json: r#"{"seq":999}"#.into(),
            })
        }
        async fn comment_pr_link(
            &self,
            _req: &TrackerCommentPrLinkRequest,
        ) -> PluginResult<TrackerCommentPrLinkResponse> {
            Ok(TrackerCommentPrLinkResponse {
                commented: false,
                already_linked: false,
                comment_url: None,
            })
        }
    }
    state.register_tracker_plugin(Arc::new(OversizedMockPlugin));
    let reqs_before = state
        .store
        .lock()
        .unwrap()
        .list_requirements()
        .unwrap()
        .len();
    let (st_over, _) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        None,
        serde_json::json!({
            "project_id": "atlas",
            "plugin_id": "oversized-mock",
            "limit": 1
        }),
    )
    .await;
    assert_eq!(st_over, StatusCode::BAD_REQUEST);
    // Neither requirements nor cursor were mutated!
    assert_eq!(
        state
            .store
            .lock()
            .unwrap()
            .list_requirements()
            .unwrap()
            .len(),
        reqs_before
    );
    assert!(
        state
            .store
            .lock()
            .unwrap()
            .get_tracker_sync_cursor(
                "proj-atlas",
                "oversized-mock",
                &factory_memory::sha256_hex(b"null")
            )
            .unwrap()
            .is_none()
    );

    // 8. P1 #7: `<config_dir>/plugins/` takes precedence over `<cwd>/plugins/` for competing plugin IDs,
    //    and `configure_local_config_dir` rebuilds the tracker plugin registry cleanly!
    let cfg_dir = base.join("cfg-dir");
    let fake_cwd = base.join("fake-cwd");
    factory_daemon::config_dir::init_config_dir(
        &cfg_dir,
        &factory_daemon::config_dir::ConfigInitOptions { empty: true },
    )
    .unwrap();
    let cfg_plug = cfg_dir.join("plugins/factory-plugin-sample");
    let cwd_plug = fake_cwd.join("plugins/factory-plugin-sample");
    std::fs::create_dir_all(&cfg_plug).unwrap();
    std::fs::create_dir_all(&cwd_plug).unwrap();
    std::fs::write(
        cfg_plug.join("factory-plugin-sample.mjs"),
        r#"import { readFileSync } from 'node:fs';
const req = JSON.parse(readFileSync(0, 'utf8').trim());
process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: req.id, result: { issues: [], next_cursor_json: '{"from":"config_dir"}' } }) + '\n');
"#,
    )
    .unwrap();
    std::fs::write(
        cwd_plug.join("factory-plugin-sample.mjs"),
        r#"import { readFileSync } from 'node:fs';
const req = JSON.parse(readFileSync(0, 'utf8').trim());
process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: req.id, result: { issues: [], next_cursor_json: '{"from":"cwd"}' } }) + '\n');
"#,
    )
    .unwrap();
    let prec_map =
        factory_daemon::state::discover_tracker_plugins_with_roots(Some(&cfg_dir), Some(&fake_cwd));
    let prec_poll = prec_map
        .get("sample")
        .expect("competing sample plugin resolved")
        .poll_issues(&TrackerPollIssuesRequest {
            cursor_json: String::new(),
            limit: Some(5),
            config: serde_json::json!({}),
        })
        .await
        .unwrap();
    assert_eq!(prec_poll.next_cursor_json, r#"{"from":"config_dir"}"#);

    let state_prec = AppState::new(
        FactoryStore::open_in_memory().unwrap(),
        Arc::new(LocalTransport::new(NodeId::local())),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        base.clone(),
        false,
    );
    state_prec.configure_local_config_dir(cfg_dir).unwrap();
    let resolved_plug = state_prec
        .tracker_plugin("sample")
        .expect("config_dir sample plugin should be discovered after configure_local_config_dir");
    let state_poll = resolved_plug
        .poll_issues(&TrackerPollIssuesRequest {
            cursor_json: String::new(),
            limit: Some(5),
            config: serde_json::json!({}),
        })
        .await
        .unwrap();
    assert_eq!(state_poll.next_cursor_json, r#"{"from":"config_dir"}"#);

    let _ = std::fs::remove_dir_all(&base);
}
