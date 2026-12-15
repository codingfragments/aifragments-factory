# RFC-001: NodeTransport, MultiplexerAdapter (Rex / Herder) & One-Way SSH Sync

> **Status:** Draft v0.1 (M0 Architecture Contract)  
> **Scope:** Coordinator -> Worker transport, multiplexer lifecycle, live Rex client focus switching, and stateless bundle/artifact synchronization.

---

## 1. Problem & Hard Invariants

`aifragments-factory` starts on a single local node (M1) and scales to remote devboxes, laptops, and firewalled VPC VMs (M2+) without rewriting the orchestrator.

### Non-Negotiable Invariants
1. **Zero Inbound Connections to Coordinator:** Worker nodes never connect back to the coordinator over TCP, HTTP, WebSocket, or reverse webhooks. Every action — command execution, file sync, log tailing, steering, and artifact collection — is initiated outbound from the Coordinator.
2. **Identical Trait Surface Across M1 and M2:** The DAG orchestrator talks only to `NodeTransport` and `MultiplexerAdapter`. `LocalTransport` (M1) and `SshTransport` (M2) implement the exact same Rust traits.
3. **Resilience to Transient Disconnects:** A dropped SSH session or coordinator restart must **not** kill running agents on a worker node. Sessions live inside the multiplexer, and the file-based mailbox/log stream resumes cleanly from the last acknowledged byte offset.
4. **Instant Human Takeover:** Every active stage tracks exact multiplexer coordinates so both the SvelteKit UI and Ratatui TUI can switch the user's Rex app directly to the running agent's pane.

---

## 2. Core Rust Trait Contracts (`crates/factory-transport`)

### 2.1 `NodeTransport`

```rust
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct NodeId(pub String);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[async_trait]
pub trait NodeTransport: Send + Sync {
    fn node_id(&self) -> &NodeId;
    fn kind(&self) -> TransportKind; // Local | Ssh

    /// Verify reachability and basic toolchain (git, multiplexer, harness).
    async fn health_check(&self) -> Result<NodeHealth>;

    /// Execute a bounded command on the node.
    async fn exec(&self, cmd: &[String], cwd: Option<&Utf8Path>, timeout: Duration) -> Result<ExecOutput>;

    /// Push a local file or directory atomically to the node.
    async fn push_path(&self, local: &Utf8Path, remote: &Utf8Path) -> Result<()>;

    /// Pull a remote file or directory to a local destination.
    async fn pull_path(&self, remote: &Utf8Path, local: &Utf8Path) -> Result<()>;

    /// Write bytes atomically on the node (write temp file + rename).
    async fn write_file_atomic(&self, remote: &Utf8Path, bytes: &[u8]) -> Result<()>;

    /// Append a single JSONL line safely to a remote append-only file (e.g. inbox.jsonl).
    async fn append_line(&self, remote: &Utf8Path, line: &str) -> Result<()>;

    /// Read bytes from `remote` starting at `offset`, returning `(new_offset, bytes)`.
    /// Callers MUST commit `last_event_offset` only up to the last complete `\n` (0x0A) byte.
    async fn read_from_offset(&self, remote: &Utf8Path, offset: u64) -> Result<(u64, Vec<u8>)>;

    /// List files matching a directory prefix (used to discover pending gate requests).
    async fn list_dir(&self, remote: &Utf8Path) -> Result<Vec<String>>;

    /// Open a single multiplexed per-node event/gate watcher stream for all active stages on this node.
    /// - `LocalTransport`: native `notify` (FSEvents/inotify) watcher + 2s reconciliation sweep.
    /// - `SshTransport`: single long-lived outbound SSH watcher multiplexing all active stages (avoids OpenSSH MaxSessions saturation).
    async fn watch_stages(&self, stages_root: &Utf8Path) -> Result<StageWatchStream>;
}
```

#### Implementations
- **`LocalTransport` (M1):** Uses `tokio::process::Command` and `tokio::fs` directly (atomic rename via temp file in same directory).
- **`SshTransport` (M2):** Uses the system OpenSSH client (`ssh` / `scp` / `tar` over `ssh`) with persistent **`ControlMaster=auto`**, **`ControlPersist=10m`**, and a per-node Unix control socket under `~/.aifragments-factory/ssh-ctl/`.
  - **Why system `ssh` over an embedded SSH crate:** Automatically honors `~/.ssh/config`, `ProxyJump`, bastion hosts, FIDO2/hardware keys, and enterprise SSO/certificate helpers with zero custom auth plumbing.
  - When `RexAdapter` is active on an SSH node, `rex -S ssh://HOST` and `rex cp` are also available natively over SSH.

