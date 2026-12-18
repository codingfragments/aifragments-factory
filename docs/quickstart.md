# Quickstart Guide

> Want a guided, step-by-step walkthrough (5-minute demo tour → onboarding your first project → running a live Workflow v2 pipeline)? Start with the **[Hands-On Quickstart Tutorial](tutorial.md)**.

`aifragments-factory` ships a standalone **Rust Coordinator Daemon (`factoryd`)**, a **themeable SvelteKit + Tailwind CSS v4 Mission Control Web UI (`web/`)**, and a **Native Ratatui TUI Cockpit (`factory-tui`)** — all supporting **Catppuccin Macchiato** (dark) and **Catppuccin Latte** (light) with verified WCAG AA contrast.

It runs in three modes:
1. **Standalone Demo Mode (Zero Backend):**
   - **Browser (`?demo=1`):** Explore the 7-column semantic Swimlane Kanban, interactive branching Task-History DAG, all 5 gate types (`Ask`/`Brief`/`Grill`/`StageApproval`/`HumanStageDecision`), the 6-Pillar Factory Hub, and Global Local Feedback against deterministic fixtures.
   - **Terminal (`mise run tui-demo`):** Explore the 7-column summary bar, Runs list + ASCII branching Task-History DAG, Pending Gates modals, compact Hub summary, and Global Local Feedback (`f`) using an in-memory SQLite demo store.
2. **Backend Demo Mode (`factoryd run --demo` / `start --demo`):** Runs the real Axum + in-memory SQLite + FTS5 daemon seeded with multi-project / multi-repo Workflow v2 data (including stacked PRs, `merge-verifier`, 6-dimension memory, and Awareness Feed events) without spawning live Rex/Pi processes.
3. **Live Single-Node Mode (`factoryd run` / `start`):** Runs against a persistent SQLite WAL + FTS5 database and launches real interactive `pi.dev` sessions inside isolated per-Change git worktrees and local **Rex** panes with `factory-bridge.ts`, live SSE streaming, steering via `inbox.jsonl`, Human Takeover Lease, one-click/one-key Rex focus switching, and optional out-of-process JSON-RPC PR sensors.

---

## 1. Prerequisites

- Rust (`cargo` / `rustc`, edition 2024)
- Node 22+ and `pnpm` (for `web/`)
- `bun` (for `extensions/pi-factory-bridge/factory-bridge.test.ts`)
- `mise` (optional task runner via root `mise.toml`)
- For Live Mode: `git`, `rex` (with Remote Control enabled in Rex.app for automatic client focus switching), and `pi` 1.8+

---

## 2. Running Locally With `mise` (Fish Shell)

### First-Time Setup
```fish
mise run web-install
```

### Option A — Background Daemon + Web UI
```fish
# Start factoryd in the background (use `mise run start` for live Rex + Pi mode)
mise run start-demo
mise run status

# Start SvelteKit Mission Control UI
mise run web-dev

# Later, stop the background daemon cleanly
mise run stop
```

### Option B — Foreground Console Mode
```fish
# Terminal 1 — foreground daemon with live console logs (Ctrl-C to stop)
mise run run-demo   # or: mise run run

# Terminal 2 — SvelteKit UI
mise run web-dev
```
Open `http://localhost:5173`. Append `?demo=1` (or click **Static Demo** in the top bar) to run purely against frontend fixtures without `factoryd`. Use the **☾ Macchiato / ☀ Latte** button in the top bar to switch themes (persisted in `localStorage`, defaulting to your OS light/dark preference).

---

## 3. Daemon CLI (`run | start | stop | status`) & HTTP/SSE API

```text
factoryd run    [--bind 127.0.0.1:4170] [--db <path>] [--work-root <path>] [--demo]
factoryd start  [--bind 127.0.0.1:4170] [--db <path>] [--work-root <path>] [--demo] [--pid-file <path>] [--log-file <path>]
factoryd stop   [--pid-file <path>]
factoryd status [--pid-file <path>]
```

- PID metadata defaults to `~/.aifragments-factory/factoryd.pid.json` and background logs to `~/.aifragments-factory/factoryd.log`.
- `stop` verifies the recorded PID belongs to `factoryd`, sends `SIGTERM` for graceful shutdown, and removes the PID file cleanly (idempotent if already stopped).
- `status` exits `0` when running and `3` when stopped (auto-cleaning stale PID files).

