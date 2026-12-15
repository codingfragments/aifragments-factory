# RFC-002: HarnessAdapter & Always-Interactive Pi Extension Bridge

> **Status:** Draft v0.1 (M0 Architecture Contract)  
> **Scope:** `HarnessAdapter` trait, Tier-1 `PiHarnessAdapter` (Always-Interactive Pi inside Rex + bundled `factory-bridge` extension), Persona model failover, and Tier-2 Generic PTY fallback.

---

## 1. Design Decision: Always-Interactive Pi + Extension Bridge

To deliver **both** deterministic structured orchestration **and** zero-friction live human takeover inside Rex:
- **Every `pi.dev` stage runs as a real, live interactive `pi` TUI inside its Rex pane.** Switching a Rex client to that agent immediately exposes the authentic native Pi TUI with full scrollback, tool output, and keyboard control — zero session-handoff delay or mode swapping.
- **Structured control, telemetry, model failover, and interactive gates flow through a bundled Pi Extension (`factory-bridge.ts`)** loaded via `-e` from the stage Execution Bundle, communicating strictly over the per-stage file mailbox defined in [RFC-001](RFC-001-transport-multiplexer-sync.md).

---

## 2. Core Rust Trait (`crates/factory-harness`)

```rust
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct RepoWorktree {
    pub repo_id: String,
    pub slug: String,
    pub path: String,
    pub branch: String,
    pub base_ref: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct RequirementWorkspace {
    pub root: String,                 // <worktrees>/<project>/<req-id>
    pub repos: Vec<RepoWorktree>,     // 1..N isolated repo worktrees
    pub active_cwd: String,           // Direct repo path for 1-repo; `root` for N-repo
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct StageLaunchConfig {
    pub stage_run_id: String,
    pub workspace: RequirementWorkspace,
    pub bundle_dir: String,
    pub stage_dir: String,            // <node-root>/stages/<stage-run-id>
    pub session_id: String,
    pub persona: ResolvedPersona,
    pub initial_prompt: String,
    pub budget_cap_usd: Option<f64>,
    pub trust_project_pi: bool,       // Default false (--no-approve)
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HarnessEvent {
    SessionStarted { harness: String, session_id: String, model: String, ts_ms: i64 },
    AgentStarted { ts_ms: i64 },
    TurnEnded {
        turn_index: u32,
        model: String,
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cost_usd: Option<f64>,
        ts_ms: i64,
    },
    ToolStarted { tool_name: String, call_id: String, summary: String, ts_ms: i64 },
    ToolEnded { tool_name: String, call_id: String, is_error: bool, duration_ms: u64, ts_ms: i64 },
    ModelSwitched { from_model: String, to_model: String, reason: String, ts_ms: i64 },
    HumanPromptOpened { source: String, title: Option<String>, ts_ms: i64 },
    HumanPromptClosed { source: String, ts_ms: i64 },
    HumanTakeoverStarted { trigger: String, ts_ms: i64 },
    HumanTakeoverReleased { note: Option<String>, ts_ms: i64 },
    GateRequested { gate_id: String, gate_type: GateType, ts_ms: i64 },
    GateResolved { gate_id: String, ts_ms: i64 },
    ArtifactEmitted { name: String, rel_path: String, sha256: String, ts_ms: i64 },
    AgentSettled { aborted: bool, ts_ms: i64 },
    StageCompleted { verdict: StageVerdict, summary: String, ts_ms: i64 },
    Error { code: String, message: String, retryable: bool, ts_ms: i64 },
}

#[async_trait]
pub trait HarnessAdapter: Send + Sync {
    fn id(&self) -> &'static str;     // e.g. "pi", "generic-pty"
    fn tier(&self) -> HarnessTier;    // Structured | PtyFallback

    /// Prepare harness-specific isolated config inside `stage_dir` using `bundle_dir`.
    async fn prepare_env(&self, transport: &dyn NodeTransport, cfg: &StageLaunchConfig) -> Result<PreparedLaunch>;

    /// Build the exact `SpawnSpec` to launch inside `MultiplexerAdapter`.
    fn build_spawn_spec(&self, cfg: &StageLaunchConfig, prepared: &PreparedLaunch) -> SpawnSpec;

    /// Send a mid-run steering message, follow-up, model switch, or abort.
    async fn send_command(
        &self,
        transport: &dyn NodeTransport,
        mux: &dyn MultiplexerAdapter,
        handle: &MuxHandle,
        stage_dir: &Utf8Path,
        cmd: HarnessCommand,
    ) -> Result<()>;

    /// Parse newly read event bytes into normalized `HarnessEvent`s.
    fn decode_events(&self, raw_bytes: &[u8]) -> Vec<HarnessEvent>;
}
```

