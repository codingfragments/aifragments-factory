# Product Briefing Record — Harness Selection, Persona Compatibility & Multi-Node Binding

- **Date:** 2026-12-22
- **Briefing ID:** `cSe6AqaAlwQevuZM1iPuUA`
- **Status:** Completed — 5/5 structured decision questions answered; 1 open catch-all question left `unresolved` (remains open).

---

## 1. Core Shift: Global Default & Run-Centric Binding

```mermaid
flowchart TB
    G["Factory Global Default Harness\n(e.g. pi-dd)"] --> P["Optional Project Default\n(Project.default_harness_id)"]
    P --> R["Workflow Instance (Run)\nbound to (node_id, harness_id)\noptional override on start"]
    R --> S["Next Stage needs Persona P"]
    S --> C{"Run's Harness\nsupports Persona P?"}
    C -- "Yes (default)" --> X["Execute on Run's (node_id, harness_id)"]
    C -- "No (declined / unmapped)" --> H["Inject Human Gate:\nSelect compatible Harness on Run's Node"]
```

### Locked Decision
- **Hierarchy (`Project` & `Persona` harness fields):** **Keep optional Project default; remove Persona harness ownership directly (no deprecation shim needed).**
  - *Verbatim operator note:* `"no need to deprecate, no productive use yet"`
  - Final resolution order: **Stage YAML override -> Run override (`run.harness_id`) -> optional Project default (`project.default_harness_id`) -> Global Factory Default (`default_harness_id`)**.
  - Personas become cleanly harness-agnostic (remove `default_harness_id` / `harness_priority` from `ResolvedPersona` rather than carrying dead deprecated fields).

---

## 2. Persona Compatibility & Injected Human Decision Gate

```mermaid
flowchart LR
    Next["Orchestrator advances to\nkind: harness Stage (Persona P)"] --> Check{"Active Harness H\nsupports Persona P\n& is enabled on Run.node_id?"}
    Check -- "Yes (default)" --> Spawn["Create StageAttempt\nwith harness_id = H\n& launch in Rex"]
    Check -- "No (declined /\nno models mapped)" --> FutureRule{"Future: Rule / Priority\nauto-resolves H2?"}
    FutureRule -- "Matched (later)" --> Spawn2["Launch on H2"]
    FutureRule -- "No match (v1 always)" --> Gate["Inject Coordinator-Only Gate:\nGateType::HarnessSelection\n(WaitingForHuman, 0 tokens)"]
    Gate --> Human["Operator picks compatible H2\navailable on Run.node_id\n(this stage only or rest of Run)"]
    Human --> Spawn2
```

### Locked Decisions
- **Persona compatibility model:** Every harness supports every persona by default; incompatibility is opt-out via `HarnessProfile.declined_personas: Vec<String>`.
- **Replacement harness scope at injected gate:** **Let operator choose per decision: `This stage only` (default) or `Rest of Run` (`apply_to_run: bool`).**
- **Missing Pi model mapping:** **Yes — also inject `GateType::HarnessSelection` when a Pi harness has no models mapped for the stage's persona** (surfacing whether the cause was `declined_persona` or `no_models_configured`).

---

## 3. Multi-Node Pinning & NodeGroup Harness Policy

```mermaid
erDiagram
    NodeGroup ||--o{ Node : contains
    NodeGroup }o--o{ HarnessProfile : "provided_harnesses allowlist"
    Node }o--o{ HarnessProfile : "provided_harnesses allowlist"
    HarnessProfile }o--o{ Persona : "supports (opt-out declined_personas)"
    Run }o--|| Node : "pinned at instantiation (v1: stays on 1 node)"
    Run }o--|| HarnessProfile : "run.harness_id (default or override)"
    Run ||--o{ StageAttempt : executes
    StageAttempt }o--|| HarnessProfile : "actual attempt.harness_id"
```

### Locked Decision
- **Node / NodeGroup harness policy:** **Keep allowlist-only `provided_harnesses`** (empty = all local profiles; non-empty = only listed profiles).
- **Single-node Run invariant (v1 multi-node):** Persist `run.node_id` on `Run` now (defaulting to `local`); in M2 multi-node, instantiate each Run against a compatible `(Node / NodeGroup, Harness)` pair and stay pinned to that concrete Node until completion. Any mid-run `HarnessSelection` gate is strictly scoped to harnesses allowed on `run.node_id`.

---

## 4. Skills, MCP & Future Memory-Injected Skills

- **Runtime capability layer (Harness-owned):** `HarnessTypeConfig` + `HarnessProfile` continue to own machine-local installed skills, extensions, and opt-in MCP servers (with `declined_*` overrides).
- **Portable knowledge layer (Memory-owned):** Future Memory-injected skills compile at stage launch time (either inside `persona-memory.md` or as ephemeral `stage_dir/memory-skills/` for Pi's `--skill` loader) without coupling machine-local paths or credentials into Git-backed Memory.

---

## 5. Phased Delivery Plan

### Locked Decision
- **Next implementation slice:** **Phase A + Phase B together after merging `feat/harness-test-runner`:**
  - **Phase A:** Global Factory Default harness (`factory_settings` + `config.yaml`), `Run.harness_id` + `Run.node_id` + `StageAttempt.harness_id` + `Requirement.preferred_harness_id`, clean removal of Persona harness ownership (no deprecation shim), Web UI Global Default selector in Hub -> Harnesses + Project default harness selector + **Target Harness** override in the **New Requirement** modal + Run/Stage harness badges.
  - **Phase B:** `HarnessProfile.declined_personas` + UI toggles, coordinator-only `GateType::HarnessSelection` / `GatePayload::HarnessSelection` (firing on declined persona OR missing Pi model mapping), with operator choice of **This stage only** (default) vs. **Rest of Run** (`apply_to_run`).
  - **Phase C (M2+):** `NodeGroup` entity + `(Node/NodeGroup, Harness)` Run admission & pinning, automated Persona->Harness fallback rules ahead of the `HarnessSelection` human gate, and Memory-injected skills compiled from `factory-memory` into stage launches.
  - **Phase D (Project Settings):** Dedicated Project Settings API (`PUT /api/projects/{id}`) and Web UI management screen (Projects pillar / settings editor) for configuring per-project **Default Harness** (optional override vs. *Inherit Factory Default*), **Default Workflow**, `trust_project_pi`, `trust_project_workflows`, `strict_arch_blocking`, memory root, and repository settings in one place.

---

## Open / Unresolved Questions
- **Catch-all adjustments:** *"Anything else to adjust in this target architecture (e.g., naming, edge cases when a Run has queued changes, or CLI/TUI expectations)?"* — left **unresolved** (still open for future input before or during Phase A+B implementation).
