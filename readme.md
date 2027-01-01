# aifragments-factory

A **sovereign, harness-agnostic agentic coding factory** for running parallel, playbook-driven engineering pipelines (`Discover -> Discuss -> Plan -> 1..N Changes [Implement -> Verify -> Sign-Off -> PR Wait -> Merge] -> Closing Docs`) across multiple projects and repositories — starting on a single local node (`LocalTransport`) with zero-inbound one-way outbound SSH multi-node fleets (`SshTransport`) designed for M2.

> **Status:** **`v0.1.0` (Milestone M1b Cockpit Shipped)** — Single self-contained `factory` binary (CLI + Coordinator Daemon + embedded SvelteKit Mission Control Web UI + Native Ratatui TUI Cockpit + embedded `factory-bridge.ts`) distributed via **Homebrew** and **`mise` (`github:` backend)**.

---

## Install & Run in 60 Seconds (Fish Shell)

### Homebrew (Recommended — macOS Apple Silicon & Linux x64/ARM64)
```fish
brew tap codingfragments/tap git@github.com:codingfragments/homebrew-tap.git
brew install codingfragments/tap/aifragments-factory

# Verify local toolchain & explore the interactive demo immediately
factory doctor
factory up --demo
```

### Alternative: `mise` (`github:` Backend)
```fish
mise use -g github:codingfragments/aifragments-factory
mkdir -p ~/.config/fish/completions
factory completions fish > ~/.config/fish/completions/factory.fish
factory up --demo
```

`factory up --demo` starts the background coordinator in isolated demo mode and opens the embedded Mission Control Web UI at `http://127.0.0.1:4170` (or pass `factory up --demo --tui` for the native terminal cockpit). Stop it anytime with `factory daemon stop`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/web-board-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/screenshots/web-board-light.png">
  <img alt="aifragments-factory — 7-Column Semantic Swimlane Kanban (Catppuccin Macchiato / Latte)" src="docs/assets/screenshots/web-board-dark.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/tui-runs-dag-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/screenshots/tui-runs-dag-light.png">
  <img alt="aifragments-factory — Native Ratatui TUI Cockpit with ASCII Branching Task-History DAG" src="docs/assets/screenshots/tui-runs-dag-dark.png">
</picture>

---

## Documentation Map (By Role & Goal)

- **[Coordinator Admin MCP](docs/mcp.md)** — Connect a stdio client locally or via SSH forwarding. Inspect Runs with `factory mcp --read-only` or use scoped operator tools for recovery.

### Fast Start (5–15 Minutes)
- **[Quickstart Cheat Sheet](docs/quickstart.md)** — Fast install, core `factory` CLI commands, global flags (`--url`, `--json`, `--no-color`), `brew services`, and HTTP/SSE reference.
- **[Hands-On Tutorial](docs/tutorial.md)** — Step-by-step CLI walkthrough: 5-minute demo tour → onboarding your first local Git project (`factory project add`) → running a live Workflow v2 pipeline (`factory run start`).

