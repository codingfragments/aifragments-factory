# Optional Future Workflow Enhancements & Roadmap Ideas

> **Status:** *Optional Future Enhancements — Not Shipped in `v0.1.0`.*
> These methodologies and workflow extensions are intentionally documented as **optional roadmap candidates** so the built-in catalog stays focused on 10 high-signal, non-overlapping playbooks while preserving clean extension paths for M2/M3.

---

## 1. Candidate Methodologies (Optional Future Playbooks)

### 1.1 GitHub Spec Kit (`speckit-constitution-v2`)
- **Methodology:** `Constitution -> Specify -> Clarify -> Plan -> Tasks -> Implement`, anchoring every run to an immutable repository engineering constitution.
- **Why deferred:** Overlaps heavily with [`feature-sdlc-v2`](feature-sdlc-v2.md) and [`openspec-brownfield-v2`](openspec-brownfield-v2.md). Today you already get the "Constitution" pattern by placing non-negotiable standards in `Global` and `Project` memory (`strict_pr` governance) plus `topology.yaml`.
- **Optional future enhancement:** Add a dedicated `constitution_check` stage or validator hook that explicitly verifies `plan.yaml` and diffs against named constitution clauses before `plan_signoff`.

### 1.2 Kiro-Style EARS SDD (`kiro-ears-v2`)
- **Methodology:** `Requirements (EARS syntax) -> Design -> Tasks -> Execute`, expressing every requirement as a deterministic trigger/behavior rule (`WHEN <event> THE SYSTEM SHALL <behavior>`).
- **Why deferred:** Overlaps closely with [`bmad-agile-v2`](bmad-agile-v2.md) and [`superpowers-tdd-v2`](superpowers-tdd-v2.md); teams can already author EARS-formatted `acceptance_criteria` inside `plan.yaml`.
- **Optional future enhancement:** Add structured EARS linting / requirement-ID traceability checking so every `Change` and test report maps 1:1 back to a numbered requirement ID.

### 1.3 Agent OS Standards Packs (`agent-os-standards`)
- **Methodology:** `Org/Stack Standards -> Product Mission/Roadmap -> Spec -> Execute`, maintaining reusable coding-standards libraries shared across projects.
- **Why deferred:** Not a separate workflow state machine—it is a **content packaging pattern** over `aifragments-factory`'s existing `Global -> Project -> Repository -> Task` memory layers.
- **Optional future enhancement:** Ship optional starter memory templates (`factory memory init --pack rust-sveltekit`) to seed `Global` / `Project` standards cleanly into a new Factory Memory Git Repo.

### 1.4 Scheduled Compound Engineering Retro Loop (`compound-audit-v2`)
- **Methodology:** Cross-run retrospective (`Plan -> Work -> Review -> Compound`) that mines *multiple* completed Runs, PR review threads, retries, and model failovers to distill durable engineering rules.
- **Why deferred:** Per-run compounding is already baked into the closing `docs-curator` stage of [`feature-sdlc-v2`](feature-sdlc-v2.md), [`gsd-waves-v2`](gsd-waves-v2.md), [`superpowers-tdd-v2`](superpowers-tdd-v2.md), [`openspec-brownfield-v2`](openspec-brownfield-v2.md), [`ralph-oracle-v2`](ralph-oracle-v2.md), and [`bmad-agile-v2`](bmad-agile-v2.md).
- **Optional future enhancement (M3 Session Insights):** Add a periodic read-only workflow that queries SQLite event/telemetry history across the last N runs and emits batched `WorkflowType` / `Persona` memory proposals to the Awareness Feed.

### 1.5 Multi-Model Council / Tournament Fan-Out (`StageKind::Fanout`)
- **Methodology:** Launch 2–4 competing personas/models *in parallel on the exact same artifact* (e.g., two architects proposing independent designs, or three cross-model reviewers auditing the same PR), followed by a judge/synthesizer stage.
- **Why deferred:** Today `aifragments-factory` supports **sequential cross-model critique** (e.g., `careful-implementer` on Claude followed by `adversarial-reviewer` on GPT/Codex) and **parallel fan-out across distinct `Change`s** (`execution: dependency_dag`). Same-stage parallel competition requires a new `StageKind::Fanout` executor with fan-in artifact synthesis.
- **Optional future enhancement:** Introduce `kind: fanout` with `branches: [{ persona, label }]` and `judge_persona` so high-stakes architecture or security reviews can run parallel multi-model councils.

### 1.6 Persistent Issue-Graph & Swarm Trackers (Beads / Gas Town / Linear / GitHub Issues)
- **Methodology:** Maintain a long-lived dependency graph of small issues spanning weeks or milestones, with an external coordinator continuously dispatching ready issues into isolated workers.
- **Why deferred:** Within a single initiative, `plan.yaml` + `execution: dependency_dag` already handles the task DAG. Bridging external multi-milestone backlogs belongs in **M2 Intake & Plugin SDK** (see [RFC-006](../planning/rfcs/RFC-006-intake-config-portability-bmad-parallelism.md)), strictly outside `crates/factory-*`.
- **Optional future enhancement (M2):** Out-of-process JSON-RPC tracker plugins (`factory-plugins`) + `factory mcp` intake that import external issues/beads into `Queued` Requirements and sync PR/merge outcomes back.

---

## 2. Engine Enhancements That Amplify All Workflows

Several tracked engine follow-ups will further strengthen both the 10 shipped workflows and any future playbooks:

1. **Live `compile_memory_slice_v2` Bundle Wiring:** Connect the already-implemented 6-dimension slice compiler (`factory-memory`) into live stage-bundle assembly in `crates/factory-engine/src/orchestrator.rs`, enforcing per-stage `memory.read` scopes and `task_max_bytes` budgets automatically for GSD, BMAD, Superpowers, and OpenSpec runs.
2. **Automatic v2 Check-Runner & Memory Proposal Ingestion:** Port the automatic Cross-Architecture, Living-Docs, and `memory-proposals.json` ingestion hooks from the legacy M1a path onto Workflow v2 stage completion.
3. **Bounded Parallelism & Hidden-Dependency Detection ([RFC-006](../planning/rfcs/RFC-006-intake-config-portability-bmad-parallelism.md)):** Add `max_concurrent_changes` caps and `analyze_plan_concurrency` pre-signoff conflict/overlap warnings for high-parallelism `gsd-waves-v2`, `ralph-oracle-v2`, and BMAD DAG runs.
4. **User-Editable Persistent Workflow Catalog:** Load custom user/team playbooks from `<memory_root>/workflows/*.yaml` (alongside the 10 built-ins) and expose Workflow CRUD/cloning in `/hub?tab=workflows`, matching Persona CRUD.
5. **Custom Methodology Persona Packs:** Optional starter persona presets (e.g., `bmad-analyst`, `bmad-pm`, `bmad-architect`, `bmad-sm`) for teams that want dedicated models, prompts, and MCP allowlists per BMAD role instead of sharing the 8 protected built-in personas.