---

## 3. Tier-1 Concrete Spec: `PiHarnessAdapter`

Verified against Pi 1.8.0 CLI (`docs/cli.md`) and Extension API (`docs/extensions.md`).

### 3.1 Exact Invocation, Credential Hygiene & MCP/Trust Isolation
`PiHarnessAdapter::prepare_env` creates `<stage_dir>/pi-agent/` as an isolated `--agent-dir`:
- **Credentials & Model Catalogs:** Symlinks host `<host-pi-agent-dir>/auth.json` and `models.json` (when present) into `<stage_dir>/pi-agent/` so Pi's atomic OAuth token refreshes stay shared across concurrent runs without mutating `~/.pi/agent` settings. Headless/remote nodes without `auth.json` continue using environment API keys normally.
- **Opt-In Layered MCP Resolution (No Personal MCP Leakage):** Personal `~/.pi/agent/mcp.json` is **never** inherited silently. Instead, the Coordinator resolves allowed MCP servers from three explicit layers:
  1. **Global Factory MCP Allowlist** (centralized factory config shared across Personas),
  2. **Project MCP Additions** (project-level config), and
  3. **Persona MCP Additions** (stage-specific tools).
  If the resolved allowlist is empty, Pi runs with `--no-mcp`; otherwise the Coordinator materializes `<stage_dir>/pi-agent/mcp.json` with only the resolved servers.
- **Prompts & Memory:** Writes `stage-prompt.md` (initial task + stage contract) and `persona-memory.md` (`persona.md` + `memory-slice.md`).

`build_spawn_spec` launches interactive `pi` directly inside Rex (`cwd = cfg.workspace.active_cwd`):

```text
pi \
  --agent-dir <stage_dir>/pi-agent \
  --session-dir <stage_dir>/session \
  --session-id <session_id> \
  --model <persona.primary_model> \
  --thinking <persona.thinking_level> \
  --name "<project>/<req-id>/<stage>" \
  --no-extensions \
  -e <bundle_dir>/extensions/factory-bridge.ts \
  [-e <bundle_dir>/extensions/<central-ext> ...] \
  --no-skills \
  [--skill <bundle_dir>/skills/<central-skill> ...] \
  [--no-mcp] \
  --append-system-prompt <stage_dir>/persona-memory.md \
  --no-approve
```

**Why these exact flags:**
- `--no-extensions` + explicit `-e` and `--no-skills` + explicit `--skill` guarantee **100% deterministic, centrally controlled tooling** per Persona.
- **`--no-approve` by default** prevents untrusted third-party repo `.pi/` scripts/extensions from executing automatically while still allowing repo `AGENTS.md` / `CLAUDE.md` coding conventions to load. Projects that explicitly rely on repo-local `.pi/` extensions can opt in via `trust_project_pi: true` (passing `--approve`).
- `--session-dir` + `--session-id` isolates each stage's JSONL session tree cleanly for checkpoint pulling and M3 Session Insights.
- Launching `pi` in interactive mode (no `--mode rpc` / `--print`) keeps the live Pi TUI active inside the Rex block at all times.
- Environment variable `FACTORY_STAGE_DIR=<stage_dir>` (non-secret path) tells `factory-bridge.ts` where its mailbox directory lives.

