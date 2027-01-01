# Quickstart Guide (Fast CLI Cheat Sheet)

> Prefer a guided step-by-step walkthrough? Read the **[Hands-On Tutorial](tutorial.md)**.  
> Need every UI control, setting, and option explained? See the **[Complete User Manual](manual.md)**.

All shell examples use **fish** syntax.

---

## 1. Install `factory`

The release binary is a **single self-contained executable** containing the `factory` CLI, Coordinator Daemon, embedded SvelteKit Web UI, Native Ratatui TUI Cockpit, and embedded `factory-bridge.ts` (zero Node/`pnpm` required for the UI).

### Homebrew (Recommended)
```fish
brew tap codingfragments/tap git@github.com:codingfragments/homebrew-tap.git
brew install codingfragments/tap/aifragments-factory
```
*(Installs `factory`, Fish/Zsh/Bash completions, `brew services` support, and helper assets under `(brew --prefix)/share/aifragments-factory/`.)*

### Alternative: `mise` (`github:` Backend)
```fish
mise use -g github:codingfragments/aifragments-factory
mkdir -p ~/.config/fish/completions
factory completions fish > ~/.config/fish/completions/factory.fish
```

### Live-Mode Prerequisites
Demo mode needs nothing extra. Live single-node runs require on your `PATH`:
- `git`
- `rex` *(enable **Remote Control** in Rex.app for automatic pane focus switching)*
- `pi` 1.8+
- Optional: authenticated `gh` CLI (`gh auth status`) + Node 22+ if enabling the external GitHub PR sensor plugin (`factory-plugin-github.mjs`).

Check everything in one command:
```fish
factory doctor
```

---

## 2. Five-Minute Command Flow

```fish
# 1. Try the full UI immediately in isolated --demo mode (zero live agents, zero tokens)
factory up --demo          # starts demo daemon + opens http://127.0.0.1:4170
factory up --demo --tui    # or open the native Ratatui terminal cockpit
factory daemon stop

# 2. Start the persistent live daemon (SQLite WAL+FTS5 at ~/.aifragments-factory/state.db)
factory daemon start       # or: brew services start aifragments-factory
factory daemon status

# 3. Onboard your local Git repository (auto-detects default branch & AGENTS.md)
factory project add /path/to/my-repo --name "My App"

# 4. Launch a Workflow v2 pipeline run
factory run start \
  --project my-app \
  --title "Add request rate limiting" \
  --workflow feature-sdlc-v2

# 5. Inspect runs, ASCII DAG, gates, and jump straight into Rex
#    (copy the run/gate ID printed by `run start` / `gate list` into variables)
factory run list --attention
set run_id "run-example-id"
factory run dag $run_id
factory gate list --run $run_id
set gate_id "gate-example-id"
factory gate resolve $gate_id --transition start
factory run rex $run_id
```

---

## 3. Essential `factory` CLI Reference

Every subcommand accepts global flags:
- `--url <URL>` *(env `FACTORY_URL`, default `http://127.0.0.1:4170`)* — target coordinator daemon
- `--config-dir <dir>` *(env `FACTORY_CONFIG_DIR`, default `~/.aifragments-factory`)* — local config/data directory (`config.yaml`, `workflows/`, `personas/`, `state.db`)
- `--json` — machine-readable JSON output for scripts and `jq`
- `--no-color` — disable ANSI colors (also honors `NO_COLOR`)

