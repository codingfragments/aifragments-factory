//! Workflow v2 declarative YAML parser, versionless M1a v1 adapter, Kahn cycle-bound
//! validator, and built-in 10-playbook catalog (RFC-004 §4 + methodology playbooks).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use factory_domain::*;

use crate::dag::parse_and_validate_workflow as parse_v1_workflow;
use crate::error::{EngineError, EngineResult};

pub const FEATURE_SDLC_V2_YAML: &str = r#"id: feature-sdlc-v2
version: 2
workflow_family: feature-sdlc
summary: Full multi-PR feature pipeline with interactive discovery, human sign-offs, PR review wait, and closing docs.
description: >-
  End-to-end feature delivery playbook spanning triage, codebase discovery, interactive architecture discussion
  (ask/brief/grill), versioned multi-Change planning with human plan sign-off, sequential per-Change implementation,
  adversarial test/cross-architecture/living-docs verification, pre-PR human approval, zero-token external PR review
  polling, head-bound merge confirmation, conflict resolution with semantic merge-verifier auditing, and closing
  documentation plus memory distillation.
best_use: Standard single- or multi-repo product features that benefit from upfront architectural alignment and clean sequential rebase-on-main PRs.
parameters:
  delivery_mode:
    type: enum
    label: Delivery Mode
    description: Override how each repository delivers verified Changes (auto detects git remote & PR plugin).
    options: [auto, remote_pr, local_merge, local_branch]
    default: auto
    binds: delivery_mode
  branch_strategy:
    type: enum
    label: Branch Strategy
    description: Rebase each Change on main sequentially, or stack Change N+1 immediately after Change N opens its PR.
    options: [rebase_on_main, stacked]
    default: rebase_on_main
    binds: branch_strategy
  merge_mode:
    type: enum
    label: Merge Mode
    description: Git integration strategy used when merging PRs or local branches.
    options: [squash, merge, rebase]
    default: squash
    binds: merge_mode
  auto_push_pr:
    type: bool
    label: Auto-push PR (skip Pre-PR Sign-Off gate)
    description: When true, skips the human pr_signoff gate after test_review passes.
    default: false
  ask_gate_timeout_secs:
    type: int
    label: Ask-Gate Timeout (seconds, 0 = off)
    description: >-
      When greater than 0, interactive `ask` gates auto-resolve after this many seconds without an
      operator answer, telling the stage persona no answer arrived and to proceed with its
      recommended defaults while recording the assumption in `decisions.md`. 0 disables the timeout
      (default). Recommended value when enabled: 86400 (24 hours).
    default: 0
  skip_plan_signoff:
    type: bool
    label: Skip Plan Sign-Off gate
    description: When true, starts Change execution immediately after plan generation without waiting for human sign-off.
    default: false
  restack_timing:
    type: enum
    label: Stacked Restack Timing
    description: Rebase child PRs only after parent merges, or eagerly whenever a parent PR pushes a review fix.
    options: [on_parent_merge, eager]
    default: on_parent_merge
    binds: restack_timing
  verify_after_restack:
    type: bool
    label: Re-verify child PR locally after clean restack
    description: Run local test_review on a stacked child PR after a Git-clean rebase to catch semantic breakages even without remote CI.
    default: false
    binds: verify_after_restack
  auto_merge_when_green:
    type: bool
    label: Auto-merge stack when green
    description: Opt-in parent->child auto-merge once CI checks and approval policy pass; pauses immediately on conflict, review comment, or Human Takeover.
    default: false
    binds: auto_merge_when_green
presets:
  wait-per-pr:
    label: Conservative (Wait for Merge)
    description: Rebase each Change on main, confirm pre-PR signoff, and wait for merge before starting the next Change.
    values:
      branch_strategy: rebase_on_main
      auto_push_pr: false
      restack_timing: on_parent_merge
      verify_after_restack: false
      auto_merge_when_green: false
  autopush-stacked:
    label: Autopush & Stack Changes
    description: Skip pre-PR signoff, stack Change N+1 immediately after push_pr, eagerly restack children on review fixes, and re-verify locally after restack.
    values:
      branch_strategy: stacked
      auto_push_pr: true
      restack_timing: eager
      verify_after_restack: true
      auto_merge_when_green: false
  local-merge:
    label: Local Only (Merge to Default Branch)
    description: Run locally without GitHub and merge verified Changes straight into the local default branch.
    values:
      delivery_mode: local_merge
      auto_push_pr: true
  local-branch:
    label: Local Only (Keep Verified Branch)
    description: Run locally without GitHub and keep verified Change branches ready without modifying default_branch.
    values:
      delivery_mode: local_branch
      auto_push_pr: true
memory_defaults:
  task_max_bytes: 8192
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 3
  stacked:
    start_next_after: push_pr
    restack_timing: on_parent_merge
    retarget_base: true
    push_mode: force_with_lease_expected_sha
    restack_verifier_persona: test-verifier
  rebase_on_main:
    auto_rebase_before_pr: true
    auto_rebase_on_main_drift: on_merge
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
task_memory:
  initiative:
    - { key: discovery_notes, file: discovery.md }
    - { key: decisions, file: decisions.md }
    - { key: plan_spec, file: plan.yaml }
  change:
    - { key: impl_notes, file: impl-notes.md }
    - { key: evidence, file: evidence-manifest.json }
    - { key: review_comments, file: review-comments.json }
    - { key: conflict_summary, file: conflict-summary.md }
stages:
  - id: enqueue
    label: "Triage & Enqueue"
    kind: human
    board_column: intake
    max_cycles: 1
    prompt: "Confirm target repos, priority, and delivery overrides before spending tokens."
    transitions:
      start: discover
      cancel: $cancelled
  - id: discover
    label: "Codebase Discovery"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    instructions: >-
      Map affected repositories, key files, existing patterns, and technical constraints concisely.
      Batch file reads; ask clarifying questions only for genuine blockers. Emit `discovery.md` and
      finish promptly.
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 6144 }
        - { scope: persona, max_bytes: 6144 }
      write: [task.initiative.discovery_notes]
    outputs: [discovery.md]
    transitions:
      pass: discuss
  - id: discuss
    label: "Architecture Discussion"
    kind: harness
    board_column: discover
    persona: staff-architect
    max_retries: 3
    interactive_tools: [ask, brief, grill]
    instructions: >-
      Resolve architectural trade-offs and ambiguous requirements with the operator using `factory_ask`,
      `factory_brief`, or `factory_grill` when genuine forks exist. Skip interactive gates if scope is
      already crystal clear. Batch clarifying questions into as few `factory_ask` calls as possible
      (up to four questions per call); only re-engage interactively when a genuinely new fork
      emerges from the operator's answers. Emit `decisions.md` capturing locked decisions and non-goals.
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 8192 }
        - { scope: task, keys: [initiative.discovery_notes], max_bytes: 8192 }
      write: [task.initiative.decisions]
    outputs: [decisions.md]
    transitions:
      pass: plan
      re_discover: discover
  - id: plan
    label: "Multi-Change Planning"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 4
    instructions: >-
      Decompose the work into small, clean, independently reviewable Changes with accurate `depends_on`
      and `acceptance_criteria`. For greenfield projects or repositories without an existing automated
      test/smoke command, require Change 1 to wire a canonical reusable verification command (e.g.
      `pnpm test` or `pnpm smoke`) that subsequent Changes extend instead of creating throwaway `/tmp`
      scripts. Emit both a concise narrative `plan.md` and strictly schema-valid `plan.yaml` via
      `factory_emit_artifact`.
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 6144 }
        - { scope: task, keys: [initiative.discovery_notes, initiative.decisions], max_bytes: 12288 }
      write: [task.initiative.plan_spec]
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    label: "Plan Sign-Off"
    kind: human
    board_column: plan
    when: "param.skip_plan_signoff == false"
    max_cycles: 4
    review_artifacts: [plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: execute_changes
      revise: plan
      back_to_discuss: discuss
      cancel: $cancelled
  - id: execute_changes
    label: "Change Delivery Loop"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: sequential
    transitions:
      all_merged: doc
      plan_invalidated: plan
    stages:
      - id: implement
        label: "Implement Change"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 4
        instructions: >-
          Implement strictly the current Change's scope in the isolated worktree following project and
          repository memory rules. If remediating prior review or PR feedback, call `factory_get_feedback`
          and `factory_read_artifact` first so every blocker is addressed cleanly. Before running final
          verification, self-audit the diff against every declared project-scope memory invariant
          (naming, test-id, and convention rules), fix any violations, and commit cleanly so every
          affected repository worktree is clean (`git status --porcelain` empty). THEN run final
          build, lint, and targeted tests in batched commands, saving their raw command output as
          `check-output.txt`; ONLY when dependency manifests or lockfiles changed (e.g. `package.json`,
          `pnpm-lock.yaml`, `Cargo.toml`/`Cargo.lock`), also run a fresh-clone dependency install smoke
          and save `install-log.txt`. For UI-facing Changes, run one headless browser smoke pass
          covering the touched flows (extending the repo's reusable smoke script when present) and
          record observed behavior in a textual `smoke-report.md` (screenshot paths as plain strings).
          Emit `evidence-manifest.json` AFTER all edits recording each affected repository's `HEAD`
          SHA, clean-worktree confirmation, and each emitted evidence artifact (path, command, exit
          status) so verification can reuse deterministic check logs safely.
        memory:
          read:
            - { scope: global, max_bytes: 6144 }
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.plan_spec, change.review_comments], max_bytes: 12288 }
          write: [task.change.impl_notes, task.change.evidence]
          in_repo_memory_editable: true
        outputs: [check-output.txt, evidence-manifest.json]
        transitions:
          pass: test_review
          plan_broken: $replan
      - id: test_review
        label: "Test, Review & Arch Check"
        kind: harness
        board_column: verify
        persona: adversarial-reviewer
        max_retries: 4
        checks: [tests, cross-arch, living-docs]
        instructions: >-
          Read `evidence-manifest.json` (task memory `change.evidence`) via `factory_read_artifact`.
          Skip re-running deterministic static/build/install commands ONLY when every affected
          repository worktree is clean (`git status --porcelain` empty), matches the per-repo `HEAD`
          SHA recorded in `evidence-manifest.json`, and `check-output.txt` (plus `install-log.txt` if
          manifests/lockfiles changed) is clean; whenever any repo is dirty, any SHA differs, or
          evidence is missing/suspect, re-run the affected commands directly. NEVER rubber-stamp prose
          runtime claims (`smoke-report.md`): independently verify logic edge cases, declared
          project/repo memory invariants, data round-trips, cross-architecture boundaries, and UI
          layout/geometry/touch behavior against the acceptance criteria. On remediation cycles where
          a completed prior `verification-report.md` exists with a verified baseline SHA and open
          blockers, read it via `factory_read_artifact`, review the remediation delta and full
          modified files since that baseline, re-verify every prior open blocker, and apply the same
          clean-worktree evidence-reuse rule without re-auditing untouched files; if no completed
          prior baseline exists (e.g. crash retry or post-conflict review), perform a full Change
          review. Keep `verification-report.md` concise (verdict, baseline SHA(s), 1-line-per-check
          table, blockers with exact `file:line` + fix, 1-line advisories; cumulative across cycles).
          Keep `arch-check.json` concise without dropping policy-relevant findings: emit
          `{"verdict":"pass","violations":[]}` when clean, and whenever architectural violations exist
          include ALL identified violations (hard blockers, declared-rule violations, and inferred
          architectural advisories) with their `severity` and `origin`, keeping `summary` and
          `suggested_fix` to one terse sentence each. Do not emit `memory-proposals.json` in this
          stage.
        memory:
          read:
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.plan_spec, change.impl_notes, change.evidence], max_bytes: 10240 }
        outputs: [verification-report.md, arch-check.json]
        transitions:
          pass: pr_signoff
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: pr_signoff
        label: "Pre-PR Sign-Off"
        kind: human
        board_column: pr_and_merge
        when: "param.auto_push_pr == false"
        max_cycles: 5
        review_artifacts: [verification-report.md, engine-arch-check.json, docs-check.json]
        transitions:
          approve: push_pr
          revise: implement
      - id: push_pr
        label: "Push & Open/Update PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        instructions: >-
          Verify clean git status, push the Change branch, open or update the Pull Request with a
          concise summary, emit strictly schema-valid `pr-result.json`, and complete immediately.
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        label: "PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 90
          config: {}
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve
          closed_without_merge: $needs_intervention
          approved_and_green: merge
          merged_externally: $change_done
      - id: merge
        label: "Automated Merge"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        memory:
          read:
            - { scope: repo, max_bytes: 6144 }
            - { scope: persona, max_bytes: 4096 }
            - { scope: task, keys: [initiative.plan_spec], max_bytes: 8192 }
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: conflict_resolve
      - id: conflict_resolve
        label: "Resolve Rebase Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        memory:
          read:
            - { scope: repo, max_bytes: 8192 }
            - { scope: task, keys: [initiative.plan_spec, change.conflict_summary], max_bytes: 12288 }
        outputs: [conflict-resolution.md]
        transitions:
          pass: merge_verify
      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        memory:
          read:
            - { scope: repo, max_bytes: 8192 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.plan_spec, change.conflict_summary], max_bytes: 12288 }
        outputs: [merge-verify.md]
        transitions:
          pass: test_review
          fail: conflict_resolve
  - id: doc
    label: "Closing Docs & Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    instructions: >-
      Synthesize merged Change outcomes into `docs-summary.md` and emit high-signal durable
      `memory-proposals.json` (conventions, architecture invariants, recurring pitfalls, and any
      reusable verification commands or local tool/browser paths discovered during the run so future
      stories do not rediscover them). Never edit repository files outside an open Change PR.
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.plan_spec, initiative.decisions], max_bytes: 12288 }
      propose_promotions: [project, repo, workflow_type, persona]
      in_repo_memory_editable: false
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const BUGFIX_FAST_V2_YAML: &str = r#"id: bugfix-fast-v2
version: 2
workflow_family: bugfix-fast
summary: Streamlined bug reproduction, targeted fix, regression test, and PR loop for a single Change.
description: >-
  Low-ceremony bugfix playbook running as an implicit singleton Change without upfront multi-PR planning or pre-PR
  gate friction. Reproduces the defect, implements a minimal fix with a regression test, verifies with automated tests
  and cross-architecture checks, opens the PR, polls external review/CI at zero token cost, and confirms merge against
  the exact reviewed head SHA.
