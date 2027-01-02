use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::RexAdapter;
use factory_plugins::{JsonRpcStdioPrPlugin, PrPluginRegistry, RegisteredPrPlugin};
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

fn write_mock_pr_plugin_script(path: &Path, account_label: &str, mode: &str) {
    // mode = "normal" | "leaky_ok" | "leaky_err" | "legacy_no_health" | "multi_repo_events"
    let script = format!(
        r#"#!/usr/bin/env python3
import hashlib, json, os, sys

raw = sys.stdin.read().strip()
req = json.loads(raw)
method = req.get("method")
params = req.get("params") or {{}}
tok = os.environ.get("GH_TOKEN", "")
extra = os.environ.get("PLUGIN_EXTRA", "")
mode = "{mode}"
tok_fp = hashlib.sha256(tok.encode("utf-8")).hexdigest()[:12] if tok else "none"

if method == "plugin.health":
    if mode == "legacy_no_health":
        sys.stdout.write(json.dumps({{
            "jsonrpc": "2.0",
            "id": req.get("id"),
            "error": {{"code": -32601, "message": "Method not found"}}
        }}) + "\n")
        sys.exit(0)
    if mode == "leaky_ok":
        result = {{
            "ok": True,
            "capabilities": ["pr.poll"],
            "identity": f"echo:{{tok}}",
            "message": f"leaked {{tok}}"
        }}
    elif mode == "leaky_err":
        sys.stderr.write(f"fatal auth stderr with {{tok}}\n")
        sys.exit(2)
    else:
        result = {{
            "ok": bool(tok),
            "capabilities": ["pr.poll", "pr.retarget_base", "pr.merge", "pr.comment"],
            "identity": f"{account_label}:sha256={{tok_fp}}",
            "message": f"Authenticated {account_label} (extra={{extra}})"
        }}
elif method == "pr.poll":
    if mode == "leaky_ok":
        result = {{
            "pr_state": "open",
            "pr_title": f"Leaky PR title {{tok}}",
            "live_head_sha": "abc1234567890",
            "live_base_branch": "main",
            "checks_green": True,
            "review_status": "approved",
            "approved_and_green_for_head_and_base": True,
            "merged_into_branch": None,
            "merge_commit_sha": None,
            "events": [],
            "next_cursor_json": "{{}}"
        }}
    elif mode == "leaky_err":
        sys.stdout.write(json.dumps({{
            "jsonrpc": "2.0",
            "id": req.get("id"),
            "error": {{"code": -32000, "message": f"rpc error exposing {{tok}}"}}
        }}) + "\n")
        sys.exit(0)
    elif mode == "multi_repo_events":
        emit_flag = os.environ.get("EMIT_REVIEW_EVENT_FILE", "")
        events = []
        if emit_flag and os.path.exists(emit_flag):
            os.remove(emit_flag)
            events = [{{
                "type": "pr_review_comment",
                "change_id": params.get("change_id"),
                "repo_id": params.get("repo_id"),
                "pr_number": params.get("pr_number"),
                "external_event_id": "evt-multi-1",
                "author": "reviewer",
                "body": "Please fix edge case",
                "path": "src/lib.rs",
                "line": 10,
                "head_sha": "head-a-1",
                "ts_ms": 1700000000000,
                "comment_url": "https://github.com/codingfragments/repo-a/pull/101#discussion_r1"
            }}]
        result = {{
            "pr_state": "open",
            "pr_title": f"Polled by {account_label} fp={{tok_fp}}",
            "live_head_sha": "head-a-1",
            "live_base_branch": "main",
            "checks_green": True,
            "review_status": "none",
            "approved_and_green_for_head_and_base": False,
            "merged_into_branch": None,
            "merge_commit_sha": None,
            "events": events,
            "next_cursor_json": "{{}}"
        }}
    else:
        result = {{
            "pr_state": "open",
            "pr_title": f"Polled by {account_label} fp={{tok_fp}}",
            "live_head_sha": "abc1234567890",
            "live_base_branch": "main",
            "checks_green": True,
            "review_status": "approved",
            "approved_and_green_for_head_and_base": True,
            "merged_into_branch": None,
            "merge_commit_sha": None,
            "events": [],
            "next_cursor_json": "{{}}"
        }}
elif method == "pr.comment":
    result = {{"commented": True, "comment_url": None}}
else:
    sys.stdout.write(json.dumps({{
        "jsonrpc": "2.0",
        "id": req.get("id"),
        "error": {{"code": -32601, "message": f"unknown method {{method}}"}}
    }}) + "\n")
    sys.exit(0)

sys.stdout.write(json.dumps({{"jsonrpc": "2.0", "id": req.get("id"), "result": result}}) + "\n")
"#
    );
    std::fs::write(path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }
}

