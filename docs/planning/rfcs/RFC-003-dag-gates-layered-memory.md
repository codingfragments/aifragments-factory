# RFC-003: Rust Workspace, DAG State Machine, Interactive Web Gates & Hybrid Layered Memory

> **Status:** Draft v0.1 (M0 Architecture Contract)  
> **Scope:** Cargo workspace layout, SQLite schema, configurable DAG state machine, live `ask`/`brief`/`grill` gate protocol, 4-layer Hybrid Memory, and v1 Cross-Architecture + Living-Docs check contracts.

---

## 1. Rust Workspace & Frontend Layout

Small, sharply scoped crates keep incremental `cargo check` / `cargo nextest` loops fast during M1–M2 dogfooding:

```text
aifragments-factory/
├── Cargo.toml                        # Workspace root
├── crates/
│   ├── factory-domain/               # Pure types, DAG/Gate/Persona/Memory schemas + `ts-rs` exports
│   ├── factory-store/                # SQLite (WAL + FTS5) migrations, queries, artifact store
│   ├── factory-memory/               # Git-backed Layers 0-2 loader, FTS5 indexer, promotion writer
│   ├── factory-transport/            # `NodeTransport` trait + LocalTransport (M1) + SshTransport (M2)
│   ├── factory-mux/                  # `MultiplexerAdapter` trait + RexAdapter (M1) + Herder/Tmux (M2)
│   ├── factory-harness/              # `HarnessAdapter` trait + PiHarnessAdapter + GenericPtyFallback
│   ├── factory-engine/               # DAG orchestrator, worktree manager, bundle builder, retry/budget logic
│   ├── factory-plugins/              # JSON-RPC 2.0 stdio plugin host (M1 registry hint -> M2 full SDK)
│   ├── factory-daemon/               # `factoryd` binary: Axum HTTP + SSE/WS API + background scheduler
│   └── factory-tui/                  # `factory-tui` binary: Ratatui cockpit + one-key Rex switch
├── extensions/
│   └── pi-factory-bridge/            # Bundled `factory-bridge.ts` Pi extension (embedded into bundles)
├── web/                              # SvelteKit + Tailwind CSS v4 Mission Control UI
│   └── src/lib/generated/            # Auto-generated TypeScript types from `factory-domain` (`ts-rs`)
└── docs/
```

---

## 2. Configurable State-Machine DAG (`factory-domain` + `factory-engine`)

### 2.1 Declarative Workflow Schema (YAML)
Projects inherit the built-in 6-stage template and can override personas, gates, parallel branches, or retry caps per project:

```yaml
id: default-sdlc-v1
stages:
  - id: discover
    persona: staff-explorer
    outputs: [discovery.md]
    next: plan

  - id: plan
    persona: staff-architect
    outputs: [plan.md]
    gate_after:
      mode: interactive          # Supports live ask/brief/grill + final plan approval
      on_revise: plan
    next: implement

  - id: implement
    persona: careful-implementer
    max_retries: 3
    next: test

  - id: test
    persona: test-verifier
    outputs: [test-report.json]
    on_fail: implement
    next: review

  - id: review
    persona: adversarial-reviewer
    checks: [code-review, cross-arch, living-docs]
    outputs: [review.md, arch-check.json, docs-diff.md, memory-proposals.json]
    on_fail_implement: implement
    on_fail_plan: plan
    gate_after:
      mode: pr_signoff           # Diff + tests + arch-check + docs-diff + memory promotions
      on_revise: implement
    next: pr_deploy

  - id: pr_deploy
    persona: release-operator
    outputs: [pr-result.json]
```