best_use: Urgent production bugs, regressions, and narrow well-scoped defects that need a single fast PR.
parameters:
  delivery_mode:
    type: enum
    label: Delivery Mode
    description: Override how each repository delivers the verified fix (auto detects git remote & PR plugin).
    options: [auto, remote_pr, local_merge, local_branch]
    default: auto
    binds: delivery_mode
  merge_mode:
    type: enum
    label: Merge Mode
    description: Git integration strategy used when merging the fix.
    options: [squash, merge, rebase]
    default: squash
    binds: merge_mode
  auto_merge_when_green:
    type: bool
    label: Auto-merge when green
    description: Opt-in automatic merge once CI checks and approval policy pass (pauses on review comment, failure, or Human Takeover).
    default: false
    binds: auto_merge_when_green
presets:
  remote-pr:
    label: Remote PR (Standard)
    description: Open a PR via the configured PR plugin and wait for review/CI.
    values:
      delivery_mode: remote_pr
  local-merge:
    label: Local Only (Merge to Default Branch)
    description: Verify locally and merge directly into the local default branch without GitHub.
    values:
      delivery_mode: local_merge
  local-branch:
    label: Local Only (Keep Verified Branch)
    description: Keep the verified bugfix branch locally without modifying default_branch.
    values:
      delivery_mode: local_branch
stages:
  - id: reproduce
    label: "Reproduce Bug"
    kind: harness
    board_column: discover
    persona: test-verifier
    max_retries: 2
    instructions: >-
      Reproduce the reported defect with a minimal failing test or deterministic command and capture
      exact root cause + file/line evidence in `repro.md`.
    outputs: [repro.md]
    transitions:
      pass: implement
  - id: implement
    label: "Fix & Regression Test"
    kind: harness
    board_column: implement
    persona: careful-implementer
    max_retries: 4
    instructions: >-
      Implement the minimal root-cause fix plus a regression test verifying the reproduction passes.
    transitions:
      pass: test_review
  - id: test_review
    label: "Verify Fix"
    kind: harness
    board_column: verify
    persona: adversarial-reviewer
    max_retries: 3
    checks: [tests, cross-arch]
    instructions: >-
      Verify the regression test and full suite pass, audit the fix for edge cases, and emit
      cumulative `verification-report.md` plus `test-report.json`.
    memory:
      read:
        - { scope: project, max_bytes: 8192 }
        - { scope: repo, max_bytes: 8192 }
    outputs: [verification-report.md, test-report.json]
    transitions:
      pass: push_pr
      backtrack_implement: implement
  - id: push_pr
    label: "Push & Open PR"
    kind: harness
    board_column: pr_and_merge
    persona: release-operator
    max_retries: 2
    outputs: [pr-result.json]
    transitions:
      pass: pr_review_wait
  - id: pr_review_wait
    label: "PR Awaiting Review"
    kind: wait
    board_column: pr_and_merge
    max_cycles: 5
    sensor:
      plugin: pr-sensor
      poll_interval_secs: 90
      config: {}
    transitions:
      review_comment: implement
      changes_requested: implement
      ci_failed: implement
      closed_without_merge: $needs_intervention
      approved_and_green: merge
      merged_externally: $completed
  - id: merge
    label: "Merge PR"
    kind: harness
    board_column: pr_and_merge
    persona: release-operator
    max_retries: 2
    require_human_confirm: true
    outputs: [merge-result.json]
    transitions:
      pass: $completed
      conflict: implement
"#;

pub const REFACTOR_STACKED_V2_YAML: &str = r#"id: refactor-stacked-v2
version: 2
workflow_family: refactor-stacked
summary: Stacked multi-PR refactor with squash-safe restacking, merge-verifier audits, and strict Cross-Arch checks.
description: >-
  Architecture-focused refactoring playbook that decomposes large structural changes into a linear stack of small,
  reviewable PRs. Each Change branches off its predecessor immediately after push_pr so human reviews stay unblocked;
  when a parent squash-merges into main, the coordinator automatically runs squash-safe rebase --onto, retargets the
  child PR base, and routes any conflicts through careful-implementer followed by semantic merge-verifier auditing.
best_use: Large multi-PR refactors, module extractions, or cross-repo migrations where stacked PRs keep human review velocity high.
delivery:
  branch_strategy: stacked
  on_plan_invalidated: auto_replan_v2
  max_plan_revisions: 3
  stacked:
    restack_verifier_persona: test-verifier
stages:
  - id: discover
    label: "Refactor Discovery"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    outputs: [discovery.md]
    transitions:
      pass: plan
  - id: plan
    label: "Stacked Refactor Plan"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 4
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    label: "Plan Sign-Off"
    kind: human
    board_column: plan
    max_cycles: 4
    review_artifacts: [plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: execute_changes
      revise: plan
      cancel: $cancelled
  - id: execute_changes
    label: "Stacked Changes"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: sequential
    transitions:
      all_merged: doc
      plan_invalidated: plan
    stages:
      - id: implement
        label: "Implement Stacked Change"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 4
        transitions:
          pass: test_review
          plan_broken: $replan
      - id: test_review
        label: "Verify & Strict Cross-Arch"
        kind: harness
        board_column: verify
        persona: adversarial-reviewer
        max_retries: 4
        checks: [tests, cross-arch, living-docs]
        instructions: >-
          Verify tests, strict cross-architecture boundaries, and refactor safety against project/repo
          conventions; emit a concise cumulative `verification-report.md` preserving prior-cycle
          findings and a minimal `arch-check.json` (`{"verdict":"pass","violations":[]}` when clean).
        memory:
          read:
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
        outputs: [verification-report.md, arch-check.json]
        transitions:
          pass: pr_signoff
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: pr_signoff
        label: "Pre-PR Sign-Off"
        kind: human
        board_column: pr_and_merge
        max_cycles: 5
        review_artifacts: [verification-report.md, engine-arch-check.json, merge-verify.md]
        transitions:
          approve: push_pr
          revise: implement
      - id: push_pr
        label: "Push Stacked PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        label: "PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 90
          config: {}
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve
          closed_without_merge: $needs_intervention
          approved_and_green: merge
          merged_externally: $change_done
      - id: merge
        label: "Merge Eligible PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: conflict_resolve
      - id: conflict_resolve
        label: "Resolve Restack Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        transitions:
          pass: merge_verify
      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        outputs: [merge-verify.md]
        transitions:
          pass: test_review
          fail: conflict_resolve
  - id: doc
    label: "Closing Docs & Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const RESEARCH_SPIKE_V2_YAML: &str = r#"id: research-spike-v2
version: 2
workflow_family: research-spike
summary: Read-only exploration, interactive briefing/grill, and ADR/memory distillation with zero PRs.
description: >-
  Time-bounded technical investigation playbook that explores repositories, synthesizes trade-offs via interactive
  ask/brief/grill gates, seeks human sign-off on recorded decisions, and distills findings into durable ADRs and
  Factory Memory proposals without creating branches or pull requests.
best_use: Technical spikes, feasibility studies, RFC prep, and architecture investigations before committing to code changes.
stages:
  - id: discover
    label: "Explore & Prototype"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    outputs: [discovery.md]
    transitions:
      pass: discuss
  - id: discuss
    label: "Interactive Briefing & Grill"
    kind: harness
    board_column: discover
    persona: spec-analyst
    max_retries: 3
    interactive_tools: [ask, brief, grill]
    instructions: >-
      Synthesize research findings into structured options, trade-offs, and open risks via
      `factory_brief`/`factory_grill`, then record locked conclusions in `decisions.md`.
    outputs: [decisions.md]
    transitions:
      pass: brief_signoff
      re_discover: discover
  - id: brief_signoff
    label: "Spike Sign-Off"
    kind: human
    board_column: plan
    max_cycles: 3
    review_artifacts: [discovery.md, decisions.md]
    transitions:
      approve: doc
      revise: discuss
      cancel: $cancelled
  - id: doc
    label: "Distill ADR & Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const DOC_SYNC_V2_YAML: &str = r#"id: doc-sync-v2
version: 2
workflow_family: doc-sync
summary: Focused stale-doc audit, documentation updates, sign-off, and docs-only PR loop.
description: >-
  Lightweight documentation maintenance playbook running as an implicit singleton Change. Audits target repositories
  for drift against current code and contracts, drafts cohesive documentation updates with docs-curator, gathers human
  sign-off on the diff, and manages the PR through external review wait to merge.
best_use: Documentation refreshes, README/manual catch-up passes, onboarding guide updates, and post-release doc alignment.
stages:
  - id: discover
    label: "Audit Stale Docs"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    outputs: [discovery.md]
    transitions:
      pass: doc
  - id: doc
    label: "Draft Documentation Updates"
    kind: harness
    board_column: implement
    persona: docs-curator
    max_retries: 3
    outputs: [docs-diff.md]
    transitions:
      pass: pr_signoff
  - id: pr_signoff
    label: "Docs Sign-Off"
    kind: human
    board_column: pr_and_merge
    max_cycles: 3
    review_artifacts: [docs-diff.md]
    transitions:
      approve: push_pr
      revise: doc
      cancel: $cancelled
  - id: push_pr
    label: "Open Docs PR"
    kind: harness
    board_column: pr_and_merge
    persona: release-operator
    max_retries: 2
    outputs: [pr-result.json]
    transitions:
      pass: pr_review_wait
  - id: pr_review_wait
    label: "Docs PR Awaiting Review"
    kind: wait
    board_column: pr_and_merge
    max_cycles: 5
    sensor:
      plugin: pr-sensor
      poll_interval_secs: 90
      config: {}
    transitions:
      review_comment: doc
      changes_requested: doc
      ci_failed: doc
      closed_without_merge: $needs_intervention
      merged_externally: $completed
"#;

pub const GSD_WAVES_V2_YAML: &str = r#"id: gsd-waves-v2
version: 2
workflow_family: gsd-waves
summary: GSD spec-driven parallel waves with discuss-phase, dependency DAG fan-out, and UAT sign-off.
description: >-
  Get-Shit-Done (GSD) context-engineered delivery playbook built to prevent context rot. Locks down gray areas in an
  interactive discuss-phase (context.md), decomposes work into atomic Changes grouped into dependency waves via
  plan.yaml, fans out independent Changes concurrently using execution: dependency_dag in isolated git worktrees with
  tight 6 KiB task memory budgets, verifies each Change goal-backwards against acceptance criteria, gates on human UAT,
  and compounds lessons into durable Factory Memory.
best_use: Medium-to-large greenfield features or milestone phases with multiple independent workstreams that benefit from parallel wave execution.
memory_defaults:
  task_max_bytes: 6144
delivery:
  branch_strategy: stacked
  on_plan_invalidated: escalate_human
  max_plan_revisions: 3
  stacked:
    start_next_after: push_pr
    restack_timing: on_parent_merge
    retarget_base: true
    push_mode: force_with_lease_expected_sha
    restack_verifier_persona: test-verifier
  rebase_on_main:
    auto_rebase_before_pr: true
    auto_rebase_on_main_drift: on_merge
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
task_memory:
  initiative:
    - { key: research, file: research.md }
    - { key: context, file: context.md }
    - { key: phase_plan, file: plan.yaml }
  change:
    - { key: summary, file: summary.md }
    - { key: verification, file: verification.md }
    - { key: review_comments, file: review-comments.json }
    - { key: conflict_summary, file: conflict-summary.md }
stages:
  - id: research_phase
    label: "Phase Research"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    prompt: "Investigate affected code paths, constraints, and prior patterns; emit concise research.md."
    memory:
      read:
        - { scope: global, max_bytes: 6144 }
        - { scope: project, max_bytes: 12288 }
        - { scope: repo, max_bytes: 10240 }
        - { scope: workflow_type, max_bytes: 4096 }
      write: [task.initiative.research]
    outputs: [research.md]
    transitions:
      pass: discuss_phase
  - id: discuss_phase
    label: "Discuss Phase (CONTEXT)"
    kind: harness
    board_column: discover
    persona: staff-architect
    max_retries: 3
    interactive_tools: [ask, brief, grill]
    prompt: "Resolve ambiguities, edge cases, and non-goals interactively before planning; record locked decisions in context.md."
    memory:
      read:
        - { scope: project, max_bytes: 12288 }
        - { scope: repo, max_bytes: 8192 }
        - { scope: task, keys: [initiative.research], max_bytes: 6144 }
      write: [task.initiative.context]
    outputs: [context.md]
    transitions:
      pass: plan_waves
      re_research: research_phase
  - id: plan_waves
    label: "Plan Atomic Waves"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 4
    prompt: "Decompose the phase into small atomic Changes in plan.yaml using depends_on edges to form parallel execution waves with concrete acceptance_criteria."
    memory:
      read:
        - { scope: global, max_bytes: 6144 }
        - { scope: project, max_bytes: 12288 }
        - { scope: repo, max_bytes: 10240 }
        - { scope: workflow_type, max_bytes: 4096 }
        - { scope: task, keys: [initiative.research, initiative.context], max_bytes: 8192 }
      write: [task.initiative.phase_plan]
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    label: "Verify & Approve Waves"
    kind: human
    board_column: plan
    max_cycles: 4
    prompt: "Review wave decomposition, depends_on edges, and acceptance criteria before launching parallel wave workers."
    review_artifacts: [context.md, plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: execute_waves
      revise: plan_waves
      back_to_discuss: discuss_phase
      cancel: $cancelled
  - id: execute_waves
    label: "Parallel Wave Execution (DAG)"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: dependency_dag
    max_concurrent_changes: 3
    concurrency_policy: block_on_overlap
    transitions:
      all_merged: compound_docs
      plan_invalidated: plan_waves
    stages:
      - id: implement
        label: "Execute Atomic Plan"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 4
        prompt: "Implement only this Change's scoped atomic plan in a fresh context, verify tests locally, and record summary.md."
        memory:
          read:
            - { scope: global, max_bytes: 4096 }
            - { scope: project, max_bytes: 8192 }
            - { scope: repo, max_bytes: 10240 }
            - { scope: persona, max_bytes: 4096 }
            - { scope: task, keys: [initiative.context, initiative.phase_plan, change.review_comments], max_bytes: 8192 }
          write: [task.change.summary]
          in_repo_memory_editable: true
        outputs: [summary.md]
        transitions:
          pass: test_review
          plan_broken: $replan
      - id: test_review
        label: "Goal-Backward Verification"
        kind: harness
        board_column: verify
        persona: test-verifier
        max_retries: 4
        checks: [tests, cross-arch, living-docs]
        prompt: "Verify the implementation goal-backwards against every acceptance criterion and test suite; emit verification.md and test-report.json."
        memory:
          read:
            - { scope: project, max_bytes: 8192 }
            - { scope: repo, max_bytes: 8192 }
            - { scope: persona, max_bytes: 4096 }
            - { scope: task, keys: [initiative.phase_plan, change.summary], max_bytes: 6144 }
          write: [task.change.verification]
        outputs: [verification.md, test-report.json]
        transitions:
          pass: uat_signoff
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: uat_signoff
        label: "UAT & PR Sign-Off"
        kind: human
        board_column: pr_and_merge
        max_cycles: 5
        prompt: "Confirm user acceptance criteria and verification evidence before opening or updating the PR."
        review_artifacts: [summary.md, verification.md, test-report.json]
        transitions:
          approve: push_pr
          revise: implement
      - id: push_pr
        label: "Push & Open Wave PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        label: "PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 90
          config: {}
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve
          closed_without_merge: $needs_intervention
          approved_and_green: merge
          merged_externally: $change_done
      - id: merge
        label: "Merge Wave PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: $needs_intervention
      - id: conflict_resolve
        label: "Resolve Restack Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        memory:
          read:
            - { scope: repo, max_bytes: 8192 }
            - { scope: task, keys: [initiative.phase_plan, change.conflict_summary], max_bytes: 8192 }
        outputs: [conflict-resolution.md]
        transitions:
          pass: merge_verify
      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        outputs: [merge-verify.md]
        transitions:
          pass: test_review
          fail: conflict_resolve
  - id: compound_docs
    label: "Phase Summary & Compound Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    memory:
      read:
        - { scope: project, max_bytes: 12288 }
        - { scope: repo, max_bytes: 10240 }
        - { scope: task, keys: [initiative.context, initiative.phase_plan], max_bytes: 8192 }
      propose_promotions: [project, repo, workflow_type, persona]
      in_repo_memory_editable: false
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const SUPERPOWERS_TDD_V2_YAML: &str = r#"id: superpowers-tdd-v2
version: 2
workflow_family: superpowers-tdd
summary: Superpowers brainstorm, strict test-first writer/implementer isolation, and two-stage spec + quality review.
description: >-
  High-assurance engineering playbook combining Obra Superpowers discipline with strict Test-First isolation. Starts
  with interactive brainstorming and micro-planning before touching code, then enforces three separated execution
  contexts per Change: (1) test-verifier authors failing tests strictly from the spec, (2) careful-implementer writes
  production code to make them pass without weakening assertions, and (3) a two-stage verification gate checks Spec
  Compliance first and cross-model Adversarial Code Quality + Cross-Architecture second.
best_use: Security-sensitive code, core domain invariants, public APIs, and bug-prone modules where strict TDD and independent two-stage review matter most.
memory_defaults:
  task_max_bytes: 8192
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 3
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
task_memory:
  initiative:
    - { key: design, file: design.md }
    - { key: micro_plan, file: plan.yaml }
  change:
    - { key: failing_tests, file: failing-tests.md }
    - { key: impl_notes, file: impl-notes.md }
    - { key: spec_review, file: spec-review.md }
    - { key: review_comments, file: review-comments.json }
    - { key: conflict_summary, file: conflict-summary.md }
stages:
  - id: brainstorm
    label: "Brainstorm & Spec Design"
    kind: harness
    board_column: discover
    persona: staff-architect
    max_retries: 3
    interactive_tools: [ask, brief, grill]
    prompt: "Pressure-test requirements, invariants, failure modes, and boundaries interactively; emit design.md."
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 6144 }
      write: [task.initiative.design]
    outputs: [design.md]
    transitions:
      pass: micro_plan
  - id: micro_plan
    label: "Micro-Plan (TDD Tasks)"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 4
    prompt: "Break design.md into small, testable Changes in plan.yaml with explicit behavioral acceptance_criteria."
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.design], max_bytes: 8192 }
      write: [task.initiative.micro_plan]
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    label: "Approve TDD Plan"
    kind: human
    board_column: plan
    max_cycles: 4
    prompt: "Verify design invariants and behavioral test criteria before starting Red-Green-Refactor execution."
    review_artifacts: [design.md, plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: execute_tdd
      revise: micro_plan
      back_to_brainstorm: brainstorm
      cancel: $cancelled
  - id: execute_tdd
    label: "Strict TDD & Two-Stage Review Loop"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: sequential
    transitions:
      all_merged: compound_docs
      plan_invalidated: micro_plan
    stages:
      - id: write_failing_tests
        label: "Red: Write Failing Tests"
        kind: harness
        board_column: implement
        persona: test-verifier
        max_retries: 3
        prompt: "Author failing unit/integration tests directly from acceptance_criteria and design.md before any production implementation; confirm they fail for the expected reason and emit failing-tests.md."
        memory:
          read:
            - { scope: global, max_bytes: 6144 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.design, initiative.micro_plan], max_bytes: 10240 }
          write: [task.change.failing_tests]
        outputs: [failing-tests.md]
        transitions:
          pass: implement
          plan_broken: $replan
      - id: implement
        label: "Green: Implement Without Gaming Tests"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 4
        prompt: "Implement production code cleanly to make the failing test suite pass without weakening or deleting test assertions; refactor cleanly and record impl-notes.md."
        memory:
          read:
            - { scope: global, max_bytes: 6144 }
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.micro_plan, change.failing_tests, change.review_comments], max_bytes: 12288 }
          write: [task.change.impl_notes]
          in_repo_memory_editable: true
        outputs: [impl-notes.md]
        transitions:
          pass: test_review
          plan_broken: $replan
      - id: test_review
        label: "Review Stage 1: Spec Compliance"
        kind: harness
        board_column: verify
        persona: test-verifier
        max_retries: 4
        checks: [tests]
        prompt: "Audit strictly for spec compliance: verify every acceptance criterion is satisfied, no test assertions were weakened, and no out-of-scope changes crept in; emit spec-review.md and test-report.json."
        memory:
          read:
            - { scope: project, max_bytes: 8192 }
            - { scope: repo, max_bytes: 8192 }
            - { scope: task, keys: [initiative.design, initiative.micro_plan, change.failing_tests, change.impl_notes], max_bytes: 10240 }
          write: [task.change.spec_review]
        outputs: [spec-review.md, test-report.json]
        transitions:
          pass: code_quality_review
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: code_quality_review
        label: "Review Stage 2: Adversarial Code Quality"
        kind: harness
        board_column: verify
        persona: adversarial-reviewer
        max_retries: 4
        checks: [tests, cross-arch, living-docs]
        prompt: "Perform an independent adversarial review of architecture boundaries, edge cases, error handling, and living docs; emit review.md, arch-check.json, and docs-diff.md."
        memory:
          read:
            - { scope: global, max_bytes: 6144 }
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 8192 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [change.spec_review], max_bytes: 6144 }
        outputs: [review.md, arch-check.json, docs-diff.md]
        transitions:
          pass: pr_signoff
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: pr_signoff
        label: "Pre-PR Sign-Off"
        kind: human
        board_column: pr_and_merge
        max_cycles: 5
        review_artifacts: [failing-tests.md, spec-review.md, review.md, docs-diff.md]
        transitions:
          approve: push_pr
          revise: implement
      - id: push_pr
        label: "Push & Open PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        label: "PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 90
          config: {}
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve
          closed_without_merge: $needs_intervention
          approved_and_green: merge
          merged_externally: $change_done
      - id: merge
        label: "Merge Verified PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: $needs_intervention
      - id: conflict_resolve
        label: "Resolve Rebase Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        outputs: [conflict-resolution.md]
        transitions:
          pass: merge_verify
      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        outputs: [merge-verify.md]
        transitions:
          pass: test_review
          fail: conflict_resolve
  - id: compound_docs
    label: "Closing Docs & Compound Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.design, initiative.micro_plan], max_bytes: 10240 }
      propose_promotions: [project, repo, workflow_type, persona]
      in_repo_memory_editable: false
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const OPENSPEC_BROWNFIELD_V2_YAML: &str = r#"id: openspec-brownfield-v2
version: 2
workflow_family: openspec-brownfield
summary: OpenSpec brownfield delta-spec workflow that updates living specs inside PRs and archives truth on merge.
description: >-
  Brownfield spec-driven workflow modeled on OpenSpec (Discover Living Specs -> Author Spec Delta -> Human Delta
  Sign-Off -> Apply Changes with In-Repo Spec Updates -> Archive Spec Delta). Designed for mature, multi-repo
  codebases where existing behavior is sacred: every requirement is authored as an explicit diff against current
  specs and topology rules, applied cleanly across isolated Changes, and archived back into durable Factory Memory
  once merged.
