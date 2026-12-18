# RFC-006: Request Intake (Backlog, API, MCP & Trackers), Multi-Node Repo Paths, SQLite Portability & BMAD Concurrency Analysis

> **Status:** Proposed (Decisions Locked via [Product Briefing 2026-12-18](../productBriefs/2026-12-18-intake-config-parallel-bmad-brief.md))  
> **Target Milestones:** M2 (Core Intake, Multi-Node Repo Resolution, Export/Import & Concurrency Controls) → M2b/M3 (GitHub Issues & Linear Tracker Plugins)  
> **Depends On:** [RFC-001](RFC-001-transport-multiplexer-sync.md), [RFC-003](RFC-003-dag-gates-layered-memory.md), [RFC-004](RFC-004-workflow-v2-plans-stacked-prs-orthogonal-memory.md)

---

## 1. Context, Goals & Preserved Invariants

Milestone M1b shipped Workflow v2 (`harness` / `human` / `wait` / `change_loop`), first-class `Plan` → 1..N `Change` scheduling (`sequential` and `dependency_dag`), stacked PR restacking, 6-dimension Orthogonal Memory, and the out-of-process JSON-RPC GitHub PR plugin (`plugins/factory-plugin-github/`).

As we prepare for M2 multi-node fleets, external tracker intake, and BMAD-scale multi-Change workflows, five architectural gaps surfaced during the [2026-12-18 briefing](../productBriefs/2026-12-18-intake-config-parallel-bmad-brief.md):

1. **No Pure `Queued` Intake Backlog or Agent/Integration Entry Points:** Today `POST /api/requirements/start` immediately creates a `Run` + outer git worktree and requires `target_repo_ids` upfront. Bulk tracker imports and agent-filed follow-up work need a zero-cost `Queued` Requirement backlog, a clean integration HTTP API, and a **Factory Intake MCP server** so external coding agents can enqueue requirements safely without auto-spending tokens.
2. **External Import Sequence:** Needs a vendor-neutral **Generic Import API / CLI first**, followed by **GitHub Issues** (extending `plugins/factory-plugin-github/`) and **Linear** (`plugins/factory-plugin-linear/`).
3. **Multi-Node `Repository.local_path` Fragility:** `WorktreeManager` currently passes a single absolute `Repository.local_path` directly to `git -C`, which cannot stay consistent across macOS laptops, Linux devboxes, and remote SSH workers.
4. **Config & SQLite Portability:** Teams and solo operators running Git Config Repo + SQLite need a first-class way to **export and import SQLite content (fully or partially)** for backup, machine migration, and safe sharing without leaking machine-local paths or secrets.
5. **Unbounded BMAD Parallelism & Hidden Dependencies:** `select_ready_changes` currently launches *all* ready `Change`s simultaneously in `dependency_dag` mode, and `plan.yaml` lacks structured concurrency/overlap hints to detect implicit dependencies (migrations, lockfiles, shared fixtures, cross-repo contracts) before `plan_signoff`.

### Non-Negotiable Invariants Preserved
- **Vendor-Neutral Core:** Zero GitHub, Linear, Jira, or vendor SDK code inside `crates/factory-*`. All external issue trackers run as out-of-process JSON-RPC 2.0 stdio plugins (`crates/factory-plugins`).
- **Zero-Inbound Worker Networking:** Remote workers and external tracker pollers never require exposing inbound coordinator ports.
- **Strict Acyclic Crate Graph:** All new structs/enums live in pure `factory-domain` (zero I/O, `ts-rs` single source of truth).
- **Human Agency Always Wins:** Agents calling the Factory MCP server or external pollers can **enqueue** `Queued` Requirements — they **never** auto-start Runs, auto-approve gates, or spend LLM tokens without explicit human progression (or a future opt-in project policy).
- **Security Hygiene:** No secrets in CLI argv, Execution Bundles, or SQLite exports (`env_passthrough` names only); `--no-mcp` and `--no-approve` remain strict defaults.

---

## 2. Pure `Queued` Requirement Backlog, Integration API, Factory MCP & External Imports

### 2.1 Separating Backlog Creation From Run Execution

