# Onboarding Guide 1 — Single-Node on Your Laptop / Notebook

> **Support Status:** **100% Live in `v0.1.0` (Milestone M1b)**  
> **Best For:** Individual staff/principal engineers ("The Parallel Operator") running 2–6 concurrent requirements across local repositories on macOS (Apple Silicon) or Linux.

All shell examples use **fish** syntax.

---

## Architecture on One Machine

```mermaid
flowchart TB
    Browser["Browser UI\nhttp://127.0.0.1:4170"] --> Daemon
    TUI["factory tui\n(Ratatui)"] --> Daemon
    CLI["factory CLI"] --> Daemon

    subgraph Laptop["Your Notebook (127.0.0.1 loopback only)"]
        Daemon["factory daemon\n(SQLite WAL+FTS5 + Embedded Web UI)"]
        Plugin["Optional: factory-plugin-github.mjs\n(JSON-RPC stdio + gh CLI)"]
        Mem[("Git Factory Memory Repo\n(custom --memory-root or ~/.aifragments-factory/work/memory)")]
        Rex["Rex.app / rex server\n(LocalTransport)"]
        WT1["Worktree A + pi + factory-bridge.ts"]
        WT2["Worktree B + pi + factory-bridge.ts"]

        Daemon --> Plugin
        Daemon --> Mem
        Daemon --> Rex
        Rex --> WT1
        Rex --> WT2
    end
```

Everything stays on `127.0.0.1` — zero inbound network ports, zero cloud SaaS sync, and full control over model providers via your host `pi` auth.

---

## Step 1 — Install Prerequisites & `factory`

1. **Install `factory` via Homebrew (or `mise`):**
   ```fish
   brew tap codingfragments/tap git@github.com:codingfragments/homebrew-tap.git
   brew install codingfragments/tap/aifragments-factory
   ```
   *(Or `mise use -g github:codingfragments/aifragments-factory`.)*
2. **Ensure local worker tools are installed and authenticated:**
   - `git` (with SSH/HTTPS push access to your remotes)
   - `rex` — open **Rex.app → Settings → Remote Control** and enable it so `Switch Rex to Agent ↗` / `factory run rex` / TUI `x` switches your active pane automatically.
   - `pi` 1.8+ — verify your model provider auth works (`pi --version` and a quick `pi` test prompt; `factory` symlinks your host `~/.pi/agent/auth.json` and `models.json` into isolated stage profiles without ever inheriting personal `mcp.json`).
   - *(Optional, for GitHub PR review polling & ordered merge)* `gh auth status` + Node 22+.
3. **Run the doctor check:**
   ```fish
   factory doctor --verbose
   ```
   Every required check (`git`, `rex`, `pi`) must show `✓`. Once the daemon starts, you can also confirm readiness visually in `/hub?tab=nodes`:

   <picture>
     <source media="(prefers-color-scheme: dark)" srcset="../assets/screenshots/web-hub-nodes-dark.png">
     <source media="(prefers-color-scheme: light)" srcset="../assets/screenshots/web-hub-nodes-light.png">
     <img alt="Factory Hub — Local Compute Node Readiness Probes" src="../assets/screenshots/web-hub-nodes-dark.png">
   </picture>

---

## Step 2 — Create Your Git Factory Memory Repo (Recommended)

A lightweight local Git repo stores durable institutional knowledge across runs without cluttering your target code repos:

```fish
mkdir -p ~/factory-memory/global ~/factory-memory/projects ~/factory-memory/repos ~/factory-memory/workflows ~/factory-memory/personas
cd ~/factory-memory
git init -b main
printf '%s\n' \
  '# Global Engineering Standards' \
  '- Explicit timeouts on all external I/O and subprocesses.' \
  '- Never commit secrets or credentials into code, tests, or logs.' \
  '- Add focused regression tests for every bugfix.' \
  > global/standards.md
git add .
git commit -m "init: seed global factory memory"
```

