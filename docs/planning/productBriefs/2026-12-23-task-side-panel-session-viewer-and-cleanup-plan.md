# Product Plan & Decision Record — Task Side Panel, User-Friendly Displays, Session Viewer & Stage Cleanup

- **Date:** 2026-12-23
- **Status:** Locked Plan — In Progress (4 staged PRs: PR 0 + PRs 1–3)
- **GitHub Issues Covered:** `#29` (*Board: open tasks in a sidebar drawer with full-view option*), `#28` (*Board: archive or resubmit finished tasks*)
- **In-App Feedback & Live Dogfooding Gaps Incorporated (`~/.aifragments-factory/state.db`):**
  - **Stuck `NeedsIntervention` on `todoapp` planning stage** — `plan.yaml` schema missing from stage prompt & unvalidated in-turn, `NeedsIntervention` reason thrown away instead of persisted, zero UI recovery actions, and no offside autofix controller.
  - `fb-2b6ad630` — *"need a side panel on the tasks, full view as a drill down"*
  - `fb-5451490a` — *"on the full screen task view, need better session display, want to be able to see the history, filter for thinking, tools, skills, output, input and steering. show in a chat style layout. add optional terminal copy with coloring, be able to optionally send text and steering in that live tail of the terminal output"*
  - `fb-eb83bad6` — *"cleanup old harness sections — got `factory_complete_stage verdict="pass" ... Stage marked completed with verdict=pass. Operation aborted` on one stage after moving to the next, when do we clean up those"*

---

## 1. Locked Design Decisions

| Decision | Locked Choice | Notes |
|---|---|---|
| **Delivery slicing** | **3 staged PRs:** PR 1 (Cleanup + Drawer + Human-First Cards) → PR 2 (Chat Session Viewer + ANSI Live Terminal Tail) → PR 3 (`#28` Archive & Resubmit) | Each PR passes full Rust + Web gates and `openai/gpt-6.3-astra` cross-model review before merge. |
| **Completed-stage Rex pane cleanup (`fb-eb83bad6`)** | **Cleanup on stage exit + archive scrollback** | Once coordinator persists terminal stage completion (and Human Takeover is **not** active), capture final ANSI scrollback to `<stage_dir>/terminal.ansi`, exit Pi gracefully, and `kill_block` after a short settle delay (2–5s). Fail-closed if takeover is active or cursor unreadable. |
| **Board Side Drawer UX (`#29`, `fb-2b6ad630`)** | **Actionable right-hand drawer + new-tab full view** | Clicking a Board card opens a ~480px slide-over drawer with plain-English status, stage/Change progress, inline gate actions, quick steer, and Rex jump; **"Open full view ↗"** opens `/runs/{id}` in a new browser tab (with a secondary same-tab link and `Esc` close). |
| **Board card density** | **Human-first cards; technical details in drawer & full view** | Kanban cards show Title + Work Type pill, plain-English status line, compact stage/Change progress bar, and attention callout; raw IDs, harness/node/model chips, and cost/tokens move to the Side Drawer and `/runs/{id}`. |
| **Live terminal tail Web input (`fb-5451490a`)** | **Explicit `Steer` vs `Send raw input` modes** | Default **Steer** delivers safely via `inbox.jsonl` (never triggers Human Takeover). Secondary **Send raw input** calls PTY `mux.send_input` for interactive prompts / non-Pi PTY harnesses, with an explicit inline warning when targeting a live Pi pane that raw input activates Human Takeover. |
| **Resubmit lineage (`#28`)** | **New `Requirement` + `Run` with `parent_run_id` link** | Preserves immutable run history; pre-fills the New Requirement modal with original title, description + follow-up notes, repos, work kind, and workflow override; links predecessor/successor in Side Drawer, Run header, and DAG. |

---

## 2. Four-PR Execution Plan (PR 0 + PRs 1–3)

### PR 0 — `NeedsIntervention` Explainability, `plan.yaml` Schema Guard, Recovery Actions & Offside `factory-controller` Autofix Task
- **Prevent `plan.yaml` failures at the source:**
  - Automatically inject the exact `plan.yaml` (and `pr-result.json`) schema + the Run's actual `target_repos` slugs into stage prompts expecting those artifacts (`crates/factory-engine/src/orchestrator.rs`).
  - Validate `plan.yaml` right inside `extensions/pi-factory-bridge/factory-bridge.ts` (`factory_emit_artifact` & `factory_complete_stage`) so agents self-correct malformed plans in-turn before completing the stage.
