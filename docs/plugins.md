# Plugin Architecture & Configuration Guide

**aifragments-factory** keeps its core **100% vendor-neutral**. Organization-specific infrastructure, GitHub/GitLab PR operations, issue trackers (GitHub Issues, Linear, future Jira), cloud workspaces, and observability platforms attach strictly through out-of-process **JSON-RPC 2.0 over stdio** plugins hosted by `crates/factory-plugins`.

---

## 1. Mental Model: Factory Plugins vs. Harness Skills, Extensions & MCP Tools

Factory runs two strictly separated planes — the **Coordinator** (`factoryd`) and the **Worker Coding Agent** (`pi.dev`, Claude Code, Codex, etc. inside a Rex pane):

| Dimension | **Factory Plugins** (`~/.aifragments-factory/plugins/*.yaml`) | **Harness Skills** (`SKILL.md`) | **Harness Extensions** (`factory-bridge.ts`) | **Harness MCP Tools** (3-layer allowlist) |
|---|---|---|---|---|
| **Where it runs** | **Coordinator** (`factoryd`), out-of-process stdio child | **Worker** (injected into agent prompt/context) | **Worker** (inside coding agent runtime) | **Worker** (inside coding agent session) |
| **Who invokes it** | Coordinator engine, background watcher, HTTP API, CLI | LLM coding persona follows instructions | LLM calls lifecycle/context tools (`factory_ask`, `factory_emit_artifact`, `factory_get_run_context`) | LLM calls interactive domain tools |
| **Handles secrets?** | **Yes** — `!command` & `env:VAR` injected strictly into child process env; scrubbed at RPC boundary | **No** — plain Markdown instructions | **No** — zero-inbound read-only bundle files | Explicit 3-layer opt-in allowlist (Global → Project → Persona; `--no-mcp` by default) |
| **Purpose** | Connect the **orchestrator** to external platforms (PR sensors, merges, issue trackers, telemetry) | Teach an **AI persona** engineering playbooks (`living-docs`, `architecture-check`) | Wire the **AI agent** to Factory gates, artifacts, takeover lease & run context | Give the **AI agent** live interactive tools while coding |

### Plugin Binary vs. Configured Profile (Instance)
- A **plugin binary/script** (for example `plugins/factory-plugin-github/factory-plugin-github.mjs` or `plugins/factory-plugin-linear/factory-plugin-linear.mjs`) is the reusable executable code.
- A **plugin profile** (`~/.aifragments-factory/plugins/<id>.yaml`) is a **named configured instance** of that binary with its own `id`, `kind`, `env` secret resolvers, and routing rules (`match_repos`, `default`).
- One binary can back **as many profiles as you need simultaneously** — e.g. `github-personal`, `github-work`, and `github-client-acme`, or `linear-personal` and `linear-work` — on a single Coordinator without `gh auth switch` or daemon flag restarts.

---

## 2. Shipped Plugins & Extension Points

| Kind (`kind:`) | Trait / Role | JSON-RPC 2.0 Methods | Shipped Reference Plugins | Planned / Custom Examples |
|---|---|---|---|---|
| **`pr_sensor`** | **Delivery & PR loop** (`PrSensorPlugin`): watch open PRs, trigger review-fix cycles, retarget stacked PR bases, run head-SHA-pinned Active Merge, post bot replies, and optionally autocomplete remote repositories (`pr.list_repos`) | `pr.poll`, `pr.retarget_base`, `pr.merge`, `pr.comment`, `pr.list_repos` *(optional)*, `plugin.health` | **`plugins/factory-plugin-github/factory-plugin-github.mjs`** | GitLab, Bitbucket, Gitea |
| **`tracker`** | **Intake & issue sync** (`TrackerPlugin`): pull external issues into the `Queued` backlog and post idempotent PR links back | `tracker.poll_issues`, `tracker.comment_pr_link`, `plugin.health` | **`plugins/factory-plugin-github/factory-plugin-github.mjs`** *(GitHub Issues)* & **`plugins/factory-plugin-linear/factory-plugin-linear.mjs`** *(Linear)* | **Jira**, Shortcut, Azure Boards |
| *(Future M2/M3)* | `ComputePlugin`, `TelemetryAndCostPlugin`, `ChatIntakePlugin`, `HarnessPlugin` | — | Core built-ins (`local`, `rex`, `pi.dev`, `sqlite-ledger`) | Cloud workspaces, OTel / vendor cost suites, Slack intake |

