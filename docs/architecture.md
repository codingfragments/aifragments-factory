# System Architecture

**aifragments-factory** is built around a standalone **Coordinator Daemon** that drives local and remote worker nodes strictly over **coordinator-initiated connections**, with thin **Browser** and **Terminal** clients attached over a single local API.

---

## 1. High-Level Topology

```mermaid
flowchart TB
    subgraph Coord["Coordinator Machine"]
        Web["Browser UI\n(SvelteKit + Tailwind CSS v4)"]
        TUI["Native TUI Cockpit"]
        API["Coordinator Daemon\n(HTTP + WebSocket/SSE API)"]
        DAG["DAG Orchestrator\n& Gate Engine"]
        DB[("SQLite WAL + FTS5\n& Artifact Store")]
        Reg["Central Registry\n(Personas, Skills, Extensions, Memory)"]
        Plugins["Out-of-Process Plugin Host\n(JSON-RPC over stdio)"]

        Web --> API
        TUI --> API
        API --> DAG
        DAG --> DB
        DAG --> Reg
        DAG --> Plugins
    end

    subgraph Transport["NodeTransport Seam"]
        Local["LocalTransport\n(Single-Node)"]
        SSH["SshTransport\n(One-Way Outbound SSH Only)"]
    end

    DAG --> Local
    DAG --> SSH

    subgraph LocalNode["Local Worker Node"]
        RexL["MultiplexerAdapter: Rex\n(Fallback: Herder / tmux)"]
        PiL["HarnessAdapter: pi.dev\n(Isolated Git Worktrees)"]
        RexL --> PiL
    end

    subgraph RemoteNode["Remote Worker Node (No Inbound to Coordinator)"]
        RexR["MultiplexerAdapter: Rex via ssh://\n(Fallback: Herder / tmux)"]
        PiR["HarnessAdapter: pi.dev / Others\n(Synced Bundle + Git Worktrees)"]
        RexR --> PiR
    end

    Local --> RexL
    SSH -- "Coordinator-Initiated SSH\n(exec, cp, events, focus)" --> RexR
```

---

## 2. Core Components

### Coordinator Daemon
> **Implementation Runtime:** **Rust** — Cargo workspace using `tokio` (async runtime), `axum` (HTTP/WebSocket/SSE API), `rusqlite` (`bundled` SQLite WAL + FTS5), `ratatui` (native TUI cockpit), and `ts-rs` (generated TypeScript contracts shared with the SvelteKit UI). Keep crates small and modular for fast incremental builds and `cargo nextest` loops.

The daemon owns all durable state, scheduling, artifact storage, memory indexing, persona/skill bundling, and plugin execution. Closing a browser tab or TUI never interrupts running agents.

### Dual Thin Clients
Both UIs consume the exact same Coordinator HTTP + WebSocket/SSE API:
1. **Browser UI (SvelteKit + Tailwind CSS v4):**
   - **Swimlane / Kanban View:** Parallel status across all projects, repositories, and requirements, highlighting runs that need human intervention or gate approval.
   - **Graph-Based Task History View:** Single-requirement DAG showing every stage attempt, retry/backtrack loop, model failover event, diff, and artifact.
   - **Interactive Gate Workspace:** Native web flows for structured decisions (`ask`), paced briefings (`brief`), and adversarial plan checks (`grill`), plus live output streaming, steering, and one-click Rex session switching.
   - **Factory Hub:** Management views for Personas, Skills/Extensions, Multi-Layer Memory, Nodes, Plugins, and Run Telemetry.
2. **Native TUI Cockpit (`Ratatui`):**
   - Fast terminal overview of active runs, current stages, and pending interventions/approvals.
   - Quick actions (approve, pause, steer) and **one-key Rex focus switching** straight to the target agent's pane.

---

## 3. The Three Core Adapter Seams

Keeping local single-node runs and remote multi-node runs behind identical traits guarantees that scaling from one machine to a fleet requires zero orchestrator rewrites.