best_use: Day-to-day feature evolution in mature production or multi-repo codebases where existing behavior and living documentation must stay accurate.
memory_defaults:
  task_max_bytes: 8192
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 3
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
task_memory:
  initiative:
    - { key: current_specs, file: current-specs.md }
    - { key: spec_delta, file: spec-delta.md }
    - { key: delta_plan, file: plan.yaml }
  change:
    - { key: impl_notes, file: impl-notes.md }
    - { key: review_comments, file: review-comments.json }
    - { key: conflict_summary, file: conflict-summary.md }
stages:
  - id: discover_specs
    label: "Discover Existing Specs"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    prompt: "Inventory current living specs, in-repo docs, topology boundaries, and affected code behavior; emit current-specs.md."
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 16384 }
        - { scope: workflow_type, max_bytes: 6144 }
      write: [task.initiative.current_specs]
    outputs: [current-specs.md]
    transitions:
      pass: author_spec_delta
  - id: author_spec_delta
    label: "Author Spec Delta & Plan"
    kind: harness
    board_column: plan
    persona: spec-analyst
    max_retries: 4
    interactive_tools: [ask, brief, grill]
    prompt: "Author an explicit ADDED/MODIFIED/REMOVED spec delta (spec-delta.md) against current-specs.md and decompose delivery into plan.md and plan.yaml."
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.current_specs], max_bytes: 10240 }
      write: [task.initiative.spec_delta, task.initiative.delta_plan]
    outputs: [spec-delta.md, plan.md, plan.yaml]
    transitions:
      pass: delta_signoff
      re_discover: discover_specs
  - id: delta_signoff
    label: "Approve Spec Delta"
    kind: human
    board_column: plan
    max_cycles: 4
    prompt: "Review the proposed behavior delta against existing specs and approve or edit plan.yaml before implementation."
    review_artifacts: [current-specs.md, spec-delta.md, plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: apply_delta
      revise: author_spec_delta
      cancel: $cancelled
  - id: apply_delta
    label: "Apply Spec Delta Changes"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: sequential
    transitions:
      all_merged: archive_spec_delta
      plan_invalidated: author_spec_delta
    stages:
      - id: implement
        label: "Implement & Update In-Repo Specs"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 4
        prompt: "Apply this Change's code and in-repo living spec updates cleanly while preserving untouched existing behavior; emit impl-notes.md."
        memory:
          read:
            - { scope: global, max_bytes: 6144 }
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.spec_delta, initiative.delta_plan, change.review_comments], max_bytes: 12288 }
          write: [task.change.impl_notes]
          in_repo_memory_editable: true
        outputs: [impl-notes.md]
        transitions:
          pass: test_review
          plan_broken: $replan
      - id: test_review
        label: "Verify Delta, Arch & Living Docs"
        kind: harness
        board_column: verify
        persona: adversarial-reviewer
        max_retries: 4
        checks: [tests, cross-arch, living-docs]
        prompt: "Verify tests, backward compatibility, cross-architecture rules, and living spec updates against spec-delta.md; emit cumulative verification-report.md."
        memory:
          read:
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
        outputs: [verification-report.md, test-report.json, arch-check.json]
        transitions:
          pass: pr_signoff
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: pr_signoff
        label: "Pre-PR Sign-Off"
        kind: human
        board_column: pr_and_merge
        max_cycles: 5
        review_artifacts: [spec-delta.md, verification-report.md, engine-arch-check.json, docs-check.json]
        transitions:
          approve: push_pr
          revise: implement
      - id: push_pr
        label: "Push & Open Delta PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        label: "PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 90
          config: {}
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve
          closed_without_merge: $needs_intervention
          approved_and_green: merge
          merged_externally: $change_done
      - id: merge
        label: "Merge Delta PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: $needs_intervention
      - id: conflict_resolve
        label: "Resolve Rebase Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        outputs: [conflict-resolution.md]
        transitions:
          pass: merge_verify
      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        outputs: [merge-verify.md]
        transitions:
          pass: test_review
          fail: conflict_resolve
  - id: archive_spec_delta
    label: "Archive Delta & Compound Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    prompt: "Archive merged spec-delta.md into canonical Project/Repository memory proposals and emit spec-archive.md plus memory-proposals.json."
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.current_specs, initiative.spec_delta, initiative.delta_plan], max_bytes: 12288 }
      propose_promotions: [project, repo, workflow_type, persona]
      in_repo_memory_editable: false
    outputs: [spec-archive.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const RALPH_ORACLE_V2_YAML: &str = r#"id: ralph-oracle-v2
version: 2
workflow_family: ralph-oracle
summary: Bounded autonomous fresh-context loop iterating against a deterministic test/build oracle with zero inner human gates.
description: >-
  Ralph-Wiggum-style autonomous iteration playbook built for verifiable batch work. After upfront checklist planning
  and a single human plan approval, each Change runs in a fresh isolated worktree iterating between careful-implementer
  and test-verifier (deterministic test/build/typecheck oracle) with zero inner human sign-off gates until green or
  bounded retry/budget limits trigger intervention, then opens PRs and polls CI/review automatically.
best_use: Mechanical migrations, SDK/dependency upgrades, lint or strict-typing sweeps, test backfills, and batch refactors with an unambiguous compiler/test oracle.
memory_defaults:
  task_max_bytes: 6144
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: auto_replan_v2
  max_plan_revisions: 3
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
task_memory:
  initiative:
    - { key: scope, file: scope.md }
    - { key: checklist_plan, file: plan.yaml }
  change:
    - { key: oracle_notes, file: oracle-notes.md }
    - { key: review_comments, file: review-comments.json }
    - { key: conflict_summary, file: conflict-summary.md }
stages:
  - id: discover_scope
    label: "Discover Oracle & Targets"
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 2
    prompt: "Identify all target files, build/test oracle commands, and deterministic pass criteria; emit scope.md."
    memory:
      read:
        - { scope: project, max_bytes: 12288 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 4096 }
      write: [task.initiative.scope]
    outputs: [scope.md]
    transitions:
      pass: plan
  - id: plan
    label: "Plan Atomic Oracle Checklist"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 3
    prompt: "Generate an atomic, independently verifiable checklist of Changes in plan.yaml with explicit oracle commands in acceptance_criteria."
    memory:
      read:
        - { scope: project, max_bytes: 12288 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.scope], max_bytes: 6144 }
      write: [task.initiative.checklist_plan]
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: plan_signoff
  - id: plan_signoff
    label: "Approve Autonomous Checklist"
    kind: human
    board_column: plan
    max_cycles: 4
    prompt: "Confirm scope, oracle pass criteria, and budget safety before launching hands-off autonomous iteration."
    review_artifacts: [scope.md, plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: oracle_loop
      revise: plan
      cancel: $cancelled
  - id: oracle_loop
    label: "Autonomous Oracle Loop"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: dependency_dag
    max_concurrent_changes: 4
    concurrency_policy: block_on_overlap
    transitions:
      all_merged: compound_docs
      plan_invalidated: plan
    stages:
      - id: implement
        label: "Iterate Against Oracle"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        prompt: "Execute this checklist Change cleanly in a fresh context, addressing any prior oracle failures recorded in oracle-notes.md."
        memory:
          read:
            - { scope: repo, max_bytes: 10240 }
            - { scope: persona, max_bytes: 4096 }
            - { scope: task, keys: [change.oracle_notes, change.review_comments], max_bytes: 4096 }
            - { scope: task, keys: [initiative.checklist_plan], max_bytes: 4096 }
          write: [task.change.oracle_notes]
          in_repo_memory_editable: true
        outputs: [oracle-notes.md]
        transitions:
          pass: test_review
          plan_broken: $replan
      - id: test_review
        label: "Run Deterministic Oracle"
        kind: harness
        board_column: verify
        persona: test-verifier
        max_retries: 6
        checks: [tests]
        prompt: "Run the exact deterministic build/typecheck/test oracle for this Change; emit test-report.json, record actionable failure diagnostics in oracle-notes.md when backtracking, and backtrack on any failure."
        memory:
          read:
            - { scope: project, max_bytes: 8192 }
            - { scope: repo, max_bytes: 8192 }
            - { scope: task, keys: [change.oracle_notes], max_bytes: 3072 }
            - { scope: task, keys: [initiative.checklist_plan], max_bytes: 3072 }
          write: [task.change.oracle_notes]
        outputs: [test-report.json, oracle-notes.md]
        transitions:
          pass: push_pr
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: push_pr
        label: "Push Verified PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        label: "PR Awaiting Review & CI"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 90
          config: {}
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve
          closed_without_merge: $needs_intervention
          approved_and_green: merge
          merged_externally: $change_done
      - id: merge
        label: "Merge Verified PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: $needs_intervention
      - id: conflict_resolve
        label: "Resolve Rebase Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        outputs: [conflict-resolution.md]
        transitions:
          pass: merge_verify
      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        outputs: [merge-verify.md]
        transitions:
          pass: test_review
          fail: conflict_resolve
  - id: compound_docs
    label: "Batch Summary & Compound Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    memory:
      read:
        - { scope: project, max_bytes: 12288 }
        - { scope: repo, max_bytes: 10240 }
        - { scope: task, keys: [initiative.scope, initiative.checklist_plan], max_bytes: 8192 }
      propose_promotions: [project, repo, workflow_type, persona]
      in_repo_memory_editable: false
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

pub const BMAD_AGILE_V2_YAML: &str = r#"id: bmad-agile-v2
version: 2
workflow_family: bmad-agile
summary: BMAD multi-role agile handoffs (Analyst -> PM PRD -> Architect -> SM Story Sharding -> Dev -> QA).
description: >-
  Structured agile delivery playbook modeled on BMAD-METHOD. Separates upstream product and architectural specification
  from story execution through distinct role phases—Analyst Brief, interactive PM PRD, Architecture Spec, human Spec
  Sign-Off, Scrum Master Story Sharding into plan.yaml, human Backlog Sign-Off, sequential fresh-context Story Dev and
  adversarial QA verification per Change, PR review wait, and a closing retrospective/documentation distillation stage.
  Uses protected built-in personas out of the box and can be customized with dedicated bmad-* personas at any time.
best_use: Ambiguous, high-stakes product initiatives or cross-team epics where PRD, architecture, and story sharding each merit separate rigor and human sign-off.
memory_defaults:
  task_max_bytes: 8192
delivery:
  branch_strategy: rebase_on_main
  on_plan_invalidated: escalate_human
  max_plan_revisions: 3
  conflict_policy:
    mode: harness_resolve
    resolver_persona: careful-implementer
    verifier_persona: merge-verifier
    require_test_review: true
  merge_mode: squash
task_memory:
  initiative:
    - { key: brief, file: project-brief.md }
    - { key: prd, file: prd.md }
    - { key: architecture, file: architecture.md }
    - { key: stories_plan, file: plan.yaml }
  change:
    - { key: dev_notes, file: dev-notes.md }
    - { key: qa_report, file: qa-report.md }
    - { key: review_comments, file: review-comments.json }
    - { key: conflict_summary, file: conflict-summary.md }
stages:
  - id: analyst_brief
    label: "Analyst: Project Brief"
    kind: harness
    board_column: discover
    persona: spec-analyst
    max_retries: 2
    prompt: "Act as BMAD Analyst: map target repositories, user context, constraints, and open risks into project-brief.md."
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: workflow_type, max_bytes: 6144 }
      write: [task.initiative.brief]
    outputs: [project-brief.md]
    transitions:
      pass: pm_prd
  - id: pm_prd
    label: "PM: Product Requirements (PRD)"
    kind: harness
    board_column: discover
    persona: spec-analyst
    max_retries: 3
    interactive_tools: [ask, brief, grill]
    prompt: "Act as BMAD Product Manager: refine goals, user journeys, non-goals, and functional/non-functional acceptance criteria interactively; emit prd.md."
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: task, keys: [initiative.brief], max_bytes: 8192 }
      write: [task.initiative.prd]
    outputs: [prd.md]
    transitions:
      pass: architect_design
      re_analyze: analyst_brief
  - id: architect_design
    label: "Architect: System Specification"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 3
    interactive_tools: [grill]
    prompt: "Act as BMAD Architect: translate prd.md into concrete component boundaries, contracts, data models, and cross-repo topology rules in architecture.md."
    memory:
      read:
        - { scope: global, max_bytes: 8192 }
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.brief, initiative.prd], max_bytes: 10240 }
      write: [task.initiative.architecture]
    outputs: [architecture.md]
    transitions:
      pass: spec_signoff
      revise_prd: pm_prd
  - id: spec_signoff
    label: "Spec Sign-Off (PRD + Arch)"
    kind: human
    board_column: plan
    max_cycles: 4
    prompt: "Approve project-brief.md, prd.md, and architecture.md before sharding the epic into implementable stories."
    review_artifacts: [project-brief.md, prd.md, architecture.md]
    transitions:
      approve: shard_stories
      revise_prd: pm_prd
      revise_arch: architect_design
      cancel: $cancelled
  - id: shard_stories
    label: "SM: Shard Stories (plan.yaml)"
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 4
    prompt: "Act as BMAD Scrum Master: shard prd.md and architecture.md into self-contained, ordered Story Changes in plan.yaml and plan.md with explicit acceptance_criteria, touched_paths (identifying migrations, lockfiles, generated bindings, schemas, and shared routes), shared_resources, and depends_on edges whenever two Changes cannot safely merge concurrently."
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 10240 }
        - { scope: workflow_type, max_bytes: 6144 }
        - { scope: task, keys: [initiative.prd, initiative.architecture], max_bytes: 12288 }
      write: [task.initiative.stories_plan]
    outputs: [plan.md, plan.yaml]
    transitions:
      pass: backlog_signoff
  - id: backlog_signoff
    label: "Approve Sharded Story Backlog"
    kind: human
    board_column: plan
    max_cycles: 4
    prompt: "Review and optionally edit the sharded Story sequence in plan.yaml before launching Dev workers."
    review_artifacts: [plan.md, plan.yaml]
    allow_plan_edit: true
    transitions:
      approve: execute_stories
      revise: shard_stories
      back_to_spec: architect_design
      cancel: $cancelled
  - id: execute_stories
    label: "Story Sprint Loop (Dev -> QA)"
    kind: change_loop
    board_column: implement
    source: plan.yaml#changes
    execution: sequential
    max_concurrent_changes: 1
    concurrency_policy: block_on_overlap
    transitions:
      all_merged: retro_docs
      plan_invalidated: shard_stories
    stages:
      - id: implement
        label: "Dev: Implement Sharded Story"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 4
        prompt: "Act as BMAD Dev: implement only this sharded Story in its isolated worktree against architecture.md and acceptance_criteria; record dev-notes.md."
        memory:
          read:
            - { scope: global, max_bytes: 6144 }
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 12288 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.architecture, initiative.stories_plan, change.review_comments], max_bytes: 12288 }
          write: [task.change.dev_notes]
          in_repo_memory_editable: true
        outputs: [dev-notes.md]
        transitions:
          pass: test_review
          plan_broken: $replan
      - id: test_review
        label: "QA: Verify Story & Arch Gates"
        kind: harness
        board_column: verify
        persona: adversarial-reviewer
        max_retries: 4
        checks: [tests, cross-arch, living-docs]
        prompt: "Act as BMAD QA: independently verify acceptance criteria, edge cases, automated tests, cross-architecture boundaries, and living docs; emit qa-report.md."
        memory:
          read:
            - { scope: project, max_bytes: 12288 }
            - { scope: repo, max_bytes: 8192 }
            - { scope: persona, max_bytes: 6144 }
            - { scope: task, keys: [initiative.prd, initiative.architecture, change.dev_notes], max_bytes: 10240 }
          write: [task.change.qa_report]
        outputs: [verification-report.md, qa-report.md, test-report.json, arch-check.json]
        transitions:
          pass: pr_signoff
          backtrack_implement: implement
          backtrack_plan: $replan
      - id: pr_signoff
        label: "Pre-PR Story Sign-Off"
        kind: human
        board_column: pr_and_merge
        max_cycles: 5
        review_artifacts: [dev-notes.md, verification-report.md, qa-report.md, engine-arch-check.json, docs-check.json]
        transitions:
          approve: push_pr
          revise: implement
      - id: push_pr
        label: "Push & Open Story PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 3
        outputs: [pr-result.json]
        transitions:
          pass: pr_review_wait
      - id: pr_review_wait
        label: "Story PR Awaiting Review"
        kind: wait
        board_column: pr_and_merge
        max_cycles: 5
        sensor:
          plugin: pr-sensor
          poll_interval_secs: 90
          config: {}
        transitions:
          review_comment: implement
          changes_requested: implement
          ci_failed: implement
          restack_conflict: conflict_resolve
          closed_without_merge: $needs_intervention
          approved_and_green: merge
          merged_externally: $change_done
      - id: merge
        label: "Merge Story PR"
        kind: harness
        board_column: pr_and_merge
        persona: release-operator
        max_retries: 2
        require_human_confirm: true
        outputs: [merge-result.json]
        transitions:
          pass: $change_done
          conflict: $needs_intervention
      - id: conflict_resolve
        label: "Resolve Rebase Conflict"
        kind: harness
        board_column: implement
        persona: careful-implementer
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff]
        outputs: [conflict-resolution.md]
        transitions:
          pass: merge_verify
      - id: merge_verify
        label: "Verify Conflict Resolution"
        kind: harness
        board_column: verify
        persona: merge-verifier
        max_retries: 6
        artifact_inputs: [conflict-report.md, original.diff, parent-merge.diff, resolved.diff]
        outputs: [merge-verify.md]
        transitions:
          pass: test_review
          fail: conflict_resolve
  - id: retro_docs
    label: "Retrospective Docs & Compound Memory"
    kind: harness
    board_column: done
    persona: docs-curator
    max_retries: 2
    prompt: "Synthesize completed stories, update cross-cutting documentation, and propose durable WorkflowType/Persona/Project memory improvements."
    memory:
      read:
        - { scope: project, max_bytes: 16384 }
        - { scope: repo, max_bytes: 12288 }
        - { scope: task, keys: [initiative.prd, initiative.architecture, initiative.stories_plan], max_bytes: 12288 }
      propose_promotions: [project, repo, workflow_type, persona]
      in_repo_memory_editable: false
    outputs: [docs-summary.md, memory-proposals.json]
    transitions:
      pass: $completed
