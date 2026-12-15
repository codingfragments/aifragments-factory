# Market Positioning & Competitive Strategy

> **Status:** Seed Narrative Draft (v0.1)

---

## 1. The Market Gap

Engineering teams adopting coding agents currently face a polarized market:

1. **Raw CLI Harnesses (`pi`, Claude Code, Codex CLI, OpenCode):** High control and local privacy, but zero parallel orchestration, no cross-stage artifact rigor, no shared multi-layer memory, and chaotic terminal tab sprawl past 2–3 concurrent tasks.
2. **Hosted Cloud Agent Factories (Factory.ai / Droids, Devin, Codex Cloud):** Polished end-to-end workflows, but require cloud code custody ("Droid Computers" / vendor sandboxes), lock you into proprietary closed agent runtimes, and make live terminal takeover awkward when an agent goes off-track.

**Our Opening:** Own the **Sovereign, Harness-Agnostic Coding Factory** lane — combining the end-to-end pipeline rigor of an enterprise factory with the privacy, compute freedom, and instant live-terminal control senior engineers refuse to give up.

---

## 2. Competitive Matrix

| Dimension | Raw CLI Harnesses | Hosted Cloud Factories (Factory.ai, Devin) | **aifragments-factory** |
|---|---|---|---|
| **Compute & Code Custody** | Local / ad-hoc SSH | Vendor-hosted cloud sandboxes | **BYO-Compute** (laptop, devbox, VPC VM) over **one-way SSH** |
| **Harness Lock-in** | Single CLI | Proprietary closed runtime | **Harness-Agnostic** (`pi.dev` first + structured & PTY fallback adapters) |
| **Parallel Control & Intervention** | Manual tab juggling | Async web chat / PR comments | **Swimlane Kanban + Task History Graph + TUI + Live Rex Pane Switch** |
| **Discovery & Plan Quality** | Ad-hoc chat prompts | Vendor-fixed planning prompts | **Web-Embedded `ask` / `brief` / `grill` Interactive Gates** |
| **Architecture & Docs Rigor** | Single-repo tests only | General review / doc bots | **First-Class Cross-Architecture & Living-Docs Gates** across multi-repo projects |
| **Memory & Personas** | Local dotfiles / `AGENTS.md` | Vendor-hosted opaque context | **Portable Personas + 4-Layer Git/SQLite Promotion-Gated Memory** |
| **Enterprise Tooling** | Custom shell scripts | SaaS connectors | **Vendor-Neutral Plugin SDK** (local, SSH, workspaces, CLIs, observability) |

---

## 3. Positioning Statement

> **For** Staff Engineers and platform-minded engineering teams running AI coding agents across multiple repositories and restricted compute environments,  
> **aifragments-factory** is a **sovereign, harness-agnostic coding factory** that orchestrates parallel `Discover -> Plan -> Implement -> Test -> Review -> PR` pipelines on your own machines over one-way SSH.  
> **Unlike** single-terminal CLI agents that collapse under parallel tabs or hosted SaaS factories like Factory.ai that demand cloud code custody and closed runtimes,  
> **aifragments-factory** gives you **parallel intervention control with one-click Rex pane switching, interactive web planning gates (`ask`/`brief`/`grill`), cross-architecture & living-docs validation, and portable Personas with multi-layer memory** — with zero vendor lock-in.

---

## 4. Core Messaging Pillars (Landing Page & Seed Story)

### Pillar 1 — Own Your Factory, Compute & Memory
Run on your MacBook today and across firewalled devboxes or VPC VMs tomorrow using strictly outbound SSH. Your code, transcripts, Personas, and Git-backed architectural memory never leave your infrastructure.

### Pillar 2 — Parallel Control Without Losing the Wheel
Track every concurrent project, repository, and requirement on a **Swimlane Kanban** and drill into any run's **DAG history graph**. Spot agents that need intervention instantly, steer them from the UI, or **switch your Rex pane directly into the live agent session** in one click or keystroke.

### Pillar 3 — Catch Architecture & Doc Drift Before Human Review
Interactive Discovery & Planning gates (`ask`, `brief`, `grill`) prevent misaligned implementations upfront; **Cross-Architecture Checks** and **Living Documentation Sync** stop "locally green, globally broken" AI PRs before they burn team review bandwidth.

### Pillar 4 — Harness-Agnostic & Pluggable by Construction
Start with `pi.dev`, add other harnesses without rewriting your Personas or workflows, and plug in your organization's workspaces, CLIs, issue trackers, and observability stack via an open JSON-RPC Plugin SDK.
