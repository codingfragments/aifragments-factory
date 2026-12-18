# Onboarding Guide 2 — Multiple Worker Nodes Registered (Local Coordinator + Remote Fleet)

> **Support Status:** **Architectural Seam Shipped in `v0.1.0` — Remote Scheduling Activates in Milestone M2**  
> **What Works Today (`v0.1.0`):** `NodeRecord`, `NodeId` propagation across attempts & mux handles, `NodeTransport` (including `exec_raw`), `RexAdapter` (`-S ssh://HOST`), and Web Hub / TUI node readiness views (`local` + M2 SSH hint).  
> **What Arrives in M2:** `SshTransport` (OpenSSH `ControlMaster` + coordinator-initiated multiplexed per-host SSH watcher + `tar | ssh` bundle sync), dynamic multi-node registration & placement scheduler, and `HerderAdapter` fallback for non-Rex Linux boxes.  
> **Need Remote Compute Today?** Use **[Onboarding Guide 3 — Remote Coordinator Server](remote-coordinator.md)**, which runs `factory` on a remote devbox today over a loopback SSH tunnel!

All shell examples use **fish** syntax.

---

## 1. Zero-Inbound Multi-Node Topology (How M2 Works)

```mermaid
flowchart LR
    subgraph Laptop["Coordinator Machine (Your Laptop — Behind NAT / VPN)"]
        UI["Browser UI + factory CLI + factory tui"]
        Coord["factory daemon\n(SQLite WAL+FTS5 + Memory + Bundles)"]
        UI --> Coord
    end

    subgraph WorkerA["Worker Node A: devbox-eu-1 (Linux / Rex)"]
        RexA["rex server (ssh://devbox-eu-1)"]
        PiA["Isolated Worktrees + pi + factory-bridge.ts"]
        RexA --> PiA
    end

    subgraph WorkerB["Worker Node B: gpu-box-2 (Linux / Herder fallback)"]
        HerdB["herder daemon"]
        PiB["Isolated Worktrees + pi + factory-bridge.ts"]
        HerdB --> PiB
    end

    Coord -- "Outbound SSH ONLY (ControlMaster)\npush bundle · tail events.jsonl · pull artifacts · rex focus" --> RexA
    Coord -- "Outbound SSH ONLY (ControlMaster)\n0 inbound ports to coordinator" --> HerdB
```

### Non-Negotiable Fleet Invariants
1. **Zero Inbound Connections to Coordinator:** Worker boxes **never** dial back to your laptop. No exposed coordinator port, no reverse tunnels, no corporate firewall exceptions, and full compatibility with laptop sleep/Wi-Fi roaming.
2. **Stateless Workers (Push-Bundle / Pull-Artifacts):** All durable state (`state.db`, Factory Memory Repo, artifacts, audit logs) stays on the Coordinator. Before each stage, the Coordinator pushes an immutable Execution Bundle over outbound SSH (`tar | ssh` / `rex cp`), polls `events.jsonl` over a single multiplexed per-host SSH watcher, and pulls back artifacts and byte-exact diffs (`NodeTransport::exec_raw`).
3. **Worker-Local Secret Hygiene:** API keys and MCP credentials (`env_passthrough` variable names) live strictly on the worker host — never transmitted in CLI argv, `rex --env`, or Execution Bundles.

---

## 2. Preparing Remote Worker Nodes Today (Ready for M2 Day 1)

You can prepare and verify your remote Linux/macOS worker hosts right now so they plug straight into M2 `SshTransport`:

### Step 1 — Configure Passwordless OpenSSH `ControlMaster` on Your Coordinator
Add each worker host to `~/.ssh/config` (honoring `ProxyJump`, bastion hosts, hardware keys, or SSO SSH certificates):

```text
Host devbox-eu-1
  HostName 10.24.8.15
  User dev
  ControlMaster auto
  ControlPath ~/.ssh/cm-%r@%h:%p
  ControlPersist 10m
  ServerAliveInterval 30
  ServerAliveCountMax 3
```

Test non-interactive batch connectivity from your laptop:
```fish
ssh -o BatchMode=yes devbox-eu-1 'uname -a && git --version'
```

### Step 2 — Install Worker Toolchain on Each Remote Box
Every worker node needs:
- `git` (with access to clone/fetch/push target repositories)
- `rex` *(primary multiplexer — recommended for instant `rex -S ssh://devbox-eu-1` focus switching)* — or `herder` *(M2 fallback for minimal Linux containers where `rex` cannot be installed)*
- `pi` 1.8+ with worker-local `~/.pi/agent/auth.json` and `models.json`
- A dedicated work directory (e.g., `/home/dev/.aifragments-factory/work`) with fast NVMe storage for concurrent git worktrees.

Verify remotely from your laptop:
```fish
ssh devbox-eu-1 'git --version && rex --version && pi --version'
```

### Step 3 — Verify Remote Rex Connectivity (`rex -S ssh://...`)
```fish
rex -S ssh://devbox-eu-1 ls
```
Confirm Rex.app on your laptop can attach to `ssh://devbox-eu-1` so one-click / one-key Rex focus switching works seamlessly across nodes.

### Step 4 — Pre-Clone Base Repositories & Worker Env Vars
- Clone each target repository onto the worker node (or let M2 workspace prep mirror it under `work_root`).
- Configure any `env_passthrough` environment variables referenced by Persona MCP allowlists in the worker's shell environment / secrets manager (remember: `factory` passes **env var names only**, never raw secret values).

---

## 3. Operational Planning for Multi-Node Fleets

When running multiple worker nodes (e.g., `local` MacBook + `devbox-eu-1` Linux + `heavy-build-1` 64-core server):

| Dimension | Best Practice |
|---|---|
| **Placement Strategy** | Keep interactive `discover`/`discuss`/`plan` stages on `local` (or lowest-latency node) for snappy `ask`/`brief`/`grill` iteration; schedule heavy `implement` / `test_review` Rust/Docker builds onto high-CPU remote Linux workers. |
| **Repo & Branch Parity** | Keep `default_branch` consistent across nodes and configure `git fetch origin` credentials cleanly per worker so squash-safe `git rebase --onto origin/main` restacks succeed unattended. |
| **Takeover Across SSH** | Human Takeover Lease semantics are identical on remote nodes: `factory run rex <run-id>` opens/focuses the remote Rex pane (`ssh://HOST`), and typing inside it pauses coordinator automation until `factory run handback`. |
| **Monitoring Fleet Health** | Check `factory node list` (or Web `/hub?tab=nodes`) to inspect per-node `status` (`online`/`offline`), `transport_kind` (`local`/`ssh`), `mux_kind` (`rex`/`herder`), and `git`/`mux`/`pi` probes. |

---

## 4. What Changes When M2 Ships
In **M2**, registering a remote worker node will attach directly to the existing `NodeRecord` schema (`transport_kind: "ssh"`, `ssh_host: "ssh://devbox-eu-1"`, `work_root: "/home/dev/.aifragments-factory/work"`) and activate `SshTransport` + `HerderAdapter` without changing your Projects, Personas, Workflow v2 playbooks, Web UI, or `factory` CLI commands.
