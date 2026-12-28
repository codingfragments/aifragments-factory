# Phase D4 Spec: Workflow & Persona Overhaul + Worker Context Tools

- **Briefing ID:** `ss54P7mNJlfmfNGofD4zXw`
- **Date:** 2026-12-27
- **Status:** Approved for implementation (`feat/phase-d4-workflow-persona-overhaul-and-worker-context-tools`)
- **Covers Findings:** `#20` (Workflow & Persona Architecture Overhaul), `#25` (`test_review` `memory.read`), `#18` (AI wall-time & thinking defaults), `#19` (Cumulative `verification-report.md` on `pr_signoff`), `#14` (Zero-Inbound Worker Context Tools)

---

## Locked Decisions (Grill Q1–Q5 + Briefing Q1–Q3)

| Decision | Selection |
|---|---|
| Persona vs. Stage responsibility (Grill Q1) | **Decouple persona role from stage artifacts** — Personas own role identity, judgment heuristics, model/thinking defaults, and universal tool discipline; Workflows own stage deliverables, checks, and memory scopes. Operator note: *"use specialized personas where appropriate."* |
| Verification pipeline (Grill Q2) | **Single `test_review` stage in `feature-sdlc-v2`** + `memory.read` (`project` + `repo`) + cumulative `verification-report.md`. Dedicated `test-verifier` kept for workflows with explicit test-only stages (`bugfix-fast-v2:reproduce`, `superpowers-tdd-v2:write_failing_tests`). |
| Workflow v2 schema & thinking defaults (Grill Q3) | **Add optional `instructions: Option<String>` on `WorkflowStageSpecV2`** + tune thinking defaults (`careful-implementer: medium`, `release-operator: low`, `docs-curator: low`, `staff-explorer / spec-analyst / test-verifier: medium`, `staff-architect / adversarial-reviewer / merge-verifier / factory-controller: high`). |
| Worker context tools & future SSH seam (Grill Q4) | **4 focused bundle-backed read-only tools** (`factory_get_run_context`, `factory_get_plan`, `factory_read_artifact`, `factory_get_feedback`) behind a transport-agnostic `ContextProvider` reading `<stage_dir>/inputs/`. Operator note: *"let's start with this but also happen to allow for two way communication with the daemon/coordinator as long as we can have different way to establish this. say daemon is running on my laptop which can ssh into some nodes but doesn't have a public address for the node to connect into. ssh-forwards might be fine if we auto reconnect them ....."* — earmarked cleanly for **Phase D5 / Track 4** via coordinator-initiated outbound `ssh -R` auto-reconnecting tunnels. |
| Built-in persona roster (Grill Q5a) | **Add dedicated `spec-analyst` + sharpen existing 8+1 protected built-ins** (10 total protected built-ins). |
| Cumulative `verification-report.md` assembly (Grill Q5b) | **Prior report staged + engine check footer** — coordinator stages prior cycle's `verification-report.md` into `inputs/prior-artifacts/`, `test_review` emits updated cumulative `verification-report.md`, and engine deterministically appends a Cross-Arch + Living-Docs summary footer & updates SHA-256 atomically before wiring onto `pr_signoff`. |
| `feature-sdlc-v2` `discuss` persona (Briefing Q1) | **Keep `staff-architect` on `feature-sdlc-v2` `discuss`**; bind `spec-analyst` to `bmad-agile-v2` (`analyst_brief`, `pm_prd`), `openspec-brownfield-v2` (`author_spec_delta`), and `research-spike-v2` (`discuss`). |
| Prior artifact staging scope (Briefing Q2) | **Stage latest scope artifacts (`<= 256 KiB/file`, `1 MiB` total cap)** into `<stage_dir>/inputs/prior-artifacts/` for `factory_read_artifact`. |
| Go-ahead (Briefing Q3) | **Approve spec & start implementing Phase D4.** |

---

## Briefing Sections Archived

1. **Why Phase D4:** Grounded in the completed 5-Change `todoapp` forensic audit (48 attempts, 681 turns, 22.3M tokens), resolving stale v1 persona prompts, missing `test_review` memory, fragmented PR sign-off artifacts, and blind worker harnesses after D1–D3 merged (`#78`, `#79`, `#80`).
2. **Persona / Workflow Decoupling, `spec-analyst` & Thinking Defaults:** 10 protected built-in personas with crisp role-only system prompts and tuned thinking levels, paired with declarative `WorkflowStageSpecV2.instructions`.
3. **Single `test_review`, `memory.read` & Cumulative `verification-report.md`:** Single fast `test_review` with `project` + `repo` memory, prior-cycle `verification-report.md` staging, deterministic Cross-Arch + Living-Docs footer appended atomically on pass, surfaced on `pr_signoff`.
4. **Zero-Inbound Worker Context Tools (`#14`) & Future `ssh -R` Seam:** Bounded (`<= 128 KiB`), secret-free `inputs/stage-context.json` + `inputs/prior-artifacts/` + 4 read-only `pi-factory-bridge` tools behind a `ContextProvider` interface ready for future outbound `ssh -R` auto-reconnecting RPC in Phase D5.
5. **Backward Compatibility, Config Upgrades & Security Hygiene:** Additive `#[serde(default)]` schema, managed-hash upgrades via `factory config update` (preserving customized user files), zero secret leakage, and strict `realpath` containment + byte bounds in `factory_read_artifact`.
6. **Implementation Waves & Phase D5 Handoff:** Wave 1 (Domain & Catalog) → Wave 2 (Cumulative report & context bundle staging) → Wave 3 (`pi-factory-bridge` 4 tools) → Wave 4 (Tests, Docs & `ai-gw-openai/gpt-6.3-astra` cross-model review), followed by Phase D5 (Track 3 UI polish, Declarative Plugin YAML, M2 SSH Fleet + `ssh -R` + `factory mcp` + optional Factory Chat Companion).

---

## Operator Inline Annotations & Notes
- *(No inline annotations or additional free-standing notes submitted on this briefing.)*