| Method & Path | Purpose |
|---|---|
| `GET /api/health` | Daemon version, mode, and measured local `git`/`rex`/`pi` availability |
| `GET /api/state` | Consistent single-revision WAL `FactorySnapshot` (including Workflow v2 Plans, Changes, PRs, Waits, Awareness Feed) |
| `GET /api/workflows` | Built-in Workflow v2 playbook catalog (`feature-sdlc-v2`, `refactor-stacked-v2`, `bugfix-fast-v2`, `research-spike-v2`, `doc-sync-v2`) |
| `POST /api/personas`, `PUT/DELETE /api/personas/{id}` | Full Persona CRUD with validation, built-in protection (`409`), and atomic reference guards |
| `GET /api/events` | Server-Sent Events stream (`harness_event`, `gate_pending`, `gate_resolved`, `state_updated` incl. `stream_lag_resync`) |
| `GET /api/runs/{run_id}/events` | Persisted `HarnessEvent[]` history for one run |
| `POST /api/projects` | Register a Project with 1..N local Repositories & sync Orthogonal Memory into FTS5 |
| `POST /api/requirements/start` | Prepare isolated 1..N repo git worktrees, push immutable bundle, and start a Workflow v2 (or legacy v1) DAG run |
| `GET /api/artifacts/{id}/content` | Fetch bounded artifact content (`plan.md`, `arch-check.json`, `docs-diff.md`, `merge-verify.md`) for Gate/DAG inspection |
| `GET /api/memory/search?q=...` | Search durable Git-backed Orthogonal Memory (5 durable dimensions + configured in-repo docs) via SQLite FTS5 |
| `POST /api/memory/proposals/{id}/accept\|reject` | Atomically promote accepted proposal into Git Memory & re-index FTS5 (or reject) |
| `POST /api/memory/awareness/{id}/acknowledge\|revert` | Acknowledge or crash-safely Git-revert Tier-3 `auto_with_awareness` memory promotions |
| `POST /api/stages/launch` | Quick single-stage interactive `pi` + `factory-bridge.ts` launch inside Rex (disabled in `--demo`) |
| `POST /api/stages/{attempt_id}/steer` | Serialized, crash-safe `steer` / `follow_up` / `abort` delivery via `inbox.jsonl` |
| `POST /api/stages/{attempt_id}/handback` | Release `PausedForTakeover` lease via `resume_takeover` |
| `POST /api/stages/{attempt_id}/focus-rex` | Focus connected Rex.app client on the stage's pane (or return copyable `ManualHint`) |
| `POST /api/gates/{gate_id}/resolve` | Replay-safe gate decision (`Ask`/`Brief`/`Grill`/`StageApproval`/`HumanStageDecision`) + atomic `.res.json` delivery for worker gates |
| `GET/POST /api/feedback`, `PATCH /api/feedback/{id}`, `GET /api/feedback/export.md` | Global Local Feedback capture, triage, and Markdown export |

### Optional External GitHub PR Sensor & Ops Plugin (Live Mode)
To enable external `pr_review_wait` polling, stacked PR base retargeting, and ordered merges without coupling core crates to GitHub, ensure the GitHub CLI (`gh`) is installed and authenticated (`gh auth status`), then point `factoryd` at the out-of-process JSON-RPC 2.0 stdio plugin:

```fish
set -x FACTORY_PR_PLUGIN_CMD node
set -x FACTORY_PR_PLUGIN_ARGS plugins/factory-plugin-github/factory-plugin-github.mjs
mise run run
```

---

## 4. Native Ratatui TUI Cockpit (`factory-tui`)

Launch the terminal cockpit against a running `factoryd` daemon (SSE live updates + polling fallback) or in standalone `--demo` mode with zero daemon required:

```fish
# Standalone --demo mode (deterministic in-memory fixtures)
mise run tui-demo

# Live mode against factoryd on http://127.0.0.1:4170 (auto-falls back to --demo if unreachable)
mise run tui

# Custom URL / Catppuccin Latte light theme
cargo run -p factory-tui -- --url http://127.0.0.1:4170 --theme latte
```

- **Minimum terminal size:** `60×16` (below that, interactive actions pause safely until resized).
- **Principal keybindings:** `1`/`2`/`3`/`Tab` switch views (Runs + ASCII DAG, Pending Gates, Hub Summary); `j`/`k` select Run or Gate; `J`/`K` scroll the ASCII DAG; `g` opens the interactive Gate modal (strictly for the selected Run on the Runs tab); `x` jumps Rex focus (`POST /api/stages/{id}/focus-rex`, opening a dedicated copyable command modal on fallback); `f` opens Global Local Feedback; `t` toggles Catppuccin Macchiato / Latte; `s` toggles superseded Plans; `r` refreshes; `?` help; `q`/`Ctrl-C` quits.
- **Explicit gate confirmation:** All 5 gate types (`Ask`, `Brief`, `Grill`, `StageApproval`, `HumanStageDecision`) start with zero pre-selected decisions — press `Space` (or `a`/`r`) to choose explicitly before pressing `Enter` to submit.

---

## 5. Running the Full Verification Gate

```fish
mise run check
```
(Runs `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace`, `bun test`, `pnpm --dir web check`, `pnpm --dir web test`, and `pnpm --dir web build`.)
