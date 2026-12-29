# Briefing Archive — feature-sdlc-v2 Efficiency Loop + Optional Ask-Gate Timeout

- **Date:** 2026-12-29
- **Briefing ID:** IEq3MTIV6cUnqxKCcmiQtw
- **Branch:** `feat/verify-efficiency-and-ask-timeout` (worktree `../aifragments-factory-feat-sdlc`, 5+ local commits, unpushed)
- **Trigger:** todoapp benchmark analysis (3 runs) → workflow changes requested by operator
- **Cross-model review:** gpt-6.3-astra — round 1 BLOCK (2 P0 + 2 P1), round 2 BLOCK (1 interaction P0 + 2 P2), round 3 **SHIP** (+ 1 P2 test-strengthening note, applied)

## Operator Directives (verbatim, from chat)

> "on 7 and 8, explain the watchdog to me and make 8 with a considerd long timeout but as an optional setting on the project or workflow level, don't activate by default."

> "when changing the workflow, change in the default as well, not only in my local config. make sure config init will have the changed versions implemnented in an empty config."

> "also log a linear issue that would eventually protect the default workflows and use from an install dir, only use the config ones when cloned an factory workflow and change it's behaviour, factory defaults are read only in this case. add to the linear that the implementation planning should think about wether or not this needs to cover personas as well."

## Structured Decisions (ask_user_question)

| Decision | Choice |
|---|---|
| Ask-gate timeout window when enabled | **24 hours (86400 s)** — recommended default |
| Gate scope | **Ask gates only** (brief/grill stay unbounded) |
| Stall watchdog (item 7) | **Defer** — explained only (observe-only ~10/~30 min thresholds, engine-side, separate workstream) |

## Sections

1. **Why** — verify (adversarial-reviewer) consumed 84–87% of harness token cost across the 3 todoapp runs (13.99/16.70, 10.57/12.12, 3.54/4.42 USD); re-derived fresh clones/installs/builds/E2E per attempt; 4 genuine backtracks (2 preventable); ask-gate waits of 68s/808s/2910s; one 22.5-min silent stall.
2. **Workflow: evidence-based verify loop** — `implement` captures machine evidence (`install-log.txt`, `check-output.txt`, textual `smoke-report.md`), self-audits project-memory invariants, emits `evidence-manifest.json` via task memory `change.evidence`; `test_review` consumes evidence and spot-checks instead of re-deriving; `discuss` batches questions (≤4 per `factory_ask` call, per bridge contract). `artifact_inputs` rejected as conflict-specific pinned-manifest machinery.
3. **Feature: optional ask-gate timeout** — `ask_gate_timeout_secs` Int param, default 0 = off, never enabled by shipped presets; opt-in per project (`workflow_param_defaults_json`) or run; auto-resolves expired ask gates with per-question "TIMEOUT: proceed with recommended defaults" + `timeout: true` audit marker; takeover-safe.
4. **Verification** — reviewer BLOCK→BLOCK→SHIP; all findings fixed with regression tests; gates green (fmt, clippy `-D warnings`, workspace tests, web check/test/build).
5. **Rollout** — builtin const changed (fresh `config init` seeds the new version); local managed copy fast-forwards via `factory config update`; docs updated in-branch; Linear **COD-62** logged (read-only install-dir factory defaults, clone-to-customize; planning must evaluate whether personas need the same treatment).
6. **Follow-ups** — watch verify cost share (<70% target) and backtrack rate (<1 per ~4 changes) on the next benchmark story; stall watchdog remains an explained-only design.

## Locked Decisions

- Evidence hand-off goes through **task memory** (`change.evidence`), not `artifact_inputs`.
- Ask-gate timeout is **opt-in only**, **ask-only**, recommended **86400 s** when enabled.
- Factory-default playbook changes land in the **builtin const** (source of truth for `config init`), not hand-edits to local config.
- Stall watchdog (item 7) is **deferred**; design recorded as observe-only (~10 min warn / ~30 min recovery), engine-side.

## Open Questions (at briefing time)

1. Push `feat/verify-efficiency-and-ask-timeout` and open the PR now?
2. Enable `ask_gate_timeout_secs = 86400` on the todoapp project after merge?

## Answers (briefing feedback, 2026-12-29)

1. **Push + open PR** → approved. Branch pushed; PR opened: https://github.com/codingfragments/aifragments-factory/pull/91
2. **Enable 24h on todoapp** → approved for post-merge rollout: set `ask_gate_timeout_secs: 86400` in the todoapp project's `workflow_param_defaults_json` after PR #91 merges, the daemon is rebuilt/restarted, and `factory config update` fast-forwards the local managed workflow copy (the param must be known to the deployed playbook before project defaults referencing it are accepted).
