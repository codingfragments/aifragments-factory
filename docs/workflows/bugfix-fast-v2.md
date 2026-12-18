# Workflow: `bugfix-fast-v2`

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `bugfix-fast-v2` |
| **Workflow Family** | `bugfix-fast` |
| **Branch Strategy** | `rebase_on_main` (merge mode: `squash`) |
| **Change Execution** | Implicit singleton Change (no explicit `change_loop`) |
| **Human Gates** | 0 (`merge` still enforces `require_human_confirm: true`) |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | `8192` bytes (`8 KiB`) |

---

## Short Summary
Streamlined bug reproduction, targeted fix, regression test, and PR loop for a single Change.

## Best Use
Urgent production bugs, regressions, and narrow well-scoped defects that need a single fast PR.

## Detailed Overview
Low-ceremony bugfix playbook running as an implicit singleton Change without upfront multi-PR planning or pre-PR gate friction. Reproduces the defect, implements a minimal fix with a regression test, verifies with automated tests and cross-architecture checks, opens the PR, polls external review/CI at zero token cost, and confirms merge against the exact reviewed head SHA.

---

## Stage Pipeline

```mermaid
flowchart LR
    Rep["reproduce\n(staff-explorer)"] --> Imp["implement\n(careful-implementer)"]
    Imp --> TR["test_review\n(adversarial-reviewer)"]
    TR -- backtrack_implement --> Imp
    TR -- pass --> Push["push_pr\n(release-operator)"]
    Push --> Wait["pr_review_wait\n(wait · pr-sensor)"]
    Wait -- "review/ci feedback" --> Imp
    Wait -- "approved_and_green" --> Mrg["merge\n(release-operator, confirm)"]
    Mrg -- conflict --> Imp
    Wait -- "merged_externally" --> Done(["$completed"])
    Mrg -- pass --> Done
```

---

## Stage Reference

| Stage ID | Kind | Column | Persona | Key Outputs / Checks | Transitions |
|---|---|---|---|---|---|
| `reproduce` | `harness` | `discover` | `staff-explorer` | `repro.md` | `pass -> implement` |
| `implement` | `harness` | `implement` | `careful-implementer` | Targeted fix + regression test | `pass -> test_review` |
| `test_review` | `harness` | `verify` | `adversarial-reviewer` | `tests`, `cross-arch`, `test-report.json`, `review.md` | `pass -> push_pr`, `backtrack_implement -> implement` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `approved_and_green -> merge`, `merged_externally -> $completed`, feedback -> `implement`, `closed_without_merge -> $needs_intervention` |
| `merge` | `harness` | `pr_and_merge` | `release-operator` | `require_human_confirm: true`, `merge-result.json` | `pass -> $completed`, `conflict -> implement` |

---

## When *Not* to Use `bugfix-fast-v2`
- If the defect requires architectural changes across multiple PRs or repos, use [`feature-sdlc-v2`](feature-sdlc-v2.md) or [`openspec-brownfield-v2`](openspec-brownfield-v2.md).
- If the bug touches security-critical invariants where you want an independent test author before implementation, use [`superpowers-tdd-v2`](superpowers-tdd-v2.md).

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow bugfix-fast-v2 \
  --title "Fix panic on empty pagination cursor" \
  --description "Reproduce 500 on GET /items?cursor= and add regression test."
```