*(Note: `factory-plugin-github.mjs` implements **both** PR sensor and GitHub Issues tracker methods, so it can back `kind: pr_sensor` profiles, `kind: tracker` profiles, or both.)*

---

## 3. Declarative Plugin Registry (`~/.aifragments-factory/plugins/*.yaml`)

`factoryd` automatically loads all `*.yaml` / `*.yml` profiles inside `<config_dir>/plugins/` (default `~/.aifragments-factory/plugins/`) on startup and reloads them live whenever you create, edit, or delete a profile from **Hub → Nodes & Plugins**.

### Profile Schema

```yaml
id: github-personal           # Canonical lowercase ASCII slug (1..=64 chars, a-z/0-9/-/_; must not start with '-')
name: GitHub Personal (leika) # Human-friendly display name shown in Hub & dropdowns
kind: pr_sensor               # "pr_sensor" | "tracker"
program: node                 # Executable name on PATH or absolute/relative path
args:                         # CLI arguments (NEVER place secrets here!)
  - /path/to/aifragments-factory/plugins/factory-plugin-github/factory-plugin-github.mjs
enabled: true                 # Set false to keep config on disk without activating
default: true                 # Explicit global default for this `kind` (at most one enabled per kind)
timeout_ms: 30000             # Optional per-request deadline (1000..=120000 ms; default 30000)
match_repos:                  # Case-insensitive globs matched against repo remote URL & slug
  - "github.com/codingfragments/*"
env:                          # Injected STRICTLY into the child process environment:
  GH_TOKEN: "!gh auth token --user leika"  # !command  -> lazy shell resolver (60s TTL cache)
  GH_HOST: "github.com"                    # literal   -> plain non-secret value
  # ALT_TOKEN: "env:HOST_GH_TOKEN"         # env:VAR   -> passthrough from factoryd env
```

### Multi-Account Examples

#### A. GitHub Personal + GitHub Work EMU + GitHub Enterprise (All Active Simultaneously)

```yaml
# ~/.aifragments-factory/plugins/github-personal.yaml
id: github-personal
name: GitHub Personal (leika)
kind: pr_sensor
program: node
args:
  - /Users/you/aifragments-factory/plugins/factory-plugin-github/factory-plugin-github.mjs
enabled: true
default: true
match_repos:
  - "github.com/codingfragments/*"
env:
  GH_TOKEN: "!gh auth token --user leika"
```

```yaml
# ~/.aifragments-factory/plugins/github-work.yaml
id: github-work
name: GitHub Work EMU
kind: pr_sensor
program: node
args:
  - /Users/you/aifragments-factory/plugins/factory-plugin-github/factory-plugin-github.mjs
enabled: true
default: false
match_repos:
  - "github.com/my-work-org/*"
env:
  GH_TOKEN: "!gh auth token --user my-work-handle"
```

```yaml
# ~/.aifragments-factory/plugins/github-acme.yaml
id: github-acme
name: GitHub Enterprise (Acme)
kind: pr_sensor
program: node
args:
  - /Users/you/aifragments-factory/plugins/factory-plugin-github/factory-plugin-github.mjs
enabled: true
match_repos:
  - "github.acme.internal/*"
env:
  GH_HOST: "github.acme.internal"
  GH_TOKEN: "!op read op://Work/AcmeGH/token"
```

#### B. Linear Issue Tracker (and Future Jira Tracker)

```yaml
# ~/.aifragments-factory/plugins/linear-main.yaml
id: linear-main
name: Linear (Codigfragments)
kind: tracker
program: node
args:
  - /Users/you/aifragments-factory/plugins/factory-plugin-linear/factory-plugin-linear.mjs
enabled: true
env:
  LINEAR_API_KEY: "!op read op://Personal/Linear/api_key"
```

A future **Jira** plugin (`plugins/factory-plugin-jira/`) attaches with the exact same `kind: tracker` YAML schema implementing `tracker.poll_issues`, `tracker.comment_pr_link`, and `plugin.health`:

