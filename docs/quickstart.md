# Quickstart & M0 Walking Skeleton Guide

`aifragments-factory` ships a standalone **Rust Coordinator Daemon (`factoryd`)** and a **themeable SvelteKit + Tailwind CSS v4 Mission Control UI (`web/`)** supporting **Catppuccin Macchiato** (dark) and **Catppuccin Latte** (light).

It runs in three modes:
1. **Standalone Static Demo Mode (Zero Backend):** Explore the Swimlane Kanban, interactive `Ask`/`Brief`/`Grill`/`StageApproval` gates, Factory Hub meaningful hints, and Local Feedback drawer directly in the browser with deterministic fixtures.
2. **Backend Demo Mode (`factoryd run --demo` / `start --demo`):** Runs the real Axum + SQLite (in-memory) daemon seeded with realistic multi-project / multi-repo data without spawning live Rex/Pi processes.
3. **Live Single-Node Mode (`factoryd run` / `start`):** Launches real interactive `pi.dev` sessions inside local **Rex** panes with `factory-bridge.ts`, live SSE streaming, steering via `inbox.jsonl`, Human Takeover Lease, and one-click Rex focus switching.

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
| `GET /api/state` | Consistent single-revision WAL `FactorySnapshot` |
| `GET /api/events` | Server-Sent Events stream (`harness_event`, `gate_pending`, `gate_resolved`, `state_updated` incl. `stream_lag_resync`) |
| `GET /api/runs/{run_id}/events` | Persisted `HarnessEvent[]` history for one run |
| `POST /api/projects` | Register a Project with 1..N local Repositories & sync Layers 0–2 Memory into FTS5 |
| `POST /api/requirements/start` | Prepare isolated 1..N repo git worktrees, push immutable bundle, and start the full 6-stage DAG |
| `GET /api/artifacts/{id}/content` | Fetch bounded artifact content (`plan.md`, `arch-check.json`, `docs-diff.md`) for Gate review |
| `GET /api/memory/search?q=...` | Search Git-backed Layers 0–2 Memory via SQLite FTS5 |
| `POST /api/memory/proposals/{id}/accept\|reject` | Atomically promote accepted proposal into Git Layers 0–2 & re-index FTS5 (or reject) |
| `POST /api/stages/launch` | Quick single-stage interactive `pi` + `factory-bridge.ts` launch inside Rex (disabled in `--demo`) |
| `POST /api/stages/{attempt_id}/steer` | Serialized, crash-safe `steer` / `follow_up` / `abort` delivery via `inbox.jsonl` |
| `POST /api/stages/{attempt_id}/handback` | Release `PausedForTakeover` lease via `resume_takeover` |
| `POST /api/stages/{attempt_id}/focus-rex` | Focus connected Rex.app client on the stage's pane (or return copyable `ManualHint`) |
| `POST /api/gates/{gate_id}/resolve` | Replay-safe gate decision + atomic `.res.json` delivery (auto-repaired on restart) |
| `GET/POST /api/feedback`, `PATCH /api/feedback/{id}`, `GET /api/feedback/export.md` | Global Local Feedback capture, triage, and Markdown export |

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
