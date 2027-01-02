# Core Concepts, Deep Dive & Canonical Glossary

**aifragments-factory** orchestrates parallel AI coding work across multiple projects, repositories, and machines as structured, inspectable engineering pipelines rather than ad-hoc terminal chats.

> **Who should read this?**
> - **Fast-start ICs / Parallel Operators:** Skim **Sections 1–3** and the **Glossary** to understand how Runs, Plans, Changes, Gates, and Human Takeover fit together.
> - **Tech Leads & Staff Architects:** Focus on **Sections 2, 4, 5, and 6** (Workflow v2 state machines, stacked PRs + `merge-verifier`, Cross-Architecture & Living-Docs invariants, Personas, and 6-Dimension Memory).
> - **Platform / DevEx Engineers:** Read **Sections 5, 6, and 7** (3-layer opt-in MCP isolation, `--no-approve` trust boundaries, zero-inbound worker networking, and out-of-process JSON-RPC plugins).

---

## 1. Work Hierarchy & Mental Model

```text
Project (1..N Repositories + policies + optional memory_root)
 └── Requirement (1..N in Backlog or Active; typed by `work_kind`: Story | Feature | Improvement | Bug | Refactor | Spike | Docs)
      └── Run (immutable pinned instance of a Workflow playbook)
           ├── Outer Stages (`enqueue`, `discover`, `discuss`, `plan`, `plan_signoff`, `doc`)
           └── Plan v1..vN (first-class versioned entity declaring 1..N Changes; 1 active at a time)
                └── Change (1 single-repo PR or 1 coordinated multi-repo PR set; isolated worktree)
                     ├── ChangeRepoPr (1..N per-repo PRs + stacked lineage + restack checkpoints)
                     └── StageAttempt (one execution/retry of an AI Agent, Human Gate, or External Wait stage)
```

### Requirement Work Types (`work_kind`)
Every inbound `Requirement` carries a first-class **`work_kind`** classification (inferred automatically from GitHub/Linear/feedback labels when omitted, or chosen explicitly via CLI `--kind`, MCP, and Web UI):
- **`story`** — Larger multi-step user capability decomposed via a `Plan` into `1..N` Changes (recommends the project default or `feature-sdlc-v2`).
- **`feature`** — Smaller, focused new capability usually delivered in 1 Change / 1 PR (recommends `feature-sdlc-v2`).
- **`improvement`** — *"Neutral bug"* changing or refining existing behavior without fixing a fault (recommends `bugfix-fast-v2`).
- **`bug`** — Defect or regression fix (recommends `bugfix-fast-v2`, 1 Change / 1 PR without upfront Plan ceremony).
- **`refactor`** — Structural cleanup, module extraction, or migration (recommends `refactor-stacked-v2`).
- **`spike`** — Read-only exploration / ADR investigation with 0 PRs (recommends `research-spike-v2`).
- **`docs`** — Documentation audit & sync (recommends `doc-sync-v2`).

### Why Separate `Plan` From `Change`?
A real engineering requirement rarely maps 1:1 to a single giant PR. Separating a **versioned `Plan`** from **1..N `Change`s** enables:
1. **Clean PR Decomposition:** `plan.yaml` splits a multi-repo or multi-step initiative into small, reviewable, topologically ordered Changes (`ch-01-api` → `ch-02-sdk` → `ch-03-web`).
2. **Safe Mid-Flight Replanning (`Plan v1 → v2`):** If Change #2 uncovers a design flaw *after* Change #1 already merged, `Plan v1` becomes `superseded`, merged Changes stay frozen as immutable history, and `Plan v2` carries forward only the remaining work — gated by human sign-off.
3. **True Worktree Isolation:** Every Change gets its own isolated git worktree and branch per affected repository (`RequirementWorkspace`), paired with a dedicated multiplexer session/pane so parallel agents never clobber each other's files or terminal state.

---

## 2. Generalized Workflows (Workflow v2) & Stage Executor Kinds

Workflows are declarative YAML state-machine DAGs — you can compose custom stage sequences and transition graphs freely, while selected delivery, conflict-resolution, and merge hooks recognize conventional stage IDs (`push_pr`, `merge`, `merge_verify`, `test_review`). Every Run pins its full `workflow_yaml` at launch so editing a playbook later never corrupts in-flight work.

