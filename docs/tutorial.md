# Hands-On Tutorial (Homebrew + `factory` CLI)

This guided walkthrough takes you from installing `factory` via Homebrew through a **5-minute zero-risk demo tour**, **onboarding your first real Git project**, and **running a live Workflow v2 agentic pipeline** — using only the `factory` CLI, embedded Web UI, and Native Ratatui TUI (no repo checkout or `curl` required).

All shell examples use **fish** syntax.

---

## Part 1 — Install & 5-Minute Tour in Demo Mode (Zero Tokens)

### Step 1: Install `factory`
```fish
# Homebrew (macOS Apple Silicon & Linux x64/ARM64)
brew tap codingfragments/tap git@github.com:codingfragments/homebrew-tap.git
brew install codingfragments/tap/aifragments-factory

# Alternative: mise github: backend
# mise use -g github:codingfragments/aifragments-factory

factory version
```

### Step 2: Launch the Demo Cockpit
```fish
factory up --demo
```
This starts the background coordinator in isolated `--demo` mode (in-memory SQLite + FTS5 pre-seeded with two projects, 7 runs, 8 built-in Personas, 5 Workflow v2 playbooks, 6-dimension memory fixtures, and Awareness Feed entries) and opens the **embedded Mission Control Web UI** at `http://127.0.0.1:4170`.

Verify the top bar shows the green **`● Live`** pill (you can also click **`Static Demo`** or append `?demo=1` to run purely in browser memory).

### Step 3: Tour the Web UI & CLI Together
1. **7-Column Semantic Swimlane Kanban (`/`):**
   - Runs from mixed workflows share the same 7 semantic columns (`INTAKE`, `DISCOVER`, `PLAN`, `IMPLEMENT`, `VERIFY`, `PR & MERGE`, `DONE`), while each card displays its workflow's private stage label (e.g., `Pre-PR Sign-Off`), the latest attempt's `Human Gate` or `External Wait` pill when applicable, and `Plan v2 · 1/3` progress for active multi-Change plans.
   - Toggle **☾ Macchiato / ☀ Latte** in the top bar.
   - From your terminal, query the exact same live board:
     ```fish
     factory run list --attention
     ```

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-board-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-board-light.png">
     <img alt="7-Column Semantic Swimlane Kanban" src="assets/screenshots/web-board-dark.png">
   </picture>

2. **Interactive Branching Task-History DAG (`/runs/run-atlas-stacked-v2`):**
   - Click **Inspect →** on `run-atlas-stacked-v2` (the stacked payment-gateway migration run).
   - Observe **Outer Stages** (`Refactor Discovery` → `Stacked Refactor Plan` → `Plan Sign-Off`), **Versioned Plans** (`Plan v1 (superseded)` → dashed `replan v2` → `Plan v2 (active)`), distinct logical **`depends on`** edges vs. actual same-repo Git stacking (**`stacked (sdk)`**), and the conflict chain (`Resolve Restack Conflict` → `Verify Conflict Resolution` `@merge-verifier` → `Push Stacked PR` → `PR Awaiting Review`).
   - Click **`Verify Conflict Resolution`** to inspect `merge-verify.md` inline.
   - Print the exact same branching DAG in your terminal:
     ```fish
     factory run dag run-atlas-stacked-v2 --all-plans
     ```
   - Resolve the pending **`HUMAN_STAGE_DECISION`** gate (`gate-gw-web-pr-signoff`) either in the Web UI (**`approve`** / **`revise`**) or via CLI:
     ```fish
     factory gate list --run run-atlas-stacked-v2
     factory gate resolve gate-gw-web-pr-signoff --transition approve --note "Diff verified"
     ```

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-dag-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-dag-light.png">
     <img alt="Interactive Branching Task-History DAG and HUMAN_STAGE_DECISION Gate" src="assets/screenshots/web-dag-dark.png">
   </picture>

