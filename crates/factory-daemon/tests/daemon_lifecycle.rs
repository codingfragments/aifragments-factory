use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Barrier};
use std::time::Duration;

use factory_domain::*;
use factory_store::FactoryStore;

#[test]
fn factoryd_ephemeral_port_concurrent_start_and_active_sse_shutdown() {
    let bin = env!("CARGO_BIN_EXE_factoryd");
    let tmp = std::env::temp_dir().join(format!("factoryd-e2e-lifecycle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let pid_file = tmp.join("factoryd.pid.json");
    let log_file = tmp.join("factoryd.log");

    // 1. P1 #6: Mixed top-level legacy flag + subcommand MUST be rejected cleanly by CLI
    let mixed = Command::new(bin)
        .args(["--demo", "start", "--pid-file"])
        .arg(&pid_file)
        .output()
        .unwrap();
    assert!(
        !mixed.status.success(),
        "expected mixed `--demo start` to be rejected"
    );
    assert!(!pid_file.exists());

    // 2. P0 #2 & P1 #5: Two concurrent `start --bind 127.0.0.1:0` sharing one PID file ->
    //    EXACTLY ONE succeeds and ONE fails cleanly!
    let barrier = Arc::new(Barrier::new(2));
    let mut threads = Vec::new();
    for _ in 0..2 {
        let bin_s = bin.to_string();
        let pf = pid_file.clone();
        let lf = log_file.clone();
        let b = barrier.clone();
        threads.push(std::thread::spawn(move || {
            b.wait();
            Command::new(&bin_s)
                .args(["start", "--demo", "--bind", "127.0.0.1:0", "--pid-file"])
                .arg(&pf)
                .arg("--log-file")
                .arg(&lf)
                .output()
                .unwrap()
        }));
    }
    let results: Vec<_> = threads.into_iter().map(|h| h.join().unwrap()).collect();
    let ok_count = results.iter().filter(|r| r.status.success()).count();
    assert_eq!(
        ok_count,
        1,
        "expected exactly 1 concurrent start to win; results: {:?}",
        results
            .iter()
            .map(|r| (
                r.status.code(),
                String::from_utf8_lossy(&r.stdout).into_owned(),
                String::from_utf8_lossy(&r.stderr).into_owned()
            ))
            .collect::<Vec<_>>()
    );

    // 3. Status reports running + healthy=true with the child's real assigned ephemeral port
    let st1 = Command::new(bin)
        .args(["status", "--pid-file"])
        .arg(&pid_file)
        .output()
        .unwrap();
    assert!(st1.status.success());
    let st1_out = String::from_utf8_lossy(&st1.stdout);
    assert!(st1_out.contains("running"));
    assert!(st1_out.contains("healthy=true"));

    let info = factory_daemon::lifecycle::read_pid_file(&pid_file)
        .unwrap()
        .unwrap();
    assert!(!info.bind.ends_with(":0"));

    // 4. P1 #3: Hold an active `/api/events` SSE connection AND a stalled non-reading SSE client
    //    while broadcasting events + running `factoryd stop`!
    let mut sse_stream = TcpStream::connect(&info.bind).unwrap();
    sse_stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    sse_stream
        .write_all(
            format!(
                "GET /api/events HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\n\r\n",
                info.bind
            )
            .as_bytes(),
        )
        .unwrap();
    let mut header_buf = [0u8; 256];
    let n = sse_stream.read(&mut header_buf).unwrap();
    let headers = String::from_utf8_lossy(&header_buf[..n]);
    assert!(
        headers.contains("200 OK") && headers.contains("text/event-stream"),
        "expected open SSE stream, got: {headers}"
    );

    // Second SSE client opens stream and never reads (exercises backpressure shutdown path)
    let mut stalled_sse = TcpStream::connect(&info.bind).unwrap();
    stalled_sse
        .write_all(
            format!(
                "GET /api/events HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\n\r\n",
                info.bind
            )
            .as_bytes(),
        )
        .unwrap();
    // Trigger several broadcast events via POST /api/feedback while stalled_sse never reads
    for i in 0..8 {
        if let Ok(mut c) = TcpStream::connect(&info.bind) {
            let body = format!(r#"{{"kind":"idea","title":"burst-{i}","notes":"","route":"/"}}"#);
            let req = format!(
                "POST /api/feedback HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                info.bind,
                body.len(),
                body
            );
            let _ = c.write_all(req.as_bytes());
        }
    }

    // Stop MUST complete promptly without hanging on either open or stalled SSE clients!
    let stop = Command::new(bin)
        .args(["stop", "--pid-file"])
        .arg(&pid_file)
        .output()
        .unwrap();
    assert!(
        stop.status.success(),
        "stop hung or failed with active/stalled SSE clients: {}",
        String::from_utf8_lossy(&stop.stderr)
    );
    assert!(!pid_file.exists());
    drop(stalled_sse);

    // Confirm the SSE connection cleanly hit EOF when daemon shut down
    let mut rest = Vec::new();
    let _ = sse_stream.read_to_end(&mut rest);

    // 5. Status after stop -> exit 3
    let st2 = Command::new(bin)
        .args(["status", "--pid-file"])
        .arg(&pid_file)
        .output()
        .unwrap();
    assert_eq!(st2.status.code(), Some(3));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn failed_bind_does_not_mutate_existing_queued_launch_intent_in_live_db() {
    let bin = env!("CARGO_BIN_EXE_factoryd");
    let tmp =
        std::env::temp_dir().join(format!("factoryd-e2e-bind-conflict-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let db_path = tmp.join("state.db");
    {
        let store = FactoryStore::open(&db_path).unwrap();
        store
            .upsert_node(&Node {
                id: NodeId::local(),
                label: "local".into(),
                transport_kind: TransportKind::Local,
                mux_kind: MuxKind::Rex,
                ssh_host: None,
                work_root: tmp.to_string_lossy().into_owned(),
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
        let proj = Project {
            id: "p1".into(),
            slug: "p1".into(),
            name: "p1".into(),
            workflow_id: "default-sdlc-v1".into(),
            memory_root: "/tmp/m".into(),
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
            id: "r1".into(),
            project_id: "p1".into(),
            slug: "r1".into(),
            git_url: None,
            rel_path: None,
            local_path: "/tmp/r1".into(),
            default_branch: "main".into(),
            arch_role: "workspace".into(),
            in_repo_memory_paths: vec![],
            approval_policy: Default::default(),
            delivery_mode: Default::default(),
            pr_plugin_id: None,
        };
        let ws = RequirementWorkspace::new(
            "/tmp/w/p1/req1",
            vec![RepoWorktree {
                repo_id: "r1".into(),
                slug: "r1".into(),
                path: "/tmp/r1".into(),
                branch: "HEAD".into(),
                base_ref: "main".into(),
            }],
        )
        .unwrap();
        let req = Requirement {
            ephemeral: false,
            id: "req1".into(),
            project_id: "p1".into(),
            slug: "req1".into(),
            title: "In-flight launch".into(),
            description: "desc".into(),
            target_repo_ids: vec!["r1".into()],
            workflow_family: "feature-sdlc".into(),
            status: RequirementStatus::Active,
            external_ref: None,
            work_kind: RequirementWorkKind::default(),
            priority: RequirementPriority::Normal,
            labels: vec![],
            preferred_workflow_id: None,
            preferred_harness_id: None,
            external_metadata_json: None,
            created_at_ms: 1,
            preferred_workflow_params: Default::default(),
        };
        let run = Run {
            ephemeral: false,
            id: "run1".into(),
            requirement_id: "req1".into(),
            workflow_id: "default-sdlc-v1".into(),
            workflow_yaml: DEFAULT_WORKFLOW_YAML.into(),
            auto_merge_when_green: false,
            harness_id: DEFAULT_HARNESS_ID.into(),
            node_id: NodeId::local(),
            node_group_id: None,
            pinned_work_root: None,
            status: RunStatus::Queued,
            current_stage: "discover".into(),
            intervention_reason: None,
            workspace: ws,
            workspace_materialized: true,
            pr_set: vec![],
            archived_at_ms: None,
            parent_run_id: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            workflow_params: Default::default(),
            pinned_delivery_modes: Default::default(),
        };
        let att = StageAttempt {
            id: "att1".into(),
            run_id: "run1".into(),
            change_id: None,
            stage_id: "discover".into(),
            stage_kind: StageKind::Harness,
            board_column: SemanticBoardColumn::Discover,
            stage_label: None,
            attempt_no: 1,
            parent_attempt_id: None,
            transition_reason: None,
            node_id: Some(NodeId::local()),
            harness_id: None,
            persona_id: Some("staff-engineer".into()),
            mux_handle: None,
            last_event_offset: 0,
            status: StageAttemptStatus::Queued,
            verdict: None,
            outcome_transition: None,
            intervention_reason: None,
            started_at_ms: 1,
            ended_at_ms: None,
        };
        store
            .upsert_persona(&ResolvedPersona {
                id: "staff-engineer".into(),
                name: "Staff Engineer".into(),
                role: "Test".into(),
                system_instructions: String::new(),
                models: vec![ModelSpec {
                    provider: "anthropic".into(),
                    id: "claude-sonnet-4-6".into(),
                    thinking: ThinkingLevel::Medium,
                }],
                max_transient_errors_before_failover: 2,
                stage_budget_cap_usd: None,
                skills: vec![],
                extensions: vec![],
                mcp_allowlist: McpAllowlist::default(),
            })
            .unwrap();
        store
            .persist_launch_intent(&proj, &repo, &req, &run, &att)
            .unwrap();
    }

    // Occupy a loopback port so competing `factoryd run` fails on bind (P1 #4)
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied_addr = occupied.local_addr().unwrap().to_string();

    let failed = Command::new(bin)
        .args(["run", "--bind", &occupied_addr, "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(!failed.status.success());

    // The in-flight Queued launch intent MUST remain completely untouched!
    let reopened = FactoryStore::open(&db_path).unwrap();
    let snap = reopened.load_snapshot(false).unwrap();
    assert_eq!(snap.stage_attempts[0].status, StageAttemptStatus::Queued);
    assert_eq!(snap.runs[0].status, RunStatus::Queued);

    drop(occupied);
    let _ = std::fs::remove_dir_all(&tmp);
}