```yaml
# ~/.aifragments-factory/plugins/jira-work.yaml (future Jira plugin example)
id: jira-work
name: Jira Cloud (Work)
kind: tracker
program: node
args:
  - /Users/you/aifragments-factory/plugins/factory-plugin-jira/factory-plugin-jira.mjs
enabled: true
env:
  JIRA_BASE_URL: "https://my-org.atlassian.net"
  JIRA_EMAIL: "you@company.com"
  JIRA_API_TOKEN: "!op read op://Work/Jira/api_token"
```

---

## 4. How the Coordinator Picks a PR Plugin (4-Tier Binding Precedence)

`pr.poll` may include `pr_url`, `git_url`, and, on local nodes only, `fallback_repo_path`. The managed worktree (`repo_path`) may have been pruned. The GitHub plugin targets the repository from the PR URL, clone URL, or `config.repo` (`owner/repo`), in that order, for both PR details and inline comments. Without a repository target it requires an existing worktree or fallback checkout.

For every repository PR operation (`pr.poll`, `pr.merge`, `pr.retarget_base`, `pr.comment`, stacked restack, and `auto` delivery-mode detection), `PrPluginRegistry` resolves the plugin in strict order:

1. **Repository Override (`Repository.pr_plugin_id`)** — Configured in **Hub → Projects → Edit Repository → PR Plugin Profile Override**. Highest precedence; ideal when one multi-repo Project spans multiple GitHub accounts.
2. **Project Default (`Project.pr_plugin_id`)** — Configured in **Hub → Projects → Default PR Plugin Profile**.
3. **Automatic `match_repos` Glob Rules** — Checked across enabled profiles in deterministic alphabetical order by `id` against normalized repo remote URLs (`git_url` or transport-probed `git remote get-url origin`) and repo slug (e.g. `github.com/codingfragments/todoapp`, `codingfragments/todoapp`, `todoapp`).
4. **Global Default Fallback** — Uses the single enabled profile marked `default: true`, or the sole enabled profile if only one exists.

> **Fail-Closed Guarantee:** If a Repository or Project explicitly binds a plugin ID that is missing or disabled, the Coordinator **fails closed with an explicit error** rather than silently routing PR operations to another account or converting delivery to `local_branch`.