3. **6-Pillar Factory Hub (`/hub`) & CLI Parity:**
   - **Personas:** View all 8 built-in roles (`staff-explorer`, `staff-architect`, `careful-implementer`, `test-verifier`, `adversarial-reviewer`, `merge-verifier`, `release-operator`, `docs-curator`). Create, edit, and delete a custom persona in `/hub?tab=personas` (built-in personas are editable and protected from deletion with `409 Conflict`), or manage via CLI:
     ```fish
     factory persona list
     factory persona show merge-verifier
     ```
   - **Workflows:** Inspect all 5 built-in Workflow v2 playbooks in `/hub?tab=workflows` or via CLI:
     ```fish
     factory workflow list
     factory workflow show refactor-stacked-v2
     ```
   - **Memory & Awareness:** Explore 6-dimension fixtures in `/hub?tab=memory` (daemon-backed SQLite FTS5 when connected; case-insensitive substring matching in browser-only Static Demo), or operate via CLI:
     ```fish
     factory memory search AGENTS
     factory memory awareness --unacked
     factory memory ack aware-mv-01
     factory memory revert aware-mv-01
     ```
   - **Nodes, Plugins & Telemetry:** Check `/hub?tab=nodes` (`✓ git`, `✓ mux/rex`, `✓ harness/pi`), `/hub?tab=skills`, and `/hub?tab=telemetry` (or `factory node list` & `factory plugin list`).

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/web-hub-memory-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/web-hub-memory-light.png">
     <img alt="Factory Hub — 6-Dimension Memory Explorer and Awareness Feed" src="assets/screenshots/web-hub-memory-dark.png">
   </picture>

### Step 4: Try the Native Ratatui TUI Cockpit
In a terminal at least **`60×16`** cells:
```fish
# Attach live over HTTP + SSE to your running demo daemon
factory tui

# Or run standalone with zero daemon
factory tui --demo
```
Keybindings to try:
- `1` / `2` / `3` or `Tab` — switch between **Runs + ASCII DAG**, **Pending Gates**, and **Hub Summary**
- `j` / `k` — select Run or Pending Gate; `J` / `K` — scroll the ASCII DAG
- `g` — open the interactive Gate modal for the selected Run (press `Space` to choose explicitly, then `Enter` to submit)
- `x` — one-key **Rex Focus Jump** on a run with a mux handle (select `run-m1b-tui` to view the copyable `rex focus -s ...` modal)
- `f` — **Global Local Feedback** hotkey (stored in in-memory SQLite during demo mode)
- `t` — toggle **Catppuccin Macchiato / Latte**; `s` — toggle superseded Plans; `?` — help; `q` — quit

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/tui-runs-dag-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/tui-runs-dag-light.png">
  <img alt="Native Ratatui TUI Cockpit — Runs and ASCII Branching DAG" src="assets/screenshots/tui-runs-dag-dark.png">
</picture>

Stop the demo daemon cleanly when done:
```fish
factory daemon stop
```

---

## Part 2 — Onboard Your Local Node & First Real Project (Live Mode)

> For deeper laptop setup (including `brew services`, Git Factory Memory Repo creation, and multi-repo tips), see **[Onboarding Guide 1: Single-Node Notebook](onboarding/single-node-notebook.md)**.

### Step 1: Verify Your Local Toolchain
```fish
factory doctor --verbose
```
Confirm `git`, `rex`, and `pi` all show `✓` (enable **Remote Control** inside Rex.app for automatic pane focus switching).

### Step 2: Start `factory` in Live Mode (Choose One Option)
Pick **either** plain live mode **or** live mode with the external GitHub PR sensor plugin (plugin config is loaded at daemon startup):

- **Option A — Plain live mode** (persistent SQLite WAL + FTS5 at `~/.aifragments-factory/state.db`; external `wait` stages are not polled without a PR plugin):
```fish
factory daemon start
factory daemon status
```
*(On macOS/Linux with Homebrew, you can alternatively run `brew services start aifragments-factory`.)*

- **Option B — Live mode with the GitHub PR sensor & ops plugin** (enables `pr_review_wait` polling, stacked PR base retargeting, and ordered merges; requires authenticated `gh auth status` + Node 22+):
```fish
set plugin_script (brew --prefix)/share/aifragments-factory/plugins/factory-plugin-github/factory-plugin-github.mjs
factory daemon start --pr-plugin node --pr-plugin-arg $plugin_script
```