"#;

/// Canonical built-in 10-playbook Workflow v2 `(id, yaml)` registry (5 core + 5 methodology playbooks).
pub const BUILTIN_WORKFLOW_YAMLS: &[(&str, &str)] = &[
    ("feature-sdlc-v2", FEATURE_SDLC_V2_YAML),
    ("bugfix-fast-v2", BUGFIX_FAST_V2_YAML),
    ("refactor-stacked-v2", REFACTOR_STACKED_V2_YAML),
    ("research-spike-v2", RESEARCH_SPIKE_V2_YAML),
    ("doc-sync-v2", DOC_SYNC_V2_YAML),
    ("gsd-waves-v2", GSD_WAVES_V2_YAML),
    ("superpowers-tdd-v2", SUPERPOWERS_TDD_V2_YAML),
    ("openspec-brownfield-v2", OPENSPEC_BROWNFIELD_V2_YAML),
    ("ralph-oracle-v2", RALPH_ORACLE_V2_YAML),
    ("bmad-agile-v2", BMAD_AGILE_V2_YAML),
];

/// Built-in 10-playbook Workflow v2 catalog (5 core + 5 methodology playbooks).
pub fn builtin_workflow_catalog() -> Vec<WorkflowSpecV2> {
    BUILTIN_WORKFLOW_YAMLS
        .iter()
        .map(|(_, raw)| {
            parse_and_validate_workflow_v2(raw).expect("built-in WorkflowSpecV2 must be valid")
        })
        .collect()
}

