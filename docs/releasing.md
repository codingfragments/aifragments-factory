# Installing & Releasing `aifragments-factory`

All shell examples use **fish** syntax.

---

## 1. Installing Prebuilt Releases (`mise` or Homebrew)

Every tagged GitHub Release (`vX.Y.Z`) publishes self-contained archives (with the SvelteKit Web UI and `factory-bridge.ts` embedded directly inside the single `factory` binary) for three targets:
- **`aarch64-apple-darwin`** (Apple Silicon macOS)
- **`x86_64-unknown-linux-gnu`** (Linux x86_64, built on Ubuntu 22.04 / glibc 2.35)
- **`aarch64-unknown-linux-gnu`** (Linux ARM64)

### Option A — Install Globally via `mise` (`github:` Backend)
Uses `mise`'s native `github:` backend (replacing deprecated `ubi:`):

```fish
# Install the latest release globally
mise use -g github:codingfragments/aifragments-factory

# Or pin a specific release version
mise use -g github:codingfragments/aifragments-factory@0.1.0

# Verify installation & local toolchain
factory version
factory doctor
factory up --demo
```

### Option B — Install via Homebrew (`codingfragments/homebrew-tap`)
```fish
# Register the tap (use SSH URL if your tap is private)
brew tap codingfragments/tap git@github.com:codingfragments/homebrew-tap.git

# Install & verify
brew install codingfragments/tap/aifragments-factory
factory version
factory doctor

# Optional: run factoryd automatically as a background launchd/systemd service
brew services start aifragments-factory
```

Upgrade later with:
```fish
brew update && brew upgrade aifragments-factory
```

### Optional: Generate Shell Completions Manually
Homebrew installs Fish/Zsh/Bash completions automatically. When installing via `mise`:
```fish
factory completions fish > ~/.config/fish/completions/factory.fish
```

---

## 2. Cutting a New Release

### One-Time GitHub Repository Setup
1. Set repository variable **`HOMEBREW_TAP_REPO`** = `codingfragments/homebrew-tap`.
2. Set repository secret **`HOMEBREW_TAP_TOKEN`** = Fine-grained PAT scoped strictly to `codingfragments/homebrew-tap` with `Contents: Read and write`.
3. *(Recommended)* Add a GitHub Tag Ruleset protecting `v*.*.*` against force-updates and deletion so published release tags stay immutable.

### Release Steps (Fish)
```fish
# 1. Bump `workspace.package.version` in Cargo.toml, refresh `Cargo.lock` (`cargo check --workspace`),
#    commit both via PR to `main`, and pull `main`:
git checkout main
git pull --ff-only

# 2. Verify full quality gate + embedded release binary locally (optional)
mise run check
mise run build-release-embedded

# 3. Create & push an annotated semver tag matching Cargo.toml (prereleases like v0.1.0-rc.1 are
#    marked --prerelease on GitHub and do not overwrite the stable Homebrew formula)
git tag -a v0.1.0 -m "Release v0.1.0"
git push origin v0.1.0
```

GitHub Actions (`.github/workflows/release.yml`) automatically:
1. Verifies the tag exists on `origin`, matches the checked-out commit and `Cargo.toml` `[workspace.package].version`, runs the full `--locked` verification gate (including `--features embed-web`), and builds `web/build` once.
2. Compiles the 3-target matrix (`factory-cli --features embed-web`), bundles `LICENSE`, `readme.md`, `factory-bridge.ts`, `factory-plugin-github.mjs`, `factory-plugin-linear.mjs`, and shell completions, and extracts & smoke-tests each archive.
3. Publishes an immutable GitHub Release (`--verify-tag`, refusing to clobber existing tags) with `SHA256SUMS.txt` and SLSA build provenance attestations (`actions/attest-build-provenance`).
4. For stable `vX.Y.Z` tags, renders `Formula/aifragments-factory.rb` (refusing downgrades), validates Ruby syntax (`ruby -c`), and commits directly to `main` of `HOMEBREW_TAP_REPO`.