### Step 3: Register Your Git Repository (Single or Multi-Repo)
```fish
# Inside or pointing at one or more local Git repositories:
factory project add /path/to/my-platform-api \
  --name "My Platform" \
  --memory-root /path/to/my-factory-memory-repo

# Verify registration
factory project show my-platform
```
What `factory project add` does automatically:
- Validates each path is a real Git worktree (`git rev-parse --show-toplevel`).
- Resolves each repo's default branch (`--default-branch` → `origin/HEAD` → `main`/`master` → `HEAD`, even if you are currently checked out on a feature branch!).
- Detects `AGENTS.md` automatically if `--in-repo-memory` isn't specified (indexed from each repo's `default_branch`).
- Applies safe defaults: `trust_project_pi = false` (`pi --no-approve`) and `strict_arch_blocking = false`.

---

## Part 3 — Run Your First Live Agentic Pipeline

### Step 1: Start a Requirement Run
Launch either from the Web UI (`factory web` → **`+ New Requirement (6-Stage DAG)`** → **`Start Pipeline`**) or directly from the CLI:
```fish
factory run start \
  --project my-platform \
  --title "Add idempotency key validation to checkout endpoint" \
  --desc "Validate UUIDv7 Idempotency-Key header on POST /v1/checkout with unit tests." \
  --workflow feature-sdlc-v2
```
Built-in playbooks you can pass to `--workflow` (omit `--workflow` to inherit the Project's configured default workflow, which starts as `default-sdlc-v1` on newly registered projects until changed in Project Settings):
- `feature-sdlc-v2` — Multi-Change feature SDLC (`rebase_on_main`)
- `refactor-stacked-v2` — Opt-in squash-safe stacked PRs + `auto_replan_v2` + `merge-verifier`
- `bugfix-fast-v2` — Fast singleton bugfix (`reproduce -> implement -> test_review -> push_pr -> pr_review_wait -> merge`)
- `research-spike-v2` — Zero-PR discovery, briefing/grill, and ADR distillation
- `doc-sync-v2` — Documentation audit and docs-only PR loop
- Or pass a path to your own validated `.yaml` file (`factory workflow validate ./my-flow.yaml`)

### Step 2: Advance the Initial `Triage & Enqueue` Gate
`feature-sdlc-v2` begins at a zero-harness **`enqueue`** human gate so you can confirm scope before spending any tokens:
```fish
factory gate list
# Copy the pending gate ID from `factory gate list`:
set gate_id "gate-example-id"
factory gate resolve $gate_id --transition start
```

### Step 3: Collaborate Through Interactive Gates & Live Takeover
- **Interactive Discovery & Planning:** When the running `pi` agent calls `factory_ask`, `factory_brief`, or `factory_grill`, answer directly in the Web UI (`http://127.0.0.1:4170`), in `factory tui` (`g`), or via `factory gate resolve $gate_id --response-json answer.json`.
- **Plan Sign-Off (`HUMAN_STAGE_DECISION`):** Inspect emitted artifacts on the preceding harness node in the Task-History DAG, optionally override `plan.yaml` (`--plan-yaml ./edited-plan.yaml` when `allow_plan_edit: true`), and choose `approve` or `revise`.
- **Mid-Run Steering & Human Takeover:**
  ```fish
  set run_id "run-example-id"
  set attempt_id "att-example-id"
  factory run steer $attempt_id "Prefer table-driven unit tests for error cases"
  factory run rex $run_id      # focus live Rex pane
  ```
  Submitting interactive input in the live Rex `pi` pane triggers `factory-bridge.ts` to emit a takeover event; once ingested by the watcher, the attempt enters a durable **`PausedForTakeover`** lease that freezes auto-advance, restacks, force-pushes, and merges until you hand back:
  ```fish
  factory run handback $attempt_id --note "Fixed edge case manually, continue verification"
  ```
  *(Or click **Hand Back to Factory** in the Web Run Detail view.)*

### Step 4: Inspect Progress & Curate Memory
- Track live progress via `factory run dag $run_id`, `factory tui`, or the Web UI (`http://127.0.0.1:4170`).
- Review emitted artifacts (`plan.md`, `review.md`, `merge-verify.md`, and `arch-check.json` / `docs-diff.md` when emitted) in the Task-History DAG Node Inspector.
- Curate any pending promotion proposals or Tier-3 Awareness Feed entries in `/hub?tab=memory` (or `factory memory proposals` / `factory memory awareness`).
- Log friction or ideas anytime with `factory feedback add "Idea title" --kind idea` and export them with `factory feedback export -o feedback.md`.
