# Workflow: `bmad-agile-v2` (BMAD — Multi-Role Spec & Story Sharding)

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `bmad-agile-v2` |
| **Workflow Family** | `bmad-agile` |
| **Branch Strategy** | `rebase_on_main` (merge mode: `squash`) |
| **Change Execution** | `sequential` (`plan.yaml#changes`, 1 sharded Story = 1 Change) |
| **Human Gates** | **3** (`spec_signoff`, `backlog_signoff`, `pr_signoff`) + head-bound `merge` confirm |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | `8192` bytes (`8 KiB`) |

---

## Short Summary
BMAD multi-role agile handoffs (`Analyst -> PM PRD -> Architect -> SM Story Sharding -> Dev -> QA`).

## Best Use
Ambiguous, high-stakes product initiatives or cross-team epics where PRD, architecture, and story sharding each merit separate rigor and human sign-off.

## Detailed Overview
Structured agile delivery playbook modeled on **BMAD-METHOD**. Separates upstream product and architectural specification from story execution through distinct role phases—**Analyst Brief**, interactive **PM PRD**, **Architecture Spec**, human **Spec Sign-Off**, **Scrum Master Story Sharding** into `plan.yaml`, human **Backlog Sign-Off**, sequential fresh-context **Story Dev** and adversarial **QA** verification per Change, external PR review wait, and a closing retrospective/documentation distillation stage.

> **Personas Out of the Box:** Every stage binds to one of the **8 protected built-in personas** with explicit BMAD role prompts so the playbook runs immediately on a fresh factory install. Teams that want dedicated models, skills, or MCP allowlists per agile role can create custom `bmad-analyst`, `bmad-pm`, `bmad-architect`, and `bmad-sm` personas in `/hub?tab=personas` and reference them in a custom copy of the YAML.

---

## Stage Pipeline

```mermaid
flowchart LR
    Ana["analyst_brief\n(Analyst · staff-explorer)"] --> PM["pm_prd\n(PM · ask/brief/grill)"]
    PM -- re_analyze --> Ana
    PM --> Arch["architect_design\n(Architect · grill)"]
    Arch -- revise_prd --> PM
    Arch --> SpecG{"spec_signoff\n(human: Brief + PRD + Arch)"}
    SpecG -- revise_prd --> PM
    SpecG -- revise_arch --> Arch
    SpecG -- approve --> SM["shard_stories\n(SM -> plan.yaml)"]
    SM --> BackG{"backlog_signoff\n(human, allow_plan_edit)"}
    BackG -- revise --> SM
    BackG -- back_to_spec --> Arch
    BackG -- approve --> Loop

    subgraph Loop["execute_stories (change_loop · sequential)"]
        Dev["implement\n(Dev: Implement Sharded Story · careful-implementer)"] --> QA["test_review\n(QA: Verify Story & Arch Gates · adversarial-reviewer)"]
        QA -- backtrack_implement --> Dev
        QA --> Sign{"pr_signoff\n(human)"}
        Sign -- revise --> Dev
        Sign -- approve --> Push["push_pr\n(release-operator)"]
        Push --> Wait["pr_review_wait\n(wait · pr-sensor)"]
        Wait -- "review/ci feedback" --> Dev
        Wait -- "restack_conflict" --> CR["conflict_resolve\n(careful-implementer)"]
        CR --> MV["merge_verify\n(merge-verifier)"]
        MV -- pass --> QA
        MV -- fail --> CR
        Wait -- "approved_and_green" --> Mrg["merge\n(release-operator, confirm)"]
        Mrg -- conflict --> Int(["$needs_intervention"])
    end

    Loop -- all_merged --> Retro["retro_docs\n(docs-curator)"]
```

---

## Stage Reference

### Outer Stages (Upstream Specification & Sharding)
| Stage ID | Kind | Column | Persona | Key Outputs / Tools | Transitions |
|---|---|---|---|---|---|
| `analyst_brief` | `harness` | `discover` | `staff-explorer` | `project-brief.md` | `pass -> pm_prd` |
| `pm_prd` | `harness` | `discover` | `staff-architect` | `prd.md`, `ask`/`brief`/`grill` | `pass -> architect_design`, `re_analyze -> analyst_brief` |
| `architect_design` | `harness` | `plan` | `staff-architect` | `architecture.md`, `grill` | `pass -> spec_signoff`, `revise_prd -> pm_prd` |
| `spec_signoff` | `human` | `plan` | — | Reviews `project-brief.md`, `prd.md`, `architecture.md` | `approve -> shard_stories`, `revise_prd -> pm_prd`, `revise_arch -> architect_design`, `cancel -> $cancelled` |
| `shard_stories` | `harness` | `plan` | `staff-architect` | `plan.md`, `plan.yaml` (sharded Stories) | `pass -> backlog_signoff` |
| `backlog_signoff` | `human` | `plan` | — | Reviews `plan.md`, `plan.yaml` (`allow_plan_edit: true`) | `approve -> execute_stories`, `revise -> shard_stories`, `back_to_spec -> architect_design`, `cancel -> $cancelled` |
| `execute_stories` | `change_loop` | `implement` | — | `source: plan.yaml#changes`, `sequential` | `all_merged -> retro_docs`, `plan_invalidated -> shard_stories` |
| `retro_docs` | `harness` | `done` | `docs-curator` | `docs-summary.md`, `memory-proposals.json` | `pass -> $completed` |

### Inner Change Loop (`execute_stories`)
| Stage ID | Kind | Column | Persona | Key Outputs / Checks | Transitions |
|---|---|---|---|---|---|
| `implement` *(Dev: Implement Sharded Story)* | `harness` | `implement` | `careful-implementer` | `dev-notes.md`, `in_repo_memory_editable: true` | `pass -> test_review`, `plan_broken -> $replan` |
| `test_review` *(QA: Verify Story & Arch Gates)* | `harness` | `verify` | `adversarial-reviewer` | `tests`, `cross-arch`, `living-docs`, `qa-report.md`, `review.md` | `pass -> pr_signoff`, `backtrack_implement -> implement`, `backtrack_plan -> $replan` |
| `pr_signoff` | `human` | `pr_and_merge` | — | Reviews `dev-notes.md`, `qa-report.md`, `review.md`, `engine-arch-check.json`, `docs-diff.md` | `approve -> push_pr`, `revise -> implement` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `approved_and_green -> merge`, `merged_externally -> $change_done`, `restack_conflict -> conflict_resolve`, feedback -> `implement` |
| `merge` | `harness` | `pr_and_merge` | `release-operator` | `require_human_confirm: true` | `pass -> $change_done`, `conflict -> $needs_intervention` |
| `conflict_resolve` | `harness` | `implement` | `careful-implementer` | `conflict-resolution.md` | `pass -> merge_verify` |
| `merge_verify` | `harness` | `verify` | `merge-verifier` | `merge-verify.md` | `pass -> test_review`, `fail -> conflict_resolve` |

---

## Memory & Compounding
- **Initiative Task Memory:** `project-brief.md`, `prd.md`, `architecture.md`, `plan.yaml`.
- **Change Task Memory:** `dev-notes.md`, `qa-report.md`, `review-comments.json`, `conflict-summary.md`.
- **Compounding:** `retro_docs` synthesizes completed stories and proposes durable `[project, repo, workflow_type, persona]` memory improvements.

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow bmad-agile-v2 \
  --title "Multi-tenant organization workspaces & role permissions" \
  --desc "Define full PRD, system architecture, and sharded stories for tenant isolation across API and Web."
```
