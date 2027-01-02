# Complete User Manual — Web UI, Ratatui TUI, CLI & Advanced Settings

For agent access, start [Coordinator Admin MCP](mcp.md) with `factory mcp --read-only`. This is separate from worker Harness MCP allowlists.

For scoped recovery, issue `factory token create --scope operator` locally. Use `factory --token-file <path> run diagnose <run_id>` before `factory --token-file <path> run unblock <run_id> retry-stage --reason <text>`. Review outcomes in **Decisions & Q&A**. See [Auth and audit](auth-and-audit.md) for the route matrix and credential handling.

This manual is the full operator reference for **`aifragments-factory` (`v0.1.0`)**. For a fast 5-minute start, see [Quickstart](quickstart.md) or the [Hands-On Tutorial](tutorial.md).

All shell examples use **fish** syntax.

---

## 1. Web Mission Control UI (`http://127.0.0.1:4170`)

When you install via Homebrew or `mise`, the SvelteKit Mission Control UI is **embedded directly inside the `factory` binary** — `factory up` ensures the daemon is running and opens the UI same-origin on whichever loopback `--bind` port the daemon uses (no Node or `pnpm` required); `factory web` prints and opens the URL of an already-running daemon.

### 1.1 Global Navigation Bar & Persistent Controls
Available across every page (`/`, `/runs/[id]`, `/hub`):
- **Views:** **Swimlane Board** (`/`) and **Factory Hub** (`/hub`).
- **Attention Pill (`N need attention`):** Real-time count of runs requiring human attention (`waiting_for_human`, `paused_for_takeover`, `needs_intervention`, pending interactive gates, or PR restack conflicts).
- **Mode Switcher (`Live` | `Static Demo`):**
  - **`● Live`:** Connected via HTTP + Server-Sent Events (`GET /api/events`) to your running `factory` daemon. Automatically refreshes on state broadcasts and handles disconnect/reconnect resyncs.
  - **`Static Demo` (`?demo=1`):** Runs completely in browser memory against deterministic fixtures (zero daemon required). Interactive demo mutations (resolving gates, Persona CRUD, memory proposals, Awareness acknowledge/revert, and local feedback) run in memory for safe exploration; launching live stages or requirements requires a live non-demo daemon.
- **Theme Switcher (`☾ Macchiato` / `☀ Latte`):** Zero-FOUC toggle between **Catppuccin Macchiato (dark)** and **Catppuccin Latte (light)**, persisted in `localStorage` and verified to WCAG AA (`>= 4.5:1`) contrast.
- **Global Local Feedback Button (`Feedback N`):** Opens a slide-over drawer on any page to log bugs, feature ideas, or UX polish directly into SQLite `feedback_items` (auto-capturing current route, project, run, and stage) with status triage (`new`, `triaged`, `promoted`, `done`, `dismissed`) and 1-click Markdown export (`GET /api/feedback/export.md`).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-feedback-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-feedback-light.png">
  <img alt="Global Local Feedback Drawer" src="assets/screenshots/web-feedback-dark.png">
</picture>

### 1.2 Seven-Column Semantic Swimlane Kanban (`/`)
- **Project Swimlanes:** One horizontal swimlane per registered Project, grouped into the 7 canonical RFC-004 columns:
  `INTAKE` · `DISCOVER` · `PLAN` · `IMPLEMENT` · `VERIFY` · `PR & MERGE` · `DONE`.
  - **INTAKE** shows started Runs parked at an `enqueue`/`intake` stage. Tracker sync adds no cards. Open **Intake Queue (N)** for all queued work, or **Intake (N)** beside a project name for `/intake?project=<id>`.
  - **Intake** (`/intake`): use **Sync Now** to import tracker issues. Search or filter by project, priority, work kind, label and source. Preview or edit a row, then choose **Start Run** to use valid defaults or **Configure** to review workflow and repository choices. Select multiple rows to set priority, assign a preferred workflow or archive them.
  - **Archive** (`/archive`): search by project, text and time range. **Archived Runs** links to Run details and PRs; **Archived Requirements** contains only standalone items. **Unarchive** returns a standalone item to Intake via loopback-only `POST /api/requirements/{id}/unarchive` (409 if not archived or already associated with a Run). **Resubmit** creates new work instead, linked to the parent only when resubmitting a Run.
- **Human-First Card Anatomy & Right-Hand Task Side Drawer (`#29`):**
  - Cards show Requirement title + Work Type pill, a plain-English status headline (e.g., *"Staff Architect is working on Multi-Change Planning"*, *"Waiting for your sign-off on Plan Sign-Off"*), a compact stage/Change progress bar, and a clear attention badge when blocked.
  - Clicking any card opens the actionable right-hand **Task Side Drawer** (`?run=<id>`, `Esc` to close) without leaving the Board — providing inline gate resolution (`Ask`, `Brief`, `Grill`, `HumanStageDecision`, `HarnessSelection`, `StageApproval`), Human Takeover handback, Needs Intervention recovery, Plan/Change PR checklist, quick agent steering, collapsible Technical Details & Telemetry, **`Focus in Rex`**, and **`Open full view ↗`** (new browser tab to `/runs/[id]`).
- **Automatic Completed-Stage Rex Cleanup:**
  - When a stage completes and advances durably (and Human Takeover is not active), the coordinator archives its final colored ANSI scrollback to `<stage_dir>/terminal.ansi` and closes the completed Rex pane automatically so idle `Operation aborted` panes do not accumulate.
- **Launching Work From the Board:**
  - **`+ New Requirement (6-Stage DAG)`:** Opens the full pipeline launcher — select Project, target repositories, title/description, and a **Workflow v2 Playbook** from the live `GET /api/workflows` catalog (or legacy `default-sdlc-v1`), then click **`Start Pipeline`**.
  - **`Quick Single Stage`:** Launches a standalone interactive `pi` + `factory-bridge.ts` stage directly on a local repository path (disabled in `--demo` mode).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-board-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-board-light.png">
  <img alt="7-Column Semantic Swimlane Kanban" src="assets/screenshots/web-board-dark.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-new-requirement-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-new-requirement-light.png">
  <img alt="Start New Requirement Workflow v2 Launcher Modal" src="assets/screenshots/web-new-requirement-dark.png">
</picture>

### 1.3 Run Detail, Interactive Branching DAG & Gate Workspace (`/runs/[id]`)
- **Pending Interactive Gates Panel (Top):**
  - **`ASK`:** 1–4 structured questions (2–4 options each, single- or multi-select, recommended badge, custom text answer). Requires an explicit answer for every question before submitting.
  - **`BRIEF`:** Paced multi-section briefing showing `tray` context, numbered chunks (`main_point`, `purpose`, `key_points`, `details`, `remember`), chunk & summary questions, and operator notes.
  - **`GRILL`:** Round-by-round adversarial pre-mortem showing prior decisions and requiring an explicit choice or custom answer.
  - **`STAGE_APPROVAL`:** Approve / Revise gate showing linked artifacts (`plan.md`, `arch-check.json`, `docs-diff.md`) and memory proposals.
  - **`HUMAN_STAGE_DECISION`:** Zero-harness v2 stage decision presenting linked artifacts (when attached), an optional **`plan.yaml` override editor** when `allow_plan_edit: true` (validated for DAG & project repo membership before resolving), and buttons for every declared transition (`start`, `approve`, `revise`, `cancel`).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-gates-brief-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-gates-brief-light.png">
  <img alt="Interactive BRIEF Gate Card with Context Tray and Structured Decision" src="assets/screenshots/web-gates-brief-dark.png">
</picture>

