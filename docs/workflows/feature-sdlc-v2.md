# Workflow: `feature-sdlc-v2`

> **Back to Catalog:** [Workflow v2 Catalog & Index](README.md)

| Property | Value |
|---|---|
| **Workflow ID** | `feature-sdlc-v2` |
| **Workflow Family** | `feature-sdlc` |
| **Branch Strategy** | `rebase_on_main` (merge mode: `squash`) |
| **Change Execution** | `sequential` (`plan.yaml#changes`) |
| **Human Gates** | 3 (`enqueue`, `plan_signoff`, `pr_signoff`) + head-bound `merge` confirm |
| **External Wait Sensors** | 1 (`pr_review_wait` via `pr-sensor`, 90 s poll) |
| **Task Memory Default** | `8192` bytes (`8 KiB`) |

---

## Short Summary
Full multi-PR feature pipeline with interactive discovery, human sign-offs, PR review wait, and closing docs.

## Best Use
Standard single- or multi-repo product features that benefit from upfront architectural alignment and clean sequential rebase-on-main PRs.

## Detailed Overview
End-to-end feature delivery playbook spanning triage, codebase discovery, interactive architecture discussion (`ask`/`brief`/`grill`), versioned multi-Change planning with human plan sign-off, sequential per-Change implementation, adversarial test/cross-architecture/living-docs verification, pre-PR human approval, zero-token external PR review polling, head-bound merge confirmation, conflict resolution with semantic `merge-verifier` auditing, and closing documentation plus memory distillation.

---

## Stage Pipeline

```mermaid
flowchart LR
    Enq["enqueue\n(human)"] --> Disc["discover\n(staff-explorer)"]
    Disc --> Dsc["discuss\n(staff-architect: ask/brief/grill)"]
    Dsc -- re_discover --> Disc
    Dsc --> Pln["plan\n(staff-architect -> plan.yaml)"]
    Pln --> PS{"plan_signoff\n(human, allow_plan_edit)"}
    PS -- revise --> Pln
    PS -- back_to_discuss --> Dsc
    PS -- approve --> Loop

    subgraph Loop["execute_changes (change_loop · sequential)"]
        Imp["implement\n(careful-implementer)"] --> TR["test_review\n(adversarial-reviewer)"]
        TR -- backtrack_implement --> Imp
        TR --> Sign{"pr_signoff\n(human)"}
        Sign -- revise --> Imp
        Sign -- approve --> Push["push_pr\n(release-operator)"]
        Push --> Wait["pr_review_wait\n(wait · pr-sensor)"]
        Wait -- "review/ci feedback" --> Imp
        Wait -- "restack_conflict" --> CR["conflict_resolve\n(careful-implementer)"]
        CR --> MV["merge_verify\n(merge-verifier)"]
        MV -- pass --> TR
        MV -- fail --> CR
        Wait -- "approved_and_green" --> Mrg["merge\n(release-operator, confirm)"]
        Mrg -- conflict --> CR
    end

    Loop -- all_merged --> Doc["doc\n(docs-curator)"]
```

---

## Stage Reference

### Outer Stages
| Stage ID | Kind | Column | Persona | Key Outputs / Tools | Transitions |
|---|---|---|---|---|---|
| `enqueue` | `human` | `intake` | — | Confirm target repos, priority, overrides | `start -> discover`, `cancel -> $cancelled` |
| `discover` | `harness` | `discover` | `staff-explorer` | `discovery.md` | `pass -> discuss` |
| `discuss` | `harness` | `discover` | `staff-architect` | `decisions.md`, `ask`/`brief`/`grill` (questions batched into as few calls as possible, up to four questions each) | `pass -> plan`, `re_discover -> discover` |
| `plan` | `harness` | `plan` | `staff-architect` | `plan.md`, `plan.yaml` (requires Change 1 to wire a canonical test/smoke command on greenfield/untested repos) | `pass -> plan_signoff` |
| `plan_signoff` | `human` | `plan` | — | Reviews `plan.md`, `plan.yaml` (`allow_plan_edit: true`) | `approve -> execute_changes`, `revise -> plan`, `back_to_discuss -> discuss`, `cancel -> $cancelled` |
| `execute_changes` | `change_loop` | `implement` | — | `source: plan.yaml#changes`, `sequential` | `all_merged -> doc`, `plan_invalidated -> plan` |
| `doc` | `harness` | `done` | `docs-curator` | `docs-summary.md`, `memory-proposals.json` | `pass -> $completed` |

### Inner Change Loop (`execute_changes`)
| Stage ID | Kind | Column | Persona | Key Outputs / Checks | Transitions |
|---|---|---|---|---|---|
| `implement` | `harness` | `implement` | `careful-implementer` | `check-output.txt`, `evidence-manifest.json` (plus conditional `install-log.txt` when manifests/lockfiles change, `smoke-report.md` for UI Changes), `in_repo_memory_editable: true` | `pass -> test_review`, `plan_broken -> $replan` |
| `test_review` | `harness` | `verify` | `adversarial-reviewer` *(or `test-verifier` on clean `post_restack_verify`)* | `verification-report.md`, `arch-check.json`; reuses fresh deterministic check logs (`change.evidence`), independently verifies behavioral/UI edge cases, delta-diffs on remediation cycles | `pass -> pr_signoff`, `backtrack_implement -> implement`, `backtrack_plan -> $replan` |
| `pr_signoff` | `human` | `pr_and_merge` | — | Reviews `review.md`, `engine-arch-check.json`, `docs-diff.md` | `approve -> push_pr`, `revise -> implement` |
| `push_pr` | `harness` | `pr_and_merge` | `release-operator` | `pr-result.json` | `pass -> pr_review_wait` |
| `pr_review_wait` | `wait` | `pr_and_merge` | — | `pr-sensor` (90 s) | `approved_and_green -> merge`, `merged_externally -> $change_done`, feedback -> `implement`, `restack_conflict -> conflict_resolve` |
| `merge` | `harness` | `pr_and_merge` | `release-operator` | `require_human_confirm: true`, `merge-result.json` | `pass -> $change_done`, `conflict -> conflict_resolve` |
| `conflict_resolve` | `harness` | `implement` | `careful-implementer` | `conflict-resolution.md` | `pass -> merge_verify` |
| `merge_verify` | `harness` | `verify` | `merge-verifier` | `merge-verify.md` | `pass -> test_review`, `fail -> conflict_resolve` |

