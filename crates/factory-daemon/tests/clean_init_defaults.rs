use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use factory_daemon::AppState;
use factory_daemon::config_dir::{ConfigInitOptions, DEFAULT_DB_FILENAME, init_config_dir};
use factory_domain::*;
use factory_harness::PiHarnessAdapter;
use factory_mux::RexAdapter;
use factory_store::FactoryStore;
use factory_transport::LocalTransport;

struct ConfigDir(PathBuf);

impl ConfigDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("factory-init-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn open(&self) -> FactoryStore {
        FactoryStore::open(self.0.join(DEFAULT_DB_FILENAME)).unwrap()
    }
}

impl Drop for ConfigDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn assert_clean(s: &FactorySnapshot, empty: bool) {
    assert!(!s.demo_mode);
    assert!(s.projects.is_empty());
    assert!(s.repositories.is_empty());
    assert!(s.node_groups.is_empty());
    assert!(s.requirements.is_empty());
    assert!(s.runs.is_empty());
    assert!(s.plans.is_empty());
    assert!(s.changes.is_empty());
    assert!(s.change_repo_prs.is_empty());
    assert!(s.stage_attempts.is_empty());
    assert!(s.artifacts.is_empty());
    assert!(s.gates.is_empty());
    assert!(s.external_waits.is_empty());
    assert!(s.external_events.is_empty());
    assert!(s.telemetry_summaries.is_empty());
    assert!(s.harness_fallback_rules.is_empty());
    assert!(s.memory_docs.is_empty());
    assert!(s.memory_proposals.is_empty());
    assert!(s.memory_awareness_events.is_empty());
    assert!(s.plugin_profiles.is_empty());
    assert!(s.feedback_items.is_empty());
    assert!(s.run_comments.is_empty());
    assert!(s.operator_audit_log.is_empty());
    if empty {
        assert!(s.personas.is_empty());
    } else {
        assert_eq!(s.personas.len(), BUILTIN_PERSONA_IDS.len());
        assert!(s.personas.iter().all(|p| is_builtin_persona_id(&p.id)));
    }
}

#[test]
fn initialized_and_legacy_first_runs_only_add_core_defaults() {
    for init in [Some(false), Some(true), None] {
        let dir = ConfigDir::new();
        if let Some(empty) = init {
            let report = init_config_dir(&dir.0, &ConfigInitOptions { empty }).unwrap();
            assert!(dir.0.join(DEFAULT_DB_FILENAME).is_file());
            assert_eq!(report.workflows_written == 0, empty);
            let snapshot = dir.open().load_snapshot(false).unwrap();
            assert_clean(&snapshot, empty);
            assert!(snapshot.nodes.is_empty());
            assert!(snapshot.plugins.is_empty());
        }
        let state = AppState::new_with_pr_plugin(
            dir.open(),
            Arc::new(LocalTransport::local()),
            Arc::new(RexAdapter::local()),
            Arc::new(PiHarnessAdapter::new()),
            dir.0.join("work"),
            false,
            None,
        );
        if init.is_some() {
            state.configure_local_config_dir(dir.0.clone()).unwrap();
        } else {
            state.set_live_data_root(dir.0.clone());
        }
        state.ensure_live_defaults().unwrap();
        drop(state);
        let s = dir.open().load_snapshot(false).unwrap();
        assert_clean(&s, init == Some(true));
        assert_eq!(s.nodes.len(), 1);
        let node = &s.nodes[0];
        assert_eq!(node.id, NodeId::local());
        assert_eq!(node.label, "Local Node");
        assert!(
            node.work_root.is_empty() && node.projects_root.is_none() && node.ssh_host.is_none()
        );
        assert_eq!(s.plugins.len(), 4);
        for id in [
            "core-transport-local",
            "core-mux-rex",
            "core-harness-pi",
            "core-telemetry-sqlite",
        ] {
            assert!(s.plugins.iter().any(|p| p.builtin && p.id == id));
        }
        assert_eq!(s.default_harness_id, "pi-plain");
        assert_eq!(s.harness_profiles, [builtin_pi_plain_profile()]);
    }
}

#[test]
fn demo_serves_fixtures_without_using_live_or_explicit_database() {
    let dir = ConfigDir::new();
    init_config_dir(&dir.0, &ConfigInitOptions { empty: true }).unwrap();
    let pid = dir.0.join("demo.pid.json");
    let db = dir.0.join("explicit.db");
    let bin = env!("CARGO_BIN_EXE_factoryd");
    let start = Command::new(bin)
        .args(["start", "--demo", "--bind", "127.0.0.1:0", "--config-dir"])
        .arg(&dir.0)
        .arg("--db")
        .arg(&db)
        .arg("--pid-file")
        .arg(&pid)
        .output()
        .unwrap();
    assert!(start.status.success(), "{start:?}");
    // Always stop the child before asserting on the response.
    let response = (|| -> Result<String, Box<dyn std::error::Error>> {
        let info = factory_daemon::lifecycle::read_pid_file(&pid)?.ok_or("missing pid file")?;
        let mut stream = TcpStream::connect(&info.bind)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        write!(
            stream,
            "GET /api/state HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            info.bind
        )?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response)
    })();
    let stop = Command::new(bin)
        .args(["stop", "--pid-file"])
        .arg(&pid)
        .output()
        .unwrap();
    assert!(stop.status.success(), "{stop:?}");
    let response = response.unwrap();
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let demo: FactorySnapshot = serde_json::from_str(body).unwrap();
    assert!(demo.demo_mode && !demo.projects.is_empty() && !demo.runs.is_empty());
    assert!(!db.exists());
    assert_clean(&dir.open().load_snapshot(false).unwrap(), true);
}