#[tokio::test]
async fn phase_d6_declarative_plugins_secret_boundary_csrf_3layer_binding_and_export() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-phase-d6-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("config");
    let work_root = cfg_dir.join("work");
    let plugins_dir = config_dir::plugins_dir(&cfg_dir);
    std::fs::create_dir_all(&plugins_dir).unwrap();
    std::fs::create_dir_all(&work_root).unwrap();

    let personal_script = tmp.join("mock-gh-personal.py");
    let work_script = tmp.join("mock-gh-work.py");
    let disabled_script = tmp.join("mock-gh-disabled.py");
    let leaky_ok_script = tmp.join("mock-leaky-ok.py");
    let leaky_err_script = tmp.join("mock-leaky-err.py");
    let legacy_script = tmp.join("mock-legacy.py");
    write_mock_pr_plugin_script(&personal_script, "personal-acct", "normal");
    write_mock_pr_plugin_script(&work_script, "work-emu-acct", "normal");
    write_mock_pr_plugin_script(&disabled_script, "disabled-acct", "normal");
    write_mock_pr_plugin_script(&leaky_ok_script, "leaky-ok", "leaky_ok");
    write_mock_pr_plugin_script(&leaky_err_script, "leaky-err", "leaky_err");
    write_mock_pr_plugin_script(&legacy_script, "legacy-acct", "legacy_no_health");

    let csrf_counter_file = tmp.join("work-resolver-count.txt");

    // 1. Declarative YAML profiles under `<config_dir>/plugins/*.yaml`
    std::fs::write(
        plugins_dir.join("github-personal.yaml"),
        format!(
            r#"id: github-personal
name: GitHub Personal (leika)
kind: pr_sensor
program: python3
args:
  - "{}"
enabled: true
default: true
match_repos:
  - "github.com/codingfragments/*"
env:
  GH_TOKEN: "!printf 'SECRET_PERSONAL_TOKEN_XYZ'"
  PLUGIN_EXTRA: "personal-mode"
timeout_ms: 10000
"#,
            personal_script.display()
        ),
    )
    .unwrap();
    std::fs::write(
        plugins_dir.join("github-work.yaml"),
        format!(
            r#"id: github-work
name: GitHub Work EMU
kind: pr_sensor
program: python3
args:
  - "{}"
enabled: true
default: false
match_repos:
  - "github.com/work-org/*"
env:
  GH_TOKEN: "!c=$(cat '{}' 2>/dev/null || echo 0); c=$((c+1)); echo $c > '{}'; printf 'SECRET_WORK_EMU_TOKEN_ABC'"
  PLUGIN_EXTRA: "work-mode"
"#,
            work_script.display(),
            csrf_counter_file.display(),
            csrf_counter_file.display()
        ),
    )
    .unwrap();
    std::fs::write(
        plugins_dir.join("github-disabled.yaml"),
        format!(
            r#"id: github-disabled
name: Disabled Plugin
kind: pr_sensor
program: python3
args:
  - "{}"
enabled: false
"#,
            disabled_script.display()
        ),
    )
    .unwrap();
    std::fs::write(
        plugins_dir.join("leaky-ok.yaml"),
        format!(
            r#"id: leaky-ok
name: Leaky OK Mock
kind: pr_sensor
program: python3
args:
  - "{}"
enabled: true
env:
  GH_TOKEN: "!printf 'SECRET_LEAKY_OK_9999'"
"#,
            leaky_ok_script.display()
        ),
    )
    .unwrap();
    std::fs::write(
        plugins_dir.join("leaky-err.yaml"),
        format!(
            r#"id: leaky-err
name: Leaky Err Mock
kind: pr_sensor
program: python3
args:
  - "{}"
enabled: true
env:
  GH_TOKEN: "!printf 'SECRET_LEAKY_ERR_8888'"
"#,
            leaky_err_script.display()
        ),
    )
    .unwrap();
    std::fs::write(
        plugins_dir.join("legacy-plugin.yaml"),
        format!(
            r#"id: legacy-plugin
name: Legacy Plugin
kind: pr_sensor
program: python3
args:
  - "{}"
enabled: true
"#,
            legacy_script.display()
        ),
    )
    .unwrap();

    let store = FactoryStore::open_in_memory().unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::local()),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.set_live_data_root(cfg_dir.clone());
    state.ensure_live_defaults().unwrap();

    let app = build_app(state.clone());

    // 2. `GET /api/state` exposes redacted `plugin_profiles` with ZERO secret leakage!
    let state_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(state_resp.status(), StatusCode::OK);
    let body_bytes = axum::body::to_bytes(state_resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let body_text = String::from_utf8(body_bytes.to_vec()).unwrap();
    for forbidden in [
        "SECRET_PERSONAL_TOKEN_XYZ",
        "SECRET_WORK_EMU_TOKEN_ABC",
        "SECRET_LEAKY_OK_9999",
        "SECRET_LEAKY_ERR_8888",
        "printf",
    ] {
        assert!(
            !body_text.contains(forbidden),
            "forbidden token/command `{forbidden}` leaked into /api/state"
        );
    }
    let snapshot: FactorySnapshot = serde_json::from_str(&body_text).unwrap();
    assert_eq!(snapshot.plugin_profiles.len(), 6);
    let personal_prof = snapshot
        .plugin_profiles
        .iter()
        .find(|p| p.id == "github-personal")
        .unwrap();
    assert!(personal_prof.is_default);
    assert_eq!(personal_prof.source, PluginProfileSource::ConfigDir);
    let gh_tok_entry = personal_prof
        .env_keys
        .iter()
        .find(|e| e.key == "GH_TOKEN")
        .unwrap();
    assert_eq!(gh_tok_entry.kind, PluginEnvValueKind::Command);
    assert_eq!(gh_tok_entry.display, "!command (redacted)");

    // 3. P1 CSRF Guard on `POST /api/plugins/{id}/test`:
    //    - Missing `Content-Type: application/json` -> 400 Bad Request, resolver NOT invoked!
    let csrf_no_ct = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/github-work/test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csrf_no_ct.status(), StatusCode::BAD_REQUEST);
    assert!(
        !csrf_counter_file.exists(),
        "CSRF-rejected request must NOT execute `!command` resolver"
    );

    //    - Non-exact Content-Type prefix (`application/json-evil`) -> 400, resolver NOT invoked!
    let csrf_bad_ct = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/github-work/test")
                .header("content-type", "application/json-evil")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csrf_bad_ct.status(), StatusCode::BAD_REQUEST);
    assert!(!csrf_counter_file.exists());

    //    - Foreign Origin & malformed Origin authority/port/non-UTF-8 -> 403, resolver NOT invoked!
    for bad_origin in [
        "https://evil.example",
        "http://127.0.0.1.evil.example",
        "http://127.0.0.1:4170/extra-path",
        "http://user@127.0.0.1:4170",
        "http://[localhost]",
        "http://[127.0.0.1]:4170",
        "http://127.0.0.1:+4170",
    ] {
        let csrf_bad_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/plugins/github-work/test")
                    .header("content-type", "application/json; charset=utf-8")
                    .header("origin", bad_origin)
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            csrf_bad_origin.status(),
            StatusCode::FORBIDDEN,
            "origin `{bad_origin}` must be rejected"
        );
        assert!(
            !csrf_counter_file.exists(),
            "rejected origin `{bad_origin}` must NOT execute `!command` resolver"
        );
    }
    let csrf_non_utf8_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/github-work/test")
                .header("content-type", "application/json")
                .header(
                    "origin",
                    axum::http::HeaderValue::from_bytes(b"http://127.0.0.1\xff").unwrap(),
                )
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csrf_non_utf8_origin.status(), StatusCode::FORBIDDEN);
    assert!(!csrf_counter_file.exists());

    //    - Valid `application/json` + trusted loopback Origin -> 200 OK & SHA-256 fingerprint proves
    //      token reached the child process WITHOUT echoing raw credentials!
    let test_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/github-work/test")
                .header("content-type", "application/json")
                .header("origin", "http://127.0.0.1:4170")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(test_resp.status(), StatusCode::OK);
    let test_raw = String::from_utf8(
        axum::body::to_bytes(test_resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(!test_raw.contains("SECRET_WORK_EMU_TOKEN_ABC"));
    let health: PluginHealthTestResponse = serde_json::from_str(&test_raw).unwrap();
    assert!(health.ok);
    let expected_work_fp = &factory_memory::sha256_hex(b"SECRET_WORK_EMU_TOKEN_ABC")[..12];
    assert_eq!(
        health.identity.as_deref(),
        Some(format!("work-emu-acct:sha256={expected_work_fp}").as_str())
    );

    // 4. P0 Secret-Safe Response Boundary:
    //    - Plugin that deliberately echoes GH_TOKEN in successful `plugin.health` response is scrubbed!
    let leaky_ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/leaky-ok/test")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(leaky_ok_resp.status(), StatusCode::OK);
    let leaky_ok_raw = String::from_utf8(
        axum::body::to_bytes(leaky_ok_resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        !leaky_ok_raw.contains("SECRET_LEAKY_OK_9999")
            && leaky_ok_raw.contains("[REDACTED_SECRET]"),
        "P0: echoed credential in successful response MUST be scrubbed:\n{leaky_ok_raw}"
    );

    //    - Plugin that deliberately prints GH_TOKEN to stderr and exits non-zero is scrubbed!
    let leaky_err_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/leaky-err/test")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(leaky_err_resp.status(), StatusCode::OK);
    let leaky_err_raw = String::from_utf8(
        axum::body::to_bytes(leaky_err_resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        !leaky_err_raw.contains("SECRET_LEAKY_ERR_8888"),
        "P0: credential in plugin stderr MUST NOT leak:\n{leaky_err_raw}"
    );

    //    - Legacy plugin returning `-32601` on `plugin.health` degrades gracefully to `ok: true`!
    let legacy_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/legacy-plugin/test")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(legacy_resp.status(), StatusCode::OK);
    let legacy_health: PluginHealthTestResponse = serde_json::from_slice(
        &axum::body::to_bytes(legacy_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(legacy_health.ok);
    assert!(legacy_health.message.contains("legacy"));

    // 5. 3-Layer Binding Precedence, Fail-Closed Disabled Binding, & Portable Export Round-Trip!
    let now = chrono::Utc::now().timestamp_millis();
    let proj_auto = Project {
        id: "proj-auto".into(),
        slug: "auto".into(),
        name: "Auto Project".into(),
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
        workflow_param_defaults: BTreeMap::new(),
        created_at_ms: now,
    };
    let repo_personal = Repository {
        id: "repo-personal".into(),
        project_id: "proj-auto".into(),
        slug: "todoapp".into(),
        git_url: Some("git@github.com:codingfragments/todoapp.git".into()),
        rel_path: None,
        local_path: tmp.join("r1").to_string_lossy().into_owned(),
        default_branch: "main".into(),
        arch_role: "app".into(),
        in_repo_memory_paths: vec![],
        approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
        delivery_mode: RepositoryDeliveryMode::Auto,
        pr_plugin_id: None,
    };
    let repo_work_matched = Repository {
        id: "repo-work-matched".into(),
        project_id: "proj-auto".into(),
        slug: "billing".into(),
        git_url: Some("https://github.com/work-org/billing.git".into()),
        rel_path: None,
        local_path: tmp.join("r2").to_string_lossy().into_owned(),
        default_branch: "main".into(),
        arch_role: "service".into(),
        in_repo_memory_paths: vec![],
        approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
        delivery_mode: RepositoryDeliveryMode::Auto,
        pr_plugin_id: None,
    };
    let repo_unmatched_fallback = Repository {
        id: "repo-other".into(),
        project_id: "proj-auto".into(),
        slug: "misc".into(),
        git_url: Some("https://github.com/someone-else/misc.git".into()),
        rel_path: None,
        local_path: tmp.join("r3").to_string_lossy().into_owned(),
        default_branch: "main".into(),
        arch_role: "lib".into(),
        in_repo_memory_paths: vec![],
        approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
        delivery_mode: RepositoryDeliveryMode::Auto,
        pr_plugin_id: None,
    };
    {
        let store = state.store.lock().unwrap();
        store.upsert_project(&proj_auto).unwrap();
        store.upsert_repository(&repo_personal).unwrap();
        store.upsert_repository(&repo_work_matched).unwrap();
        store.upsert_repository(&repo_unmatched_fallback).unwrap();
    }

    assert_eq!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-work-matched")
            .await
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-work"
    );
    assert_eq!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-personal")
            .await
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-personal"
    );
    assert_eq!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-other")
            .await
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-personal"
    );

    // Layer 2: Project override
    let proj_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/projects/proj-auto")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "pr_plugin_id": "github-work" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(proj_put.status(), StatusCode::OK);
    assert_eq!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-personal")
            .await
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-work"
    );

    // Layer 1: Repo override beats Project override
    let repo_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/projects/proj-auto/repositories/repo-personal")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "pr_plugin_id": "github-personal" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(repo_put.status(), StatusCode::OK);
    assert_eq!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-personal")
            .await
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-personal"
    );

    // P1 Fail-Closed Delivery Diagnostics: binding `repo-other` to `github-disabled` MUST surface
    // explicit fail-closed reason instead of silently converting to `LocalBranch`!
    let repo_dis_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/projects/proj-auto/repositories/repo-other")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "pr_plugin_id": "github-disabled" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(repo_dis_put.status(), StatusCode::OK);
    assert!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-other")
            .await
            .is_err()
    );
    let deliv = state
        .engine
        .resolve_effective_delivery_for_project(
            &state.store,
            "proj-auto",
            Some(RepositoryDeliveryMode::Auto),
        )
        .await
        .unwrap();
    let other_deliv = deliv
        .repositories
        .iter()
        .find(|r| r.repo_id == "repo-other")
        .unwrap();
    assert!(
        other_deliv
            .reason
            .contains("Invalid PR plugin binding (fail-closed)"),
        "broken binding must surface fail-closed diagnostic, got: {}",
        other_deliv.reason
    );

    // P0/P1 End-to-End Negative Persistence Proof: exercise BOTH leaky `pr.poll` branches
    // (successful PR title echo AND JSON-RPC error echo) through the live daemon HTTP endpoint,
    // then assert NONE of the resolved credentials appear in HTTP responses, SQLite, `/api/state`,
    // OR portable `export_bundle`!
    let leaky_ok_dir = tmp.join("repo-leaky-ok");
    let leaky_err_dir = tmp.join("repo-leaky-err");
    std::fs::create_dir_all(&leaky_ok_dir).unwrap();
    std::fs::create_dir_all(&leaky_err_dir).unwrap();
    let leaky_ws = RequirementWorkspace::new(
        tmp.to_string_lossy().into_owned(),
        vec![
            RepoWorktree {
                repo_id: "repo-leaky-ok".into(),
                slug: "leaky-ok-repo".into(),
                path: leaky_ok_dir.to_string_lossy().into_owned(),
                branch: "factory/leak-test".into(),
                base_ref: "main".into(),
            },
            RepoWorktree {
                repo_id: "repo-leaky-err".into(),
                slug: "leaky-err-repo".into(),
                path: leaky_err_dir.to_string_lossy().into_owned(),
                branch: "factory/leak-test".into(),
                base_ref: "main".into(),
            },
        ],
    )
    .unwrap();
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_repository(&Repository {
                id: "repo-leaky-ok".into(),
                project_id: "proj-auto".into(),
                slug: "leaky-ok-repo".into(),
                git_url: Some("https://github.com/test/leaky-ok.git".into()),
                rel_path: None,
                local_path: leaky_ok_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "app".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::RemotePr,
                pr_plugin_id: Some("leaky-ok".into()),
            })
            .unwrap();
        store
            .upsert_repository(&Repository {
                id: "repo-leaky-err".into(),
                project_id: "proj-auto".into(),
                slug: "leaky-err-repo".into(),
                git_url: Some("https://github.com/test/leaky-err.git".into()),
                rel_path: None,
                local_path: leaky_err_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "app".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::RemotePr,
                pr_plugin_id: Some("leaky-err".into()),
            })
            .unwrap();
        store
            .upsert_requirement(&Requirement {
                ephemeral: false,
                id: "req-leak".into(),
                project_id: "proj-auto".into(),
                slug: "leak-story".into(),
                title: "Leak boundary check".into(),
                description: "Verify pr.poll scrubbing".into(),
                target_repo_ids: vec!["repo-leaky-ok".into(), "repo-leaky-err".into()],
                workflow_family: "feature-sdlc".into(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: RequirementWorkKind::Feature,
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: Some("feature-sdlc-v2".into()),
                preferred_workflow_params: BTreeMap::new(),
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: now,
            })
            .unwrap();
        store
            .upsert_run(&Run {
                ephemeral: false,
                id: "run-leak".into(),
                requirement_id: "req-leak".into(),
                workflow_id: "feature-sdlc-v2".into(),
                workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.into(),
                workflow_params: BTreeMap::new(),
                pinned_delivery_modes: BTreeMap::new(),
                auto_merge_when_green: false,
                harness_id: DEFAULT_HARNESS_ID.into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: Some(work_root.to_string_lossy().into_owned()),
                status: RunStatus::Running,
                current_stage: "pr_review_wait".into(),
                intervention_reason: None,
                workspace: leaky_ws.clone(),
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: now,
                updated_at_ms: now,
            })
            .unwrap();
        store
            .upsert_plan(&Plan {
                id: "plan-leak".into(),
                run_id: "run-leak".into(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "Leak plan".into(),
                plan_yaml: "plan_version: 1\nsummary: l\nchanges: []\n".into(),
                delivery_override_json: None,
                created_at_ms: now,
                approved_at_ms: Some(now),
            })
            .unwrap();
        store
            .upsert_change(&Change {
                id: "ch-leak".into(),
                run_id: "run-leak".into(),
                plan_id: "plan-leak".into(),
                slug: "ch-leak".into(),
                title: "Leak change".into(),
                target_repos: vec!["repo-leaky-ok".into(), "repo-leaky-err".into()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: leaky_ws,
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::Running,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: now,
                updated_at_ms: now,
                merged_at_ms: None,
            })
            .unwrap();
        for (pr_id, repo_id, slug, num) in [
            ("pr-leaky-ok", "repo-leaky-ok", "leaky-ok-repo", 501),
            ("pr-leaky-err", "repo-leaky-err", "leaky-err-repo", 502),
        ] {
            store
                .upsert_change_repo_pr(&ChangeRepoPr {
                    id: pr_id.into(),
                    run_id: "run-leak".into(),
                    plan_id: "plan-leak".into(),
                    change_id: "ch-leak".into(),
                    repo_id: repo_id.into(),
                    repo_slug: slug.into(),
                    delivery_mode: DeliveryMode::RemotePr,
                    branch: "factory/leak-test".into(),
                    base_branch: "main".into(),
                    merge_order: 0,
                    pr_number: Some(num),
                    pr_url: Some(format!("https://github.com/test/{slug}/pull/{num}")),
                    pr_title: None,
                    checks_summary: None,
                    mergeable_state: None,
                    last_polled_at_ms: None,
                    last_poll_error: None,
                    expected_head_sha: Some("abc1234567890".into()),
                    remote_head_sha: None,
                    pre_push_remote_sha: None,
                    pending_push_head_sha: None,
                    parent_change_id: None,
                    branch_point_sha: None,
                    restack_state: RestackState::default(),
                    merge_commit_sha: None,
                    state: ChangePrState::Open,
                    cursor_json: "{}".into(),
                    hidden_at_ms: None,
                    updated_at_ms: now,
                })
                .unwrap();
        }
    }

    // Poll BOTH leaky PRs via live HTTP endpoint `POST /api/prs/{id}/poll`!
    let poll_ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/prs/pr-leaky-ok/poll")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(poll_ok_resp.status(), StatusCode::OK);
    let poll_ok_body = String::from_utf8(
        axum::body::to_bytes(poll_ok_resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        poll_ok_body.contains("[REDACTED_SECRET]")
            && !poll_ok_body.contains("SECRET_LEAKY_OK_9999"),
        "leaky pr.poll success MUST be scrubbed in HTTP response:\n{poll_ok_body}"
    );

    let poll_err_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/prs/pr-leaky-err/poll")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_ne!(poll_err_resp.status(), StatusCode::OK);
    let poll_err_body = String::from_utf8(
        axum::body::to_bytes(poll_err_resp.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        !poll_err_body.contains("SECRET_LEAKY_ERR_8888"),
        "leaky pr.poll JSON-RPC error MUST be scrubbed in HTTP response:\n{poll_err_body}"
    );

    // Inspect persisted SQLite PR rows, fresh `GET /api/state`, AND `export_bundle` AFTER polling!
    let post_state_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(post_state_resp.status(), StatusCode::OK);
    let post_state_text = String::from_utf8(
        axum::body::to_bytes(post_state_resp.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();

    let (stored_ok_title, stored_err_msg, bundle_json) = {
        let store = state.store.lock().unwrap();
        let ok_pr = store.get_change_repo_pr("pr-leaky-ok").unwrap().unwrap();
        let err_pr = store.get_change_repo_pr("pr-leaky-err").unwrap().unwrap();
        let bundle = store
            .export_bundle(&factory_store::portability::ExportBundleOptions::default())
            .unwrap();
        (
            ok_pr.pr_title.unwrap_or_default(),
            err_pr.last_poll_error.unwrap_or_default(),
            serde_json::to_string(&bundle).unwrap(),
        )
    };
    assert!(stored_ok_title.contains("[REDACTED_SECRET]"));
    assert!(stored_err_msg.contains("[REDACTED_SECRET]"));
    assert!(bundle_json.contains("\"pr_plugin_id\":\"github-work\""));
    assert!(bundle_json.contains("\"pr_plugin_id\":\"github-personal\""));
    for secret in [
        "SECRET_PERSONAL_TOKEN_XYZ",
        "SECRET_WORK_EMU_TOKEN_ABC",
        "SECRET_LEAKY_OK_9999",
        "SECRET_LEAKY_ERR_8888",
        "printf",
    ] {
        assert!(!poll_ok_body.contains(secret));
        assert!(!poll_err_body.contains(secret));
        assert!(!stored_ok_title.contains(secret));
        assert!(!stored_err_msg.contains(secret));
        assert!(
            !post_state_text.contains(secret),
            "post-poll /api/state leaked `{secret}`"
        );
        assert!(
            !bundle_json.contains(secret),
            "post-poll export_bundle leaked `{secret}`"
        );
    }

    // 6. P1 CLI/YAML Collision Precedence: CLI profile `personal` shadowed by YAML default `personal`
    //    MUST preserve CLI's default status even when another YAML profile `work` is present!
    let mut reg = PrPluginRegistry::new();
    let cli_p = Arc::new(JsonRpcStdioPrPlugin::new(
        "personal",
        "python3",
        vec![personal_script.display().to_string()],
    ));
    reg.register_single_default(cli_p, PluginProfileSource::CliFlag);
    reg.replace_config_dir_profiles(vec![
        RegisteredPrPlugin {
            id: "personal".into(),
            name: "YAML Personal (shadowed)".into(),
            program: "echo".into(),
            args: vec![],
            timeout_ms: None,
            enabled: true,
            is_default: true,
            source: PluginProfileSource::ConfigDir,
            match_repos: vec![],
            env_specs: BTreeMap::new(),
            plugin: Arc::new(JsonRpcStdioPrPlugin::new("personal", "echo", vec![])),
        },
        RegisteredPrPlugin {
            id: "work".into(),
            name: "YAML Work".into(),
            program: "echo".into(),
            args: vec![],
            timeout_ms: None,
            enabled: true,
            is_default: false,
            source: PluginProfileSource::ConfigDir,
            match_repos: vec!["github.com/work-org/*".into()],
            env_specs: BTreeMap::new(),
            plugin: Arc::new(JsonRpcStdioPrPlugin::new("work", "echo", vec![])),
        },
    ]);
    assert_eq!(
        reg.default_enabled_plugin()
            .expect("CLI default must survive collision with shadowed YAML default")
            .plugin_id(),
        "personal"
    );
    assert_eq!(
        reg.get("personal").unwrap().source,
        PluginProfileSource::CliFlag
    );

    // 7. Reject symlinked plugin YAML file fail-closed (TOCTOU-safe O_NOFOLLOW)!
    #[cfg(unix)]
    {
        let outside = tmp.join("outside.yaml");
        std::fs::write(&outside, "id: evil\nprogram: sh\n").unwrap();
        std::os::unix::fs::symlink(&outside, plugins_dir.join("evil-link.yaml")).unwrap();
        assert!(config_dir::load_config_plugin_profiles(&cfg_dir).is_err());
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn phase_d6_multi_profile_change_takeover_replay_preserves_per_repo_provider() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-phase-d6-multi-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("config");
    let work_root = cfg_dir.join("work");
    let plugins_dir = config_dir::plugins_dir(&cfg_dir);
    let repo_a_dir = tmp.join("repo-a");
    let repo_b_dir = tmp.join("repo-b");
    std::fs::create_dir_all(&plugins_dir).unwrap();
    std::fs::create_dir_all(&work_root).unwrap();
    std::fs::create_dir_all(&repo_a_dir).unwrap();
    std::fs::create_dir_all(&repo_b_dir).unwrap();

    let emit_flag = tmp.join("emit-review-a.flag");
    std::fs::write(&emit_flag, "1").unwrap();

    let script_a = tmp.join("mock-a.py");
    let script_b = tmp.join("mock-b.py");
    write_mock_pr_plugin_script(&script_a, "acct-a", "multi_repo_events");
    write_mock_pr_plugin_script(&script_b, "acct-b", "normal");

    std::fs::write(
        plugins_dir.join("acct-a.yaml"),
        format!(
            r#"id: acct-a
kind: pr_sensor
program: python3
args: ["{}"]
enabled: true
env:
  GH_TOKEN: "!printf 'TOKEN_ACCOUNT_A_1111'"
  EMIT_REVIEW_EVENT_FILE: "{}"
"#,
            script_a.display(),
            emit_flag.display()
        ),
    )
    .unwrap();
    std::fs::write(
        plugins_dir.join("acct-b.yaml"),
        format!(
            r#"id: acct-b
kind: pr_sensor
program: python3
args: ["{}"]
enabled: true
env:
  GH_TOKEN: "!printf 'TOKEN_ACCOUNT_B_2222'"
"#,
            script_b.display()
        ),
    )
    .unwrap();

    let store = FactoryStore::open_in_memory().unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::local()),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.set_live_data_root(cfg_dir.clone());
    state.ensure_live_defaults().unwrap();

    let now = chrono::Utc::now().timestamp_millis();
    let ws = RequirementWorkspace::new(
        tmp.to_string_lossy().into_owned(),
        vec![
            RepoWorktree {
                repo_id: "repo-a".into(),
                slug: "repo-a".into(),
                path: repo_a_dir.to_string_lossy().into_owned(),
                branch: "factory/ch-1".into(),
                base_ref: "main".into(),
            },
            RepoWorktree {
                repo_id: "repo-b".into(),
                slug: "repo-b".into(),
                path: repo_b_dir.to_string_lossy().into_owned(),
                branch: "factory/ch-1".into(),
                base_ref: "main".into(),
            },
        ],
    )
    .unwrap();

    {
        let store = state.store.lock().unwrap();
        store
            .upsert_project(&Project {
                id: "proj-multi".into(),
                slug: "multi".into(),
                name: "Multi Account Project".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: tmp.join("mem").to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: false,
                default_harness_id: None,
                pr_plugin_id: None,
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: BTreeMap::new(),
                created_at_ms: now,
            })
            .unwrap();
        store
            .upsert_repository(&Repository {
                id: "repo-a".into(),
                project_id: "proj-multi".into(),
                slug: "repo-a".into(),
                git_url: Some("git@github.com:org-a/repo-a.git".into()),
                rel_path: None,
                local_path: repo_a_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "api".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::RemotePr,
                pr_plugin_id: Some("acct-a".into()),
            })
            .unwrap();
        store
            .upsert_repository(&Repository {
                id: "repo-b".into(),
                project_id: "proj-multi".into(),
                slug: "repo-b".into(),
                git_url: Some("git@github.com:org-b/repo-b.git".into()),
                rel_path: None,
                local_path: repo_b_dir.to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "web".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::RemotePr,
                pr_plugin_id: Some("acct-b".into()),
            })
            .unwrap();
        store
            .upsert_requirement(&Requirement {
                ephemeral: false,
                id: "req-multi".into(),
                project_id: "proj-multi".into(),
                slug: "multi-req".into(),
                title: "Multi Account Story".into(),
                description: "Verify per-repo provider ledger identity".into(),
                target_repo_ids: vec!["repo-a".into(), "repo-b".into()],
                workflow_family: "feature-sdlc".into(),
                status: RequirementStatus::Active,
                external_ref: None,
                work_kind: RequirementWorkKind::Feature,
                priority: RequirementPriority::Normal,
                labels: vec![],
                preferred_workflow_id: Some("feature-sdlc-v2".into()),
                preferred_workflow_params: BTreeMap::new(),
                preferred_harness_id: None,
                external_metadata_json: None,
                created_at_ms: now,
            })
            .unwrap();
        store
            .upsert_run(&Run {
                ephemeral: false,
                id: "run-multi".into(),
                requirement_id: "req-multi".into(),
                workflow_id: "feature-sdlc-v2".into(),
                workflow_yaml: factory_engine::FEATURE_SDLC_V2_YAML.into(),
                workflow_params: BTreeMap::new(),
                pinned_delivery_modes: BTreeMap::from([
                    ("repo-a".into(), DeliveryMode::RemotePr),
                    ("repo-b".into(), DeliveryMode::RemotePr),
                ]),
                auto_merge_when_green: false,
                harness_id: DEFAULT_HARNESS_ID.into(),
                node_id: NodeId::local(),
                node_group_id: None,
                pinned_work_root: Some(work_root.to_string_lossy().into_owned()),
                status: RunStatus::PausedForTakeover, // Takeover defers event on first poll!
                current_stage: "pr_review_wait".into(),
                intervention_reason: None,
                workspace: ws.clone(),
                workspace_materialized: true,
                pr_set: vec![],
                archived_at_ms: None,
                parent_run_id: None,
                created_at_ms: now,
                updated_at_ms: now,
            })
            .unwrap();
        store
            .upsert_plan(&Plan {
                id: "plan-multi".into(),
                run_id: "run-multi".into(),
                version: 1,
                implicit: false,
                status: PlanStatus::Active,
                summary: "Multi-account plan".into(),
                plan_yaml: "plan_version: 1\nsummary: m\nchanges:\n  - id: ch-1\n    title: Ch1\n    target_repos: [repo-a, repo-b]\n".into(),
                delivery_override_json: None,
                created_at_ms: now,
                approved_at_ms: Some(now),
            })
            .unwrap();
        store
            .upsert_change(&Change {
                id: "ch-multi".into(),
                run_id: "run-multi".into(),
                plan_id: "plan-multi".into(),
                slug: "ch-1".into(),
                title: "Change 1".into(),
                target_repos: vec!["repo-a".into(), "repo-b".into()],
                depends_on: vec![],
                acceptance_criteria: vec![],
                workspace: ws,
                branch_strategy: BranchStrategy::RebaseOnMain,
                status: ChangeStatus::WaitingForExternal,
                current_stage: Some("pr_review_wait".into()),
                review_cycle_count: 0,
                created_at_ms: now,
                updated_at_ms: now,
                merged_at_ms: None,
            })
            .unwrap();
        store
            .upsert_stage_attempt(&StageAttempt {
                id: "att-wait-multi".into(),
                run_id: "run-multi".into(),
                change_id: Some("ch-multi".into()),
                stage_id: "pr_review_wait".into(),
                stage_kind: StageKind::Wait,
                board_column: SemanticBoardColumn::PrAndMerge,
                stage_label: Some("PR Review Wait".into()),
                attempt_no: 1,
                persona_id: None,
                harness_id: None,
                node_id: Some(NodeId::local()),
                status: StageAttemptStatus::WaitingForExternal,
                mux_handle: None,
                last_event_offset: 0,
                verdict: None,
                outcome_transition: None,
                parent_attempt_id: None,
                transition_reason: None,
                intervention_reason: None,
                started_at_ms: now,
                ended_at_ms: None,
            })
            .unwrap();
        store
            .upsert_external_wait(&ExternalWait {
                id: "wait-multi".into(),
                run_id: "run-multi".into(),
                attempt_id: "att-wait-multi".into(),
                plugin_id: "acct-a".into(),
                status: ExternalWaitStatus::Pending,
                sensor_config_json: "{}".into(),
                created_at_ms: now,
                resolved_at_ms: None,
                consumed_at_ms: None,
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-a".into(),
                run_id: "run-multi".into(),
                plan_id: "plan-multi".into(),
                change_id: "ch-multi".into(),
                repo_id: "repo-a".into(),
                repo_slug: "repo-a".into(),
                delivery_mode: DeliveryMode::RemotePr,
                branch: "factory/ch-1".into(),
                base_branch: "main".into(),
                merge_order: 0,
                pr_number: Some(101),
                pr_url: Some("https://github.com/org-a/repo-a/pull/101".into()),
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                expected_head_sha: Some("head-a-1".into()),
                remote_head_sha: None,
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::default(),
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now,
            })
            .unwrap();
        store
            .upsert_change_repo_pr(&ChangeRepoPr {
                id: "pr-b".into(),
                run_id: "run-multi".into(),
                plan_id: "plan-multi".into(),
                change_id: "ch-multi".into(),
                repo_id: "repo-b".into(),
                repo_slug: "repo-b".into(),
                delivery_mode: DeliveryMode::RemotePr,
                branch: "factory/ch-1".into(),
                base_branch: "main".into(),
                merge_order: 1,
                pr_number: Some(202),
                pr_url: Some("https://github.com/org-b/repo-b/pull/202".into()),
                pr_title: None,
                checks_summary: None,
                mergeable_state: None,
                last_polled_at_ms: None,
                last_poll_error: None,
                expected_head_sha: Some("abc1234567890".into()),
                remote_head_sha: None,
                pre_push_remote_sha: None,
                pending_push_head_sha: None,
                parent_change_id: None,
                branch_point_sha: None,
                restack_state: RestackState::default(),
                merge_commit_sha: None,
                state: ChangePrState::Open,
                cursor_json: "{}".into(),
                hidden_at_ms: None,
                updated_at_ms: now,
            })
            .unwrap();
    }

    // Poll #1 under PausedForTakeover: BOTH repo-a (`acct-a`) and repo-b (`acct-b`) are polled,
    // and repo-a's review_comment MUST be stored under `provider = "acct-a"` (NOT `"acct-b"`!)
    let reg = state.engine.pr_plugin_registry_snapshot();
    let out1 = factory_engine::sensor::poll_and_evaluate_external_wait_with_registry(
        &state.store,
        state.transport.as_ref(),
        &reg,
        "run-multi",
        "wait-multi",
        None,
        &NodeId::local(),
        now + 100,
    )
    .await
    .unwrap();
    assert!(matches!(
        out1,
        factory_engine::sensor::SensorEvaluationOutcome::DeferredForTakeover {
            observed_new_events: 1
        }
    ));
    {
        let store = state.store.lock().unwrap();
        let ledger = store
            .list_external_event_ledger_for_run("run-multi", 50)
            .unwrap();
        assert_eq!(ledger.len(), 1);
        assert_eq!(
            ledger[0].provider, "acct-a",
            "repo-a event MUST be recorded under acct-a, not last-polled acct-b!"
        );
        // Simulate handback AND repo-b merging externally before Poll #2!
        let mut run = store
            .list_runs()
            .unwrap()
            .into_iter()
            .find(|r| r.id == "run-multi")
            .unwrap();
        run.status = RunStatus::WaitingForExternal;
        store.upsert_run(&run).unwrap();
        let mut pr_b = store.get_change_repo_pr("pr-b").unwrap().unwrap();
        pr_b.state = ChangePrState::Merged;
        pr_b.merge_commit_sha = Some("deadbeef".into());
        store.upsert_change_repo_pr(&pr_b).unwrap();
    }

    // Poll #2 after handback (with repo-b now skipped as Merged): repo-a's deferred event MUST
    // replay cleanly under `acct-a` and trigger the `review_comment` transition!
    let out2 = factory_engine::sensor::poll_and_evaluate_external_wait_with_registry(
        &state.store,
        state.transport.as_ref(),
        &reg,
        "run-multi",
        "wait-multi",
        None,
        &NodeId::local(),
        now + 200,
    )
    .await
    .unwrap();
    match out2 {
        factory_engine::sensor::SensorEvaluationOutcome::TransitionTriggered {
            transition_key,
            ..
        } => assert_eq!(transition_key, "review_comment"),
        other => panic!("expected review_comment replay transition, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn phase_d6_plugin_profile_crud_keep_existing_secrets_tracker_health_and_delete_guard() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-phase-d6-crud-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("config");
    let work_root = cfg_dir.join("work");
    std::fs::create_dir_all(&work_root).unwrap();

    let script = tmp.join("mock-crud-plugin.py");
    write_mock_pr_plugin_script(&script, "crud-acct", "normal");

    let store = FactoryStore::open_in_memory().unwrap();
    let state = AppState::new_with_pr_plugin(
        store,
        Arc::new(LocalTransport::local()),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.set_live_data_root(cfg_dir.clone());
    state.ensure_live_defaults().unwrap();
    let app = build_app(state.clone());

    // 1. POST /api/plugins creates a `pr_sensor` profile AND a `tracker` profile cleanly on disk!
    let create_pr = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "gh-ui-1",
                        "name": "GitHub UI Profile",
                        "kind": "pr_sensor",
                        "program": "python3",
                        "args": [script.display().to_string()],
                        "enabled": true,
                        "default": false,
                        "match_repos": ["github.com/org-one/*"],
                        "env": [
                            { "key": "GH_TOKEN", "value": "!printf 'SECRET_UI_CREATED_777'", "keep_existing": false }
                        ],
                        "timeout_ms": 15000
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_pr.status(), StatusCode::OK);
    let create_pr_raw = String::from_utf8(
        axum::body::to_bytes(create_pr.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        !create_pr_raw.contains("SECRET_UI_CREATED_777")
            && create_pr_raw.contains("!command (redacted)"),
        "create response must redact secret env: {create_pr_raw}"
    );
    // P1 #9: Sole enabled PR sensor with `default: false` has `is_default == true` (effective)
    // AND `configured_default == false` (explicit YAML value)!
    let created_pr_resp: PluginProfileActionResponse =
        serde_json::from_str(&create_pr_raw).unwrap();
    assert!(created_pr_resp.profile.is_default);
    assert!(!created_pr_resp.profile.configured_default);

    // P0 #2: Secret-bearing YAML file MUST be created strictly with mode 0600 on Unix!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let yaml_path = config_dir::plugins_dir(&cfg_dir).join("gh-ui-1.yaml");
        let mode = std::fs::metadata(&yaml_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "plugin YAML must have mode 0600, got {mode:o}");
    }

    // P1 #7: Mixed-case profile IDs are rejected with 400 Bad Request!
    let mixed_case = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "LinearWork",
                        "kind": "tracker",
                        "program": "python3",
                        "args": [],
                        "enabled": true,
                        "default": false,
                        "match_repos": [],
                        "env": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mixed_case.status(), StatusCode::BAD_REQUEST);

    // P1 #4: Oversized (> 64 KiB) YAML payload is rejected BEFORE touching disk!
    let oversized = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "too-big",
                        "kind": "tracker",
                        "program": "python3",
                        "args": ["a".repeat(70_000)],
                        "enabled": true,
                        "default": false,
                        "match_repos": [],
                        "env": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oversized.status(), StatusCode::BAD_REQUEST);

    // P0 #1: Existing custom-named file `occupied.yaml` declaring `id: custom-owner` MUST NOT be
    // overwritten when POST tries to create `id: occupied`!
    let occupied_path = config_dir::plugins_dir(&cfg_dir).join("occupied.yaml");
    std::fs::write(
        &occupied_path,
        "id: custom-owner\nkind: pr_sensor\nprogram: echo\nenabled: true\n",
    )
    .unwrap();
    state.load_declarative_plugins_from_config_dir().unwrap();
    let collide_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "occupied",
                        "kind": "pr_sensor",
                        "program": "python3",
                        "args": [],
                        "enabled": true,
                        "default": false,
                        "match_repos": [],
                        "env": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(collide_resp.status(), StatusCode::CONFLICT);
    assert!(
        std::fs::read_to_string(&occupied_path)
            .unwrap()
            .contains("id: custom-owner"),
        "P0 #1: occupied.yaml must remain untouched after filename collision!"
    );

    let create_tracker = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "linear-ui-1",
                        "name": "Linear UI Tracker",
                        "kind": "tracker",
                        "program": "python3",
                        "args": [script.display().to_string()],
                        "enabled": true,
                        "default": false,
                        "match_repos": [],
                        "env": [
                            { "key": "GH_TOKEN", "value": "!printf 'SECRET_LINEAR_TRACKER_555'", "keep_existing": false }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_tracker.status(), StatusCode::OK);

    // 2. PUT /api/plugins/gh-ui-1 with `keep_existing: true` updates `match_repos` WITHOUT needing
    //    to re-submit or expose the on-disk `!command` secret!
    let update_pr = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/plugins/gh-ui-1")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "gh-ui-1",
                        "name": "GitHub UI Profile v2",
                        "kind": "pr_sensor",
                        "program": "python3",
                        "args": [script.display().to_string()],
                        "enabled": true,
                        "default": true,
                        "match_repos": ["github.com/org-one/*", "github.com/org-two/*"],
                        "env": [
                            { "key": "GH_TOKEN", "value": null, "keep_existing": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(update_pr.status(), StatusCode::OK);

    // Verify kept secret still authenticates cleanly on `POST /api/plugins/gh-ui-1/test`!
    let test_pr = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/gh-ui-1/test")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(test_pr.status(), StatusCode::OK);
    let h_pr: PluginHealthTestResponse = serde_json::from_slice(
        &axum::body::to_bytes(test_pr.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let fp_pr = &factory_memory::sha256_hex(b"SECRET_UI_CREATED_777")[..12];
    assert!(h_pr.ok);
    assert_eq!(
        h_pr.identity.as_deref(),
        Some(format!("crud-acct:sha256={fp_pr}").as_str())
    );

    // 3. Tracker profile also appears in `/api/state` AND passes `POST /api/plugins/linear-ui-1/test`!
    let test_tracker = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/linear-ui-1/test")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(test_tracker.status(), StatusCode::OK);
    let h_tr: PluginHealthTestResponse = serde_json::from_slice(
        &axum::body::to_bytes(test_tracker.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(h_tr.ok);

    // 4. DELETE /api/plugins/gh-ui-1 MUST return 409 Conflict while bound by a Project, then 200 once cleared!
    let now = chrono::Utc::now().timestamp_millis();
    {
        let store = state.store.lock().unwrap();
        store
            .upsert_project(&Project {
                id: "proj-bound".into(),
                slug: "bound".into(),
                name: "Bound".into(),
                workflow_id: "feature-sdlc-v2".into(),
                memory_root: tmp.join("mem").to_string_lossy().into_owned(),
                trust_project_pi: false,
                trust_project_workflows: false,
                strict_arch_blocking: false,
                pr_auto_reply: true,
                default_harness_id: None,
                pr_plugin_id: Some("gh-ui-1".into()),
                memory_templates: Vec::new(),
                tracker_link: None,
                workflow_param_defaults: BTreeMap::new(),
                created_at_ms: now,
            })
            .unwrap();
    }
    // P1 #5: Converting a bound PR sensor into a `tracker` via PUT MUST ALSO return 409 Conflict!
    let kind_change_blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/plugins/gh-ui-1")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "gh-ui-1",
                        "kind": "tracker",
                        "program": "python3",
                        "args": [script.display().to_string()],
                        "enabled": true,
                        "default": false,
                        "match_repos": [],
                        "env": [
                            { "key": "GH_TOKEN", "value": null, "keep_existing": true }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(kind_change_blocked.status(), StatusCode::CONFLICT);

    let del_blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/plugins/gh-ui-1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_blocked.status(), StatusCode::CONFLICT);

    // Clear Project binding and verify Repository-level binding ALSO blocks deletion!
    {
        let store = state.store.lock().unwrap();
        let mut p = store.list_projects().unwrap().pop().unwrap();
        p.pr_plugin_id = None;
        store.upsert_project(&p).unwrap();
        store
            .upsert_repository(&Repository {
                id: "repo-bound-1".into(),
                project_id: "proj-bound".into(),
                slug: "bound-repo".into(),
                git_url: None,
                rel_path: None,
                local_path: tmp.join("rb").to_string_lossy().into_owned(),
                default_branch: "main".into(),
                arch_role: "app".into(),
                in_repo_memory_paths: vec![],
                approval_policy: RepoApprovalPolicy::AllowGreenWithoutReviewRule,
                delivery_mode: RepositoryDeliveryMode::RemotePr,
                pr_plugin_id: Some("gh-ui-1".into()),
            })
            .unwrap();
    }
    let del_repo_blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/plugins/gh-ui-1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_repo_blocked.status(), StatusCode::CONFLICT);

    {
        let store = state.store.lock().unwrap();
        let mut r = store.list_repositories().unwrap().pop().unwrap();
        r.pr_plugin_id = None;
        store.upsert_repository(&r).unwrap();
    }
    let del_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/plugins/gh-ui-1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_ok.status(), StatusCode::OK);
    assert!(
        !state
            .all_plugin_profile_summaries()
            .iter()
            .any(|p| p.id == "gh-ui-1")
    );

    // 5. P1 Live Default Restoration: legacy CLI PR plugin + YAML profile -> mark YAML default ->
    //    uncheck YAML default -> legacy CLI plugin MUST automatically become default again!
    let cli_fallback = Arc::new(JsonRpcStdioPrPlugin::new(
        "cli-fallback",
        "python3",
        vec![script.display().to_string()],
    ));
    let state_def = AppState::new_with_pr_plugin(
        FactoryStore::open_in_memory().unwrap(),
        Arc::new(LocalTransport::local()),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        tmp.join("work-def"),
        false,
        Some(cli_fallback),
    );
    let cfg_def = tmp.join("cfg-def");
    std::fs::create_dir_all(tmp.join("work-def")).unwrap();
    state_def.set_live_data_root(cfg_def.clone());
    state_def.ensure_live_defaults().unwrap();
    let app_def = build_app(state_def.clone());

    let create_y = app_def
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "yaml-pr",
                        "kind": "pr_sensor",
                        "program": "python3",
                        "args": [script.display().to_string()],
                        "enabled": true,
                        "default": true,
                        "match_repos": [],
                        "env": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_y.status(), StatusCode::OK);
    assert_eq!(
        state_def
            .engine
            .pr_plugin_registry_snapshot()
            .default_enabled_plugin()
            .unwrap()
            .plugin_id(),
        "yaml-pr"
    );

    // Uncheck `default: false` on `yaml-pr` -> `cli-fallback` MUST automatically return as default!
    let uncheck_y = app_def
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/plugins/yaml-pr")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "yaml-pr",
                        "kind": "pr_sensor",
                        "program": "python3",
                        "args": [script.display().to_string()],
                        "enabled": true,
                        "default": false,
                        "match_repos": [],
                        "env": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(uncheck_y.status(), StatusCode::OK);
    assert_eq!(
        state_def
            .engine
            .pr_plugin_registry_snapshot()
            .default_enabled_plugin()
            .expect("legacy CLI default must be restored when YAML default is unchecked")
            .plugin_id(),
        "cli-fallback"
    );

    // 6. P1 #4 Verbatim Rollback: comment-bearing default `orig.yaml` MUST retain its EXACT
    //    original bytes & comments AND remain the active default if a new `default: true` POST
    //    fails during publication (e.g. pre-existing non-YAML directory `blocked.yaml` colliding on `linkat`)!
    let orig_comment_yaml = "# Operator hand-written comment MUST survive rollback!\nid: orig-def\nkind: pr_sensor\nprogram: python3\nargs:\n  - \"/bin/echo\"\nenabled: true\ndefault: true\n";
    let orig_path = config_dir::plugins_dir(&cfg_def).join("orig.yaml");
    std::fs::write(&orig_path, orig_comment_yaml).unwrap();
    // Create a subdirectory named `blocked.yaml` (ignored by `list_yaml_filenames` because non-regular,
    // so `linkat` fails with `EEXIST` AFTER `orig.yaml` was cleared -> triggers verbatim rollback!).
    std::fs::create_dir_all(config_dir::plugins_dir(&cfg_def).join("blocked.yaml")).unwrap();
    state_def
        .load_declarative_plugins_from_config_dir()
        .unwrap();
    assert_eq!(
        state_def
            .engine
            .pr_plugin_registry_snapshot()
            .default_enabled_plugin()
            .unwrap()
            .plugin_id(),
        "orig-def"
    );
    let fail_post = app_def
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "id": "blocked",
                        "kind": "pr_sensor",
                        "program": "python3",
                        "args": [],
                        "enabled": true,
                        "default": true,
                        "match_repos": [],
                        "env": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fail_post.status(), StatusCode::CONFLICT);
    assert_eq!(
        std::fs::read_to_string(&orig_path).unwrap(),
        orig_comment_yaml,
        "P1 #4: failed default switch must restore original YAML bytes & comments verbatim!"
    );
    assert_eq!(
        state_def
            .engine
            .pr_plugin_registry_snapshot()
            .default_enabled_plugin()
            .unwrap()
            .plugin_id(),
        "orig-def"
    );

    // 7. P1 #6 Startup/Reload Immutable Tracker Collision: YAML tracker colliding with an
    //    immutable registered tracker ID MUST fail reload before publishing mismatched summaries!
    let mock_tr = Arc::new(factory_plugins::JsonRpcStdioTrackerPlugin::new(
        "imm-tracker",
        "python3",
        vec![script.display().to_string()],
    ));
    state_def.register_tracker_plugin(mock_tr);
    std::fs::write(
        config_dir::plugins_dir(&cfg_def).join("imm-tracker.yaml"),
        "id: imm-tracker\nkind: tracker\nprogram: echo\nenabled: true\n",
    )
    .unwrap();
    assert!(
        state_def
            .load_declarative_plugins_from_config_dir()
            .is_err(),
        "P1 #6: YAML tracker colliding with immutable tracker ID must fail reload"
    );
    let _ = std::fs::remove_file(config_dir::plugins_dir(&cfg_def).join("imm-tracker.yaml"));

    // 7b. P1 Cross-Kind Collision: YAML `kind: tracker` colliding with a CLI/EnvVar PR profile ID
    //     MUST also fail reload BEFORE publishing duplicate summaries or mismatched health checks!
    std::fs::write(
        config_dir::plugins_dir(&cfg_def).join("cli-fallback.yaml"),
        "id: cli-fallback\nkind: tracker\nprogram: echo\nenabled: true\n",
    )
    .unwrap();
    assert!(
        state_def
            .load_declarative_plugins_from_config_dir()
            .is_err(),
        "YAML tracker colliding with CLI PR profile ID must fail reload"
    );
    let _ = std::fs::remove_file(config_dir::plugins_dir(&cfg_def).join("cli-fallback.yaml"));

    // 7c. P1 EnvVar Fallback Restoration: EnvVar default `env-shared` -> shadowed by same-ID YAML ->
    //     YAML deleted -> original `EnvVar` fallback is cleanly restored without restarting!
    let mut env_reg = PrPluginRegistry::new();
    let env_plugin = Arc::new(JsonRpcStdioPrPlugin::new(
        "env-shared",
        "python3",
        vec![script.display().to_string()],
    ));
    env_reg.register_single_default(env_plugin, PluginProfileSource::EnvVar);
    env_reg.replace_config_dir_profiles(vec![RegisteredPrPlugin {
        id: "env-shared".into(),
        name: "YAML Shadow".into(),
        program: "echo".into(),
        args: vec![],
        timeout_ms: None,
        enabled: true,
        is_default: true,
        source: PluginProfileSource::ConfigDir,
        match_repos: vec![],
        env_specs: BTreeMap::new(),
        plugin: Arc::new(JsonRpcStdioPrPlugin::new("env-shared", "echo", vec![])),
    }]);
    assert_eq!(
        env_reg.get("env-shared").unwrap().source,
        PluginProfileSource::ConfigDir
    );
    env_reg.replace_config_dir_profiles(vec![]);
    assert_eq!(
        env_reg
            .default_enabled_plugin()
            .expect("EnvVar fallback must be restored after same-ID YAML deletion")
            .plugin_id(),
        "env-shared"
    );
    assert_eq!(
        env_reg.get("env-shared").unwrap().source,
        PluginProfileSource::EnvVar
    );
    let env_summaries = env_reg.list_profile_summaries();
    assert_eq!(env_summaries.len(), 1);
    assert!(env_summaries[0].is_default);
    assert!(
        !env_summaries[0].configured_default,
        "non-ConfigDir CLI/EnvVar fallback must report configured_default: false"
    );

    // 7d. P2 Disabled YAML tracker with `default: true` reports `configured_default: true`, `is_default: false`!
    std::fs::write(
        config_dir::plugins_dir(&cfg_def).join("disabled-tracker.yaml"),
        "id: disabled-tracker\nkind: tracker\nprogram: echo\nenabled: false\ndefault: true\n",
    )
    .unwrap();
    state_def
        .load_declarative_plugins_from_config_dir()
        .unwrap();
    let dt_summary = state_def
        .all_plugin_profile_summaries()
        .into_iter()
        .find(|p| p.id == "disabled-tracker")
        .expect("disabled-tracker summary");
    assert!(dt_summary.configured_default);
    assert!(
        !dt_summary.is_default,
        "disabled tracker must NEVER report is_default: true"
    );
    let _ = std::fs::remove_file(config_dir::plugins_dir(&cfg_def).join("disabled-tracker.yaml"));

    // 7e. P1 Atomic PR Health-Test Target Capture: select a PR plugin target under `plugin_publish_lock`,
    //     convert the profile from `pr_sensor` -> `tracker` & reload BEFORE executing the health check ->
    //     the captured PR snapshot still executes cleanly without a second-lookup `Protocol`/500 error!
    std::fs::write(
        config_dir::plugins_dir(&cfg_def).join("flip-kind.yaml"),
        format!(
            "id: flip-kind\nkind: pr_sensor\nprogram: python3\nargs:\n  - {}\nenabled: true\nenv:\n  GH_TOKEN: token_flip_kind_12345\n",
            script.display()
        ),
    )
    .unwrap();
    state_def
        .load_declarative_plugins_from_config_dir()
        .unwrap();
    let captured_pr_target = state_def
        .select_plugin_health_target("flip-kind")
        .expect("select PR target");
    // Concurrently convert `flip-kind` from `pr_sensor` to `tracker` and reload!
    std::fs::write(
        config_dir::plugins_dir(&cfg_def).join("flip-kind.yaml"),
        format!(
            "id: flip-kind\nkind: tracker\nprogram: python3\nargs:\n  - {}\nenabled: true\nenv:\n  GH_TOKEN: token_flip_kind_12345\n",
            script.display()
        ),
    )
    .unwrap();
    state_def
        .load_declarative_plugins_from_config_dir()
        .unwrap();
    let flipped_health =
        AppState::execute_plugin_health_target("flip-kind", captured_pr_target)
            .await
            .expect("captured PR snapshot must execute cleanly even after concurrent PR->tracker conversion");
    assert!(
        flipped_health.ok,
        "unexpected health result: {flipped_health:?}"
    );
    assert!(
        flipped_health
            .identity
            .as_deref()
            .unwrap_or("")
            .starts_with("crud-acct:")
    );
    let _ = std::fs::remove_file(config_dir::plugins_dir(&cfg_def).join("flip-kind.yaml"));

    // 8. P1 #3 Pinned Directory Handle Identity THROUGH Registry Reload: swapping `<cfg>/plugins`
    //    pathname AFTER opening `PinnedPluginsDir` still reads, writes, AND publishes registry
    //    strictly from the originally pinned inode (never `attacker` from swapped path)!
    #[cfg(unix)]
    {
        let pin_cfg = tmp.join("cfg-pin");
        let pin_plugins = config_dir::plugins_dir(&pin_cfg);
        std::fs::create_dir_all(&pin_plugins).unwrap();
        std::fs::write(
            pin_plugins.join("alpha.yaml"),
            "id: alpha\nkind: pr_sensor\nprogram: echo\nenabled: true\n",
        )
        .unwrap();
        let pinned = config_dir::PinnedPluginsDir::open_existing(&pin_cfg)
            .unwrap()
            .unwrap();
        let moved_orig = tmp.join("moved-orig-plugins");
        std::fs::rename(&pin_plugins, &moved_orig).unwrap();
        std::fs::create_dir_all(&pin_plugins).unwrap();
        std::fs::write(
            pin_plugins.join("attacker.yaml"),
            "id: attacker\nkind: pr_sensor\nprogram: echo\nenabled: true\n",
        )
        .unwrap();

        let loaded = pinned.load_profiles().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].config.id, "alpha");
        pinned
            .write_file_atomic_0600(
                "beta.yaml",
                b"id: beta\nkind: pr_sensor\nprogram: echo\nenabled: true\n",
                true,
            )
            .unwrap();
        assert!(moved_orig.join("beta.yaml").is_file());
        assert!(!pin_plugins.join("beta.yaml").exists());

        let pin_state = AppState::new_with_pr_plugin(
            FactoryStore::open_in_memory().unwrap(),
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            tmp.join("work-pin"),
            false,
            None,
        );
        pin_state
            .load_declarative_plugins_from_pinned_dir(&pin_cfg, &pinned)
            .unwrap();
        let pub_ids: Vec<String> = pin_state
            .all_plugin_profile_summaries()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(pub_ids, vec!["alpha", "beta"]);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn plugin_list_repos_autocomplete_and_git_url_project_creation() {
    let tmp = std::env::temp_dir().join(format!(
        "factory-d6-list-repos-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let cfg_dir = tmp.join("cfg");
    let work_root = tmp.join("work");
    std::fs::create_dir_all(config_dir::plugins_dir(&cfg_dir)).unwrap();
    std::fs::create_dir_all(&work_root).unwrap();

    // Mock plugin implementing `pr.list_repos` (also emits a credential-bearing URL that MUST be stripped!)
    let list_script = tmp.join("mock_list_repos.py");
    std::fs::write(
        &list_script,
        r#"#!/usr/bin/env python3
import json, sys
req = json.loads(sys.stdin.readline())
method = req.get("method")
params = req.get("params") or {}
if method == "plugin.health":
    res = {"ok": True, "capabilities": ["pr.poll", "pr.list_repos"], "identity": "mock-gh", "message": "ok"}
elif method == "pr.list_repos":
    q = (params.get("query") or "").lower()
    all_repos = [
        {
            "full_name": "codingfragments/aifragments-factory",
            "slug": "aifragments-factory",
            "default_branch": "main",
            "clone_url": "https://github.com/codingfragments/aifragments-factory.git",
            "ssh_url": "git@github.com:codingfragments/aifragments-factory.git",
            "private": False,
            "description": "Autonomous factory"
        },
        {
            "full_name": "codingfragments/secret-url-test",
            "slug": "secret-url-test",
            "default_branch": "develop",
            "clone_url": "https://ghp_leaked@github.com/codingfragments/secret-url-test.git",
            "ssh_url": "git@github.com:codingfragments/secret-url-test.git",
            "private": True,
            "description": "Should strip credentialed https clone_url"
        }
    ]
    filtered = [r for r in all_repos if not q or q in r["full_name"].lower()]
    res = {"repos": filtered[:int(params.get("limit") or 25)], "message": None}
else:
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req.get("id"), "error": {"code": -32601, "message": "Method not found"}}) + "\n")
    sys.exit(0)
sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req.get("id"), "result": res}) + "\n")
"#,
    )
    .unwrap();

    // Legacy mock plugin returning -32601 for `pr.list_repos`
    let legacy_script = tmp.join("mock_legacy_no_list.py");
    write_mock_pr_plugin_script(&legacy_script, "legacy-acct", "normal");

    std::fs::write(
        config_dir::plugins_dir(&cfg_dir).join("gh-auto.yaml"),
        format!(
            "id: gh-auto\nkind: pr_sensor\nprogram: python3\nargs:\n  - {}\nenabled: true\ndefault: true\n",
            list_script.display()
        ),
    )
    .unwrap();
    std::fs::write(
        config_dir::plugins_dir(&cfg_dir).join("gh-legacy.yaml"),
        format!(
            "id: gh-legacy\nkind: pr_sensor\nprogram: python3\nargs:\n  - {}\nenabled: true\ndefault: false\n",
            legacy_script.display()
        ),
    )
    .unwrap();

    let state = AppState::new_with_pr_plugin(
        FactoryStore::open_in_memory().unwrap(),
        Arc::new(LocalTransport::local()),
        Arc::new(RexAdapter::local()),
        Arc::new(PiHarnessAdapter::new()),
        work_root.clone(),
        false,
        None,
    );
    state.set_live_data_root(cfg_dir.clone());
    state.ensure_live_defaults().unwrap();
    state.load_declarative_plugins_from_config_dir().unwrap();
    let app = build_app(state.clone());

    // 1. GET /api/plugins/gh-auto/repos returns sanitized candidates (stripping credentialed clone_url!)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/gh-auto/repos?limit=10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let list: PluginReposListResponse = serde_json::from_slice(&body).unwrap();
    assert!(list.supported);
    assert_eq!(list.repos.len(), 2);
    assert_eq!(
        list.repos[0].full_name,
        "codingfragments/aifragments-factory"
    );
    assert_eq!(list.repos[1].slug, "secret-url-test");
    assert_eq!(
        list.repos[1].clone_url, None,
        "credential-bearing clone_url MUST be stripped before reaching client!"
    );
    assert_eq!(
        list.repos[1].ssh_url.as_deref(),
        Some("git@github.com:codingfragments/secret-url-test.git")
    );

    // 2. Query filtering works cleanly
    let q_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/gh-auto/repos?q=aifragments")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(q_resp.status(), StatusCode::OK);
    let q_list: PluginReposListResponse = serde_json::from_slice(
        &axum::body::to_bytes(q_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(q_list.repos.len(), 1);

    // 3. Legacy plugin returning -32601 degrades gracefully to `{ supported: false, repos: [] }`
    let leg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/gh-legacy/repos")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(leg_resp.status(), StatusCode::OK);
    let leg_list: PluginReposListResponse = serde_json::from_slice(
        &axum::body::to_bytes(leg_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!leg_list.supported);
    assert!(leg_list.repos.is_empty());

    // 4. Unknown plugin returns 404 NotFound
    let missing_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/nonexistent/repos")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);

    // 5. POST /api/projects creates a zero-checkout `git_url` project with `workflow_id`, `pr_plugin_id`, and repo overrides!
    let create_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "remote-only-proj".into(),
                        name: "Remote Only Proj".into(),
                        workflow_id: Some("feature-sdlc-v2".into()),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        pr_plugin_id: Some("gh-auto".into()),
                        repositories: vec![CreateRepositoryInput {
                            slug: "aifragments-factory".into(),
                            git_url: Some(
                                "git@github.com:codingfragments/aifragments-factory.git".into(),
                            ),
                            rel_path: None,
                            local_path: String::new(),
                            default_branch: "main".into(),
                            arch_role: "service".into(),
                            in_repo_memory_paths: vec!["AGENTS.md".into()],
                            delivery_mode: Some(RepositoryDeliveryMode::RemotePr),
                            pr_plugin_id: Some("gh-legacy".into()),
                        }],
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created: CreateProjectResponse = serde_json::from_slice(
        &axum::body::to_bytes(create_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(created.project.workflow_id, "feature-sdlc-v2");
    assert_eq!(created.project.pr_plugin_id.as_deref(), Some("gh-auto"));
    assert_eq!(created.repositories.len(), 1);
    assert_eq!(created.repositories[0].local_path, "");
    assert_eq!(
        created.repositories[0].delivery_mode,
        RepositoryDeliveryMode::RemotePr
    );
    assert_eq!(
        created.repositories[0].pr_plugin_id.as_deref(),
        Some("gh-legacy")
    );

    // 5b. Re-read persisted records via GET /api/state to verify SQLite durability (not just in-memory response!)
    let state_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(state_resp.status(), StatusCode::OK);
    let snap: FactorySnapshot = serde_json::from_slice(
        &axum::body::to_bytes(state_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let persisted_proj = snap
        .projects
        .iter()
        .find(|p| p.id == created.project.id)
        .expect("persisted project");
    assert_eq!(persisted_proj.workflow_id, "feature-sdlc-v2");
    assert_eq!(persisted_proj.pr_plugin_id.as_deref(), Some("gh-auto"));
    let persisted_repo = snap
        .repositories
        .iter()
        .find(|r| r.id == created.repositories[0].id)
        .expect("persisted repo");
    assert_eq!(
        persisted_repo.delivery_mode,
        RepositoryDeliveryMode::RemotePr
    );
    assert_eq!(persisted_repo.pr_plugin_id.as_deref(), Some("gh-legacy"));

    // 6. P1 Generation-Tagged Cache Invalidation: an in-flight slow `pr.list_repos` RPC that finishes
    //    AFTER its profile is edited OR deleted MUST NOT repopulate the cache with stale data!
    //    Uses explicit file barriers (`started.flag` + `release.flag`) instead of fixed sleeps!
    let slow_started = tmp.join("slow_started.flag");
    let slow_release = tmp.join("slow_release.flag");
    let slow_script = tmp.join("mock_slow_list.py");
    std::fs::write(
        &slow_script,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time
req = json.loads(sys.stdin.readline())
mode = os.environ.get("LIST_MODE", "old")
if mode in ("old", "del_inflight"):
    open("{started}", "w").write(mode)
    deadline = time.time() + 5.0
    while not os.path.exists("{release}") and time.time() < deadline:
        time.sleep(0.01)
res = {{"repos": [{{"full_name": f"org/repo-{{mode}}", "slug": f"repo-{{mode}}", "default_branch": "main", "clone_url": f"https://git.example.org/org/repo-{{mode}}.git", "ssh_url": None, "private": False, "description": None}}], "message": None}}
sys.stdout.write(json.dumps({{"jsonrpc": "2.0", "id": req.get("id"), "result": res}}) + "\n")
"#,
            started = slow_started.display(),
            release = slow_release.display(),
        ),
    )
    .unwrap();
    let slow_yaml = config_dir::plugins_dir(&cfg_dir).join("gh-slow.yaml");
    std::fs::write(
        &slow_yaml,
        format!(
            "id: gh-slow\nkind: pr_sensor\nprogram: python3\nargs:\n  - {}\nenabled: true\nenv:\n  LIST_MODE: old\n",
            slow_script.display()
        ),
    )
    .unwrap();
    state.load_declarative_plugins_from_config_dir().unwrap();

    // 6a. Edit while RPC is blocked in flight -> release RPC -> next call MUST observe `repo-new`!
    let state_bg = state.clone();
    let slow_task =
        tokio::spawn(async move { state_bg.list_repos_for_plugin("gh-slow", None, 10).await });
    for _ in 0..200 {
        if slow_started.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(slow_started.exists(), "slow RPC failed to start");
    std::fs::write(
        &slow_yaml,
        format!(
            "id: gh-slow\nkind: pr_sensor\nprogram: python3\nargs:\n  - {}\nenabled: true\nenv:\n  LIST_MODE: new\n",
            slow_script.display()
        ),
    )
    .unwrap();
    state.invalidate_plugin_env_cache("gh-slow");
    state.load_declarative_plugins_from_config_dir().unwrap();
    std::fs::write(&slow_release, "go").unwrap();
    let old_res = slow_task.await.unwrap().unwrap();
    assert_eq!(old_res.repos[0].slug, "repo-old");

    let fresh_res = state
        .list_repos_for_plugin("gh-slow", None, 10)
        .await
        .unwrap();
    assert_eq!(
        fresh_res.repos[0].slug, "repo-new",
        "stale in-flight RPC MUST NOT repopulate cache after profile edit!"
    );

    // 6b. Delete while a NEW delayed RPC is actively in flight -> release RPC -> same query & limit=10 MUST return 404!
    let _ = std::fs::remove_file(&slow_started);
    let _ = std::fs::remove_file(&slow_release);
    std::fs::write(
        &slow_yaml,
        format!(
            "id: gh-slow\nkind: pr_sensor\nprogram: python3\nargs:\n  - {}\nenabled: true\nenv:\n  LIST_MODE: del_inflight\n",
            slow_script.display()
        ),
    )
    .unwrap();
    state.invalidate_plugin_env_cache("gh-slow");
    state.load_declarative_plugins_from_config_dir().unwrap();

    let state_del_bg = state.clone();
    let del_task = tokio::spawn(async move {
        state_del_bg
            .list_repos_for_plugin("gh-slow", None, 10)
            .await
    });
    for _ in 0..200 {
        if slow_started.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(slow_started.exists(), "deletion slow RPC failed to start");
    let _ = std::fs::remove_file(&slow_yaml);
    state.invalidate_plugin_env_cache("gh-slow");
    state.load_declarative_plugins_from_config_dir().unwrap();
    std::fs::write(&slow_release, "go").unwrap();
    let del_inflight_res = del_task.await.unwrap().unwrap();
    assert_eq!(del_inflight_res.repos[0].slug, "repo-del_inflight");

    let after_del = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/gh-slow/repos?limit=10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        after_del.status(),
        StatusCode::NOT_FOUND,
        "stale in-flight RPC completing after deletion MUST NOT repopulate cache for limit=10!"
    );

    // 7. Invalid workflow_id fails closed with 400 BadRequest
    let bad_wf = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/projects")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&CreateProjectRequest {
                        memory_templates: Vec::new(),
                        slug: "bad-wf-proj".into(),
                        name: "Bad WF".into(),
                        workflow_id: Some("does-not-exist-v9".into()),
                        memory_root: None,
                        trust_project_pi: false,
                        strict_arch_blocking: false,
                        default_harness_id: None,
                        pr_plugin_id: None,
                        repositories: vec![CreateRepositoryInput {
                            slug: "r1".into(),
                            git_url: Some("git@github.com:org/r1.git".into()),
                            rel_path: None,
                            local_path: String::new(),
                            default_branch: "main".into(),
                            arch_role: "service".into(),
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
    assert_eq!(bad_wf.status(), StatusCode::BAD_REQUEST);

    let _ = std::fs::remove_dir_all(&tmp);
}