### Four Stage Executor Kinds (Plain-English UI Labels)
1. **`kind: harness` (*AI Agent*)** — Spawns an always-interactive coding agent (`pi.dev` today; future Claude Code / Codex or PTY fallback in M3) bound to a **Persona** inside a Rex pane (`discover`, `discuss`, `plan`, `implement`, `test_review`, `push_pr`, `conflict_resolve`, `merge_verify`, `merge`, `doc`).
2. **`kind: human` (*Human Gate · 0 tokens*)** — Pure human decision phase (**zero harness, zero tokens, zero Rex pane**). Opens a coordinator-only `HumanStageDecision` gate in the Web UI, `factory-tui`, and `factory gate` CLI waiting for an explicit named transition (`start`, `approve`, `revise`, `cancel`) — optionally accepting a validated `plan.yaml` override when `allow_plan_edit: true`.
3. **`kind: wait` (*External Wait · 0 tokens*)** — Asynchronous external sensor phase (**zero harness, zero tokens**). Parks a Change in `WaitingForExternal` (e.g., `pr_review_wait`) while a coordinator-polled external JSON-RPC plugin watches for PR review comments, failing CI checks, approvals, or external merges without keeping an LLM session open.
4. **`kind: change_loop` (*Per-Change Fan-Out · Change (1 PR)*)** — Fans out the 1..N `Change`s declared in `plan.yaml#changes`, running them `sequential` by default or concurrently via opt-in `dependency_dag` scheduling bounded by `max_concurrent_changes` and `concurrency_policy: block_on_overlap`.

```mermaid
flowchart LR
    Enq["Enqueue\n(human, 0 tokens)"] --> Disc["Discover\n(harness)"]
    Disc --> Dsc["Discuss\n(harness: ask/brief/grill)"]
    Dsc --> Pln["Plan\n(harness -> plan.yaml)"]
    Pln --> G1{"Plan Sign-Off\n(human, 0 tokens)"}
    G1 -- revise --> Pln
    G1 -- approve --> Loop

    subgraph Loop["Per-Change Loop (1..N Changes)"]
        Imp["Implement\n(harness)"] --> TR["Test & Review\n(harness)"]
        TR -- backtrack --> Imp
        TR -- pass --> Sign["Pre-PR Sign-Off\n(human, 0 tokens)"]
        Sign -- revise --> Imp
        Sign -- approve --> Push["Push / Open PR\n(harness)"]
        Push --> Wait["PR Awaiting Review\n(wait sensor, 0 tokens)"]
        Wait -- "changes_requested" --> Imp
        Wait -- "approved_and_green" --> Mrg["Merge\n(optional, head-bound confirm)"]
        Wait -- "merged_externally" --> DoneC([Change Merged])
        Mrg --> DoneC
    end

    Loop -- "all_merged" --> Doc["Closing Docs & Memory\n(harness)"]
```

### Semantic Kanban Columns & Mixed Workflows
Projects routinely run mixed workflows side by side—spanning both the 5 core playbooks (`feature-sdlc-v2`, `bugfix-fast-v2`, `refactor-stacked-v2`, `research-spike-v2`, `doc-sync-v2`) and the 5 methodology playbooks (`gsd-waves-v2`, `superpowers-tdd-v2`, `openspec-brownfield-v2`, `ralph-oracle-v2`, `bmad-agile-v2`)—documented in full in the **[Workflow v2 Playbook Catalog](workflows/README.md)**. Every stage declares a global **Semantic Board Column** (`intake`, `discover`, `plan`, `implement`, `verify`, `pr_and_merge`, `done`) structuring the unified 7-column Swimlane Kanban, while each card visibly shows **both** its workflow's private stage label (e.g., `Pre-PR Sign-Off`, `PR Awaiting Review`) and its semantic column. Every playbook also declares `summary`, `description`, and `best_use` metadata displayed wherever workflows are selected or browsed.

