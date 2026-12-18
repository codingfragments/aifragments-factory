#!/usr/bin/env node
/**
 * Reproducible documentation screenshot pipeline (`mise run docs-screenshots`).
 *
 * 1. Ensures `web/build` and the `factory` CLI binary exist (building them if missing; `mise run
 *    docs-screenshots` rebuilds both beforehand) and runs `factory daemon run --demo --web-dir
 *    web/build` on an ephemeral loopback port (never inferring Cargo features).
 * 2. Drives headless Chrome/Chromium via CDP with bounded command timeouts, socket-close rejection,
 *    live-connection (`● Live`) + view readiness + post-action DOM assertions, and real UI theme
 *    toggling.
 * 3. Runs `factory-tui`'s `TestBackend -> buffer_to_svg` exporter and rasterizes all 6 Ratatui TUI
 *    dark+light views with exact SVG dimensions and zero browser scrollbars.
 * 4. Stages all 36 PNGs in a sibling directory on the destination filesystem and swaps it into
 *    `docs/assets/screenshots/` with rollback only after every single view succeeds.
 */
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const OUT_DIR = path.join(ROOT, 'docs/assets/screenshots');
const VIEWPORT_W = 1280;
const SCALE = 2;
const CDP_CMD_TIMEOUT_MS = 15_000;

function findFreePort() {
	return new Promise((resolve, reject) => {
		const srv = net.createServer();
		srv.listen(0, '127.0.0.1', () => {
			const addr = srv.address();
			const port = typeof addr === 'object' && addr ? addr.port : 0;
			srv.close(() => resolve(port));
		});
		srv.on('error', reject);
	});
}

function findChromeBinary() {
	const candidates = [
		process.env.CHROME_BIN,
		'/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
		'/Applications/Chromium.app/Contents/MacOS/Chromium',
		'/usr/bin/chromium',
		'/usr/bin/chromium-browser',
		'/usr/bin/google-chrome'
	].filter(Boolean);
	for (const p of candidates) {
		if (fs.existsSync(p)) return p;
	}
	for (const name of ['google-chrome', 'chromium', 'chromium-browser']) {
		try {
			const found = execFileSync('which', [name], { encoding: 'utf8' }).trim();
			if (found) return found;
		} catch {
			// continue searching
		}
	}
	throw new Error(
		'Could not find Chrome or Chromium. Install Chrome/Chromium or set CHROME_BIN=/path/to/chrome.'
	);
}

function ensureFreshBuildAndBinary() {
	const webBuild = path.join(ROOT, 'web/build');
	const debugBin = path.join(ROOT, 'target/debug/factory');
	const releaseBin = path.join(ROOT, 'target/release/factory');

	// Always ensure web/build is present; if invoked directly outside `mise run docs-screenshots`, rebuild.
	if (!fs.existsSync(path.join(webBuild, 'index.html'))) {
		console.log('Building SvelteKit web/build...');
		execFileSync('pnpm', ['--dir', 'web', 'build'], { cwd: ROOT, stdio: 'inherit' });
	}
	let bin = fs.existsSync(debugBin) ? debugBin : fs.existsSync(releaseBin) ? releaseBin : null;
	if (!bin) {
		console.log('Building factory CLI binary...');
		execFileSync('cargo', ['build', '-p', 'factory-cli'], { cwd: ROOT, stdio: 'inherit' });
		bin = debugBin;
	}
	return { bin, webBuild };
}

async function waitForHttp(url, timeoutMs = 15_000, procRef = null) {
	const deadline = Date.now() + timeoutMs;
	while (Date.now() < deadline) {
		if (procRef && procRef.exitCode !== null) {
			throw new Error(`Process exited early with code ${procRef.exitCode} while waiting for ${url}`);
		}
		const remaining = deadline - Date.now();
		if (remaining <= 0) break;
		try {
			const resp = await fetch(url, {
				signal: AbortSignal.timeout(Math.min(2000, remaining))
			});
			if (resp.ok) return;
		} catch {
			// retry until overall deadline
		}
		const sleepMs = Math.min(150, deadline - Date.now());
		if (sleepMs <= 0) break;
		await new Promise((r) => setTimeout(r, sleepMs));
	}
	throw new Error(`Timed out waiting for ${url}`);
}