*(Scope note: Coordinator-owned PR operations always use the resolved profile's `GH_TOKEN`. Inside a worker's `push_pr` stage, `git push` itself relies on the repo's Git remote / `~/.ssh/config` host setup because worker Execution Bundles are strictly secret-free.)*

---

### Mergeability in `pr.poll`

Return the optional `mergeable_state` separately from review and CI state. Use `clean` for a mergeable head, `conflicting` for a known Git conflict, `behind` for base drift without a known conflict, and `unknown` while computing. Older plugins can omit the field. Neither `behind` nor `unknown` signals a conflict.

For an open conflicting PR, emit an event with `type: pr_merge_conflict`, `change_id`, `repo_id`, `pr_number`, `head_sha`, `base_branch`, `external_event_id` and `ts_ms`. Do not also emit `pr_approved_and_green`. The coordinator maps the event to `restack_conflict`. Use `conflict:<pr_number>:<head_sha>:<base_branch>[:<base_sha>]` as the event ID: identical polls deduplicate, but a new head or known base tip can trigger a fresh attempt. If the base SHA lookup fails, omit the suffix rather than failing the poll.

The GitHub plugin requests `mergeable,mergeStateStatus` from `gh pr view`. In priority order: `mergeable=UNKNOWN` means `unknown` even with stale `DIRTY`; `CONFLICTING` or `mergeStateStatus=DIRTY` means `conflicting`; `BEHIND` means `behind`; `MERGEABLE` means `clean`. Other combinations are `unknown`. Only `OPEN` PRs produce conflict events.

## 5. Managing Profiles in the Web UI & CLI

### Web Hub (**Hub → Nodes & Plugins**)
- **Create:** Click **+ New Plugin Profile** to open the profile editor with 1-click quick-start templates (**GitHub PR Sensor**, **GitHub Issues Tracker**, **Linear Tracker**, **Custom JSON-RPC**).
- **Edit Without Exposing Secrets:** Existing environment variables display as `Kept on disk (!command (redacted))` — saving changes to `match_repos`, `enabled`, or `default` preserves existing on-disk secrets verbatim (`keep_existing: true`) without ever sending raw tokens or `!command` strings to the browser. Click **Replace** on any row only when you want to change its value.
- **Live Test (`Test` button):** Forces fresh `!command` resolution and invokes `plugin.health`, displaying live latency and authenticated account identity (e.g. `Authenticated with GitHub as @leika` or `Authenticated with Linear as Stefan Marx`).
- **Delete:** Removes the YAML file and reloads live; blocked (`409 Conflict`) while any Project or Repository explicitly binds that profile.
- **Per-Project / Per-Repo Binding:** Assign overrides in **Hub → Projects** (**Default PR Plugin Profile** and **Edit Repository → PR Plugin Profile Override**).

### CLI (`fish` shell)

```fish
# List built-in adapters + configured external plugin profiles (secrets redacted)
factory plugin list

# Test a PR sensor or tracker profile (forces fresh !command evaluation)
factory plugin test github-personal
factory plugin test linear-main

# Sync issues from a configured tracker profile into the Queued backlog
factory req sync --project atlas --plugin github-issues --repo acme/api --label factory-intake --dry-run
factory req sync --project aifactory --plugin linear-main --config-json '{"team":"COD","states":["Backlog","Todo"]}' --target-repo aifragments-factory

# Post an idempotent PR link comment back to the upstream issue
factory req comment-pr req-1234abcd --pr-url https://github.com/acme/api/pull/99 --pr-number 99
```

### Legacy CLI / Environment Overrides (Still Supported)
- `--pr-plugin <cmd> --pr-plugin-arg <arg> --pr-plugin-id <id>` (source `cli_flag`, takes priority over a same-ID YAML profile).
- `FACTORY_PR_PLUGIN_CMD` / `FACTORY_PR_PLUGIN_ARGS` (source `env_var`).
- Legacy tracker auto-discovery (`FACTORY_TRACKER_PLUGIN_*`, `FACTORY_PLUGINS_DIR`, `<config_dir>/plugins/factory-plugin-<id>/`, `./plugins/factory-plugin-<id>/`).

---

## 6. Security Invariants

1. **Local Operator-Owned Config Only:** `plugins/*.yaml` files are read strictly from `<config_dir>/plugins/` using a kernel-pinned directory handle (`O_DIRECTORY | O_NOFOLLOW` + `openat(..., O_NOFOLLOW | O_NONBLOCK)` + `fstat` regular-file check + 64 KiB cap) and written with mode `0600`.
2. **Zero Secret Persistence or Leakage:** Resolved `!command` and `env:VAR` secrets live only in a 60-second volatile in-memory TTL cache, are injected strictly into child process `env` (never CLI argv), are **never** stored in SQLite, **never** returned in `/api/state`, and **never** included in `factory export` bundles (exports preserve only logical non-secret `pr_plugin_id` bindings).
3. **Secret-Safe RPC Response Boundary:** `JsonRpcStdioPrPlugin` & `JsonRpcStdioTrackerPlugin` suppress raw stderr for credential-bearing plugins and recursively scrub any accidentally echoed resolved credentials across JSON values **and** object keys (failing closed on key collisions) before data enters HTTP responses or SQLite.
4. **Forbidden Loader Variables:** Validation rejects `LD_*`, `DYLD_*`, `NODE_OPTIONS`, `IFS`, `BASH_ENV`, `ENV`, `ZDOTDIR`, `PYTHONSTARTUP`, `PYTHONPATH`, `PERL5OPT`, `RUBYOPT`, and `GCONV_PATH` case-insensitively.
5. **Cancellation-Safe Subprocess Cleanup:** `!command` resolvers execute in an isolated process group (`process_group(0)`) guarded by an RAII `Drop` handler that terminates the entire process group (`-pgid`) and aborts stderr readers on 5s timeout, 8 KiB stdout overflow, non-zero exit, validation error, or future cancellation.
6. **Loopback & CSRF Protection:** All `/api/plugins/*` mutation & test endpoints reject scoped bearer tokens (loopback operator only), enforce exact `Content-Type: application/json` (on POST/PUT), and validate strict RFC 6454 loopback `Origin` headers.
