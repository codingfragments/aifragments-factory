# Complete User Manual — Web UI, Ratatui TUI, CLI & Advanced Settings

This manual is the full operator reference for **`aifragments-factory` (`v0.1.0`)**. For a fast 5-minute start, see [Quickstart](quickstart.md) or the [Hands-On Tutorial](tutorial.md).

All shell examples use **fish** syntax.

---

## 1. Web Mission Control UI (`http://127.0.0.1:4170`)

When you install via Homebrew or `mise`, the SvelteKit Mission Control UI is **embedded directly inside the `factory` binary** — `factory up` (or `factory web`) serves it same-origin on whichever loopback `--bind` port the daemon uses (no Node or `pnpm` required).

### 1.1 Global Navigation Bar & Persistent Controls
Available across every page (`/`, `/runs/[id]`, `/hub`):
- **Views:** **Swimlane Board** (`/`) and **Factory Hub** (`/hub`).
- **Attention Pill (`N need attention`):** Real-time count of runs requiring human input (pending interactive gates, `PausedForTakeover`, `NeedsIntervention`, `Failed`, or restack/PR conflicts).
- **Mode Switcher (`Live` | `Static Demo`):**
  - **`● Live`:** Connected via HTTP + Server-Sent Events (`GET /api/events`) to your running `factory` daemon. Automatically refreshes on state broadcasts and handles disconnect/reconnect resyncs.
  - **`Static Demo` (`?demo=1`):** Runs completely in browser memory against deterministic fixtures (zero daemon required). All mutations (gates, Persona CRUD, Awareness acknowledge/revert, feedback) work interactively in memory for safe exploration.
- **Theme Switcher (`☾ Macchiato` / `☀ Latte`):** Zero-FOUC toggle between **Catppuccin Macchiato (dark)** and **Catppuccin Latte (light)**, persisted in `localStorage` and verified to WCAG AA (`>= 4.5:1`) contrast.
- **Global Local Feedback Button (`Feedback N`):** Opens a slide-over drawer on any page to log bugs, feature ideas, or UX polish directly into SQLite `feedback_items` (auto-capturing current route, project, run, and stage) with status triage (`new`, `triaged`, `promoted`, `done`, `dismissed`) and 1-click Markdown export (`GET /api/feedback/export.md`).

### 1.2 Seven-Column Semantic Swimlane Kanban (`/`)
- **Project Swimlanes:** One horizontal swimlane per registered Project, grouped into the 7 canonical RFC-004 columns:
  `INTAKE` · `DISCOVER` · `PLAN` · `IMPLEMENT` · `VERIFY` · `PR & MERGE` · `DONE`.
- **Card Anatomy:**
  - Requirement title & private workflow stage label (e.g., `Pre-PR Sign-Off`, `Architecture Plan`, `implement`).
  - Semantic column tag + status pill (`Running`, `Waiting for Human`, `Waiting for External`, `Human Takeover`, `Completed`, `Needs Intervention`).
  - Stage-kind badge when applicable (`Human Gate`, `External Wait`), gate-type badge (`ASK`, `BRIEF`, `GRILL`, `STAGE_APPROVAL`, `SIGNOFF`), multi-repo count (`3 repos`), and Plan/Change progress (`Plan v2 · 1/3`).
  - Quick actions: **`Inspect →`** (opens `/runs/[id]`) and **`Switch Rex ↗`** (focuses the live Rex pane when the active attempt carries a mux handle).
- **Launching Work From the Board:**
  - **`+ New Requirement (6-Stage DAG)`:** Opens the full pipeline launcher — select Project, target repositories, title/description, and a **Workflow v2 Playbook** from the live `GET /api/workflows` catalog (or legacy `default-sdlc-v1`), then click **`Start Pipeline`**.
  - **`Quick Single Stage`:** Launches a standalone interactive `pi` + `factory-bridge.ts` stage directly on a local repository path (disabled in `--demo` mode).

### 1.3 Run Detail, Interactive Branching DAG & Gate Workspace (`/runs/[id]`)
- **Pending Interactive Gates Panel (Top):**
  - **`ASK`:** 1–4 structured questions (2–4 options each, single- or multi-select, recommended badge, custom text answer). Requires an explicit answer for every question before submitting.
  - **`BRIEF`:** Paced multi-section briefing showing `tray` context, numbered chunks (`main_point`, `purpose`, `key_points`, `details`, `remember`), chunk & summary questions, and operator notes.
  - **`GRILL`:** Round-by-round adversarial pre-mortem showing prior decisions and requiring an explicit choice or custom answer.
  - **`STAGE_APPROVAL`:** Approve / Revise gate showing linked artifacts (`plan.md`, `arch-check.json`, `docs-diff.md`) and memory proposals.
  - **`HUMAN_STAGE_DECISION`:** Zero-harness v2 stage decision presenting linked artifacts (when attached), an optional **`plan.yaml` override editor** when `allow_plan_edit: true` (validated for DAG & project repo membership before resolving), and buttons for every declared transition (`start`, `approve`, `revise`, `cancel`).
