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

function invokePlugin(rpcRequest, fakeBinDir) {
	const stdout = execFileSync(process.execPath, [PLUGIN_PATH], {
		input: JSON.stringify(rpcRequest) + '\n',
		encoding: 'utf8',
		env: {
			...process.env,
			PATH: `${fakeBinDir}:${process.env.PATH || ''}`
		}
	});
	return JSON.parse(stdout.trim());
}

describe('factory-plugin-github tracker JSON-RPC 2.0 methods', () => {
	test('tracker.poll_issues maps labels/priority, filters cursor incrementally, and rejects flag injection', () => {
		const fakeDir = makeFakeGhDir(`
			const fs = require('node:fs');
			const args = process.argv.slice(2);
			fs.writeFileSync(${JSON.stringify('args.json')}.replace('args.json', process.env.GH_ARGS_LOG), JSON.stringify(args));
			const issues = [
				{
					number: 41,
					id: 'I_41',
					title: 'Old issue before cursor',
					body: 'Already seen',
					url: 'https://github.com/acme/api/issues/41',
					labels: [{ name: 'factory-intake' }],
					milestone: null,
					assignees: [],
					state: 'OPEN',
					createdAt: '2026-12-01T10:00:00Z',
					updatedAt: '2026-12-01T10:00:00Z'
				},
				{
					number: 42,
					id: 'I_42',
					title: 'Fix webhook retry backoff',
					body: 'Add jitter and DLQ.',
					url: 'https://github.com/acme/api/issues/42',
					labels: [{ name: 'factory-intake' }, { name: 'priority:high' }],
					milestone: { title: 'M2b' },
					assignees: [{ login: 'alice' }],
					state: 'OPEN',
					createdAt: '2026-12-10T10:00:00Z',
					updatedAt: '2026-12-15T12:00:00Z'
				}
			];
			process.stdout.write(JSON.stringify(issues));
		`);
		const argsLog = join(fakeDir, 'gh-args.json');
		process.env.GH_ARGS_LOG = argsLog;

		try {
			const resp = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 1,
					method: 'tracker.poll_issues',
					params: {
						cursor_json: JSON.stringify({ last_updated_at: '2026-12-10T00:00:00Z' }),
						limit: 25,
						config: {
							repo: 'acme/api',
							labels: ['factory-intake'],
							milestone: 'M2b',
							assignee: 'alice',
							target_repo_slugs: ['api']
						}
					}
				},
				fakeDir
			);

			expect(resp.jsonrpc).toBe('2.0');
			expect(resp.id).toBe(1);
			expect(resp.error).toBeUndefined();
			expect(resp.result.issues).toHaveLength(1);
			expect(resp.result.issues[0]).toMatchObject({
				external_id: 'github:issue:acme/api#42',
				external_key: 'acme/api#42',
				external_url: 'https://github.com/acme/api/issues/42',
				title: 'Fix webhook retry backoff',
				description: 'Add jitter and DLQ.',
				priority: 'high',
				labels: ['factory-intake', 'priority:high'],
				target_repo_slugs: ['api']
			});
			expect(JSON.parse(resp.result.next_cursor_json)).toEqual({
				last_updated_at: '2026-12-15T12:00:00Z'
			});

			const passedArgs = JSON.parse(readFileSync(argsLog, 'utf8'));
			expect(passedArgs).toContain('--repo');
			expect(passedArgs).toContain('acme/api');
			expect(passedArgs).toContain('--label');
			expect(passedArgs).toContain('factory-intake');
			expect(passedArgs).toContain('--milestone');
			expect(passedArgs).toContain('M2b');

			// Reject flag injection in repo & label!
			const badRepo = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 2,
					method: 'tracker.poll_issues',
					params: { cursor_json: '', config: { repo: '--evil/repo' } }
				},
				fakeDir
			);
			expect(badRepo.error).toBeDefined();
			expect(badRepo.error.message).toContain("must not start with '-'");

			const badLabel = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 3,
					method: 'tracker.poll_issues',
					params: { cursor_json: '', config: { repo: 'acme/api', labels: ['--json'] } }
				},
				fakeDir
			);
			expect(badLabel.error).toBeDefined();
		} finally {
			delete process.env.GH_ARGS_LOG;
			rmSync(fakeDir, { recursive: true, force: true });
		}
	});

	test('tracker.comment_pr_link posts once via stdin and deduplicates via HTML marker', () => {
		const fakeDir = makeFakeGhDir(`
			const fs = require('node:fs');
			const args = process.argv.slice(2);
			const statePath = process.env.GH_STATE_FILE;
			const comments = fs.existsSync(statePath) ? JSON.parse(fs.readFileSync(statePath, 'utf8')) : [];
			if (args[0] === 'issue' && args[1] === 'view') {
				process.stdout.write(JSON.stringify({ comments }));
			} else if (args[0] === 'issue' && args[1] === 'comment') {
				const body = fs.readFileSync(0, 'utf8');
				const url = 'https://github.com/acme/api/issues/42#issuecomment-' + (comments.length + 1);
				comments.push({ body, url });
				fs.writeFileSync(statePath, JSON.stringify(comments));
				process.stdout.write(url + '\\n');
			} else {
				process.exit(1);
			}
		`);
		const statePath = join(fakeDir, 'comments.json');
		process.env.GH_STATE_FILE = statePath;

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

			// First call posts comment via stdin (`--body-file -`)
			const first = invokePlugin(
				{ jsonrpc: '2.0', id: 10, method: 'tracker.comment_pr_link', params: reqParams },
				fakeDir
			);
			expect(first.error).toBeUndefined();
			expect(first.result).toEqual({
				commented: true,
				already_linked: false,
				comment_url: 'https://github.com/acme/api/issues/42#issuecomment-1'
			});

			// Second identical call detects HTML marker and deduplicates cleanly!
			const second = invokePlugin(
				{ jsonrpc: '2.0', id: 11, method: 'tracker.comment_pr_link', params: reqParams },
				fakeDir
			);
			expect(second.error).toBeUndefined();
			expect(second.result).toEqual({
				commented: false,
				already_linked: true,
				comment_url: 'https://github.com/acme/api/issues/42#issuecomment-1'
			});

			// Reject credential-bearing or non-https PR URL!
			const badUrl = invokePlugin(
				{
					jsonrpc: '2.0',
					id: 12,
					method: 'tracker.comment_pr_link',
					params: { ...reqParams, pr_url: 'https://tok@github.com/acme/api/pull/99' }
				},
				fakeDir
			);
			expect(badUrl.error).toBeDefined();
		} finally {
			delete process.env.GH_STATE_FILE;
			rmSync(fakeDir, { recursive: true, force: true });
		}
	});
});