pub fn load_builtin_workflow_yaml(id: &str) -> Option<&'static str> {
    BUILTIN_WORKFLOW_YAMLS
        .iter()
        .find(|(wf_id, _)| *wf_id == id)
        .map(|(_, yaml)| *yaml)
}

/// Load and strictly validate every `*.yaml` / `*.yml` workflow playbook from a directory
/// in deterministic filename order, rejecting duplicate workflow IDs and returning each
/// workflow's source path alongside its parsed spec and raw YAML.
pub fn load_workflows_with_paths(
    dir: &std::path::Path,
) -> EngineResult<Vec<(WorkflowSpecV2, String, std::path::PathBuf)>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|e| EngineError::InvalidWorkflow {
        workflow_id: dir.display().to_string(),
        reason: format!("failed to read workflows directory: {e}"),
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| EngineError::InvalidWorkflow {
            workflow_id: dir.display().to_string(),
            reason: format!("failed to enumerate workflows directory: {e}"),
        })?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let is_yaml = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"));
        if is_yaml {
            paths.push(path);
        }
    }
    paths.sort();

    let mut seen_ids = std::collections::BTreeSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let raw = std::fs::read_to_string(&path).map_err(|e| EngineError::InvalidWorkflow {
            workflow_id: path.display().to_string(),
            reason: format!("failed to read workflow file: {e}"),
        })?;
        let spec =
            parse_and_validate_workflow_v2(&raw).map_err(|e| EngineError::InvalidWorkflow {
                workflow_id: path.display().to_string(),
                reason: e.to_string(),
            })?;
        if spec.id != spec.id.trim() {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id,
                reason: format!(
                    "workflow id in `{}` must not contain leading or trailing whitespace",
                    path.display()
                ),
            });
        }
        if spec.id == "default-sdlc-v1" {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id,
                reason: format!(
                    "workflow id `default-sdlc-v1` in `{}` is reserved for the legacy M1a fallback; choose a distinct Workflow v2 id",
                    path.display()
                ),
            });
        }
        if !seen_ids.insert(spec.id.clone()) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id,
                reason: format!("duplicate workflow id found in `{}`", path.display()),
            });
        }
        out.push((spec, raw, path));
    }
    Ok(out)
}

/// Load and strictly validate every `*.yaml` / `*.yml` workflow playbook from a directory
/// in deterministic filename order, rejecting duplicate workflow IDs.
pub fn load_workflows_from_dir(
    dir: &std::path::Path,
) -> EngineResult<Vec<(WorkflowSpecV2, String)>> {
    Ok(load_workflows_with_paths(dir)?
        .into_iter()
        .map(|(spec, raw, _)| (spec, raw))
        .collect())
}

/// Collect every persona ID referenced by a validated Workflow v2 specification
/// (outer stages, nested `change_loop` stages, and conflict resolver/verifier personas).
pub fn referenced_persona_ids(spec: &WorkflowSpecV2) -> std::collections::BTreeSet<String> {
    fn collect_stages(
        stages: &[WorkflowStageSpecV2],
        out: &mut std::collections::BTreeSet<String>,
    ) {
        for stage in stages {
            if let Some(ref p) = stage.persona {
                let trimmed = p.trim();
                if !trimmed.is_empty() {
                    out.insert(trimmed.to_string());
                }
            }
            if !stage.stages.is_empty() {
                collect_stages(&stage.stages, out);
            }
        }
    }

    let mut out = std::collections::BTreeSet::new();
    collect_stages(&spec.stages, &mut out);
    let resolver = spec.delivery.conflict_policy.resolver_persona.trim();
    if !resolver.is_empty() {
        out.insert(resolver.to_string());
    }
    let verifier = spec.delivery.conflict_policy.verifier_persona.trim();
    if !verifier.is_empty() {
        out.insert(verifier.to_string());
    }
    if let Some(ref restack_verifier) = spec.delivery.stacked.restack_verifier_persona {
        let trimmed = restack_verifier.trim();
        if !trimmed.is_empty() {
            out.insert(trimmed.to_string());
        }
    }
    out
}

/// Returns true if a flat delivery workflow (`bugfix-fast-v2`, `doc-sync-v2`) has external PR waits
/// without an explicit `change_loop` and therefore receives an implicit singleton Plan + Change (RFC-004 §4.4).
pub fn workflow_needs_implicit_singleton_change(spec: &WorkflowSpecV2) -> bool {
    let has_change_loop = spec.stages.iter().any(|s| s.kind == StageKind::ChangeLoop);
    let has_wait_sensor = spec.stages.iter().any(|s| s.kind == StageKind::Wait);
    !has_change_loop && has_wait_sensor
}

/// Parse and strictly validate either a v2 Workflow YAML (`version: 2`) OR a versionless legacy M1a
/// v1 Workflow YAML (such as `default-sdlc-v1`) upgraded deterministically in memory (RFC-004 §4.2 & §9.3).
pub fn parse_and_validate_workflow_v2(raw_yaml: &str) -> EngineResult<WorkflowSpecV2> {
    let probe: serde_yaml::Value =
        serde_yaml::from_str(raw_yaml).map_err(|e| EngineError::InvalidWorkflow {
            workflow_id: "<unknown>".into(),
            reason: format!("YAML parse error: {e}"),
        })?;

    if probe.get("version").is_none() {
        let v1 = parse_v1_workflow(raw_yaml)?;
        return Ok(adapt_v1_to_v2(&v1));
    }

    let spec: WorkflowSpecV2 =
        serde_yaml::from_str(raw_yaml).map_err(|e| EngineError::InvalidWorkflow {
            workflow_id: probe
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("<unknown>")
                .to_string(),
            reason: format!("WorkflowSpecV2 parse error: {e}"),
        })?;

    validate_workflow_v2(&spec)?;
    Ok(spec)
}

/// Returns true if the pinned YAML has no `version` field (legacy M1a v1 workflow).
pub fn is_legacy_v1_yaml(raw_yaml: &str) -> bool {
    serde_yaml::from_str::<serde_yaml::Value>(raw_yaml)
        .ok()
        .is_some_and(|v| v.get("version").is_none())
}

/// Deterministic in-memory adapter for legacy versionless M1a v1 workflows preserving `gate_after`
/// (`mode` + `on_revise`) as explicit zero-harness `StageKind::Human` sign-off stages (P1 #14).
pub fn adapt_v1_to_v2(v1: &WorkflowSpec) -> WorkflowSpecV2 {
    let mut stages = Vec::with_capacity(v1.stages.len() * 2);
    for s in &v1.stages {
        let gate_stage_id = s.gate_after.as_ref().map(|_| format!("{}_gate", s.id));
        let mut transitions = BTreeMap::new();
        if let Some(ref gid) = gate_stage_id {
            transitions.insert("pass".into(), gid.clone());
        } else if let Some(ref nxt) = s.next {
            transitions.insert("pass".into(), nxt.clone());
        } else {
            transitions.insert("pass".into(), "$completed".into());
        }
        if let Some(target) = s.on_fail_implement.as_ref().or(s.on_fail.as_ref()) {
            transitions.insert("backtrack_implement".into(), target.clone());
        }
        if let Some(target) = s.on_fail_plan.as_ref().or(s.on_fail.as_ref()) {
            transitions.insert("backtrack_plan".into(), target.clone());
        }
        stages.push(WorkflowStageSpecV2 {
            id: s.id.clone(),
            label: Some(s.id.clone()),
            kind: StageKind::Harness,
            board_column: SemanticBoardColumn::from_legacy_stage_id(&s.id),
            persona: Some(s.persona.clone()),
            harness: None,
            prompt: None,
            instructions: None,
            max_retries: Some(s.max_retries.max(1)),
            max_cycles: None,
            interactive_tools: vec![],
            checks: s.checks.clone(),
            outputs: s.outputs.clone(),
            artifact_inputs: vec![],
            review_artifacts: vec![],
            allow_plan_edit: false,
            require_human_confirm: false,
            memory: None,
            sensor: None,
            source: None,
            execution: None,
            max_concurrent_changes: None,
            concurrency_policy: ConcurrencyPolicy::Warn,
            count_external_waits_toward_cap: false,
            stages: vec![],
            transitions,
            when: None,
        });

        if let Some(ref gate_after) = s.gate_after {
            let gid = gate_stage_id.unwrap();
            let mut gate_transitions = BTreeMap::new();
            gate_transitions.insert(
                "approve".into(),
                s.next.clone().unwrap_or_else(|| "$completed".into()),
            );
            gate_transitions.insert("revise".into(), gate_after.on_revise.clone());
            let mode_lbl = match gate_after.mode {
                GateAfterMode::Interactive => "Interactive Plan Gate",
                GateAfterMode::PrSignoff => "PR Sign-Off Gate",
            };
            stages.push(WorkflowStageSpecV2 {
                id: gid,
                label: Some(mode_lbl.into()),
                kind: StageKind::Human,
                board_column: SemanticBoardColumn::from_legacy_stage_id(&s.id),
                persona: None,
                harness: None,
                prompt: Some(format!("Approve or revise `{}` outputs.", s.id)),
                instructions: None,
                max_retries: None,
                max_cycles: Some(5),
                interactive_tools: vec![],
                checks: vec![],
                outputs: vec![],
                artifact_inputs: vec![],
                review_artifacts: s.outputs.clone(),
                allow_plan_edit: gate_after.mode == GateAfterMode::Interactive,
                require_human_confirm: false,
                memory: None,
                sensor: None,
                source: None,
                execution: None,
                max_concurrent_changes: None,
                concurrency_policy: ConcurrencyPolicy::Warn,
                count_external_waits_toward_cap: false,
                stages: vec![],
                transitions: gate_transitions,
                when: None,
            });
        }
    }

    WorkflowSpecV2 {
        id: v1.id.clone(),
        version: 1,
        workflow_family: "feature-sdlc".into(),
        summary: Some("Legacy M1a 6-stage linear SDLC pipeline (single-PR).".into()),
        description: Some(
            "Adapted versionless M1a v1 workflow preserving interactive plan and pre-PR approval gates as coordinator-only human stages."
                .into(),
        ),
        best_use: Some(
            "Backwards-compatible single-PR runs or validating legacy versionless M1a workflow YAML files."
                .into(),
        ),
        parameters: Default::default(),
        presets: Default::default(),
        memory_defaults: MemoryDefaultsConfig::default(),
        delivery: DeliveryConfig::default(),
        task_memory: TaskMemoryConfig::default(),
        stages,
    }
}

/// Enforce ALL RFC-004 §4.2 static validation rules:
/// 1. Scope-constrained terminal/control targets.
/// 2. Executor purity (`harness` MUST have non-empty `persona` & `max_retries >= 1`;
///    `human`/`wait` MUST NOT have `persona`; at most one `change_loop`).
/// 3. Mathematical cycle bounding: induced subgraph `G[V_unbounded]` MUST be strictly acyclic (Kahn sort).
/// 4. `in_repo_memory_editable: true` forbidden on outer stages.
pub fn validate_workflow_v2(spec: &WorkflowSpecV2) -> EngineResult<()> {
    if spec.id.trim().is_empty() {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "workflow id must not be empty".into(),
        });
    }
    if spec.version != 2 {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: format!(
                "unsupported workflow version `{}` (expected 2)",
                spec.version
            ),
        });
    }
    if spec.workflow_family.trim().is_empty() {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "workflow_family must not be empty".into(),
        });
    }
    if spec.stages.is_empty() {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "workflow must contain at least one stage".into(),
        });
    }

    if !valid_drift_policy(&spec.delivery.rebase_on_main.auto_rebase_on_main_drift) {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "delivery.rebase_on_main.auto_rebase_on_main_drift must be on_conflict, on_merge or never".into(),
        });
    }

    if let Some(ref restack_verifier) = spec.delivery.stacked.restack_verifier_persona
        && restack_verifier.trim().is_empty()
    {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: "delivery.stacked.restack_verifier_persona must not be blank when specified"
                .into(),
        });
    }

    let change_loop_count = spec
        .stages
        .iter()
        .filter(|s| s.kind == StageKind::ChangeLoop)
        .count();
    if change_loop_count > 1 {
        return Err(EngineError::InvalidWorkflow {
            workflow_id: spec.id.clone(),
            reason: format!(
                "at most one `change_loop` stage is permitted, found {change_loop_count}"
            ),
        });
    }

    let (init_keys, change_keys) = validate_task_memory_config(&spec.id, &spec.task_memory)?;

    validate_workflow_parameters_and_presets(spec)?;

    validate_stage_scope(
        &spec.id,
        &spec.stages,
        false,
        spec.delivery.max_plan_revisions,
        &init_keys,
        &change_keys,
    )?;

    for s in &spec.stages {
        if s.kind == StageKind::ChangeLoop {
            if s.stages.is_empty() {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!("change_loop stage `{}` must declare inner stages", s.id),
                });
            }
            if s.max_concurrent_changes == Some(0) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!(
                        "change_loop stage `{}` max_concurrent_changes must be >= 1 when specified",
                        s.id
                    ),
                });
            }
            if s.stages
                .iter()
                .any(|inner| inner.kind == StageKind::ChangeLoop)
            {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: "nested `change_loop` inside `change_loop` is forbidden".into(),
                });
            }
            validate_stage_scope(
                &spec.id,
                &s.stages,
                true,
                spec.delivery.max_plan_revisions,
                &init_keys,
                &change_keys,
            )?;
        }
    }

    // Track 2C Pass 4 P1 #2: Reject `verify_after_restack: true` when no change-scoped
    // `test_review` harness stage exists so custom workflows can never trap a Change in an
    // unsatisfiable `control/post_restack_verify` obligation!
    if spec.delivery.stacked.verify_after_restack {
        let has_change_test_review = spec
            .stages
            .iter()
            .find(|s| s.kind == StageKind::ChangeLoop)
            .map(|loop_s| {
                loop_s
                    .stages
                    .iter()
                    .any(|st| st.id == "test_review" && st.kind == StageKind::Harness)
            })
            .unwrap_or_else(|| {
                spec.stages
                    .iter()
                    .any(|st| st.id == "test_review" && st.kind == StageKind::Harness)
            });
        if !has_change_test_review {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id.clone(),
                reason: "`delivery.stacked.verify_after_restack: true` requires a change-scoped `test_review` harness stage".into(),
            });
        }
    }

    Ok(())
}

