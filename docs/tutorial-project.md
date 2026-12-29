# Tutorial Project: Multi-Story Collaborative Todo App (Memory & Workflow Benchmark)

This guide walks through a **3-story test project** (`todoapp`) designed to exercise **aifragments-factory** end-to-end:

- Multi-Change planning (`plan.yaml`), human sign-offs, and PR review loops (`feature-sdlc-v2`)
- Stacked vs. sequential delivery (`wait-per-pr`, **Stack Next Change Now**, `autopush-stacked`, and `/prs` **Stack Merge Queue**)
- **6-layer orthogonal Factory Memory** (Tier-2 human-approved `memory-proposals.json` promotions, FTS5 retrieval, cross-story reuse, and Tier-3 in-repo Awareness Feed)
- Clean, repeatable resets of both the local checkout, GitHub remote, and Factory state so you can re-run benchmarks apples-to-apples.

---

## 1. Prerequisites & Project Setup

1. Create (or reset) an empty Git repository with a single initial commit (e.g. `readme.md`) pushed to GitHub as `main`:
   - Local checkout example: `/Users/<you>/vlab/temp/todoapp`
   - GitHub remote example: `git@github.com:<org>/aifactory-todoapp.git`
2. Start `factoryd` with the GitHub PR plugin and Web UI (fish shell):
   ```fish
   set -x GH_TOKEN (gh auth token --user leika)
   ./target/debug/factoryd --web-dir web/build --pr-plugin plugins/factory-plugin-github/factory-plugin-github.mjs
   ```
3. Register Project **`todo`** in **Factory Hub → Projects**, pointing to your local `todoapp` repository (default workflow: `feature-sdlc-v2`, `approval_policy: allow_green_without_review_rule` for a solo test repo).

---

## 2. The 3-Story Memory & Delivery Sequence

### Story 1 — Greenfield Foundation (Bootstraps Durable Memory)

**Goal:** Build the initial collaborative app from an empty repo, exercise multi-Change delivery + PR review comments, and populate Factory Memory for the first time.

- **Title:** `create a modern todo app`
- **Description:**
  > use sveltekit, tailwindcss and a modern theme based on tailwindcss and catppuccin color schemes, make it with server side todo store in a database, create collaborative pushes on changes to prep multi client/multi use operations. use a modern and slick design, some nerdyness is more than allowed.
- **Recommended Workflow Settings:**
  - `feature-sdlc-v2`, preset **`wait-per-pr`** (or **`autopush-stacked`** if you want to test stacked PRs + eager restacking + local `verify_after_restack`).
- **What to exercise during Story 1:**
  1. Answer interactive `ask` / `grill` / `brief` gates during `discover` / `discuss` / `plan`.
  2. Inspect `plan.yaml` via **Inspect YAML ⤢** at `plan_signoff` (expect 4–5 Changes: scaffold + theme → SQLite/Drizzle store → SSE realtime sync → attribution/UI → polish).
  3. On the **Swimlane Board (`/`)**, switch **Subtasks** between **Selected Story**, **All**, and **Stories Only** and watch the parent Story stay anchored at the earliest unfinished column while Change sub-cards progress independently.
  4. Leave at least one **GitHub PR review comment** (e.g. *"add a clear initial README.md explaining the product and its main use case"*) and verify Factory picks it up, runs a remediation cycle, and pushes an updated commit.
  5. Use **Test Locally** on a Verify or PR stage to spin up an isolated `/tmp/inspect-…` checkout and verify `npm run dev` without dirtying Factory's managed worktree.
  6. Let Story 1 complete all the way through its closing **`doc`** stage so `docs-curator` emits `memory-proposals.json`.

#### Between Story 1 and Story 2 — Accept Memory & Plant a Canary Rule

1. Open **Factory Hub → Memory → Proposals**.
2. Review and **Accept** the durable proposals produced by Story 1's `doc` stage (stack conventions, Tailwind v4 plugin order, Drizzle atomic `revision`-bump transactions, SSE sync protocol, exact `npm run check && npm test && npm run build` commands).
3. **Plant a verifiable "Canary Rule" in Project Memory** *(proves Story 2 actually read and obeyed Factory Memory without guessing)*:
   - Add a short Project Memory note in **Hub → Memory** for project `todo`:
     > **Todoapp API & Testability Invariants**
     > - Every API response under `src/routes/api/**` MUST include the HTTP header `X-Todo-Protocol: v2`.
     > - Every new interactive UI element (buttons, inputs, filter pills) MUST carry a deterministic `data-testid="todo-<feature>-<action>"` attribute.

---

### Story 2 — Feature Expansion (Proves Cross-Story Memory Reuse & Speedup)

