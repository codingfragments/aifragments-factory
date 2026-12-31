# Post-D6 Fresh-Start & Self-Hosting Dogfooding Plan

- **Status:** Active Execution Guide (run immediately after **Phase D6** merges to `main`)
- **Goal:** Bootstrap a brand-new, empty Factory config directory (`~/.aifactory` or default `~/.aifragments-factory`), pass a fast smoke gate on `todoapp`, and then cross the M1 inflection point by shipping real `COD-*` PRs on **`aifragments-factory` itself** through the factory.
- **Shell:** All commands below are copy-paste ready **fish** syntax.

---

## 0. Should You Run `todoapp` First?

**Yes — as a timeboxed smoke gate, not a multi-day detour.**

| Phase | Target Repo | Purpose | Exit Gate |
|---|---|---|---|
| **Phase 0 (Smoke Gate)** | `todoapp` ([tutorial-project.md](../tutorial-project.md)) | Verify fresh config dir, D6 `!command` GitHub auth, `rex` + `pi` harness launch, PR polling, review loop, and Story 1→2 memory reuse on a zero-stakes repo | Story 1 merges cleanly (and optionally Story 2 obeys your Project Memory canary rule). **Stop here — do not polish `todoapp` further.** |
| **Phase 1 (Canary PR)** | `aifragments-factory` | Prove the factory survives full Rust (`fmt`/`clippy`/`test`) + Svelte (`check`/`test`/`build`) + PR review on a real 208k-LoC repo | **`COD-36`** merges cleanly as 1 PR on `bugfix-fast-v2` |
| **Phase 2 (Linear Bridge)** | `aifragments-factory` | Bridge Linear's parent Story ↔ sub-issue hierarchy so importing `COD-18` brings `COD-30..32` automatically | Linear plugin PR (`parent` + `subIssues` inline + optional `tracker.sync_status`) merges cleanly |
| **Phase 3 (Parallel & Multi-Change)** | `aifragments-factory` | Prove the core factory value: parallel multi-Story coordination (`COD-34` + `COD-40` + `COD-42`, capped at 2 active stages) **and** a multi-Change stacked Story (`COD-18` → `COD-30..32`) | Parallel trio + stacked Story merge cleanly with less hands-on effort than running bare Pi panes |

