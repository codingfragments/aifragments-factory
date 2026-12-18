#!/usr/bin/env node
/**
 * Render `Formula/aifragments-factory.rb` for `codingfragments/homebrew-tap`
 * from a stable release version (`X.Y.Z`) and canonical `SHA256SUMS.txt`.
 *
 * Refuses prerelease versions and refuses downgrading an existing newer stable formula.
 *
 * Usage:
 *   node scripts/render-homebrew-formula.mjs \
 *     --version 0.1.0 \
 *     --repo codingfragments/aifragments-factory \
 *     --checksums SHA256SUMS.txt \
 *     --output Formula/aifragments-factory.rb
 */
import fs from 'node:fs';
import path from 'node:path';

function parseArgs(argv) {
	const out = {};
	for (let i = 0; i < argv.length; i += 1) {
		const flag = argv[i];
		if (!flag.startsWith('--') || i + 1 >= argv.length) {
			throw new Error(`Invalid argument: ${flag}`);
		}
		out[flag.slice(2)] = argv[i + 1];
		i += 1;
	}
	return out;
}

function parseStableSemver(v) {
	const m = /^(\d+)\.(\d+)\.(\d+)$/.exec(v);
	if (!m) return null;
	return [Number(m[1]), Number(m[2]), Number(m[3])];
}

function compareSemver(a, b) {
	for (let i = 0; i < 3; i += 1) {
		if (a[i] !== b[i]) return a[i] - b[i];
	}
	return 0;
}

const args = parseArgs(process.argv.slice(2));
const rawVersion = (args.version ?? '').trim().replace(/^v/, '');
const repo = (args.repo ?? 'codingfragments/aifragments-factory').trim();
const checksumsPath = args.checksums;
const outputPath = args.output;

const parsedNew = parseStableSemver(rawVersion);
if (!parsedNew) {
	throw new Error(
		`Stable Homebrew formula requires strict X.Y.Z semver (got "${args.version ?? ''}"); prereleases are excluded from the stable tap`
	);
}
if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)) {
	throw new Error(`Invalid repository slug: "${repo}"`);
}
if (!checksumsPath || !outputPath) {
	throw new Error('Both --checksums and --output are required');
}

// Guard against rolling an existing newer stable formula backwards on older tag reruns (P1 #5).
if (fs.existsSync(outputPath)) {
	const existing = fs.readFileSync(outputPath, 'utf8');
	const m = /^\s*version\s+"([^"]+)"/m.exec(existing);
	if (m) {
		const parsedExisting = parseStableSemver(m[1].trim());
		if (parsedExisting && compareSemver(parsedNew, parsedExisting) < 0) {
			throw new Error(
				`Refusing to downgrade ${outputPath} from ${m[1].trim()} to older version ${rawVersion}`
			);
		}
	}
}

const tag = `v${rawVersion}`;
const checksumText = fs.readFileSync(checksumsPath, 'utf8');
const hashes = new Map();
for (const line of checksumText.split('\n')) {
	const trimmed = line.trim();
	if (!trimmed) continue;
	const match = /^([0-9a-fA-F]{64})\s+\*?(.+)$/.exec(trimmed);
	if (!match) {
		throw new Error(`Malformed SHA256SUMS line: "${trimmed}"`);
	}
	hashes.set(path.basename(match[2].trim()), match[1].toLowerCase());
}

const targets = {
	macArm: `aifragments-factory-${tag}-aarch64-apple-darwin.tar.gz`,
	linuxArm: `aifragments-factory-${tag}-aarch64-unknown-linux-gnu.tar.gz`,
	linuxX64: `aifragments-factory-${tag}-x86_64-unknown-linux-gnu.tar.gz`
};

for (const [key, filename] of Object.entries(targets)) {
	if (!hashes.has(filename)) {
		throw new Error(`Missing SHA-256 entry for ${key} (${filename}) in ${checksumsPath}`);
	}
}

const baseDownload = `https://github.com/${repo}/releases/download/${tag}`;

const formula = `class AifragmentsFactory < Formula
  desc "Sovereign, harness-agnostic agentic coding factory"
  homepage "https://github.com/${repo}"
  version "${rawVersion}"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "${baseDownload}/${targets.macArm}"
      sha256 "${hashes.get(targets.macArm)}"
    end
  end

  on_linux do
    on_arm do
      url "${baseDownload}/${targets.linuxArm}"
      sha256 "${hashes.get(targets.linuxArm)}"
    end
    on_intel do
      url "${baseDownload}/${targets.linuxX64}"
      sha256 "${hashes.get(targets.linuxX64)}"
    end
  end

  def install
    bin.install "bin/factory"
    pkgshare.install Dir["share/aifragments-factory/*"]
    fish_completion.install "completions/factory.fish"
    zsh_completion.install "completions/_factory"
    bash_completion.install "completions/factory.bash"
  end

  service do
    run [opt_bin/"factory", "daemon", "run", "--bind", "127.0.0.1:4170"]
    keep_alive true
    log_path var/"log/aifragments-factory.log"
    error_log_path var/"log/aifragments-factory.log"
  end

  test do
    assert_match "factory #{version}", shell_output("#{bin}/factory version")
  end
end
`;

fs.mkdirSync(path.dirname(path.resolve(outputPath)), { recursive: true });
fs.writeFileSync(outputPath, formula, 'utf8');
console.log(`Rendered ${outputPath} for ${tag}`);