**Goal:** Prove that Factory Memory meaningfully accelerates discovery, preserves Story 1's architecture automatically, and applies your Project Memory canary rule **without mentioning any of it in Story 2's prompt**.

- **Title:** `Add due dates, priority badges, and tag filtering`
- **Description:**
  > Add optional due dates (with overdue highlighting), priority levels (low / normal / high), and multi-tag filtering to todos. Changes must persist in the database and sync live across connected clients.
- **Important:** Do **not** mention SvelteKit, Drizzle, `revision` bumps, SSE, Tailwind v4, `X-Todo-Protocol: v2`, or `data-testid` in the prompt — let Factory Memory supply them.
- **What to verify during Story 2:**
  1. **`discover` runs noticeably faster** (fewer probing `bash` turns because `repository` & `project` memory already document layout and exact build/test commands).
  2. **`plan` & `implement` automatically preserve** Story 1's Drizzle atomic `revision`-bump pattern and SSE sync contract.
  3. **Canary Rule Verification:** Inspect the generated PR diff and confirm new API endpoints return `X-Todo-Protocol: v2` and new UI controls include `data-testid="todo-…"`.
  4. **Incremental Memory Evolution:** Confirm Story 2's closing `doc` stage proposes incremental updates rather than duplicating Story 1's memory docs.

---

### Story 3 — Polish & In-Repo Doc Update (Proves Tier-3 Awareness Feed & Memory Inheritance)

**Goal:** Exercise a fast follow-up story/bugfix that edits in-repo documentation (`README.md` / `AGENTS.md`) and inherits accumulated memory from Stories 1 and 2.

- **Title:** `Add keyboard shortcut help modal and update README`
- **Description:**
  > Add a `?` keyboard shortcut that opens an accessible help modal listing all workspace shortcuts (add, edit, reorder, filter, theme toggle), and update README.md with a concise feature matrix and local development instructions.
- **What to verify during Story 3:**
  1. Inherits both Story 1's Catppuccin styling + Story 2's tag/priority shortcuts automatically.
  2. Editing `README.md` (or any tracked in-repo memory path configured on the repository) records a **Tier-3 Awareness Feed** entry in **Hub → Memory** with 1-click **Acknowledge** and **Git Revert** controls.
  3. Test `/prs` **Stack Merge Queue** (or **Auto-Merge Stack When Green**) if Story 3 splits into 2+ Changes.

---

## 2a. Optional Speed & Cost Optimizations (Per-Project Tuning)

The 3-story sequence above works out of the box with zero extra configuration. Once you have run a
baseline benchmark, these optional per-project tweaks are illustrative optimizations based on the
3-story `todoapp` benchmark (typically saving roughly **50–65% of token cost** and **~30% of
active wall time** depending on model mix and story count) without weakening review quality:

1. **Reusable smoke script instead of ad-hoc `/tmp` Playwright setups (Story 1):**
   - If you reset and re-run Story 1, add one sentence to Story 1's description:
     > *"Wire a reusable `pnpm smoke` Playwright script in Change 1 that subsequent Changes extend."*
   - Every later Change in Stories 1–3 then runs `pnpm check && pnpm build && pnpm smoke` in a
     single command rather than bootstrapping throwaway Playwright packages in `/tmp` on every UI
     review, and builds cumulative regression coverage across stories.
2. **Pin verification commands & local browser paths in Project Memory (Hub → Memory):**
   - Add a short Project Memory note for `todo` so neither `implement` nor `test_review` spends
     turns rediscovering local tooling:
     > **Todoapp Verification Environment**
     > - Static & build check: `pnpm check && pnpm build`
     > - Smoke / E2E server boot (fish): `set D (mktemp -d); env TODO_DATA_DIR=$D PORT=4917 node build`
     > - Reuse the repo's `pnpm smoke` script (if present) and local Playwright Chromium cache under `~/Library/Caches/ms-playwright/` instead of creating throwaway `/tmp/pw-*` installs.
3. **Cross-model reviewer tiering (Hub → Harnesses):**
   - `adversarial-reviewer` runs on every Change (and remediation cycle), so its model dominates
     token cost when paired with a fast/low-cost implementer model.
   - To keep genuine cross-model adversarial review at a fraction of top-tier Opus output cost,
     map `adversarial-reviewer` on your fast Harness Profile to a strong alternate frontier model
     (e.g. `gpt-6.3-astra` at `medium`/`high` or `gemini-4-neon` at `high`) while keeping Opus for
     high-stakes repositories.
   - Clean stacked restacks (`verify_after_restack: true`) automatically route to `test-verifier`
     via `delivery.stacked.restack_verifier_persona` — note that actual cost/speed savings depend
     on your active Harness Profile mapping `test-verifier` to a faster/cheaper model (and not
     declining it). You can also set `verify_after_restack: false` on solo benchmark runs if you
     prefer to rely on remote CI / final merge verification.

