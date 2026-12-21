# Workflow v2 Playbook Catalog — Summary & Index

**aifragments-factory** ships **10 validated, declarative Workflow v2 playbooks** (`5 core playbooks` + `5 methodology playbooks`) out of the box. Every playbook carries three first-class metadata fields—**`summary`**, **`description`**, and **`best_use`**:
- **Workflow selectors & catalog lists** (Web **Start New Requirement** modal, **Factory Hub → Workflows** list cards, and `factory workflow list`) display the short **`summary`** and **`best_use`** guidance.
- **Detail views** (**Factory Hub → Workflows** detail pane and `factory workflow show <id>`) display **`summary`**, **`best_use`**, and the full longer **`description`**.

All 10 workflows map every stage onto the same **7 global Semantic Board Columns** (`intake`, `discover`, `plan`, `implement`, `verify`, `pr_and_merge`, `done`), so heterogeneous playbooks (e.g., `gsd-waves-v2`, `openspec-brownfield-v2`, and `bugfix-fast-v2`) run side-by-side on one Swimlane Kanban board. Every multi-change methodology playbook also closes with a **`docs-curator`** stage (`propose_promotions: [project, repo, workflow_type, persona]`) that emits `docs-summary.md` (or `spec-archive.md` in `openspec-brownfield-v2`) alongside `memory-proposals.json` for review and durable memory ingestion.

---

## 1. Complete Playbook Index (10 Built-In Workflows)

### Core SDLC & Maintenance Playbooks

| Workflow ID | Short Summary | Best Use | Strategy / Execution | Gates |
|---|---|---|---|---|
| **[`feature-sdlc-v2`](feature-sdlc-v2.md)** | Full multi-PR feature pipeline with interactive discovery, human sign-offs, PR review wait, and closing docs. | Standard single- or multi-repo product features needing upfront architectural alignment and sequential rebase-on-main PRs. | `rebase_on_main` · `sequential` | 3 |
| **[`bugfix-fast-v2`](bugfix-fast-v2.md)** | Streamlined bug reproduction, targeted fix, regression test, and PR loop for a single Change. | Urgent production bugs, regressions, and narrow well-scoped defects needing one fast PR. | `rebase_on_main` · singleton | 0 *(head-bound merge confirm)* |
| **[`refactor-stacked-v2`](refactor-stacked-v2.md)** | Stacked multi-PR refactor with squash-safe restacking, `merge-verifier` audits, and strict Cross-Arch checks. | Large multi-PR refactors, module extractions, or cross-repo migrations where stacked PRs keep review velocity high. | `stacked` · `sequential` | 2 |
| **[`research-spike-v2`](research-spike-v2.md)** | Read-only exploration, interactive briefing/grill, and ADR/memory distillation with zero PRs. | Technical spikes, feasibility studies, RFC prep, and architecture investigations before committing to code. | read-only · 0 PRs | 1 |
| **[`doc-sync-v2`](doc-sync-v2.md)** | Focused stale-doc audit, documentation updates, sign-off, and docs-only PR loop. | Documentation refreshes, README/manual catch-up passes, onboarding guide updates, and post-release doc alignment. | `rebase_on_main` · singleton | 1 |

### Methodology Playbooks (GSD, Superpowers/TDD, OpenSpec, Ralph, BMAD)

| Workflow ID | Short Summary | Best Use | Strategy / Execution | Gates |
|---|---|---|---|---|
| **[`gsd-waves-v2`](gsd-waves-v2.md)** | GSD spec-driven parallel waves with discuss-phase, dependency DAG fan-out, and UAT sign-off. | Medium-to-large greenfield features or milestone phases with multiple independent workstreams that benefit from parallel wave execution. | `stacked` · **`dependency_dag`** (`max 3`, overlap-guard) | 2 |
| **[`superpowers-tdd-v2`](superpowers-tdd-v2.md)** | Superpowers brainstorm, strict test-first writer/implementer isolation, and two-stage spec + quality review. | Security-sensitive code, core domain invariants, public APIs, and bug-prone modules where strict TDD and independent two-stage review matter most. | `rebase_on_main` · `sequential` | 2 |
| **[`openspec-brownfield-v2`](openspec-brownfield-v2.md)** | OpenSpec brownfield delta-spec workflow that updates living specs inside PRs and archives truth on merge. | Day-to-day feature evolution in mature production or multi-repo codebases where existing behavior and living documentation must stay accurate. | `rebase_on_main` · `sequential` | 2 |
| **[`ralph-oracle-v2`](ralph-oracle-v2.md)** | Bounded autonomous fresh-context loop iterating against a deterministic test/build oracle with zero inner human gates. | Mechanical migrations, SDK/dependency upgrades, lint or strict-typing sweeps, test backfills, and batch refactors with an unambiguous compiler/test oracle. | `rebase_on_main` · **`dependency_dag`** (`max 4`, overlap-guard) | 1 *(outer plan sign-off only)* |
| **[`bmad-agile-v2`](bmad-agile-v2.md)** | BMAD multi-role agile handoffs (`Analyst -> PM PRD -> Architect -> SM Story Sharding -> Dev -> QA`). | Ambiguous, high-stakes product initiatives or cross-team epics where PRD, architecture, and story sharding each merit separate rigor and human sign-off. | `rebase_on_main` · `sequential` (`max 1`, overlap-guard) | 3 |