### Deep Dives & Operator Manuals
- **[Scoped Access & Operator Audit](docs/auth-and-audit.md)** — Grant read, intake, operator or admin access, recover runs from the CLI and inspect decisions in the Web UI.
- **[Coordinator Diagnostics & Unblocking](docs/diagnostics-and-unblocking.md)** — Inspect timelines, waits, PR events, gates and verified artifacts over HTTP; recover stalled work without editing SQLite or overriding Human Takeover.
- **[Complete User Manual (Web UI, TUI, CLI & Advanced Settings)](docs/manual.md)** — Detailed guide to the Web Mission Control views, the 6-Pillar Factory Hub, the Ratatui TUI cockpit, principal CLI options, project/persona/workflow policies, and tuning parameters.
- **[Workflow v2 Playbook Catalog & Methodologies](docs/workflows/README.md)** — Summary, index, selection guide, and dedicated per-workflow documentation for all 10 built-in playbooks (`feature-sdlc-v2`, `bugfix-fast-v2`, `refactor-stacked-v2`, `research-spike-v2`, `doc-sync-v2`, `gsd-waves-v2`, `superpowers-tdd-v2`, `openspec-brownfield-v2`, `ralph-oracle-v2`, `bmad-agile-v2`) plus [optional future roadmap ideas](docs/workflows/future-roadmap.md).
- **[Core Concepts & Canonical Glossary](docs/concepts.md)** — Deep dive for ICs, Staff Architects, and Platform Engineers: entity hierarchy, Workflow v2 state machine, zero-harness `human`/`wait` stages, `rebase_on_main` vs. squash-safe `stacked` PRs + `merge-verifier`, Human Takeover Lease, 3-layer opt-in MCP isolation, 6-dimension Orthogonal Hybrid Memory, and A–Z Glossary.
- **[System Architecture](docs/architecture.md)** — 11-crate acyclic Rust workspace, Coordinator daemon, dual thin clients, zero-inbound transport seam (`LocalTransport` now, one-way `SshTransport` in M2), `Rex`/`Herder` multiplexer seam, and two-tier `HarnessAdapter`.
- **[Plugin Architecture](docs/plugins.md)** — Vendor-neutral JSON-RPC 2.0 stdio host (`factory-plugins`), shipped GitHub PR sensor/ops plugin (`pr.poll`, `pr.retarget_base`, `pr.merge`), and extension points.

### Deployment & Onboarding Guides (Choose Your Topology)
1. **[Guide 1 — Single-Node on Your Laptop / Notebook](docs/onboarding/single-node-notebook.md)** *(Works out-of-the-box today)* — Day-1 individual operator setup with Homebrew, `brew services`, local Rex + Pi, Git Factory Memory Repo, and multi-repo onboarding.
2. **[Guide 2 — Multiple Worker Nodes Registered](docs/onboarding/multi-node-fleet.md)** *(Prep today + M2 fleet blueprint)* — Zero-inbound SSH worker preparation (`ControlMaster`, `ProxyJump`, `rex -S ssh://HOST`), security & secret hygiene, and exact M1 vs. M2 scheduling boundaries.
3. **[Guide 3 — Remote Coordinator Server (Single or Multi-Node)](docs/onboarding/remote-coordinator.md)** *(Works today via loopback SSH tunnel)* — Running `factory daemon` on a dedicated remote Linux devbox under `systemd --user` with zero exposed public ports, connecting your laptop's Browser, `factory` CLI, `factory tui`, and Rex over SSH port forwarding or Tailscale SSH.

### Releasing, Contributing & Planning
- **[Installing & Releasing (`mise` & Homebrew)](docs/releasing.md)** — Prebuilt targets, SLSA build provenance, and cutting `vX.Y.Z` tags.
- **[Roadmap](docs/planning/roadmap.md)** — M0–M3 phased delivery plan and M1 dogfooding exit criterion.
- **[Product Brief](docs/planning/product-brief.md)** & **[Market Positioning](docs/planning/positioning.md)**
- **Technical RFCs & Decisions:**
  - [RFC-001: NodeTransport, MultiplexerAdapter (Rex / Herder) & One-Way SSH Sync](docs/planning/rfcs/RFC-001-transport-multiplexer-sync.md)
  - [RFC-002: HarnessAdapter & Always-Interactive Pi Extension Bridge](docs/planning/rfcs/RFC-002-pi-harness-adapter.md)
  - [RFC-003: Rust Workspace, DAG State Machine, Interactive Web Gates & Hybrid Layered Memory](docs/planning/rfcs/RFC-003-dag-gates-layered-memory.md)
  - [RFC-004: Generalized Workflow v2, Plans/Changes, PR Sensors, Stacked PRs & Orthogonal Memory](docs/planning/rfcs/RFC-004-workflow-v2-plans-stacked-prs-orthogonal-memory.md) ([Decision Record](docs/planning/decisions/2026-workflow-v2-plans-memory-briefing.md))
  - [RFC-005: Unified `factory` CLI, Embedded Web UI, Multi-Target Releases & Homebrew Tap](docs/planning/rfcs/RFC-005-cli-packaging-release-homebrew.md)
