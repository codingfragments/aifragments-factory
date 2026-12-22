# System Architecture

**aifragments-factory** is built around a standalone **Coordinator Daemon** that drives local and remote worker nodes strictly over **coordinator-initiated connections**, with thin **Browser** and **Terminal** clients attached over a single local API.

---

## 1. High-Level Topology

```mermaid
flowchart TB
    subgraph Coord["Coordinator Machine"]
        Web["Browser UI\n(SvelteKit + Tailwind CSS v4)"]
        TUI["Native TUI Cockpit\n(Ratatui)"]
        API["Coordinator Daemon\n(HTTP + SSE API)"]
        DAG["Workflow v2 Orchestrator\n& Gate / Sensor Engine"]
        DB[("SQLite WAL + FTS5\n& Artifact Store")]
        Reg["Central Registry\n(Personas, Skills, Workflows, 6-Dim Memory)"]
        Plugins["Out-of-Process Plugin Host\n(JSON-RPC 2.0 over stdio)"]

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

## 2. Core Components & Workspace Layering

### Coordinator Daemon & Acyclic Cargo Workspace
> **Implementation Runtime:** **Rust (Edition 2024)** — 11-crate acyclic Cargo workspace using `tokio`, `axum`, `rusqlite` (`bundled` SQLite WAL + FTS5), `ratatui`, and `ts-rs` (generated TypeScript contracts shared with the SvelteKit UI):
> - **Pure Domain:** `factory-domain` (zero I/O, zero async runtime, zero DB deps; exports `web/src/lib/generated/`).
> - **Base Adapters & Persistence (depend only on `factory-domain`):** `factory-store`, `factory-memory`, `factory-transport`, `factory-mux`, `factory-plugins`.
> - **Harness Layer:** `factory-harness` (`PiHarnessAdapter` + PTY fallback over `NodeTransport` & `MultiplexerAdapter`).
> - **Orchestration Engine:** `factory-engine` (Workflow v2 state machine, versioned `Plan` → 1..N `Change`s, zero-harness `human`/`wait` stages, squash-safe stacked PR restacking & `merge-verifier`, deterministic Cross-Arch & Living-Docs checks).
> - **Composition Roots & Clients:** `factory-daemon` (`factoryd` + embedded SvelteKit Web UI), `factory-tui` (native Ratatui terminal cockpit), and `factory-cli` (single unified `factory` release binary).

The daemon owns all durable state, scheduling, artifact storage, durable memory FTS5 indexing & Awareness Journal recovery (plus separate coordinator-local Task memory storage), persona/skill bundling, and out-of-process plugin execution. Closing a browser tab or TUI never interrupts running agents.

### Dual Thin Clients
Both UIs consume the exact same Coordinator HTTP + SSE API (`GET /api/state`, `GET /api/events`, `/api/gates/*`, `/api/stages/*`, `/api/runs/*` (events, comments, abort), `/api/requirements/*` (start, archive, comment-pr-link), `/api/personas*`, `/api/harness-types*`, `/api/harnesses*`, `/api/nodes/{id}/harnesses`, `/api/projects/{id}/harness`, `/api/workflows`, `/api/memory/*`, `/api/feedback*`):
1. **Browser UI (SvelteKit 2 / Svelte 5 + Tailwind CSS v4):**
   - **7-Column Semantic Swimlane Kanban (`/`):** Parallel status across all projects, repositories, and mixed Workflow v2 playbooks (`intake`, `discover`, `plan`, `implement`, `verify`, `pr_and_merge`, `done`), showing private per-card stage labels, `Human Gate`/`External Wait` badges, Plan/Change progress, and attention alerts.
   - **Interactive Branching Task-History DAG (`/runs/[id]`):** Renders `Requirement → Run → Outer Stages & Plans (v1..vN) → Changes (logical depends_on vs. Git stacked PR lineage) → StageAttempts` with a synchronized Node Inspector & Inline Artifact Viewer.
   - **Interactive Gate Workspace:** Native web flows for `ask`, `brief`, `grill`, `StageApproval`, and zero-harness `HumanStageDecision` (with optional validated `plan.yaml` editing), plus live steering, handback, and one-click Rex focus switching.
   - **6-Pillar Factory Hub (`/hub`):** Full Persona CRUD (with lossless structured MCP allowlist editor), Workflow v2 Playbook Catalog, Skills/Extensions & Persona-Layer MCP audit, 6-Dimension Memory Explorer (FTS5 search over the 5 durable Git-backed dimensions & configured in-repo docs, plus demo Task entries) + Awareness Feed (1-click Acknowledge/Revert), Nodes & Plugins, and Telemetry Rollup.
2. **Native TUI Cockpit (`crates/factory-tui`):**
   - Fast terminal overview with a 7-column semantic summary bar, selectable Runs list + **ASCII Branching Task-History DAG**, Pending Gates queue, and compact Hub summary.
   - Interactive resolution modals for all 5 gate types (requiring explicit human confirmation), **one-key Rex focus jump (`x`)** with a copyable fallback command modal, **Global Local Feedback (`f`)**, **Catppuccin Macchiato/Latte toggle (`t`)**, and standalone `--demo` mode.

---

## 3. The Three Core Adapter Seams

Keeping local single-node runs and remote multi-node runs behind identical traits guarantees that scaling from one machine to a fleet requires zero orchestrator rewrites.

### Seam 1: `NodeTransport` (Zero-Inbound Networking)
- **Hard Invariant:** Worker nodes **never** open inbound network connections back to the coordinator. No exposed coordinator port, no reverse webhooks, no firewall exceptions.
- **`LocalTransport`:** Executes directly on the coordinator machine for single-node workflows.
- **`SshTransport`:** Uses coordinator-initiated OpenSSH (`ControlMaster` multiplexing, honoring `~/.ssh/config`, `ProxyJump`, and hardware/SSO auth) and `rex -S ssh://HOST`.

#### Stateless Worker Synchronization (Push-Bundle / Pull-Artifacts)
Because workers cannot dial back to the coordinator (currently executed locally via `LocalTransport`, with identical one-way SSH / `rex cp` bundle transfer planned in M2):
1. **Pre-Stage Push:** Before launching a stage, the coordinator builds an immutable, content-addressed **Execution Bundle** containing the resolved Persona, required Skills/Extensions, and a bounded memory slice, and pushes it to the node (`LocalTransport` today; SSH / `rex cp` in M2). *(Note: live stage-bundle orchestration currently invokes `compile_memory_slice` over Global, Project, and Repository docs; `compile_memory_slice_v2` implementing all 6 dimensions and per-scope `task_max_bytes` budgets is implemented in `factory-memory` and ready for live bundle wiring.)*
2. **During Execution:** Coordinator tails structured harness/multiplexer events over the outbound channel (and captures byte-exact git diffs via `NodeTransport::exec_raw` during conflict verification).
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

- **SQLite (WAL mode + FTS5):** Embedded single-file state store on the coordinator holding projects, repositories, requirements, Workflow v2 runs, versioned Plans, Changes, per-repo PRs, stage attempts, external waits, gate decisions, FTS5 index (`memory_docs`/`memory_fts`) over the 5 durable Git-backed Orthogonal Memory dimensions + configured in-repo docs, separate coordinator-local `task_memory_entries`, crash-safe Awareness Journal, local feedback, and raw execution telemetry.
- **Artifact Store:** Content-addressed directory under the coordinator data root storing stage outputs (`discovery.md`, `plan.md`, diffs, arch-check reports, session transcripts).
- **Atomic Admission & BMAD Concurrency Control (`factory-engine` + `factory-store`):** Every `kind: harness` stage launch passes through `StageAdmissionController::admit_or_park`, which atomically reserves a slot (`stage_attempts.admitted_at_ms`) inside one SQLite `BEGIN IMMEDIATE` transaction enforcing `PausedForTakeover` veto, per-Node caps (`Node.max_concurrent_stages`), per-Plan Change caps (`max_concurrent_changes`), and strict FIFO ordering across both Plans and Nodes. `analyze_plan_concurrency` evaluates Change DAG waves (exact Dilworth width for `theoretical_max_parallelism`) and detects `same_repo_path_overlap`, `shared_resource_contention`, `undeclared_topology_dependency`, and `same_repo_hotspot_without_paths` hazards prior to `change_loop` signoff (`GET /api/runs/{run_id}/concurrency-report`, `POST /api/runs/{run_id}/analyze-plan`).
- **Retroactive Observability:** Every stage emits normalized event records (timing, model used, fallback transitions, retries, token/cost fields when available, gate wait time) from Milestone 0 onward so Session Insights, Cost Control, and AI/Agent Observability plugins work cleanly over historical runs.