You can optionally push `~/factory-memory` to a private Git remote so your team (or your second machine) shares the same institutional memory.

---

## Step 3 — Start the Coordinator Daemon

Choose **one** startup mode (all bind strictly to `127.0.0.1:4170`):

### Option A — Background Service via Homebrew (`launchd` / `systemd`)
Best for daily driving — survives reboots automatically:
```fish
brew services start aifragments-factory
factory version
```

### Option B — Managed Background Daemon via CLI (With Optional GitHub PR Plugin)
Best when you want explicit `--pr-plugin` flags or custom `--db` / `--work-root` paths:
```fish
# Plain live mode:
factory daemon start

# Or with the bundled GitHub PR sensor & ops plugin (requires `gh auth status` + Node 22+):
set plugin_script (brew --prefix)/share/aifragments-factory/plugins/factory-plugin-github/factory-plugin-github.mjs
factory daemon start --pr-plugin node --pr-plugin-arg $plugin_script

# Inspect health & tail logs:
factory daemon status
factory daemon logs -f
```

---

## Step 4 — Onboard Your First Single- or Multi-Repo Project

```fish
# Single-repository project
factory project add ~/code/my-service \
  --name "My Service" \
  --memory-root ~/factory-memory

# Multi-repository project (e.g. API + SDK + Web sharing one architecture boundary)
factory project add ~/code/atlas-api ~/code/atlas-sdk ~/code/atlas-web \
  --name "Atlas Commerce" \
  --slug atlas-commerce \
  --memory-root ~/factory-memory

factory project list
factory project show atlas-commerce
```

**Tip — Declaring Cross-Repo Architecture Rules:**
Add `~/factory-memory/projects/atlas-commerce/topology.yaml` to codify cross-repo boundaries (stored as project policy configuration — automatic Cross-Architecture check execution currently runs on the legacy `default-sdlc-v1` path, while Workflow v2 stores the policy and displays emitted `arch-check.json` artifacts in the DAG inspector). Commit it to `~/factory-memory`.

---

## Step 5 — Tailor Personas to Your Model Subscriptions & Budgets

Open `http://127.0.0.1:4170/hub?tab=personas` (or run `factory persona list`) and verify each built-in Persona's primary + fallback models match providers configured in your `~/.pi/agent/auth.json`:
- Fast, high-volume coding (`careful-implementer`, `test-verifier`, `staff-explorer`, `docs-curator`, `release-operator`)
- Deep architecture & cross-model review (`staff-architect`, `adversarial-reviewer`, `merge-verifier`)

To adjust a Persona via CLI:
```fish
factory persona show careful-implementer --json > /tmp/implementer.json
# Edit models / stage_budget_cap_usd / mcp_allowlist, then apply idempotently:
factory persona apply /tmp/implementer.json
```

---

## Step 6 — Daily Parallel Workflow Routine

1. **Launch 2–4 requirements concurrently:**
   ```fish
   factory run start --project atlas-commerce --title "Add checkout idempotency" --workflow feature-sdlc-v2
   factory run start --project atlas-commerce --title "Fix webhook retry jitter" --workflow bugfix-fast-v2
   ```
2. **Triage & unblock from either cockpit:**
   - **Browser (`factory web`):** Monitor the 7-column Swimlane Kanban, review interactive `BRIEF`/`GRILL` cards, and inspect branching DAG artifacts.
   - **Terminal (`factory tui`):** Keep a small split pane (`>= 60×16`) open with live SSE updates; press `g` to resolve gates and `x` to jump straight into a running Rex pane.
3. **Sleep/Wake & Crash Recovery:**
   - Closing your browser or TUI never interrupts agents.
   - If your laptop restarts or `factory daemon` restarts, startup reconciliation automatically repairs undelivered gate responses, reconciles queued attempts, and recovers the Awareness Journal without duplicate Git commits.
   - Capture any workflow friction immediately with `factory feedback add "..."` (or `f` in `factory tui`).