### Seam 1: `NodeTransport` (Zero-Inbound Networking)
- **Hard Invariant:** Worker nodes **never** open inbound network connections back to the coordinator. No exposed coordinator port, no reverse webhooks, no firewall exceptions.
- **`LocalTransport`:** Executes directly on the coordinator machine for single-node workflows.
- **`SshTransport`:** Uses coordinator-initiated OpenSSH (`ControlMaster` multiplexing, honoring `~/.ssh/config`, `ProxyJump`, and hardware/SSO auth) and `rex -S ssh://HOST`.

#### Stateless Worker Synchronization (Push-Bundle / Pull-Artifacts)
Because workers cannot dial back to the coordinator:
1. **Pre-Stage Push:** Before launching a stage, the coordinator builds an immutable, content-addressed **Execution Bundle** containing the resolved Persona, required Skills/Extensions, and relevant Memory Layers 0–2 slice, and pushes it to the node via local copy or SSH / `rex cp`.
2. **During Execution:** Coordinator tails structured harness/multiplexer events over the outbound channel.
3. **Checkpoint Pull:** On stage completion, pause, or failure, the coordinator pulls back structured artifacts, git diffs, session transcripts, and usage metrics into SQLite and the local artifact store.

### Seam 2: `MultiplexerAdapter` (`Rex` Primary, `Herder` Fallback)
- **`RexAdapter` (Primary):** Leverages native Rex capabilities (`rex new`, `rex window new`, `rex run`, `rex events --json`, `rex capture`, `rex send`, `rex cp`, `rex -S ssh://HOST`, and client focus actions).
- **`HerderAdapter` (Fallback):** Targets nodes where `rex server` cannot be installed (e.g., minimal containers or restricted Linux environments), preserving session persistence, output capture, and input injection behind the same interface.
- **Live Rex Focus Switching:** Every running stage records `(node_id, session_id, window_id, block_id)` so a user clicking *"Open in Rex"* in the Browser UI or pressing a key in the TUI switches their Rex client directly to that agent's pane.

### Seam 3: `HarnessAdapter` (Two-Tier Control, `pi.dev` First)
To avoid lock-in to any single coding agent while still getting reliable automation and telemetry, every harness implements five operations:
1. `prepare_env(bundle)` — materializes centralized skills, extensions, and persona config into an isolated profile.
2. `start_step(worktree, persona, prompt, model_policy)` — launches the harness inside the multiplexer block.
3. `stream_events()` — emits normalized lifecycle events (progress, tool calls, intervention requests, token/cost usage, model failover, completion).
4. `steer_or_abort(input)` — sends mid-run human guidance or stops cleanly.
5. `collect_artifacts()` — extracts final structured outputs, diffs, and transcripts.

**Two-Tier Execution Strategy:**
- **Tier 1 — Structured Harness Control (Preferred):** For `pi.dev`, launches **always-interactive `pi` directly inside the Rex pane** alongside a bundled **`factory-bridge` Pi extension** (`-e`) that streams normalized JSONL events, handles mid-run steering/failover/abort, and exposes blocking `factory_ask`/`factory_brief`/`factory_grill` tools over a strictly coordinator-polled file mailbox — giving both deterministic orchestration and zero-switch live Rex takeover.
- **Tier 2 — Multiplexer PTY Fallback:** For future harnesses without a structured extension or RPC protocol, falls back to Rex PTY scraping (`rex capture` / `rex send` + sentinel markers) so any CLI coding agent can still participate in the factory.

---

## 4. Storage & Observability Foundation

- **SQLite (WAL mode + FTS5):** Embedded single-file state store on the coordinator holding projects, requirements, DAG runs, stage attempts, gate decisions, FTS index over Git-backed Memory Layers 0–2, and raw execution telemetry.
- **Artifact Store:** Content-addressed directory under the coordinator data root storing stage outputs (`discovery.md`, `plan.md`, diffs, arch-check reports, session transcripts).
- **Retroactive Observability:** Every stage emits normalized event records (timing, model used, fallback transitions, retries, token/cost fields when available, gate wait time) from Milestone 0 onward so Session Insights, Cost Control, and AI/Agent Observability plugins work cleanly over historical runs.