---

### 2.2 `MultiplexerAdapter`

```rust
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct MuxHandle {
    pub node_id: NodeId,
    pub mux_kind: MuxKind,          // Rex | Herder | Tmux
    pub session_id: String,
    pub window_id: String,
    pub block_id: String,
    pub session_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct SpawnSpec {
    pub session_label: String,      // e.g. "proj-req-42"
    pub window_label: String,       // e.g. "02-plan"
    pub block_label: String,        // e.g. "pi-architect"
    pub cwd: String,
    pub command: Vec<String>,       // argv executed directly (no fragile shell quoting)
    pub env: BTreeMap<String, String>,
    pub keep_open: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub enum CaptureFormat { Text, Vt, Html }

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct MuxClientInfo {
    pub id: String,
    pub label: Option<String>,
    pub platform: Option<String>,
}

#[async_trait]
pub trait MultiplexerAdapter: Send + Sync {
    fn kind(&self) -> MuxKind;

    /// Ensure the multiplexer server is reachable on the target node.
    async fn check_available(&self) -> Result<MuxHealth>;

    /// Ensure a session for a Requirement exists, returning its session_id.
    async fn ensure_session(&self, label: &str, cwd: &str) -> Result<String>;

    /// Launch a command in a new named window/pane inside an existing session.
    async fn spawn_block(&self, session_id: &str, spec: SpawnSpec) -> Result<MuxHandle>;

    /// Inspect whether a block is still running or has exited.
    async fn block_status(&self, handle: &MuxHandle) -> Result<BlockStatus>;

    /// Capture terminal scrollback/screen (used for diagnostics & Tier-2 PTY fallback).
    async fn capture(&self, handle: &MuxHandle, format: CaptureFormat, trim: bool) -> Result<String>;

    /// Send raw input or submit a prompt line into a pane (Tier-2 PTY fallback / emergency interrupt).
    async fn send_input(&self, handle: &MuxHandle, text: &str, submit: bool) -> Result<()>;

    /// Send a named key (e.g. "Ctrl-C", "Escape") to a pane.
    async fn send_key(&self, handle: &MuxHandle, key: &str) -> Result<()>;

    /// Terminate a block or entire requirement session cleanly.
    async fn kill_block(&self, handle: &MuxHandle) -> Result<()>;
    async fn kill_session(&self, session_id: &str) -> Result<()>;

    /// Optional: list attached GUI/terminal clients & switch user focus directly to `handle`.
    async fn list_clients(&self) -> Result<Vec<MuxClientInfo>> { Ok(vec![]) }
    async fn focus_client(&self, client_id: Option<&str>, handle: &MuxHandle) -> Result<FocusOutcome>;
}
```

---

## 3. Concrete Spec: `RexAdapter` (Primary Multiplexer)

Verified directly against the installed `rex` CLI:

### Server Targeting
- **Local node (M1):** omit `-S` (connects to local Rex server with `--autostart`).
- **Remote SSH node (M2):** pass `-S ssh://<host>` (or registered host label via `rex hosts`).
- Every command passes `--json` where supported and an explicit `--timeout 10s` guard.

### Operation Mapping