---

### 3.2 Bundled `factory-bridge.ts` Extension Specification

`factory-bridge.ts` runs inside Pi using verified Pi 1.8.0 Extension APIs:

#### A. Lifecycle & Telemetry Hooks -> `events.jsonl`
| Pi Hook | Emitted `HarnessEvent` | Purpose |
|---|---|---|
| `session_start` | `SessionStarted` | Sets Pi TUI status bar (`ctx.ui.setStatus`) & header widget showing Project/Req/Stage; starts `inbox.jsonl` watcher; dispatches initial prompt from `stage-prompt.md` |
| `agent_start` | `AgentStarted` | Marks stage actively streaming |
| `turn_end` | `TurnEnded` | Extracts `event.message.usage` (tokens + cost if available) and enforces running budget cap |
| `tool_execution_start` / `end` | `ToolStarted` / `ToolEnded` | Powers live activity feed in Browser UI & TUI |
| `model_select` | `ModelSwitched` | Logs manual or automatic failover transitions |
| `ui_prompt_start` / `end` | `HumanPromptOpened` / `Closed` | **Crucial:** Immediately flags the run as `NeedsIntervention` in Kanban/TUI even if an unexpected terminal dialog opens in Rex |
| `input` | `HumanTakeoverStarted` | **Takeover Lease:** Any human-typed TUI input (not originated by `inbox.jsonl`) immediately freezes auto-advance & stage teardown until explicit handback (`/factory-resume` or UI button) |
| `after_provider_response` | Failover trigger | Detects retryable `429`/`5xx`/provider errors and advances Persona fallback chain via `pi.setModel(...)` |
| `agent_settled` | `AgentSettled` | **1-Strike Silent-Settlement Guard:** If settled during automated mode without `factory_complete_stage`, sends 1 structured nudge (*"Emit required artifacts and call `factory_complete_stage`"*); if still silent, escalates to `WaitingForHuman` |
| `session_shutdown` | `SessionEnded` | Flushes remaining events cleanly |