- **Persist & surface `NeedsIntervention` everywhere (`0014_intervention_reason_and_controller.sql`):**
  - Persist `intervention_reason: Option<String>` on `Run` and `StageAttempt` across every quarantine/escalation path (zero silent failures).
  - Add loopback-only `POST /api/runs/{run_id}/intervene` (`RetryStage`, `ReingestAndAdvance`, `SpawnController`, `Abort`) + prominent **"Needs Your Intervention"** recovery banner on `/runs/{id}` showing the exact reason and 1-click actions.
- **Offside `factory-controller` Autofix Persona & Task (not hardcoded in workflow YAMLs):**
  - Add built-in `factory-controller` persona (`BUILTIN_PERSONA_IDS`).
  - Dynamically spawn a bounded offside `$controller_recover` attempt (max 1 automatic attempt per stuck stage, strictly skipping when `PausedForTakeover` or harness-unconfigured) with full failure context and stuck stage artifacts.
  - Controller can repair malformed artifacts & signal `reingest`, nudge a fresh retry (`retry_stage`), or escalate with a plain-English diagnosis + structured human choices (`needs_human`).

### PR 1 — Completed-Stage Rex Cleanup (`fb-eb83bad6`), Actionable Task Side Drawer (`#29` / `fb-2b6ad630`) & Human-First Board Cards
- **Engine & Bridge (`crates/factory-engine/src/orchestrator.rs`, `crates/factory-daemon/src/watcher.rs`, `extensions/pi-factory-bridge/factory-bridge.ts`):**
  - On terminal stage transition (`Succeeded`, `Failed`, `Cancelled`, superseded), capture final colored ANSI scrollback via `mux.capture(handle, CaptureFormat::Ansi, false)` and persist atomically to `<stage_dir>/terminal.ansi` over `NodeTransport` (preserving M2 one-way SSH compatibility).
  - Fail-closed takeover check before teardown (`PausedForTakeover` / unreadable `bridge-cursor.json` blocks `kill_block`).
  - Graceful Pi exit + idempotent `mux.kill_block` after short settle grace; clean completion banner in `factory-bridge.ts` instead of confusing `Operation aborted`.
- **Web Board & Side Drawer (`web/src/lib/task-display.ts`, `web/src/lib/components/TaskSideDrawer.svelte`, `web/src/routes/+page.svelte`):**
  - Pure, unit-tested `task-display.ts` producing plain-English status phrasing, stage/Change progress indicators, and attention summaries.
  - Human-first Kanban cards (Title, Work Type, plain-English status, progress bar, attention pill).
  - Right-hand `TaskSideDrawer` with inline gate resolution (`Ask`/`Brief`/`Grill`/`HumanStageDecision`/`HarnessSelection`), Human Takeover handback, quick Steer, Focus in Rex, Progress & PR checklist, collapsible Technical Details, and **"Open full view ↗"** (new tab) + same-tab link.

### PR 2 — Full-Screen Chat Session Viewer & Colored ANSI Live Terminal Tail (`fb-5451490a`)
- **Domain & `ts-rs` (`crates/factory-domain/src/api.rs`):**
  - `SessionTranscriptEntry` (`thinking`, `tool`, `skill`, `output`, `input`, `steering`), `StageSessionTranscriptResponse`, `StageTerminalResponse`, `StageSendInputRequest`/`Response`.
- **Daemon (`crates/factory-daemon/src/session_parser.rs`, `crates/factory-daemon/src/routes.rs`):**
  - `GET /api/stages/{attempt_id}/session` — parses `<stage_dir>/session/*.jsonl` merged with `inbox.jsonl` steering and loaded `--skill` list (degrading gracefully to normalized `HarnessEvent`s for non-Pi PTY harnesses).
  - `GET /api/stages/{attempt_id}/terminal` — live colored ANSI capture while running, archived `<stage_dir>/terminal.ansi` after completion.
  - `POST /api/stages/{attempt_id}/input` — loopback-only (`403` on scoped tokens) raw PTY input via `mux.send_input` with takeover status reporting.
