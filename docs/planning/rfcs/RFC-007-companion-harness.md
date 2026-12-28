# RFC-007 — Companion Pi Harness: LLM Story Grouping & Tracking over Deterministic Linear Sync

- **Status:** Draft
- **Linear tracking:** [COD-52](https://linear.app/codigfragments/issue/COD-52) (aiFactory project)
- **Sequencing:** after Phase D6 (declarative plugin profiles) and `tracker.sync_status`
- **Related:** RFC-006 Phase 5 (Linear tracker plugin), Track 2A PR Registry, Track 4 coordinator-mediated access, Track 5 Chat Intake (GH #27)

## 1. Summary

A long-lived **companion Pi session** with its own memory, reachable from a **chat window in the coordinator Hub**. It helps the operator group fine-grained inbox requests (e.g. Linear `COD-*` issues synced 1:1 into the `Queued` backlog) into **story-level requirements**, tracks story progress across Changes → PRs, and resolves stories back to their PRs and Linear issues.

**Core invariant: the companion *proposes*, the deterministic layer *disposes*.**

- **LLM layer (companion):** grouping judgment, story tracking, explanations, memory of conventions. Never touches Linear, never touches SQLite directly, never writes state directly.
- **Deterministic layer (unchanged):** the existing tracker plugin contract — `tracker.poll_issues`, `tracker.comment_pr_link`, future `tracker.sync_status` — remains the *only* writer to/from Linear.

```text
Linear  <->  deterministic sync (tracker.* JSON-RPC plugins; external_id join keys only)
                 |
Coordinator (SQLite = source of truth)
                 |  coordinator-mediated reads + PROPOSAL-ONLY writes (human gate)
Companion Pi (LLM, own persona + own memory namespace)
                 |  chat (Hub UI pane, SSE streaming)
Operator
```

## 2. Motivation

- Linear issues synced into the backlog are **below story level** (fine-grained). 1:1 sync stays correct, but the operator needs a *grouping* intelligence layer on top — fuzzy judgment, not rules.
- The roadmap already foreshadows this twice: Track 4's stretch goal "optional MCP-backed Factory Chat Companion" and Track 5's "Conversational Coordinator & Chat Intake plugins (GH #27)". This RFC unifies both into one concrete harness-backed slice.
- The companion learns the operator's grouping conventions over time via the existing Tier-2 memory proposal flow — generalizations become reviewable memory, not hidden context.

## 3. Harness Architecture (use existing seams)

- New small seam **`CompanionSession`** in `factory-harness`, implemented by **`PiCompanionAdapter`** (reuses Pi invocation machinery: persona selection, 3-layer MCP allowlist, `--no-approve` defaults, bundle-style env assembly). It sits *beside* `HarnessAdapter` (which stays stage/worktree-oriented) and depends only on `factory-domain` plus the transport/mux seams, per RFC-002 boundaries.
- Daemon-side lifecycle: exactly one long-lived companion session; chat REST + SSE routes; restart with transcript replay.
- UI: new chat panel in the Hub, reusing the D5 session-viewer / SSE tick components. The companion appears as a distinct node kind (like `factory-controller`) so it shows on the board/DAG.
- No `NodeTransport` needed (companion runs on the coordinator host); zero-inbound worker networking is unaffected.

## 4. Companion Jobs

1. **Inbox → stories:** read `Queued`/inbox requirements; propose a story grouping = parent requirement + child links (children keep their own `external_id`, e.g. `linear:issue:<uuid>`). The proposal enters a **Human gate** in the UI; nothing commits until the operator approves (Human Agency Always Wins).
2. **Story tracking:** "where is the SSH fleet story?" → story → Changes → PR Registry entries → statuses, strictly via coordinator API reads (aligned with Track 4's coordinator-mediated access — no direct SQLite).
3. **Resolution back:** for an approved story, trigger the deterministic exits — `comment_pr_link` posts PR links to child Linear issues; once `tracker.sync_status` lands, Change-completion events close/move them. The companion only decides *which* requirement/external_id maps; the plugin does the writing.

## 5. Scoped Tool Contract (proposal-only writes)

| Tool | Kind | Notes |
|---|---|---|
| `query_requirements` / `query_changes` / `query_prs` | read | coordinator API, scoped to workspace |
| `propose_story_grouping` | gated write | parent + children; creates approval task |
| `propose_requirement_promotion` | gated write | inbox → Queued, with rationale |
| `post_story_summary` | gated write | chat/board note only |
| approve/reject endpoints | human | UI; rejected proposals feed memory (negative signal) |

## 6. What Needs Building (phase breakdown)

1. **D7a — Domain & seam:** story grouping in the domain model (parent requirement ↔ child requirements + `external_id` carry-through); `CompanionSession` trait + `PiCompanionAdapter` in `factory-harness`.
2. **D7b — Daemon:** companion lifecycle (spawn, chat REST/SSE routes, restart/replay); scoped tool contract + proposal/gate endpoints.
3. **D7c — Hub UI:** chat panel, proposal approval cards, story ↔ Changes ↔ PRs ↔ Linear resolution view.
4. **D7d — Memory:** isolated companion memory namespace; Tier-2 proposals from grouping conventions; rejected-proposal negative signals.
5. **(Precondition, separate)** `tracker.sync_status` in the Linear plugin + state mapping in the plugin profile (D6 YAML), so story closure is deterministic.

## 7. Security & Invariants

- Companion Pi: `--no-approve` default; MCP servers strictly from the 3-layer allowlist (Global Factory → Project → Persona); no secrets in argv or Execution Bundles; no vendor code in `crates/factory-*`.
- No direct SQLite access from the companion; all reads/writes via the coordinator API (Track 4 direction).
- Linear credentials remain exclusively with the deterministic plugin path (`LINEAR_API_KEY` env / D6 profile `!command` resolvers).
- All mutating companion actions pass a Human gate; chat input in a live pane still triggers `PausedForTakeover` semantics where applicable.

## 8. Open Questions

- Should the companion be one global session or one per factory project (memory isolation vs. cross-project grouping)?
- Should rejected grouping proposals be stored as first-class feedback rows (`feedback_items`) or only as memory-namespace negative signals?
- Does story grouping need a dedicated `Story` entity, or is a parent `Requirement` with child links sufficient for M1?