- **Interactive Branching Task-History DAG (`DAG Graph View` | `Compact List` toggle):**
  - Renders `Requirement → Run → Outer Stages → Plans (v1..vN) → Changes → StageAttempts` as a clean horizontal swimlane SVG graph.
  - **Legend & Visual Encoding:**
    - **Forward transitions** (`blue`/`lavender`), **Backtrack / Conflict arcs** (`peach` dashed curve), **Git Stacked PR lineage** (`teal`, from `change_repo_prs.parent_change_id`), **Logical `depends on`** (`sky`, from `change.depends_on`), **Human Gate** (`yellow` border), **External Wait / Replan** (`lavender` dashed curve).
    - **Show superseded plans** checkbox toggles historical Plans (`Plan v1`) without shifting chronological attribution.
  - **Synchronized Node Inspector & Inline Artifact Viewer:** Clicking any Run, Plan, Change, or StageAttempt node updates the inspector panel directly beneath the graph — displaying status, persona, node, verdict/transition, per-repo PR table (branch, base, PR #, restack state), inline Markdown artifacts (`merge-verify.md`, `review.md`, `docs-diff.md`), and structured **Cross-Architecture Report cards** (`arch-check.json` with `HardBlocker` vs. `Advisory` badges).
- **Live Steering, Takeover & Event Stream:**
  - Send **`Steer`** or **`Follow-up`** messages mid-turn (`POST /api/stages/{attempt_id}/steer`), stop an active turn with **`Abort Turn`**, jump into the terminal pane via **`Switch Rex to Agent ↗`**, and release a `PausedForTakeover` lease with **`Hand Back to Factory`**.
  - Live normalized `HarnessEvent` stream displays turns, tool calls, model failovers, token usage, cost, and takeover transitions.

### 1.4 The 6-Pillar Factory Hub (`/hub`)
Deep-link directly to any pillar via `/hub?tab=personas|workflows|skills|memory|nodes|telemetry`:

1. **Personas (`/hub?tab=personas`):**
   - Cards for all 8 built-in personas + custom personas showing ordered model failover chain (`primary` + `fallback #N`), transient-error threshold, skills/extensions chips, Persona MCP badge, and USD budget cap.
   - **`+ New Persona`** / **`Edit`** opens a native focus-trapped `<dialog>` with UTF-8 byte-length validation matching the daemon 1:1 and a **lossless structured MCP Server editor** (explicit `Command (stdio)` vs. `HTTP(S) URL` transport, individual exact argument rows preserving spaces/pipes/empty strings, and env-var-name-only `env_passthrough`).
   - **`Delete`** is disabled for built-in personas and returns `409 Conflict` if any `stage_attempts` row references the persona.
2. **Workflows (`/hub?tab=workflows`):**
   - Interactive catalog of all 5 built-in Workflow v2 playbooks (`feature-sdlc-v2`, `refactor-stacked-v2`, `bugfix-fast-v2`, `research-spike-v2`, `doc-sync-v2`), displaying delivery policy (`branch_strategy`, `merge_mode`, `on_plan_invalidated`, `max_plan_revisions`, `conflict_policy`), `task_max_bytes`, outer stages, sensor poll intervals (`pr-sensor 90s`), and nested 8-stage `Per-Change Loop` cards.
3. **Skills & MCP (`/hub?tab=skills`):**
   - Aggregated catalog of Persona-declared skills and extensions (`factory-bridge.ts`) plus the **Persona-Layer MCP Opt-In Declarations** audit table (showing persona additions alongside the reminder that effective launch merges `Global → Project → Persona` and never inherits `~/.pi/agent/mcp.json`).
4. **Memory & Awareness (`/hub?tab=memory`):**
   - **Awareness Feed:** Tier-3 `auto_with_awareness` journal showing status pills (`Needs Review`, `Acknowledged`, `Reverted`, `Revert Conflict`), target layer, path, commit SHA, diff preview, and 1-click **`Acknowledge`** / **`Revert Commit`** (truthfully surfacing `revert_conflict` warnings).
   - **Memory Promotion Proposals:** Tier-2 `approval_gate` queue with **`Accept & Promote`** / **`Reject`**.
   - **6-Dimension Orthogonal Memory Explorer:** Filter by dimension (`Global · Strict PR`, `Project · Approval Gate`, `Repository · Approval Gate`, `WorkflowType · Auto + Awareness`, `Persona · Auto + Awareness`, `Task · Ephemeral / Run`), filter by source (`Factory Memory Repo` vs. `In-Repo (Read-Only)`), and search via daemon SQLite FTS5 (content-based `memoryDocsRevision` preserves active search results across unrelated SSE refreshes).
5. **Nodes & Plugins (`/hub?tab=nodes`):**
   - Compute worker node cards (`local` + M2 SSH hints) showing `id`, `transport_kind`, `mux_kind`, `work_root`, optional outbound `ssh_host`, and `✓ git` / `✓ mux/rex` / `✓ harness/pi` probes.
   - Built-in & JSON-RPC 2.0 stdio plugin registry with versions and capability chips.
6. **Telemetry (`/hub?tab=telemetry`):**
   - Aggregate KPI cards (**Total Cost USD**, **Input Tokens**, **Output Tokens**, **Cache Read**, **Failovers / Retries**) + per-run ledger linking directly to `/runs/[id]`.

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

---

## 3. Advanced Settings, Files & Environment Variables

### 3.1 On-Disk State & File Paths (Default Root: `~/.aifragments-factory/`)

| Path | Purpose | Override Flag |
|---|---|---|
| `~/.aifragments-factory/state.db` | Persistent SQLite WAL + FTS5 database (live mode; ignored in `--demo`) | `--db <path>` |
| `~/.aifragments-factory/work/` | Isolated per-Run/Change git worktrees, immutable Execution Bundles, stage mailboxes (`events.jsonl`, `inbox.jsonl`, `*.res.json`) | `--work-root <path>` |
| `~/.aifragments-factory/factoryd.pid.json` | Atomic PID, bound address, mode, and OS `lstart` identity metadata (+ sibling `.lock` file) | `--pid-file <path>` |
| `~/.aifragments-factory/factoryd.log` | Detached background daemon stdout/stderr log | `--log-file <path>` |

### 3.2 Environment Variables

| Variable | Scope | Default | Description |
|---|---|---|---|
| `FACTORY_URL` | `factory` CLI | `http://127.0.0.1:4170` | Default coordinator base URL (overridden by `--url` or `up --bind`) |
| `FACTORY_PR_PLUGIN_CMD` | Daemon | *(unset)* | Out-of-process JSON-RPC 2.0 PR sensor/ops executable (e.g., `node`); overridden by `--pr-plugin` |
| `FACTORY_PR_PLUGIN_ARGS` | Daemon | *(unset)* | JSON string array or whitespace-separated args for `FACTORY_PR_PLUGIN_CMD`; overridden by `--pr-plugin-arg` |
| `FACTORY_PR_PLUGIN_ID` | Daemon | `pr-sensor` | Logical plugin identifier; overridden by `--pr-plugin-id` |
| `NO_COLOR` | CLI & TUI | *(unset)* | Any non-empty value disables ANSI/RGB color output (monochrome TUI palette) |
| `RUST_LOG` | Daemon | `factory_daemon=info,tower_http=info` | Standard `tracing_subscriber` log filter (e.g., `factory_engine=debug,factory_daemon=debug`) |
| `VITE_FACTORY_API_URL` | Web dev/preview | *(auto)* | Overrides API origin in SvelteKit builds; embedded production builds default to same-origin `window.location.origin` |

### 3.3 Project Policy Settings (`factory project add`)

| Flag / Field | Default | Effect & Security Trade-Off |
|---|---|---|
| `--memory-root <dir>` | *(empty)* | Path to your Git Factory Memory Repo. Indexes durable Markdown from `global/`, `projects/`, `repos/`, `workflows/`, `personas/` into SQLite FTS5. |
| `--in-repo-memory <path>` | `["AGENTS.md"]` if present | Relative paths read **strictly from each repo's `default_branch`** into FTS5 as read-only (`in_repo`) context. |
| `--default-branch <name>` | Auto (`origin/HEAD` → `main`/`master` → `HEAD`) | Base branch used for isolated worktree creation, rebase/restack targets, and `in_repo_memory_paths` reads. |
| `--trust-pi` (`trust_project_pi`) | `false` | When `false`, Pi runs with `--no-approve` so untrusted repo `.pi/` scripts cannot auto-execute. Enable only for repos you fully trust. |
| `--strict-arch` (`strict_arch_blocking`) | `false` | Persisted project policy elevating LLM-inferred architecture advisories to blocking violations (active on the M1a check runner; stored for v2 wiring). |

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

### 3.5 Workflow v2 Delivery & Conflict Tuning (`factory workflow validate`)
Every custom Workflow v2 YAML (`version: 2`) can tune its `delivery` block:
- `branch_strategy`: `rebase_on_main` *(default)* or `stacked`
- `merge_mode`: `squash` *(default)*, `merge`, or `rebase`
- `on_plan_invalidated`: `escalate_human` *(default)* or `auto_replan_v2`
- `max_plan_revisions`: bounded replanning ceiling (e.g., `3`)
- `stacked`: `start_next_after` (`push_pr`), `restack_timing` (`on_parent_merge`), `retarget_base` (`true`), `push_mode` (`force_with_lease`)
- `conflict_policy`: `mode` (`harness_resolve` | `human_gate`), `resolver_persona` (`careful-implementer`), `verifier_persona` (`merge-verifier`), `require_test_review` (`true`)
- `memory_defaults.task_max_bytes`: byte cap for per-stage task memory slices (e.g., `8192` or `24576`)
- Stage guards: `max_retries` on `harness` stages, `max_cycles` *(required >= 1 on cyclic `human`/`wait` stages)*, `allow_plan_edit` on `human` stages, `require_human_confirm` on `merge` stages, and `sensor.poll_interval_secs` on `wait` stages.
