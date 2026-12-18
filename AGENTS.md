# Repository Instructions — aifragments-factory

These project-specific rules apply to all coding sessions on `aifragments-factory`.

## 1. Architecture & Boundary Invariants

- **Vendor-Neutral Core:** Zero Datadog-internal or single-vendor code inside `crates/factory-*`. All org/vendor integrations (workspaces, internal CLIs, cost/observability suites, external trackers) attach exclusively via out-of-process JSON-RPC plugins.
- **Strict Acyclic Crate Dependencies:**
  - `factory-domain` is pure data, validation, and `ts-rs` bindings — **zero I/O, zero async runtime, zero DB dependencies**.
  - Base adapter & persistence crates (`factory-store`, `factory-memory`, `factory-transport`, `factory-mux`, `factory-plugins`) depend on `factory-domain` only — never on sibling adapters, `factory-engine`, or `factory-daemon`.
  - `factory-harness` depends on `factory-domain` plus the `NodeTransport` and `MultiplexerAdapter` trait seams (`factory-transport`, `factory-mux`) per RFC-002 — never on `factory-store`, `factory-engine`, or `factory-daemon`.
  - `factory-engine` composes traits (`NodeTransport`, `MultiplexerAdapter`, `HarnessAdapter`) and never hardcodes local-only shortcuts.
  - `factory-daemon` and `factory-tui` are thin composition roots / API clients.
- **Zero-Inbound Worker Networking:** Workers never initiate network connections back to the Coordinator. Every M1 local feature must remain expressible over one-way outbound SSH.
- **Security & Isolation Hygiene:**
  - Never pass secrets via CLI argv, `rex --env`, or Execution Bundles.
  - Never silently inherit personal `~/.pi/agent/mcp.json`; resolve MCP servers strictly from explicit 3-layer opt-in allowlists (Global Factory -> Project -> Persona), defaulting to `--no-mcp` when empty.
  - Default Pi invocations to `--no-approve` unless a project explicitly enables `trust_project_pi: true`.
- **Crash-Safe, Idempotent State:**
  - SQLite (WAL + FTS5) is the durable source of truth.
  - Mailbox/gate writes are atomic (temp file + rename), `inbox.jsonl` commands carry monotonic `seq` + `cmd_id`, and `events.jsonl` offsets advance strictly to complete `\n` (`0x0A`) boundaries.
- **Human Agency Always Wins:** Any human input in a live Rex Pi pane immediately enters `PausedForTakeover` and freezes auto-advance/teardown until explicit handback.

## 2. Single Source of Truth for Types

- Rust structs/enums in `crates/factory-domain` are the canonical contracts.
- TypeScript bindings in `web/src/lib/generated/` are generated via `ts-rs` — **never hand-edit generated files or duplicate API types in `web/`**.

## 3. Quality & Pre-PR Verification Gate

Before pushing or opening any PR:
1. Run full Rust checks:
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace`
2. Once `web/` exists, run full frontend checks:
   - `pnpm --dir web check`
   - `pnpm --dir web test`
   - `pnpm --dir web build`
3. **Cross-Model Pre-PR Verification (Mandatory in Standalone Pi Sessions):**
   - Run the builtin `reviewer` subagent with `model: "openai/gpt-6.3-astra"` against `git diff main...HEAD` to independently verify correctness, edge cases, test coverage, and RFC/invariant compliance.
   - Fix and re-verify any blocker or substantive finding before asking to push or open the PR.
4. Keep `docs/` updated in the same PR whenever contracts, boundaries, or user-visible concepts change.
5. **Archive Every Briefing in `docs/planning/productBriefs/`:** Whenever a `brief_user` briefing is run for this project, persist a Markdown record of the briefing (including its sections, locked decisions, verbatim operator notes, and inline review comments) under `docs/planning/productBriefs/` (e.g. `docs/planning/productBriefs/YYYY-MM-DD-<topic>-brief.md`).

## 4. Gitflow Discipline

- Always work on feature/fix/docs branches off `main`; never commit directly to `main`.
- Commit locally in small logical steps; always ask before pushing, opening a PR, or merging unless explicitly instructed otherwise.