pub fn is_safe_workflow_task_memory_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_safe_task_memory_filename(file: &str) -> bool {
    !file.is_empty()
        && file != "."
        && file != ".."
        && !file.contains('/')
        && !file.contains('\\')
        && !file.contains('\0')
}

fn validate_task_memory_config<'a>(
    workflow_id: &str,
    cfg: &'a TaskMemoryConfig,
) -> EngineResult<(BTreeSet<&'a str>, BTreeSet<&'a str>)> {
    let mut init_keys = BTreeSet::new();
    for decl in &cfg.initiative {
        if !is_safe_workflow_task_memory_key(&decl.key) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!(
                    "invalid task_memory.initiative key `{}` (must match [A-Za-z0-9_-]{{1,64}}; slashes and coordinator namespaces are forbidden)",
                    decl.key
                ),
            });
        }
        if !is_safe_task_memory_filename(&decl.file) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!(
                    "invalid task_memory.initiative file `{}` for key `{}`",
                    decl.file, decl.key
                ),
            });
        }
        if !init_keys.insert(decl.key.as_str()) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!("duplicate task_memory.initiative key `{}`", decl.key),
            });
        }
    }
    let mut change_keys = BTreeSet::new();
    for decl in &cfg.change {
        if !is_safe_workflow_task_memory_key(&decl.key) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!(
                    "invalid task_memory.change key `{}` (must match [A-Za-z0-9_-]{{1,64}}; slashes and coordinator namespaces are forbidden)",
                    decl.key
                ),
            });
        }
        if !is_safe_task_memory_filename(&decl.file) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!(
                    "invalid task_memory.change file `{}` for key `{}`",
                    decl.file, decl.key
                ),
            });
        }
        if !change_keys.insert(decl.key.as_str()) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!("duplicate task_memory.change key `{}`", decl.key),
            });
        }
    }
    Ok((init_keys, change_keys))
}

fn validate_stage_scope(
    workflow_id: &str,
    stages: &[WorkflowStageSpecV2],
    is_inner_change_loop: bool,
    max_plan_revisions: u32,
    init_keys: &BTreeSet<&str>,
    change_keys: &BTreeSet<&str>,
) -> EngineResult<()> {
    let mut stage_ids = BTreeSet::new();
    for stage in stages {
        if stage.id.trim().is_empty() {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: "stage id must not be empty".into(),
            });
        }
        if stage.id == CONTROLLER_RECOVER_STAGE_ID {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!(
                    "stage id `{CONTROLLER_RECOVER_STAGE_ID}` is reserved for offside factory-controller recovery"
                ),
            });
        }
        if !stage_ids.insert(stage.id.as_str()) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!("duplicate stage id `{}`", stage.id),
            });
        }

        // Executor purity checks (RFC-004 §4.2 #2)
        match stage.kind {
            StageKind::Harness => {
                if stage
                    .persona
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "harness stage `{}` must declare a non-empty `persona`",
                            stage.id
                        ),
                    });
                }
                if stage.max_retries.unwrap_or(0) < 1 {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "harness stage `{}` must declare `max_retries >= 1`",
                            stage.id
                        ),
                    });
                }
            }
            StageKind::Human | StageKind::Wait => {
                if stage.persona.is_some() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "{:?} stage `{}` must NOT declare a `persona`",
                            stage.kind, stage.id
                        ),
                    });
                }
                if stage.kind == StageKind::Wait && stage.sensor.is_none() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!("wait stage `{}` must declare a `sensor` block", stage.id),
                    });
                }
            }
            StageKind::ChangeLoop => {
                if stage.persona.is_some() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "change_loop stage `{}` must NOT declare a `persona`",
                            stage.id
                        ),
                    });
                }
            }
        }

        // `in_repo_memory_editable: true` forbidden on outer stages (RFC-004 §4.2 #4)!
        if !is_inner_change_loop
            && stage
                .memory
                .as_ref()
                .is_some_and(|m| m.in_repo_memory_editable)
        {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!(
                    "outer stage `{}` cannot set `in_repo_memory_editable: true` (permitted only inside change_loop)",
                    stage.id
                ),
            });
        }

        // Task-memory namespace & scope-ownership checks:
        // - Workflows may only read/write declared workflow-owned task_memory keys (never coordinator namespaces).
        // - Outer stages may only write `task.initiative.*`; inner change_loop stages may only write `task.change.*`.
        if let Some(mem_cfg) = stage.memory.as_ref() {
            for write_spec in &mem_cfg.write {
                let normalized = write_spec.strip_prefix("task.").unwrap_or(write_spec);
                if let Some(key) = normalized.strip_prefix("initiative.") {
                    if is_inner_change_loop {
                        return Err(EngineError::InvalidWorkflow {
                            workflow_id: workflow_id.into(),
                            reason: format!(
                                "inner change_loop stage `{}` cannot write initiative-scoped task memory `{write_spec}`",
                                stage.id
                            ),
                        });
                    }
                    if !init_keys.contains(key) {
                        return Err(EngineError::InvalidWorkflow {
                            workflow_id: workflow_id.into(),
                            reason: format!(
                                "stage `{}` writes undeclared task_memory.initiative key `{key}`",
                                stage.id
                            ),
                        });
                    }
                } else if let Some(key) = normalized.strip_prefix("change.") {
                    if !is_inner_change_loop {
                        return Err(EngineError::InvalidWorkflow {
                            workflow_id: workflow_id.into(),
                            reason: format!(
                                "outer stage `{}` cannot write change-scoped task memory `{write_spec}`",
                                stage.id
                            ),
                        });
                    }
                    if !change_keys.contains(key) {
                        return Err(EngineError::InvalidWorkflow {
                            workflow_id: workflow_id.into(),
                            reason: format!(
                                "stage `{}` writes undeclared task_memory.change key `{key}`",
                                stage.id
                            ),
                        });
                    }
                } else {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "stage `{}` declares invalid task memory write `{write_spec}` (expected `task.initiative.<key>` or `task.change.<key>`)",
                            stage.id
                        ),
                    });
                }
            }
            for read_rule in &mem_cfg.read {
                if read_rule.scope != MemoryLayer::Task {
                    continue;
                }
                for key_spec in &read_rule.keys {
                    let normalized = key_spec.strip_prefix("task.").unwrap_or(key_spec);
                    if let Some(key) = normalized.strip_prefix("initiative.") {
                        if !init_keys.contains(key) {
                            return Err(EngineError::InvalidWorkflow {
                                workflow_id: workflow_id.into(),
                                reason: format!(
                                    "stage `{}` reads undeclared task_memory.initiative key `{key}`",
                                    stage.id
                                ),
                            });
                        }
                    } else if let Some(key) = normalized.strip_prefix("change.") {
                        if !is_inner_change_loop {
                            return Err(EngineError::InvalidWorkflow {
                                workflow_id: workflow_id.into(),
                                reason: format!(
                                    "outer stage `{}` cannot read change-scoped task memory `{key_spec}`",
                                    stage.id
                                ),
                            });
                        }
                        if !change_keys.contains(key) {
                            return Err(EngineError::InvalidWorkflow {
                                workflow_id: workflow_id.into(),
                                reason: format!(
                                    "stage `{}` reads undeclared task_memory.change key `{key}`",
                                    stage.id
                                ),
                            });
                        }
                    } else {
                        return Err(EngineError::InvalidWorkflow {
                            workflow_id: workflow_id.into(),
                            reason: format!(
                                "stage `{}` declares invalid task memory read key `{key_spec}` (expected `initiative.<key>` or `change.<key>`)",
                                stage.id
                            ),
                        });
                    }
                }
            }
        }
    }

    // Scope-constrained transition target checks (RFC-004 §4.2 #1)
    let allowed_controls: &[&str] = if is_inner_change_loop {
        &["$change_done", "$replan", "$needs_intervention"]
    } else {
        &["$completed", "$cancelled", "$needs_intervention"]
    };

    for stage in stages {
        for (key, target) in &stage.transitions {
            if key.trim().is_empty() {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!("stage `{}` contains blank transition key", stage.id),
                });
            }
            if target.starts_with('$') {
                if !allowed_controls.contains(&target.as_str()) {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "stage `{}` transition `{key}` targets `{target}` which is forbidden in this scope",
                            stage.id
                        ),
                    });
                }
            } else if !stage_ids.contains(target.as_str()) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "stage `{}` transition `{key}` references unknown stage `{target}`",
                        stage.id
                    ),
                });
            }
        }
    }

    // Mathematical Kahn cycle bounding over `G[V_unbounded]` (RFC-004 §4.2 #3):
    // Remove all vertices with an explicit positive cycle cap; the remaining induced subgraph MUST be acyclic!
    let is_bounded = |s: &WorkflowStageSpecV2| -> bool {
        match s.kind {
            StageKind::Harness => s.max_retries.unwrap_or(0) >= 1,
            StageKind::Human | StageKind::Wait => s.max_cycles.unwrap_or(0) >= 1,
            StageKind::ChangeLoop => max_plan_revisions >= 1,
        }
    };
    let unbounded: BTreeSet<&str> = stages
        .iter()
        .filter(|s| !is_bounded(s))
        .map(|s| s.id.as_str())
        .collect();

    if !unbounded.is_empty() {
        let mut indegree: BTreeMap<&str, usize> =
            unbounded.iter().map(|&id| (id, 0usize)).collect();
        let mut adj: BTreeMap<&str, Vec<&str>> =
            unbounded.iter().map(|&id| (id, Vec::new())).collect();

        for s in stages {
            if !unbounded.contains(s.id.as_str()) {
                continue;
            }
            let mut targets_seen = BTreeSet::new();
            for target in s.transitions.values() {
                if unbounded.contains(target.as_str()) && targets_seen.insert(target.as_str()) {
                    if target.as_str() == s.id.as_str() {
                        return Err(EngineError::InvalidWorkflow {
                            workflow_id: workflow_id.into(),
                            reason: format!(
                                "unbounded self-loop detected on stage `{}` (declare `max_cycles >= 1`)",
                                s.id
                            ),
                        });
                    }
                    adj.get_mut(s.id.as_str()).unwrap().push(target.as_str());
                    *indegree.get_mut(target.as_str()).unwrap() += 1;
                }
            }
        }

        let mut queue: VecDeque<&str> = indegree
            .iter()
            .filter_map(|(&id, &deg)| if deg == 0 { Some(id) } else { None })
            .collect();
        let mut visited = 0usize;
        while let Some(u) = queue.pop_front() {
            visited += 1;
            for &v in &adj[u] {
                let d = indegree.get_mut(v).unwrap();
                *d -= 1;
                if *d == 0 {
                    queue.push_back(v);
                }
            }
        }
        if visited != unbounded.len() {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: "unbounded transition cycle detected in G[V_unbounded]; every cycle must traverse a stage with explicit max_retries/max_cycles >= 1".into(),
            });
        }
    }

    // P1 #14 (RFC-004 §4.2 #2): Independently verify that EVERY `Human` or `Wait` stage
    // participating in ANY directed cycle (even one containing a capped harness!) declares `max_cycles >= 1`!
    let full_adj: BTreeMap<&str, Vec<&str>> = stages
        .iter()
        .map(|s| {
            let outs: Vec<&str> = s
                .transitions
                .values()
                .filter(|t| stage_ids.contains(t.as_str()))
                .map(String::as_str)
                .collect();
            (s.id.as_str(), outs)
        })
        .collect();
    for s in stages {
        if matches!(s.kind, StageKind::Human | StageKind::Wait) && s.max_cycles.unwrap_or(0) < 1 {
            // BFS from s's outgoing edges: if s is reachable from itself, s is in a cycle!
            let mut visited_set = BTreeSet::new();
            let mut q = VecDeque::new();
            for &nxt in &full_adj[s.id.as_str()] {
                if visited_set.insert(nxt) {
                    q.push_back(nxt);
                }
            }
            while let Some(cur) = q.pop_front() {
                if cur == s.id.as_str() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "cyclic {:?} stage `{}` must declare `max_cycles >= 1`",
                            s.kind, s.id
                        ),
                    });
                }
                for &nxt in &full_adj[cur] {
                    if visited_set.insert(nxt) {
                        q.push_back(nxt);
                    }
                }
            }
        }
    }

    Ok(())
}

/// Result of compiling a Workflow v2 playbook with resolved parameters & preset (Track 2B / `fb-0960371b`).
#[derive(Debug, Clone)]
pub struct CompiledWorkflowV2 {
    pub spec: WorkflowSpecV2,
    pub resolved_params: BTreeMap<String, WorkflowParamValue>,
    pub compiled_yaml: String,
    pub skipped_stage_ids: Vec<String>,
}

const VALID_PARAM_BINDINGS: &[&str] = &[
    "branch_strategy",
    "merge_mode",
    "delivery_mode",
    "auto_merge_when_green",
    "start_next_after",
    "restack_timing",
    "auto_rebase_on_main_drift",
    "verify_after_restack",
];

fn is_valid_param_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