---

## Evidence-Based & Tiered Verification (v2 playbook behavior)

To keep `test_review` fast and economical without sacrificing bug-catching rigor, the playbook
draws a strict boundary between **deterministic command logs** and **adversarial behavioral
verification**, and tiers clean-rebase re-verifies:

- **`plan` scaffolds a reusable test/smoke harness:** for greenfield or untested repositories,
  Change 1 must wire a single canonical verification command (e.g. `pnpm test` / `pnpm smoke`)
  that subsequent Changes extend instead of reinventing throwaway `/tmp` scripts.
- **`implement` produces clean-worktree machine evidence AFTER all edits:** self-audits the diff
  against every declared project-scope memory invariant, fixes violations, and commits cleanly
  first; only then runs batched build/lint/test commands and saves raw output as
  `check-output.txt`, summarized with per-repo `HEAD` SHA(s) and clean-worktree confirmation in
  `evidence-manifest.json` (task memory `change.evidence`). A fresh-clone dependency install smoke
  (`install-log.txt`) runs **only when dependency manifests or lockfiles changed**. For UI-facing
  Changes, runs one headless browser smoke pass (textual `smoke-report.md` with screenshot paths
  as plain strings).
- **`test_review` reuses deterministic logs ONLY on clean matching worktrees, and never
  rubber-stamps prose claims:** when every affected repository worktree is clean
  (`git status --porcelain` empty), matches the per-repo `HEAD` SHA(s) in `evidence-manifest.json`,
  and `check-output.txt` (plus `install-log.txt` if lockfiles changed) is clean, the reviewer skips
  re-running static/build commands — otherwise it re-runs them directly. It **always**
  independently verifies logic edge cases, declared memory invariants, state round-trips,
  cross-architecture boundaries, and UI layout/geometry/touch behavior.
- **Baseline-gated remediation delta-diff & concise policy-safe outputs:** when a completed prior
  `verification-report.md` exists with a verified baseline SHA and open blockers, `test_review`
  reviews the remediation delta and full modified files since that baseline, re-verifies prior
  blockers, and applies the same clean-worktree evidence-reuse rule without re-auditing untouched
  files (if no completed baseline exists, such as a crash retry or post-conflict review, it runs a
  full review). Outputs are trimmed to concise `verification-report.md` + concise
  `arch-check.json` (`{"verdict":"pass","violations":[]}` when clean, preserving ALL identified
  architectural violations including inferred advisories for `strict_arch_blocking`, with terse
  one-sentence summaries; unused `test-report.json` removed).
- **Tiered `post_restack_verify` (`restack_verifier_persona: test-verifier`):** when stacked PRs
  rebase **Git-cleanly** with `verify_after_restack: true`, the coordinator runs `test-verifier`
  scoped to compile/lint/test and parent-interaction regressions rather than repeating a full
  adversarial audit. (Any rebase conflict still routes through `conflict_resolve` ->
  `merge_verify` -> full `adversarial-reviewer`.)
- **`discuss` batches interactivity:** clarifying questions are batched into as few `factory_ask`
  calls as possible (up to four questions per call, per the worker bridge contract) unless a
  genuinely new fork emerges from the answers.
- **`doc` compounds reusable verification commands & tool paths:** `docs-curator` proposes
  discovered test commands and local tool/browser paths into Repo/Project Memory so future runs
  skip environment rediscovery.

## Ask-Gate Timeout (`ask_gate_timeout_secs`)

Optional per-Run parameter (Int, **default `0` = disabled**; none of the shipped presets enable
it). When set to `> 0` at the workflow level (custom presets or Run-start params) or as a Project
default (`workflow_param_defaults_json`), pending `ask` gates auto-resolve after this many seconds
without an operator answer. The timeout reply follows the canonical ask-answer shape with an
explicit per-question instruction: *"no operator answer within the window — proceed with the
recommended defaults and record the assumption in `decisions.md`"* — plus a `timeout: true`
marker for audit.

- Recommended value when enabled: **`86400` (24 hours)** — covers a full workday absence or
  overnight without cutting off an operator who will answer by morning.
- Applies to **`ask` gates only**; `brief` and `grill` gates stay unbounded by design.
- Attempts parked in `PausedForTakeover` (Human Takeover) are never auto-resolved — pending
  takeover events are drained before every timeout decision, so a takeover written while the
  daemon was offline still freezes the sweep, and human agency always wins.

---

## Memory & Compounding
- **Initiative Task Memory:** `discovery.md`, `decisions.md`, `plan.yaml`.
- **Change Task Memory:** `impl-notes.md`, `evidence-manifest.json`, `review-comments.json`, `conflict-summary.md`.
- **Compounding:** Closing `doc` stage runs `docs-curator` with `propose_promotions: [project, repo, workflow_type, persona]` and `in_repo_memory_editable: false`.

---

## How to Run (Fish Shell)
```fish
factory run start \
  --project my-project \
  --workflow feature-sdlc-v2 \
  --title "Add idempotency keys across API and SDK" \
  --desc "Support Idempotency-Key header end-to-end with replay-safe storage."
```