- **Interactive Branching Task-History DAG (`DAG Graph View` | `Compact List` toggle):**
  - Renders `Requirement → Run → Outer Stages → Plans (v1..vN) → Changes → StageAttempts` as a clean horizontal swimlane SVG graph.
  - **Legend & Visual Encoding:**
    - **Forward transitions** (`blue`/`lavender`), **Backtrack / Conflict arcs** (`peach` dashed curve), **Git Stacked PR lineage** (`teal`, from `change_repo_prs.parent_change_id`), **Logical `depends on`** (`sky`, from `change.depends_on`), **Human Gate** (`yellow` border), **External Wait / Replan** (`lavender` dashed curve).
    - **Show superseded plans** checkbox toggles historical Plans (`Plan v1`) without shifting chronological attribution.
  - **Synchronized Node Inspector & Inline Artifact Viewer:** Clicking any Run, Plan, Change, or StageAttempt node updates the inspector panel directly beneath the graph — displaying status, persona, node, verdict/transition, per-repo PR table (branch, base, PR #, restack state), inline Markdown artifacts (`merge-verify.md`, `review.md`, `docs-diff.md`), and structured **Cross-Architecture Report cards** (`arch-check.json` with `HardBlocker` vs. `Advisory` badges).
- **Session History & Colored ANSI Live Terminal (`GET /api/stages/{id}/session`, `GET /api/stages/{id}/terminal`, `POST /api/stages/{id}/input`):**
  - Switch across any current or historical stage attempt in **Split View**, **Chat Only**, or **Terminal Only** modes.
  - **Chat Session Viewer:** Parses Pi session `.jsonl` files merged with `inbox.jsonl` steering and loaded `--skill` entries (falling back to normalized `HarnessEvent`s for non-Pi PTY harnesses), with toggleable filter pills for **Output**, **Thinking**, **Tools**, **Skills**, **Input**, and **Steering** plus live text search.
  - **Colored ANSI Terminal Tail:** Renders live Rex VT/ANSI scrollback (or archived `<stage_dir>/terminal.ansi` after stage completion) with Catppuccin colors, **Copy plain** and **Copy ANSI** buttons, auto-tail, and a dual-mode composer offering **Steer (Safe)** (`inbox.jsonl`, zero takeover) or **Send raw input** (PTY `send_input`/`send_key` with explicit Pi takeover notice). Raw JSON `HarnessEvent` rows are tucked inside a collapsible **Technical Debug** panel.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-dag-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-dag-light.png">
  <img alt="Interactive Branching Task-History DAG — Plan v1 to v2 Replan and Stacked PR Lineage" src="assets/screenshots/web-dag-dark.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-dag-conflict-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-dag-conflict-light.png">
  <img alt="Conflict-Resolution Backtrack Chain and Inline merge-verify.md Artifact Inspector" src="assets/screenshots/web-dag-conflict-dark.png">
</picture>

- **Live Steering, Takeover & Event Stream:**
  - Send **`Steer`** or **`Follow-up`** messages mid-turn (`POST /api/stages/{attempt_id}/steer`), stop an active turn with **`Abort Turn`**, jump into the terminal pane via **`Switch Rex to Agent ↗`**, and release a `PausedForTakeover` lease with **`Hand Back to Factory`**.
  - Live normalized `HarnessEvent` stream displays turns, tool calls, model failovers, token usage, cost, and takeover transitions.
- **Requirement Details, Operator Comments & Task Lifecycle:**
  - The Run header renders the full Requirement contract — description, Work Type, priority, labels, project, target repositories (with their default branches), workflow/family, creation time and external tracker reference.
  - **Operator Comments** (`GET/POST /api/runs/{run_id}/comments`) can be added from any human step or from the Run view at any time. Every later harness stage of that Run receives them as an authoritative `## Operator Comments` section in its stage prompt, so mid-Run human guidance reaches the agents without editing the Requirement.
  - **`Abort Run`** (`POST /api/runs/{run_id}/abort`) stops a Run from ANY step — including a human gate where no live Pi pane exists — cancelling pending gates, aborting non-terminal attempts and archiving the task. **`Archive Task`** (`POST /api/requirements/{id}/archive`) archives a task at any human step or once it reached a stable final state; archived tasks leave the board and stay reachable through **Archive**.

### 1.4 The Factory Hub (`/hub`)
Deep-link directly to any pillar via `/hub?tab=projects|personas|harnesses|workflows|skills|memory|nodes|telemetry` (`?tab=models` aliases to `harnesses`):

0. **Projects (`/hub?tab=projects`):**
   - Centralized **Project Settings** screen (`PUT /api/projects/{id}` and `PUT /api/projects/{id}/repositories/{repo_id}`, deep-linkable via `/hub?tab=projects&project=<id>`) for editing each Project's Display Name, Default Workflow Playbook (immediate API/CLI starts with omitted workflow inherit `project.workflow_id` verbatim, including `default-sdlc-v1`; queued starts without an explicit or stored `preferred_workflow_id` inherit any non-legacy v2 `project.workflow_id` and default legacy `default-sdlc-v1` projects to `feature-sdlc-v2`; in the Board UI, Stories inherit any non-legacy v2 `project.workflow_id` and default legacy `default-sdlc-v1` projects to `feature-sdlc-v2`, while specialized work kinds like Bugs/Refactors/Spikes/Docs recommend their work-kind playbook unless explicitly overridden — and missing non-legacy Project defaults are rejected / require explicit replacement), **Memory Root Path** (strictly validated for disjointness and re-indexed atomically in FTS5), optional **Default Harness** (*Inherit Factory Default* or explicit workflow-executable Pi profile), Security & Governance toggles (**Trust project `.pi` (`--approve`)**, **Trust in-repo workflows**, **Strict cross-arch blocking**), and per-repository settings (**Default Branch** verified against local git and locked while active Runs or pending stacked restacks reference the repository, **Architecture Role**, and read-only **In-Repo Memory Paths** pre-scanned against the repository's default branch before commit).

1. **Personas (`/hub?tab=personas`):**
   - Cards for all 9 built-in personas (including the offside **`factory-controller`** recovery/autofix persona, dynamically injected when any workflow stage enters `NeedsIntervention` without needing workflow YAML edits) + custom personas showing read-only resolved models on the active **Global Factory Default** harness, skills/extensions chips, Persona MCP badge, and USD budget cap. Personas are harness-agnostic.
   - When a workflow stage stops in **`NeedsIntervention`** (for example due to a malformed `plan.yaml` or unroutable transition), the coordinator persists `intervention_reason` on both the Run and StageAttempt, spawns at most one automatic offside `factory-controller` recovery attempt (strictly skipping when Human Takeover is active) to repair artifacts (`reingest`), nudge a fresh retry (`retry_stage`), or surface a clear plain-English diagnosis, and exposes explicit operator recovery actions via **`POST /api/runs/{id}/intervene`** (`Retry Stage`, `Ask Controller to Diagnose & Fix`, `Re-ingest Artifacts & Advance`, `Accept External Merge & Continue`, `Abort`) in the Run Detail view.
   - **`+ New Persona`** / **`Edit`** focuses on role, system instructions, failover threshold, budget cap, and lossless structured MCP additions (concrete model IDs live cleanly on each Harness Profile).
   - **`Delete`** is disabled for built-in personas and returns `409 Conflict` if any `stage_attempts` row references the persona.
