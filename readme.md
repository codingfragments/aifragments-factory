# aifragments-factory

A **sovereign, harness-agnostic agentic coding factory** for running parallel `Discover -> Plan -> Implement -> Test -> Review -> PR/Deploy` pipelines across multiple projects, repositories, and machines over coordinator-initiated SSH.

> **Status:** Planning phase (v0.1). No implementation code yet.

## Documentation

### Core Docs (Evergreen / User-Facing Foundation)
- [Core Concepts](docs/concepts.md) — Work hierarchy, configurable SDLC DAG, interactive gates, Cross-Architecture & Living-Docs checks, Personas, and 4-layer Hybrid Memory.
- [System Architecture](docs/architecture.md) — Coordinator daemon, Dual UI (SvelteKit + Native TUI), zero-inbound one-way SSH transport, `Rex`/`Herder` multiplexer seam, and two-tier `HarnessAdapter` (`pi.dev` first).
- [Plugin Architecture](docs/plugins.md) — Vendor-neutral out-of-process JSON-RPC Plugin SDK and extension points.

### Planning Docs (Seed Strategy & Delivery)
- [Product Brief](docs/planning/product-brief.md) — Vision, beachhead ICP, Day-1 adoption triggers, Open-Core model, and core invariants.
- [Market Positioning](docs/planning/positioning.md) — Competitive matrix, positioning statement, and messaging pillars.
- [Roadmap](docs/planning/roadmap.md) — M0–M3 phased delivery plan, M1 meaningful-hints checklist, and dogfooding exit criterion.