- **Web Full-Screen Run View (`web/src/routes/runs/[id]/+page.svelte`, `SessionChatViewer.svelte`, `AnsiTerminalTail.svelte`):**
  - Stage Attempt picker across current and historical attempts.
  - Chat-style session timeline with toggleable filter pills (**Thinking**, **Tools**, **Skills**, **Output**, **Input**, **Steering**), search, collapsible tool/thinking cards, and Markdown assistant rendering.
  - Safe Catppuccin-mapped ANSI terminal viewer (strictly escaped text + allowlisted SGR spans), **Copy plain** / **Copy with ANSI**, auto-tail toggle, and dual-mode **Steer** / **Send raw input** composer.
  - Progressive disclosure on `/runs/{id}`: human-friendly summary & active work first; raw `HarnessEvent` ledger & IDs in an expandable Debug/Technical panel.

### PR 3 — Done-Column Archive & Resubmit (`#28`)
- **Domain, Migration & Store (`crates/factory-domain`, `crates/factory-store/migrations/0014_run_archive_and_lineage.sql`):**
  - `Run.archived_at_ms: Option<i64>` and `Run.parent_run_id: Option<String>` (`ts-rs` bindings).
  - `POST /api/runs/{run_id}/archive` (terminal runs only, plus unarchive) and `StartRequirementRequest.parent_run_id` validation.
- **CLI & Web (`crates/factory-cli`, `web/src/routes/+page.svelte`, `TaskSideDrawer.svelte`, `runs/[id]/+page.svelte`):**
  - `factory run archive <run_id>` and `factory run resubmit <run_id> [--notes ...] [--workflow ...]`.
  - Board `DONE` column & Side Drawer **Archive** / **Resubmit** actions, **"Show archived"** filter toggle, prefilled Resubmit modal, and predecessor/successor lineage pills in Drawer, Run header, and DAG.

---

## 3. Sequence Within the Overall Roadmap

1. **Completed Foundations (Shipped on `main`, through PR #54 `4cc7daf`):**
   - M0 Walking Skeleton → M1a Single-Node Loop → M1b-Pre Workflow v2 / Plans / Changes / PR Sensors / Orthogonal Memory → M1b Full Cockpit & TUI → `v0.2.0` RFC-006 Intake, MCP, Portability, BMAD Concurrency & GitHub/Linear Trackers (`#39`–`#45`) → Interactive Workflow DAG & Work Types (`#46`) → Operator Comments & Durable Lifecycle (`#48`) → Multi-Harness Profiles & Model Picker (`#49`) → Interactive Rex Harness Test Runner (`#50`) → Harness Selection, `HarnessSelection` Gate, `NodeGroup`s, Fallback Rules, Memory-Injected Skills & Project Settings Phases A–D (`#51`–`#54`).
2. **Active Next Track (This Plan — 3 PRs):**
   - **PR 1:** Completed-Stage Rex Cleanup + Actionable Task Side Drawer (`#29`) + Human-First Board Cards.
   - **PR 2:** Full-Screen Chat Session Viewer + Colored ANSI Live Terminal Tail (`fb-5451490a`).
   - **PR 3:** Done-Column Archive & Resubmit with Lineage (`#28`).
3. **Future Roadmap (Queued After Active Track):**
   - **Web Navigation & Fleet Visibility Issues:** `#30` (two-level left sidebar nav), `#31` (agent fleet view), `#32` (PR list view), `#35` (feedback → GitHub issue creation), `#36` (empty default settings), `#37` (requirement dependencies in intake).
   - **M2 Completion (Multi-Node Fleet Execution):** One-way SSH `NodeTransport` (`ControlMaster`, `tar | ssh` bundle sync, `rex -S ssh://HOST`), `HerderAdapter` fallback, and external vendor/org JSON-RPC plugins outside core.
   - **M3 (Multi-Harness Execution, Cost & Observability):** Native workflow execution for non-Pi harnesses (Claude Code / Codex / PTY), Session Insights over SQLite event history, hard cost budgets & alerts, OTel / observability plugins, and optional Conversational Coordinator (`#27`).