async function terminateProcess(proc) {
	if (!proc || proc.exitCode !== null || proc.signalCode !== null) return;
	await new Promise((resolve) => {
		let killTimer = null;
		let hardTimer = null;
		const done = () => {
			if (killTimer) clearTimeout(killTimer);
			if (hardTimer) clearTimeout(hardTimer);
			resolve();
		};
		proc.once('exit', done);
		killTimer = setTimeout(() => {
			try {
				proc.kill('SIGKILL');
			} catch {
				done();
				return;
			}
			// Keep waiting for the registered `exit` event after SIGKILL, with a bounded fallback.
			hardTimer = setTimeout(done, 2000);
		}, 3000);
		try {
			proc.kill('SIGTERM');
		} catch {
			done();
		}
	});
}

class CdpSession {
	constructor(ws) {
		this.ws = ws;
		this.seq = 1;
		this.pending = new Map();
		this.closed = false;

		const rejectAll = (reason) => {
			this.closed = true;
			for (const { reject, timer } of this.pending.values()) {
				clearTimeout(timer);
				reject(new Error(reason));
			}
			this.pending.clear();
		};

		ws.onmessage = (ev) => {
			const msg = JSON.parse(ev.data);
			if (msg.id && this.pending.has(msg.id)) {
				const { resolve, reject, timer } = this.pending.get(msg.id);
				clearTimeout(timer);
				this.pending.delete(msg.id);
				if (msg.error) reject(new Error(msg.error.message));
				else resolve(msg.result);
			}
		};
		ws.onclose = () => rejectAll('CDP WebSocket closed unexpectedly');
		ws.onerror = () => rejectAll('CDP WebSocket error');
	}

	send(method, params = {}, timeoutMs = CDP_CMD_TIMEOUT_MS) {
		if (this.closed) {
			return Promise.reject(new Error(`CDP session already closed (calling ${method})`));
		}
		return new Promise((resolve, reject) => {
			const id = this.seq++;
			const timer = setTimeout(() => {
				this.pending.delete(id);
				reject(new Error(`CDP command ${method} timed out after ${timeoutMs}ms`));
			}, timeoutMs);
			this.pending.set(id, { resolve, reject, timer });
			try {
				this.ws.send(JSON.stringify({ id, method, params }));
			} catch (err) {
				clearTimeout(timer);
				this.pending.delete(id);
				reject(err);
			}
		});
	}

	async evalJs(expression) {
		const res = await this.send('Runtime.evaluate', {
			expression,
			awaitPromise: true,
			returnByValue: true
		});
		if (res.exceptionDetails) {
			const detail =
				res.exceptionDetails.exception?.description ||
				res.exceptionDetails.text ||
				JSON.stringify(res.exceptionDetails);
			throw new Error(`Page JS error: ${detail}`);
		}
		return res.result?.value;
	}

	close() {
		this.closed = true;
		try {
			this.ws.close();
		} catch {
			// ignore
		}
	}
}