#### A.1 Human Takeover Lease & `/factory-resume`
Because humans and the Coordinator share a live interactive Pi TUI inside Rex:
- `factory-bridge.ts` tracks prompts injected by `inbox.jsonl`. Any other `pi.on("input")` event emits `HumanTakeoverStarted` and transitions the run to `PausedForTakeover` (shown visibly in Pi's TUI status bar, Kanban, and TUI cockpit).
- While in `PausedForTakeover`, the Coordinator never auto-advances, retries, or tears down the Rex pane.
- The user hands control back either by running `/factory-resume [note]` inside Pi (registered via `pi.registerCommand("factory-resume", ...)`) or clicking **"Hand Back to Factory"** in SvelteKit/TUI (which delivers a `resume_takeover` command via `inbox.jsonl`), emitting `HumanTakeoverReleased`.

#### B. Coordinator -> Pi Control via `inbox.jsonl`
`factory-bridge.ts` watches `<stage_dir>/inbox.jsonl` (fs watch + 250ms fallback poll) and processes newline-delimited commands idempotently by `seq`:

```json
{"seq":1,"cmd_id":"u1","type":"steer","message":"Use SQLite FTS5 instead of external search."}
{"seq":2,"cmd_id":"u2","type":"follow_up","message":"Also update docs/architecture.md."}
{"seq":3,"cmd_id":"u3","type":"set_model","provider":"openai","model_id":"gpt-5","reason":"manual_override"}
{"seq":4,"cmd_id":"u4","type":"abort","reason":"user_paused"}
{"seq":5,"cmd_id":"u5","type":"shutdown"}
```

Execution inside Pi:
- `steer` -> `pi.sendUserMessage(cmd.message, { deliverAs: "steer" })` (or immediate send if `ctx.isIdle()`).
- `follow_up` -> `pi.sendUserMessage(cmd.message, { deliverAs: "followUp" })`.
- `set_model` -> resolves model via `ctx.modelRegistry` and calls `await pi.setModel(model)`.
- `abort` -> `ctx.abort()`.
- `shutdown` -> `ctx.shutdown()`.

#### C. Factory-Native LLM Tools Registered by `factory-bridge.ts`
Registered via `pi.registerTool(...)`:
1. **`factory_ask`** — Submit 1–4 structured questions (2–4 options each, recommended first) to the Browser UI / TUI. Writes `gates/<gate-id>.req.json`, displays a live Pi TUI status widget (*"Waiting for human answer in Factory UI — Gate #..."*), and awaits `gates/<gate-id>.res.json` (respecting `ctx.signal` on abort).
2. **`factory_brief`** — Submit a multi-chunk paced briefing (Markdown, GFM tables, Mermaid diagrams, per-chunk questions) to the embedded web Briefing viewer; blocks until user submits notes/comments/answers via `gates/<gate-id>.res.json`.
3. **`factory_grill`** — Conduct structured adversarial stress-testing rounds during Discovery/Planning (uses the same blocking gate mechanism with `mode: "grill"`).
4. **`factory_emit_artifact`** — Validate and register a structured stage artifact under `<stage_dir>/artifacts/` (e.g., `discovery.md`, `plan.md`, `arch-check.json`, `docs-diff.md`, `memory-proposals.json`), emitting `ArtifactEmitted`.
5. **`factory_complete_stage`** — Explicitly terminate the stage with a typed `StageVerdict` (`Pass`, `BacktrackImplement`, `BacktrackPlan`, `NeedsHuman`) and short summary, emitting `StageCompleted` and cleanly ending the stage loop.

---

### 3.3 Persona Model Failover & Budget Cap Enforcement

`stage.env.json` supplies the Persona's ordered model list:
```json
{
  "models": [
    { "provider": "anthropic", "id": "claude-opus-4-6", "thinking": "high" },
    { "provider": "openai", "id": "gpt-5.2", "thinking": "high" },
    { "provider": "google", "id": "gemini-2.5-pro", "thinking": "medium" }
  ],
  "max_transient_errors_before_failover": 2,
  "stage_budget_cap_usd": 3.50
}
```

- **Failover Rule:** On transient provider failures (`429`, `5xx`, network timeout) exceeding `max_transient_errors_before_failover`, `factory-bridge.ts` calls `pi.setModel(next_model)` + `pi.setThinkingLevel(...)`, logs `ModelSwitched` to `events.jsonl` (surfaced as a visible badge on the Task-History Graph), and continues without losing session context.
- **Exhausted Chain:** If all fallback models fail, emits `Error { retryable: false }` and transitions the run to `NeedsIntervention`.
- **Budget Cap Rule:** After every `turn_end`, `factory-bridge.ts` updates cumulative stage spend (using reported provider usage or configured fallback rate table). Reaching `stage_budget_cap_usd` aborts further turns cleanly (`ctx.abort()`) and pauses the run at `NeedsIntervention(BudgetCapReached)` so the user can approve an extension or switch to a cheaper model.

---

## 4. Tier-2 Fallback: `GenericPtyHarnessAdapter` (Multi-Harness Compatibility)

For future harnesses without a structured extension or RPC protocol:
- Launches the CLI inside Rex via `MultiplexerAdapter::spawn_block`.
- Drives prompts via `mux.send_input(handle, prompt, true)`.
- Polls `mux.capture(handle, CaptureFormat::Text, true)` and detects stage completion via configurable prompt/sentinel markers or process exit.
- Steering sends text via `mux.send_input`; abort sends `Ctrl-C` via `mux.send_key`.
- Emits coarse-grained `HarnessEvent`s (`SessionStarted`, `StageCompleted`, `Error`) so the Kanban, Task-History Graph, and TUI continue to work uniformly across every harness.