### 2.2 Run & Stage Lifecycle States

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    WaitingForHuman,    // Interactive gate (ask/brief/grill), Plan approval, PR sign-off, or Pi UI prompt
    PausedForTakeover,  // Human typed directly into the live Rex Pi pane; auto-advance frozen until handback
    NeedsIntervention,  // Budget cap hit, fallback chain exhausted, retry limit hit, or process crash
    Paused,
    Completed,
    Failed,
    Cancelled,
}
```

### 2.3 Dual UI Views Fed From One Event Model
1. **Swimlane / Kanban View:** Groups active requirements by current stage column (`Discover`, `Plan`, `Implement`, `Test`, `Review / Arch / Docs`, `PR / Deploy`, `Done`) with swimlanes by Project/Repo and top-pinned **Attention Badges** (`WaitingForHuman` / `NeedsIntervention`) + inline **"Switch Rex"** button.
2. **Graph-Based Single-Task History View:** Renders every `stage_attempt` row as a node and every forward/backtrack transition (`pass`, `test_fail -> implement`, `arch_fail -> implement`, `plan_revise -> plan`) as a directed edge — clicking any node opens its exact artifacts, diff, model-failover log, and live/archived transcript.

---

## 3. SQLite Schema (`crates/factory-store`)

Embedded single-file database at `~/.aifragments-factory/state.db` (`PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;`):

| Table | Purpose |
|---|---|
| `projects` | Registered projects (`id`, `slug`, `name`, `workflow_id`, `memory_root`) |
| `repositories` | Repos belonging to a project (`id`, `project_id`, `local_path`, `default_branch`, `arch_role`) |
| `nodes` | Worker nodes (`id`, `label`, `transport_kind`, `mux_kind`, `ssh_host`, `work_root`, `health_json`) — M1 seeds `local` |
| `requirements` | Concurrent work items (`id`, `project_id`, `title`, `description`, `target_repos_json`, `status`, `created_at`) |
| `runs` | Workflow DAG runs per requirement (`id`, `requirement_id`, `workflow_yaml`, `status`, `current_stage`, `workspace_json` holding `RequirementWorkspace`, `pr_set_json` for multi-repo PR sets) |
| `stage_attempts` | Every node in the Task-History Graph (`id`, `run_id`, `stage_id`, `attempt_no`, `parent_attempt_id`, `transition_reason`, `node_id`, `persona_id`, `mux_handle_json`, `last_event_offset`, `status`, `started_at`, `ended_at`) |
| `artifacts` | Structured outputs per stage attempt (`id`, `attempt_id`, `name`, `sha256`, `rel_path`, `mime_type`) |
| `gates` | Live `ask`/`brief`/`grill` & stage-boundary approval records (`id`, `run_id`, `attempt_id`, `gate_type`, `status`, `request_json`, `response_json`, `created_at`, `resolved_at`) |
| `telemetry_events` | Normalized `HarnessEvent` log (tokens, cost, model failovers, tool timings, gate latency) — powers M1 summary bar & M3 observability retroactively |
| `memory_docs` + `memory_fts` | Virtual FTS5 table indexing Git-backed Memory Layers 0–2 (`layer`, `scope_id`, `rel_path`, `title`, `body`, `content_sha256`) |
| `memory_proposals` | Agent-proposed updates awaiting human accept/reject at PR gate (`id`, `run_id`, `target_layer`, `target_path`, `diff_markdown`, `status`) |
| `plugins` | Registered core & external plugins (`id`, `version`, `capabilities_json`, `status`) |
| `feedback_items` | Local in-app dogfooding feedback captured from every Web UI & TUI view (`id`, `kind`, `title`, `notes`, `route`, `run_id`, `stage_id`, `screenshot_path`, `status`, `created_at`) |

---

## 4. Live Interactive Gate Protocol (`ask` / `brief` / `grill`)

Supports **both** mid-stage blocking tool calls (`factory_ask`, `factory_brief`, `factory_grill` via [RFC-002](RFC-002-pi-harness-adapter.md)) and stage-boundary approval gates (`Plan Approval`, `PR Sign-Off`) using one unified `GateRequest` / `GateResponse` contract:

```rust
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GatePayload {
    Ask {
        questions: Vec<AskQuestion>, // 1..4 questions, 2..4 options with recommended flag & tradeoffs
    },
    Brief {
        title: String,
        goal: String,
        tray: Option<BriefTray>,
        chunks: Vec<BriefChunk>,     // Markdown, tables, Mermaid, inline per-chunk questions
        summary_questions: Vec<AskQuestion>,
    },
    Grill {
        topic: String,
        round: u32,
        question: AskQuestion,       // Adversarial pre-mortem interrogation, one sharp branch at a time
        prior_decisions: Vec<GrillDecision>,
    },
    StageApproval {
        stage_id: String,
        artifact_ids: Vec<String>,
        memory_proposal_ids: Vec<String>,
    },
}
```

### End-to-End Flow
1. Agent calls `factory_ask` / `factory_brief` / `factory_grill` (or finishes a gated stage).
2. Coordinator detects `gates/<gate-id>.req.json`, inserts a `Pending` row into `gates`, updates `runs.status = WaitingForHuman`, and broadcasts an SSE/WS event to SvelteKit & Ratatui TUI.
3. **SvelteKit UI** opens the native interactive component:
   - `Ask` -> structured choice cards + custom answer input
   - `Brief` -> paced multi-section reader with Mermaid rendering, inline text comments, and per-section choices
   - `Grill` -> focused adversarial decision card with running decision log
   - `StageApproval` -> unified Plan or Diff + Test + Arch-Check + Docs-Diff + Memory-Promotion review screen
4. **Ratatui TUI** shows the pending gate count and lets the user approve simple gates, answer quick `Ask` choices, or jump into Rex/Browser.
5. On submit, Coordinator stores `response_json` in SQLite, atomically writes `gates/<gate-id>.res.json` to the worker, and transitions `runs.status = Running`.

---

## 5. Four-Layer Hybrid Memory (`crates/factory-memory`)

### Git-Backed Layout (Layers 0–2)
```text
<factory-memory-repo>/
├── global/                     # Layer 0: Org/Personal standards
│   ├── standards.md
│   └── security.md
├── projects/<project-slug>/    # Layer 1: Cross-Repo Architecture
│   ├── topology.yaml           # Repos, ownership, service/package boundaries
│   ├── contracts.md            # Shared API/schema invariants
│   └── adrs/
│       └── ADR-0001-*.md
└── repos/<repo-slug>/          # Layer 2: Repo-specific quirks
    ├── conventions.md
    └── build-and-tests.md
