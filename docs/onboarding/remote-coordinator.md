# Onboarding Guide 3 — Remote Coordinator Server (Single-Node or Multi-Node Fleet)

> **Support Status:** **Works Today in `v0.1.0` for Single-Node Remote Devboxes** (and scales automatically to M2 multi-node worker fleets behind the remote Coordinator!)  
> **Best For:** Engineers who want an always-on Linux devbox / cloud VM running `factory` 24/7 (even when their laptop lid is closed) while controlling everything natively from their laptop's Browser, `factory` CLI, `factory tui`, and Rex.app.

All shell examples use **fish** syntax on your laptop (with explicit POSIX/systemd files marked where they run on the remote Linux server).

---

## 1. Architecture: Loopback-Only Remote Coordinator + SSH Tunnel

`factory daemon` defaults to **`127.0.0.1:4170`**, and keeping `--bind 127.0.0.1:4170` is **required for safe deployment** — **never bind to `0.0.0.0` or expose port `4170` directly to an untrusted network** (the daemon intentionally has no built-in multi-user auth/TLS layer in M1; while `factory up --bind` enforces loopback, `factory daemon run`/`start` accepts an explicit `SocketAddr`). Tunnel securely over SSH or Tailscale SSH instead:

```mermaid
flowchart LR
    subgraph Laptop["Your Laptop (Thin Clients Only)"]
        Browser["Browser\nhttp://127.0.0.1:4170"]
        CLI["factory CLI\n(FACTORY_URL=http://127.0.0.1:4170)"]
        TUI["factory tui\n(Live SSE)"]
        RexApp["Rex.app\n(ssh://remote-coord)"]
    end

    subgraph Remote["Remote Coordinator Server (Linux x64 / ARM64)"]
        Tunnel["sshd (127.0.0.1:4170)"]
        Daemon["factory daemon (systemd --user)\nSQLite WAL+FTS5 + Embedded Web UI"]
        Plugin["Optional: factory-plugin-github.mjs"]
        Mem[("Git Factory Memory Repo")]
        LocalW["Local Worker on Coordinator\n(rex + pi + isolated worktrees)"]
        FleetW["(M2) Additional Remote Workers\nover Outbound SSH ControlMaster"]

        Tunnel --> Daemon
        Daemon --> Plugin
        Daemon --> Mem
        Daemon --> LocalW
        Daemon -. "M2 SshTransport" .-> FleetW
    end

    Browser -- "ssh -N -L 4170:127.0.0.1:4170" --> Tunnel
    CLI -- "SSH Local Forward" --> Tunnel
    TUI -- "SSH Local Forward" --> Tunnel
    RexApp -- "rex -S ssh://remote-coord" --> LocalW
```

**Why this topology shines:**
- **Always-On Runs:** Close your laptop during long `implement` / `test_review` / `pr_review_wait` cycles — the remote coordinator keeps polling PR sensors, restacking child PRs, and advancing stages.
- **Zero Public Attack Surface:** Keeping `--bind 127.0.0.1:4170` ensures port `4170` listens only on remote loopback so SSH keys/SSO govern access.
- **Seamless M2 Fleet Hub:** When M2 `SshTransport` ships, this exact remote Coordinator can also dispatch stages outward to additional VPC worker nodes over low-latency private-network SSH!

---

## 2. Server Setup (On the Remote Linux Machine)

### Step 1 — Install `factory` on the Remote Server
Use either **Linuxbrew** or **`mise` (`github:` backend)** (supports both `x86_64` on Ubuntu 22.04+ / Debian 12+ and `aarch64` ARM64):

```sh
# Option A: mise github: backend (zero root privileges required)
mise use -g github:codingfragments/aifragments-factory

# Option B: Linuxbrew
brew tap codingfragments/tap git@github.com:codingfragments/homebrew-tap.git
brew install codingfragments/tap/aifragments-factory
```

Verify the server's worker toolchain (`git`, `rex`, `pi`, optional `gh`):
```sh
factory doctor --verbose
```

### Step 2 — Run `factory daemon` Under `systemd --user` (Recommended)
Create `~/.config/systemd/user/aifragments-factory.service` on the remote Linux server:

