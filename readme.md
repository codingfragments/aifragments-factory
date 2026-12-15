# aifragments-factory

A **sovereign, harness-agnostic agentic coding factory** for running parallel `Discover -> Plan -> Implement -> Test -> Review -> PR/Deploy` pipelines across multiple projects, repositories, and machines over coordinator-initiated SSH.

> **Status:** Planning phase (v0.1). No implementation code yet.

## Documentation

### Core Docs (Evergreen / User-Facing Foundation)
- [Quickstart & M0 Guide](docs/quickstart.md) — Running `factoryd` (`--demo` or live), SvelteKit UI, API/SSE endpoints, and full verification commands.
- [Core Concepts](docs/concepts.md) — Work hierarchy, configurable SDLC DAG, interactive gates, Cross-Architecture & Living-Docs checks, Personas, and 4-layer Hybrid Memory.
- [System Architecture](docs/architecture.md) — Coordinator daemon, Dual UI (SvelteKit + Native TUI), zero-inbound one-way SSH transport, `Rex`/`Herder` multiplexer seam, and two-tier `HarnessAdapter` (`pi.dev` first).
- [Plugin Architecture](docs/plugins.md) — Vendor-neutral out-of-process JSON-RPC Plugin SDK and extension points.

### Planning Docs (Seed Strategy & Delivery)
- [Product Brief](docs/planning/product-brief.md) — Vision, beachhead ICP, Day-1 adoption triggers, Open-Core model, and core invariants.
- [Market Positioning](docs/planning/positioning.md) — Competitive matrix, positioning statement, and messaging pillars.
- [Roadmap](docs/planning/roadmap.md) — M0–M3 phased delivery plan, M1 meaningful-hints checklist, and dogfooding exit criterion.
- **M0 Technical RFCs:**
  - [RFC-001: NodeTransport, MultiplexerAdapter (Rex / Herder) & One-Way SSH Sync](docs/planning/rfcs/RFC-001-transport-multiplexer-sync.md)
  - [RFC-002: HarnessAdapter & Always-Interactive Pi Extension Bridge](docs/planning/rfcs/RFC-002-pi-harness-adapter.md)
  - [RFC-003: Rust Workspace, DAG State Machine, Interactive Web Gates & Hybrid Layered Memory](docs/planning/rfcs/RFC-003-dag-gates-layered-memory.md)
