# Quickstart & M0 Walking Skeleton Guide

`aifragments-factory` ships a standalone **Rust Coordinator Daemon (`factoryd`)** and a **SvelteKit + Tailwind CSS v4 Mission Control UI (`web/`)** that can run in three modes:

1. **Standalone Static Demo Mode (Zero Backend):** Explore the Swimlane Kanban, interactive `Ask`/`Brief`/`Grill`/`StageApproval` gates, Factory Hub meaningful hints, and Local Feedback drawer directly in the browser with deterministic fixtures.
2. **Backend Demo Mode (`factoryd --demo`):** Runs the real Axum + SQLite (in-memory) daemon seeded with realistic multi-project / multi-repo data without spawning live Rex/Pi processes.
3. **Live Single-Node Mode (`factoryd`):** Launches real interactive `pi.dev` sessions inside local **Rex** panes with `factory-bridge.ts`, live SSE streaming, steering via `inbox.jsonl`, Human Takeover Lease, and one-click Rex focus switching.

---

## 1. Prerequisites

- Rust (`cargo` / `rustc`, edition 2024)
- Node 22+ and `pnpm` (for `web/`)
- `bun` (for `extensions/pi-factory-bridge/factory-bridge.test.ts`)
- For Live Mode: `git`, `rex` (with Remote Control enabled in Rex.app for automatic client focus switching), and `pi` 1.8+

---

## 2. Running Locally (Fish Shell)

### Option A — Backend Demo Mode + Web UI
```fish
# Terminal 1: start coordinator daemon in isolated in-memory demo mode
cargo run -p factory-daemon -- --demo

# Terminal 2: start SvelteKit Mission Control UI
pnpm --dir web install
pnpm --dir web dev
```
Open `http://localhost:5173`. Append `?demo=1` (or click **Static Demo** in the top bar) to run purely against frontend fixtures without `factoryd`.

### Option B — Live Single-Node Mode (Real Rex + Pi)
```fish
# Terminal 1: start persistent coordinator daemon (binds strictly to 127.0.0.1:4170)
cargo run -p factory-daemon

# Terminal 2: start SvelteKit UI
pnpm --dir web dev
```
Click **+ Launch Live Pi Stage** on the Swimlane Board, supply an absolute local repository path, title, and prompt, then watch live `HarnessEvent`s stream over SSE, steer via `inbox.jsonl`, or click **Switch Rex to Agent** for immediate interactive takeover.

---

## 3. Daemon CLI & HTTP/SSE API Surface

```text
factoryd [--bind 127.0.0.1:4170] [--db <path>] [--work-root <path>] [--demo]
```

| Method & Path | Purpose |
|---|---|
| `GET /api/health` | Daemon version, mode, and measured local `git`/`rex`/`pi` availability |
| `GET /api/state` | Consistent single-revision WAL `FactorySnapshot` |
| `GET /api/events` | Server-Sent Events stream (`harness_event`, `gate_pending`, `gate_resolved`, `state_updated` incl. `stream_lag_resync`) |
| `GET /api/runs/{run_id}/events` | Persisted `HarnessEvent[]` history for one run |
| `POST /api/stages/launch` | Persist launch intent and launch interactive `pi` + `factory-bridge.ts` inside Rex (disabled in `--demo`) |
| `POST /api/stages/{attempt_id}/steer` | Serialized, crash-safe `steer` / `follow_up` / `abort` delivery via `inbox.jsonl` |
| `POST /api/stages/{attempt_id}/handback` | Release `PausedForTakeover` lease via `resume_takeover` |
| `POST /api/stages/{attempt_id}/focus-rex` | Focus connected Rex.app client on the stage's pane (or return copyable `ManualHint`) |
| `POST /api/gates/{gate_id}/resolve` | Replay-safe gate decision + atomic `.res.json` delivery (auto-repaired on restart) |
| `GET/POST /api/feedback`, `PATCH /api/feedback/{id}`, `GET /api/feedback/export.md` | Global Local Feedback capture, triage, and Markdown export |

---

## 4. Running Full Verification Checks

```fish
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
bun test extensions/pi-factory-bridge/factory-bridge.test.ts
pnpm --dir web check
pnpm --dir web test
pnpm --dir web build
```