> **Legacy Compatibility:** `default-sdlc-v1` remains available as an adapted versionless M1a single-PR 6-stage pipeline for backwards-compatible runs and legacy YAML validation.

---

## 2. Quick Decision Guide — Which Playbook Should I Pick?

- **Ambiguous product epic with unclear requirements & architecture?** → **[`bmad-agile-v2`](bmad-agile-v2.md)**
- **Greenfield feature or milestone phase with parallelizable tasks?** → **[`gsd-waves-v2`](gsd-waves-v2.md)**
- **Evolving a mature brownfield / multi-repo service with existing specs?** → **[`openspec-brownfield-v2`](openspec-brownfield-v2.md)**
- **Security-critical, invariant-heavy, or bug-prone module?** → **[`superpowers-tdd-v2`](superpowers-tdd-v2.md)**
- **Mechanical migration, SDK upgrade, or test backfill with a strict compiler/test oracle?** → **[`ralph-oracle-v2`](ralph-oracle-v2.md)**
- **Standard feature with straightforward sequential PRs?** → **[`feature-sdlc-v2`](feature-sdlc-v2.md)**
- **Large structural refactor across stacked PRs?** → **[`refactor-stacked-v2`](refactor-stacked-v2.md)**
- **Single urgent bugfix?** → **[`bugfix-fast-v2`](bugfix-fast-v2.md)**
- **Exploration / ADR spike with no PRs?** → **[`research-spike-v2`](research-spike-v2.md)**
- **Docs-only refresh?** → **[`doc-sync-v2`](doc-sync-v2.md)**

---

## 3. Inspecting & Launching Workflows (CLI & Web)

### CLI (Fish Shell)
```fish
# List all 10 built-in playbooks with their short summary and best_use guidance
factory workflow list

# Inspect full description, delivery policy, and stage pipeline for one playbook
factory workflow show gsd-waves-v2

# Launch a requirement using any built-in playbook ID or custom .yaml path
factory run start \
  --project my-project \
  --workflow gsd-waves-v2 \
  --title "Implement webhook delivery pipeline" \
  --desc "Add signed webhooks with retries, dead-letter queue, and dashboard view."

# Validate a custom or modified Workflow v2 YAML file completely offline
factory workflow validate ./my-custom-workflow.yaml
```

### Web Mission Control
- **New Requirement & Start Queued Requirement Modals (`/`):** Pick a **Work Type** (`Story`, `Feature`, `Improvement`, `Bug`, `Refactor`, `Spike`, `Docs`) when creating a new requirement (or inspect the stored Work Type badge when starting a queued requirement) to surface the **Recommended** workflow first (followed by **Core Workflows**, **Methodology Playbooks**, and **Custom Workflows**), complete with a compact read-only **Workflow Steps DAG** preview strip showing fan-out concurrency, gates, and PR strategy before launching.
- **Factory Hub (`/hub?tab=workflows`):** Browse workflows grouped into **Core Workflows**, **Methodology Playbooks**, and **Custom Workflows**, inspect any playbook's full interactive compound **Workflow Steps DAG** (left-to-right happy spine, layered `Per-Change Fan-Out · Change (1 PR)` box, muted recovery/conflict sub-lane, `Show all transition labels` toggle, and click-to-inspect step panel including memory slices).

---

## 4. Optional Future Enhancements & Roadmap Ideas

Other popular AI-engineering methodologies and orchestration patterns—including **GitHub Spec Kit**, **Kiro-style EARS SDD**, **Agent OS Standards Packs**, **Scheduled Compound Engineering Retro Loops**, **Parallel Multi-Model Council / Tournament Fan-Out**, and **Persistent Issue-Graph Trackers (Beads / Gas Town / Linear / GitHub Issues)**—are tracked as **optional future roadmap ideas** rather than built-in playbooks today.

See **[Optional Future Workflow Enhancements & Roadmap Ideas](future-roadmap.md)** for full details, why they are deferred, and what engine capabilities unlock them.
