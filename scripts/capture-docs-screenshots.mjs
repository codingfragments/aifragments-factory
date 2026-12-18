#!/usr/bin/env node
/**
 * Reproducible documentation screenshot pipeline (`mise run docs-screenshots`).
 *
 * 1. Boots the real self-contained `factory daemon run --demo` (embedded SvelteKit Web UI
 *    or `--web-dir web/build`) on an ephemeral loopback port.
 * 2. Drives headless Chrome/Chromium via CDP (zero extra npm deps) to capture crisp
 *    Catppuccin Macchiato (dark) and Catppuccin Latte (light) PNG pairs for every Web UI view.
 * 3. Runs `factory-tui`'s deterministic `TestBackend -> buffer_to_svg` exporter and rasterizes
 *    all 6 Ratatui TUI dark+light views to PNGs.
 *
 * Outputs canonical evergreen files under `docs/assets/screenshots/`.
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
			// keep looking
		}
	}
	throw new Error(
		'Could not find Chrome or Chromium. Install Chrome/Chromium or set CHROME_BIN=/path/to/chrome.'
	);
}

function resolveFactoryBinary() {
	const releaseBin = path.join(ROOT, 'target/release/factory');
	if (fs.existsSync(releaseBin)) {
		return { bin: releaseBin, needsWebDir: false };
	}
	const debugBin = path.join(ROOT, 'target/debug/factory');
	if (fs.existsSync(debugBin)) {
		return { bin: debugBin, needsWebDir: true };
	}
	console.log('Building release `factory` binary with embedded Web UI...');
	execFileSync('pnpm', ['--dir', 'web', 'build'], { cwd: ROOT, stdio: 'inherit' });
	execFileSync('cargo', ['build', '--release', '-p', 'factory-cli', '--features', 'embed-web'], {
		cwd: ROOT,
		stdio: 'inherit'
	});
	return { bin: releaseBin, needsWebDir: false };
}

async function waitForHttp(url, timeoutMs = 15_000) {
	const deadline = Date.now() + timeoutMs;
	while (Date.now() < deadline) {
		try {
			const resp = await fetch(url);
			if (resp.ok) return;
		} catch {
			// retry
		}
		await new Promise((r) => setTimeout(r, 150));
	}
	throw new Error(`Timed out waiting for ${url}`);
}

class CdpSession {
	constructor(ws) {
		this.ws = ws;
		this.seq = 1;
		this.pending = new Map();
		ws.onmessage = (ev) => {
			const msg = JSON.parse(ev.data);
			if (msg.id && this.pending.has(msg.id)) {
				const { resolve, reject } = this.pending.get(msg.id);
				this.pending.delete(msg.id);
				if (msg.error) reject(new Error(msg.error.message));
				else resolve(msg.result);
			}
		};
	}

	send(method, params = {}) {
		return new Promise((resolve, reject) => {
			const id = this.seq++;
			this.pending.set(id, { resolve, reject });
			this.ws.send(JSON.stringify({ id, method, params }));
		});
	}

	async evalJs(expression) {
		const res = await this.send('Runtime.evaluate', {
			expression,
			awaitPromise: true,
			returnByValue: true
		});
		if (res.exceptionDetails) {
			throw new Error(`Page JS error: ${JSON.stringify(res.exceptionDetails)}`);
		}
		return res.result?.value;
	}

	close() {
		this.ws.close();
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

	let wsUrl = null;
	const deadline = Date.now() + 15_000;
	while (Date.now() < deadline) {
		try {
			const pages = await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json();
			const page = pages.find((p) => p.type === 'page');
			if (page?.webSocketDebuggerUrl) {
				wsUrl = page.webSocketDebuggerUrl;
				break;
			}
		} catch {
			// wait for CDP
		}
		await new Promise((r) => setTimeout(r, 150));
	}
	if (!wsUrl) {
		proc.kill();
		throw new Error('Headless Chrome CDP failed to start');
	}

	const ws = new WebSocket(wsUrl);
	await new Promise((resolve, reject) => {
		ws.onopen = resolve;
		ws.onerror = reject;
	});
	const cdp = new CdpSession(ws);
	await cdp.send('Page.enable');
	return { proc, cdp };
}

async function main() {
	fs.mkdirSync(OUT_DIR, { recursive: true });
	const chromeBin = findChromeBinary();
	const { bin: factoryBin, needsWebDir } = resolveFactoryBinary();
	const daemonPort = await findFreePort();
	const baseUrl = `http://127.0.0.1:${daemonPort}`;
	const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'factory-docs-shots-'));
	const chromeProfile = path.join(tmpDir, 'chrome-profile');
	const svgDir = path.join(tmpDir, 'tui-svgs');

	const daemonArgs = ['daemon', 'run', '--demo', '--bind', `127.0.0.1:${daemonPort}`];
	if (needsWebDir) {
		const webBuild = path.join(ROOT, 'web/build');
		if (!fs.existsSync(path.join(webBuild, 'index.html'))) {
			execFileSync('pnpm', ['--dir', 'web', 'build'], { cwd: ROOT, stdio: 'inherit' });
		}
		daemonArgs.push('--web-dir', webBuild);
	}

	let daemonProc = null;
	let chromeProc = null;
	let cdp = null;

	try {
		// 1. Export deterministic TUI SVGs from Rust TestBackend
		console.log('1/3 Exporting deterministic Ratatui TUI SVGs...');
		execFileSync(
			'cargo',
			['test', '-p', 'factory-tui', 'export_tui_visual_proof_svgs_when_requested'],
			{
				cwd: ROOT,
				env: { ...process.env, FACTORY_EXPORT_TUI_SVGS: svgDir },
				stdio: 'inherit'
			}
		);

		// 2. Start live embedded `factory daemon run --demo`
		console.log(`2/3 Starting embedded factory daemon on ${baseUrl}...`);
		daemonProc = spawn(factoryBin, daemonArgs, { cwd: ROOT, stdio: 'ignore' });
		await waitForHttp(`${baseUrl}/api/health`);
		await waitForHttp(`${baseUrl}/`);

		const launched = await launchCdp(chromeBin, chromeProfile);
		chromeProc = launched.proc;
		cdp = launched.cdp;

		const captureWebPair = async (name, route, actionJs, options = {}) => {
			// Reset cleanly via about:blank so any prior EventSource closes immediately before navigating.
			await cdp.send('Page.navigate', { url: 'about:blank' });
			await new Promise((r) => setTimeout(r, 80));
			await cdp.send('Emulation.setDeviceMetricsOverride', {
				width: VIEWPORT_W,
				height: options.initialHeight ?? 960,
				deviceScaleFactor: SCALE,
				mobile: false
			});
			await cdp.send('Page.navigate', { url: `${baseUrl}${route}` });
			await new Promise((r) => setTimeout(r, 900));
			if (options.waitForText) {
				await cdp.evalJs(`(async () => {
					const deadline = Date.now() + 8000;
					while (Date.now() < deadline) {
						if (document.body && document.body.innerText.includes(${JSON.stringify(options.waitForText)})) return true;
						await new Promise((r) => setTimeout(r, 100));
					}
					throw new Error("Timed out waiting for text: " + ${JSON.stringify(options.waitForText)});
				})()`);
			}
			if (actionJs) {
				await cdp.evalJs(actionJs);
				await new Promise((r) => setTimeout(r, 450));
			}

			const metrics = await cdp.send('Page.getLayoutMetrics');
			const fullH = Math.min(
				options.maxHeight ?? 1850,
				Math.max(760, Math.ceil(metrics.contentSize.height))
			);
			await cdp.send('Emulation.setDeviceMetricsOverride', {
				width: VIEWPORT_W,
				height: fullH,
				deviceScaleFactor: SCALE,
				mobile: false
			});

			for (const theme of ['macchiato', 'latte']) {
				await cdp.evalJs(`(() => {
					localStorage.setItem("factory.theme", ${JSON.stringify(theme)});
					document.documentElement.dataset.theme = ${JSON.stringify(theme)};
				})()`);
				await new Promise((r) => setTimeout(r, 200));
				const shot = await cdp.send('Page.captureScreenshot', {
					format: 'png',
					captureBeyondViewport: true
				});
				const suffix = theme === 'macchiato' ? 'dark' : 'light';
				const dest = path.join(OUT_DIR, `${name}-${suffix}.png`);
				fs.writeFileSync(dest, Buffer.from(shot.data, 'base64'));
				console.log(`  ✓ ${path.relative(ROOT, dest)} (${Math.round(fs.statSync(dest).size / 1024)} KB)`);
			}
		};

		const webSpecs = [
			{ name: 'web-board', route: '/', action: null, options: { maxHeight: 1080 } },
			{
				name: 'web-new-requirement',
				route: '/',
				action: `(() => {
					const b = [...document.querySelectorAll("button")].find((x) => x.textContent.includes("+ New Requirement"));
					if (b) b.click();
				})()`,
				options: { maxHeight: 960 }
			},
			{
				name: 'web-dag',
				route: '/runs/run-atlas-stacked-v2',
				action: null,
				options: { maxHeight: 1850 }
			},
			{
				name: 'web-dag-conflict',
				route: '/runs/run-atlas-stacked-v2',
				action: `(() => {
					const cb = document.querySelector("input[type=checkbox]");
					if (cb && cb.checked) cb.click();
					setTimeout(() => {
						const scroller = document.querySelector(".overflow-x-auto");
						if (scroller) scroller.scrollLeft = scroller.scrollWidth;
						const node = document.querySelector('g[aria-label*="Verify Conflict Resolution"]');
						if (node) node.dispatchEvent(new MouseEvent("click", { bubbles: true }));
					}, 150);
				})()`,
				options: { maxHeight: 1650 }
			},
			{
				name: 'web-gates-brief',
				route: '/runs/run-m2-ssh',
				action: null,
				options: { maxHeight: 1350 }
			},
			{
				name: 'web-feedback',
				route: '/',
				action: `(() => {
					const b = [...document.querySelectorAll("button")].find((x) => x.textContent.includes("Feedback"));
					if (b) b.click();
				})()`,
				options: { maxHeight: 960 }
			},
			{ name: 'web-hub-personas', route: '/hub?tab=personas', action: null, options: { maxHeight: 1350 } },
			{
				name: 'web-hub-workflows',
				route: '/hub?tab=workflows',
				action: `(() => {
					const b = [...document.querySelectorAll("button")].find((x) => x.textContent.includes("refactor-stacked-v2"));
					if (b) b.click();
				})()`,
				options: { maxHeight: 1350, waitForText: 'refactor-stacked-v2' }
			},
			{ name: 'web-hub-skills', route: '/hub?tab=skills', action: null, options: { maxHeight: 1600 } },
			{ name: 'web-hub-memory', route: '/hub?tab=memory', action: null, options: { maxHeight: 1850 } },
			{ name: 'web-hub-nodes', route: '/hub?tab=nodes', action: null, options: { maxHeight: 1150 } },
			{ name: 'web-hub-telemetry', route: '/hub?tab=telemetry', action: null, options: { maxHeight: 960 } }
		];

		console.log('Capturing Web Mission Control UI (dark + light)...');
		for (const spec of webSpecs) {
			await captureWebPair(spec.name, spec.route, spec.action, spec.options);
		}

		// 3. Rasterize exported Ratatui TUI SVGs to crisp Retina 2x PNGs
		console.log('3/3 Rasterizing Ratatui TUI SVGs (dark + light)...');
		const svgFiles = fs
			.readdirSync(svgDir)
			.filter((f) => f.endsWith('.svg'))
			.sort();
		for (const file of svgFiles) {
			const svgText = fs.readFileSync(path.join(svgDir, file), 'utf8');
			const html = `<!doctype html><html><body style="margin:0;padding:0;background:transparent;">${svgText}</body></html>`;
			const dataUrl = `data:text/html;charset=utf-8,${encodeURIComponent(html)}`;
			await cdp.send('Emulation.setDeviceMetricsOverride', {
				width: 1260,
				height: 782,
				deviceScaleFactor: SCALE,
				mobile: false
			});
			await cdp.send('Page.navigate', { url: dataUrl });
			await new Promise((r) => setTimeout(r, 300));
			const { data } = await cdp.send('Page.captureScreenshot', { format: 'png' });
			const outName = file.replace(/\.svg$/, '.png');
			const dest = path.join(OUT_DIR, outName);
			fs.writeFileSync(dest, Buffer.from(data, 'base64'));
			console.log(`  ✓ ${path.relative(ROOT, dest)} (${Math.round(fs.statSync(dest).size / 1024)} KB)`);
		}

		console.log(`\nDone! Generated ${fs.readdirSync(OUT_DIR).filter((f) => f.endsWith('.png')).length} screenshots in docs/assets/screenshots/.`);
	} finally {
		if (cdp) {
			try {
				cdp.close();
			} catch {
				// ignore
			}
		}
		if (chromeProc) chromeProc.kill();
		if (daemonProc) daemonProc.kill();
		await new Promise((r) => setTimeout(r, 250));
		try {
			fs.rmSync(tmpDir, { recursive: true, force: true });
		} catch {
			// ignore temp cleanup errors
		}
	}
}

main().catch((err) => {
	console.error(err);
	process.exit(1);
});