### Branch Delivery Strategies (`rebase_on_main` vs. `stacked`)
Multi-Change Plans configure delivery per **Workflow** (`delivery.branch_strategy`), with optional per-**Plan** `branch_strategy` override (`delivery_override_json`):
- **`rebase_on_main` *(default)*:** Each Change branches cleanly off updated `origin/main` after its parent merges — zero cascading restack churn when PR reviews are quick.
- **`stacked` *(opt-in)*:** Dependent Change N branches off Change N-1 right after Change N-1 pushes its PR, maximizing review throughput when human PR reviews take hours. When the parent PR squash-merges into `main`, the coordinator runs squash-safe **`git rebase --onto origin/main <old_parent_head_sha>`** and retargets the child PR base to `main` via `pr.retarget_base` (strictly paused during any active Human Takeover Lease).
- **Logical `depends_on` vs. Git Stacking:** A Change can logically depend on another Change across different repositories (`depends_on`) without sharing a Git branch; true Git branch stacking (`parent_change_id` in `change_repo_prs`) applies strictly within the same repository. Both the Web SVG DAG and the TUI ASCII DAG render these two relationships distinctly.
- **Conflict Resolution & `merge-verifier`:** Under `conflict_policy.mode: harness_resolve`, multi-repo conflicts serialize cleanly per repository (`ConflictRepoContext`) through an immutable attempt chain: `conflict_resolve` (`careful-implementer`) → **`merge_verify`** (**`merge-verifier`**, auditing SHA-256-pinned `conflict-report.md`, `original.diff`, `parent-merge.diff`, and `resolved.diff`) → `test_review` → `pr_signoff` → `push_pr`. Under `mode: human_gate`, conflicts escalate straight to an operator decision.
- **Head-Bound Merge Confirmation:** Stages with `require_human_confirm: true` bind a full-set `target_repos` head SHA fingerprint so a merge approval can never apply to newly pushed commits or stale bases.

---

## 3. Interactive Human Gates & Human Agency

### Two Gate Classes
1. **Worker-Delivered Gates (`Ask`, `Brief`, `Grill`):**
   - Triggered mid-turn by a running `pi` harness calling `factory_ask`, `factory_brief`, or `factory_grill` via `factory-bridge.ts`.
   - Coordinator persists the gate in SQLite; when you respond in the Web UI, `factory-tui`, or `factory gate resolve`, the response is written atomically to `<gate_id>.res.json` (temp + rename, auto-repaired on restart) to resume the exact waiting harness turn.
2. **Coordinator-Only Gates (`StageApproval`, `HumanStageDecision`):**
   - Never touch worker `.res.json` files or require a live harness process.
   - `HumanStageDecision` drives zero-harness `kind: human` stages (`enqueue`, `plan_signoff`, `pr_signoff`, head-bound merge confirmation).
   - Both the Web UI and `factory-tui` enforce **explicit human selection** (no accidental instant-Enter approvals).

### Human Takeover Lease (`PausedForTakeover`)
**Human agency always wins:**
- At any point during a `harness` stage, send mid-turn guidance (**Steer** / **Follow-up** / **Abort Turn**) or switch your active **Rex** pane directly to the running agent (`Switch Rex to Agent ↗`, TUI `x`, or `factory run rex`).
- Submitting interactive input inside the live Rex `pi` pane causes `factory-bridge.ts` to emit a `human_takeover_started` event; once ingested by the daemon watcher, the attempt enters a durable **`PausedForTakeover`** lease.
- While the lease is active, the coordinator **freezes** stage advancement, rebases/restacks, force-pushes, plan-supersession teardown, control-action replay, queued launches, and automated merges until you explicitly hand control back (**Hand Back to Factory** / `factory run handback`).

---

## 4. Differentiating Quality Gates (Cross-Architecture & Living Docs)

- **Cross-Architecture Check:** Evaluates diffs against declared multi-repo boundaries in `projects/<slug>/topology.yaml`.
  - Deterministic `DeclaredRule` + `HardBlocker` violations auto-backtrack by default.
  - `LlmInferred` findings surface as actionable `Advisory` cards unless `project.strict_arch_blocking` is enabled.
