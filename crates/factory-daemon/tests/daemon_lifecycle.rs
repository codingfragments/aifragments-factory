use std::net::TcpListener;
use std::process::Command;

#[test]
fn factoryd_start_status_duplicate_start_and_stop_lifecycle() {
    let bin = env!("CARGO_BIN_EXE_factoryd");
    let tmp = std::env::temp_dir().join(format!("factoryd-e2e-lifecycle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Pick an available ephemeral loopback port
    let port = {
        let sock = TcpListener::bind("127.0.0.1:0").unwrap();
        sock.local_addr().unwrap().port()
    };
    let bind = format!("127.0.0.1:{port}");
    let pid_file = tmp.join("factoryd.pid.json");
    let log_file = tmp.join("factoryd.log");

    // 1. Status before start -> stopped (exit 3)
    let st0 = Command::new(bin)
        .args(["status", "--pid-file"])
        .arg(&pid_file)
        .output()
        .unwrap();
    assert_eq!(st0.status.code(), Some(3));

    // 2. Start in background (--demo)
    let start1 = Command::new(bin)
        .args(["start", "--demo", "--bind", &bind, "--pid-file"])
        .arg(&pid_file)
        .arg("--log-file")
        .arg(&log_file)
        .output()
        .unwrap();
    assert!(
        start1.status.success(),
        "start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&start1.stdout),
        String::from_utf8_lossy(&start1.stderr)
    );
    assert!(pid_file.exists());
    assert!(log_file.exists());

    // 3. Status while running -> exit 0, healthy=true
    let st1 = Command::new(bin)
        .args(["status", "--pid-file"])
        .arg(&pid_file)
        .output()
        .unwrap();
    assert!(st1.status.success());
    let st1_out = String::from_utf8_lossy(&st1.stdout);
    assert!(st1_out.contains("running"));
    assert!(st1_out.contains("healthy=true"));

    // 4. Second start while running -> fails cleanly with "already running"
    let start2 = Command::new(bin)
        .args(["start", "--demo", "--bind", &bind, "--pid-file"])
        .arg(&pid_file)
        .arg("--log-file")
        .arg(&log_file)
        .output()
        .unwrap();
    assert!(!start2.status.success());
    assert!(
        String::from_utf8_lossy(&start2.stderr).contains("already running"),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&start2.stderr)
    );

    // 5. Stop -> exit 0, removes PID file
    let stop = Command::new(bin)
        .args(["stop", "--pid-file"])
        .arg(&pid_file)
        .output()
        .unwrap();
    assert!(
        stop.status.success(),
        "stop failed: {}",
        String::from_utf8_lossy(&stop.stderr)
    );
    assert!(!pid_file.exists());

    // 6. Status after stop -> exit 3 (stopped)
    let st2 = Command::new(bin)
        .args(["status", "--pid-file"])
        .arg(&pid_file)
        .output()
        .unwrap();
    assert_eq!(st2.status.code(), Some(3));

    let _ = std::fs::remove_dir_all(&tmp);
}
