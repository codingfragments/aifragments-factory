# Workflow: `doc-sync-v2`

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `doc-sync-v2` |
| **Workflow Family** | `doc-sync` |
| **Branch Strategy** | `rebase_on_main` (merge mode: `squash`) |
| **Change Execution** | Implicit singleton Change (no explicit `change_loop`) |
| **Human Gates** | 1 (`pr_signoff`) |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | `8192` bytes (`8 KiB`) |

---

## Short Summary
Focused stale-doc audit, documentation updates, sign-off, and docs-only PR loop.

## Best Use
Documentation refreshes, README/manual catch-up passes, onboarding guide updates, and post-release doc alignment.

## Detailed Overview
Lightweight documentation maintenance playbook running as an implicit singleton Change. Audits target repositories for drift against current code and contracts, drafts cohesive documentation updates with `docs-curator`, gathers human sign-off on the diff, and manages the PR through external review wait to merge.

---

## Stage Pipeline

```mermaid
flowchart LR
    Disc["discover\n(staff-explorer)"] --> Doc["doc\n(docs-curator)"]
    Doc --> Sign{"pr_signoff\n(human)"}
    Sign -- revise --> Doc
    Sign -- approve --> Push["push_pr\n(release-operator)"]
    Push --> Wait["pr_review_wait\n(wait · pr-sensor)"]
    Wait -- "review/ci feedback" --> Doc
    Wait -- "merged_externally" --> Done(["$completed"])
```

---

## Stage Reference

| Stage ID | Kind | Column | Persona | Key Outputs | Transitions |
|---|---|---|---|---|---|
| `discover` | `harness` | `discover` | `staff-explorer` | `discovery.md` | `pass -> doc` |
| `doc` | `harness` | `implement` | `docs-curator` | `docs-diff.md` | `pass -> pr_signoff` |
| `pr_signoff` | `human` | `pr_and_merge` | — | Reviews `docs-diff.md` | `approve -> push_pr`, `revise -> doc`, `cancel -> $cancelled` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `merged_externally -> $completed`, feedback -> `doc`, `closed_without_merge -> $needs_intervention` |

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow doc-sync-v2 \
  --title "Sync CLI reference docs with v0.2 flags" \
  --description "Audit docs/quickstart.md and docs/manual.md against current CLI options."
```