- **Living Documentation:** Keeps code-local docs and `in_repo_memory_paths` updated inside each Change's own PR, while cross-cutting narrative docs and Factory Memory Repo distillation run in the closing `doc` stage (`docs-curator`) after all Changes merge.
- **Automatic Workflow v2 Check-Runner & Memory Proposal Ingestion:** Workflow v2 stages declaring `checks: [cross-arch, living-docs]` automatically evaluate repository diffs on pass, emit `engine-arch-check.json` and `docs-check.json` atomically with stage transitions, and honor `project.strict_arch_blocking` (auto-backtracking via `backtrack_implement` / `fail` on hard blockers or inferred blockers when strict mode is enabled). Stages declaring `memory-proposals.json` or `memory.propose_promotions` automatically verify SHA-256 digests and ingest allowed durable-layer proposals atomically into SQLite for human review in **Hub → Memory → Proposals**.

---

## 5. Personas, Failover, Budgets & 3-Layer Opt-In MCP Security

A **Persona** is a harness-agnostic execution profile managed via Web Hub (`/hub?tab=personas`) or `factory persona`:
- **10 Protected Built-In Roles** *(editable, protected from deletion with `409 Conflict`)*:
  `staff-explorer`, `spec-analyst`, `staff-architect`, `careful-implementer`, `test-verifier`, `adversarial-reviewer`, `merge-verifier`, `release-operator`, `docs-curator`, and `factory-controller`.
- **Decoupled Role vs. Stage Instructions:** Personas own role identity, judgment heuristics, and tuned thinking defaults (`careful-implementer: medium`, `release-operator: low`, `docs-curator: low`, `architect/reviewer/merge-verifier/controller: high`), while Workflow v2 stages declare stage-specific deliverables and rules via `instructions`.
- **Zero-Inbound Worker Context Tools:** On every harness launch, the Coordinator stages secret-free `<stage_dir>/inputs/stage-context.json` (`<= 128 KiB`) and latest verified scope artifacts (`inputs/prior-artifacts/`, `<= 256 KiB/file`, `1 MiB` total cap). `pi-factory-bridge` exposes 4 read-only zero-network tools (`factory_get_run_context`, `factory_get_plan`, `factory_read_artifact`, `factory_get_feedback`) behind a transport-agnostic `ContextProvider` seam.
- **Ordered Model Failover & Budget Caps:** Primary model plus ordered fallback chain (`provider/model-id:thinking`) with automatic failover after `max_transient_errors_before_failover` transient errors (`429`, `5xx`, timeouts) and hard per-stage USD budget caps (`stage_budget_cap_usd`).
- **Security & Isolation Hygiene:**
  - **No Secret Leakage:** Secrets are never placed in CLI argv, `rex --env`, or Execution Bundles. MCP servers specify `env_passthrough` by **environment variable name only** (resolved on the worker at runtime).
  - **3-Layer Opt-In MCP Allowlist Contract (`Global -> Project -> Persona`):** Personal `~/.pi/agent/mcp.json` is **never** inherited silently. The domain contract defines deterministic 3-layer merging (`resolve_mcp_allowlist`); in `v0.1.0`, live stage launches apply the bound Persona's `mcp_allowlist` directly into the isolated Pi agent profile, passing `--no-mcp` whenever the allowlist is empty.
  - **Repo Trust Safety:** Pi launches with `--no-approve` by default unless a project explicitly opts into `trust_project_pi: true`.

---

## 6. Orthogonal 6-Dimension Hybrid Memory & 3-Tier Governance

Institutional knowledge is organized along **three orthogonal axes (six dimensions)** so context compounds across runs without prompt bloat or silent drift:

| Axis | Dimension | Scope | Storage | Default Governance |
|---|---|---|---|---|
| **Domain (WHAT)** | **Global** | Org standards, security baselines | Factory Memory Git Repo (`global/`) | `strict_pr` (never silent) |
| **Domain (WHAT)** | **Project** | `topology.yaml`, cross-repo ADRs, contracts | Factory Memory Git Repo (`projects/<slug>/`) | `strict_pr` (`topology.yaml`) / `approval_gate` (ADRs) |
| **Domain (WHAT)** | **Project Template** | Opt-in packs within Project scope | `templates/projects/<template_slug>/` | `approval_gate` (never automatic) |
| **Domain (WHAT)** | **Repository** | Build/test quirks, conventions | **Hybrid:** Factory Memory Repo (`repos/<slug>/`) + `in_repo_memory_paths` (read from `default_branch`) | `approval_gate` (factory-repo) / **edited inside Change PR** (in-repo) |
| **Craft (HOW)** | **WorkflowType** | Playbook lessons per workflow family | Factory Memory Git Repo (`workflows/<id>/`) | `auto_with_awareness` |
| **Craft (HOW)** | **Persona** | Role checklists (`merge-verifier`, `adversarial-reviewer`) | Factory Memory Git Repo (`personas/<id>/`) | `auto_with_awareness` |
| **Working (THIS)** | **Task** | Workflow-configured scratchpads (`initiative` & `change`) | Coordinator-local SQLite (`task_memory_entries`) | Ephemeral per Run/Change; promoted explicitly |

