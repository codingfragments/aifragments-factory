//! RFC-006 Phase 4 E2E tests: vendor-neutral external tracker sync (`POST /api/requirements/sync-tracker`),
//! idempotent PR-link commenting (`POST /api/requirements/{id}/comment-pr-link`), incremental cursors,
//! dry-run isolation, and fail-closed scoped bearer token enforcement.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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

struct MockTrackerPlugin {
    id: String,
    poll_calls: Arc<AtomicUsize>,
    comment_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl TrackerPlugin for MockTrackerPlugin {
    fn plugin_id(&self) -> &str {
        &self.id
    }

    async fn poll_issues(
        &self,
        req: &TrackerPollIssuesRequest,
    ) -> PluginResult<TrackerPollIssuesResponse> {
        let call_no = self.poll_calls.fetch_add(1, Ordering::SeqCst);
        let issues = if req.cursor_json.contains("2026-12-16T00:00:00Z") {
            vec![TrackerIssueItem {
                external_id: "github:issue:acme/api#42".into(),
                external_key: "acme/api#42".into(),
                external_url: Some("https://github.com/acme/api/issues/42".into()),
                title: "Implement DLQ replay endpoint".into(),
                description: "Add GET/POST DLQ replay with auth.".into(),
                priority: Some(RequirementPriority::High),
                labels: vec!["factory-intake".into(), "priority:high".into()],
                target_repo_slugs: vec!["api".into()],
                preferred_workflow_id: None,
                metadata_json: Some(serde_json::json!({ "call": call_no })),
            }]
        } else {
            vec![TrackerIssueItem {
                external_id: "github:issue:acme/api#42".into(),
                external_key: "acme/api#42".into(),
                external_url: Some("https://github.com/acme/api/issues/42".into()),
                title: "Implement DLQ replay endpoint".into(),
                description: "Add GET/POST DLQ replay with auth.".into(),
                priority: Some(RequirementPriority::High),
                labels: vec!["factory-intake".into(), "priority:high".into()],
                target_repo_slugs: vec!["api".into()],
                preferred_workflow_id: None,
                metadata_json: Some(serde_json::json!({ "repo": "acme/api", "number": 42 })),
            }]
        };
        Ok(TrackerPollIssuesResponse {
            issues,
            next_cursor_json: r#"{"last_updated_at":"2026-12-16T00:00:00Z"}"#.into(),
        })
    }

    async fn comment_pr_link(
        &self,
        req: &TrackerCommentPrLinkRequest,
    ) -> PluginResult<TrackerCommentPrLinkResponse> {
        let prev = self.comment_calls.fetch_add(1, Ordering::SeqCst);
        let url = format!(
            "https://github.com/acme/api/issues/42#issuecomment-{}",
            prev + 1
        );
        if prev == 0 {
            assert_eq!(req.external_key, "acme/api#42");
            Ok(TrackerCommentPrLinkResponse {
                commented: true,
                already_linked: false,
                comment_url: Some(url),
            })
        } else {
            Ok(TrackerCommentPrLinkResponse {
                commented: false,
                already_linked: true,
                comment_url: Some("https://github.com/acme/api/issues/42#issuecomment-1".into()),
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
async fn rfc006_phase4_tracker_sync_cursor_idempotency_pr_comment_and_token_scopes() {
    let base = std::env::temp_dir().join(format!(
        "factory-phase4-e2e-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&base).unwrap();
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
                created_at_ms: 1,
            },
            &[Repository {
                id: "repo-api".into(),
                project_id: "proj-atlas".into(),
                slug: "api".into(),
                local_path: base.join("api").to_string_lossy().into_owned(),
                git_url: Some("https://github.com/acme/api.git".into()),
                rel_path: Some("api".into()),
                default_branch: "main".into(),
                arch_role: "backend".into(),
                in_repo_memory_paths: vec![],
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
    let intake_token = auth
        .create_token(
            "ci-tracker",
            &[TokenScope::IntakeWrite, TokenScope::Read],
            10,
        )
        .unwrap()
        .plaintext_token;
    state.set_auth_store(auth);

    let poll_calls = Arc::new(AtomicUsize::new(0));
    let comment_calls = Arc::new(AtomicUsize::new(0));
    state.register_tracker_plugin(Arc::new(MockTrackerPlugin {
        id: "github".into(),
        poll_calls: poll_calls.clone(),
        comment_calls: comment_calls.clone(),
    }));
    let app = build_app(state.clone());

    // 1. `--dry-run` fetches and previews without mutating `requirements` or `tracker_sync_cursors`!
    let (st_dry, dry_body) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        Some(&intake_token),
        serde_json::json!({
            "project_id": "atlas",
            "plugin_id": "github",
            "config": { "repo": "acme/api", "labels": ["factory-intake"] },
            "dry_run": true
        }),
    )
    .await;
    assert_eq!(st_dry, StatusCode::OK, "body={dry_body}");
    let dry_resp: SyncTrackerResponse = serde_json::from_value(dry_body).unwrap();
    assert!(dry_resp.dry_run);
    assert_eq!(dry_resp.fetched, 1);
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

    // 2. Real sync with scoped `intake:write` token creates `Queued` Requirement with `acme/api#42` badge & persists cursor!
    let (st_sync1, body1) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        Some(&intake_token),
        serde_json::json!({
            "project_id": "atlas",
            "plugin_id": "github",
            "config": { "labels": ["factory-intake"], "repo": "acme/api" },
            "dry_run": false
        }),
    )
    .await;
    assert_eq!(st_sync1, StatusCode::OK, "body={body1}");
    let sync1: SyncTrackerResponse = serde_json::from_value(body1).unwrap();
    assert_eq!(sync1.created, 1);
    assert_eq!(sync1.updated, 0);
    assert_eq!(sync1.skipped, 0);
    let req_id = sync1.items[0].id.clone();
    assert_eq!(sync1.items[0].status, RequirementStatus::Queued);
    assert_eq!(
        sync1.items[0]
            .external_ref
            .as_ref()
            .and_then(|e| e.external_key.as_deref()),
        Some("acme/api#42")
    );

    // 3. Re-sync with reordered config keys uses the SAME canonical cursor & updates/dedups idempotently (0 created)!
    let (st_sync2, body2) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        Some(&intake_token),
        serde_json::json!({
            "project_id": "atlas",
            "plugin_id": "github",
            "config": { "repo": "acme/api", "labels": ["factory-intake"] },
            "dry_run": false
        }),
    )
    .await;
    assert_eq!(st_sync2, StatusCode::OK);
    let sync2: SyncTrackerResponse = serde_json::from_value(body2).unwrap();
    assert_eq!(sync2.created, 0);
    assert_eq!(
        state
            .store
            .lock()
            .unwrap()
            .list_requirements()
            .unwrap()
            .len(),
        1
    );

    // 4. Scoped `intake:write` token is strictly FORBIDDEN (403) on outbound PR-link commenting!
    let (st_forbid, _) = send_json(
        &app,
        "POST",
        &format!("/api/requirements/{req_id}/comment-pr-link"),
        Some(&intake_token),
        serde_json::json!({
            "pr_url": "https://github.com/acme/api/pull/99",
            "pr_number": 99
        }),
    )
    .await;
    assert_eq!(st_forbid, StatusCode::FORBIDDEN);

    // 5. Loopback PR-link comment posts once and deduplicates on repeat; rejects credential-bearing URL!
    let (st_bad_url, _) = send_json(
        &app,
        "POST",
        &format!("/api/requirements/{req_id}/comment-pr-link"),
        None,
        serde_json::json!({
            "pr_url": "https://token@github.com/acme/api/pull/99"
        }),
    )
    .await;
    assert_eq!(st_bad_url, StatusCode::BAD_REQUEST);

    let (st_c1, body_c1) = send_json(
        &app,
        "POST",
        &format!("/api/requirements/{req_id}/comment-pr-link"),
        None,
        serde_json::json!({
            "pr_url": "https://github.com/acme/api/pull/99",
            "pr_number": 99,
            "repo_slug": "api",
            "run_id": "run-xyz"
        }),
    )
    .await;
    assert_eq!(st_c1, StatusCode::OK, "body={body_c1}");
    let c1: CommentTrackerPrLinkResponse = serde_json::from_value(body_c1).unwrap();
    assert!(c1.commented);
    assert!(!c1.already_linked);

    let (st_c2, body_c2) = send_json(
        &app,
        "POST",
        &format!("/api/requirements/{req_id}/comment-pr-link"),
        None,
        serde_json::json!({
            "pr_url": "https://github.com/acme/api/pull/99",
            "pr_number": 99
        }),
    )
    .await;
    assert_eq!(st_c2, StatusCode::OK);
    let c2: CommentTrackerPrLinkResponse = serde_json::from_value(body_c2).unwrap();
    assert!(!c2.commented);
    assert!(c2.already_linked);

    // 6. Unknown plugin ID returns 404; unsafe path-traversal plugin ID returns 400!
    let (st_unk, _) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        None,
        serde_json::json!({
            "project_id": "atlas",
            "plugin_id": "nonexistent-tracker"
        }),
    )
    .await;
    assert_eq!(st_unk, StatusCode::NOT_FOUND);

    let (st_unsafe, _) = send_json(
        &app,
        "POST",
        "/api/requirements/sync-tracker",
        None,
        serde_json::json!({
            "project_id": "atlas",
            "plugin_id": "../bin/sh"
        }),
    )
    .await;
    assert_eq!(st_unsafe, StatusCode::BAD_REQUEST);

    let _ = std::fs::remove_dir_all(&base);
}