fn validate_param_value(
    workflow_id: &str,
    key: &str,
    spec: &WorkflowParamSpec,
    val: &WorkflowParamValue,
) -> EngineResult<()> {
    match (spec.param_type, val) {
        (WorkflowParamType::Bool, WorkflowParamValue::Bool(_)) => Ok(()),
        (WorkflowParamType::Int, WorkflowParamValue::Int(_)) => Ok(()),
        (WorkflowParamType::String, WorkflowParamValue::String(s)) => {
            if s.len() > 256 || s.chars().any(|c| c.is_control()) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "parameter `{key}` string value must be <= 256 non-control chars"
                    ),
                });
            }
            Ok(())
        }
        (WorkflowParamType::Enum, WorkflowParamValue::String(s)) => {
            if !spec.options.iter().any(|opt| opt == s) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "parameter `{key}` value `{s}` is not in allowed options {:?}",
                        spec.options
                    ),
                });
            }
            Ok(())
        }
        _ => Err(EngineError::InvalidWorkflow {
            workflow_id: workflow_id.into(),
            reason: format!(
                "parameter `{key}` expected type `{:?}`, got `{val:?}`",
                spec.param_type
            ),
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedWhenExpr {
    param_key: String,
    negate: bool,
    literal: String,
}

fn parse_stage_when_expr(expr: &str) -> Result<ParsedWhenExpr, String> {
    let trimmed = expr.trim();
    let (lhs, negate, rhs) = if let Some((l, r)) = trimmed.split_once("==") {
        (l.trim(), false, r.trim())
    } else if let Some((l, r)) = trimmed.split_once("!=") {
        (l.trim(), true, r.trim())
    } else {
        return Err(format!(
            "when expression `{expr}` must have form `param.<key> == <value>` or `param.<key> != <value>`"
        ));
    };
    let Some(key) = lhs.strip_prefix("param.") else {
        return Err(format!(
            "when expression `{expr}` left-hand side `{lhs}` must start with `param.`"
        ));
    };
    if !is_valid_param_key(key) {
        return Err(format!(
            "when expression `{expr}` references invalid parameter key `{key}`"
        ));
    }
    let unquoted = rhs
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| rhs.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(rhs);
    if unquoted.is_empty() {
        return Err(format!(
            "when expression `{expr}` has empty right-hand literal"
        ));
    }
    Ok(ParsedWhenExpr {
        param_key: key.to_string(),
        negate,
        literal: unquoted.to_string(),
    })
}

fn eval_stage_when_expr(
    expr: &ParsedWhenExpr,
    resolved: &BTreeMap<String, WorkflowParamValue>,
) -> bool {
    let actual = resolved
        .get(&expr.param_key)
        .map(WorkflowParamValue::display_literal)
        .unwrap_or_default();
    let eq = actual == expr.literal;
    if expr.negate { !eq } else { eq }
}

fn validate_when_literal_for_param(
    workflow_id: &str,
    stage_id: &str,
    key: &str,
    pspec: &WorkflowParamSpec,
    literal: &str,
) -> EngineResult<()> {
    match pspec.param_type {
        WorkflowParamType::Bool => {
            if literal != "true" && literal != "false" {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "stage `{stage_id}` `when:` compares bool parameter `{key}` against invalid literal `{literal}` (expected `true` or `false`)"
                    ),
                });
            }
        }
        WorkflowParamType::Int => {
            if literal.parse::<i64>().is_err() {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "stage `{stage_id}` `when:` compares int parameter `{key}` against non-integer literal `{literal}`"
                    ),
                });
            }
        }
        WorkflowParamType::Enum => {
            if !pspec.options.iter().any(|opt| opt == literal) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "stage `{stage_id}` `when:` compares enum parameter `{key}` against unknown option `{literal}` (allowed: {:?})",
                        pspec.options
                    ),
                });
            }
        }
        WorkflowParamType::String => {}
    }
    Ok(())
}

fn valid_drift_policy(value: &str) -> bool {
    matches!(value, "on_conflict" | "on_merge" | "never")
}

fn validate_param_binding_compatibility(
    workflow_id: &str,
    key: &str,
    pspec: &WorkflowParamSpec,
    bind: &str,
) -> EngineResult<()> {
    match bind {
        "auto_merge_when_green" | "verify_after_restack" => {
            if pspec.param_type != WorkflowParamType::Bool {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "parameter `{key}` bound to `{bind}` must have type `bool` (got `{:?}`)",
                        pspec.param_type
                    ),
                });
            }
        }
        "restack_timing" | "auto_rebase_on_main_drift" => {
            if !matches!(
                pspec.param_type,
                WorkflowParamType::Enum | WorkflowParamType::String
            ) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!("parameter `{key}` bound to `{bind}` must be enum/string"),
                });
            }
            for opt in &pspec.options {
                let valid = if bind == "auto_rebase_on_main_drift" {
                    valid_drift_policy(opt)
                } else {
                    serde_json::from_value::<RestackTiming>(serde_json::json!(opt)).is_ok()
                };
                if !valid {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!("parameter `{key}` option `{opt}` is not a valid `{bind}`"),
                    });
                }
            }
        }
        "branch_strategy" => {
            if !matches!(
                pspec.param_type,
                WorkflowParamType::Enum | WorkflowParamType::String
            ) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "parameter `{key}` bound to `branch_strategy` must be enum/string"
                    ),
                });
            }
            for opt in &pspec.options {
                if serde_json::from_str::<BranchStrategy>(&format!("\"{opt}\"")).is_err() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "parameter `{key}` option `{opt}` is not a valid `branch_strategy`"
                        ),
                    });
                }
            }
        }
        "merge_mode" => {
            if !matches!(
                pspec.param_type,
                WorkflowParamType::Enum | WorkflowParamType::String
            ) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!("parameter `{key}` bound to `merge_mode` must be enum/string"),
                });
            }
            for opt in &pspec.options {
                if serde_json::from_str::<MergeMode>(&format!("\"{opt}\"")).is_err() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "parameter `{key}` option `{opt}` is not a valid `merge_mode`"
                        ),
                    });
                }
            }
        }
        "delivery_mode" => {
            if !matches!(
                pspec.param_type,
                WorkflowParamType::Enum | WorkflowParamType::String
            ) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "parameter `{key}` bound to `delivery_mode` must be enum/string"
                    ),
                });
            }
            for opt in &pspec.options {
                if serde_json::from_str::<RepositoryDeliveryMode>(&format!("\"{opt}\"")).is_err() {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "parameter `{key}` option `{opt}` is not a valid `delivery_mode`"
                        ),
                    });
                }
            }
        }
        "start_next_after" => {
            if !matches!(
                pspec.param_type,
                WorkflowParamType::Enum | WorkflowParamType::String
            ) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!(
                        "parameter `{key}` bound to `start_next_after` must be enum/string"
                    ),
                });
            }
        }
        _ => {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!(
                    "parameter `{key}` has unknown binding `{bind}` (allowed: {})",
                    VALID_PARAM_BINDINGS.join(", ")
                ),
            });
        }
    }
    Ok(())
}

fn validate_workflow_parameters_and_presets(spec: &WorkflowSpecV2) -> EngineResult<()> {
    let mut seen_bindings = BTreeSet::new();
    for (key, pspec) in &spec.parameters {
        if !is_valid_param_key(key) {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id.clone(),
                reason: format!("parameter key `{key}` must match ^[a-z][a-z0-9_]{{0,63}}$"),
            });
        }
        if pspec.label.trim().is_empty() {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id.clone(),
                reason: format!("parameter `{key}` must have a non-empty label"),
            });
        }
        if pspec.param_type == WorkflowParamType::Enum && pspec.options.is_empty() {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id.clone(),
                reason: format!("enum parameter `{key}` must declare at least one option"),
            });
        }
        validate_param_value(&spec.id, key, pspec, &pspec.default)?;
        if let Some(ref bind) = pspec.binds {
            if !seen_bindings.insert(bind.clone()) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!("duplicate parameter binding `{bind}` on parameter `{key}`"),
                });
            }
            validate_param_binding_compatibility(&spec.id, key, pspec, bind)?;
        }
    }

    for (preset_id, preset) in &spec.presets {
        if preset_id.trim().is_empty() || preset.label.trim().is_empty() {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: spec.id.clone(),
                reason: format!("preset `{preset_id}` must have non-empty id and label"),
            });
        }
        for (pkey, pval) in &preset.values {
            let Some(pspec) = spec.parameters.get(pkey) else {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: spec.id.clone(),
                    reason: format!(
                        "preset `{preset_id}` references undeclared parameter `{pkey}`"
                    ),
                });
            };
            validate_param_value(&spec.id, pkey, pspec, pval)?;
        }
    }

    let validate_when_list = |stages: &[WorkflowStageSpecV2]| -> EngineResult<()> {
        for st in stages {
            if let Some(ref expr_s) = st.when {
                if st.kind == StageKind::ChangeLoop {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: spec.id.clone(),
                        reason: format!(
                            "change_loop stage `{}` cannot declare a `when:` guard",
                            st.id
                        ),
                    });
                }
                let parsed = parse_stage_when_expr(expr_s).map_err(|reason| {
                    EngineError::InvalidWorkflow {
                        workflow_id: spec.id.clone(),
                        reason: format!("stage `{}` invalid `when`: {reason}", st.id),
                    }
                })?;
                let Some(pspec) = spec.parameters.get(&parsed.param_key) else {
                    return Err(EngineError::InvalidWorkflow {
                        workflow_id: spec.id.clone(),
                        reason: format!(
                            "stage `{}` `when:` references undeclared parameter `{}`",
                            st.id, parsed.param_key
                        ),
                    });
                };
                validate_when_literal_for_param(
                    &spec.id,
                    &st.id,
                    &parsed.param_key,
                    pspec,
                    &parsed.literal,
                )?;
            }
        }
        Ok(())
    };

    validate_when_list(&spec.stages)?;
    for st in &spec.stages {
        if st.kind == StageKind::ChangeLoop {
            validate_when_list(&st.stages)?;
        }
    }
    Ok(())
}

fn canonical_forward_bypass_target(stage: &WorkflowStageSpecV2) -> Option<String> {
    for key in ["pass", "approve", "start", "continue"] {
        if let Some(target) = stage.transitions.get(key)
            && target != &stage.id
        {
            return Some(target.clone());
        }
    }
    stage
        .transitions
        .values()
        .find(|t| *t != &stage.id)
        .cloned()
}

fn prune_stages_by_when(
    workflow_id: &str,
    stages: &mut Vec<WorkflowStageSpecV2>,
    resolved: &BTreeMap<String, WorkflowParamValue>,
    skipped_out: &mut Vec<String>,
) -> EngineResult<()> {
    let original_entry_id = stages.first().map(|s| s.id.clone());
    let mut bypass: BTreeMap<String, String> = BTreeMap::new();
    for st in stages.iter() {
        if let Some(ref expr_s) = st.when {
            let parsed =
                parse_stage_when_expr(expr_s).map_err(|reason| EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason,
                })?;
            if !eval_stage_when_expr(&parsed, resolved) {
                let target = canonical_forward_bypass_target(st).ok_or_else(|| {
                    EngineError::InvalidWorkflow {
                        workflow_id: workflow_id.into(),
                        reason: format!(
                            "skipped stage `{}` has no forward transition target to bypass to",
                            st.id
                        ),
                    }
                })?;
                bypass.insert(st.id.clone(), target);
                skipped_out.push(st.id.clone());
            }
        }
    }

    if bypass.is_empty() {
        for st in stages.iter_mut() {
            st.when = None;
        }
        return Ok(());
    }

    let resolve_target = |initial: &str| -> EngineResult<String> {
        let mut cur = initial.to_string();
        let mut seen = BTreeSet::new();
        while let Some(next) = bypass.get(&cur) {
            if !seen.insert(cur.clone()) {
                return Err(EngineError::InvalidWorkflow {
                    workflow_id: workflow_id.into(),
                    reason: format!("circular stage `when:` bypass cycle detected at `{cur}`"),
                });
            }
            cur = next.clone();
        }
        Ok(cur)
    };

    for start in bypass.keys() {
        let _ = resolve_target(start)?;
    }

    let resolved_entry_id = if let Some(ref orig) = original_entry_id {
        Some(resolve_target(orig)?)
    } else {
        None
    };

    stages.retain(|st| !bypass.contains_key(&st.id));
    if let Some(ref entry_id) = resolved_entry_id {
        let Some(pos) = stages.iter().position(|s| s.id == *entry_id) else {
            return Err(EngineError::InvalidWorkflow {
                workflow_id: workflow_id.into(),
                reason: format!("skipping entry stage resolved to non-stage target `{entry_id}`"),
            });
        };
        if pos > 0 {
            let entry_stage = stages.remove(pos);
            stages.insert(0, entry_stage);
        }
    }

    for st in stages.iter_mut() {
        st.when = None;
        for target in st.transitions.values_mut() {
            *target = resolve_target(target)?;
        }
    }
    Ok(())
}

fn interpolate_prompt_params(
    prompt: &str,
    resolved: &BTreeMap<String, WorkflowParamValue>,
) -> String {
    let mut out = prompt.to_string();
    for (k, v) in resolved {
        let needle = format!("{{{{param.{k}}}}}");
        if out.contains(&needle) {
            out = out.replace(&needle, &v.display_literal());
        }
    }
    out
}