---

## 3. Resetting the Test Repo & Factory Back to a Clean Empty Slate

Use these steps whenever you want to rewind `todoapp` back to its initial empty commit, close all GitHub PRs, clean up Factory worktrees/mirrors, and re-run the 3-story benchmark cleanly.

All shell snippets below are **fish shell** ready.

### Step 1 — Set Your Repo Variables (fish)

```fish
set REPO_DIR /Users/(whoami)/vlab/temp/todoapp
set GH_REPO codingfragments/aifactory-todoapp
set GH_USER leika
set INITIAL_COMMIT (git -C $REPO_DIR rev-list --max-parents=0 HEAD | head -n 1)
echo "Repo: $REPO_DIR | Initial commit: $INITIAL_COMMIT"
```

### Step 2 — Close All Open GitHub PRs

```fish
set -x GH_TOKEN (gh auth token --user $GH_USER)
for pr in (gh pr list --repo $GH_REPO --state open --json number --jq '.[].number')
    echo "Closing PR #$pr..."
    gh pr close $pr --repo $GH_REPO --comment "Closing PR as part of tutorial test-repo reset."
end
```

### Step 3 — Abort & Archive Active Test Runs in Factory (Optional)

If you have an active Run on `todoapp` in `factoryd` (`http://127.0.0.1:4170`), abort and archive it from the **Board / Run page** (or via API) before removing git worktrees:

```fish
set RUN_ID "<run-id-to-abort>"
curl -sS -X POST "http://127.0.0.1:4170/api/runs/$RUN_ID/abort" \
  -H 'content-type: application/json' \
  -d '{"reason":"tutorial_reset"}'
curl -sS -X POST "http://127.0.0.1:4170/api/runs/$RUN_ID/archive" \
  -H 'content-type: application/json' \
  -d '{"unarchive":false}'
```

*(To keep Story 1 sitting in **Intake** ready to re-run, re-create it via **+ New Requirement** or `POST /api/requirements` without starting it.)*

### Step 4 — Remove Linked Worktrees, Rewind `main` & `origin/main`, Delete `factory/*` Branches

```fish
cd $REPO_DIR

# 1. Remove every linked Factory worktree attached to this repository
for wt in (git worktree list --porcelain | string match -r '^worktree .*' | string replace 'worktree ' '')
    if test "$wt" != "$REPO_DIR"
        echo "Removing worktree: $wt"
        git worktree remove --force "$wt"
    end
end
git worktree prune

# 2. Rewind local main and force-reset origin/main to the initial empty commit
git fetch --prune origin
git checkout main
git reset --hard $INITIAL_COMMIT
git push --force-with-lease origin main

# 3. Delete all remote factory/* branches on GitHub
for br in (git ls-remote --heads origin 'refs/heads/factory/*' | awk '{print $2}' | string replace 'refs/heads/' '')
    echo "Deleting remote branch: $br"
    git push origin --delete "$br"
end

# 4. Delete all local factory/* branches
for br in (git branch --list 'factory/*' | string trim | string replace -r '^[*+]\s*' '')
    git branch -D "$br"
end

# 5. Clean untracked build/runtime artifacts (node_modules, .svelte-kit, data, etc.)
git clean -fdx
git fetch --prune origin
```

### Step 5 — Refresh Any Cached Factory Bare Mirror

```fish
set MIRROR_DIR "$HOME/.aifragments-factory/work/mirrors/todo/todoapp.git"
if test -d "$MIRROR_DIR"
    git -C "$MIRROR_DIR" fetch --prune origin '+refs/heads/*:refs/heads/*'
    git -C "$MIRROR_DIR" fetch --prune origin '+refs/heads/*:refs/remotes/origin/*'
    git -C "$MIRROR_DIR" show-ref
end
```

### Step 6 — Verify Clean Empty State

```fish
set -x GH_TOKEN (gh auth token --user $GH_USER)
gh pr list --repo $GH_REPO --state open
git -C $REPO_DIR ls-remote --heads origin
git -C $REPO_DIR worktree list
git -C $REPO_DIR branch -a -v
ls -la $REPO_DIR
```

You should see:
- **0 open GitHub PRs**
- **`origin` has only `refs/heads/main`** at your initial empty commit
- **1 worktree** (`$REPO_DIR`) on `main` with only `readme.md` (and `.git`).