async function launchCdp(chromeBin, userDataDir) {
	const debugPort = await findFreePort();
	const proc = spawn(
		chromeBin,
		[
			'--headless=new',
			'--disable-gpu',
			'--no-sandbox',
			`--remote-debugging-port=${debugPort}`,
			`--user-data-dir=${userDataDir}`,
			`--window-size=${VIEWPORT_W},960`,
			'about:blank'
		],
		{ stdio: 'ignore' }
	);

	let spawnError = null;
	proc.on('error', (err) => {
		spawnError = err;
	});

	try {
		let wsUrl = null;
		const deadline = Date.now() + 15_000;
		while (Date.now() < deadline) {
			if (spawnError) throw spawnError;
			if (proc.exitCode !== null) {
				throw new Error(`Chrome exited prematurely with code ${proc.exitCode}`);
			}
			const remaining = deadline - Date.now();
			if (remaining <= 0) break;
			try {
				const resp = await fetch(`http://127.0.0.1:${debugPort}/json/list`, {
					signal: AbortSignal.timeout(Math.min(2000, remaining))
				});
				const pages = await resp.json();
				const page = pages.find((p) => p.type === 'page');
				if (page?.webSocketDebuggerUrl) {
					wsUrl = page.webSocketDebuggerUrl;
					break;
				}
			} catch {
				// wait for CDP
			}
			const sleepMs = Math.min(150, deadline - Date.now());
			if (sleepMs <= 0) break;
			await new Promise((r) => setTimeout(r, sleepMs));
		}
		if (!wsUrl) {
			throw new Error('Headless Chrome CDP did not expose a page target before timeout');
		}

		const ws = new WebSocket(wsUrl);
		await new Promise((resolve, reject) => {
			const timer = setTimeout(() => reject(new Error('CDP WebSocket handshake timed out')), 8000);
			ws.onopen = () => {
				clearTimeout(timer);
				resolve();
			};
			ws.onerror = () => {
				clearTimeout(timer);
				reject(new Error('CDP WebSocket handshake failed'));
			};
		});
		const cdp = new CdpSession(ws);
		await cdp.send('Page.enable');
		return { proc, cdp };
	} catch (err) {
		await terminateProcess(proc);
		throw err;
	}
}

