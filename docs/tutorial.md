# Hands-On Quickstart Tutorial

This tutorial walks you step-by-step from a **5-minute zero-risk demo tour** to **onboarding your first real multi-repo project and running a live agentic pipeline** on your machine.

All shell examples use **fish** syntax.

---

## Part 1 — 5-Minute Tour in Demo Mode (No Live Agents, Zero Tokens)

### Step 1: Install frontend dependencies & start `factoryd --demo`
```fish
mise run web-install
mise run start-demo
mise run status
```
`factoryd` runs in the background on `http://127.0.0.1:4170` with an in-memory SQLite + FTS5 database pre-seeded with two projects (`aifragments-factory` and multi-repo `Atlas Commerce`), 7 runs, 8 built-in Personas, 5 Workflow v2 playbooks, 6-dimension memory fixtures, and Awareness Feed entries.

### Step 2: Explore the Web Mission Control UI
```fish
mise run web-dev
```
Open `http://localhost:5173` (verify the top bar shows the green **`● Live`** pill, or click **`Static Demo`** / append `?demo=1` to run purely in the browser without `factoryd`).

1. **7-Column Semantic Swimlane Kanban (`/`):**
   - Notice runs from mixed workflows share the same 7 semantic columns (`INTAKE`, `DISCOVER`, `PLAN`, `IMPLEMENT`, `VERIFY`, `PR & MERGE`, `DONE`), while each card displays its workflow's private stage label (e.g., `Pre-PR Sign-Off`), `Human Gate` / `External Wait` pills, and `Plan v2 · 1/3` progress.
   - Toggle **☾ Macchiato / ☀ Latte** in the top bar to switch themes.
2. **Interactive Branching Task-History DAG (`/runs/run-atlas-stacked-v2`):**
   - Click **Inspect →** on *"Migrate Payment Gateway to v2 across API → SDK → Web (Stacked PRs)"*.
   - Examine the branching DAG:
     - **Outer Stages:** `Refactor Discovery` → `Stacked Refactor Plan` → `Plan Sign-Off` (`HUMAN`).
     - **Versioned Plans:** `Plan v1 (superseded)` → dashed `replan v2` curve → `Plan v2 (active)` (toggle *Show superseded plans* to compare).
     - **Stacked Changes & Conflict Chain:** Notice logical `depends_on` edges are visually distinct from actual same-repo Git stacking (`stacked (sdk)`). Scroll right on `ch-02-gateway-sdk` to see the arched peach `restack_conflict` curve → `Resolve Restack Conflict` → `Verify Conflict Resolution` (`@merge-verifier`) → `Push Stacked PR` → `PR Awaiting Review` (`WAIT`).
   - Click **`Verify Conflict Resolution`** in the DAG to open the synchronized **Node Inspector & Inline Artifact Viewer** showing `merge-verify.md`.
   - At the top of the page, resolve the pending **`HumanStageDecision`** gate (`Pre-PR Sign-Off`) by clicking **`approve`** or **`revise`**.
3. **6-Pillar Factory Hub (`/hub`):**
   - **Personas:** Inspect all 8 built-in personas (`staff-explorer`, `staff-architect`, `careful-implementer`, `test-verifier`, `adversarial-reviewer`, `merge-verifier`, `release-operator`, `docs-curator`). Click **`+ New Persona`** to create a custom persona with an ordered model failover chain (`provider/model-id:thinking`), budget cap, and optional structured MCP servers, then **Edit** or **Delete** it (built-in personas are protected with `409 Conflict`).
   - **Workflows:** Click through all 5 built-in Workflow v2 playbooks (`feature-sdlc-v2`, `refactor-stacked-v2`, `bugfix-fast-v2`, `research-spike-v2`, `doc-sync-v2`) to inspect branch strategy, plan invalidation, conflict policy, outer stages, and nested 8-stage `Per-Change Loop` pipelines.
   - **Skills & MCP:** Review registered skills, extensions (`factory-bridge.ts`), and Persona-layer MCP opt-in declarations.
   - **Memory & Awareness:** Click **Acknowledge** or **Revert Commit** on an Awareness Feed entry, accept/reject a Memory Promotion Proposal, and filter or FTS5-search docs across dimensions and source kinds (`Factory Memory Repo` vs. `In-Repo (Read-Only)`).
   - **Nodes & Plugins** and **Telemetry:** Check worker node `git`/`rex`/`pi` probes, built-in plugins, and aggregate token/cost/failover rollups.

### Step 3: Try the Native Ratatui TUI Cockpit
In a second terminal (`>= 60×16` cells):
```fish
# Connect live over HTTP + SSE to your running factoryd --demo
mise run tui

# Or run completely standalone without any daemon
mise run tui-demo
```
Try these keys inside `factory-tui`:
- `1` / `2` / `3` or `Tab` — switch between **Runs + ASCII DAG**, **Pending Gates**, and **Hub Summary**
- `j` / `k` — select a Run or Pending Gate; `J` / `K` — scroll the ASCII branching DAG
- `g` — open the interactive Gate modal for the selected Run (press `Space` to choose explicitly, then `Enter` to submit)
- `x` — one-key **Rex Focus Jump** (in demo mode, displays a copyable `rex focus -s ...` command modal)
- `f` — **Global Local Feedback** hotkey (persisted to SQLite `feedback_items`)
- `t` — toggle **Catppuccin Macchiato / Latte**; `s` — toggle superseded Plans; `?` — help; `q` — quit