| Category | Command | Purpose |
|---|---|---|
| **Quick Launch** | `factory up [--demo] [--tui \| --web \| --no-open] [--bind <addr>] [--web-dir <dir>]` | Reuse or start loopback daemon + open Web UI or TUI |
| | `factory doctor [-v]` | Probe `git`, `rex`, `pi`, `gh`, config dir, and daemon health |
| **Config** | `factory config init [path] [--empty]` *(alias: `init-cfg`)* | Initialize a new local config directory (refuses if non-empty) |
| | `factory config update [path] [--workflows] [--personas] [--migrate] [--only <id>] [--force] [--dry-run]` *(alias: `update-cfg`)* | Apply newly added factory defaults & pending SQLite migrations (preserving local edits) |
| | `factory config status [path]` | Inspect active config dir, DB schema version, and modified/missing defaults |
| **Daemon** | `factory daemon run \| start [--config-dir] [--bind] [--db] [--work-root] [--web-dir] [--pr-plugin] [--pr-plugin-arg] [--pr-plugin-id] [--demo] [--pid-file] [--log-file]` | Foreground or detached background daemon |
| | `factory daemon stop \| status [--config-dir] [--pid-file]` / `logs [-f] [-n 100] [--config-dir] [--log-file]` | Stop, inspect health/PID, or tail daemon logs |
| **Clients** | `factory tui [--demo] [--theme macchiato\|latte] [--poll-ms 5000]` | Launch native Ratatui cockpit (`>= 60×16`) |
| | `factory web [--demo] [--no-open]` | Print and open Mission Control Web UI URL |
| **Projects** | `factory project list \| show <slug\|id>` | Inspect registered projects and repos |
| | `factory project add <path>... [--name] [--slug] [--memory-root] [--default-branch] [--in-repo-memory] [--arch-role] [--trust-pi] [--strict-arch]` | Register a 1..N-repo Git project |
| **Intake Backlog** | `factory req add --project <p> --title <t> [--desc \| --desc-file] [--repo <r>]... [--priority] [--label] [--workflow] [--external-id]` | Enqueue or idempotently upsert a `Queued` Requirement (0 worktrees, 0 tokens) |
| | `factory req list [--project] [--status] [--label] [--source]` / `import <file.json\|->` / `start <req-id> [--repo] [--workflow] [--skip-enqueue]` | List, batch-import, or start `Queued` Requirements into live Runs |
| | `factory mcp --read-only` | [Coordinator Admin MCP](mcp.md) over stdio: inspect Runs and artifacts. Use `factory --token-file <path> mcp` for operator actions. |
| **Runs** | `factory run start --project <p> --title <t> [--desc \| --desc-file] [--repo <r>]... [--workflow <id\|file.yaml>]` | Start a new Requirement pipeline |
| | `factory run list [--project <p>] [--attention] [--column <col>]` | List runs (`intake\|discover\|plan\|implement\|verify\|pr_and_merge\|done`) |
| | `factory run show <run-id>` / `factory run dag <run-id> [--all-plans]` | Inspect run details or print ASCII branching DAG |
| | `factory run steer <attempt-id> <msg> [--follow-up]` / `abort <attempt-id>` / `handback <attempt-id> [--note <msg>]` / `rex <target> [--client <id>]` | Steer, abort, hand back from takeover, or focus Rex pane |
| **Gates** | `factory gate list [--all] [--run <id>]` | List pending (or all) interactive gates |
| | `factory gate resolve <gate-id> [--transition <k> \| --approve \| --revise \| --response-json <file>] [--note] [--plan-yaml <file>]` | Resolve any of the 5 gate types |
| **Hub** | `factory persona list \| show <id> \| apply <file.yaml\|json> \| delete <id>` | Full Persona CRUD |
| | `factory workflow list \| show <id> \| validate <file.yaml>` | Inspect built-in playbooks or validate custom YAML offline |
| | `factory memory search <q> \| proposals [--pending] \| promote <id> [--reject]` | FTS5 search & Tier-2 promotion proposals |
| | `factory memory awareness [--unacked] \| ack <id> \| revert <id>` | Tier-3 Awareness Feed management |
| | `factory node list` / `factory plugin list` | Inspect compute node probes & plugins |
| **Feedback** | `factory feedback add <title> [--kind idea\|bug\|feature\|polish] [--notes]` / `list` / `promote <id> [--project <p>]` / `export [-o file.md]` | Global local SQLite feedback backlog + promotion to `Queued` Requirements |
| **Auth Tokens** | `factory token create --scope operator --label on-call` / `list` / `revoke <id>` | [Scopes, credential handling and audit](auth-and-audit.md) |
| **Recovery** | `factory --token-file <path> run diagnose <run_id>` / `run unblock <run_id> retry-stage --reason <text>` | Read diagnostics or request operator recovery |
| **Portability** | `factory export --format sqlite\|bundle [-o file] [--project <p>] [--entities <csv>] [--include-runs] [--redact-paths]` | Online SQLite backup or sanitized secret-free config/history bundle |
| | `factory import <file\|-> [--dry-run] [--mode merge\|skip-existing\|replace-project] [--remap-node old=new]` | Preview or import a portable bundle (imported Runs stay inert) |
| **Utilities** | `factory completions <fish\|zsh\|bash>` / `factory version` | Generate shell completions or check CLI & daemon versions |

### Enabling the External GitHub PR Sensor Plugin (Optional)
With `gh auth status` authenticated, pass `--pr-plugin` to `factory daemon start` (or `run`) pointing at the installed plugin script:

```fish
set plugin_script (brew --prefix)/share/aifragments-factory/plugins/factory-plugin-github/factory-plugin-github.mjs
factory daemon stop
factory daemon start --pr-plugin node --pr-plugin-arg $plugin_script
```
*(Or set `FACTORY_PR_PLUGIN_CMD=node` and `FACTORY_PR_PLUGIN_ARGS=$plugin_script` before starting the daemon. Without a PR plugin, external `wait` stages are not polled.)*

---

## 4. Daemon HTTP/SSE API Summary

Both the embedded Web UI and `factory` CLI talk strictly to the loopback HTTP + SSE API (`http://127.0.0.1:4170`):

| Method & Path | Purpose |
|---|---|
| `GET /api/health`, `GET /api/state`, `GET /api/events` | Health probes, single-revision `FactorySnapshot`, and live SSE stream |
| `GET /api/workflows` | Built-in Workflow v2 playbook catalog |
| `POST /api/personas`, `PUT/DELETE /api/personas/{id}` | Persona CRUD with target harness binding, validation & built-in/reference `409` protection |
| `GET /api/harness-types`, `PUT /api/harness-types/{kind}` | Shared per-Harness-Type default skills, extensions & MCP servers (`<config_dir>/harness-types/*.yaml`) |
| `GET/POST /api/harnesses`, `PUT/DELETE /api/harnesses/{id}`, `/import`, `/export.yaml` | Vendor-neutral Harness Profile CRUD (with `persona_models`, `default_models`, capability declines) & portable YAML import/export |
| `GET /api/harnesses/{id}/models`, `POST /refresh-catalog`, `/copy-host-catalog` | Live model catalog discovery, dry-run/apply refresh & host `models.json` copy (never `auth.json`) |
| `PUT /api/nodes/{id}/harnesses`, `PUT /api/projects/{id}/harness` | Configure which Harness Profiles a compute Node advertises and optional Project default harness |
| `POST /api/projects`, `POST /api/requirements/start` | Project/repo onboarding & Requirement pipeline launch |
| `GET /api/runs/{run_id}/diagnostics`, `POST /api/runs/{run_id}/unblock` | [Inspect and safely recover a Run](diagnostics-and-unblocking.md) (409 during Human Takeover) |
| `GET /api/external-waits`, `GET /api/external-events`, `GET /api/gates`, `GET /api/gates/{gate_id}`, `GET /api/nodes/health` | Waits, PR ledger, gate payloads and stored node health |
| `GET /api/stages/{attempt_id}/artifacts`, `GET /api/stages/{attempt_id}/artifacts/{name}/content` | Stage metadata and verified content (256 KiB maximum) |
| `GET /api/runs/{run_id}/events`, `GET /api/artifacts/{id}/content` | Persisted `HarnessEvent[]` history & bounded artifact viewer |
| `POST /api/stages/launch` | Quick single-stage interactive `pi` launch inside Rex |
| `POST /api/stages/{attempt_id}/steer`, `/handback`, `/focus-rex` | Stage steering/abort, takeover handback & Rex client focus (`abort` on a human step closes the Run) |
| `GET/POST /api/runs/{run_id}/comments` | Operator comments, injected into every later stage prompt |
| `POST /api/runs/{run_id}/abort`, `POST /api/requirements/{id}/archive` | Abort a Run from any step (incl. human gates) & archive a task on any human step or final |
| `POST /api/gates/{gate_id}/resolve` | Replay-safe gate resolution for all 5 gate types |
| `GET /api/memory/search?q=...` | Durable 5-dimension + in-repo FTS5 search |
| `POST /api/memory/proposals/{id}/accept\|reject`, `POST /api/memory/awareness/{id}/acknowledge\|revert` | Tier-2 promotion decisions & Tier-3 Awareness Feed actions |
| `GET/POST /api/feedback`, `PATCH /api/feedback/{id}`, `GET /api/feedback/export.md` | Local feedback capture, listing, status triage & Markdown export |

---

## Appendix — Developing & Building From Source (Contributors)

If you are contributing to `aifragments-factory` from a git checkout (Rust edition 2024, Node 22+, `pnpm`, `bun`, `mise`):
```fish
mise run web-install
mise run check                     # fmt, clippy -D warnings, cargo test, bun test, web check/test/build
mise run build-release-embedded    # builds target/release/factory with embedded web/build
```
See [Installing & Releasing](releasing.md) for release tagging and Homebrew tap automation.