async function main() {
	const chromeBin = findChromeBinary();
	const { bin: factoryBin, webBuild } = ensureFreshBuildAndBinary();
	const daemonPort = await findFreePort();
	const baseUrl = `http://127.0.0.1:${daemonPort}`;
	const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'factory-docs-shots-'));
	const chromeProfile = path.join(tmpDir, 'chrome-profile');
	const svgDir = path.join(tmpDir, 'tui-svgs');
	// Stage PNGs on the destination filesystem so directory swap via `renameSync` never crosses mounts.
	const outParent = path.dirname(OUT_DIR);
	fs.mkdirSync(outParent, { recursive: true });
	const runTag = `${process.pid}-${Date.now()}`;
	const stageOutDir = path.join(outParent, `.screenshots-stage-${runTag}`);
	const backupOutDir = path.join(outParent, `.screenshots-backup-${runTag}`);
	fs.mkdirSync(stageOutDir, { recursive: true });

	// Always pass `--web-dir web/build` explicitly so stale/non-embedded binaries never cause 404s or stale captures.
	const daemonArgs = [
		'daemon',
		'run',
		'--demo',
		'--bind',
		`127.0.0.1:${daemonPort}`,
		'--web-dir',
		webBuild
	];

	let daemonProc = null;
	let chromeProc = null;
	let cdp = null;
	const produced = new Set();

	try {
		// 1. Export deterministic TUI SVGs from Rust TestBackend
		console.log('1/3 Exporting Ratatui TUI SVGs from TestBackend...');
		execFileSync(
			'cargo',
			['test', '-p', 'factory-tui', 'export_tui_visual_proof_svgs_when_requested'],
			{
				cwd: ROOT,
				env: { ...process.env, FACTORY_EXPORT_TUI_SVGS: svgDir },
				stdio: 'inherit'
			}
		);

		// 2. Start live `factory daemon run --demo --web-dir web/build`
		console.log(`2/3 Starting factory daemon on ${baseUrl} (--web-dir web/build)...`);
		daemonProc = spawn(factoryBin, daemonArgs, { cwd: ROOT, stdio: 'ignore' });
		let daemonSpawnErr = null;
		daemonProc.on('error', (err) => {
			daemonSpawnErr = err;
		});
		await waitForHttp(`${baseUrl}/api/health`, 15_000, daemonProc);
		if (daemonSpawnErr) throw daemonSpawnErr;
		await waitForHttp(`${baseUrl}/`, 15_000, daemonProc);

		const launched = await launchCdp(chromeBin, chromeProfile);
		chromeProc = launched.proc;
		cdp = launched.cdp;

		const navigateChecked = async (url) => {
			const nav = await cdp.send('Page.navigate', { url });
			if (nav.errorText) {
				throw new Error(`Navigation to ${url} failed: ${nav.errorText}`);
			}
		};

		const waitForBodyText = async (needle, timeoutMs = 8000) => {
			await cdp.evalJs(`(async () => {
				const deadline = Date.now() + ${timeoutMs};
				while (Date.now() < deadline) {
					if (document.body && document.body.innerText.includes(${JSON.stringify(needle)})) return true;
					await new Promise((r) => setTimeout(r, 100));
				}
				throw new Error("Timed out waiting for expected UI text: " + ${JSON.stringify(needle)});
			})()`);
		};

		/**
		 * Switch theme via the real reactive ThemeStore button in the top bar so `dataset.theme`
		 * AND the visible switcher button label stay 100% synchronized.
		 */
		const setThemeViaUiButton = async (desiredTheme) => {
			// `+layout.svelte` displays the CURRENT active theme's `shortLabel` (`☾ Macchiato` / `☀ Latte`).
			const expectedButtonLabel = desiredTheme === 'macchiato' ? 'Macchiato' : 'Latte';
			await cdp.evalJs(`(async () => {
				const findToggle = () => [...document.querySelectorAll("header button")].find((b) => {
					const t = b.textContent || "";
					return t.includes("Latte") || t.includes("Macchiato");
				});
				const btn = findToggle();
				if (!btn) throw new Error("Theme switcher button not found in header");
				if (document.documentElement.dataset.theme !== ${JSON.stringify(desiredTheme)}) {
					btn.click();
				}
				const deadline = Date.now() + 3000;
				while (Date.now() < deadline) {
					const curBtn = findToggle();
					if (
						document.documentElement.dataset.theme === ${JSON.stringify(desiredTheme)} &&
						curBtn &&
						(curBtn.textContent || "").includes(${JSON.stringify(expectedButtonLabel)})
					) {
						return true;
					}
					await new Promise((r) => setTimeout(r, 50));
				}
				throw new Error("Theme failed to synchronize to " + ${JSON.stringify(desiredTheme)});
			})()`);
		};

		const waitForLiveConnected = async (timeoutMs = 8000) => {
			await cdp.evalJs(`(async () => {
				const deadline = Date.now() + ${timeoutMs};
				while (Date.now() < deadline) {
					const liveBtn = [...document.querySelectorAll("header button")].find((b) =>
						(b.textContent || "").includes("● Live")
					);
					if (liveBtn) return true;
					await new Promise((r) => setTimeout(r, 100));
				}
				throw new Error("Timed out waiting for live daemon SSE connection (● Live indicator missing; static fallback may be active)");
			})()`);
		};

		const captureWebPair = async (spec) => {
			await cdp.send('Emulation.setDeviceMetricsOverride', {
				width: VIEWPORT_W,
				height: spec.initialHeight ?? 960,
				deviceScaleFactor: SCALE,
				mobile: false
			});
			await cdp.send('Page.stopLoading').catch(() => {});
			await navigateChecked(`${baseUrl}${spec.route}`);
			await new Promise((r) => setTimeout(r, 450));
			await waitForLiveConnected();
			await waitForBodyText(spec.waitForText);

			if (spec.action) {
				await waitForLiveConnected();
				await cdp.evalJs(spec.action);
				if (spec.postActionText) {
					await waitForBodyText(spec.postActionText);
				}
				await new Promise((r) => setTimeout(r, 250));
			}

			const metrics = await cdp.send('Page.getLayoutMetrics');
			const fullH = Math.min(
				spec.maxHeight ?? 1850,
				Math.max(760, Math.ceil(metrics.contentSize.height))
			);
			await cdp.send('Emulation.setDeviceMetricsOverride', {
				width: VIEWPORT_W,
				height: fullH,
				deviceScaleFactor: SCALE,
				mobile: false
			});

			for (const theme of ['macchiato', 'latte']) {
				await waitForLiveConnected();
				await setThemeViaUiButton(theme);
				await new Promise((r) => setTimeout(r, 150));
				await waitForLiveConnected();
				const shot = await cdp.send('Page.captureScreenshot', {
					format: 'png',
					captureBeyondViewport: true
				});
				const suffix = theme === 'macchiato' ? 'dark' : 'light';
				const fileName = `${spec.name}-${suffix}.png`;
				const dest = path.join(stageOutDir, fileName);
				fs.writeFileSync(dest, Buffer.from(shot.data, 'base64'));
				produced.add(fileName);
				console.log(`  ✓ ${fileName} (${Math.round(fs.statSync(dest).size / 1024)} KB)`);
			}
		};

		const webSpecs = [
			{
				name: 'web-board',
				route: '/',
				waitForText: 'Parallel Swimlane Board',
				maxHeight: 1080
			},
			{
				name: 'web-new-requirement',
				route: '/',
				waitForText: '+ New Requirement',
				action: `(() => {
					const b = [...document.querySelectorAll("button")].find((x) => x.textContent.includes("+ New Requirement"));
					if (!b) throw new Error("+ New Requirement button missing");
					b.click();
				})()`,
				postActionText: 'Start New Requirement',
				maxHeight: 960
			},
			{
				name: 'web-dag',
				route: '/runs/run-atlas-stacked-v2',
				waitForText: 'TASK-HISTORY DAG GRAPH',
				maxHeight: 1850
			},
			{
				name: 'web-dag-conflict',
				route: '/runs/run-atlas-stacked-v2',
				waitForText: 'TASK-HISTORY DAG GRAPH',
				action: `(async () => {
					const cb = document.querySelector("input[type=checkbox]");
					if (!cb) throw new Error("Show superseded plans checkbox missing");
					if (cb.checked) cb.click();
					await new Promise((r) => setTimeout(r, 200));
					const scroller = document.querySelector(".overflow-x-auto");
					if (!scroller) throw new Error("DAG horizontal scroller missing");
					scroller.scrollLeft = scroller.scrollWidth;
					const node = document.querySelector('g[aria-label*="Verify Conflict Resolution"]');
					if (!node) throw new Error("Verify Conflict Resolution DAG node missing");
					node.dispatchEvent(new MouseEvent("click", { bubbles: true }));
				})()`,
				postActionText: 'Merge Verifier Report',
				maxHeight: 1650
			},
			{
				name: 'web-gates-brief',
				route: '/runs/run-m2-ssh',
				waitForText: 'Plan Review: SshTransport',
				maxHeight: 1350
			},
			{
				name: 'web-feedback',
				route: '/',
				waitForText: 'Parallel Swimlane Board',
				action: `(() => {
					const b = [...document.querySelectorAll("header button")].find((x) => x.textContent.includes("Feedback"));
					if (!b) throw new Error("Global Feedback button missing");
					b.click();
				})()`,
				postActionText: 'Local Dogfooding Feedback',
				maxHeight: 960
			},
			{
				name: 'web-hub-personas',
				route: '/hub?tab=personas',
				waitForText: 'Merge Verifier',
				maxHeight: 1350
			},
			{
				name: 'web-hub-workflows',
				route: '/hub?tab=workflows',
				waitForText: 'refactor-stacked-v2',
				action: `(() => {
					const b = [...document.querySelectorAll("button")].find((x) => x.textContent.includes("refactor-stacked-v2"));
					if (!b) throw new Error("refactor-stacked-v2 button missing");
					b.click();
				})()`,
				postActionText: 'PER-CHANGE LOOP',
				maxHeight: 1350
			},
			{
				name: 'web-hub-skills',
				route: '/hub?tab=skills',
				waitForText: 'PERSONA-LAYER MCP OPT-IN DECLARATIONS',
				maxHeight: 1600
			},
			{
				name: 'web-hub-memory',
				route: '/hub?tab=memory',
				waitForText: 'AWARENESS FEED',
				maxHeight: 1850
			},
			{
				name: 'web-hub-nodes',
				route: '/hub?tab=nodes',
				waitForText: 'COMPUTE WORKER NODES',
				maxHeight: 1150
			},
			{
				name: 'web-hub-telemetry',
				route: '/hub?tab=telemetry',
				waitForText: 'TOTAL COST',
				maxHeight: 960
			}
		];

		console.log('Capturing Web Mission Control UI (dark + light)...');
		for (const spec of webSpecs) {
			await captureWebPair(spec);
		}

		// 3. Rasterize exported Ratatui TUI SVGs using exact SVG dimensions & overflow:hidden (zero scrollbars!)
		console.log('3/3 Rasterizing Ratatui TUI SVGs (dark + light)...');
		const svgFiles = fs
			.readdirSync(svgDir)
			.filter((f) => f.endsWith('.svg'))
			.sort();
		if (svgFiles.length !== 12) {
			throw new Error(`Expected 12 TUI SVGs from factory-tui exporter, got ${svgFiles.length}`);
		}
		for (const file of svgFiles) {
			const svgText = fs.readFileSync(path.join(svgDir, file), 'utf8');
			const wMatch = /width="(\d+(?:\.\d+)?)"/.exec(svgText);
			const hMatch = /height="(\d+(?:\.\d+)?)"/.exec(svgText);
			if (!wMatch || !hMatch) {
				throw new Error(`SVG ${file} missing explicit width/height attributes`);
			}
			const svgW = Math.ceil(Number(wMatch[1]));
			const svgH = Math.ceil(Number(hMatch[1]));
			const html = `<!doctype html><html style="margin:0;padding:0;overflow:hidden;"><body style="margin:0;padding:0;overflow:hidden;background:transparent;"><div style="display:block;width:${svgW}px;height:${svgH}px;overflow:hidden;">${svgText.replace('<svg ', '<svg style="display:block" ')}</div></body></html>`;
			const dataUrl = `data:text/html;charset=utf-8,${encodeURIComponent(html)}`;
			await cdp.send('Emulation.setDeviceMetricsOverride', {
				width: svgW,
				height: svgH,
				deviceScaleFactor: SCALE,
				mobile: false
			});
			await navigateChecked(dataUrl);
			await new Promise((r) => setTimeout(r, 250));
			const { data } = await cdp.send('Page.captureScreenshot', { format: 'png' });
			const outName = file.replace(/\.svg$/, '.png');
			const dest = path.join(stageOutDir, outName);
			fs.writeFileSync(dest, Buffer.from(data, 'base64'));
			produced.add(outName);
			console.log(`  ✓ ${outName} (${Math.round(fs.statSync(dest).size / 1024)} KB)`);
		}

		const expectedTotal = webSpecs.length * 2 + 12;
		if (produced.size !== expectedTotal) {
			throw new Error(`Expected ${expectedTotal} screenshots, generated ${produced.size}`);
		}

		// Replace `docs/assets/screenshots/` via same-filesystem directory swap with rollback on failure.
		if (fs.existsSync(OUT_DIR)) {
			fs.renameSync(OUT_DIR, backupOutDir);
			try {
				fs.renameSync(stageOutDir, OUT_DIR);
			} catch (err) {
				try {
					fs.renameSync(backupOutDir, OUT_DIR);
				} catch {
					// preserve original error
				}
				throw err;
			}
			fs.rmSync(backupOutDir, { recursive: true, force: true });
		} else {
			fs.renameSync(stageOutDir, OUT_DIR);
		}
		console.log(`\nDone! Verified and published ${produced.size} screenshots into docs/assets/screenshots/.`);
	} finally {
		if (cdp) cdp.close();
		await Promise.all([terminateProcess(chromeProc), terminateProcess(daemonProc)]);
		for (const cleanupPath of [stageOutDir, tmpDir]) {
			try {
				if (fs.existsSync(cleanupPath)) {
					fs.rmSync(cleanupPath, { recursive: true, force: true });
				}
			} catch {
				// ignore temp cleanup errors
			}
		}
	}
}

main().catch((err) => {
	console.error(err);
	process.exit(1);
});
