# Workflow: `openspec-brownfield-v2` (OpenSpec — Brownfield Delta-Spec & Living Archive)

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `openspec-brownfield-v2` |
| **Workflow Family** | `openspec-brownfield` |
| **Branch Strategy** | `rebase_on_main` (merge mode: `squash`) |
| **Change Execution** | `sequential` (`plan.yaml#changes`) |
| **Human Gates** | 2 (`delta_signoff`, `pr_signoff`) + head-bound `merge` confirm |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | `8192` bytes (`8 KiB`) |

---

## Short Summary
OpenSpec brownfield delta-spec workflow that updates living specs inside PRs and archives truth on merge.

## Best Use
Day-to-day feature evolution in mature production or multi-repo codebases where existing behavior and living documentation must stay accurate.

## Detailed Overview
Brownfield spec-driven workflow modeled on OpenSpec (`Discover Living Specs -> Author Spec Delta -> Human Delta Sign-Off -> Apply Changes with In-Repo Spec Updates -> Archive Spec Delta`). Designed for mature, multi-repo codebases where existing behavior is sacred: every requirement is authored as an explicit `ADDED / MODIFIED / REMOVED` diff against current specs and `topology.yaml` boundaries, applied cleanly across isolated Changes (updating `in_repo_memory_paths` inside each PR), and archived back into durable Factory Memory once merged.

---

## Stage Pipeline

```mermaid
flowchart LR
    Disc["discover_specs\n(staff-explorer)"] --> Delta["author_spec_delta\n(staff-architect: ask/brief/grill)"]
    Delta -- re_discover --> Disc
    Delta --> DS{"delta_signoff\n(human, allow_plan_edit)"}
    DS -- revise --> Delta
    DS -- approve --> Loop

    subgraph Loop["apply_delta (change_loop · sequential)"]
        Imp["implement\n(Implement & Update In-Repo Specs · careful-implementer)"] --> Ver["test_review\n(Verify Delta, Arch & Living Docs · adversarial-reviewer)"]
        Ver -- backtrack_implement --> Imp
        Ver --> Sign{"pr_signoff\n(human)"}
        Sign -- revise --> Imp
        Sign -- approve --> Push["push_pr\n(release-operator)"]
        Push --> Wait["pr_review_wait\n(wait · pr-sensor)"]
        Wait -- "review/ci feedback" --> Imp
        Wait -- "restack_conflict" --> CR["conflict_resolve\n(careful-implementer)"]
        CR --> MV["merge_verify\n(merge-verifier)"]
        MV -- pass --> Ver
        MV -- fail --> CR
        Wait -- "approved_and_green" --> Mrg["merge\n(release-operator, confirm)"]
        Mrg -- conflict --> Int(["$needs_intervention"])
    end

    Loop -- all_merged --> Arch["archive_spec_delta\n(docs-curator -> memory archive)"]
```

---

## Stage Reference

### Outer Stages
| Stage ID | Kind | Column | Persona | Key Outputs / Tools | Transitions |
|---|---|---|---|---|---|
| `discover_specs` | `harness` | `discover` | `staff-explorer` | `current-specs.md` (reads living specs & topology) | `pass -> author_spec_delta` |
| `author_spec_delta` | `harness` | `plan` | `staff-architect` | `spec-delta.md`, `plan.md`, `plan.yaml`, `ask`/`brief`/`grill` | `pass -> delta_signoff`, `re_discover -> discover_specs` |
| `delta_signoff` | `human` | `plan` | — | Reviews `current-specs.md`, `spec-delta.md`, `plan.md`, `plan.yaml` (`allow_plan_edit: true`) | `approve -> apply_delta`, `revise -> author_spec_delta`, `cancel -> $cancelled` |
| `apply_delta` | `change_loop` | `implement` | — | `source: plan.yaml#changes`, `sequential` | `all_merged -> archive_spec_delta`, `plan_invalidated -> author_spec_delta` |
| `archive_spec_delta` | `harness` | `done` | `docs-curator` | `spec-archive.md`, `memory-proposals.json` | `pass -> $completed` |

### Inner Change Loop (`apply_delta`)
| Stage ID | Kind | Column | Persona | Key Outputs / Checks | Transitions |
|---|---|---|---|---|---|
| `implement` *(Implement & Update In-Repo Specs)* | `harness` | `implement` | `careful-implementer` | `impl-notes.md`, `in_repo_memory_editable: true` | `pass -> test_review`, `plan_broken -> $replan` |
| `test_review` *(Verify Delta, Arch & Living Docs)* | `harness` | `verify` | `adversarial-reviewer` | `tests`, `cross-arch`, `living-docs`, `review.md`, `arch-check.json`, `docs-diff.md` | `pass -> pr_signoff`, `backtrack_implement -> implement`, `backtrack_plan -> $replan` |
| `pr_signoff` | `human` | `pr_and_merge` | — | Reviews `spec-delta.md`, `review.md`, `engine-arch-check.json`, `docs-diff.md` | `approve -> push_pr`, `revise -> implement` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `approved_and_green -> merge`, `merged_externally -> $change_done`, `restack_conflict -> conflict_resolve`, feedback -> `implement` |
| `merge` | `harness` | `pr_and_merge` | `release-operator` | `require_human_confirm: true` | `pass -> $change_done`, `conflict -> $needs_intervention` |
| `conflict_resolve` | `harness` | `implement` | `careful-implementer` | `conflict-resolution.md` | `pass -> merge_verify` |
| `merge_verify` | `harness` | `verify` | `merge-verifier` | `merge-verify.md` | `pass -> test_review`, `fail -> conflict_resolve` |

---

## Memory & Compounding
- **Initiative Task Memory:** `current-specs.md`, `spec-delta.md`, `plan.yaml`.
- **Change Task Memory:** `impl-notes.md`, `review-comments.json`, `conflict-summary.md`.
- **Compounding:** `archive_spec_delta` merges the delivered spec delta into canonical `Project` / `Repository` memory proposals alongside `[workflow_type, persona]` lessons.

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow openspec-brownfield-v2 \
  --title "Add soft-delete support to billing invoices" \
  --desc "Preserve existing v1 API responses while introducing archived_at filtering and updating living API specs."
```