```ini
[Unit]
Description=aifragments-factory Coordinator Daemon
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
# Adjust binary path for mise (~/.local/share/mise/shims/factory) or Linuxbrew (/home/linuxbrew/.linuxbrew/bin/factory)
ExecStart=%h/.local/share/mise/shims/factory daemon run --bind 127.0.0.1:4170
# Optional: enable the GitHub PR sensor plugin (ensure `gh auth status` & `node` are on PATH):
# Environment=FACTORY_PR_PLUGIN_CMD=node
# Environment=FACTORY_PR_PLUGIN_ARGS=/home/linuxbrew/.linuxbrew/share/aifragments-factory/plugins/factory-plugin-github/factory-plugin-github.mjs
Restart=on-failure
RestartSec=3
Environment=RUST_LOG=factory_daemon=info,factory_engine=info

[Install]
WantedBy=default.target
```

Enable lingering (so the daemon stays alive after SSH logout) and start the service:
```sh
loginctl enable-linger "$USER"
systemctl --user daemon-reload
systemctl --user enable --now aifragments-factory
systemctl --user status aifragments-factory
```

*(Prefer running manually without systemd? `factory daemon start` detaches cleanly and logs to `~/.aifragments-factory/factoryd.log`.)*

---

## 3. Laptop Setup (Connecting Your Thin Clients)

### Step 1 — Open a Persistent Loopback SSH Tunnel (Fish)
Pick local port `4170` (if you don't run a local coordinator) or another free port like `14170` (if you run BOTH a local coordinator on `4170` and a remote coordinator simultaneously!):

```fish
# Forward local 127.0.0.1:14170 -> remote 127.0.0.1:4170
ssh -N -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 \
  -L 14170:127.0.0.1:4170 remote-coord
```

### Step 2 — Point Your Local `factory` CLI, TUI & Browser at the Tunnel
```fish
set -x FACTORY_URL http://127.0.0.1:14170

# Verify remote coordinator health & version
factory version
factory node list

# Open the embedded Web UI served straight from the remote coordinator!
factory web

# Or launch the native Ratatui TUI with live SSE over the SSH tunnel
factory tui
```
*(Because the embedded Web UI uses same-origin `window.location.origin` in production builds, opening `http://127.0.0.1:14170` works on ANY forwarded local port with zero CORS configuration!)*

### Step 3 — Focusing Remote Agent Panes via Rex
When a run pauses or you want live interactive takeover on the remote coordinator's worker pane:
1. Retrieve the active stage attempt's `mux_handle` (`session_id` and `block_id`) from `GET /api/state` (or from `factory run rex` fallback output):
   ```fish
   set run_id "run-example-id"
   # Inspect mux_handle.session_id and mux_handle.block_id from the daemon snapshot:
   curl -sS "$FACTORY_URL/api/state" \
     | jq --arg r "$run_id" \
       '.stage_attempts[] | select(.run_id == $r and .mux_handle != null) | {id, status, mux_handle}'

   # Focus your local Rex.app client on the remote pane using the verified remote Rex syntax:
   set attempt_id "att-example-id"   # from stage_attempts[].id above
   set session_id "rex-sess-example"
   set block_id "rex-blk-example"
   rex -S ssh://remote-coord focus \
     -s $session_id \
     $block_id
   ```
2. Submitting interactive input inside that remote Rex `pi` pane triggers the exact same `PausedForTakeover` lease; release it via `factory run handback $attempt_id` (using `stage_attempts[].id`) or **Hand Back to Factory** in the Web UI.

---

## 4. Security, Backups & Operations Checklist

| Area | Recommendation |
|---|---|
| **Network Exposure** | Always keep `--bind 127.0.0.1:4170` on the server. Use SSH port forwarding (`-L`) or private Tailscale/WireGuard access — never `--bind 0.0.0.0:4170` on an untrusted network. |
| **Avoiding Accidental Local Auto-Spawn** | Remember: `factory up` probes `--url`/`FACTORY_URL` first and reuses the reachable tunneled daemon. If the tunnel drops on a loopback URL, `factory up` would try to spawn a *local* daemon — prefer `factory web` / `factory tui` / `factory run ...` when targeting a tunneled remote coordinator. |
| **SQLite Backups** | Back up `~/.aifragments-factory/state.db` cleanly using `sqlite3 ~/.aifragments-factory/state.db ".backup '/backups/state.db'"` (safe with SQLite WAL mode). |
| **Factory Memory Repo Sync** | Configure a private Git remote on the server's `memory_root` so durable Memory promotions and Tier-3 Awareness commits can be pushed and audited cleanly. |
| **Logs & Debugging** | View service logs with `journalctl --user -u aifragments-factory -f` (or `factory daemon logs -f` if started via `factory daemon start`). |