/// Compile a Workflow v2 playbook against 3-layer parameter resolution
/// (`workflow defaults` -> `project defaults` -> `requirement defaults` -> `preset` -> `run overrides`),
/// applying `DeliveryConfig` bindings, pruning false `when:` stages with transition splicing,
/// and interpolating `{{param.<key>}}` inside stage prompts (Track 2B / `fb-0960371b`).
pub fn compile_workflow_with_params(
    base: &WorkflowSpecV2,
    project_defaults: &BTreeMap<String, WorkflowParamValue>,
    requirement_defaults: &BTreeMap<String, WorkflowParamValue>,
    preset_name: Option<&str>,
    run_overrides: &BTreeMap<String, WorkflowParamValue>,
) -> EngineResult<CompiledWorkflowV2> {
    validate_workflow_v2(base)?;

    let mut resolved: BTreeMap<String, WorkflowParamValue> = base
        .parameters
        .iter()
        .map(|(k, spec)| (k.clone(), spec.default.clone()))
        .collect();

    for (k, v) in project_defaults {
        if let Some(pspec) = base.parameters.get(k) {
            validate_param_value(&base.id, k, pspec, v)?;
            resolved.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in requirement_defaults {
        if let Some(pspec) = base.parameters.get(k) {
            validate_param_value(&base.id, k, pspec, v)?;
            resolved.insert(k.clone(), v.clone());
        }
    }

    if let Some(raw_preset) = preset_name.map(str::trim).filter(|s| !s.is_empty()) {
        let preset = base
            .presets
            .get(raw_preset)
            .ok_or_else(|| EngineError::InvalidWorkflow {
                workflow_id: base.id.clone(),
                reason: format!(
                    "unknown workflow preset `{raw_preset}` for workflow `{}`",
                    base.id
                ),
            })?;
        for (k, v) in &preset.values {
            let pspec = base
                .parameters
                .get(k)
                .ok_or_else(|| EngineError::InvalidWorkflow {
                    workflow_id: base.id.clone(),
                    reason: format!("preset `{raw_preset}` references unknown parameter `{k}`"),
                })?;
            validate_param_value(&base.id, k, pspec, v)?;
            resolved.insert(k.clone(), v.clone());
        }
    }

    for (k, v) in run_overrides {
        let pspec = base
            .parameters
            .get(k)
            .ok_or_else(|| EngineError::InvalidWorkflow {
                workflow_id: base.id.clone(),
                reason: format!("unknown parameter `{k}` for workflow `{}`", base.id),
            })?;
        validate_param_value(&base.id, k, pspec, v)?;
        resolved.insert(k.clone(), v.clone());
    }

    let mut compiled = base.clone();

    for (k, pspec) in &base.parameters {
        let Some(ref bind) = pspec.binds else {
            continue;
        };
        let Some(val) = resolved.get(k) else {
            continue;
        };
        match bind.as_str() {
            "branch_strategy" => {
                let lit = val.display_literal();
                compiled.delivery.branch_strategy = serde_json::from_str(&format!("\"{lit}\""))
                    .map_err(|_| EngineError::InvalidWorkflow {
                        workflow_id: base.id.clone(),
                        reason: format!("invalid branch_strategy value `{lit}`"),
                    })?;
            }
            "merge_mode" => {
                let lit = val.display_literal();
                compiled.delivery.merge_mode = serde_json::from_str(&format!("\"{lit}\""))
                    .map_err(|_| EngineError::InvalidWorkflow {
                        workflow_id: base.id.clone(),
                        reason: format!("invalid merge_mode value `{lit}`"),
                    })?;
            }
            "delivery_mode" => {
                let lit = val.display_literal();
                let parsed: RepositoryDeliveryMode = serde_json::from_str(&format!("\"{lit}\""))
                    .map_err(|_| EngineError::InvalidWorkflow {
                        workflow_id: base.id.clone(),
                        reason: format!("invalid delivery_mode value `{lit}`"),
                    })?;
                compiled.delivery.delivery_mode = Some(parsed);
            }
            "auto_merge_when_green" => {
                if let WorkflowParamValue::Bool(b) = val {
                    compiled.delivery.auto_merge_when_green = *b;
                }
            }
            "verify_after_restack" => {
                if let WorkflowParamValue::Bool(b) = val {
                    compiled.delivery.stacked.verify_after_restack = *b;
                }
            }
            "auto_rebase_on_main_drift" => {
                compiled.delivery.rebase_on_main.auto_rebase_on_main_drift = val.display_literal();
            }
            "restack_timing" => {
                let lit = val.display_literal();
                compiled.delivery.stacked.restack_timing =
                    serde_json::from_str(&format!("\"{lit}\"")).map_err(|_| {
                        EngineError::InvalidWorkflow {
                            workflow_id: base.id.clone(),
                            reason: format!("invalid restack_timing value `{lit}`"),
                        }
                    })?;
            }
            "start_next_after" => {
                compiled.delivery.stacked.start_next_after = val.display_literal();
            }
            _ => {}
        }
    }

    let mut skipped_stage_ids = Vec::new();
    prune_stages_by_when(
        &base.id,
        &mut compiled.stages,
        &resolved,
        &mut skipped_stage_ids,
    )?;
    for st in &mut compiled.stages {
        if st.kind == StageKind::ChangeLoop {
            prune_stages_by_when(&base.id, &mut st.stages, &resolved, &mut skipped_stage_ids)?;
        }
    }

    for st in &mut compiled.stages {
        if let Some(ref p) = st.prompt {
            st.prompt = Some(interpolate_prompt_params(p, &resolved));
        }
        for inner in &mut st.stages {
            if let Some(ref p) = inner.prompt {
                inner.prompt = Some(interpolate_prompt_params(p, &resolved));
            }
        }
    }

    validate_workflow_v2(&compiled)?;
    let compiled_yaml =
        serde_yaml::to_string(&compiled).map_err(|e| EngineError::InvalidWorkflow {
            workflow_id: base.id.clone(),
            reason: format!("failed to serialize compiled workflow YAML: {e}"),
        })?;

    Ok(CompiledWorkflowV2 {
        spec: compiled,
        resolved_params: resolved,
        compiled_yaml,
        skipped_stage_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_parameter_compiler_merges_three_layers_prunes_when_guards_and_interpolates_prompts()
    {
        let base = parse_and_validate_workflow_v2(FEATURE_SDLC_V2_YAML).unwrap();
        assert!(base.parameters.contains_key("branch_strategy"));
        assert!(base.presets.contains_key("autopush-stacked"));

        let default_res = compile_workflow_with_params(
            &base,
            &BTreeMap::new(),
            &BTreeMap::new(),
            None,
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(default_res.skipped_stage_ids.is_empty());
        assert_eq!(
            default_res.spec.delivery.branch_strategy,
            BranchStrategy::RebaseOnMain
        );

        let stacked = compile_workflow_with_params(
            &base,
            &BTreeMap::new(),
            &BTreeMap::new(),
            Some("autopush-stacked"),
            &BTreeMap::from([(
                "skip_plan_signoff".to_string(),
                WorkflowParamValue::Bool(true),
            )]),
        )
        .unwrap();
        assert_eq!(
            stacked.spec.delivery.branch_strategy,
            BranchStrategy::Stacked
        );
        assert!(
            stacked
                .skipped_stage_ids
                .contains(&"pr_signoff".to_string())
        );
        assert!(
            stacked
                .skipped_stage_ids
                .contains(&"plan_signoff".to_string())
        );
        let plan_st = stacked.spec.stages.iter().find(|s| s.id == "plan").unwrap();
        assert_eq!(
            plan_st.transitions.get("pass").map(String::as_str),
            Some("execute_changes")
        );
        let loop_st = stacked
            .spec
            .stages
            .iter()
            .find(|s| s.kind == StageKind::ChangeLoop)
            .unwrap();
        assert!(!loop_st.stages.iter().any(|s| s.id == "pr_signoff"));
        let tr = loop_st
            .stages
            .iter()
            .find(|s| s.id == "test_review")
            .unwrap();
        assert_eq!(
            tr.transitions.get("pass").map(String::as_str),
            Some("push_pr")
        );

        assert!(
            compile_workflow_with_params(
                &base,
                &BTreeMap::new(),
                &BTreeMap::new(),
                None,
                &BTreeMap::from([("bogus_key".into(), WorkflowParamValue::Bool(true))]),
            )
            .is_err()
        );
        assert!(
            compile_workflow_with_params(
                &base,
                &BTreeMap::new(),
                &BTreeMap::new(),
                None,
                &BTreeMap::from([(
                    "delivery_mode".into(),
                    WorkflowParamValue::String("ftp_upload".into())
                )]),
            )
            .is_err()
        );

        let entry_yaml = r#"id: entry-test-v2
version: 2
workflow_family: feature-sdlc
parameters:
  skip_a:
    type: bool
    label: Skip A
    default: true
  note_tag:
    type: string
    label: Note Tag
    default: alpha
stages:
  - id: stage_a
    kind: harness
    board_column: discover
    persona: staff-explorer
    max_retries: 1
    when: "param.skip_a == false"
    transitions:
      pass: stage_c
  - id: stage_b
    kind: harness
    board_column: plan
    persona: staff-architect
    max_retries: 1
    transitions:
      pass: stage_c
  - id: stage_c
    kind: harness
    board_column: implement
    persona: careful-implementer
    max_retries: 1
    prompt: "Run tag={{param.note_tag}}"
    transitions:
      pass: $completed
"#;
        let entry_spec = parse_and_validate_workflow_v2(entry_yaml).unwrap();
        let entry_compiled = compile_workflow_with_params(
            &entry_spec,
            &BTreeMap::new(),
            &BTreeMap::new(),
            None,
            &BTreeMap::from([("note_tag".into(), WorkflowParamValue::String("beta".into()))]),
        )
        .unwrap();
        assert_eq!(entry_compiled.spec.stages[0].id, "stage_c");
        assert_eq!(
            entry_compiled.spec.stages[0].prompt.as_deref(),
            Some("Run tag=beta")
        );

        let bad_bool_literal = entry_yaml.replace("param.skip_a == false", "param.skip_a == flase");
        assert!(parse_and_validate_workflow_v2(&bad_bool_literal).is_err());

        let bad_binding_type = entry_yaml.replace(
            "label: Note Tag\n    default: alpha",
            "label: Note Tag\n    default: alpha\n    binds: auto_merge_when_green",
        );
        assert!(parse_and_validate_workflow_v2(&bad_binding_type).is_err());
    }

    #[test]
    fn feature_sdlc_evidence_handoff_wiring_is_consistent() {
        let wf = parse_and_validate_workflow_v2(FEATURE_SDLC_V2_YAML)
            .expect("built-in feature-sdlc-v2 must parse");
        // The evidence task-memory key MUST be declared in the change task_memory config...
        assert!(
            wf.task_memory
                .change
                .iter()
                .any(|d| d.key == "evidence" && d.file == "evidence-manifest.json"),
            "task_memory.change must declare key `evidence` -> evidence-manifest.json"
        );
        let change_loop = wf
            .stages
            .iter()
            .find(|s| s.id == "execute_changes")
            .expect("feature-sdlc must declare execute_changes change_loop");
        let implement = change_loop
            .stages
            .iter()
            .find(|s| s.id == "implement")
            .expect("change loop must contain implement");
        let test_review = change_loop
            .stages
            .iter()
            .find(|s| s.id == "test_review")
            .expect("change loop must contain test_review");
        // ...written by the implement stage (otherwise the reviewer read is always empty)...
        assert!(
            implement
                .memory
                .as_ref()
                .map(|m| m.write.iter().any(|w| w == "task.change.evidence"))
                .unwrap_or(false),
            "implement stage must write task.change.evidence"
        );
        assert!(
            implement
                .outputs
                .iter()
                .any(|o| o == "evidence-manifest.json"),
            "implement stage must declare evidence-manifest.json as an output"
        );
        assert!(
            !implement.outputs.iter().any(|o| o == "install-log.txt"),
            "install-log.txt is conditional on lockfile/manifest changes and must not be an unconditional expected output"
        );
        // ...and read by the adversarial verify stage.
        assert!(
            test_review
                .memory
                .as_ref()
                .map(|m| m
                    .read
                    .iter()
                    .any(|r| r.keys.iter().any(|k| k == "change.evidence")))
                .unwrap_or(false),
            "test_review stage must read change.evidence task memory"
        );
        // Unused `test-report.json` must not waste reviewer output tokens.
        assert!(
            !test_review.outputs.iter().any(|o| o == "test-report.json"),
            "test_review must not declare unused test-report.json"
        );
        assert!(
            test_review
                .outputs
                .iter()
                .any(|o| o == "verification-report.md")
                && test_review.outputs.iter().any(|o| o == "arch-check.json"),
            "test_review must still declare verification-report.md and arch-check.json"
        );
        // The verify stage must NOT use `artifact_inputs` (conflict-specific pinned-manifest
        // machinery) for evidence hand-off.
        assert!(
            test_review.artifact_inputs.is_empty(),
            "test_review must not declare artifact_inputs (conflict-only mechanism)"
        );
        // The ask-gate timeout param must exist, default OFF (0), and never be enabled by a
        // shipped preset.
        let param = wf
            .parameters
            .get("ask_gate_timeout_secs")
            .expect("ask_gate_timeout_secs param must be declared");
        assert_eq!(param.param_type, WorkflowParamType::Int);
        assert_eq!(param.default, WorkflowParamValue::Int(0));
        assert!(
            wf.presets
                .values()
                .all(|p| !p.values.contains_key("ask_gate_timeout_secs")),
            "no shipped preset may enable the ask-gate timeout"
        );

        // All 3 stacked built-in workflows route post_restack_verify to `test-verifier` and expose
        // it in `referenced_persona_ids`.
        for (name, yaml) in [
            ("feature-sdlc-v2", FEATURE_SDLC_V2_YAML),
            ("refactor-stacked-v2", REFACTOR_STACKED_V2_YAML),
            ("gsd-waves-v2", GSD_WAVES_V2_YAML),
        ] {
            let parsed = parse_and_validate_workflow_v2(yaml)
                .unwrap_or_else(|e| panic!("{name} must parse: {e}"));
            assert_eq!(
                parsed.delivery.stacked.restack_verifier_persona.as_deref(),
                Some("test-verifier"),
                "{name} must set delivery.stacked.restack_verifier_persona = test-verifier"
            );
            assert!(
                referenced_persona_ids(&parsed).contains("test-verifier"),
                "{name} referenced_persona_ids must include restack_verifier_persona"
            );
        }

        // Blank restack_verifier_persona must be rejected; omitted must default to None.
        let blank_restack_persona = FEATURE_SDLC_V2_YAML.replace(
            "restack_verifier_persona: test-verifier",
            "restack_verifier_persona: \"   \"",
        );
        assert!(
            parse_and_validate_workflow_v2(&blank_restack_persona).is_err(),
            "blank restack_verifier_persona must fail validation"
        );
        let omitted_restack_persona =
            FEATURE_SDLC_V2_YAML.replace("    restack_verifier_persona: test-verifier\n", "");
        let parsed_omitted = parse_and_validate_workflow_v2(&omitted_restack_persona)
            .expect("omitted restack_verifier_persona must remain backward-compatible");
        assert_eq!(
            parsed_omitted.delivery.stacked.restack_verifier_persona,
            None
        );
    }

    #[test]
    fn builtin_workflows_web_fixture_matches_rust_catalog_exactly() {
        let out_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../web/src/lib/generated/builtin-workflows.json");
        let catalog = builtin_workflow_catalog();
        let serialized = format!(
            "{}\n",
            serde_json::to_string_pretty(&catalog).expect("serialize builtin_workflow_catalog")
        );
        if std::env::var_os("FACTORY_EXPORT_WORKFLOWS").is_some() {
            std::fs::write(&out_path, &serialized).expect("write builtin-workflows.json");
        }
        let existing = std::fs::read_to_string(&out_path).unwrap_or_else(|e| {
            panic!(
                "missing generated web workflow fixture at {} ({e}); run with FACTORY_EXPORT_WORKFLOWS=1",
                out_path.display()
            )
        });
        let parsed: Vec<WorkflowSpecV2> =
            serde_json::from_str(&existing).expect("parse builtin-workflows.json");
        assert_eq!(
            parsed, catalog,
            "web/src/lib/generated/builtin-workflows.json drifted from factory_engine::builtin_workflow_catalog()"
        );
    }
}