| Trait Method | Exact `rex` Invocation | Notes |
|---|---|---|
| `check_available` | `rex whoami --json` / `rex ls --json` | Confirms local or `ssh://HOST` Rex server connectivity |
| `ensure_session` | `rex ls --json` -> if absent: `rex new <label> -c <cwd> --json` | Persists returned full `.session_id` (never relies on labels alone) |
| `spawn_block` | `rex window new <win> -s <sid> -c <cwd> --focus=false --keep-open --json [--env K=V ...] -- <argv...>` | Uses `--focus=false` so background factory launches never steal the user's active pane; saves full `.window_id` and `.block_ids[0]`; never passes secret values via `--env` (Rex persists `--env` metadata — see Section 5) |
| `block_status` | `rex block inspect -b <bid> --json` | Inspects live vs exited status |
| `capture` | `rex capture -b <bid> --format=<text\|vt\|html> [--trim]` | Up to ~64 MiB scrollback |
| `send_input` | `rex send -b <bid> [--submit]` (text piped on stdin) | `--submit` pastes + presses Enter atomically |
| `send_key` | `rex send-key -b <bid> <key>` | Used for `Ctrl-C` / interrupt fallback |
| `kill_block` / `kill_session` | `rex block kill -b <bid>` / `rex kill <sid>` | Cleanup after stage/requirement archival |
| Event stream | `rex events -s <sid> --json` | Optional supplemental stream for instant block-exit detection |

### Live Rex Client Focus Switching ("Switch Rex to This Agent")
When the operator clicks **"Open in Rex"** in SvelteKit or presses the jump key in the Ratatui TUI:
1. Coordinator calls `rex client ls --json` to find connected Rex apps (respecting configured preferred client label or auto-selecting when 1 client is attached).
2. Coordinator checks `rex -C <client> actions --json` (cached briefly) to verify `session.select` is available.
3. Coordinator runs:
   - `rex -C <client> do session.select session_id=<session_id> window_id=<window_id>`
   - `rex focus -b <block_id>`
4. **Graceful Degradation:** Rex client actions require Remote Control enabled in Rex.app. If a client refuses (Remote Control off or no open window), `focus_client` returns `FocusOutcome::ManualHint { cli_command }` so the UI/TUI displays a clear one-line explanation + copyable command instead of failing silently.

---

## 4. Fallback Capability Contract: `HerderAdapter` (and `TmuxAdapter` Reference)

When a worker node cannot run `rex server` (e.g., locked-down Linux container, restricted workspace, or user preference), the coordinator selects a fallback `MultiplexerAdapter` per node configuration without touching orchestrator or harness logic.

### Minimal Required Capabilities for `HerderAdapter`
To qualify as a drop-in fallback behind `MultiplexerAdapter`, `HerderAdapter` must map only **7 primitives** over `NodeTransport::exec`:
1. **Liveness probe** (`check_available`) -> verify `herder` binary & daemon/socket reachable.
2. **Session create/lookup** (`ensure_session`) -> idempotently create/find a named group for a Requirement.
3. **Detached PTY spawn** (`spawn_block`) -> start `<argv...>` in `<cwd>` with a stable handle ID, preserving exit status and scrollback.
4. **Status inspect** (`block_status`) -> detect running vs. exited + exit code.
5. **Output capture** (`capture`) -> return recent plain/VT scrollback text.
6. **Input injection** (`send_input` / `send_key`) -> write text/keys to the PTY (required only for Tier-2 PTY harnesses and emergency interrupts).
7. **Cleanup** (`kill_block` / `kill_session`) -> send `SIGTERM` -> grace period -> `SIGKILL`.

> **`focus_client` on fallback multiplexers:** Returns `FocusOutcome::AttachCommand { cmd }` (for example, `ssh -t <host> herder attach <id>` or `ssh -t <host> tmux attach -t <id>`), which the TUI can exec directly and the Browser UI surfaces as a one-click copy/open action.
>
> Once `herder`'s exact CLI flags are inspected in M2, mapping those 7 methods into `crates/factory-mux-herder` requires ~150–250 LOC. `TmuxAdapter` can serve as a standard POSIX reference fallback using the identical 7-method contract.

---

## 5. Content-Addressed Bundle Push & Artifact Pull Protocol

### Remote / Local Worker Directory Layout
Every node uses a predictable root (`~/.aifragments-factory/work/` by default, configurable per node):