```mermaid
flowchart LR
    subgraph Sources["Inbound Sources (0 tokens, 0 worktrees)"]
        UI["Web UI / CLI\n(factory req add / import)"]
        API["Integration HTTP API\n(POST /api/requirements)"]
        MCP["External Coding Agent\n(Factory MCP: enqueue_requirement)"]
        GH["GitHub Issues Plugin\n(Phase 2: JSON-RPC poller)"]
        LIN["Linear Plugin\n(Phase 3: JSON-RPC poller)"]
    end

    Sources --> Backlog["Requirement (status: Queued)\nSQLite only · optional target_repo_ids\nidempotent external_ref dedup"]
    Backlog -- "Human triage & click Start\n(POST /api/requirements/{id}/start)\nsets repos + workflow + overrides" --> Run["Run Created\n(enters workflow stage 0:\ne.g. discover or enqueue)"]
```

- **Pure `Queued` Backlog (`RequirementStatus::Queued`):**
  - Creating a Requirement stores **only** a SQLite row — **zero `Run`**, **zero git worktrees**, **zero Rex panes**, **zero tokens**.
  - `target_repo_ids` is **optional** on a `Queued` Requirement (an imported Linear/GitHub ticket or agent-filed follow-up often does not yet know exact target repos; repos are confirmed or defaulted to all project repos when starting a `Run`).
  - `workflow_family` / `default_workflow_id` may be hinted on intake and overridden at Run start.
- **Manual Progression (`POST /api/requirements/{id}/start`):**
  - Accepts optional overrides (`target_repo_ids`, `workflow_id` / `workflow_yaml`, `delivery_override`, `skip_enqueue: bool`).
  - Transitions `Requirement.status` from `Queued` → `Active` and creates the pinned `Run`.
  - Existing `POST /api/requirements/start` remains supported as a single-step shorthand for interactive "Create & Start" flows.