**Feature freeze rule during Phases 0–3:** Do **not** start RFC-007 (Companion Pi), Track 4 (SSH fleet), or Track 5 (multi-harness) until Phase 3 passes. Only fix friction that directly blocks this dogfooding loop (including wiring the hidden concurrency/setup properties audited in [Section 5](#5-unwired--hidden-setup-properties-audit-ui--api--cli-gaps)).

---

## 1. Bootstrap from a Completely Empty Config Directory

The default config directory is `~/.aifragments-factory`. If you want to run from a fresh `~/.aifactory` instead, export `FACTORY_CONFIG_DIR` once in fish (universally or per shell).

### 1.1 Pull `main` (with Phase D6) and build fresh binaries + Web UI

```fish
cd /Users/stefan.marx/vlab/tools/aifragments-factory
git checkout main
git pull --ff-only origin main

# Build frontend assets & Rust binaries (factory CLI + factoryd coordinator)
pnpm --dir web build
cargo build --bin factory --bin factoryd

# Convenience variables for this shell session
set -gx FACTORY_REPO (pwd)
set -gx FACTORY_BIN "$FACTORY_REPO/target/debug/factory"
set -gx FACTORYD_BIN "$FACTORY_REPO/target/debug/factoryd"
```

### 1.2 Initialize a brand-new empty config directory

```fish
# Option A: custom fresh dir ~/.aifactory (recommended for a clean slate)
set -Ux FACTORY_CONFIG_DIR "$HOME/.aifactory"

# Option B: or use the default ~/.aifragments-factory instead:
# set -e FACTORY_CONFIG_DIR

# Ensure the target directory does not exist (or is completely empty)
mkdir -p $FACTORY_CONFIG_DIR

# Initialize config.yaml, workflows/, personas/, plugins/, and state.db
$FACTORY_BIN config init $FACTORY_CONFIG_DIR

# Verify toolchain readiness (git, rex, pi, gh, node, config dir)
$FACTORY_BIN doctor -v
```

> **Note:** Check `factory config status` afterwards — you should see `state.db`, `config.yaml`, `workflows/`, `personas/`, and zero pre-populated personal/demo projects.

### 1.3 Configure Declarative Plugin Profiles (Phase D6)

Phase D6 eliminates `set -x GH_TOKEN ...` and `--pr-plugin ...` CLI flags.

> **Security rule (enforced by `config_dir.rs`):** `<config_dir>/plugins/` and every `*.yaml` file inside it **must be real files, never symlinks**, and each file must be `<= 64 KiB`. Secrets are resolved lazily via `"!<command>"` or `"env:<VAR>"` strictly into the plugin child process environment (never CLI argv, SQLite, `/api/state`, or exports).

Create the `plugins/` directory and write both profiles:

```fish
mkdir -p "$FACTORY_CONFIG_DIR/plugins"
```

#### A. GitHub PR Sensor Profile (`github-leika.yaml`)

Replaces `set -x GH_TOKEN (gh auth token --user leika)` + `--pr-plugin .../factory-plugin-github.mjs`:

```fish
set -l gh_plugin_script "$FACTORY_REPO/plugins/factory-plugin-github/factory-plugin-github.mjs"

printf '%s\n' \
  'id: github-leika' \
  'name: "GitHub (leika)"' \
  'kind: pr_sensor' \
  'program: node' \
  'args:' \
  "  - \"$gh_plugin_script\"" \
  'enabled: true' \
  'default: true' \
  'match_repos:' \
  '  - "github.com/codingfragments/*"' \
  '  - "codingfragments/*"' \
  'env:' \
  '  GH_TOKEN: "!gh auth token --user leika"' \
  'timeout_ms: 30000' \
  > "$FACTORY_CONFIG_DIR/plugins/github-leika.yaml"
```

*(If you also use a second GitHub account for other orgs, add a second file such as `github-work.yaml` with `default: false`, its own `match_repos: ["github.com/<work-org>/*"]`, and `GH_TOKEN: "!gh auth token --user <work-user>"`.)*

#### B. Linear External Tracker Profile (`linear-personal.yaml`)

Choose how you want `LINEAR_API_KEY` supplied:
- **Option 1 (`env:LINEAR_API_KEY`):** read from the coordinator's shell environment (export `set -x LINEAR_API_KEY lin_api_...` before starting `factoryd`).
- **Option 2 (`!<command>`):** resolve lazily from your password manager / macOS Keychain (e.g. `"!security find-generic-password -a $USER -s linear-api-key -w"` or `"!op read op://Private/Linear/api-key"`).

```fish
set -l linear_plugin_script "$FACTORY_REPO/plugins/factory-plugin-linear/factory-plugin-linear.mjs"

printf '%s\n' \
  'id: linear-personal' \
  'name: "Linear (Codigfragments / aiFactory)"' \
  'kind: tracker' \
  'program: node' \
  'args:' \
  "  - \"$linear_plugin_script\"" \
  'enabled: true' \
  'default: true' \
  'env:' \
  '  LINEAR_API_KEY: "env:LINEAR_API_KEY"' \
  'timeout_ms: 30000' \
  > "$FACTORY_CONFIG_DIR/plugins/linear-personal.yaml"
```

*(Optional: add a `github-tracker.yaml` with `kind: tracker` pointing at `factory-plugin-github.mjs` and the same `GH_TOKEN: "!gh auth token --user leika"` if you also want GitHub Issues sync or `COD-40`'s Feedback → GitHub Issue loop.)*

### 1.4 Start `factoryd` Cleanly (Zero Plugin Flags) & Verify Auth

```fish
# Only needed if linear-personal.yaml uses env:LINEAR_API_KEY (skip if using a !command resolver)
# set -x LINEAR_API_KEY "lin_api_..."

# Start coordinator in the foreground (or use `daemon start` for detached background mode)
$FACTORYD_BIN run --config-dir $FACTORY_CONFIG_DIR --web-dir "$FACTORY_REPO/web/build"
```

In a second terminal, verify both plugins pass health & auth checks before launching any agent:

```fish
$FACTORY_BIN plugin list
$FACTORY_BIN plugin test github-personal
$FACTORY_BIN plugin test linear-personal
```

Open Mission Control at `http://127.0.0.1:4170` (or launch `$FACTORY_BIN tui`) and confirm **Hub → Plugins** shows your GitHub PR sensor (`github-personal` or `github-leika`, `pr_sensor`, default) and `linear-personal` (`tracker`, default) with redacted env entries (never raw tokens).

### 1.5 Cap Local Node Concurrency (`local.max_concurrent_stages = 2`)

Before launching multiple Stories in parallel on a laptop, cap active harness stages on the `local` node to **`2`** (max `3`).

- **Why:** `StageAdmissionController` (`crates/factory-engine/src/admission.rs`) enforces `nodes.max_concurrent_stages` across *all* concurrent Runs inside one SQLite `BEGIN IMMEDIATE` transaction, while 0-token waits (`pr_review_wait`, human gates) automatically release their slot (`count_external_waits_toward_cap: false`). Because each isolated Rust worktree builds its own `target/` directory (~3–5 GB), capping active builds at `2` keeps CPU/RAM sane while letting 3–5 Stories stay in flight simultaneously.
- **Current gap (see [Section 5](#5-unwired--hidden-setup-properties-audit-ui--api--cli-gaps)):** `nodes.max_concurrent_stages` has **no Web UI, CLI, or HTTP endpoint yet** — it defaults to `NULL` (unbounded). Set it once in SQLite after `factoryd` boots (existing values are preserved across restarts and health probes by `state.rs`):

```fish
# Run after factoryd has started at least once so the `local` node row exists
sqlite3 "$FACTORY_CONFIG_DIR/state.db" "UPDATE nodes SET max_concurrent_stages = 2 WHERE id = 'local';"

# Verify (NULL = unbounded)
sqlite3 "$FACTORY_CONFIG_DIR/state.db" "SELECT id, max_concurrent_stages FROM nodes;"
```

---

## 2. Phase 0 — `todoapp` Smoke Gate (Timeboxed)

Run this **first** on your fresh config directory to verify the full pipeline without risking `aifragments-factory`:

1. Reset or create your clean test repo per [docs/tutorial-project.md](../tutorial-project.md) (empty `main` with `readme.md` pushed to `git@github.com:codingfragments/aifactory-todoapp.git` or your test remote).
2. Onboard project `todo`:
   ```fish
   $FACTORY_BIN project add /Users/stefan.marx/vlab/temp/todoapp --name "Todo App" --slug todo
   ```
   In **Hub → Projects → `todo`**:
   - Confirm PR plugin resolves to **`github-leika`** (via `match_repos` or global default).
   - Set `approval_policy` to **`allow_green_without_review_rule`** (solo repo).
   - Default workflow: **`feature-sdlc-v2`**.
3. Run **Story 1** (`create a modern todo app`) from [docs/tutorial-project.md](../tutorial-project.md):
   - Verify `rex` launches `pi` cleanly, gates render properly, PRs open with `github-leika` (no `GH_TOKEN` env hack!), at least one PR review comment triggers remediation, and closing `doc` emits memory proposals.
4. *(Optional, 15 min)* Accept Story 1's memory proposals, plant the canary rule (`X-Todo-Protocol: v2` + `data-testid`), and run **Story 2** to confirm cross-story memory reuse.
5. **Exit gate:** Once Story 1 merges cleanly (and Story 2 if run), **stop working on `todoapp`** and move straight to Phase 1. Log any friction encountered via the in-app **Feedback** button.

---

## 3. Phase 1 — Onboard `aifragments-factory` & Prepare Linear Sync

### 3.1 Register `aifragments-factory` as a Factory Project

```fish
$FACTORY_BIN project add /Users/stefan.marx/vlab/tools/aifragments-factory \
  --name "AI Fragments Factory" \
  --slug aifragments-factory \
  --default-branch main \
  --in-repo-memory
```

In **Hub → Projects → `aifragments-factory`**, double-check:
- **PR Plugin Binding:** resolves to `github-leika` (`github.com/codingfragments/*`).
- **Approval Policy:** `allow_green_without_review_rule` (or `require_review` if you want mandatory human GitHub approval before Active Merge).
- **Default Workflow:** `feature-sdlc-v2` (we will override to `bugfix-fast-v2` for single-PR leaf tickets).
- **MCP Allowlist:** keep empty (`--no-mcp` default) unless a specific persona needs an explicitly allowlisted tool — never inherit `~/.pi/agent/mcp.json`.

### 3.2 Dry-Run Linear Sync

Confirm your configured Linear tracker plugin ID via `$FACTORY_BIN plugin list` (typically `linear-personal`).

> **Note on Linear filters:** Team `COD` (project `aiFactory`) currently keeps open issues in **`Backlog`** (`Todo` is empty) and only has the default workspace labels (`Bug`, `Feature`, `Improvement`). Passing `"labels":["factory-intake"]` will return **0 issues** unless you first create and apply a `factory-intake` label in Linear.
>
> To preview live issues right away without creating custom labels, filter by `team` + `project` + `states` with a small `limit`:

```fish
# Preview open aiFactory Linear issues without mutating SQLite
$FACTORY_BIN req sync \
  --project aifragments-factory \
  --plugin linear-personal \
  --config-json '{"team":"COD","project":"aiFactory","states":["Backlog","Todo"],"limit":10}' \
  --dry-run
```

**Controlling selective intake (two ways):**
- **Option A — Zero custom labels (recommended):** Leave the full backlog in `Backlog`, move **only** the ticket(s) you want to import to **`Todo`** in Linear, and sync with `"states":["Todo"]`.
- **Option B — Label-gated:** Create a `factory-intake` label in Linear, tag your chosen ticket(s), and add `"labels":["factory-intake"]` to `--config-json`.

*(Note: omitting `"project":"aiFactory"` also includes team-level `COD-*` tickets not yet assigned to the `aiFactory` project, such as `COD-62` and `COD-63`.)*

---

## 4. Phase 2 — The 3-Run Self-Hosting Sequence

### Run #1 — Single-PR Canary (`bugfix-fast-v2`): **`COD-36`**
> *Ensure fresh installations use clean empty default settings — GH #36*

- **Why first:** Tightest scope in the backlog, unambiguous acceptance criteria (clean `init` → zero demo rows in SQLite, empty-state prompts on `/`, `/hub`, `/prs`, regression tests), touches both Rust and Svelte without modifying the core orchestrator loop.
- **How to run:**
  1. Move **`COD-36`** from `Backlog` → **`Todo`** in Linear *(or create & apply label `factory-intake` and add `"labels":["factory-intake"]` below)*.
  2. Sync into backlog:
     ```fish
     $FACTORY_BIN req sync \
       --project aifragments-factory \
       --plugin linear-personal \
       --config-json '{"team":"COD","project":"aiFactory","states":["Todo"]}'
     $FACTORY_BIN req list --project aifragments-factory
     ```
  3. Start `COD-36` on **`bugfix-fast-v2`** (no heavy multi-Change planning ceremony needed for a leaf ticket):
     ```fish
     # Replace <req-id> with the ID from `req list`
     $FACTORY_BIN req start <req-id> --workflow bugfix-fast-v2
     ```
- **Pass criteria:** PR opens on GitHub with passing `cargo fmt/clippy/test` + `pnpm check/test/build`, clean diff, merges cleanly via Factory's Active Merge, and you spent **less** hands-on effort than doing it manually.

---

### Run #2 — The Linear Hierarchy Bridge (`bugfix-fast-v2`, 1 PR)

Before running a multi-Change parent Story like `COD-18`, close the single real intake gap we found: `plugins/factory-plugin-linear/factory-plugin-linear.mjs` currently fetches flat issues only, so syncing `COD-18` does **not** include the acceptance criteria of `COD-30`, `COD-31`, and `COD-32`.

- **Why this instead of RFC-007 (Companion Pi) as Run #2:** RFC-007 spans 6 layers (harness seam, daemon lifecycle, domain schema, gated tool contract, Hub chat UI, memory namespace) and still has open design questions — too big for a second dogfood run. This bridge is ~150 lines inside `plugins/factory-plugin-linear/` + Bun tests, zero core crate churn, and solves the Linear granularity mismatch immediately.
- **Scope for Run #2 (enqueue directly via `factory req add` or create a small `COD-*` Linear ticket):**
  1. Extend `PollIssues` GraphQL query in `plugins/factory-plugin-linear/factory-plugin-linear.mjs` to fetch `parent { id identifier title }` and `children(first: 25) { nodes { id identifier title description state { name type } } }`.
  2. When a synced issue has `children`, append a structured `## Sub-Issues` markdown section (bounded within the existing 65,536-byte description cap) carrying each child's identifier, title, status, and description, plus `parent_key` / `child_keys` in `metadata_json`.
  3. *(Optional in the same PR or immediate follow-up)* Implement `tracker.sync_status` in `factory-plugin-linear.mjs` so merged stories can transition Linear state cleanly via a profile state mapping.
  4. Unit tests in `plugins/factory-plugin-linear/factory-plugin-linear.test.js` (`bun test ...`).

---

### Run #3 — First Real Multi-Change Stacked Story (`feature-sdlc-v2`): **`COD-18`**
> *[M2 Story] Coordinator-Mediated Inspection & Unblocking (HTTP API & `factory mcp`)* — encompasses **`COD-30`**, **`COD-31`**, **`COD-32`**

- **Why `COD-18`:** High daily dogfooding leverage (eliminates manual `sqlite3 state.db` debugging whenever a run stalls) and naturally decomposes into a 3-PR stacked chain (`COD-30` HTTP diagnostics/unblocking API → `COD-31` scoped `auth.db` permissions & CLI parity → `COD-32` `factory mcp` Admin toolset).
- **How to run:**
  1. Move **`COD-18`** only from `Backlog` → **`Todo`** in Linear *(with Run #2 landed, syncing `COD-18` automatically brings `COD-30..32` as Story context without importing 4 disconnected rows)*.
  2. Sync and start on **`feature-sdlc-v2`** (preset `autopush-stacked` or `wait-per-pr`):
     ```fish
     $FACTORY_BIN req sync \
       --project aifragments-factory \
       --plugin linear-personal \
       --config-json '{"team":"COD","project":"aiFactory","states":["Todo"]}'
     $FACTORY_BIN req start <req-id> --workflow feature-sdlc-v2
     ```
  3. Review `plan.yaml` at `plan_signoff` — verify it maps cleanly to the 3 Changes (`COD-30`, `COD-31`, `COD-32`), then approve and let the factory drive the stack through `/prs` **Stack Merge Queue**.

*(Alternative / Run #4: **`COD-22`** — `COD-34` `depends_on`, `COD-40` Feedback → GitHub Issue, `COD-42` Agent Fleet View. Note: fix the stray `#31` GitHub auto-link in `COD-42`'s Linear description before syncing it.)*

---

### Run #4 (Core Value Test) — Parallel Multi-Story Coordination on One Node

For a single small task, bare Pi is hard to beat. **Parallel multi-Story coordination** is where the factory actually delivers leverage: 3–4 Stories in flight on one Swimlane Board — one awaiting a 10-second `plan_signoff`, two actively implementing/testing within `local.max_concurrent_stages = 2`, one parked at 0 tokens in `pr_review_wait` waiting on CI — without manual terminal/worktree/rebase juggling.

#### Single-node caveats to keep in mind
- **Keep `local.max_concurrent_stages = 2` (max `3`):** Prevents parallel `cargo test` builds across worktrees from saturating laptop RAM/CPU.
- **Pick disjoint Stories first:** `analyze_plan_concurrency` currently checks file overlap *within* one `plan.yaml`, **not** across two independent Runs on the same repo. Disjoint Stories avoid unnecessary rebase cycles; overlapping Stories exercise `conflict_resolve` + `merge_verify`.

#### Three parallel test patterns (in order)

1. **Best same-repo parallel trio (disjoint files, high value): `COD-34` + `COD-40` + `COD-42`**
   - **`COD-34`** (*Requirement `depends_on` + cycle validation*) → `factory-domain/workspace.rs`, SQLite migration, Intake UI
   - **`COD-40`** (*Feedback → GitHub Issue via `TrackerPlugin`*) → `factory-plugins`, `plugins/factory-plugin-github/`, Feedback drawer
   - **`COD-42`** (*Agent Fleet View*) → read-only `/api/fleet`, Hub Fleet view, `factory-tui` *(clean up the stray `#31` link in Linear first)*
   - Start all three simultaneously with `local.max_concurrent_stages = 2` and watch `StageAdmissionController` park/dispatch slots automatically as stages enter `pr_review_wait` or human gates.
2. **Best zero-conflict multi-project parallel pair: `aifragments-factory` (`COD-36`) + `todoapp` (Story 1)**
   - Zero shared Git repo, zero Cargo contention, and simultaneously tests multi-project Board filtering and D6 per-repo `match_repos` plugin binding.
3. **Deliberate conflict/rebase stress test (after #1 succeeds): `COD-18` + `COD-51`**
   - `COD-18` (Coordinator diagnostics/unblocking API) and `COD-51` (Session Insights analytics over SQLite) both touch `routes.rs` and `factory-store`, forcing the factory to prove live `conflict_resolve` → `merge_verify` recovery on real PRs.

---

## 5. Unwired & Hidden Setup Properties Audit (UI / API / CLI Gaps)

An audit of `crates/factory-domain`, `crates/factory-daemon/src/routes.rs`, `crates/factory-cli`, and `web/src/` surfaced **six backend-supported or partially-modeled setup properties that are currently hidden or unwired in the UI/API/CLI**:

| Setup Property | Backend Status | UI / API / CLI Today | Workaround Today |
|---|---|---|---|
| **`Node.max_concurrent_stages`** (`nodes` table) | **Fully enforced** by `StageAdmissionController::admit_or_park`; preserved across restarts | **UI: 0 · API: 0 · CLI: 0** *(only `/harnesses` and `/paths` routes exist)* | `sqlite3 "$FACTORY_CONFIG_DIR/state.db" "UPDATE nodes SET max_concurrent_stages = 2 WHERE id = 'local';"` |
| **Workflow `change_loop` concurrency knobs:** `max_concurrent_changes`, `concurrency_policy` (`warn` \| `block_on_overlap`), `count_external_waits_toward_cap` | **Fully enforced** by `StageAdmissionController` + `analyze_plan_concurrency` | Read-only badges for the first two in Hub → Workflows; **`count_external_waits_toward_cap` is completely hidden (UI: 0 · API: 0 · CLI: 0)** | Hand-edit `<config_dir>/workflows/*.yaml` (or Plan delivery override YAML) |
| **3-Layer MCP Allowlist — Global & Project layers** (`resolve_mcp_allowlist`) | Domain merge helper exists; Persona & HarnessType/Profile layers are wired | **No Global Factory or Project-level `mcp_allowlist` field/UI/API/CLI** — only Persona & Harness layers are editable | Configure MCP opt-ins on the Persona or Harness Profile in Hub |
| **Central Skill/Extension Registry (`local_registry_root`)** | Noted as follow-up in `roadmap.md` | **UI: 0 · API: 0 · CLI: 0** (Hub audits Persona declarations only) | Keep skills/extensions in Persona declarations or project paths |
| **Tracker Sync Defaults & Closure (`tracker.sync_status` + saved project filter config)** | `tracker.poll_issues` & `tracker.comment_pr_link` shipped | No `tracker.sync_status`; no saved per-project tracker filter config or scheduled poll toggle in Project Settings UI | Run `factory req sync ... --config-json '...'` manually; update Linear state manually until Run #2 adds `sync_status` |
| **Cross-Story File-Overlap Guard** | `analyze_plan_concurrency` checks overlap *within* one `plan.yaml` only | No cross-Run overlap check across concurrent Stories on the same repo | Pick disjoint Stories for parallel runs (e.g. `COD-34` + `COD-40` + `COD-42`) |

### Recommended Dogfooding Quick-Win Ticket: Wire Node & Workflow Concurrency Controls

Before (or right alongside) Run #4, this is an ideal 1-PR `bugfix-fast-v2` self-hosting ticket to eliminate the SQLite workaround permanently:

- **Title:** `Expose Node.max_concurrent_stages and Workflow concurrency controls in HTTP API, CLI & Hub UI`
- **Scope:**
  1. Add `PUT /api/nodes/{id}/concurrency` (validating `None | Some(n >= 1)`, returning updated `Node` + broadcasting SSE snapshot) and export request/response types via `ts-rs` from `crates/factory-domain`.
  2. Add `factory node concurrency <id> --max <N|unlimited>` in `crates/factory-cli` (and display `max_concurrent_stages` in `factory node list`).
  3. Add an inline **Max Concurrent Stages** numeric input (with "Unlimited" toggle and live active/cap indicator) on each Node card in **Hub → Nodes**.
  4. Expose `max_concurrent_changes`, `concurrency_policy`, and `count_external_waits_toward_cap` in the Hub Workflow details / Run-start override drawer (or project workflow defaults) so operators never need to hand-edit YAML or SQLite to tune single-node parallelism.
  5. Integration tests covering `PUT /api/nodes/{id}/concurrency`, invalid `0` rejection (`400`), persistence across restart, and `StageAdmissionController` live cap enforcement.

---

## 6. Honest Value Check (Go / No-Go After Phase 3)

After `COD-36`, the Linear bridge PR, `COD-18`, and the parallel trio (`COD-34` + `COD-40` + `COD-42`) land, grade the factory honestly on one question:

> **Did running these real single- and multi-Story slices through `aifragments-factory` save time and cognitive load compared to running 2–3 bare Pi panes yourself?**

Track four numbers during Phases 0–3:
1. **Unattended ratio:** How many stages ran start-to-green without manual `PausedForTakeover` rescue?
2. **Parallel & review savings:** Did overlapping 3–4 Stories (within `max_concurrent_stages = 2`), PR review-comment remediation, and stacked restacking save real wall-clock attention?
3. **First-pass PR quality:** Did `test_review` + cross-model verification catch real bugs before you looked at the GitHub diff?
4. **Top 3 friction points:** Captured directly via the in-app **Feedback** button during the runs.

### Decision Matrix After Phase 3

- **If single-node local delivery (especially parallel Stories) is a clear net win:** Fix the top 3 recorded friction items, then greenlight the next big pillar (**RFC-007 Companion Pi** or **Track 4 SSH Fleet**, whichever hurts more in real daily use).
- **If bare Pi still felt faster:** Keep big new pillars frozen and spend one focused sprint cutting ceremony, speeding up stage transitions, and hardening recovery on the single-node loop until it clearly beats bare Pi.