When finished with the demo tour:
```fish
mise run stop
```

---

## Part 2 — Onboarding Your Local Node & First Real Project (Live Mode)

### Step 1: Verify Local Node Readiness (Single-Node M1)
Currently, `aifragments-factory` runs on your **local machine (`local` node via `LocalTransport`)** — remote multi-node onboarding over one-way outbound SSH (`SshTransport`) arrives in **M2**.

Verify the three local worker tools are on your `PATH`:
```fish
git --version
rex --version
pi --version
```
For automatic one-click / one-key Rex pane switching, enable **Remote Control** inside Rex.app.

### Step 2: Start `factoryd` in Live Mode (Optional: Attach GitHub PR Plugin)
```fish
# Plain live mode (local SQLite WAL+FTS5 at ~/.aifragments-factory/factory.db)
mise run start
mise run status
```
If you want external `pr_review_wait` polling, stacked PR base retargeting, and ordered merges against GitHub, authenticate `gh` (`gh auth status`) and start `factoryd` with the out-of-process JSON-RPC plugin:
```fish
set -x FACTORY_PR_PLUGIN_CMD node
set -x FACTORY_PR_PLUGIN_ARGS plugins/factory-plugin-github/factory-plugin-github.mjs
mise run run
```
Check `http://127.0.0.1:4170/api/health` (or `/hub?tab=nodes` in the Web UI) to confirm `git ✓`, `mux/rex ✓`, and `harness/pi ✓`.

### Step 3: Register Your Project & Repositories
Register a 1..N-repository project via `POST /api/projects` (fish syntax):
```fish
set payload '{
  "slug": "my-platform",
  "name": "My Platform",
  "memory_root": "/path/to/my-factory-memory-repo",
  "trust_project_pi": false,
  "strict_arch_blocking": false,
  "repositories": [
    {
      "slug": "api",
      "local_path": "/path/to/my-platform-api",
      "default_branch": "main",
      "arch_role": "backend-api",
      "in_repo_memory_paths": ["AGENTS.md"]
    }
  ]
}'

curl -sS -X POST http://127.0.0.1:4170/api/projects \
  -H 'content-type: application/json' \
  -d $payload
```
Key onboarding options:
- **`memory_root`:** Optional path to a Git repository storing durable memory (`global/`, `projects/<slug>/topology.yaml`, `repos/<slug>/`, `workflows/`, `personas/`). On registration, durable Markdown files and configured `in_repo_memory_paths` are indexed into SQLite FTS5.
- **`trust_project_pi`:** Defaults to `false` (`pi --no-approve`) for repo trust safety.
- **`strict_arch_blocking`:** Defaults to `false` (deterministic `topology.yaml` violations auto-backtrack; LLM-inferred notes appear as advisory cards unless set `true`).

---

## Part 3 — Running Your First Live Agentic Pipeline

1. **Launch a Requirement:**
   - Open `http://localhost:5173` (with `mise run web-dev`) and click **`+ New Requirement`**.
   - Choose your registered Project, target repositories, title/description, and a **Workflow v2 Playbook**:
     - `feature-sdlc-v2` — Full multi-Change feature loop (`rebase_on_main` default)
     - `refactor-stacked-v2` — Opt-in squash-safe stacked PRs with `auto_replan_v2` & `merge-verifier`
     - `bugfix-fast-v2` — Fast singleton bugfix (`reproduce -> implement -> test_review -> push_pr -> pr_review_wait -> merge`)
     - `research-spike-v2` — Zero-PR discovery, interactive briefing/grill, and ADR distillation
     - `doc-sync-v2` — Documentation audit and docs-only PR loop
2. **Collaborate Through Interactive Gates:**
   - During `discover` / `discuss` / `plan`, the live `pi` agent can pause via `factory_ask`, `factory_brief`, or `factory_grill`. Answer directly in the Web UI or `factory-tui` — your decision is delivered atomically via `.res.json` to resume the running agent.
   - At zero-harness `plan_signoff` (`HumanStageDecision`), review `plan.md`/`plan.yaml` (optionally editing `plan.yaml` when `allow_plan_edit: true`) and pick `approve` or `revise`.
3. **Intervene Anytime (Human Agency Always Wins):**
   - Use **Steer / Follow-Up / Abort** in the Web Run Detail view, or click **Switch Rex ↗** (press `x` in `factory-tui`) to jump straight into the live interactive `pi` pane.
   - Typing directly in the Rex pane immediately acquires a durable **`PausedForTakeover`** lease that freezes auto-advance, rebases/restacks, force-pushes, and merges until you explicitly hand back.
4. **Ship & Compound Institutional Memory:**
   - Review Cross-Architecture (`arch-check.json`) and Living-Docs (`docs-diff.md`) artifacts at review gates, promote approved memory proposals in `/hub?tab=memory`, and review any Tier-3 Awareness Feed commits (1-click **Acknowledge** or **Revert Commit**).
