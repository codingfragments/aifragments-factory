# aifragments-factory

A **sovereign, harness-agnostic agentic coding factory** for running parallel, playbook-driven engineering pipelines (`Discover -> Discuss -> Plan -> 1..N Changes [Implement -> Verify -> Sign-Off -> PR Wait -> Merge] -> Closing Docs`) across multiple projects and repositories — starting on a single local node (`LocalTransport`) with zero-inbound one-way outbound SSH multi-node fleets (`SshTransport`) designed for M2.

> **Status:** **Milestone M1b Cockpit Implemented (Ready for M1 Live Dogfooding Verification)** — Rust Coordinator Daemon (`factoryd`), SvelteKit 2 Mission Control UI (`web/`), Native Ratatui TUI Cockpit (`factory-tui`), Pi extension bridge (`factory-bridge.ts`), and external JSON-RPC 2.0 stdio GitHub PR sensor/ops plugin (`plugins/factory-plugin-github/`). Next up: live M1 dogfooding exit check, followed by **M2 (One-Way Outbound SSH Fleet & Herder Fallback)**.

## Quick Start (Fish Shell)

```fish
# 1. Install frontend dependencies once
mise run web-install

# 2. Run the daemon in isolated --demo mode (or `mise run start` for live Rex + Pi)
mise run start-demo

# 3. Open either the Browser Mission Control UI or Native Ratatui TUI Cockpit
mise run web-dev      # http://localhost:5173 (or ?demo=1 with zero backend)
mise run tui-demo     # standalone native terminal cockpit (or `mise run tui` for live daemon)

# 4. Run the full verification gate (Rust fmt, Clippy -D warnings, cargo test, Bun, SvelteKit)
mise run check
```

## Workspace Overview

- **10-Crate Acyclic Rust Workspace (`crates/`):** `factory-domain` (pure contracts + `ts-rs`) → `factory-store` (SQLite WAL+FTS5), `factory-memory` (6-dimension Orthogonal Hybrid Memory contracts, FTS5 indexing, `compile_memory_slice` + `compile_memory_slice_v2`, and crash-safe Git Awareness Journal), `factory-transport` (`LocalTransport` shipped; `SshTransport` planned for M2), `factory-mux` (`RexAdapter`), `factory-plugins` (JSON-RPC 2.0 stdio host) → `factory-harness` (`PiHarnessAdapter` + PTY fallback) → `factory-engine` (Workflow v2 DAG, versioned `Plan` → 1..N `Change`s, squash-safe stacked PR restacking & `merge-verifier`) → `factory-daemon` (`factoryd`) & `factory-tui` (`factory-tui`).
- **Mission Control Web UI (`web/`):** SvelteKit 2 / Svelte 5 + Tailwind CSS v4 with WCAG AA Catppuccin Macchiato (dark) & Latte (light) themes, 7-column semantic Swimlane Kanban, interactive branching DAG Task-History Graph, web-native `ask`/`brief`/`grill`/`StageApproval`/`HumanStageDecision` gates, 6-Pillar Factory Hub, Static Demo Mode, and Global Local Feedback.
- **Native Ratatui TUI Cockpit (`crates/factory-tui`):** Terminal cockpit with 7-column semantic summary bar, Runs list + ASCII branching Task-History DAG, interactive modals for all 5 gate types, one-key Rex focus jump (`x`), Global Local Feedback (`f`), Catppuccin theme toggle (`t`), and standalone `--demo` mode.
- **Pi Harness Bridge (`extensions/pi-factory-bridge/`):** Always-interactive `pi.dev` inside Rex with Human Takeover Lease, ordered model failover, budget caps, and structured gate mailboxes.
- **External Vendor Plugins (`plugins/`):** Strictly out-of-process JSON-RPC 2.0 stdio plugins (starting with `plugins/factory-plugin-github/factory-plugin-github.mjs`), keeping `crates/factory-*` 100% vendor-neutral.

## Documentation

### Core Docs (Evergreen / User-Facing Foundation)
- [Hands-On Quickstart Tutorial](docs/tutorial.md) — Step-by-step walkthrough from the 5-minute demo tour to onboarding your local node/project and running your first live Workflow v2 pipeline.
- [Installing & Releasing (`mise` & Homebrew)](docs/releasing.md) — Installing prebuilt `factory` releases via `mise use -g github:...` or `codingfragments/homebrew-tap`, and cutting multi-target releases.
- [Quickstart & CLI/API Reference](docs/quickstart.md) — Running `factoryd` (`--demo` or live), SvelteKit UI, Native `factory-tui` cockpit, HTTP/SSE endpoints, external PR plugin wiring, and verification commands.
- [Core Concepts](docs/concepts.md) — Work hierarchy (`Project → Requirement → Run → Plan → Change → StageAttempt`), Workflow v2 stage kinds (`harness`/`human`/`wait`/`change_loop`), interactive gates, stacked PRs + `merge-verifier`, Personas, and 6-dimension Orthogonal Hybrid Memory + Awareness Feed.
- [System Architecture](docs/architecture.md) — 10-crate workspace topology, Coordinator daemon, Dual UI (SvelteKit + Native Ratatui TUI), zero-inbound transport seam (`LocalTransport` now, one-way `SshTransport` in M2), `Rex`/`Herder` multiplexer seam, and two-tier `HarnessAdapter` (`pi.dev` first).
- [Plugin Architecture](docs/plugins.md) — Vendor-neutral out-of-process JSON-RPC 2.0 stdio host (`factory-plugins`), shipped GitHub PR sensor/ops plugin (`pr.poll`, `pr.retarget_base`, `pr.merge`), and extension points.

### Planning Docs (Strategy, RFCs & Decisions)
- [Product Brief](docs/planning/product-brief.md) — Vision, beachhead ICP, Day-1 adoption triggers, Open-Core model, and core invariants.
- [Market Positioning](docs/planning/positioning.md) — Competitive matrix, positioning statement, and messaging pillars.
- [Roadmap](docs/planning/roadmap.md) — M0–M3 phased delivery plan, M1 meaningful-hints checklist, and M1 dogfooding exit criterion.
- **Technical RFCs & Decision Records:**
  - [RFC-001: NodeTransport, MultiplexerAdapter (Rex / Herder) & One-Way SSH Sync](docs/planning/rfcs/RFC-001-transport-multiplexer-sync.md)
  - [RFC-002: HarnessAdapter & Always-Interactive Pi Extension Bridge](docs/planning/rfcs/RFC-002-pi-harness-adapter.md)
  - [RFC-003: Rust Workspace, DAG State Machine, Interactive Web Gates & Hybrid Layered Memory](docs/planning/rfcs/RFC-003-dag-gates-layered-memory.md)
  - [RFC-004: Generalized Workflow v2, First-Class Plans/Changes, PR Sensors, Stacked PRs & Orthogonal 6-Dimension Memory](docs/planning/rfcs/RFC-004-workflow-v2-plans-stacked-prs-orthogonal-memory.md)
  - [Decision Record: Workflow v2, Plans, Stacked PRs & Orthogonal Memory Briefing](docs/planning/decisions/2026-workflow-v2-plans-memory-briefing.md)
