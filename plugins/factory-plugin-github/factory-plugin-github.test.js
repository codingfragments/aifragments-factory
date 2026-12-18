import { describe, expect, test } from 'bun:test';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const PLUGIN_PATH = resolve(import.meta.dir, 'factory-plugin-github.mjs');

function makeFakeGhDir(scriptBody) {
	const dir = mkdtempSync(join(tmpdir(), 'factory-gh-plugin-test-'));
	const ghBin = join(dir, 'gh');
	writeFileSync(ghBin, `#!/usr/bin/env node\n${scriptBody}\n`, 'utf8');
	chmodSync(ghBin, 0o755);
	return dir;
}

function invokePlugin(rpcRequest, fakeBinDir, extraEnv = {}) {
	const stdout = execFileSync(process.execPath, [PLUGIN_PATH], {
		input: JSON.stringify(rpcRequest) + '\n',
		encoding: 'utf8',
		env: {
			...process.env,
			...extraEnv,
			PATH: `${fakeBinDir}:${process.env.PATH || ''}`
		}
	});
	return JSON.parse(stdout.trim());
}

describe('factory-plugin-github tracker JSON-RPC 2.0 methods', () => {
	test('tracker.poll_issues handles equal-timestamp changing limits, 10 filtered pages without stalling, case normalization & strict validation', () => {
		const fakeDir = makeFakeGhDir(`
			const args = process.argv.slice(2);
			const field = (prefix) => {
				for (let i = 0; i < args.length; i++) {
					if (args[i] === '-f' && args[i + 1]?.startsWith(prefix)) {
						return args[i + 1].slice(prefix.length);
					}
				}
				return null;
			};
			const mode = process.env.GH_MODE || 'ties';
			const since = field('since=');
			const page = Number(field('page=') || '1');
			const perPage = Number(field('per_page=') || '100');
			// Shared chronological strict-greater filter (Date.parse(updated_at) > Date.parse(since))
			// so all fixtures enforce true instant comparison (Pass 6 P2)!
			const applyStrictSince = (arr) =>
				since ? arr.filter((x) => Date.parse(x.updated_at) > Date.parse(since)) : arr;
			if (process.env.GH_SINCE_LOG) {
				require('node:fs').appendFileSync(process.env.GH_SINCE_LOG, (since || '') + '\\n');
			}
			if (mode === 'bad_bool') {
				process.stdout.write(JSON.stringify([{ number: true, title: 'Bool', updated_at: '2026-12-20T00:00:00Z' }]));
				process.exit(0);
			}
			if (mode === 'bad_str_num') {
				process.stdout.write(JSON.stringify([{ number: '42', title: 'Str', updated_at: '2026-12-20T00:00:00Z' }]));
				process.exit(0);
			}
			if (mode === 'bad_date') {
				process.stdout.write(JSON.stringify([{ number: 42, title: 'BadDate', updated_at: 'not-a-date' }]));
				process.exit(0);
			}
			if (mode === 'bad_feb30') {
				process.stdout.write(JSON.stringify([{ number: 42, title: 'Feb30', updated_at: '2026-02-30T00:00:00Z' }]));
				process.exit(0);
			}
			if (mode === 'tz_offsets') {
				// 13:00+02:00 is 11:00Z (EARLIER than 12:00Z!) — canonical UTC comparison must pick 12:00Z!
				process.stdout.write(JSON.stringify([
					{ number: 20, title: 'UTC12', body: '', html_url: 'https://github.com/acme/api/issues/20', labels: [], state: 'open', updated_at: '2026-12-10T12:00:00Z' },
					{ number: 21, title: 'Plus2', body: '', html_url: 'https://github.com/acme/api/issues/21', labels: [], state: 'open', updated_at: '2026-12-10T13:00:00+02:00' }
				]));
				process.exit(0);
			}
			if (mode === 'mutated_closed_a') {
				// Issue #10 ('A') was closed between polls -> page shifted to [B (#11), C (#12), D (#13)]!
				const arr = applyStrictSince([
					{ number: 11, node_id: 'I_11', title: 'B', body: 'Body B', html_url: 'https://github.com/Acme/API/issues/11', labels: [{ name: 'factory-intake' }], milestone: { title: 'M2b' }, state: 'open', updated_at: '2026-12-10T10:00:00Z' },
					{ number: 12, node_id: 'I_12', title: 'C', body: 'Body C', html_url: 'https://github.com/Acme/API/issues/12', labels: [{ name: 'factory-intake' }], milestone: { title: 'M2b' }, state: 'open', updated_at: '2026-12-10T10:00:00Z' },
					{ number: 13, node_id: 'I_13', title: 'D', body: 'Body D', html_url: 'https://github.com/Acme/API/issues/13', labels: [{ name: 'factory-intake' }], milestone: { title: 'M2b' }, state: 'open', updated_at: '2026-12-10T10:00:00Z' }
				]);
				process.stdout.write(JSON.stringify(arr));
				process.exit(0);
			}
			if (mode === 'reordered_tied_prefix') {
				// Equal-timestamp reorder where #12 ('C') moves ahead of unchanged #11 ('B'): [C, B, A, D, E]!
				const arr = applyStrictSince([
					{ number: 12, node_id: 'I_12', title: 'C', body: 'Body C', html_url: 'https://github.com/Acme/API/issues/12', labels: [{ name: 'factory-intake' }], milestone: { title: 'M2b' }, state: 'open', updated_at: '2026-12-10T10:00:00Z' },
					{ number: 11, node_id: 'I_11', title: 'B', body: 'Body B', html_url: 'https://github.com/Acme/API/issues/11', labels: [{ name: 'factory-intake' }], milestone: { title: 'M2b' }, state: 'open', updated_at: '2026-12-10T10:00:00Z' },
					{ number: 10, node_id: 'I_10', title: 'A', body: 'Body A', html_url: 'https://github.com/Acme/API/issues/10', labels: [{ name: 'factory-intake' }], milestone: { title: 'M2b' }, state: 'open', updated_at: '2026-12-10T10:00:00Z' },
					{ number: 13, node_id: 'I_13', title: 'D', body: 'Body D', html_url: 'https://github.com/Acme/API/issues/13', labels: [{ name: 'factory-intake' }], milestone: { title: 'M2b' }, state: 'open', updated_at: '2026-12-10T10:00:00Z' },
					{ number: 14, node_id: 'I_14', title: 'E', body: 'Body E', html_url: 'https://github.com/Acme/API/issues/14', labels: [{ name: 'factory-intake' }], milestone: { title: 'M2b' }, state: 'open', updated_at: '2026-12-15T12:00:00Z' }
				]);
				process.stdout.write(JSON.stringify(arr));
				process.exit(0);
			}
			if (mode === 'same_ts_mid_poll_closure') {
				// Pass 6 P1 reproduction: #1..#101 all at T, #102 at T+1s; #1 closes after request 1!
				const fs = require('node:fs');
				const callFile = process.env.GH_CALL_COUNT_FILE;
				const calls = fs.existsSync(callFile) ? Number(fs.readFileSync(callFile, 'utf8')) : 0;
				fs.writeFileSync(callFile, String(calls + 1), 'utf8');
				const items = [];
				const startNum = calls >= 1 ? 2 : 1;
				for (let n = startNum; n <= 101; n++) {
					items.push({
						number: n,
						node_id: 'I_' + n,
						title: 'SameT ' + n,
						body: '',
						html_url: 'https://github.com/acme/api/issues/' + n,
						labels: [],
						state: 'open',
						updated_at: '2026-12-10T10:00:00Z'
					});
				}
				items.push({
					number: 102,
					node_id: 'I_102',
					title: 'NextT 102',
					body: '',
					html_url: 'https://github.com/acme/api/issues/102',
					labels: [],
					state: 'open',
					updated_at: '2026-12-10T10:00:01Z'
				});
				const filtered = applyStrictSince(items);
				process.stdout.write(JSON.stringify(filtered.slice((page - 1) * perPage, page * perPage)));
				process.exit(0);
			}
			if (mode === 'mid_poll_closure') {
				// Simulate issue #1 closing AFTER the 1st gh api request WITHIN THE SAME single poll!
				const fs = require('node:fs');
				const callFile = process.env.GH_CALL_COUNT_FILE;
				const calls = fs.existsSync(callFile) ? Number(fs.readFileSync(callFile, 'utf8')) : 0;
				fs.writeFileSync(callFile, String(calls + 1), 'utf8');
				const items = [];
				const startNum = calls >= 1 ? 2 : 1;
				for (let n = startNum; n <= 102; n++) {
					const ts = new Date(Date.UTC(2026, 11, 1, 0, 0, n)).toISOString();
					items.push({
						number: n,
						node_id: 'I_' + n,
						title: 'Issue ' + n,
						body: '',
						html_url: 'https://github.com/acme/api/issues/' + n,
						labels: [],
						state: 'open',
						updated_at: ts
					});
				}
				const filtered = applyStrictSince(items);
				process.stdout.write(JSON.stringify(filtered.slice((page - 1) * perPage, page * perPage)));
				process.exit(0);
			}
			if (mode === 'two_pages_102_initial' || mode === 'two_pages_102_closed_1') {
				// 102 issues with distinct ascending timestamps; STRICT > upstream since semantics!
				const items = [];
				const startNum = mode === 'two_pages_102_closed_1' ? 2 : 1;
				for (let n = startNum; n <= 102; n++) {
					const ts = new Date(Date.UTC(2026, 11, 1, 0, 0, n)).toISOString();
					items.push({
						number: n,
						node_id: 'I_' + n,
						title: 'Issue ' + n,
						body: '',
						html_url: 'https://github.com/acme/api/issues/' + n,
						labels: [],
						state: 'open',
						updated_at: ts
					});
				}
				const filtered = applyStrictSince(items);
				process.stdout.write(JSON.stringify(filtered.slice((page - 1) * perPage, page * perPage)));
				process.exit(0);
			}

			if (mode === 'ten_filtered_pages') {
				// 10 full pages of 100 PR objects (1000 records), then 1 eligible issue on page 11!
				const items = [];
				if (page <= 10) {
					for (let i = 0; i < 100; i++) {
						const num = (page - 1) * 100 + i + 1;
						items.push({
							number: num,
							pull_request: { url: 'https://api.github.com/repos/acme/api/pulls/' + num },
							title: 'PR ' + num,
							updated_at: '2026-12-10T10:00:00Z'
						});
					}
				} else if (page === 11) {
					items.push({
						number: 1001,
						node_id: 'I_1001',
						title: 'Issue on page 11',
						body: 'Found after 10 filtered pages',
						html_url: 'https://github.com/acme/api/issues/1001',
						labels: [{ name: 'factory-intake' }],
						state: 'open',
						updated_at: '2026-12-11T10:00:00Z'
					});
				}
				process.stdout.write(JSON.stringify(items));
				process.exit(0);
			}

			// Default mode ('ties'): 4 issues A,B,C,D sharing exact timestamp T + 1 newer issue E
			const all = [
				{
					number: 10,
					node_id: 'I_10',
					title: 'A',
					body: 'Body A',
					html_url: 'https://github.com/Acme/API/issues/10',
					labels: [{ name: 'factory-intake' }],
					milestone: { title: 'M2b' },
					state: 'open',
					updated_at: '2026-12-10T10:00:00Z'
				},
				{
					number: 11,
					node_id: 'I_11',
					title: 'B',
					body: 'Body B',
					html_url: 'https://github.com/Acme/API/issues/11',
					labels: [{ name: 'factory-intake' }, { name: 'priority:high' }],
					milestone: { title: 'M2b' },
					state: 'open',
					updated_at: '2026-12-10T10:00:00Z'
				},
				{
					number: 12,
					node_id: 'I_12',
					title: 'C',
					body: 'Body C',
					html_url: 'https://github.com/Acme/API/issues/12',
					labels: [{ name: 'factory-intake' }],
					milestone: { title: 'M2b' },
					state: 'open',
					updated_at: '2026-12-10T10:00:00Z'
				},
				{
					number: 13,
					node_id: 'I_13',
					title: 'D',
					body: 'Body D',
					html_url: 'https://github.com/Acme/API/issues/13',
					labels: [{ name: 'factory-intake' }, { name: 'p0' }],
					milestone: { title: 'M2b' },
					state: 'open',
					updated_at: '2026-12-10T10:00:00Z'
				},
				{
					number: 14,
					node_id: 'I_14',
					title: 'E',
					body: 'Body E',
					html_url: 'https://github.com/Acme/API/issues/14',
					labels: [{ name: 'factory-intake' }],
					milestone: { title: 'M2b' },
					state: 'open',
					updated_at: '2026-12-15T12:00:00Z'
				}
			];
			// Use STRICT chronological Date.parse comparison to prove 1-second overlap preserves equal-timestamp ties!
			const filtered = applyStrictSince(all);
			const slice = filtered.slice((page - 1) * perPage, page * perPage);
			process.stdout.write(JSON.stringify(slice));
		`);

		try {
			// 1. Equal-timestamp partial page with changing limits: limit=2 (A,B), then limit=1 (C), then limit=3 (D,E)!
			const p1 = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 1,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: '',
						limit: 2,
						config: { repo: 'Acme/API', labels: ['factory-intake'], milestone: 'M2b' }
					}
				},
				fakeDir
			);
			expect(p1.error).toBeUndefined();
			expect(p1.result.issues.map((i) => i.external_id)).toEqual([
				'github:issue:acme/api#10',
				'github:issue:acme/api#11'
			]);
			expect(p1.result.issues[0].external_key).toBe('Acme/API#10');

			const p2 = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 2,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: p1.result.next_cursor_json,
						limit: 1,
						config: { repo: 'acme/api', labels: ['factory-intake'], milestone: 'M2b' }
					}
				},
				fakeDir
			);
			expect(p2.error).toBeUndefined();
			expect(p2.result.issues.map((i) => i.external_id)).toEqual(['github:issue:acme/api#12']);

			const p3 = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 3,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: p2.result.next_cursor_json,
						limit: 3,
						config: { repo: 'acme/api', labels: ['factory-intake'], milestone: 'M2b' }
					}
				},
				fakeDir
			);
			expect(p3.error).toBeUndefined();
			expect(p3.result.issues.map((i) => i.external_id)).toEqual([
				'github:issue:acme/api#13',
				'github:issue:acme/api#14'
			]);
			expect(JSON.parse(p3.result.next_cursor_json)).toEqual({
				since: '2026-12-15T12:00:00.000Z',
				seen_at_since: [14]
			});

			// 1b. Pass 3 & Pass 4 P1: Mutable upstream — issue #10 closed (`[B,C,D]`) AND equal-timestamp
			//     reorder `[C, B, A, D, E]` where #12 ('C') moves ahead of #11 ('B') -> ZERO skipped issues!
			const mut = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 31,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: p1.result.next_cursor_json,
						limit: 10,
						config: { repo: 'acme/api', labels: ['factory-intake'], milestone: 'M2b' }
					}
				},
				fakeDir,
				{ GH_MODE: 'mutated_closed_a' }
			);
			expect(mut.error).toBeUndefined();
			expect(mut.result.issues.map((i) => i.external_id)).toEqual([
				'github:issue:acme/api#12',
				'github:issue:acme/api#13'
			]);

			const reord = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 310,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: p1.result.next_cursor_json,
						limit: 10,
						config: { repo: 'acme/api', labels: ['factory-intake'], milestone: 'M2b' }
					}
				},
				fakeDir,
				{ GH_MODE: 'reordered_tied_prefix' }
			);
			expect(reord.error).toBeUndefined();
			expect(reord.result.issues.map((i) => i.external_id)).toEqual([
				'github:issue:acme/api#12',
				'github:issue:acme/api#13',
				'github:issue:acme/api#14'
			]);

			// 1d. Pass 4 P1: 102 issues across 2 pages (limit=100), then issue #1 closes before poll 2!
			//     Issue #101 shifts onto page 1 — timestamp-bucket cursor MUST still import #101 and #102!
			const tp1 = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 311,
					method: 'tracker.poll_issues',
					params: { cursor_json: '', limit: 100, config: { repo: 'acme/api' } }
				},
				fakeDir,
				{ GH_MODE: 'two_pages_102_initial' }
			);
			expect(tp1.error).toBeUndefined();
			expect(tp1.result.issues).toHaveLength(100);
			const tp2 = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 312,
					method: 'tracker.poll_issues',
					params: { cursor_json: tp1.result.next_cursor_json, limit: 100, config: { repo: 'acme/api' } }
				},
				fakeDir,
				{ GH_MODE: 'two_pages_102_closed_1' }
			);
			expect(tp2.error).toBeUndefined();
			expect(tp2.result.issues.map((i) => i.external_id)).toEqual([
				'github:issue:acme/api#101',
				'github:issue:acme/api#102'
			]);

			// 1e. Pass 5 P1: Single poll (`limit=200`) where issue #1 closes BETWEEN page 1 and page 2
			//     WITHIN THE SAME INVOCATION (under strict `>` upstream `since`!) -> ALL 102 issues imported!
			const callCountFile = join(fakeDir, 'mid-poll-calls.txt');
			const mp = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 313,
					method: 'tracker.poll_issues',
					params: { cursor_json: '', limit: 200, config: { repo: 'acme/api' } }
				},
				fakeDir,
				{ GH_MODE: 'mid_poll_closure', GH_CALL_COUNT_FILE: callCountFile }
			);
			expect(mp.error).toBeUndefined();
			expect(mp.result.issues).toHaveLength(102);
			expect(mp.result.issues.map((i) => i.external_id)).toContain('github:issue:acme/api#101');
			expect(mp.result.issues.map((i) => i.external_id)).toContain('github:issue:acme/api#102');

			// 1f. Pass 6 P1: Same-timestamp page mutation (#1..#101 all at T, #102 at T+1s; #1 closes
			//     between page 1 and page 2!) -> bucket reconciliation catches #101 AND #102, AND
			//     outgoing `since` is verified as `T - 1s` (`2026-12-10T09:59:59.000Z`)!
			const sameTsCalls = join(fakeDir, 'same-ts-calls.txt');
			const sinceLog = join(fakeDir, 'since-log.txt');
			const st = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 314,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: JSON.stringify({
							since: '2026-12-10T10:00:00.000Z',
							seen_at_since: [1]
						}),
						limit: 200,
						config: { repo: 'acme/api' }
					}
				},
				fakeDir,
				{
					GH_MODE: 'same_ts_mid_poll_closure',
					GH_CALL_COUNT_FILE: sameTsCalls,
					GH_SINCE_LOG: sinceLog
				}
			);
			expect(st.error).toBeUndefined();
			const stIds = st.result.issues.map((i) => i.external_id);
			expect(stIds).toHaveLength(101); // #2..#102
			expect(stIds).toContain('github:issue:acme/api#101');
			expect(stIds).toContain('github:issue:acme/api#102');
			const loggedSinces = require('node:fs').readFileSync(sinceLog, 'utf8').trim().split('\n');
			expect(loggedSinces[0]).toBe('2026-12-10T09:59:59.000Z');

			// 1c. Pass 3 P1 #2: Timezone offset normalization picks chronologically greater UTC 12:00Z over 13:00+02:00 (11:00Z)!
			const tz = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 32,
					method: 'tracker.poll_issues',
					params: { cursor_json: '', limit: 10, config: { repo: 'acme/api' } }
				},
				fakeDir,
				{ GH_MODE: 'tz_offsets' }
			);
			expect(tz.error).toBeUndefined();
			expect(JSON.parse(tz.result.next_cursor_json).since).toBe('2026-12-10T12:00:00.000Z');

			// 2. 10 full pages of filtered PRs followed by an eligible issue on page 11 NEVER stalls!
			const f1 = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 4,
					method: 'tracker.poll_issues',
					params: { cursor_json: '', limit: 1, config: { repo: 'acme/api' } }
				},
				fakeDir,
				{ GH_MODE: 'ten_filtered_pages' }
			);
			expect(f1.error).toBeUndefined();
			expect(f1.result.issues).toHaveLength(0);
			expect(JSON.parse(f1.result.next_cursor_json).seen_at_since).toHaveLength(1000);

			const f2 = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 5,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: f1.result.next_cursor_json,
						limit: 1,
						config: { repo: 'acme/api' }
					}
				},
				fakeDir,
				{ GH_MODE: 'ten_filtered_pages' }
			);
			expect(f2.error).toBeUndefined();
			expect(f2.result.issues.map((i) => i.external_id)).toEqual(['github:issue:acme/api#1001']);

			// 3. Reject boolean numbers, string numbers, non-ISO timestamps, and invalid calendar dates (`2026-02-30`)!
			for (const badMode of ['bad_bool', 'bad_str_num', 'bad_date', 'bad_feb30']) {
				const bad = invokePlugin(
					{
						jsonrpc: '2.0',
						id: 6,
						method: 'tracker.poll_issues',
						params: { cursor_json: '', config: { repo: 'acme/api' } }
					},
					fakeDir,
					{ GH_MODE: badMode }
				);
				expect(bad.error).toBeDefined();
			}
		} finally {
			rmSync(fakeDir, { recursive: true, force: true });
		}
	});

	test('tracker.comment_pr_link validates multi-page slurp fail-closed, finds markers on later pages, and rejects empty ?/# URLs', () => {
		const fakeDir = makeFakeGhDir(`
			const fs = require('node:fs');
			const args = process.argv.slice(2);
			const statePath = process.env.GH_STATE_FILE;
			const mode = process.env.GH_COMMENT_MODE || 'normal';
			const comments = fs.existsSync(statePath) ? JSON.parse(fs.readFileSync(statePath, 'utf8')) : [];
			if (args[0] === 'api' && args.some((a) => a.includes('/comments'))) {
				if (mode === 'bad_outer') {
					process.stdout.write(JSON.stringify([{ message: 'unexpected response' }]));
				} else if (mode === 'bad_body') {
					process.stdout.write(JSON.stringify([[{ body: null }]]));
				} else if (mode === 'page2_marker') {
					process.stdout.write(JSON.stringify([
						[{ body: 'earlier comment', html_url: 'https://github.com/acme/api/issues/42#issuecomment-1' }],
						[{ body: 'Linked <!-- aifragments-factory:pr-link:https://github.com/acme/api/pull/99 -->', html_url: 'https://github.com/acme/api/issues/42#issuecomment-2' }]
					]));
				} else {
					process.stdout.write(JSON.stringify([comments]));
				}
			} else if (args[0] === 'issue' && args[1] === 'comment') {
				const body = fs.readFileSync(0, 'utf8');
				const html_url = 'https://github.com/acme/api/issues/42#issuecomment-' + (comments.length + 1);
				comments.push({ body, html_url });
				fs.writeFileSync(statePath, JSON.stringify(comments));
				process.stdout.write(html_url + '\\n');
			} else {
				process.exit(1);
			}
		`);
		const statePath = join(fakeDir, 'comments.json');

		try {
			const reqParams = {
				external_id: 'github:issue:acme/api#42',
				external_key: 'acme/api#42',
				pr_url: 'https://github.com/acme/api/pull/99',
				pr_number: 99,
				repo_slug: 'api',
				run_id: 'run-abc',
				change_slug: 'ch-01',
				config: {}
			};

			// 1. Malformed --slurp pages MUST fail closed with ZERO comment writes!
			for (const badMode of ['bad_outer', 'bad_body']) {
				const res = invokePlugin(
					{ jsonrpc: '2.0', id: 10, method: 'tracker.comment_pr_link', params: reqParams },
					fakeDir,
					{ GH_STATE_FILE: statePath, GH_COMMENT_MODE: badMode }
				);
				expect(res.error).toBeDefined();
				expect(existsSync(statePath)).toBe(false);
			}

			// 2. Marker located on page 2 of `--slurp` output is detected cleanly (zero write)!
			const onPage2 = invokePlugin(
				{ jsonrpc: '2.0', id: 11, method: 'tracker.comment_pr_link', params: reqParams },
				fakeDir,
				{ GH_STATE_FILE: statePath, GH_COMMENT_MODE: 'page2_marker' }
			);
			expect(onPage2.error).toBeUndefined();
			expect(onPage2.result).toEqual({
				commented: false,
				already_linked: true,
				comment_url: 'https://github.com/acme/api/issues/42#issuecomment-2'
			});
			expect(existsSync(statePath)).toBe(false);

			// 3. Normal post + idempotent retry
			const first = invokePlugin(
				{ jsonrpc: '2.0', id: 12, method: 'tracker.comment_pr_link', params: reqParams },
				fakeDir,
				{ GH_STATE_FILE: statePath }
			);
			expect(first.error).toBeUndefined();
			expect(first.result.commented).toBe(true);

			// 4. Reject invalid hostnames (underscore, trailing dot, `..`, leading/trailing hyphen),
			//    port 0 / 65536, empty `?`, empty `#`, empty userinfo `@`, missing `//`, credential, query, fragment, and >400-byte URLs!
			for (const bad of [
				'https://bad_host.example/acme/api/pull/99',
				'https://github.com./acme/api/pull/99',
				'https://a..b.example/acme/api/pull/99',
				'https://-bad.example/acme/api/pull/99',
				'https://bad-.example/acme/api/pull/99',
				'https://github.com:65536/acme/api/pull/99',
				'https://tok@github.com/acme/api/pull/99',
				'https://@github.com/acme/api/pull/99',
				'https:github.com/acme/api/pull/99',
				'https://github.com:0/acme/api/pull/99',
				'https://github.com/acme/api/pull/99?',
				'https://github.com/acme/api/pull/99#',
				'https://github.com/acme/api/pull/99?token=abc',
				'https://github.com/acme/api/pull/99#section',
				'https://github.com/acme/api/pull/' + '9'.repeat(400)
			]) {
				const resp = invokePlugin(
					{
						jsonrpc: '2.0',
						id: 13,
						method: 'tracker.comment_pr_link',
						params: { ...reqParams, pr_url: bad }
					},
					fakeDir,
					{ GH_STATE_FILE: statePath }
				);
				expect(resp.error).toBeDefined();
			}
		} finally {
			rmSync(fakeDir, { recursive: true, force: true });
		}
	});
});