```text
<node-root>/
├── bundles/
│   └── <sha256-prefix>/              # Immutable content-addressed Execution Bundle
│       ├── manifest.json             # Bundle metadata + hashes
│       ├── persona.md                # Resolved Persona system instructions
│       ├── memory-slice.md           # Compiled Layers 0-2 memory relevant to this project/repo
│       ├── skills/                   # Synced central skills
│       ├── extensions/               # Synced central extensions + factory-bridge.ts
│       └── prompts/                  # Stage prompt templates
├── worktrees/
│   └── <project>/<req-id>/           # RequirementWorkspace root
│       ├── .factory-workspace.json   # Repo map, base refs, optional PR merge order
│       └── repos/
│           └── <repo-slug>/          # Isolated git worktree per affected repo
└── stages/
    └── <stage-run-id>/               # Per-stage mailbox & outputs
        ├── stage.env.json            # Non-secret stage config (IDs, model policy, artifact paths)
        ├── events.jsonl              # Append-only structured events written by harness bridge
        ├── inbox.jsonl               # Append-only commands written by coordinator (steer/abort/model)
        ├── gates/
        │   ├── <gate-id>.req.json    # Interactive ask/brief/grill request from agent
        │   └── <gate-id>.res.json    # Atomic human response written by coordinator
        ├── artifacts/                # Structured outputs (discovery.md, plan.md, arch-check.json, ...)
        └── session/                  # Harness session storage (e.g. Pi --session-dir)
```

### Security & Secret Handling
- **Never pass API keys via `rex --env`:** Rex persists `--env` metadata with terminal state.
- Provider credentials stay on the worker node via existing environment/login shell or Pi's own `auth.json` (symlinked or inherited into the isolated `--agent-dir` cleanly), or via an optional `SecretProvider` plugin in M2+.
- Bundles contain **zero secrets** — only Persona prompts, Skills, Extensions, and Git-backed Memory slices.

### Sync Lifecycle per Stage Execution
1. **Bundle Build & Deduplicated Push:** Coordinator computes `sha256` over the bundle directory. If `<node-root>/bundles/<hash>/manifest.json` already exists on the node, push is skipped (O(1) cache hit). Otherwise push atomically using standard `tar -czf - | ssh <host> ...` to `.tmp` + `mv` (keeping `Rex` and `Herder`/fallback nodes 100% consistent, with optional `rex cp` fast-path).
2. **Requirement Workspace Preparation:** Ensure `<worktrees>/<project>/<req-id>/repos/<repo>/` worktrees exist on branch `factory/<req-slug>` off each repo's base ref, and write `.factory-workspace.json`. Single-repo requirements launch with direct repo `cwd`; multi-repo requirements launch at the parent workspace root.
3. **Launch:** Spawn harness via `MultiplexerAdapter::spawn_block` pointing at `<stages>/<stage-run-id>/`.
4. **Live Multiplexed Watching (Outbound Stream):** Coordinator subscribes to the node's single `watch_stages()` stream (`notify` locally in M1; one long-lived multiplexed outbound SSH watcher per host in M2) plus a 2s reconciliation sweep. Every `events.jsonl` read buffers incomplete trailing bytes and advances `last_event_offset` strictly to the last complete `\n` (`0x0A`) boundary so torn writes never corrupt or drop events.
5. **Steering & Gate Responses (Outbound Push):** Coordinator appends steering/abort commands to `inbox.jsonl` via `append_line` and writes `gates/<gate-id>.res.json` via `write_file_atomic`.
6. **Checkpoint Artifact Pull:** On `stage_completed` / `stage_failed` / `aborted`, Coordinator pulls `artifacts/`, per-repo git diff summaries, and `session/` transcript into the Coordinator's local artifact store and indexes metadata into SQLite.

---

## 6. Failure Modes & Recovery

| Failure Mode | Behavior |
|---|---|
| **SSH drop mid-stage** | Agent continues running inside Rex/Herder on the worker. Coordinator marks node `Reconnecting`, retries `SshTransport` with exponential backoff, then resumes `read_from_offset` on `events.jsonl` with zero lost events. |
| **Coordinator daemon restart** | On startup, Coordinator loads all `Running` / `WaitingForHuman` stage runs from SQLite, verifies `block_status` via `MultiplexerAdapter`, and resumes tailing from stored `last_event_offset`. |
| **Orphaned / crashed agent process** | `block_status` reports `Exited(code)` without a terminal `stage_completed` event -> Coordinator captures final scrollback via `capture()`, pulls partial artifacts, and marks stage `Failed(ProcessCrashed)` eligible for retry or human intervention. |
| **Duplicate command delivery** | Every `inbox.jsonl` line carries a monotonically increasing `seq` and UUID `cmd_id`; the harness bridge tracks `last_processed_seq` so retries are idempotent. |
