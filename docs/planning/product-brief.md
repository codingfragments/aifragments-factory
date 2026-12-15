# Product Brief — aifragments-factory (Seed Stage)

> **Status:** Planning / Pre-Implementation (v0.1)  
> **Working Codename:** `aifragments-factory`

---

## 1. Executive Summary

**aifragments-factory** is a **sovereign, harness-agnostic agentic coding factory** designed for engineers and teams who want to run parallel, end-to-end AI coding pipelines (`Discover -> Plan -> Implement -> Test -> Review/Arch/Docs -> PR/Deploy`) across their own machines without handing source code to a cloud SaaS or locking into a single coding harness.

It combines:
- **Structured SDLC orchestration** with interactive human gates (web-native `ask`, `brief`, and `grill` workflows during Discovery & Planning) plus **Cross-Architecture** and **Living Documentation** checks,
- **Parallel Control & Intervention UX** — Swimlane Kanban + task-history DAG graph + native TUI cockpit + **one-click Rex pane/session switching** directly to any agent needing human input,
- **Centralized, Portable Engineering Intelligence** — versioned Personas (with ordered model failovers and budget caps), centralized Skills/Extensions, and a 4-layer Hybrid Memory system, and
- **Zero-Inbound Multi-Node Compute** — coordinator-initiated one-way SSH using `rex` (with `herder` fallback), starting cleanly on a single node for immediate dogfooding.

---

## 2. Target Customer (ICP) & Expansion Motion

### Day-1 Beachhead: Staff & Principal Engineers ("The Parallel Operator")
- **Profile:** Senior ICs, tech leads, and architects juggling 3–8 concurrent requirements across multiple repositories and worktrees.
- **Core Pain:** Raw CLI agent tabs collapse under parallel context switching — prompts aren't repeatable, agents stall silently waiting for input, tribal architecture rules get violated, docs drift, and valuable repo learnings vanish when sessions end.
- **Why They Switch on Day 1:**
  1. Repeatable multi-stage SDLC loops with high-leverage Plan & PR human gates.
  2. Instant visibility into which parallel agent needs intervention, UI-driven output inspection and steering, and one-click/one-key switching of a Rex pane directly to the target agent.
  3. Centralized Personas, Skills/Extensions, and Layered Memory that immediately improve consistency across projects.

### Natural Expansion Path
1. **Small-to-Mid Product Engineering Teams (5–30 devs):** Adopt Git-shared Personas, Skills, and Memory Layers 0–2 so every engineer and agent enforces the same architecture, review, and docs bar.
2. **Enterprise Platform / DevEx Teams:** Roll out zero-inbound SSH fleets across internal devboxes/VPCs, plug in internal tooling (e.g., cloud workspaces, internal CLIs, cost/observability suites) via the public Plugin SDK, and enforce budget caps and governance.

---

## 3. Business & Distribution Model

- **Open-Core**
  - **Open Core (Apache-2.0 / MIT):** Local & personal SSH multi-node Coordinator Daemon, SvelteKit Browser UI, Native TUI Cockpit, `pi.dev` & community Harness Adapters, `rex` / `herder` Multiplexer Adapters, Hybrid Layered Memory, and the public JSON-RPC Plugin SDK.
  - **Commercial Team / Enterprise Tier:** Multi-user team control plane, SSO/RBAC, shared fleet scheduling & quota governance, org-wide Session Insights / Cost Control / AI Observability suites, and enterprise connector plugins.

---

## 4. Non-Negotiable Product Invariants

1. **Vendor-Neutral Core:** Zero internal/proprietary tooling (such as Datadog workspaces, `pup` CLI, or internal cost backends) in core. Every vendor integration attaches as an optional external plugin.
2. **Zero-Inbound Worker Networking:** Coordinator always initiates via local exec or outbound SSH. Workers never need inbound access to the coordinator.
3. **Human Escape Hatch Always One Action Away:** Any automated stage can be inspected, steered from the UI, or taken over directly in its live Rex pane.
4. **Meaningful Hints in M1:** Every major future pillar (Centralized Config, Personas, Skills/Extensions, Multi-Layer Memory, Multi-Node Fleet, Plugin Registry, Cost & Session Insights) must have a real, schema-backed, visible foothold in M1 — never dead mock UI, and never hidden until M3.
5. **Dogfooding First:** M1 must be usable on a single node to build and open PRs for M2 features concurrently.

---

## 5. Locked Stack & Remaining Pre-Launch Decisions

- **Locked Runtime Stack:**
  - **Coordinator Daemon & Native TUI:** **Rust** (`tokio` + `axum` + `rusqlite` bundled WAL/FTS5 + `ratatui` + `ts-rs`)
  - **Browser UI:** **SvelteKit + Tailwind CSS v4** (consuming generated Rust TypeScript contracts)
  - **Plugin Boundary:** Out-of-process JSON-RPC 2.0 over stdio (language-agnostic)
- **Open Before External Launch:**
  - **Standalone Brand Name:** Decide whether to keep `aifragments-factory` or adopt a dedicated startup product name before external launch.
