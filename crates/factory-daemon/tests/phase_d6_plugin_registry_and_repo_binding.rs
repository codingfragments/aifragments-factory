use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use factory_daemon::{AppState, build_app, config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::RexAdapter;
use factory_store::FactoryStore;
use factory_transport::LocalTransport;
use tower::ServiceExt;

fn write_mock_pr_plugin_script(path: &Path, account_label: &str) {
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys

raw = sys.stdin.read().strip()
req = json.loads(raw)
method = req.get("method")
tok = os.environ.get("GH_TOKEN", "")
extra = os.environ.get("PLUGIN_EXTRA", "")

if method == "plugin.health":
    result = {{
        "ok": bool(tok),
        "capabilities": ["pr.poll", "pr.retarget_base", "pr.merge", "pr.comment"],
        "identity": f"{account_label}:{{tok}}",
        "message": f"Authenticated {account_label} (extra={{extra}})"
    }}
elif method == "pr.poll":
    result = {{
        "pr_state": "open",
        "pr_title": f"Polled by {account_label} token={{tok}}",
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
async fn phase_d6_declarative_plugins_command_secret_redaction_3layer_binding_and_health_test() {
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
    write_mock_pr_plugin_script(&personal_script, "personal-acct");
    write_mock_pr_plugin_script(&work_script, "work-emu-acct");
    write_mock_pr_plugin_script(&disabled_script, "disabled-acct");

    // 1. Write 3 declarative YAML profiles under `<config_dir>/plugins/*.yaml`:
    //    - `github-personal` (default: true, match_repos: github.com/codingfragments/*, !command secret)
    //    - `github-work` (match_repos: github.com/work-org/*, !command secret)
    //    - `github-disabled` (enabled: false)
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
  GH_TOKEN: "!printf 'SECRET_WORK_EMU_TOKEN_ABC'"
  PLUGIN_EXTRA: "work-mode"
"#,
            work_script.display()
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

    // 2. Verify `GET /api/state` exposes redacted `plugin_profiles` with ZERO secret leakage!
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
    assert!(
        !body_text.contains("SECRET_PERSONAL_TOKEN_XYZ")
            && !body_text.contains("SECRET_WORK_EMU_TOKEN_ABC")
            && !body_text.contains("printf"),
        "raw secrets AND `!command` bodies must NEVER appear in /api/state:\n{body_text}"
    );
    let snapshot: FactorySnapshot = serde_json::from_str(&body_text).unwrap();
    assert_eq!(snapshot.plugin_profiles.len(), 3);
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
    assert!(
        snapshot
            .plugins
            .iter()
            .any(|p| p.id == "github-personal" && p.status == PluginStatus::Active)
    );
    assert!(
        snapshot
            .plugins
            .iter()
            .any(|p| p.id == "github-work" && p.status == PluginStatus::Active)
    );

    // 3. Verify `POST /api/plugins/{id}/test` runs live health check with resolved `!command` env!
    let test_resp = app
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
    assert_eq!(test_resp.status(), StatusCode::OK);
    let test_body = axum::body::to_bytes(test_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let health: PluginHealthTestResponse = serde_json::from_slice(&test_body).unwrap();
    assert!(health.ok);
    assert_eq!(health.plugin_id, "github-work");
    assert_eq!(
        health.identity.as_deref(),
        Some("work-emu-acct:SECRET_WORK_EMU_TOKEN_ABC")
    );

    // Disabled plugin test returns ok=false, status=Disabled
    let dis_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/plugins/github-disabled/test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dis_resp.status(), StatusCode::OK);
    let dis_health: PluginHealthTestResponse = serde_json::from_slice(
        &axum::body::to_bytes(dis_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!dis_health.ok);
    assert_eq!(dis_health.status, PluginStatus::Disabled);

    // 4. Verify 3-layer binding precedence + fail-closed disabled/missing bindings!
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
        delivery_mode: RepositoryDeliveryMode::RemotePr,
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
        delivery_mode: RepositoryDeliveryMode::RemotePr,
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
        delivery_mode: RepositoryDeliveryMode::RemotePr,
        pr_plugin_id: None,
    };
    {
        let store = state.store.lock().unwrap();
        store.upsert_project(&proj_auto).unwrap();
        store.upsert_repository(&repo_personal).unwrap();
        store.upsert_repository(&repo_work_matched).unwrap();
        store.upsert_repository(&repo_unmatched_fallback).unwrap();
    }

    // Layer 3: `match_repos` routes work-org -> `github-work`, codingfragments -> `github-personal`
    assert_eq!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-work-matched")
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-work"
    );
    assert_eq!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-personal")
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-personal"
    );
    // Layer 4: unmatched repo falls back to `default: true` (`github-personal`)
    assert_eq!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-other")
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-personal"
    );

    // Layer 2: `PUT /api/projects/{id}` pins project default to `github-work` -> overrides match_repos!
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
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-work"
    );

    // Layer 1: `PUT /api/projects/{id}/repositories/{repo_id}` overrides Project binding back to `github-personal`!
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
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-personal"
    );

    // Fail-closed: binding a repo to a disabled plugin returns Err on resolution!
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
            .is_err(),
        "explicitly binding a disabled plugin must fail closed!"
    );

    // Reject unknown plugin profile ID on `PUT /api/projects/{id}` with 400 Bad Request!
    let bad_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/projects/proj-auto")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "pr_plugin_id": "does-not-exist" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_put.status(), StatusCode::BAD_REQUEST);

    // Clearing binding with `null` restores inheritance cleanly!
    let clear_put = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/projects/proj-auto/repositories/repo-other")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "pr_plugin_id": null }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(clear_put.status(), StatusCode::OK);
    assert_eq!(
        state
            .engine
            .resolve_pr_plugin_for_repo_id(&state.store, "repo-other")
            .unwrap()
            .unwrap()
            .plugin_id(),
        "github-work",
        "after clearing repo override, repo-other should inherit project's github-work binding"
    );

    // 5. Reject symlinked plugin YAML file fail-closed!
    #[cfg(unix)]
    {
        let outside = tmp.join("outside.yaml");
        std::fs::write(&outside, "id: evil\nprogram: sh\n").unwrap();
        std::os::unix::fs::symlink(&outside, plugins_dir.join("evil-link.yaml")).unwrap();
        assert!(
            config_dir::load_config_plugin_profiles(&cfg_dir).is_err(),
            "symlinked plugin YAML must be rejected"
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}