```

- **Indexing:** On startup and file change, `factory-memory` hashes Layers 0–2 files and syncs `memory_fts` (SQLite FTS5) for sub-millisecond retrieval.
- **Bundle Slicing:** Before each stage, Coordinator compiles `memory-slice.md` (always including Layer 0 + Project topology + relevant Repo layer + top FTS5 matches for the Requirement description, bounded by a configurable token budget).
- **Promotion Flow (Anti-Rot Guard):** Agents emit `memory-proposals.json` with exact target layer, target file, rationale, and proposed markdown patch. At the PR Gate (or Memory Hub), the user accepts/edits/rejects each proposal with one click; accepted updates write to the Git-backed memory directory and re-index FTS5 immediately.

---

## 6. M1 Contracts for Cross-Architecture & Living-Docs Checks

To keep M1 tight, high-signal, and immune to false-positive retry loops during dogfooding, findings use a **two-tier severity policy**:
- **`hard_blocker` (Deterministic / Declared Rules):** Explicit constraints declared in Layer 1 `topology.yaml` (e.g., crate/module dependency prohibitions), schema drift checks, or broken links in `docs/`. These safely auto-backtrack to **Implement** within retry caps.
- **`advisory` (LLM-Inferred Architecture & Doc Suggestions):** Nuanced architectural critiques, boundary smells, or suggested ADR additions. Surfaced prominently as one-click **"Send Back to Implement"** vs. **"Accept / Dismiss"** cards at Gate 2 (PR Sign-Off). Projects may opt into `strict_blocking: true` once their Layer 1 rules are calibrated.

### Cross-Architecture Check (`arch-check.json`)
- **Inputs:** Unified diffs across all `RequirementWorkspace.repos[]` + Layer 1 (`topology.yaml`, `adrs/`, `contracts.md`).
- **Output Schema:**
  ```json
  {
    "verdict": "pass | warn | fail",
    "violations": [
      {
        "severity": "hard_blocker | advisory",
        "origin": "declared_rule | llm_inferred",
        "rule_ref": "ADR-0002 / topology.yaml#core-vendor-neutral",
        "repo": "aifragments-factory",
        "file": "crates/factory-engine/src/scheduler.rs",
        "summary": "Core engine imported vendor-specific plugin type directly.",
        "suggested_fix": "Depend only on ComputePlugin trait in factory-plugins."
      }
    ]
  }
  ```

### Living Documentation Check (`docs-diff.md`)
- **Inputs:** Per-repo diffs across `RequirementWorkspace.repos[]` + repository `docs/` & `readme.md` index.
- **Output:** Either `no_docs_impact` with justification, or concrete doc updates applied directly to the worktree branch(es) plus an advisory ADR flag if warranted, displayed side-by-side at Gate 2 alongside the Requirement PR Set (one PR per dirty repo, ordered by `topology.yaml` merge dependencies when present).

---

## 7. Built-In Local Feedback Capture & Static Demo / Test Mode

Two first-class developer-experience capabilities ship across **all UI surfaces** (SvelteKit + Ratatui TUI) starting in M0/M1:

1. **Global Local Feedback Button (All UI Views):**
   - Persistent feedback trigger in the SvelteKit top bar / floating action button and a dedicated hotkey in the Ratatui TUI.
   - Captures `kind` (`bug | feature | polish | idea`), `title`, `notes`, active route/project/run/stage context, and optional local screenshot path into SQLite `feedback_items`.
   - Exportable as Markdown or promotable straight into a new `Requirement` during dogfooding.
2. **Static Data / Demo Mode (`factoryd --demo` & Frontend Fixture Mode):**
   - Deterministic, realistic in-memory / fixture dataset covering multiple projects, multi-repo requirements, concurrent stages across the Swimlane Kanban, a rich Task-History Graph (showing a test retry + model failover + takeover event), pending `ask` / `brief` / `grill` gates, Cross-Arch & Living-Docs PR-Gate cards, Memory promotion proposals, Personas, Skills, Nodes, Plugins, and Telemetry summaries.
   - Serves three purposes simultaneously: **interactive onboarding/learning**, **seed demos without burning LLM tokens**, and **fast deterministic unit / component / E2E UI tests**.
