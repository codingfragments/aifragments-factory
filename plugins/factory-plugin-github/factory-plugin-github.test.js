import { describe, expect, test } from 'bun:test';
import { execFileSync } from 'node:child_process';
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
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
	test('tracker.poll_issues paginates ascending with since/page, normalizes repo case, rejects malformed items & flag injection', () => {
		const fakeDir = makeFakeGhDir(`
			const fs = require('node:fs');
			const args = process.argv.slice(2);
			const field = (prefix) => {
				for (let i = 0; i < args.length; i++) {
					if (args[i] === '-f' && args[i + 1]?.startsWith(prefix)) {
						return args[i + 1].slice(prefix.length);
					}
				}
				return null;
			};
			if (process.env.EMIT_MALFORMED === '1') {
				process.stdout.write(JSON.stringify([{ number: -5, title: 'Bad', updated_at: '2026-12-20T00:00:00Z' }]));
				process.exit(0);
			}
			const since = field('since=');
			const page = Number(field('page=') || '1');
			const perPage = Number(field('per_page=') || '50');
			const all = [
				{
					number: 10,
					node_id: 'I_10',
					title: 'First issue',
					body: 'Body 10',
					html_url: 'https://github.com/Acme/API/issues/10',
					labels: [{ name: 'factory-intake' }],
					milestone: { title: 'M2b' },
					assignees: [{ login: 'alice' }],
					state: 'open',
					created_at: '2026-12-01T10:00:00Z',
					updated_at: '2026-12-10T10:00:00Z'
				},
				{
					number: 11,
					node_id: 'I_11',
					title: 'PR object should be skipped',
					pull_request: { url: 'https://api.github.com/repos/Acme/API/pulls/11' },
					html_url: 'https://github.com/Acme/API/pull/11',
					labels: [{ name: 'factory-intake' }],
					state: 'open',
					updated_at: '2026-12-10T10:00:00Z'
				},
				{
					number: 12,
					node_id: 'I_12',
					title: 'Second issue tied timestamp',
					body: 'Body 12',
					html_url: 'https://github.com/Acme/API/issues/12',
					labels: [{ name: 'factory-intake' }, { name: 'priority:high' }],
					milestone: { title: 'M2b' },
					assignees: [{ login: 'alice' }],
					state: 'open',
					created_at: '2026-12-02T10:00:00Z',
					updated_at: '2026-12-10T10:00:00Z'
				},
				{
					number: 13,
					node_id: 'I_13',
					title: 'Third issue newer timestamp',
					body: 'Body 13',
					html_url: 'https://github.com/Acme/API/issues/13',
					labels: [{ name: 'factory-intake' }, { name: 'p0' }],
					milestone: { title: 'M2b' },
					assignees: [{ login: 'alice' }],
					state: 'open',
					created_at: '2026-12-03T10:00:00Z',
					updated_at: '2026-12-15T12:00:00Z'
				}
			];
			const filtered = since ? all.filter((x) => x.updated_at >= since) : all;
			const slice = filtered.slice((page - 1) * perPage, page * perPage);
			process.stdout.write(JSON.stringify(slice));
		`);

		try {
			// 1. Bounded page-1 poll with limit=1 (only issue #10 returned; cursor advances to #10's timestamp, NOT #13!)
			const p1 = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 1,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: '',
						limit: 1,
						config: {
							repo: 'Acme/API',
							labels: ['factory-intake'],
							milestone: 'M2b',
							target_repo_slugs: ['api']
						}
					}
				},
				fakeDir
			);
			expect(p1.error).toBeUndefined();
			expect(p1.result.issues).toHaveLength(1);
			// Canonical lowercase external_id despite mixed-case `Acme/API`!
			expect(p1.result.issues[0].external_id).toBe('github:issue:acme/api#10');
			expect(p1.result.issues[0].external_key).toBe('Acme/API#10');
			expect(JSON.parse(p1.result.next_cursor_json)).toEqual({
				last_updated_at: '2026-12-10T10:00:00Z',
				page: 1
			});

			// 2. Follow-up poll with limit=10 using returned cursor fetches tied #12 AND newer #13 (ZERO skipped!)
			const p2 = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 2,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: p1.result.next_cursor_json,
						limit: 10,
						config: {
							repo: 'acme/api',
							labels: ['factory-intake'],
							milestone: 'M2b'
						}
					}
				},
				fakeDir
			);
			expect(p2.error).toBeUndefined();
			const ids = p2.result.issues.map((i) => i.external_id);
			expect(ids).toEqual([
				'github:issue:acme/api#10',
				'github:issue:acme/api#12',
				'github:issue:acme/api#13'
			]);
			expect(p2.result.issues[1].priority).toBe('high');
			expect(p2.result.issues[2].priority).toBe('urgent');
			expect(JSON.parse(p2.result.next_cursor_json)).toEqual({
				last_updated_at: '2026-12-15T12:00:00Z',
				page: 1
			});

			// 3. Malformed upstream issue record fails closed with JSON-RPC error (never silently drops/advances cursor!)
			const malformed = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 3,
					method: 'tracker.poll_issues',
					params: { cursor_json: '', config: { repo: 'acme/api' } }
				},
				fakeDir,
				{ EMIT_MALFORMED: '1' }
			);
			expect(malformed.error).toBeDefined();
			expect(malformed.error.message).toContain('invalid issue number');

			// 4. Reject flag injection in repo & label!
			const badRepo = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 4,
					method: 'tracker.poll_issues',
					params: { cursor_json: '', config: { repo: '--evil/repo' } }
				},
				fakeDir
			);
			expect(badRepo.error).toBeDefined();

			const badLabel = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 5,
					method: 'tracker.poll_issues',
					params: { cursor_json: '', config: { repo: 'acme/api', labels: ['--json'] } }
				},
				fakeDir
			);
			expect(badLabel.error).toBeDefined();
		} finally {
			rmSync(fakeDir, { recursive: true, force: true });
		}
	});

	test('tracker.comment_pr_link checks paginated comments, posts once via stdin, and rejects query/fragment/credential URLs', () => {
		const fakeDir = makeFakeGhDir(`
			const fs = require('node:fs');
			const args = process.argv.slice(2);
			const statePath = process.env.GH_STATE_FILE;
			const comments = fs.existsSync(statePath) ? JSON.parse(fs.readFileSync(statePath, 'utf8')) : [];
			if (args[0] === 'api' && args.some((a) => a.includes('/comments'))) {
				// Return --slurp multi-page array of arrays
				process.stdout.write(JSON.stringify([comments]));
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

			const first = invokePlugin(
				{ jsonrpc: '2.0', id: 10, method: 'tracker.comment_pr_link', params: reqParams },
				fakeDir,
				{ GH_STATE_FILE: statePath }
			);
			expect(first.error).toBeUndefined();
			expect(first.result).toEqual({
				commented: true,
				already_linked: false,
				comment_url: 'https://github.com/acme/api/issues/42#issuecomment-1'
			});

			const second = invokePlugin(
				{ jsonrpc: '2.0', id: 11, method: 'tracker.comment_pr_link', params: reqParams },
				fakeDir,
				{ GH_STATE_FILE: statePath }
			);
			expect(second.error).toBeUndefined();
			expect(second.result).toEqual({
				commented: false,
				already_linked: true,
				comment_url: 'https://github.com/acme/api/issues/42#issuecomment-1'
			});

			// Reject credential-bearing, query-bearing, and fragment-bearing PR URLs (P2 #10)!
			for (const bad of [
				'https://tok@github.com/acme/api/pull/99',
				'https://github.com/acme/api/pull/99?token=abc',
				'https://github.com/acme/api/pull/99#section'
			]) {
				const resp = invokePlugin(
					{
						jsonrpc: '2.0',
						id: 12,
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