2. **Harnesses (`/hub?tab=harnesses`):**
   - **Global Factory Default (`★ Set as Factory Default`):** Designate one harness profile as the Factory Global Default (persisted in SQLite `factory_settings` and `<config_dir>/config.yaml`). Precedence for every workflow run is: **Stage YAML override -> Run override (`New Requirement` modal / `--harness`) -> optional Project default -> Global Factory Default**, bound onto `(run.node_id, run.harness_id)` at instantiation. The active Global Default harness and any harness in use by active Runs are protected from deletion (`409 Conflict`).
   - **Harness Type Defaults** strip (`Pi`, `Codex`, `Claude Code`, `Custom PTY`) configuring shared skills, extensions, and MCP servers inherited by every profile of that type.
   - **Master-Detail Harness Profiles** (`pi-plain` built-in plus custom `factory_managed` gateway profiles or future `codex`/`claude_code` profiles) with **Import YAML…** / **Export YAML**, **Copy Host Catalog** (`models.json` only, never `auth.json`), **Refresh Catalog…** (dry-run preview with `added`/`removed`/`notices`), and **Browse Catalog…**.
   - Three focused detail tabs per Harness Profile:
     - **Persona Models:** Default Fallback Chain + per-Persona model mapping owned by this Harness, using a dedicated searchable/filterable **Model Catalog Picker Popup** (plus **Bulk Assign Personas…**), and a live **Supported / Declined** opt-out toggle (`declined_personas`) per persona. If a workflow reaches a stage whose persona is declined on the Run's harness, has no models mapped, or is not provided by the pinned Node, the coordinator injects a zero-token `HarnessSelection` human gate asking you to choose a compatible harness on that Node (**This stage only** by default, or **Switch Run default for remaining stages**).
     - **Capabilities (Type & Profile):** Inherited Type skills/extensions/MCPs with live **Enabled / Declined** toggles, plus Profile additions.
     - **Runtime & Env:** Binary, agent-dir mode, host symlinks, writable dirs, non-secret `stage_env`, refresh command, and advertising Nodes.
   - **Automatic Fallback Rules (`/api/harness-rules`):** Ordered declarative Persona -> Harness fallback rules (`priority ASC`, supporting `"*"` persona wildcards and optional `from_harness_id`) evaluated ahead of the `HarnessSelection` human gate so known incompatibilities auto-resolve onto a compatible Pi harness permitted by the Run's pinned Node and NodeGroup.
   - **Memory-Injected Skills:** Portable Markdown playbooks stored under `skills/<slug>.md` or `skills/<slug>/SKILL.md` inside any Factory Memory layer (`global/skills/`, `projects/<proj>/skills/`, `repos/.../skills/`, `workflows/<wf>/skills/`, `personas/<id>/skills/`) are kept strictly separate from ordinary memory slices (so secret-rejected or overridden skills never leak into Execution Bundles or system prompts), scoped via canonical v2 ownership + `stage.memory.read` rules, and materialized into `<stage_dir>/memory-skills/<slug>/SKILL.md` for Pi's `--skill` loader.
   - **Interactive Harness Test (`Test in Rex…`):** Launch one isolated instance of the selected Harness Profile + Persona on the active local Node directly inside a dedicated Rex session (`keep_open=true`), without creating a Requirement or Run on the Mission Board. Starts idle at the interactive prompt (with optional working directory override and optional initial prompt). Pi profiles use `PiHarnessAdapter` (enforcing `--no-approve` unless the selected repo's registered Project explicitly enables `trust_project_pi`, and never writing interactive prompts into shared immutable Execution Bundles). Non-Pi profiles (`codex`, `claude_code`, `custom_pty`) launch the configured binary directly via `GenericPtyHarnessAdapter` without injecting model, MCP, or extension flags (and only send Persona instructions when an optional prompt is supplied). Remote SSH nodes are not yet supported for harness tests on a local daemon. Active test ownership is persisted in `<work_root>/harness-tests/registry.json` so sessions survive `factoryd` restarts and remain controllable via **Open in Rex**, copyable `rex focus` commands, live status refresh, explicit **Handback** when human takeover is active in a live Pi pane (Stop fails closed with `409 Conflict` while takeover is active or unreadable), and retryable **Stop & Clean Up** in the **Harness Test Sessions** strip.
   - CLI parity via `factory harness list | show | set-default <id> | models | refresh [--dry-run] | copy-host-catalog | import <file.yaml> | export <id> | delete <id>`, plus `--harness <id>` on `factory run start` and `factory req start`.

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-hub-personas-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-hub-personas-light.png">
     <img alt="Factory Hub — Personas Pillar" src="assets/screenshots/web-hub-personas-dark.png">
   </picture>

2. **Workflows (`/hub?tab=workflows`):**
   - Interactive catalog of all 10 built-in Workflow v2 playbooks—5 core (`feature-sdlc-v2`, `bugfix-fast-v2`, `refactor-stacked-v2`, `research-spike-v2`, `doc-sync-v2`) plus 5 methodology playbooks (`gsd-waves-v2`, `superpowers-tdd-v2`, `openspec-brownfield-v2`, `ralph-oracle-v2`, `bmad-agile-v2`)—showing each playbook's short `summary` and highlighted `best_use` guidance on catalog cards (and inside the Start New Requirement workflow selector), plus the longer `description`, delivery policy (`branch_strategy`, `merge_mode`, `on_plan_invalidated`, `max_plan_revisions`, `conflict_policy`), `task_max_bytes`, outer stages, sensor poll intervals (`pr-sensor 90s`), and nested `Per-Change Loop` cards. See the [Workflow v2 Catalog & Index](workflows/README.md) for per-workflow documentation.

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-hub-workflows-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-hub-workflows-light.png">
     <img alt="Factory Hub — Workflow v2 Playbook Catalog" src="assets/screenshots/web-hub-workflows-dark.png">
   </picture>

3. **Skills & MCP (`/hub?tab=skills`):**
   - Aggregated catalog of Persona-declared skills and extensions (`factory-bridge.ts`) plus the **Persona-Layer MCP Opt-In Declarations** audit table. *(The domain contract defines deterministic 3-layer `Global → Project → Persona` merging via `resolve_mcp_allowlist`; in `v0.1.0`, live stage launches apply each Persona's declared `mcp_allowlist` directly into the isolated Pi profile, passing `--no-mcp` when empty and never inheriting `~/.pi/agent/mcp.json`.)*

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-hub-skills-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-hub-skills-light.png">
     <img alt="Factory Hub — Skills, Extensions and Persona-Layer MCP Declarations" src="assets/screenshots/web-hub-skills-dark.png">
   </picture>

4. **Memory & Awareness (`/hub?tab=memory`):**
   - **Manual Memory Notes (`+ New Memory Note` / `Edit` / `Delete`):** Click **`+ New Memory Note`** (or call `POST /api/memory/docs` and `DELETE /api/memory/docs/{id}`) to author, edit, or delete durable notes — and `kind: skill` Memory-Injected Skills via the built-in `SKILL.md` template — across `global`, `project`, `repository`, `workflow_type`, and `persona` layers (256 KiB cap after trailing-newline normalization; create fails with `409 Conflict` if the target file already exists; edits pass `doc_id` to target the exact canonical `memory_root` across custom roots and legacy repository layouts). Writes atomically to `memory_root` and indexes into SQLite FTS5 immediately without restarting `factoryd` (`in_repo` docs remain strictly read-only).
   - **Awareness Feed:** Tier-3 `auto_with_awareness` journal showing status pills (`Needs Review`, `Acknowledged`, `Reverted`, `Revert Conflict`), target layer, path, commit SHA, diff preview, and 1-click **`Acknowledge`** / **`Revert Commit`** (truthfully surfacing `revert_conflict` warnings).
   - **Memory Promotion Proposals:** **Open** shows pending proposals with **Accept & Promote** / **Reject**. Use **Approved**, **Rejected**, **Edited** (approved blocks with a recorded post-promotion edit), or **All** for history. Edited proposals are counted separately from Approved.
   - **Expand** opens the full Markdown reader for any awareness diff, proposal diff, or note, including short entries. Switch to **Raw** to inspect the exact source.
   - **Scope** filters the document grid, search results, and dimension counts. Choose **Global** for global notes only, or a project for its own notes, repository notes, and tasks. **All Scopes** also includes shared workflow and persona notes. Scope does not filter the feed or review queue.
   - **6-Dimension Orthogonal Memory Explorer:** Filters `snapshot.memory_docs` by dimension (`Global · Strict PR`, `Project · Approval Gate`, `Repository · Approval Gate`, `WorkflowType · Auto + Awareness`, `Persona · Auto + Awareness`, `Task · Ephemeral / Run`) and source (`Factory Memory Repo` vs. `In-Repo (Read-Only)`).
     - *Live vs. Demo Scope:* Live daemon FTS5 (`memory_docs`/`memory_fts`) indexes the **5 durable Git-backed dimensions** plus configured `in_repo_memory_paths` (read from `default_branch`); ephemeral Task scratchpads live separately in `task_memory_entries` (demo fixtures include a sample Task `MemoryDoc` so all 6 tabs render). Content-based `memoryDocsRevision` preserves active search results across unrelated SSE refreshes.
     - *Stage Bundle Compiler Note:* Live stage-bundle construction currently calls `compile_memory_slice` (`DEFAULT_MEMORY_SLICE_MAX_CHARS`, Global/Project/Repository docs + FTS relevance hits); `compile_memory_slice_v2` (all 6 dimensions + per-scope `task_max_bytes`) is implemented in `factory-memory` and tracked for live bundle wiring.

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-hub-memory-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-hub-memory-light.png">
     <img alt="Factory Hub — 6-Dimension Memory Explorer and Awareness Feed" src="assets/screenshots/web-hub-memory-dark.png">
   </picture>

5. **Nodes & Plugins (`/hub?tab=nodes`):**
   - Compute worker node cards (`local` + M2 SSH hints) showing `id`, `transport_kind`, `mux_kind`, `work_root`, optional outbound `ssh_host`, `✓ git` / `✓ mux/rex` / `✓ harness/pi` probes, **Configure Harnesses…**, and **Test Harness…** (spawns an isolated interactive Rex test session pre-scoped to that Node's advertised harnesses, managed via the **Harness Test Sessions** strip).
   - **Node Groups (`/api/node-groups`):** Logical groupings of worker nodes sharing a `provided_harnesses` allowlist (strictly intersected with each member Node's allowlist for the entire lifetime of any Run admitted via that group). Runs can target a `node_id` or `node_group_id` at instantiation; on a single-node daemon, admission requires an `Online` member matching the daemon's active local transport until M2 outbound SSH multi-node transport is active.
   - Built-in & JSON-RPC 2.0 stdio plugin registry with versions and capability chips.

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-hub-nodes-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-hub-nodes-light.png">
     <img alt="Factory Hub — Compute Worker Nodes and Vendor-Neutral Plugins" src="assets/screenshots/web-hub-nodes-dark.png">
   </picture>

6. **Telemetry (`/hub?tab=telemetry`):**
   - Aggregate KPI cards (**Total Cost**, **Input Tokens**, **Output Tokens**, **Cache Read**, **Failovers / Retries**) + per-run ledger linking directly to `/runs/[id]`.

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-hub-telemetry-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-hub-telemetry-light.png">
     <img alt="Factory Hub — Telemetry and Cost Rollup" src="assets/screenshots/web-hub-telemetry-dark.png">
   </picture>

---

## 2. Native Ratatui TUI Cockpit (`factory tui`)

Designed for keyboard-first operators working inside terminal multiplexers (`>= 60×16` cells; below that, interactive mutations pause safely with a resize notice).

### 2.1 Mode Badges & Views
- **Top Header Mode Pill (always visible at 60 cols):**
  - `● LIVE SSE` — live daemon with active SSE stream
  - `○ LIVE POLL` — live daemon using fallback polling (`--poll-ms`)
  - `● DEMO-DAEMON SSE` — connected to a daemon started with `--demo`
  - `● DEMO` — standalone in-memory demo mode (`factory tui --demo` or connectivity fallback)
- **7-Column Semantic Strip:** Live run counts for `INTAKE`, `DISCOVER`, `PLAN`, `IMPLEMENT`, `VERIFY`, `PR&MERGE`, `DONE`.
- **View 1 (`1:Runs`):** Stateful scrolling Runs list (left) + scrollable **ASCII Branching Task-History DAG** (right), separating logical `depends_on` from Git `git stacked-on`, marking `↩` conflict/backtrack attempts and `ACTIVE BLOCKERS`.
- **View 2 (`2:Gates`):** Stateful scrolling Pending Gates queue + structured Gate Preview.
- **View 3 (`3:Hub`):** Compact scrollable overview of Personas, 6-Dimension Memory + Awareness counts, Nodes (`git`/`mux`/`pi`), Plugins, Telemetry totals, and Feedback count.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/tui-runs-dag-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/tui-runs-dag-light.png">
  <img alt="Ratatui TUI — Runs List and ASCII Branching Task-History DAG" src="assets/screenshots/tui-runs-dag-dark.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/tui-gates-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/tui-gates-light.png">
  <img alt="Ratatui TUI — Pending Gates Queue and Preview" src="assets/screenshots/tui-gates-dark.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/tui-hub-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/tui-hub-light.png">
  <img alt="Ratatui TUI — Compact Factory Hub Summary" src="assets/screenshots/tui-hub-dark.png">
</picture>

### 2.2 Complete TUI Keybinding Reference

| Key(s) | Context | Action |
|---|---|---|
| `1` / `2` / `3` / `Tab` / `Shift-Tab` | Global | Switch between Runs+DAG, Pending Gates, and Hub Summary |
| `j` / `k` or `↑` / `↓` | Runs / Gates / Hub | Select Run or Pending Gate (scroll Hub) |
| `J` / `K` or `PgDn` / `PgUp` | Runs / Hub | Scroll ASCII DAG or Hub Summary (exact wrapped bounds) |
| `g` (or `Enter` on Gates) | Runs / Gates | Open interactive Gate Resolution modal *(Runs tab strictly targets the selected Run)* |
| `x` | Runs / Gates | One-key **Rex Focus Jump** *(opens scrollable copyable `RexFallback` command modal on `ManualHint`/`AttachCommand`)* |
| `f` | Global | Open **Global Local Feedback** modal (auto-tagged with active tab/run/stage) |
| `t` | Global | Toggle Catppuccin **Macchiato (dark)** ↔ **Latte (light)** *(disabled when `--no-color`/`NO_COLOR`)* |
| `s` | Runs | Toggle visibility of superseded Plans (`Plan v1`) in the ASCII DAG |
| `r` | Global | Trigger immediate state refresh |
| `?` | Global | Toggle Help keybinding overlay |
| `Esc` | Modals | Dismiss modal (disabled while a request is in flight) |
| `q` / `Ctrl-C` | Global | Exit cleanly (RAII + panic hook always restores terminal & cursor) |

### 2.3 Explicit Gate Confirmation in TUI Modals
Every gate modal starts with **zero pre-selected decisions** so accidental `Enter` presses never approve or submit unreviewed choices:
- **`StageApproval`:** Press `a` (Approve) or `r` (Revise), optionally `Tab` to type a note, then `Enter`.
- **`HumanStageDecision`:** Move with `↑`/`↓`, press `Space` to confirm transition selection, optionally `Tab` for a note, then `Enter`.
- **`Ask` / `Grill`:** Move with `↑`/`↓`, press `Space` to select (or deselect single-select for a custom-only answer), `Tab` for custom answer / next question, then `Enter`.
- **`Brief`:** Two-pane layout — top pane scrolls full Brief content (`title`, `goal`, `main_point`, `purpose`, `key_points`, `details`, `remember`, and full question prompts) with `↑`/`↓` or `PgUp`/`PgDn`; press `Space` on Chunks to acknowledge a questionless Brief, or `Tab` through structured questions and `Notes`, then `Enter`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/tui-gate-modal-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/tui-gate-modal-light.png">
  <img alt="Ratatui TUI — Interactive HumanStageDecision Gate Modal" src="assets/screenshots/tui-gate-modal-dark.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/tui-rex-fallback-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/tui-rex-fallback-light.png">
  <img alt="Ratatui TUI — Dedicated Copyable Rex Focus Command Modal" src="assets/screenshots/tui-rex-fallback-dark.png">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/tui-feedback-modal-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/tui-feedback-modal-light.png">
  <img alt="Ratatui TUI — Global Local Feedback Modal" src="assets/screenshots/tui-feedback-modal-dark.png">
</picture>

---

## 3. Advanced Settings, Files & Environment Variables

### 3.1 Local Config Directory & On-Disk State (Default Root: `~/.aifragments-factory/`)

Run `factory config init` to create a self-contained, Git-trackable config directory (or `factory config init --empty` for a blank setup with zero built-in workflows/personas). Existing legacy `~/.aifragments-factory/` directories can be upgraded in place via `factory config update`.

| Path | Purpose | Override Flag |
|---|---|---|
| `<config-dir>/config.yaml` | Manifest (`schema_version`, `db_path`, `work_root`, and SHA-256 hashes of unmodified factory defaults) | `--config-dir <dir>` / `FACTORY_CONFIG_DIR` |
| `<config-dir>/.gitignore` | Ignores runtime SQLite/work/log/PID files so `config.yaml`, `workflows/`, and `personas/` can live in Git | — |
| `<config-dir>/workflows/*.yaml` | Workflow v2 playbooks loaded live by `factoryd` (`GET /api/workflows`, Web Hub, and `factory run start --workflow <id>`) | — |
| `<config-dir>/personas/*.yaml` | Persona YAML definitions synced with SQLite on startup and written through on Hub/CLI CRUD edits | — |
| `<config-dir>/state.db` | Persistent SQLite WAL + FTS5 database (live mode; ignored in `--demo`) | `--db <path>` |
| `<config-dir>/work/` | Isolated per-Run/Change git worktrees, immutable Execution Bundles, stage mailboxes (`events.jsonl`, `inbox.jsonl`, `*.res.json`) | `--work-root <path>` |
| `<config-dir>/factoryd.pid.json` | Atomic PID, bound address, mode, and OS `lstart` identity metadata (+ sibling `.lock` file) | `--pid-file <path>` |
| `<config-dir>/factoryd.log` | Detached background daemon stdout/stderr log | `--log-file <path>` |

Managing the local config directory:
```fish
# Initialize a brand-new config directory (refuses if non-empty; add --empty for zero built-in defaults)
factory config init
factory config init --empty ~/my-custom-factory

# Preview or apply newly added factory defaults & pending SQLite migrations (preserves locally edited files)
factory config update --dry-run
factory config update
factory config update --workflows --only bugfix-fast-v2 --force
factory config status
```

### 3.2 Environment Variables

| Variable | Scope | Default | Description |
|---|---|---|---|
| `FACTORY_URL` | `factory` CLI | `http://127.0.0.1:4170` | Default coordinator base URL (overridden by `--url` or `up --bind`) |
| `FACTORY_CONFIG_DIR` | `factory` CLI & Daemon | `~/.aifragments-factory` | Local config/data directory holding `config.yaml`, `workflows/`, `personas/`, `state.db`, `work/`, PID, and logs (overridden by `--config-dir`) |
| `FACTORY_PR_PLUGIN_CMD` | Daemon | *(unset)* | Out-of-process JSON-RPC 2.0 PR sensor/ops executable (e.g., `node`). Passing CLI `--pr-plugin` replaces the entire `FACTORY_PR_PLUGIN_*` env configuration as a unit (omitted `--pr-plugin-arg` / `--pr-plugin-id` default to empty args and `pr-sensor`). |
| `FACTORY_PR_PLUGIN_ARGS` | Daemon | *(unset)* | JSON string array or whitespace-separated args for `FACTORY_PR_PLUGIN_CMD` (ignored when CLI `--pr-plugin` is supplied) |
| `FACTORY_PR_PLUGIN_ID` | Daemon | `pr-sensor` | Logical plugin identifier for `FACTORY_PR_PLUGIN_CMD` (ignored when CLI `--pr-plugin` is supplied) |
| `NO_COLOR` | CLI & TUI | *(unset)* | Any non-empty value disables ANSI/RGB color output (monochrome TUI palette) |
| `RUST_LOG` | Daemon | `factory_daemon=info,tower_http=info` | Standard `tracing_subscriber` log filter (e.g., `factory_engine=debug,factory_daemon=debug`) |
| `VITE_FACTORY_API_URL` | Web dev/preview | *(auto)* | Overrides API origin in SvelteKit builds; embedded production builds default to same-origin `window.location.origin` |

### 3.3 Project Creation & Policy Settings (`factory project add` / Hub → Projects → `+ New Project`)

Projects can be registered from the **Web UI** (**Hub → Projects → `+ New Project`**) or the **CLI** (`factory project add`) using local Git checkouts, **zero-checkout remote Git URLs** (`--git-url`, auto-cloned as managed bare mirrors on Run start), or a mix of both. When any enabled `pr_sensor` plugin implements optional `pr.list_repos` (such as `factory-plugin-github.mjs`), the `+ New Project` modal provides live repository autocomplete across your configured plugin profiles (`GET /api/plugins/{id}/repos`).

| Flag / Field | Default | Effect & Security Trade-Off |
|---|---|---|
| `--git-url <url>` *(repeatable)* | *(optional)* | Register a credential-free remote Git URL (`git@host:org/repo.git` or `https://...`) without a local checkout (resolved via Tier-4 managed bare mirror). |
| `--workflow <id>` | `default-sdlc-v1` (UI defaults to `feature-sdlc-v2`) | Default Workflow v2 playbook ID for new Runs in this project. |
| `--pr-plugin <id>` | *(auto-match)* | Pin a specific declarative PR plugin profile (e.g. `github-personal` or `github-work`) as the project default. |
| `--memory-root <dir>` | `<work_root>/memory` (`~/.aifragments-factory/work/memory`) | Path to your Git Factory Memory Repo. Indexes durable Markdown from `global/`, `projects/`, `repos/`, `workflows/`, `personas/` into SQLite FTS5. |
| `--in-repo-memory <path>` | `["AGENTS.md"]` if present | Relative paths read **strictly from each repo's `default_branch`** into FTS5 as read-only (`in_repo`) context. |
| `--default-branch <name>` | Auto (`origin/HEAD` → `main`/`master` → `HEAD`) | Base branch used for isolated worktree creation, rebase/restack targets, and `in_repo_memory_paths` reads. |
| `--trust-pi` (`trust_project_pi`) | `false` | When `false`, Pi runs with `--no-approve` so untrusted repo `.pi/` scripts cannot auto-execute. Enable only for repos you fully trust. |
| `--strict-arch` (`strict_arch_blocking`) | `false` | Persisted project policy elevating LLM-inferred architecture advisories to blocking violations (active on the M1a check runner; stored for v2 wiring). |

#### Project Memory Templates

1. In **Hub → Memory**, create a `project_template` note. Choose a pack slug such as `ui-review` and a relative path like `screenshots.md`. Files live under `<work_root>/memory/templates/projects/<template_slug>/`, not in a subscriber’s custom memory root. Use **Insert Skill Template** for a bundled `kind: skill` playbook at `skills/visual-review/SKILL.md`. COD-60 init modules can ship the same directory structure; installing files alone does not subscribe projects.
2. Open **Apply to Projects…** on a template card. **Link / Subscribe** synchronizes the *whole pack’s full roster*: leave every intended subscriber checked. Unchecking a project unlinks all files in that pack. Check the link/unlink totals and duplicate-rule warnings before applying.
3. Starting from a project note instead? **Promote to Template & Link** keeps the local original and adds the selected projects to the destination pack, preserving existing subscribers. Review any overlapping local rules before subscribing the source project.
4. For independent edits choose **Copy / Fork**. Copy a single note or a template’s whole pack into each target’s `memory_root/projects/<project_slug>/`, preserving `skills/` paths. Matching files need no change. **Skip** (default) protects differing files; choose **Overwrite** only after reviewing out-of-date copies. Copies receive no automatic updates. Copying does not remove an existing link.

In **Hub → Projects**, **+ New Project** starts with no templates checked. Use **Project Memory Templates** there or in project settings to subscribe one project. Save changes and check **Effective Config Explorer** for ordered slugs, indexed document and skill counts, or missing packs. If a pack has no indexed files, verify its slug and directory and refresh the memory index. Future stages reading `scope: project` pick up linked updates automatically, with local notes first.

### 3.4 Persona YAML Schema (`factory persona apply persona.yaml`)
```yaml
id: security_auditor               # 1..=128 chars: [A-Za-z0-9_-]
name: Security Auditor             # 1..=120 UTF-8 bytes
role: Audit auth boundaries, SSRF guards, and least-privilege policies
system_instructions: |
  Inspect diffs for auth bypasses, unsafe path joins, and secret leaks.
models:
  - provider: openai               # no whitespace or '/'
    id: gpt-6.3-astra
    thinking: high                 # off | minimal | low | medium | high | xhigh | max
  - provider: anthropic
    id: claude-opus-4-6
    thinking: high
max_transient_errors_before_failover: 2   # integer 1..=20
stage_budget_cap_usd: 3.50                # optional non-negative finite number
skills:
  - threat-model                   # no '.', '..', '/', '\', or ','
extensions:
  - factory-bridge.ts
mcp_allowlist:
  servers:
    - name: sec-ro                 # choose EITHER `command` (+ `args`) OR `url`
      url: https://mcp.internal.local/readonly
      command: null
      args: []
      env_passthrough:
        - SEC_AUDIT_TOKEN          # env var NAME only (never raw secret value!)
```

### 3.5 Workflow v2 Schema & Runtime Tuning (`factory workflow validate`)
Custom Workflow v2 YAML (`version: 2`) exposes three primary configuration levels:
- **Top-level `delivery` block:**
  - `branch_strategy`: `rebase_on_main` *(default)* or `stacked` *(enforced at runtime; overridable per Plan)*
  - `merge_mode`: schema accepts `squash` *(default)*, `merge`, or `rebase` *(note: in `v0.1.0`, the automated merge executor currently sends `MergeMode::Squash`)*
  - `on_plan_invalidated`: `escalate_human` *(default)* or `auto_replan_v2` *(enforced at runtime)*
  - `max_plan_revisions`: bounded replanning ceiling (e.g., `3`)
  - `stacked`: `start_next_after` (`push_pr`), `restack_timing` (`on_parent_merge`), `retarget_base` (`true`), `push_mode` *(default: `force_with_lease_expected_sha`, using exact expected-SHA lease during restack)*
  - `conflict_policy`: `mode` (`harness_resolve` | `human_gate`), `resolver_persona` (`careful-implementer`), `verifier_persona` (`merge-verifier`), `require_test_review` (`true`)
- **Top-level `memory_defaults` block (sibling of `delivery`):**
  - `task_max_bytes`: per-stage task memory byte budget validated in schema and consumed by `compile_memory_slice_v2` *(not yet wired into live v0.1.0 bundle compilation, which uses `compile_memory_slice`)*
- **Per-stage guards & BMAD concurrency controls (inside `stages[]`):**
  - `max_retries` on `harness` stages, `max_cycles` on cyclic `human`/`wait` stages *(the validator requires every cycle in the stage graph to be broken by bounded vertices — i.e., removing stages with `max_retries >= 1`, `max_cycles >= 1`, or `change_loop` stages when `delivery.max_plan_revisions >= 1` must make the graph acyclic)*, `allow_plan_edit` on `human` stages, `require_human_confirm` on `merge` stages, and `sensor.poll_interval_secs` on `wait` stages.
  - On `kind: change_loop` stages:
    - `max_concurrent_changes`: optional per-Plan cap on simultaneously active Changes (e.g., `2` for BMAD story execution), overridable downward via `plan.yaml#delivery_override.max_concurrent_changes`.
    - `concurrency_policy`: `warn` *(default)* or `block_on_overlap` *(blocks transitions entering `change_loop` whenever `analyze_plan_concurrency` reports `Blocker` findings unless resolved in `plan.yaml` or explicitly acknowledged via `acknowledge_blockers: true`)*.
    - `count_external_waits_toward_cap`: `false` *(default — zero-token `WaitingForExternal` PR waits free a Change slot)* or `true`.
  - Per-Node global ceiling: `Node.max_concurrent_stages` bounds total simultaneously active/admitted `kind: harness` stages across all Runs on a Node (`StageAdmissionController` enforces both per-Node and per-Plan caps plus strict FIFO ordering and `PausedForTakeover` veto atomically in SQLite).
  - `plan.yaml` concurrency metadata: `changes[].touched_paths` (repo-prefixed paths/globs, e.g. `api:migrations/*.sql`), `changes[].shared_resources` (logical mutexes like `db:users-schema`), and `delivery_override` (`branch_strategy`, `execution`, `max_concurrent_changes`).
  - Daemon inspection endpoints: `GET /api/runs/{run_id}/concurrency-report` returns the untruncated `PlanConcurrencyReport` (findings sorted `Blocker` → `Warning` → `Advisory`), and `POST /api/runs/{run_id}/analyze-plan` runs live concurrency analysis against an edited `plan.yaml` draft before signoff.

### 3.6 Finished Tasks: DONE-Column Archive, Resubmit & Run Lineage (`#28`)
- **Archive & Restore (`POST /api/runs/{run_id}/archive`, loopback-only):**
  - Finished (`completed`, `failed`, or `cancelled`) Runs can be archived off the Swimlane Board's `DONE` column without deleting audit history (`runs.archived_at_ms`). Active Runs return `409 Conflict`.
  - Open **Archive (N)** on the Board header to inspect history and click **Unarchive** (`unarchive: true`) to bring a finished Run back to `DONE`.
  - CLI: `factory run archive <run_id>` and `factory run archive <run_id> --unarchive`.
- **Immutable Resubmit & Lineage (`StartRequirementRequest.parent_run_id`):**
  - Clicking **Resubmit** on a finished `DONE` card, in the **Task Side Drawer**, or on `/runs/{id}` opens a prefilled form with the original title, description, work type, target repos, workflow, and harness, plus an optional **Follow-up Notes** field.
  - Submitting creates a new immutable `Requirement` + `Run` linked to the finished predecessor via `Run.parent_run_id` (validated against the same Project and terminal status; cross-project or non-terminal parents are rejected).
  - Predecessor (`← Resubmitted from ...`) and follow-up (`→ Follow-up: ...`) links appear on Board cards, the Task Side Drawer, `/runs/{id}`, and the DAG header.
  - CLI: `factory run resubmit <run_id> [--title ...] [--notes ...] [--workflow ...] [--harness ...]`.

### 3.7 Project Deletion, Universal Markdown Reader & On-Demand Terminal Popup (Track 1A)
- **Guarded Project Deletion (`DELETE /api/projects/{id}`, loopback-only, `fb-047ebbda`):**
  - Available under **Factory Hub → Projects → Danger Zone** (requires typing the project slug to confirm).
  - Strictly refuses (`409 Conflict`) while any non-terminal Run exists for the project. Removes project-owned SQLite records and project/repo FTS5 `memory_docs` atomically, detaches/preserves `feedback_items`, and **never** modifies or deletes your source git repositories on disk.
- **On-Demand Terminal Popup (`fb-46abeb9e`):**
  - On `/runs/{id}`, the Chat Session Viewer spans the full width without inline terminal clutter; clicking **Open Live Terminal ⤢** / **View Terminal Output ⤢** opens the colored ANSI terminal in a modal dialog that polls `/api/stages/{id}/terminal` strictly while open.
- **Universal XSS-Safe Markdown Rendering & Popup Reader (`fb-a75b0677`):**
  - Requirement descriptions, briefing chunk details, Markdown stage artifacts (`*.md`), assistant session bubbles, and Hub Memory Docs render via structured Markdown (headings, GFM tables, blockquotes, task lists, code blocks, safe links) with a **⤢ Expand** popup reader modal (`Rendered` / `Raw` + Copy).

### 3.8 Two-Level Left Sidebar Navigation & Effective Project Config Explorer (`#30`, `#33`)
- **Two-Level Collapsible Left Sidebar (`#30`):**
  - Replaces the top navigation bar with a full-height collapsible left sidebar (`236px` expanded ↔ `60px` icon rail, persisted in `localStorage`; native modal drawer on mobile viewports).
  - The sidebar starts with **Board**, **Intake**, **All Runs**, **PRs**, **Archive**. Intake and Archive show live counts, including in the collapsed rail and mobile drawer. **Active Runs** and **Factory Hub** expand to Level 2 active runs and all 8 Hub pillars (`/hub?tab=...`), with a persistent footer housing the **Attention Inbox** jump-list modal, Live/Demo switcher, theme toggle, and Feedback drawer trigger.
- **Read-Only Effective Project Config Explorer (`#33`):**
  - Available under **Factory Hub → Projects → Effective Config Explorer** for any selected Project.
  - Displays the resolved effective workflow (including stage-level harness overrides), effective harness & online/offline worker node eligibility, applicable fallback rules, per-persona resolved model chains, merged 3-layer MCP allowlist (`harness_type − declined + profile + persona`), project-applicable memory counts & `in_repo_memory_paths`, and Coordinator plugin statuses, with a 1-click **Copy JSON** export.

### 3.9 `/runs` Filterable Task List, Progressive `/runs/[id]` Hierarchy & Quick Actions
- **Dedicated `/runs` Index View:**
  - Reachable from the left sidebar (**All Runs**) or `/runs/[id]` breadcrumbs.
  - Filters runs by Status (`All`, `Active`, `Needs Attention`, `Finished`, `Archived` with live counts), Project, Workflow, and full-text search (title, run ID, branch, PR `#`, harness, node), with sorting (`Attention first`, `Recently updated`, `Newest created`, `Highest est. cost`) and inline quick actions (Board Drawer, Full View, Archive/Restore, and inline-confirmed Abort).
- **Scannable `/runs/[id]` Progressive Disclosure & 1-Click Copy Pills:**
  - Promotes **Needs Your Intervention** directly below a compact Run Summary Header containing workflow/harness/node pills and 1-click **Copy Run ID**, **Copy Branch**, and **Copy Worktree** pills (`CopyPill.svelte`), while folding **Requirement Goal & Metadata** and **Operator Comments** into `<details>` progressive-disclosure cards so SSE updates preserve open state and drafts.
- **Quick Board & Drawer Actions:**
  - **Task Side Drawer:** Inline **Operator Comments** composer, inline-confirmed **Abort Run** for active runs, and 1-click Copy pills (Run ID, Branch, Worktree).
  - **Intake Queue** (`/intake`): **Edit** modal on queued Requirement rows backed by `PATCH /api/requirements/{id}` (edit title, Markdown description, work kind, priority, labels, target repositories, preferred workflow/harness, or archive the queued requirement).

### 3.10 PR Registry, On-Demand Poll Now & Head-SHA-Pinned Active Merge (`#32` / Track 2A)
- **Dedicated `/prs` PR Registry:**
  - Reachable from the left sidebar (**PRs**, with live open active-plan PR badge) or **Factory Hub → Projects → Project PRs →**.
  - Lists all factory-created pull requests grouped by Project with stacked parent→child tree indentation, PR state & CI check rollup pills (`passed/total`), generic `https://` external links, 1-click Copy pills (branch, head SHA), status/search/project filters, and an opt-in **Include superseded plans** toggle.
- **On-Demand Scan / Poll Now:**
  - `POST /api/prs/{id}/poll` and `POST /api/prs/poll` (or **↻ Poll** / **↻ Poll All Open PRs** in `/prs` and `factory pr poll`) bypass the 90-second watcher poll backoff under per-Run locking, immediately refreshing PR title/CI/state and advancing any waiting Run.
- **Head-SHA-Pinned Active Merge & Per-Repo Approval Policy:**
  - `POST /api/prs/{id}/merge` (or **Merge** in `/prs` and `factory pr merge <id> [--mode squash|merge|rebase]`) pins `expected_head_sha` end-to-end (`409 Conflict` on drift), enforces Human Takeover precedence and strict parent→child stack order, honors the workflow's effective `delivery.merge_mode` (or explicit override), and immediately advances the Change/Run and stacked child restacks upon merge.
  - Per-repository **Active Merge Approval Policy** (`allow_green_without_review_rule` default for solo/personal repos vs. `require_approved` for strict team repos) is configurable under **Factory Hub → Projects → Edit Repo…**.
  - **GitHub Update branch:** For an already merged PR, Factory fetches the default branch on the worker and checks that the pinned head is an ancestor of the new head and that no new non-merge commits came from outside the pre-merge default branch. This checks history, not edits inside merge commits. If verified, Factory updates the pin and continues automatically, subject to the normal approval, CI and stack checks. Extra PR commits, rewritten history or missing Git evidence require intervention. Open PRs still require an exact head match.
  - **Accept an intentional external merge:** If `pr_review_wait` stops after an external merge, review the repository, PR and head shown under **Needs Your Intervention** on `/runs/[id]` or in the task drawer. Optionally add a note and click **Accept External Merge & Continue**. Recover a stack one PR at a time, parent first: for #1 → #2 → #3, wait for Factory to record #1 as merged before accepting #2, then repeat for #3. An earlier warning about an open parent does not block recovery once its merge is recorded.
    - The UI sends `POST /api/runs/{id}/intervene` with `{"action":"accept_external_merge","change_id":"<change-id>"}`. Omit `change_id` to select the shallowest eligible wait, oldest first at equal depth. An ineligible explicit target returns `409` rather than switching to another PR.
    - Factory rechecks the live head, merge commit, default branch, merged ancestry and approval/CI policy. A stale `pushed_pending_retarget` checkpoint (or `pending` on a stacked child) can be cleared even if the head still matches the pin. Success atomically clears stale restack data, updates the pin, records a comment and audit entry, and retries the wait. This cannot bypass takeover, a restack conflict or `rebased_pending_push`.
  - **External Merge with Pending CI (`pr_review_wait` & Poll):** Automated merging of **open** PRs always strictly requires green CI checks (`checks_green == true`). For PRs that were **already merged externally** into `default_branch` (with valid `merge_commit_sha`, matching `expected_head_sha`, idle restack, and merged parent):
    - Under **`allow_green_without_review_rule` (Solo / Default):** a valid external merge is accepted immediately when CI checks are genuinely in progress (`pending > 0 && failed == 0`), while still failing closed on failed, cancelled, or unverifiable checks and `CHANGES_REQUESTED` / `REVIEW_REQUIRED`.
    - Under **`require_approved` (Strict):** when review is `APPROVED` and checks are genuinely in progress (`pending > 0 && failed == 0`), Factory keeps the `ExternalWait` open in `WaitingForExternal` (suppressing spurious review/check backtracks) and automatically advances once CI turns green — escalating to `NeedsIntervention` only if CI finishes non-green or unverifiable.

#### When an open PR conflicts with its base

The PR Registry, Stack Merge Queue, Board and task details show **Merge Conflict** for open PRs when a poll reports a Git conflict or a restack hits one. Look in **Attention** even if the run is still waiting for external checks or running. A conflict blocks Active Merge for that PR, pauses Merge Next for the stack and prevents stack promotion. Superseded plans and merged or closed PRs do not raise this warning.

Set `delivery.rebase_on_main.auto_rebase_on_main_drift` in Workflow v2 (or bind a workflow parameter to `auto_rebase_on_main_drift`):

- `on_conflict`: attempt a rebase when the PR sensor detects a conflict.
- `on_merge`: also rebase eligible open standalone siblings when a Factory Change merges into the default branch. An external commit that merely leaves a PR behind does not trigger a rebase.
- `never`: report conflicts but do not automatically rebase for main drift.

Factory checks the remote head against its expected SHA and defers automation during Human Takeover. For a standalone PR it first tries a **0-token Git rebase** onto the fetched default branch in the worker worktree. A clean result is pushed with `--force-with-lease` and Factory updates the expected head. Normally the PR stays in review wait; `delivery.stacked.verify_after_restack: true` schedules `test_review` even for a clean rebase.

If Git cannot apply the commits, inspect the Change’s `conflict_summary` task memory for the repository, branch, target base and conflicted files. With `delivery.conflict_policy.mode: harness_resolve`, the resolver and verifier run before review and repush (`conflict_resolve` → `merge_verify` → `test_review` → `push_pr`). Use `human_gate` to request operator input instead. Missing resolver stages or exhausted `conflict_resolve.max_retries` require intervention; the conflict summary is retained.

### 3.11 Workflow v2 Parameters & Presets + Local / Non-GitHub Repositories (`fb-0960371b`, `fb-1bbd62e1` / Track 2B)
- **Typed Workflow Parameters & Named Presets (`fb-0960371b`):**
  - Core workflows (`feature-sdlc-v2`, `bugfix-fast-v2`) declare typed `parameters:` (`enum`, `bool`, `int`, `string`) and named `presets:` (`wait-per-pr`, `autopush-stacked`, `local-merge`, `local-branch`) while preserving all 10 built-in workflow IDs.
  - Resolved across 3 layers (**Workflow defaults → Project defaults → Requirement / Preset / Run overrides**), compiled into `DeliveryConfig` bindings, stage `when:` guards (cleanly bypassing skipped gates like `pr_signoff` or `plan_signoff`), and `{{param.<key>}}` prompt interpolation, then pinned immutably onto `Run.workflow_params` and `Run.workflow_yaml`.
  - Selecting a Preset or toggling any Parameter in the Board **Start Task** or Intake **Start Queued Requirement** modal updates the live `WorkflowStepsDag` preview immediately.
- **First-Class Local & Non-GitHub Repositories (`fb-1bbd62e1`):**
  - Configure per-repository **Delivery Mode** (`auto` | `remote_pr` | `local_merge` | `local_branch`) under **Factory Hub → Projects → Edit Repo…**, previewed live via `GET /api/projects/{id}/effective-delivery`.
  - Pure local Changes complete at zero LLM token cost after `test_review`, and mixed-repo Changes (GitHub + local-only sibling repos) resolve `DeliveryMode` independently per repository.
  - On `local_merge`, if `default_branch` is checked out with uncommitted edits (or hits a merge conflict), the Coordinator fails closed into a `local_merge_gate` Human gate offering **Retry after clean**, **Keep local branch (`local_branch`)**, or **Merge into dedicated local integration branch (`factory/<slug>`)** via an isolated temp worktree — never clobbering uncommitted work.

### 3.12 Stacked Development Promotion, Eager Restack & Stack Merge Queue (Track 2C)
- **Mid-Run `"Stack Next Change Now"` Promotion:**
  - When a Run starts in conservative `rebase_on_main` mode and Change N parks in `pr_review_wait` while Change N+1 is queued, click **Stack Next Change Now** on `/runs/[id]` or in the Board `TaskSideDrawer` (or run `POST /api/runs/{id}/stack-next` / `factory run stack-next <run_id>`).
  - Atomically upgrades the active Plan's `delivery_override_json` to `stacked`, promotes queued successor Changes, records an audit comment, and immediately dispatches Change N+1 branched off Change N's verified head SHA (fails closed under Human Takeover, pending human gates, or restack conflicts).
- **Eager Child Restacking & Post-Restack Local `test_review`:**
  - Workflow parameters `restack_timing` (`on_parent_merge` default vs. `eager`, enabled on the `autopush-stacked` preset) and `verify_after_restack` (`bool`, enabled on `autopush-stacked`) keep stacked child PRs continuously synchronized when review fixes land on an open parent PR:
    - Under `restack_timing: eager`, pushing a review fix to parent PR #2 immediately marks child PR #3 `RestackState::Pending` and rebases it onto PR #2's updated commits without waiting for PR #2 to merge.
    - Under `verify_after_restack: true`, after any Git-clean restack (parent review fix or parent merge), the Coordinator automatically runs local `test_review` on child PR #3 so semantic breakages (such as a renamed helper in PR #2) are caught locally even without remote CI and routed cleanly through `implement → test_review → push_pr`; if local `test_review` passes, PR #3 returns straight to `pr_review_wait` without a redundant push.
- **Ordered Stack Merge Queue & Opt-In Auto-Merge Stack When Green:**
  - Switch `/prs` to **Stack Merge Queue** to view every open Run's active remote PRs in strict parent → child order with **1-click Merge Next** (head-SHA pinned, triggering automatic child restacks onto `main` after each merge).
  - Enable per-Run **Auto-Merge Stack** (`default OFF`, `PUT /api/runs/{id}/auto-merge` or `factory run auto-merge <run_id> --enable|--disable`) to automatically merge head-of-stack PRs one at a time once live CI checks and `RepoApprovalPolicy` pass — pausing immediately on any merge conflict, review comment/requested change, CI failure, pending human gate, or Human Takeover.

### 3.13 Structured JSON/YAML Viewer, Decision Trail & Step 1 Context (Phase C1)
- **Structured JSON & YAML Viewer Popup with Embedded Markdown:**
  - Click **Inspect JSON ⤢** / **Inspect YAML ⤢** on Session History tool payloads, DAG `plan.yaml` nodes, JSON/YAML stage artifacts, or `workflow.yaml` to open an interactive collapsible tree popup with search, Expand/Collapse All, **Structured / Raw** toggle, copy buttons, and automatic inline Markdown rendering for prose string properties (with per-field **MD / Raw** and nested **Parse JSON** toggles).
- **Decisions & Q&A Trail (`/runs/[id]`):**
  - Switch the Session panel to **Decisions & Q&A** to inspect a chronological timeline of every human Q&A, briefing, grill round, sign-off, approval, harness override, and AI stage verdict — scoped either to **This stage** or across **Include parent stages** up the DAG ancestry, with 1-click jump to any ancestor stage. Interactive tool calls (`factory_ask`, `factory_brief`, `factory_grill`, `factory_complete_stage`) are also badged and summarized directly inside Session History.
- **Always-Accessible Initial Prompt & Step 1 Context (`/runs/[id]`):**
  - Click **Initial Prompt & Context** in the `/runs/[id]` header at any time to view the base Requirement prompt, target repos & pinned `delivery_mode`, pinned `workflow_params`, `workflow.yaml`, and Step 1's actual starting prompt; Step 1 also pins a collapsible **Base Initial Prompt** card at the top of Session History.

### 3.14 Multi-Change Story Anchoring & Board Subtask Cards (`fb-59f4c4b2` / Phase C2)
- **Least-Advanced Parent Story Anchoring:**
  - When a Story executes a multi-Change active Plan, the parent Story card stays anchored in the **earliest current unfinished Kanban column** across all non-superseded Changes (`queued` Changes count as **Implement** so the **Intake** column stays reserved for started Runs awaiting intake). Faster sibling Changes never pull the Story ahead prematurely, genuine workflow backtracking (such as `backtrack_implement` or PR review fixes) moves the Story accurately back to **Implement**, and once all live Changes are merged any remaining post-Change workflow stages (such as `doc`) govern placement until the Run completes and enters **Done**.
- **Chamfered Subtask (Change) Sub-Cards & 3-Mode Board Toggle:**
  - Use the Board toolbar **Subtasks** toggle (persisted in `localStorage`) to choose between **Selected Story** *(default — automatically displays chamfered Change sub-cards across their individual columns whenever a Story is open in the side drawer)*, **All** *(expands all multi-Change Stories)*, or **Stories Only** *(high-level collapsed view)*, plus a per-Story `N/M subtasks` toggle button directly on every multi-Change Story card.

### 3.15 Configurable Node / Node-Group Work Paths & PR Feedback Lifecycle (Phase D2)
- **3-Tier Node & Node-Group Local Work Path Configuration (`work_root` / `projects_root`):**
  - Configure where worktrees, managed bare mirrors (`<work_root>/mirrors/<project>/<repo>.git` when no project-level `local_path` is set), stage bundles (`<work_root>/stages/`), and scratch dirs live using **Hub → Nodes → Configure Paths…**, **Hub → Nodes → Node Groups**, or `factory node paths <node_id> --work-root <path> --projects-root <path>`.
  - Resolution precedence: explicit **Node** override → **Node Group** definition *(conflicting `work_root` values across multiple groups sharing a node are rejected with `409 Conflict`)* → daemon `config.yaml` default (`<config_dir>/work`). *(Upgrade note: existing installations whose `local` node already persisted an explicit `work_root` keep that override until cleared via **Hub → Nodes → Configure Paths…** or `factory node paths local --work-root ""` to inherit a Node Group.)*
  - Each `Run` pins its resolved `pinned_work_root` at creation so editing Node or Node Group paths never breaks active worktrees or stage bundles mid-flight.
- **PR Review Feedback Visibility, Vendor-Neutral Auto-Replies & Lifecycle Controls:**
  - External PR review comments and change requests capture clickable provider permalinks (`comment_url`) and surface in `/runs/[id]` (Session banner + **Decisions & Q&A**).
  - Out-of-process PR plugins implementing `pr.comment` automatically post concise status replies on PR feedback pickup and after pushing the remediation commit, stamped with `<!-- factory:bot-reply -->` (ignored by `pr.poll` to guarantee zero self-trigger loops; configurable per Project via **Auto-reply to PR review comments**).
  - Trigger on-demand PR polling in place from `/runs/[id]` or `TaskSideDrawer` via **↻ Poll Now** (`POST /api/runs/{id}/poll-pr` / `factory run poll-pr <run_id>`), filter `/prs` defaulting to **Open**, sync externally closed PRs even on cancelled/superseded Runs, manually **Hide / Unhide** PR records (`POST /api/prs/{id}/hide` / `factory pr hide`), and pass optional custom `--subject` / `--message` commit messages on Active Merge.

### 3.16 Board, DAG, Briefing, YAML & Local Testing UX (Phase D3)
- **DAG Clarity & Navigation (`#5`, `#3`, `#17`):**
  - Task-History DAG swimlane titles and subtitles are clipped cleanly with SVG `<clipPath>` + truncation tooltips, and edge labels render inside dark rounded pills so crossing edges remain legible.
  - `/runs/[id]` includes a **Show on Board →** link back to the Kanban card, and chamfered Change sub-cards on the Board expose direct subtask-level **Rex ↗** buttons whenever a live mux pane exists.
- **Briefing, Markdown & YAML Inspection (`#1`, `#2`, `#4`):**
  - `MarkdownView` applies a smart expansion threshold so short blurbs avoid redundant `⤢ Expand` buttons, while `brief` gates provide **Read Full Briefing ⤢** and controlled `<details>` expansion state in `TaskSideDrawer` that survives SSE refreshes.
  - `plan_signoff` (full view & drawer) and Hub → Workflows include **Inspect YAML ⤢** structural tree viewers, and `StructuredDataNode` supports nested **Parse YAML** toggles alongside **Parse JSON**.
- **Steering Audit & Target Transparency (`#13`):**
  - Live UI steerings, follow-ups, and handback notes persist as tagged `run_comments` and render chronologically in **Decisions & Q&A**, while Quick Steer surfaces an explicit **Target: `<stage> #<attempt>`** pill.
- **Non-Destructive Local Testing & Project README Reader (`#21`, `#22`, `#23`):**
  - **Test Locally** is enabled on **Done** Stories (in addition to Verify / PR & Merge), and Projects expose **Test This ↗** (`POST /api/projects/{id}/test-this`) to create an isolated detached scratch worktree under `<work_root>/tmp/` (at a Story's merged commit or default branch) and optionally launch an interactive Rex shell pane without touching user checkouts.
  - Click **README** on any Project (Board swimlane or Hub → Projects) to read repository `README.md` files via `GET /api/projects/{id}/readme`.

### 3.17 Workflow & Persona Architecture Overhaul + Worker Context Tools (Phase D4)
- **Decoupled Role vs. Stage Instructions & 10 Protected Built-In Personas (`#20`, `#18`):**
  - Workflow v2 stages now accept an optional declarative `instructions` block rendered under `## Stage Instructions`, freeing built-in personas from legacy v1 artifact names.
  - Added dedicated **`spec-analyst`** (`claude-sonnet-4-6:medium`) for BMAD, OpenSpec, and Research spec stages, kept `feature-sdlc-v2:discuss` on `staff-architect`, wired `test-verifier` onto dedicated test/reproduction stages, and tuned routine thinking defaults (`careful-implementer: medium`, `release-operator: low`, `docs-curator: low`).
- **Review Memory & Cumulative `verification-report.md` (`#19`, `#25`):**
  - `test_review` reads `project` + `repo` memory slices and receives prior-cycle `verification-report.md` under `inputs/prior-artifacts/` on remediation cycles.
  - On pass, the Coordinator deterministically appends an **Engine Verification Summary** footer (`engine-arch-check.json` + `docs-check.json`) onto `verification-report.md`, re-hashes atomically, and attaches it to `pr_signoff`.
- **Zero-Inbound Bundle-Backed Worker Context Tools (`#14`):**
  - Every harness launch stages secret-free `inputs/stage-context.json` (`<= 128 KiB`) and latest verified scope artifacts (`inputs/prior-artifacts/`, `<= 256 KiB/file`, `1 MiB` total cap).
  - `pi-factory-bridge` provides 4 read-only zero-network tools (`factory_get_run_context`, `factory_get_plan`, `factory_read_artifact`, `factory_get_feedback`) behind a transport-agnostic `WorkerContextProvider` ready for optional coordinator-initiated outbound `ssh -R` two-way RPC in Track 4 (M2).

### 3.18 Active Harness DAG Markers, 40/60 Auto-Zooming DAG Mindmap & PR Sensor Warning (Phase D5)
- **Active Harness & Controller DAG Markers (`fb-f955bc6a`):**
  - Actively executing nodes in `TaskHistoryDag` (including concurrent Change agents and offside `factory-controller` recovery runs) display a live pulsing halo/dot, active harness/persona badge chip, and a direct inline **Rex ↗** jump pill (hidden in Static Demo Mode).
- **40/60 Auto-Zooming DAG Mindmap Popup (`fb-e7666c2e`):**
  - Open **Mindmap ⤢** from `/runs/[id]` or **DAG Mindmap ⤢** from the Board `TaskSideDrawer` to inspect deep branching pipelines in a 40% / 60% split modal:
    - **Left 40%:** Interactive auto-zooming DAG with **`1-Step (1)`**, **`2-Step (2)`**, and **`Full (F)`** focus presets, live agent quick-jump pills, and full keyboard cursor traversal (`←`/`→` parent/child, `↑`/`↓` adjacent swimlanes, `Esc` close).
    - **Right 60%:** Synchronized step detail inspector with tabbed **Chat Session**, **Artifacts** (Markdown + JSON/YAML tree viewer + Cross-Arch verdict), **Gates & Waits**, and on-demand **Live Terminal ⤢** popup.
- **Missing PR Sensor Warning (`waiting_for_external`):**
  - Whenever a non-terminal Run or Change enters `waiting_for_external` (or holds a pending `ExternalWait`) while `factoryd` has no active `pr.poll` sensor plugin attached, an explicit amber warning appears on `/runs/[id]`, `TaskSideDrawer`, the Mindmap inspector, and Board cards (`⚠ No PR sensor`).

### 3.19 Declarative Multi-Account Plugin Registry & Per-Repo Binding (Phase D6)
- **Declarative `~/.aifragments-factory/plugins/*.yaml` Auto-Loading:**
  - Place one YAML profile per account/org under `~/.aifragments-factory/plugins/` (auto-loaded by `factoryd run` with no `--pr-plugin` flags required; `--pr-plugin` remains supported as a backward-compatible override).
  - Supports **Pi-style `!command` secret resolvers** (e.g. `GH_TOKEN: "!gh auth token --user leika"` or `"!op read ..."`), `env:VAR` host passthrough, and plain literals — lazily evaluated per plugin spawn with a 60s volatile in-memory TTL cache, 5s timeout, and 8 KiB stdout cap.
  - Resolved secrets are injected **strictly** into the plugin child process environment (never CLI argv, never persisted in SQLite, never returned in `/api/state`, and excluded from portable `factory export`).
- **3-Layer Per-Repository Binding Precedence (Fail-Closed):**
  1. `Repository.pr_plugin_id` (Hub → Projects → Edit Repository)
  2. `Project.pr_plugin_id` (Hub → Projects → Default PR Plugin Profile)
  3. First enabled profile (sorted by `id`) whose `match_repos` glob matches the repository's remote URL or slug (e.g. `github.com/codingfragments/*`)
  4. Explicit global `default: true` profile (or the sole enabled profile)
  - Explicitly binding a missing or disabled profile fails closed rather than silently routing PRs to the wrong account.
- **Health & Auth Testing (Web Hub & CLI):**
  - Click **Test Plugin** in **Hub → Nodes & Plugins** or run `factory plugin list` / `factory plugin test <id>` (`POST /api/plugins/{id}/test`) to force-refresh `!command` env resolution and verify live authentication (e.g., `Authenticated with GitHub as @leika`).

---

## 4. Regenerating Documentation Screenshots (Contributors)

Screenshots in `docs/assets/screenshots/` are generated from deterministic `--demo` fixtures via:
```fish
mise run docs-screenshots
```
Prerequisites: Node 22.12+ (or a newer supported LTS) and Chrome/Chromium (override path with `set -x CHROME_BIN /path/to/chrome`). The task rebuilds `web/build` and `factory`, runs `scripts/capture-docs-screenshots.mjs` against `factory daemon run --demo --web-dir web/build` (via headless Chrome CDP) and `factory-tui`'s `TestBackend` SVG exporter, validates live connectivity (`● Live`) and all 36 captures in a same-filesystem staging directory, and swaps the staged directory into `docs/assets/screenshots/` with rollback on failure.