- **Lazy Outer Worktree & Editable `enqueue`:**
  - When a `Run` starts at a `kind: human` first stage (such as `feature-sdlc-v2`'s `enqueue`), outer git worktree creation is **deferred until leaving `enqueue`** (first `harness` stage launch), avoiding idle worktrees for parked runs.
  - `HumanStageDecision` on `enqueue` optionally supports updating `target_repo_ids` and `delivery_override` before transitioning `start` → `discover`.

### 2.2 `Requirement` Domain & SQLite Schema Additions

```rust
// crates/factory-domain/src/workspace.rs
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ExternalRequirementRef {
    /// Plugin or integration ID (e.g. "github", "linear", "mcp", "api", "feedback").
    pub source_plugin: String,
    /// Stable opaque upstream identifier used for idempotent upsert/deduplication.
    pub external_id: String,
    /// Human-readable tracker key (e.g. "LIN-412", "org/repo#184").
    #[serde(default)]
    pub external_key: Option<String>,
    /// Deep link back to the upstream issue.
    #[serde(default)]
    pub external_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RequirementPriority {
    Urgent,
    High,
    #[default]
    Normal,
    Low,
}
```

Added fields on `Requirement` (backwards-compatible via `#[serde(default)]` and nullable SQLite columns):
- `external_ref: Option<ExternalRequirementRef>`
- `priority: RequirementPriority`
- `labels: Vec<String>`
- `preferred_workflow_id: Option<String>`
- `external_metadata_json: Option<String>` (bounded JSON blob for tracker-specific tags/assignee/milestone)

**SQLite Idempotency Constraint:**
```sql
CREATE UNIQUE INDEX IF NOT EXISTS idx_requirements_external_dedup
    ON requirements (project_id, source_plugin, external_id)
    WHERE source_plugin IS NOT NULL AND external_id IS NOT NULL;
```
Re-importing or re-polling the same `(project_id, source_plugin, external_id)` performs a deterministic idempotent upsert (updating title/description/labels only while `status == 'queued'` unless forced, never duplicating active Runs).

### 2.3 Integration HTTP API & Scoped Access

| Method & Path | Purpose | Notes |
|---|---|---|
| `POST /api/requirements` | Create or idempotently upsert a `Queued` Requirement | Accepts `project_id` (or slug), `title`, `description`, optional `target_repo_ids`, `priority`, `labels`, `preferred_workflow_id`, `external_ref` |
| `POST /api/requirements/import` | Batch idempotent import (`items: Vec<CreateRequirementRequest>`) | Returns `{ created, updated, skipped, items }` for CLI & plugin pollers |
| `GET /api/requirements` | Filterable backlog list (`?project=&status=queued&label=&source=`) | Powers Web Intake Backlog drawer, TUI, CLI, and MCP reads |
| `PATCH /api/requirements/{id}` | Edit title, description, repos, priority, labels, or archive while `Queued` | Rejects destructive edits once `Active` |
| `POST /api/requirements/{id}/start` | Progress a `Queued` Requirement into a live `Run` | Requires explicit call (human UI/TUI/CLI); validates repos & workflow |
| `POST /api/feedback/{id}/promote` | Promote a local `FeedbackItem` into a `Queued` Requirement | Sets `FeedbackStatus::Promoted` with `source_plugin: "feedback"` |

**Integration Access Control:**
- Loopback (`127.0.0.1` / `::1`) remains frictionless for local CLI/Web/TUI by default.
- For external automation bridges or non-loopback integrations, `factory token create --scope intake:write,read` issues scoped bearer tokens (stored hashed in SQLite; never stored in plaintext config or exported). An `intake:write` token can **only** create/update `Queued` Requirements — it **cannot** start Runs, resolve gates, steer agents, or mutate Personas.

### 2.4 Factory Intake MCP Server (`factory mcp`)

To let external coding agents (a developer's interactive Pi, Claude Code, or Codex session — or a Factory `discover`/`test_review` agent filing follow-up debt) enqueue work cleanly without ad-hoc HTTP curls:

- **Subcommand:** `factory mcp` runs a lightweight **MCP server over stdio** (speaking to the local `factoryd` coordinator via `FACTORY_URL` / `--url`).
- **Initial Tool Surface (Strictly Safe, Zero Auto-Spend):**
  1. `factory_list_projects` — list Projects, Repositories (`slug`, `arch_role`), and available Workflow IDs.
  2. `factory_list_requirements` — inspect `Queued` / `Active` Requirements for duplicate checking before filing.
  3. `factory_enqueue_requirement` — create/upsert a `Queued` Requirement (`project`, `title`, `description`, optional `repos`, `priority`, `labels`, `preferred_workflow`, `external_ref` with default `source_plugin: "mcp"`). Returns `{ requirement_id, status: "queued", deduped: bool, board_url }`.
  4. `factory_get_run_status` *(read-only)* — summarize a Run's current stage, Plans, Changes, and pending gates.
- **Safety Boundary:** `factory mcp` intentionally omits `start_run`, `resolve_gate`, `steer_stage`, and `delete_persona` in v1 so an autonomous agent can **queue follow-up tickets** for human review without escalating privileges or bypassing budget/human-agency gates.

### 2.5 Phased External Import Rollout

1. **Phase 1 — Generic Import API, CLI & Factory MCP *(First)*:**
   - Endpoints above + `factory req add`, `factory req list`, `factory req import <file.json|->`, `factory req start <id>` + `factory mcp`.
   - Immediately unblocks custom scripts, Linear/GitHub webhooks via local relays, and agent-filed follow-ups.
2. **Phase 2 — GitHub Issues Tracker Support *(Second)*:**
   - Extend `plugins/factory-plugin-github/factory-plugin-github.mjs` (reusing existing `gh` auth & JSON-RPC stdio host) with `tracker.poll_issues` (filter by repo, label such as `factory-intake`, milestone, or assignee) and optional `tracker.comment_pr_link`.
3. **Phase 3 — Linear Tracker Plugin *(Third)*:**
   - New external plugin `plugins/factory-plugin-linear/` implementing the exact same vendor-neutral `tracker.poll_issues` / `tracker.sync_status` JSON-RPC 2.0 contract (filtering by team/state/label, authenticating strictly via worker/coordinator env var `LINEAR_API_KEY`, mapping Linear issue identifier `LIN-412` → `external_key`).

---

## 3. Multi-Node Consistent Repository Path Resolution

### 3.1 Problem Statement
In M1 (`v0.1.0`), `Repository` stores a single absolute `local_path: String`, and `WorktreeManager` runs `git -C <repo.local_path> worktree add ...` directly on the executing `Node`. Across a multi-node fleet (e.g., macOS laptop `/Users/alice/src/atlas/api` + Linux devbox `/home/dev/work/atlas/api` + ephemeral cloud workspace with no pre-checkout), a single absolute `local_path` breaks.

### 3.2 Canonical Portable Repository Model

`Repository` gains two portable fields while retaining `local_path` as an optional M1 compatibility field:

```rust
// crates/factory-domain/src/workspace.rs
pub struct Repository {
    pub id: String,
    pub project_id: String,
    pub slug: String,
    /// Portable Git remote URL (e.g. `git@github.com:org/api.git`). Enables zero-setup
    /// managed bare mirror clones on remote worker nodes.
    #[serde(default)]
    pub git_url: Option<String>,
    /// Portable path relative to a Project root directory (e.g. `api` or `services/api`).
    /// Validated to forbid absolute paths and `..` traversal components.
    #[serde(default)]
    pub rel_path: Option<String>,
    /// Legacy M1 single-node absolute checkout path (local fallback only; omitted when
    /// exporting with `--redact-paths`).
    #[serde(default)]
    pub local_path: String,
    pub default_branch: String,
    pub arch_role: String,
    #[serde(default)]
    pub in_repo_memory_paths: Vec<String>,
}
```

`Node` gains a default project workspace root plus optional explicit per-node mappings in SQLite:
- `Node.projects_root: Option<String>` (e.g., `/Users/alice/code` on macOS, `/home/dev/projects` on Linux)
- Table `node_project_roots(node_id, project_id, root_path)` — maps a specific Project to a custom root directory on a specific Node (e.g., `atlas-commerce` → `/srv/atlas` on `devbox-1`).
- Table `node_repo_overrides(node_id, repo_id, repo_path)` — rare escape hatch for one idiosyncratic repository checkout on a specific Node.

### 3.3 Deterministic 5-Tier Resolution Order on Target `Node`

When `WorktreeManager` prepares a Requirement or Change workspace on `target_node`, it resolves the source Git repository path in strict precedence order:

1. **Per-`(Node, Repository)` Override:** `node_repo_overrides[(node_id, repo_id)]`, if configured.
2. **Per-`(Node, Project)` Root + Relative Path:** `<node_project_roots[(node_id, project_id)]>/<repo.rel_path>` (when both are set).
3. **Node Default Projects Root + Project Slug + Relative Path:** `<node.projects_root>/<project.slug>/<repo.rel_path>` (defaulting `rel_path` to `repo.slug` if `projects_root` is set and `rel_path` is omitted).
4. **Managed Bare Mirror Clone from `repo.git_url`:** `<node.work_root>/mirrors/<project.slug>/<repo.slug>.git`. On first use on a remote node, the coordinator runs `git clone --bare <git_url>` (or `git fetch --prune` if already present) over `NodeTransport::exec`, then creates isolated worktrees cleanly from the mirror — **requiring zero manual repository checkouts on remote nodes**.
5. **Legacy Single-Node Fallback:** `repo.local_path` (used **only** when `target_node.transport_kind == TransportKind::Local`, returning a clear `RepositoryPathUnresolvedOnNode` error on remote nodes rather than running `git -C /Users/...` on Linux!).

### 3.4 Safety & Validation Rules
- `rel_path` MUST be relative (no leading `/`, no Windows drive prefix, no `..` components, no NUL/control bytes) — validated in `factory-domain` alongside existing `RequirementWorkspace` traversal checks.
- If a resolved local checkout exists on a node **and** `git_url` is set, `factory doctor` / node health check verifies `git remote get-url origin` matches (advisory warning on mismatch).
- `factory project add` automatically infers `git_url` (from `origin`) and `rel_path` (when repos share a common project root directory), keeping single-node onboarding effortless.

---

## 4. Hybrid Git Config Repo + SQLite Store & Full/Partial Export-Import

### 4.1 Ownership Split (Git Config Repo vs. SQLite)

| Concern | Primary Source of Truth | Stored in SQLite? | Notes |
|---|---|---|---|
| **Workflow Playbooks** (`workflows/*.yaml`) | Factory Git Config/Memory Repo (+ built-in catalog; opt-in repo override when `trust_project_workflows: true`) | Cached / pinned onto `runs.workflow_yaml` | Version-controlled, PR-reviewable |
| **Durable Memory & `topology.yaml`** | Factory Git Config/Memory Repo (`global/`, `projects/`, `repos/`, `workflows/`, `personas/`) | Indexed into `memory_docs` / `memory_fts` | Git commits + crash-safe Awareness Feed |
| **Personas & 3-Layer MCP Allowlists** | Git Config Repo (`personas/*.yaml`, `mcp/global.yaml`, `projects/<slug>/mcp.yaml`) **synced with** SQLite | Yes (`personas`, `mcp_allowlists`) | Live Web Hub / CLI edits write to SQLite and can export/sync back to Git cleanly |
| **Projects, Repos, Nodes, Backlog, Runs, Plans, Changes, Gates, Telemetry, Task Memory** | SQLite WAL (`~/.aifragments-factory/state.db`) | Yes (canonical) | Crash-safe transactional operational state |

### 4.2 Full & Partial SQLite Export / Import (`factory export` & `factory import`)

To guarantee backup, machine migration, and selective team sharing of SQLite state:

```fish
# 1. Full disaster-recovery SQLite snapshot (consistent online backup via sqlite3_backup API)
factory export --format sqlite -o ./factory-backup-2026-12-18.db

# 2. Portable full config bundle (all projects, repos, personas, workflows, MCP allowlists, no machine paths)
factory export --format bundle --redact-paths -o ./factory-config.json

# 3. Partial selective export for sharing one project + custom personas with a teammate
factory export --format bundle \
    --project atlas-commerce \
    --entities projects,repositories,personas,mcp,requirements \
    --redact-paths \
    -o ./atlas-share.json

# 4. Full logical export including historical Runs, Plans, Changes, Gates, and Telemetry
factory export --format bundle --include-runs --include-telemetry -o ./factory-full.json

# 5. Preview and import on another machine
factory import ./atlas-share.json --dry-run
factory import ./atlas-share.json --mode merge
```

### 4.3 Export Bundle Contract & Safety Rules
- **Envelope Format (`schema_version: 1`):**
  ```json
  {
    "schema_version": 1,
    "exported_at_ms": 1797590400000,
    "factory_version": "0.2.0",
    "scope": {
      "projects": ["atlas-commerce"],
      "entities": ["projects", "repositories", "personas", "mcp", "requirements"],
      "redacted_paths": true
    },
    "data": {
      "projects": [],
      "repositories": [],
      "personas": [],
      "mcp_allowlists": [],
      "requirements": []
    }
  }
  ```
- **Referential Integrity on Partial Exports:** Exporting `runs` automatically includes the referenced `projects`, `repositories`, `requirements`, `plans`, `changes`, `change_repo_prs`, `stage_attempts`, `gates`, and `task_memory_entries` (or fails fast with a clear dependency message unless `--with-deps` is active — default `true`).
- **Secret-Free Guarantee:** Exports **never** include bearer token hashes, API keys, or resolved environment variable values — MCP entries contain `env_passthrough` variable names only.
- **Path Redaction (`--redact-paths`):** Replaces machine-specific `Repository.local_path`, `Project.memory_root` (preserving remote URL if Git-backed), and `Node.work_root` / `ssh_host` while preserving portable `rel_path` and `git_url`.
- **Import Modes:**
  - `--mode merge` *(default)*: Upserts matching records by stable slug/ID, reporting conflicts cleanly before mutating (`--dry-run` prints exact add/update/skip counts).
  - `--mode skip-existing`: Imports only missing entities (safest for teammate sharing).
  - `--mode replace-project`: Replaces a single target project's config transactionally.
- **Consistent Online SQLite Snapshot (`--format sqlite`):** Uses SQLite's native backup API (`rusqlite::backup::Backup`) so live WAL checkpoints are safe even while `factoryd` is running.

---

## 5. BMAD Parallelism: `max_concurrent_changes` & Planning-Phase Concurrency Analysis

### 5.1 Bounded Concurrency (`max_concurrent_changes`)

Today `select_ready_changes` in `crates/factory-engine/src/plan_v2.rs` returns **every** `Queued` Change whose `depends_on` predecessors are satisfied. For a 10-story BMAD Plan, that can spawn 10 concurrent agent sessions on a single laptop.

**Workflow YAML & Domain Extension:**
```yaml
stages:
  - id: execute_changes
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: dependency_dag
    max_concurrent_changes: 3       # optional; None = unbounded (or Node default)
    concurrency_policy: warn        # warn (default) | block_on_overlap
```
- Optional per-Plan override in `plan.yaml#delivery_override.max_concurrent_changes` (capped by `min(workflow_cap, plan_override, node_cap)` so a Plan can tighten concurrency but never exceed an operator's hardware `Node.max_concurrent_stages` safety cap!).
- **Deterministic Selection in `select_ready_changes`:**
  1. Count currently active Changes (`Running | WaitingForHuman | PausedForTakeover | NeedsIntervention`). Note: Changes parked in `WaitingForExternal` (0-token `pr_review_wait`) do **not** consume an active harness slot by default (configurable via `count_external_waits_toward_cap: false`), keeping review throughput high while bounding active LLM/CPU sessions!
  2. Compute `available_slots = cap.saturating_sub(active_count)`.
  3. Order ready `Queued` Changes deterministically by `plan.yaml` declaration order (`order_changes_by_plan`) and take at most `available_slots`.

### 5.2 Planning-Phase Concurrency & Hidden-Dependency Detection

Parallelizing BMAD implementation artifacts safely requires catching **implicit dependencies** *before* `plan_signoff` approves `execute_changes`.

#### Layer 1: Structured Planner Hints in `plan.yaml`
Extend `PlanChangeSpecYaml` with optional, backwards-compatible fields:
```yaml
changes:
  - id: ch-02-retry-worker
    title: "Implement exponential backoff retry loop and DLQ sink"
    target_repos: [worker]
    depends_on: [ch-01-schema]
    touched_paths:
      - "worker:src/webhooks/**"
      - "worker:Cargo.toml"
    shared_resources:
      - "contract:webhook-event-v1"
    acceptance_criteria:
      - "Retries with jitter up to 5 attempts before dead-lettering"

  - id: ch-03-dlq-api
    title: "Expose DLQ list, inspect, and single/batch replay endpoints"
    target_repos: [api]
    depends_on: [ch-01-schema]
    touched_paths:
      - "api:migrations/**"
      - "api:src/routes/dlq.rs"
      - "api:Cargo.toml"
    shared_resources:
      - "db:migrations"
      - "contract:webhook-event-v1"
    acceptance_criteria:
      - "GET /dlq and POST /dlq/{id}/replay enforce auth and idempotency"
```
The `plan` stage prompt explicitly instructs the Architect Persona to:
- Identify potential concurrency limiters (DB migrations, lockfiles/manifests, generated bindings like `web/src/lib/generated/`, shared route registries, shared test DB/port fixtures, and cross-repo schema contracts).
- Emit `touched_paths` and `shared_resources` for every Change, and add explicit `depends_on` edges whenever two Changes cannot safely merge independently.

#### Layer 2: Deterministic Coordinator Analyzer (`analyze_plan_concurrency`)
Before opening `plan_signoff` (and whenever an operator edits `plan.yaml` inside `plan_signoff`), `factory-engine` runs a pure deterministic analyzer (`crates/factory-engine/src/plan_v2.rs`):

1. **Compute Transitive Reachability & Execution Waves:** Build the DAG's topological waves and identify every unordered pair `(A, B)` of **potentially concurrent Changes** (neither `A` reaches `B` nor `B` reaches `A` in `depends_on`).
2. **Detect 4 Classes of Concurrency Limiters on Concurrent Pairs `(A, B)`:**
   - **`SameRepoPathOverlap` (High Risk):** `A` and `B` target the same repository and have intersecting `touched_paths` globs/prefixes (or both touch high-contention hotspot patterns such as `migrations/**`, `Cargo.lock`, `pnpm-lock.yaml`, `schema.*`, `generated/**`).
   - **`SharedResourceContention` (Medium/High Risk):** `A` and `B` declare the same `shared_resources` token (e.g., `db:migrations`, `fixture:postgres-port`).
   - **`UndeclaredTopologyDependency` (Medium Risk):** `A` targets repo `R1` and `B` targets repo `R2`, `projects/<slug>/topology.yaml` declares a producer/consumer contract edge `R1 -> R2`, yet `B` does not depend on `A` (and `A` touches exported contract paths).
   - **`SameRepoHotspotWithoutPaths` (Advisory):** `A` and `B` target the same repository concurrently under `dependency_dag` with empty `touched_paths` (prompting the Architect or human reviewer to verify they are truly disjoint or serialize them).
3. **Emit `PlanConcurrencyReport`:**
   ```rust
   pub struct PlanConcurrencyFinding {
       pub severity: ConcurrencyFindingSeverity, // Blocker | Warning | Advisory
       pub kind: ConcurrencyFindingKind,
       pub change_ids: Vec<String>,
       pub detail: String,
       pub suggested_action: String, // e.g. "Add `depends_on: [ch-03-dlq-api]` or switch to `stacked`"
   }

   pub struct PlanConcurrencyReport {
       pub waves: Vec<Vec<String>>,
       pub theoretical_max_parallelism: u32,
       pub effective_max_parallelism: u32, // bounded by max_concurrent_changes
       pub findings: Vec<PlanConcurrencyFinding>,
   }
   ```
4. **Surface Directly in `plan_signoff` Gate:**
   - Stored as a pinned JSON artifact (`plan-concurrency-report.json`) and rendered inside the Web UI & `factory-tui` `plan_signoff` modal alongside `plan.md` and `plan.yaml`.
   - Under `concurrency_policy: warn` *(default)*, findings appear clearly so the human can approve as-is, edit `plan.yaml` inline (`allow_plan_edit: true`) to add a `depends_on` edge / lower `max_concurrent_changes`, or click `revise` → `plan` (passing the findings back to the Architect).
   - Under `concurrency_policy: block_on_overlap`, `Blocker` findings prevent `approve` until resolved in `plan.yaml` or explicitly acknowledged.

---

## 6. Phased Delivery & Verification Plan

| Phase | Scope | Acceptance Criteria |
|---|---|---|
| **Phase 1 (M2a): Intake Backlog, API, CLI & MCP** | `ExternalRequirementRef`, `RequirementPriority`, `labels`, `POST/GET/PATCH /api/requirements`, `POST /api/requirements/{id}/start`, `POST /api/requirements/import`, `POST /api/feedback/{id}/promote`, `factory req ...`, `factory mcp` (stdio), lazy outer worktree on `enqueue` | External agent calls `factory_enqueue_requirement` over MCP → item appears in `Queued` backlog with 0 worktrees/0 tokens; duplicate `external_id` is idempotent; human starts Run from Web/TUI/CLI |
| **Phase 2 (M2a): Multi-Node Repo Paths & SQLite Portability** | `Repository.git_url` + `rel_path`, `Node.projects_root` + `node_project_roots` / `node_repo_overrides`, 5-tier resolver in `WorktreeManager`, `factory export` (`bundle` + `sqlite`, `--project`, `--entities`, `--redact-paths`) & `factory import` (`--dry-run`, `--mode`) | Same Project runs on macOS local node + Linux SSH node via `rel_path` and bare `git_url` mirror; partial project export imports cleanly onto a fresh SQLite DB with zero leaked paths or secrets |
| **Phase 3 (M2a): BMAD Concurrency Controls** | `max_concurrent_changes`, `Node.max_concurrent_stages`, `touched_paths` + `shared_resources`, `analyze_plan_concurrency` (`PlanConcurrencyReport`), live `plan.yaml#delivery_override` propagation, Web/TUI `plan_signoff` concurrency panel | 6-Change DAG with `max_concurrent_changes: 2` runs max 2 active harness Changes at once; overlapping migration paths trigger `SameRepoPathOverlap` finding in `plan_signoff` |
| **Phase 4 (M2b): GitHub Issues Tracker** | Extend `plugins/factory-plugin-github/` with `tracker.poll_issues` + optional PR-link sync | Labeled GitHub Issues poll into `Queued` backlog idempotently with `org/repo#N` badge |
| **Phase 5 (M2b/M3): Linear Tracker Plugin** | New `plugins/factory-plugin-linear/` JSON-RPC 2.0 poller | Filtered Linear issues poll into `Queued` backlog with `LIN-NNN` badge and zero vendor code in `crates/factory-*` |

### Compatibility & Migration Safety
- All SQLite schema changes ship as additive migrations (`ALTER TABLE ... ADD COLUMN` + new tables + partial unique index); existing M1 databases upgrade seamlessly without data loss.
- All new `factory-domain` fields use `#[serde(default)]` and regenerate `web/src/lib/generated/` via `ts-rs`.
