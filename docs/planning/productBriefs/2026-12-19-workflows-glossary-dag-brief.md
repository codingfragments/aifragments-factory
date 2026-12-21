# Product Briefing Record — Workflows, Glossary, Fan-Out & Interactive Steps DAG (#44)

- **Date:** 2026-12-19
- **Briefing ID:** `dwg0iGka1IHfkkZ7SfM5LA`
- **Issue:** `#44` (*Web UI: visualize workflow steps as an interactive DAG*)
- **Status:** Completed — 7/7 decision questions answered, 1 open catch-all question (`Q8`), 1 inline table annotation incorporated.

---

## 1. Canonical Glossary & Work Hierarchy

```mermaid
flowchart LR
    Req["Requirement\n(Inbound Item in Backlog)"] -->|"typed as"| Kind["Work Type\nStory · Feature · Improvement · Bug · Refactor · Spike · Docs"]
    Req -->|"started as"| Run["Run\n(Pinned Workflow YAML)"]
    Run -->|"optional"| Plan["Plan v1..vN\n(plan.yaml decomposition)"]
    Plan -->|"fans out 1..N"| Ch1["Change #1\n1 Worktree -> 1 PR"]
    Plan -->|"fans out 1..N"| Ch2["Change #2\n1 Worktree -> 1 PR"]
    Run -.->|"singleton bug/doc\n(no Plan needed)"| ChS["Single Change\n1 Worktree -> 1 PR"]
```

### Locked Decisions
- **First-class Work Type (`RequirementWorkKind`):** **Add first-class Work Type now** (domain enum + SQLite migration + API/CLI/MCP/Web UI + tracker label inference).
- **Stage Executor Labels in Web UI:** **Plain-English UI labels + YAML IDs in inspector** (`AI Agent`, `Human Gate`, `External Wait`, `Per-Change Fan-Out`, with exact YAML `kind` + `stage.id` in tooltips & click-to-inspect panel).

### Verbatim Operator Inline Annotation (Section 1, Work Type table row)
> *"can we also have feature and improvement here, feature is smaller then a story, usually workflows will try to run it in one change. Imporvement is similar to Bug, it changes the behaviour of a existing functionality but not really fixing a fault. you can call it a \"neutral\" bug"*

### Final 7-Variant `RequirementWorkKind` Taxonomy
| Work Type | Meaning | Typical Fan-Out | Default Recommended Workflow |
|---|---|---|---|
| `story` | Larger product capability / multi-step user story | `1..N Changes` (via `Plan`) | Project default (or `feature-sdlc-v2`) |
| `feature` | Smaller, focused new capability | Usually **1 Change** (1 PR) | `feature-sdlc-v2` |
| `improvement` | *"Neutral bug"* — refining/changing existing behavior without fixing a fault | Usually **1 Change** (1 PR) | `bugfix-fast-v2` |
| `bug` | Defect or regression fix | **1 Change** (1 PR, no Plan) | `bugfix-fast-v2` |
| `refactor` | Structural cleanup / module extraction | `1..N Changes` (stacked PRs) | `refactor-stacked-v2` |
| `spike` | Read-only research / ADR exploration | **0 PRs** | `research-spike-v2` |
| `docs` | Documentation audit & sync | **1 Change** (docs PR) | `doc-sync-v2` |

---

## 2. Preconfigured Workflows: Core vs. Methodology

### Locked Decisions
- **Settings vs. Inbound Presentation:** **Grouped in Hub + Recommended-first on Inbound** — 3 sections in Factory Hub (`Core Workflows`, `Methodology Playbooks`, `Custom`) and `Recommended` at the top of New/Start Requirement modals (driven by `work_kind` & project default), followed by grouped options + mini-DAG preview.
- **RFC-006 Concurrency Defaults on Built-Ins:** **Add safe RFC-006 concurrency defaults to built-ins now** (`gsd-waves-v2`: `max_concurrent_changes: 3, block_on_overlap: true`; `ralph-oracle-v2`: `max_concurrent_changes: 4, block_on_overlap: true`; `bmad-agile-v2`: `max_concurrent_changes: 1, block_on_overlap: true`) and regenerate `web/src/lib/generated/builtin-workflows.json`.

---

## 3. Fan-Out into Multiple Child Tasks (`Changes`)

### Locked Decision
- **Primary UI Noun for Fan-Out Container & Child Pipelines:** **`Change (1 PR)` universally** (matching `plan.yaml#changes`, CLI, and API 1:1).

---

## 4. Visualizing Workflows as an Interactive Compound DAG (`#44`)

### Locked Decisions
- **Backtrack & Recovery Sub-Lane Presentation:** **Happy path on top + muted lower recovery lane + edge-label toggle** (`conflict_resolve -> merge_verify` tucked below the main spine with dashed backtrack arcs, plus a `Show all transition labels` toggle).
- **Initial UI Surfaces:** **Hub Workflows (full interactive) + Requirement modals (compact preview)** — full interactive `WorkflowStepsDag` + Step Inspector in `/hub?tab=workflows`, plus compact preview DAG strip inside New Requirement & Start Queued Requirement modals.

---

## 5. Open / Unresolved Items
- **Q8 (Catch-all wording/custom workflow/visual details):** Left `unresolved` (open for future adjustments).
