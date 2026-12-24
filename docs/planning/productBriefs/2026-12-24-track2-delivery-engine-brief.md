# Product Briefing & Decision Record — Track 2 Delivery Engine

- **Date:** 2026-12-24
- **Briefing ID:** `8l36mXT8rqdDyVec_dth7Q`
- **Scope:** Track 2 Delivery Engine — PR Registry & Active Merge (`#32`), Workflow v2 Parameters & Presets (`fb-0960371b`), Local / Non-GitHub Repositories (`fb-1bbd62e1`), and Stacked Development + Stack Merge Queue / Inbox.
- **Status:** Locked (9/9 architectural questions answered; 1 open-ended prompt left unresolved for ad-hoc additions).

---

## 1. Briefing Sections Summarized

1. **Track 2 Architecture & Phased Delivery Plan:** Builds directly on existing hardened engine primitives (`ChangeRepoPr`, `PrSensorPlugin`, head-SHA-pinned `pr.merge`, squash-safe `restack.rs`, `DeliveryConfig`) while preserving strict vendor neutrality inside `crates/factory-*`.
2. **Track 2A — PR Registry (`#32`), Poll Now & Active Merge:** Vendor-neutral `ChangeRepoPr` enrichment (`pr_title`, `checks_summary`, `last_polled_at_ms`, `last_poll_error`), `GET /api/prs`, on-demand `POST /api/prs/{id}/poll` & `POST /api/prs/poll` bypassing watcher backoff, head-SHA-pinned `POST /api/prs/{id}/merge` honoring workflow `delivery.merge_mode`, `factory pr list/poll/merge` CLI, and `/prs` Web UI.
3. **Track 2B (Part 1) — Workflow v2 Parameters & Presets (`fb-0960371b`):** Typed declarative `parameters:` (`enum`/`bool`/`int`/`string`) + named `presets:` resolved across Workflow defaults → Project defaults → Run overrides, pinned immutably on `Run`, compiling into `DeliveryConfig`, stage `when:` guards, and `{{param.*}}` prompt interpolation with live `WorkflowStepsDag` preview.
4. **Track 2B (Part 2) — Local & Non-GitHub Repositories (`fb-1bbd62e1`):** First-class `DeliveryMode` (`remote_pr` | `local_merge` | `local_branch`) + `Repository.delivery_mode` (`auto` | explicit), deterministic Run-start resolution, zero-token Coordinator local merge, and fail-closed Human gate on dirty working trees.
5. **Track 2C — Stacked Development & Stack Merge Queue / Inbox:** Decoupled implementation vs. merge lifecycle (`start_next_after: push_pr`), strict parent→child merge ordering, automatic post-merge `restack.rs` cascade (`rebase --onto`, `--force-with-lease`, `pr.retarget_base`), mid-run `"Stack Next Change Now"` promotion, and opt-in `"Auto-Merge Stack When Green"`.
6. **Risk Pre-Mortem, Invariants & Verification Matrix:** Per-Run `state.run_lock(run_id)` serialization for manual Poll/Merge vs. background watcher, head-SHA pinning everywhere, `PausedForTakeover` precedence, SQLite migration/portability round-trips, and cross-model pre-PR verification (`openai/gpt-6.3-astra`).

---

## 2. Locked Decisions

| # | Topic | Locked Choice |
|---|---|---|
| 1 | **PR Slicing & Rollout** | **3 staged PRs: 2A → 2B → 2C** |
| 2 | **Active Merge Approval & CI Gate (`2A`)** | **Allow Active Merge on green CI + no review block** (`review_status` in `approved \| none`, blocked on `changes_requested`, `review_required`, or failing/pending CI; per-repo `approval_policy` allows strict `require_approved`) |
| 3 | **PR Registry UI Navigation (`2A`)** | **Dedicated `/prs` sidebar route + Project grouping** (plus a summary link inside **Hub → Projects**) |
| 4 | **Workflow v2 Parameter Expressiveness (`2B`)** | **Typed `parameters:` + `presets:` + stage `when:` guards + `{{param.*}}` prompt interpolation** |
| 5 | **Built-In Workflow Catalog Strategy (`2B`)** | **Parameterize core workflows; keep existing specialized workflow IDs intact** |
| 6 | **Dirty Local Working Tree on `local_merge` (`2B`)** | **Fail-closed Human gate on dirty tree** (Retry after clean / Keep as `local_branch` / Merge into dedicated local integration branch) |
| 7 | **Mixed-Repo Runs (`2B`)** | **Per-repository `DeliveryMode` inside each `Change`** |
| 8 | **Mid-Run Stack Promotion (`2C`)** | **Support mid-run `"Stack Next Change Now"` promotion** from `pr_review_wait` (records Plan delivery override + audit event) |
| 9 | **Auto-Merge Queue for Stacks (`2C`)** | **Opt-in `"Auto-Merge Stack When Green"` (default OFF)**, strictly parent→child, head-SHA-pinned, pausing immediately on conflicts/review comments/Human Takeover |

---

## 3. Open / Unresolved Items

- **Extra constraints or edge cases** *(unresolved)*: left open for any additional operator preferences discovered while shipping 2A → 2B → 2C.