**Reusable project memory.** A `project_template` is a library pack, not another workflow read scope. A `scope: project` read includes local notes first, then linked packs in `memory_templates` subscription order and path order. Bundled `kind: skill` files under `skills/` enter skill extraction rather than the note text; a project skill wins over a template skill, which wins over a global skill of the same name. COD-60 init modules can install packs without enrolling any project.

Hub → Memory → **Apply to Projects…** separates shared ownership (Link synchronizes the entire subscriber roster) from independent copies (Copy / Fork skips conflicts unless Overwrite is chosen). **Promote to Template & Link** keeps the original project note and adds subscribers rather than replacing the roster. See the [operator steps](manual.md#project-memory-templates).

- **Live FTS5 Search vs. Task Storage:** SQLite FTS5 (`memory_docs` / `memory_fts`) indexes the **5 durable Git-backed dimensions** plus configured `in_repo_memory_paths` (read from each repo's `default_branch`). Ephemeral Task entries persist separately in `task_memory_entries`.
- **Stage Bundle Compiler Status:** Live Workflow v2 stage launches declaring `stage.memory.read` compile all 6 orthogonal dimensions via `compile_memory_slice_v2` (including Change-isolated `task_memory_entries` ingested from `stage.memory.write` outputs and per-scope `task_max_bytes` budgets); legacy v1 runs and v2 stages without `memory.read` rules continue using `compile_memory_slice` (Global, Project, Repository).
- **Crash-Safe Awareness Feed (`auto_with_awareness`):** Tier-3 promotions commit atomically to the Factory Memory Git Repo via a crash-recoverable journal (`memory_awareness_events`) and surface in `/hub?tab=memory` and `factory memory awareness` with 1-click **Acknowledge** and **Revert** (returning `revert_conflict` safely without clobbering if the block was modified).

---

## 7. Zero-Inbound Architecture & Vendor-Neutral Plugins

- **Zero-Inbound Worker Invariant:** Workers never connect inward to the Coordinator. Local M1 runs (`LocalTransport`) and planned M2 remote fleets (`SshTransport` over OpenSSH `ControlMaster`) share identical coordinator-initiated push-bundle / poll-events / pull-artifacts semantics — zero exposed coordinator ports, NAT/VPN-safe.
- **Vendor-Neutral Core:** `crates/factory-*` contains zero GitHub, Linear, Jira, or Datadog logic. External integrations run as isolated child processes speaking **JSON-RPC 2.0 over stdio** (`crates/factory-plugins`), starting with `plugins/factory-plugin-github/factory-plugin-github.mjs` (`pr.poll`, `pr.retarget_base`, `pr.merge`).

---

## 8. Canonical Glossary (A–Z)

| Term | Definition |
|---|---|
| **Awareness Feed** | Non-blocking audit feed of Tier-3 `auto_with_awareness` Git memory commits supporting 1-click Acknowledge and crash-safe Git Revert (`memory_awareness_events`). |
| **Change** | One concrete, mergeable delivery unit spawned from a `Plan` (a single-repo PR or coordinated multi-repo PR set) executing in an isolated git worktree. |
| **ChangeRepoPr** | Per-repository PR state record tracking branch, base branch, PR number/URL, review/CI status, same-repo Git stacking (`parent_change_id`), and restack checkpoints. |
| **Execution Bundle** | Immutable, content-addressed directory pushed to a worker before a stage launch containing resolved Persona config, skills/extensions, and compiled memory slice. |
| **ExternalWait** | Zero-harness `kind: wait` parking record polled by an external JSON-RPC plugin (e.g., `pr_review_wait`) with pinned `poll_interval_secs` throttling. |
| **Factory Memory Repo** | User-owned Git repository (`project.memory_root`) storing durable Markdown across Global, Project, Repository, WorkflowType, and Persona dimensions plus `topology.yaml`. |
| **Gate** | Durable human-in-the-loop pause point — either worker-delivered (`Ask`, `Brief`, `Grill`) or coordinator-only (`StageApproval`, `HumanStageDecision`). |
| **Harness** | Interactive coding-agent runtime driven via `HarnessAdapter` (`pi.dev` Tier-1 structured bridge first; PTY fallback Tier-2). |
| **Human Takeover Lease** | Durable `PausedForTakeover` state acquired when a human interacts directly inside a live Rex agent pane, freezing all automated orchestration until explicit handback. |
| **`merge-verifier`** | Built-in Persona that semantically audits rebase/restack conflict resolutions against SHA-256-pinned `conflict-report.md`, `original.diff`, `parent-merge.diff`, and `resolved.diff`. |
| **Harness Type Defaults** | Shared capability defaults (`skills`, `extensions`, `mcp_allowlist`) configured once per adapter family (`pi`, `codex`, `claude_code`, `custom_pty`) under `<config_dir>/harness-types/<kind>.yaml`. Every `HarnessProfile` of that type inherits them automatically and can selectively decline any item (`declined_*`). |
| **Harness Profile** | Vendor-neutral declarative target harness configuration (`<config_dir>/harnesses/<id>.yaml`), owning its runtime (`kind`, `binary`, `agent_dir_mode`, `stage_env`, `catalog_refresh`), capability overrides (declines + additions), and canonical **Persona -> Model mappings** (`persona_models` + `default_models`). Target harness resolves strictly on a Run's pinned Node (`stage.harness -> project.default_harness_id -> persona.default_harness_id/harness_priority`, **Run-to-Node Pinning Invariant**). |
| **MultiplexerAdapter** | Trait abstracting terminal session/pane management (`RexAdapter` primary with client focus switching; `HerderAdapter` planned for M2 fallback). |
| **NodeTransport** | Coordinator-initiated transport trait (`LocalTransport` shipped in M1; one-way outbound `SshTransport` planned for M2). |
| **Operator Comment** | Operator-authored note attached to a `Run` (optionally scoped to a stage/attempt). Every later harness stage of that Run receives all of its comments as an authoritative `## Operator Comments` prompt section. |
| **Persona** | Centralized, harness-agnostic execution profile (instructions, ordered model failover chain, budget cap, skills/extensions, opt-in MCP allowlist). |
| **Plan** | First-class, versioned (`v1..vN`) decomposition (`plan.yaml` + `plan.md`) owned by a `Run`, declaring 1..N `Change`s and optional delivery overrides. |
| **Project** | Logical product spanning 1..N `Repository` entries, shared memory root, and trust/architecture policies. |
| **Requirement** | Top-level unit of engineering work tagged with a `workflow_family` and target repositories. |
| **Run** | Concrete execution of a `Requirement` pinned to an immutable `workflow_yaml` snapshot. |
| **Intake Queue** | `/intake` lists queued Requirements without a Run. Syncing issues changes the queue count, not the Board height. The Board's `INTAKE` column is for started Runs at an `enqueue` or `intake` stage. |
| **Archive** | `/archive` separates archived Runs (including Runs whose Requirement is archived) from archived Requirements with no Run. Neither appears on the Board. Restoring a finished Run returns it to `DONE` without restarting execution. The loopback-only `POST /api/requirements/{id}/unarchive` returns a standalone archived Requirement to the Intake Queue. |
| **Semantic Board Column** | One of 7 canonical Kanban columns (`intake`, `discover`, `plan`, `implement`, `verify`, `pr_and_merge`, `done`) unifying mixed workflows on one Swimlane Board. |
| **StageAttempt** | Single execution or retry of an outer or Change-scoped Stage — one node in the branching Task-History DAG. |
| **Workflow** | Reusable, versioned YAML playbook (`WorkflowSpecV2`) defining `summary`, longer `description`, `best_use` guidance, stages, executor kinds, semantic columns, transitions, delivery strategy, conflict policy, and memory defaults. See [Workflow v2 Catalog](workflows/README.md). |
