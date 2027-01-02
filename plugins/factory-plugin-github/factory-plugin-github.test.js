import { describe, expect, test } from 'bun:test';
import { execFileSync } from 'node:child_process';
import { chmodSync, existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const PLUGIN_PATH = resolve(import.meta.dir, 'factory-plugin-github.mjs');

function makeFakeGhDir(scriptBody) {
	const dir = mkdtempSync(join(tmpdir(), 'factory-gh-plugin-test-'));
	const ghBin = join(dir, 'gh');
	writeFileSync(ghBin, `#!${process.execPath}\n${scriptBody}\n`, 'utf8');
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

test('pr.poll keeps merge and inline events after worktree pruning', () => {
	const fakeDir = makeFakeGhDir(`
		const args = process.argv.slice(2);
		const { TARGET, HOST } = process.env;
		if (args[0] === 'pr') {
			if (args[1] !== 'view' || args[2] !== '42' || !args.includes('-R') || args[args.indexOf('-R') + 1] !== TARGET) process.exit(1);
			console.log(JSON.stringify({ state: 'MERGED', baseRefName: 'main', headRefOid: 'head', mergeCommit: { oid: 'sha' } }));
		} else {
			if (args[0] !== 'api' || args[1] !== 'repos/org/app/pulls/42/comments' || !args.includes('--paginate')) process.exit(1);
			if (HOST && (!args.includes('--hostname') || args[args.indexOf('--hostname') + 1] !== HOST)) process.exit(1);
			console.log(JSON.stringify([{ id: 1, user: { login: 'reviewer' }, path: 'src/app.js', line: 3 }]));
		}
	`);
	try {
		for (const [source, HOST, TARGET] of [
			[{ pr_url: 'https://github.com/org/app/pull/42', git_url: 'git@github.com:fork/app.git' }, 'github.com', 'org/app'],
			[{ pr_url: 'https://ghe.example.org/org/app/pull/42' }, 'ghe.example.org', 'ghe.example.org/org/app'],
			[{ git_url: 'git@ghe.example.org:org/app.git' }, 'ghe.example.org', 'ghe.example.org/org/app'],
			[{ git_url: 'https://github.com/org/app.git' }, 'github.com', 'org/app'],
			[{ config: { repo: 'org/app' } }, '', 'org/app']
		]) {
			const reply = invokePlugin({
				jsonrpc: '2.0', id: 1, method: 'pr.poll',
				params: { repo_path: join(fakeDir, 'pruned'), pr_number: 42, ...source }
			}, fakeDir, { HOST, TARGET });
			expect(reply.error).toBeUndefined();
			expect(reply.result.events).toContainEqual(expect.objectContaining({ type: 'pr_merged' }));
			expect(reply.result.events).toContainEqual(expect.objectContaining({
				external_event_id: 'inline_comment:1', path: 'src/app.js', line: 3
			}));
		}
	} finally {
		rmSync(fakeDir, { recursive: true, force: true });
	}
});

test('pr.poll uses the fallback checkout or fails before invoking gh without a target', () => {
	const fakeDir = makeFakeGhDir(`
		if (process.cwd() !== require('node:fs').realpathSync(process.env.CHECKOUT)) process.exit(1);
		console.log(process.argv[2] === 'api' ? '[]' : '{"state":"OPEN","headRefOid":"head"}');
	`);
	const poll = (extra) => invokePlugin({
		jsonrpc: '2.0', id: 1, method: 'pr.poll',
		params: { repo_path: join(fakeDir, 'pruned'), pr_number: 42, ...extra }
	}, fakeDir, { CHECKOUT: fakeDir });
	try {
		expect(poll({ fallback_repo_path: fakeDir }).result.live_head_sha).toBe('head');
		expect(poll({}).error.message).toContain('existing repo_path');
		expect(poll({ config: { repo: '../app' } }).error.message).toContain('invalid GitHub repository');
		expect(poll({ pr_url: 'https://user@ghe.example.org/org/app/pull/42' }).error.message).toContain('userinfo');
		expect(poll({ pr_url: 'https://github.com/org/app/pull/41' }).error.message).toContain('does not match');
	} finally {
		rmSync(fakeDir, { recursive: true, force: true });
	}
});

test('pr.poll reports mergeability and stable open-only conflict events', () => {
	const fakeDir = makeFakeGhDir(`
		const fields = process.argv.at(-1).split(',');
		if (!fields.includes('mergeable') || !fields.includes('mergeStateStatus')) process.exit(1);
		if (process.env.OLD_GH && fields.includes('baseRefOid')) {
			console.error('Unknown JSON field: baseRefOid');
			process.exit(1);
		}
		console.log(process.env.TEST_PR);
	`);
	const poll = (overrides, old = false) => invokePlugin({
		jsonrpc: '2.0', id: 1, method: 'pr.poll',
		params: { change_id: 'c', repo_id: 'r', repo_path: fakeDir, pr_number: 42 }
	}, fakeDir, {
		OLD_GH: old ? '1' : '',
		TEST_PR: JSON.stringify({
			state: 'OPEN', headRefOid: 'head', baseRefName: 'main', reviewDecision: 'APPROVED',
			statusCheckRollup: [{ name: 'ci', status: 'COMPLETED', conclusion: 'SUCCESS' }],
			mergeable: 'MERGEABLE', ...overrides
		})
	}).result;
	try {
		const dirty = { mergeStateStatus: 'DIRTY', baseRefOid: 'base' };
		const result = poll(dirty);
		expect(result.mergeable_state).toBe('conflicting');
		expect(result.approved_and_green_for_head_and_base).toBe(false);
		expect(result.events).toEqual([{
			type: 'pr_merge_conflict', change_id: 'c', repo_id: 'r', pr_number: 42,
			head_sha: 'head', base_branch: 'main', ts_ms: expect.any(Number),
			external_event_id: 'conflict:42:head:main:base'
		}]);
		expect(poll(dirty).events[0].external_event_id).toBe(result.events[0].external_event_id);
		expect(poll({ mergeable: 'CONFLICTING' }, true).events[0].external_event_id).toBe('conflict:42:head:main');
		const computing = poll({ ...dirty, mergeable: 'UNKNOWN' });
		expect(computing.mergeable_state).toBe('unknown');
		expect(computing.events.some(e => e.type === 'pr_merge_conflict')).toBe(false);
		expect(poll({ mergeStateStatus: 'BEHIND' }).mergeable_state).toBe('behind');
		expect(poll({}).mergeable_state).toBe('clean');
		expect(poll({ ...dirty, state: 'CLOSED' }).events[0].type).toBe('pr_closed_without_merge');
		const merged = poll({ ...dirty, state: 'MERGED', mergeCommit: { oid: 'merge' } });
		expect(merged.events[0].type).toBe('pr_merged');
		expect(merged.approved_and_green_for_head_and_base).toBe(true);
	} finally {
		rmSync(fakeDir, { recursive: true, force: true });
	}
});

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

			if (mode === 'bucket_then_20_distinct') {
				// Pass 12 P1 reproduction: 100 seen issues at T, followed by 20 distinct timestamps on page 2!
				// After 2 clean scans of T (4 requests total), ALL 20 issues MUST be imported in ONE poll!
				const fs = require('node:fs');
				const callFile = process.env.GH_CALL_COUNT_FILE;
				const calls = fs.existsSync(callFile) ? Number(fs.readFileSync(callFile, 'utf8')) : 0;
				fs.writeFileSync(callFile, String(calls + 1), 'utf8');
				const full = [];
				for (let n = 1; n <= 100; n++) {
					full.push({
						number: n,
						node_id: 'I_' + n,
						title: 'Seen ' + n,
						body: '',
						html_url: 'https://github.com/acme/api/issues/' + n,
						labels: [],
						state: 'open',
						updated_at: '2026-12-10T10:00:00Z'
					});
				}
				for (let k = 1; k <= 20; k++) {
					const n = 100 + k;
					const ts = new Date(Date.UTC(2026, 11, 10, 10, 0, k)).toISOString();
					full.push({
						number: n,
						node_id: 'I_' + n,
						title: 'Distinct ' + n,
						body: '',
						html_url: 'https://github.com/acme/api/issues/' + n,
						labels: [],
						state: 'open',
						updated_at: ts
					});
				}
				const out = applyStrictSince(full).slice((page - 1) * perPage, page * perPage);
				process.stdout.write(JSON.stringify(out));
				process.exit(0);
			}
			if (mode === 'reconcile_shrink_100_to_99') {
				// Pass 11 P1 reproduction:
				// Initial p1=#1..#100(T), p2=[#102(T+1)] -> records 1st stable sig (#1..#100), restarts p1;
				// #1 closes so bucket shrinks to 99 items (#2..#100(T) + #102(T+1) on ONE page!);
				// Because traversedMultiPageBucket stays active, call 2 (#2..#100) mismatches #1..#100
				// and MUST trigger call 3 (#2..#100 + #102) before advancing!
				const fs = require('node:fs');
				const callFile = process.env.GH_CALL_COUNT_FILE;
				const calls = fs.existsSync(callFile) ? Number(fs.readFileSync(callFile, 'utf8')) : 0;
				fs.writeFileSync(callFile, String(calls + 1), 'utf8');
				const mk = (n, ts) => ({
					number: n,
					node_id: 'I_' + n,
					title: 'Shrink ' + n,
					body: '',
					html_url: 'https://github.com/acme/api/issues/' + n,
					labels: [],
					state: 'open',
					updated_at: ts
				});
				const T = '2026-12-10T10:00:00Z';
				const T1 = '2026-12-10T10:00:01Z';
				let out = [];
				if (calls === 0) {
					for (let n = 1; n <= 100; n++) out.push(mk(n, T));
				} else if (calls === 1) {
					out = [mk(102, T1)];
				} else {
					const full = [];
					for (let n = 2; n <= 100; n++) full.push(mk(n, T));
					full.push(mk(102, T1));
					out = applyStrictSince(full).slice((page - 1) * perPage, page * perPage);
				}
				process.stdout.write(JSON.stringify(out));
				process.exit(0);
			}
			if (mode === 'reconcile_closure_during_pass') {
				// Pass 10 P1 reproduction:
				// Initial p1=#1..#100 at T; Initial p2=[#100(T), #102(T+1)];
				// Reconcile p1=#1..#100 at T; #1 CLOSES (disappears completely, shifting #101 onto p1!);
				// Reconcile p2=[#102(T+1)] (NO duplicate and NO unseen T record on p2!)
				// Two-consecutive-stable-scan rule MUST catch #101 on the next scan before advancing to #102!
				const fs = require('node:fs');
				const callFile = process.env.GH_CALL_COUNT_FILE;
				const calls = fs.existsSync(callFile) ? Number(fs.readFileSync(callFile, 'utf8')) : 0;
				fs.writeFileSync(callFile, String(calls + 1), 'utf8');
				const mk = (n, ts) => ({
					number: n,
					node_id: 'I_' + n,
					title: 'CloseRec ' + n,
					body: '',
					html_url: 'https://github.com/acme/api/issues/' + n,
					labels: [],
					state: 'open',
					updated_at: ts
				});
				const T = '2026-12-10T10:00:00Z';
				const T1 = '2026-12-10T10:00:01Z';
				let out = [];
				if (calls === 0 || calls === 2) {
					for (let n = 1; n <= 100; n++) out.push(mk(n, T));
				} else if (calls === 1) {
					out = [mk(100, T), mk(102, T1)];
				} else if (calls === 3) {
					// After #1 closes, p2 has ONLY #102(T+1) — zero duplicates, zero unseen T items!
					out = [mk(102, T1)];
				} else {
					// Stable post-closure dataset: #2..#101 at T, #102 at T+1s
					const full = [];
					for (let n = 2; n <= 101; n++) full.push(mk(n, T));
					full.push(mk(102, T1));
					const filtered = applyStrictSince(full);
					out = filtered.slice((page - 1) * perPage, page * perPage);
				}
				process.stdout.write(JSON.stringify(out));
				process.exit(0);
			}
			if (
				mode === 'reconcile_edited_dup_forward' ||
				mode === 'reconcile_edited_dup_reversed'
			) {
				// Pass 9 P1 reproduction:
				// Initial p1=#1..#100 at T; p2=[#100 at T, #102 at T+1s];
				// Reconcile p1=#1..#100 at T; issue #1 is edited to T+1s (shifting #101 onto p1!);
				// Reconcile p2 returns [#1(T+1), #102(T+1)] OR reversed [#102(T+1), #1(T+1)]!
				// Whole-page duplicate preflight MUST catch #1 regardless of timestamp or ordering!
				const fs = require('node:fs');
				const callFile = process.env.GH_CALL_COUNT_FILE;
				const calls = fs.existsSync(callFile) ? Number(fs.readFileSync(callFile, 'utf8')) : 0;
				fs.writeFileSync(callFile, String(calls + 1), 'utf8');
				const mk = (n, ts) => ({
					number: n,
					node_id: 'I_' + n,
					title: 'EditDup ' + n,
					body: '',
					html_url: 'https://github.com/acme/api/issues/' + n,
					labels: [],
					state: 'open',
					updated_at: ts
				});
				const T = '2026-12-10T10:00:00Z';
				const T1 = '2026-12-10T10:00:01Z';
				let out = [];
				if (calls === 0 || calls === 2) {
					for (let n = 1; n <= 100; n++) out.push(mk(n, T));
				} else if (calls === 1) {
					out = [mk(100, T), mk(102, T1)];
				} else if (calls === 3) {
					out =
						mode === 'reconcile_edited_dup_forward'
							? [mk(1, T1), mk(102, T1)]
							: [mk(102, T1), mk(1, T1)];
				} else {
					const full = [];
					for (let n = 2; n <= 101; n++) full.push(mk(n, T));
					full.push(mk(1, T1), mk(102, T1));
					const filtered = applyStrictSince(full);
					out = filtered.slice((page - 1) * perPage, page * perPage);
				}
				process.stdout.write(JSON.stringify(out));
				process.exit(0);
			}
			if (mode === 'reconcile_duplicate_page_reorder') {
				// Pass 8 P1 reproduction:
				// Initial p1=#1..#100; p2=[#99,#100,#103] -> triggers reconcile;
				// Reconcile p1=#1..#100; Reconcile p2=[#99,#100,#103] (duplicates #99/#100 from p1!)
				// MUST invalidate reconciliation instead of advancing to #103, then stable pass imports #101,#102,#103!
				const fs = require('node:fs');
				const callFile = process.env.GH_CALL_COUNT_FILE;
				const calls = fs.existsSync(callFile) ? Number(fs.readFileSync(callFile, 'utf8')) : 0;
				fs.writeFileSync(callFile, String(calls + 1), 'utf8');
				const mk = (n, ts) => ({
					number: n,
					node_id: 'I_' + n,
					title: 'DupItem ' + n,
					body: '',
					html_url: 'https://github.com/acme/api/issues/' + n,
					labels: [],
					state: 'open',
					updated_at: ts
				});
				const T = '2026-12-10T10:00:00Z';
				const T1 = '2026-12-10T10:00:01Z';
				let out = [];
				if (calls === 0 || calls === 2) {
					for (let n = 1; n <= 100; n++) out.push(mk(n, T));
				} else if (calls === 1 || calls === 3) {
					out = [mk(99, T), mk(100, T), mk(103, T1)];
				} else {
					const full = [];
					for (let n = 1; n <= 102; n++) full.push(mk(n, T));
					full.push(mk(103, T1));
					const filtered = applyStrictSince(full);
					out = filtered.slice((page - 1) * perPage, page * perPage);
				}
				process.stdout.write(JSON.stringify(out));
				process.exit(0);
			}
			if (mode === 'reconcile_same_page_unseen_and_newer') {
				// Pass 7 Finding 1 reproduction:
				// #1..#102 at T, #103 at T+1s; initial p1=#1..#100; p2 returns [#99,#100,#103] (triggering reconcile);
				// reconcile p1 returns #1..#100; #1 closes before reconcile p2 so reconcile p2 returns [#102,#103]
				// (#101 shifted onto p1!). Immediate invalidation of reconciledBucketTs MUST force another p1
				// pass that imports #101 BEFORE advancing to #103!
				const fs = require('node:fs');
				const callFile = process.env.GH_CALL_COUNT_FILE;
				const calls = fs.existsSync(callFile) ? Number(fs.readFileSync(callFile, 'utf8')) : 0;
				fs.writeFileSync(callFile, String(calls + 1), 'utf8');
				const mk = (n, ts) => ({
					number: n,
					node_id: 'I_' + n,
					title: 'Item ' + n,
					body: '',
					html_url: 'https://github.com/acme/api/issues/' + n,
					labels: [],
					state: 'open',
					updated_at: ts
				});
				const T = '2026-12-10T10:00:00Z';
				const T1 = '2026-12-10T10:00:01Z';
				let out = [];
				if (calls === 0) {
					// Initial p1: #1..#100
					for (let n = 1; n <= 100; n++) out.push(mk(n, T));
				} else if (calls === 1) {
					// Initial p2 after reorder: #99, #100, #103
					out = [mk(99, T), mk(100, T), mk(103, T1)];
				} else if (calls === 2) {
					// Reconcile p1: #1..#100
					for (let n = 1; n <= 100; n++) out.push(mk(n, T));
				} else if (calls === 3) {
					// Reconcile p2 after #1 closed: #102 (unseen at T!) + #103 (at T+1s!)
					out = [mk(102, T), mk(103, T1)];
				} else {
					// Stable post-closure dataset: #2..#102 at T, #103 at T+1s
					const full = [];
					for (let n = 2; n <= 102; n++) full.push(mk(n, T));
					full.push(mk(103, T1));
					const filtered = applyStrictSince(full);
					out = filtered.slice((page - 1) * perPage, page * perPage);
				}
				process.stdout.write(JSON.stringify(out));
				process.exit(0);
			}
			if (mode === 'ten_filtered_pages' || mode === 'thirteen_filtered_pages') {
				// Pass 7 Findings 2 & 3: Build full ordered dataset (1000 or 1300 filtered PRs at T,
				// followed by 1 eligible issue at T+1s), apply shared applyStrictSince, then slice!
				const prCount = mode === 'thirteen_filtered_pages' ? 1300 : 1000;
				const full = [];
				for (let num = 1; num <= prCount; num++) {
					full.push({
						number: num,
						pull_request: { url: 'https://api.github.com/repos/acme/api/pulls/' + num },
						title: 'PR ' + num,
						updated_at: '2026-12-10T10:00:00Z'
					});
				}
				full.push({
					number: prCount + 1,
					node_id: 'I_' + (prCount + 1),
					title: 'Eligible issue after filtered bucket',
					body: 'Found after filtered pages',
					html_url: 'https://github.com/acme/api/issues/' + (prCount + 1),
					labels: [{ name: 'factory-intake' }],
					state: 'open',
					updated_at: '2026-12-10T10:00:01Z'
				});
				const filtered = applyStrictSince(full);
				process.stdout.write(JSON.stringify(filtered.slice((page - 1) * perPage, page * perPage)));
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

			// 1g. Pass 7 Finding 1: Unseen record (#102 at T) and newer timestamp (#103 at T+1s) on
			//     the SAME reconciliation page while #101 shifted onto page 1 -> #101 MUST NOT be skipped!
			const recCalls = join(fakeDir, 'reconcile-same-page-calls.txt');
			const rec = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 315,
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
				{ GH_MODE: 'reconcile_same_page_unseen_and_newer', GH_CALL_COUNT_FILE: recCalls }
			);
			expect(rec.error).toBeUndefined();
			const recIds = rec.result.issues.map((i) => i.external_id);
			expect(recIds).toContain('github:issue:acme/api#101');
			expect(recIds).toContain('github:issue:acme/api#102');
			expect(recIds).toContain('github:issue:acme/api#103');

			// 1g2. Pass 8 P1: Reconciliation traversal with duplicate records (#99/#100 repeated on p2
			//      before #103) MUST invalidate reconciliation and import #101, #102, and #103!
			const dupRecCalls = join(fakeDir, 'reconcile-dup-page-calls.txt');
			const dupRec = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 316,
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
				{ GH_MODE: 'reconcile_duplicate_page_reorder', GH_CALL_COUNT_FILE: dupRecCalls }
			);
			expect(dupRec.error).toBeUndefined();
			const dupRecIds = dupRec.result.issues.map((i) => i.external_id);
			expect(dupRecIds).toContain('github:issue:acme/api#101');
			expect(dupRecIds).toContain('github:issue:acme/api#102');
			expect(dupRecIds).toContain('github:issue:acme/api#103');

			// 1g3. Pass 9 P1: Edited duplicate (#1 moves from T -> T+1s, shifting #101 onto p1!) in
			//      BOTH orderings ([#1, #102] and [#102, #1]) MUST catch #101 before advancing!
			for (const editMode of ['reconcile_edited_dup_forward', 'reconcile_edited_dup_reversed']) {
				const editCalls = join(fakeDir, `${editMode}-calls.txt`);
				const editRes = invokePlugin(
					{
						jsonrpc: '2.0',
						id: 317,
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
					{ GH_MODE: editMode, GH_CALL_COUNT_FILE: editCalls }
				);
				expect(editRes.error).toBeUndefined();
				const ids = editRes.result.issues.map((i) => i.external_id);
				expect(ids).toContain('github:issue:acme/api#101');
				expect(ids).toContain('github:issue:acme/api#102');
			}

			// 1g4. Pass 10 P1: Closure of #1 DURING reconciliation pass (p2 returns ONLY [#102(T+1)],
			//      no duplicate and no unseen T item!) -> consecutive-scan stability check MUST still
			//      discover & import #101 before advancing cursor to T+1s!
			const closeRecCalls = join(fakeDir, 'reconcile-closure-calls.txt');
			const closeRec = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 3170,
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
				{ GH_MODE: 'reconcile_closure_during_pass', GH_CALL_COUNT_FILE: closeRecCalls }
			);
			expect(closeRec.error).toBeUndefined();
			const closeRecIds = closeRec.result.issues.map((i) => i.external_id);
			expect(closeRecIds).toContain('github:issue:acme/api#101');
			expect(closeRecIds).toContain('github:issue:acme/api#102');
			// Follow-up poll using returned cursor returns 0 duplicates & stays clean!
			const closeRecNext = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 3171,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: closeRec.result.next_cursor_json,
						limit: 200,
						config: { repo: 'acme/api' }
					}
				},
				fakeDir,
				{ GH_MODE: 'reconcile_closure_during_pass', GH_CALL_COUNT_FILE: closeRecCalls }
			);
			expect(closeRecNext.error).toBeUndefined();
			expect(closeRecNext.result.issues).toHaveLength(0);

			// 1g4b. Pass 11 P1: Multi-page bucket shrinking from 100 -> 99 members during reconciliation
			//       MUST require an extra identical clean scan (4 total upstream requests) before advancing!
			const shrinkCalls = join(fakeDir, 'reconcile-shrink-calls.txt');
			const shrinkRes = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 3172,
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
				{ GH_MODE: 'reconcile_shrink_100_to_99', GH_CALL_COUNT_FILE: shrinkCalls }
			);
			expect(shrinkRes.error).toBeUndefined();
			expect(shrinkRes.result.issues.map((i) => i.external_id)).toContain(
				'github:issue:acme/api#102'
			);
			// Call 0 (p1: 1..100), Call 1 (p2: 102 -> sig1=1..100), Call 2 (p1: 2..100,102 -> mismatch, sig2=2..100),
			// Call 3 (p1: 2..100,102 -> match -> advance to T+1s), Call 4 (rebased p1 since T: [102] -> done!)
			expect(Number(require('node:fs').readFileSync(shrinkCalls, 'utf8'))).toBe(5);

			// 1g4c. Pass 12 P1: 100 seen issues at T followed by 20 distinct timestamps on page 2 (`limit=50`)
			//       MUST import ALL 20 issues in exactly 4 upstream requests (zero spurious reconciliations)!
			const d20Calls = join(fakeDir, 'bucket-then-20-calls.txt');
			const seen100 = Array.from({ length: 100 }, (_, i) => i + 1);
			const d20Res = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 3173,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: JSON.stringify({
							since: '2026-12-10T10:00:00.000Z',
							seen_at_since: seen100
						}),
						limit: 50,
						config: { repo: 'acme/api' }
					}
				},
				fakeDir,
				{ GH_MODE: 'bucket_then_20_distinct', GH_CALL_COUNT_FILE: d20Calls }
			);
			expect(d20Res.error).toBeUndefined();
			expect(d20Res.result.issues).toHaveLength(20);
			expect(Number(require('node:fs').readFileSync(d20Calls, 'utf8'))).toBe(4);

			// 1g5. Pass 9 & Pass 10 P2: Reject invalid limits (`0`, fractional `1.5`, `201`, `-1`)!
			for (const badLim of [0, 1.5, 201, -1]) {
				const badLimResp = invokePlugin(
					{
						jsonrpc: '2.0',
						id: 318,
						method: 'tracker.poll_issues',
						params: { cursor_json: '', limit: badLim, config: { repo: 'acme/api' } }
					},
					fakeDir
				);
				expect(badLimResp.error).toBeDefined();
			}

			// 1h. Pass 7 Finding 2: 1,300 filtered PR records at T followed by eligible #1301 at T+1s
			//     advances across repeated polls without permanently exhausting the request budget!
			let cursor1300 = '';
			let imported1301 = false;
			for (let attempt = 0; attempt < 4 && !imported1301; attempt++) {
				const r = invokePlugin(
					{
						jsonrpc: '2.0',
						id: 320 + attempt,
						method: 'tracker.poll_issues',
						params: { cursor_json: cursor1300, limit: 10, config: { repo: 'acme/api' } }
					},
					fakeDir,
					{ GH_MODE: 'thirteen_filtered_pages' }
				);
				expect(r.error).toBeUndefined();
				cursor1300 = r.result.next_cursor_json;
				if (r.result.issues.some((i) => i.external_id === 'github:issue:acme/api#1301')) {
					imported1301 = true;
				}
			}
			expect(imported1301).toBe(true);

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
	}, 20_000);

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
