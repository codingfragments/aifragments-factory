# RFC-005: Unified `factory` CLI, Self-Contained Web/Asset Packaging, Multi-Target GitHub Actions Releases, `mise github:` & Private Homebrew Tap

> **Status:** Accepted (Locked 2026-12-18)  
> **Target Release:** `v0.1.0`  
> **Scope:** PR A (`feat/embed-web-and-assets`) → PR B (`feat/factory-cli`) → PR C (`chore/ci-release-homebrew`)

---

## 1. Goals & Locked Decisions

Make `aifragments-factory` effortless to install, upgrade, and operate on macOS (Apple Silicon) and Linux (`x86_64` and `aarch64`) without cloning the git repository or installing Node/`pnpm`:

| Decision | Locked Specification |
|---|---|
| **Binary topology** | **Single unified `factory` binary** (`crates/factory-cli`) exposing `factory daemon ...`, `factory tui`, and all operator subcommands. *(Workspace retains `factoryd` and `factory-tui` binaries for local dev/testing compatibility.)* |
| **Web UI packaging** | **Embed `web/build` into `factory-daemon`** behind Cargo feature `embed-web` (enabled on release builds; optional `--web-dir <path>` override for local dev). `/api/*` routes always take precedence and never fall back to SPA `index.html`. |
| **Pi bridge & plugins** | `factory-bridge.ts` is already embedded in `factory-harness` via `include_str!` (zero checkout dependency). External `plugins/factory-plugin-github/factory-plugin-github.mjs` ships in `share/aifragments-factory/plugins/` and can be wired via `--pr-plugin` flags or `FACTORY_PR_PLUGIN_*` env vars. |
| **v0.1 CLI scope** | **Full operator CLI surface:** `up`, `doctor`, `daemon` (`run\|start\|stop\|status\|logs`), `tui`, `web`, `project` (`list\|add\|show`), `run` (`start\|list\|show\|dag\|steer\|abort\|handback\|rex`), `gate` (`list\|resolve`), `persona` (`list\|show\|apply\|delete`), `workflow` (`list\|show\|validate`), `memory` (`search\|proposals\|promote\|awareness\|ack\|revert`), `node` (`list`), `plugin` (`list`), `feedback` (`add\|list\|export`), `completions` (`fish\|zsh\|bash`), `version` + global `--url` (`FACTORY_URL`), `--json`, `--no-color`. |
| **Release targets** | **3 targets (skipping Intel macOS):** `aarch64-apple-darwin` (`macos-15`), `x86_64-unknown-linux-gnu` (`ubuntu-22.04` for glibc 2.35 compatibility), `aarch64-unknown-linux-gnu` (`ubuntu-24.04-arm`). |
| **`mise` distribution** | Dual-compatible archive naming (`aifragments-factory-vX.Y.Z-<target>.tar.gz` containing `bin/factory`) supporting **`mise use -g github:codingfragments/aifragments-factory`** (replaces deprecated `ubi:`). |
| **Homebrew tap** | Automated direct commit to `main` of **`codingfragments/homebrew-tap`** (`Formula/aifragments-factory.rb`) on every `v*` tag push using repo secret `HOMEBREW_TAP_TOKEN` and variable `HOMEBREW_TAP_REPO`. Installs `bin/factory`, `pkgshare`, Fish/Zsh/Bash completions, and a `service do` block. |

---

## 2. Same-Origin Embedded Web UI Contract

When `factoryd` / `factory daemon` serves the embedded SvelteKit SPA directly on `--bind 127.0.0.1:<port>`:
1. `web/src/lib/api.ts` resolves `DEFAULT_API_BASE` dynamically:
   - Explicit `VITE_FACTORY_API_URL` env var wins when set (also used if running `vite preview` against a separate daemon port).
   - Otherwise, in production builds (`!import.meta.env.DEV`) running in a browser over HTTP(S), always uses `window.location.origin` (same-origin on **any** `--bind` port, including `5173` and `4173`, with zero CORS preflight needed).
   - Otherwise (Vite dev server `import.meta.env.DEV` or SSR/tests) falls back to `http://127.0.0.1:4170`.
2. `crates/factory-daemon/src/web_assets.rs` enforces:
   - Unmatched `/api/*` paths always return structured JSON `404 { "error", "code": "not_found" }`.
   - Non-`GET`/`HEAD` requests reaching the static fallback return `405 Method Not Allowed` with `Allow: GET, HEAD` (CORS `OPTIONS` preflight requests are handled earlier by `CorsLayer`).
   - Percent-encoded URI paths are decoded strictly before path validation (rejecting malformed `%` encodings, encoded slashes/backslashes, NUL/control bytes, and `..` segments with `400 Bad Request`).
   - Missing asset files with extensions (e.g., `/_app/missing.js`) return `404 Not Found`; extensionless SPA routes (`/`, `/hub`, `/runs/<id>`) return `index.html`.
   - On-disk `--web-dir` serving runs off the Tokio async worker pool (`spawn_blocking`), uses metadata-only sizing for `HEAD`, canonicalizes paths, and refuses directories and symlinks escaping the root.
   - Sets `X-Content-Type-Options: nosniff`, `Cache-Control: public, max-age=31536000, immutable` on `/_app/immutable/*`, and `Cache-Control: no-cache` on `index.html`.

---

## 3. Release Archive & Homebrew Layout

```text
aifragments-factory-vX.Y.Z-<target>/
├── bin/
│   └── factory
├── share/aifragments-factory/
│   ├── extensions/pi-factory-bridge/factory-bridge.ts
│   └── plugins/factory-plugin-github/factory-plugin-github.mjs
├── completions/
│   ├── factory.fish
│   ├── _factory
│   └── factory.bash
├── LICENSE
└── readme.md
```

Because `codingfragments/aifragments-factory` is public, `codingfragments/homebrew-tap` downloads release tarballs via standard HTTPS `url` + `sha256` with zero custom Ruby download strategy, and `mise use -g github:codingfragments/aifragments-factory` auto-selects the matching `<target>` archive and verifies `SHA256SUMS.txt` / SLSA provenance attestations.
