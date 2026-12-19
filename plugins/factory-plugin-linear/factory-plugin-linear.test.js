import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { resolve } from 'node:path';

const PLUGIN_PATH = resolve(import.meta.dir, 'factory-plugin-linear.mjs');

let server;
let serverUrl;
let mode = 'normal';
let postedComments = [];
let recordedHeaders = [];

function makeIssue(n, updatedAt, overrides = {}) {
	return {
		id: `uuid-issue-${n}`,
		identifier: `LIN-${n}`,
		title: `Linear Issue ${n}`,
		description: `Body for LIN-${n}`,
		url: `https://linear.app/acme/issue/LIN-${n}`,
		priority: n % 5,
		createdAt: '2026-12-01T00:00:00.000Z',
		updatedAt,
		state: { name: 'Todo', type: 'unstarted' },
		team: { id: 'team-1', key: 'ENG', name: 'Engineering' },
		assignee: { id: 'u-1', name: 'Alice', email: 'alice@acme.test' },
		labels: { nodes: [{ name: 'factory-intake' }] },
		project: { id: 'proj-1', name: 'Atlas' },
		...overrides
	};
}

async function invokePlugin(rpcRequest, extraEnv = {}) {
	const env = {
		...process.env,
		LINEAR_API_URL: serverUrl,
		LINEAR_API_KEY: 'lin_api_test_secret_key',
		...extraEnv
	};
	if (extraEnv.LINEAR_API_KEY === null) {
		delete env.LINEAR_API_KEY;
	}
	return await new Promise((resolveDone, rejectDone) => {
		const child = spawn(process.execPath, [PLUGIN_PATH], {
			env,
			stdio: ['pipe', 'pipe', 'pipe']
		});
		let out = '';
		let err = '';
		child.stdout.on('data', (d) => (out += d.toString('utf8')));
		child.stderr.on('data', (d) => (err += d.toString('utf8')));
		child.on('error', rejectDone);
		child.on('close', (code) => {
			if (code !== 0) {
				rejectDone(new Error(`plugin exited ${code}: ${err}`));
				return;
			}
			try {
				resolveDone(JSON.parse(out.trim()));
			} catch (e) {
				rejectDone(new Error(`invalid JSON: ${out} (${e})`));
			}
		});
		child.stdin.write(JSON.stringify(rpcRequest) + '\n');
		child.stdin.end();
	});
}

beforeAll(async () => {
	server = createServer(async (req, res) => {
		const chunks = [];
		for await (const ch of req) chunks.push(ch);
		const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
		recordedHeaders.push({ auth: req.headers.authorization, variables: body.variables });

		if (mode === 'redirect') {
			res.writeHead(302, { location: 'https://evil.example/steal' });
			res.end();
			return;
		}
		if (mode === 'graphql_error') {
			res.writeHead(200, { 'content-type': 'application/json' });
			res.end(JSON.stringify({ errors: [{ message: 'Invalid Linear API key' }] }));
			return;
		}

		const query = String(body.query || '');
		if (query.includes('FactoryPollIssues')) {
			const filter = body.variables?.filter || {};
			const gte = filter.updatedAt?.gte ? Date.parse(filter.updatedAt.gte) : null;
			const lte = filter.updatedAt?.lte ? Date.parse(filter.updatedAt.lte) : null;
			const afterIdx = body.variables?.after ? Number(body.variables.after) : 0;
			const first = Number(body.variables?.first || 100);

			let dataset = [];
			if (mode === 'normal') {
				dataset = [
					makeIssue(412, '2026-12-10T10:00:00.000Z', { priority: 1 }),
					makeIssue(413, '2026-12-10T10:00:00.000Z', { priority: 2 }),
					makeIssue(414, '2026-12-10T10:00:00.000Z', { priority: 3 }),
					makeIssue(415, '2026-12-15T12:00:00.000Z', { priority: 4 })
				];
			} else if (mode === 'large_1050') {
				// 1,050 issues with distinct ascending timestamps (> 10 pages of 100 -> triggers upper_bound drill-down!)
				for (let n = 1; n <= 1050; n++) {
					const ts = new Date(Date.UTC(2026, 11, 1, 0, 0, n)).toISOString();
					dataset.push(makeIssue(n, ts, { priority: 2 }));
				}
			} else if (mode === 'bad_calendar_date') {
				dataset = [makeIssue(900, '2026-02-30T00:00:00Z')];
			}

			// Linear `orderBy: updatedAt` returns DESCENDING order!
			let filtered = dataset.filter((it) => {
				const t = Date.parse(it.updatedAt);
				if (gte !== null && t < gte) return false;
				if (lte !== null && t > lte) return false;
				return true;
			});
			filtered.sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt));
			const pageSlice = filtered.slice(afterIdx, afterIdx + first);
			const nextAfter = afterIdx + pageSlice.length;
			const hasNextPage = nextAfter < filtered.length;

			res.writeHead(200, { 'content-type': 'application/json' });
			res.end(
				JSON.stringify({
					data: {
						issues: {
							nodes: pageSlice,
							pageInfo: {
								hasNextPage,
								endCursor: hasNextPage ? String(nextAfter) : null
							}
						}
					}
				})
			);
			return;
		}

		if (query.includes('FactoryIssueComments')) {
			if (mode === 'bad_comment_body') {
				res.writeHead(200, { 'content-type': 'application/json' });
				res.end(
					JSON.stringify({
						data: {
							issue: {
								id: 'uuid-issue-412',
								identifier: 'LIN-412',
								comments: {
									nodes: [{ id: 'c-bad', body: null, url: null }],
									pageInfo: { hasNextPage: false, endCursor: null }
								}
							}
						}
					})
				);
				return;
			}
			const afterIdx = body.variables?.after ? Number(body.variables.after) : 0;
			const allComments =
				mode === 'page2_marker'
					? [
							{ id: 'c1', body: 'first comment', url: 'https://linear.app/acme/issue/LIN-412#c1' },
							{
								id: 'c2',
								body: 'Linked <!-- aifragments-factory:pr-link:https://github.com/acme/api/pull/99 -->',
								url: 'https://linear.app/acme/issue/LIN-412#c2'
							}
						]
					: postedComments;
			// Paginate 1 comment per page in `page2_marker` mode to prove multi-page comment traversal!
			const pageSize = mode === 'page2_marker' ? 1 : 100;
			const slice = allComments.slice(afterIdx, afterIdx + pageSize);
			const nextAfter = afterIdx + slice.length;
			const hasNextPage = nextAfter < allComments.length;
			res.writeHead(200, { 'content-type': 'application/json' });
			res.end(
				JSON.stringify({
					data: {
						issue: {
							id: 'uuid-issue-412',
							identifier: 'LIN-412',
							comments: {
								nodes: slice,
								pageInfo: { hasNextPage, endCursor: hasNextPage ? String(nextAfter) : null }
							}
						}
					}
				})
			);
			return;
		}

		if (query.includes('FactoryCommentCreate')) {
			const input = body.variables?.input;
			const idx = postedComments.length + 1;
			const rec = {
				id: `c-${idx}`,
				body: input.body,
				url: `https://linear.app/acme/issue/LIN-412#comment-${idx}`
			};
			postedComments.push(rec);
			res.writeHead(200, { 'content-type': 'application/json' });
			res.end(
				JSON.stringify({
					data: {
						commentCreate: {
							success: true,
							comment: { id: rec.id, url: rec.url }
						}
					}
				})
			);
			return;
		}

		res.writeHead(400);
		res.end();
	});

	await new Promise((resolveListen) => server.listen(0, '127.0.0.1', resolveListen));
	const addr = server.address();
	serverUrl = `http://127.0.0.1:${addr.port}/graphql`;
});

afterAll(async () => {
	if (server) {
		await new Promise((resolveClose) => server.close(resolveClose));
	}
});

describe('factory-plugin-linear JSON-RPC 2.0 tracker plugin', () => {
	test('tracker.poll_issues maps Linear priorities/UUIDs, paginates equal timestamps & >1000-issue windows, and enforces secret/limit guards', async () => {
		mode = 'normal';
		recordedHeaders = [];

		// 1. Poll first 2 of 3 equal-timestamp issues (oldest-first!)
		const p1 = await invokePlugin({
			jsonrpc: '2.0',
			id: 1,
			method: 'tracker.poll_issues',
			params: {
				cursor_json: '',
				limit: 2,
				config: {
					team: 'ENG',
					states: ['Todo', 'Backlog'],
					labels: ['factory-intake'],
					target_repo_slugs: ['api']
				}
			}
		});
		expect(p1.error).toBeUndefined();
		expect(recordedHeaders[0].auth).toBe('lin_api_test_secret_key');
		expect(p1.result.issues).toHaveLength(2);
		expect(p1.result.issues[0]).toMatchObject({
			external_id: 'linear:issue:uuid-issue-412',
			external_key: 'LIN-412',
			external_url: 'https://linear.app/acme/issue/LIN-412',
			priority: 'urgent',
			target_repo_slugs: ['api']
		});
		expect(p1.result.issues[1].priority).toBe('high');

		// 2. Follow-up poll with cursor picks up tied #414 (normal) and newer #415 (low) with ZERO duplicates!
		const p2 = await invokePlugin({
			jsonrpc: '2.0',
			id: 2,
			method: 'tracker.poll_issues',
			params: {
				cursor_json: p1.result.next_cursor_json,
				limit: 10,
				config: { team: 'ENG', labels: ['factory-intake'] }
			}
		});
		expect(p2.error).toBeUndefined();
		expect(p2.result.issues.map((i) => i.external_key)).toEqual(['LIN-414', 'LIN-415']);
		expect(p2.result.issues[0].priority).toBe('normal');
		expect(p2.result.issues[1].priority).toBe('low');

		// 3. Large >1,000-issue descending window narrows `upper_bound` and emits oldest issue #1 first without skipping!
		mode = 'large_1050';
		const lg1 = await invokePlugin({
			jsonrpc: '2.0',
			id: 3,
			method: 'tracker.poll_issues',
			params: { cursor_json: '', limit: 10, config: { team: 'ENG' } }
		});
		expect(lg1.error).toBeUndefined();
		expect(lg1.result.issues).toHaveLength(0);
		expect(JSON.parse(lg1.result.next_cursor_json).upper_bound).toBeDefined();

		const lg2 = await invokePlugin({
			jsonrpc: '2.0',
			id: 4,
			method: 'tracker.poll_issues',
			params: { cursor_json: lg1.result.next_cursor_json, limit: 10, config: { team: 'ENG' } }
		});
		expect(lg2.error).toBeUndefined();
		expect(lg2.result.issues).toHaveLength(10);
		expect(lg2.result.issues[0].external_key).toBe('LIN-1');
		expect(lg2.result.issues[9].external_key).toBe('LIN-10');

		// 4. Reject forbidden secret keys inside config JSON, missing LINEAR_API_KEY, bad calendar dates, bad limits, GraphQL errors & redirects!
		mode = 'normal';
		const secCfg = await invokePlugin({
			jsonrpc: '2.0',
			id: 5,
			method: 'tracker.poll_issues',
			params: { cursor_json: '', config: { team: 'ENG', api_key: 'lin_api_leaked' } }
		});
		expect(secCfg.error).toBeDefined();
		expect(secCfg.error.message).toContain('LINEAR_API_KEY');

		const noKey = await invokePlugin(
			{
				jsonrpc: '2.0',
				id: 6,
				method: 'tracker.poll_issues',
				params: { cursor_json: '', config: { team: 'ENG' } }
			},
			{ LINEAR_API_KEY: null }
		);
		expect(noKey.error).toBeDefined();

		for (const badLim of [0, 1.5, 201, -1]) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 7,
				method: 'tracker.poll_issues',
				params: { cursor_json: '', limit: badLim, config: { team: 'ENG' } }
			});
			expect(r.error).toBeDefined();
		}

		mode = 'bad_calendar_date';
		const badDate = await invokePlugin({
			jsonrpc: '2.0',
			id: 8,
			method: 'tracker.poll_issues',
			params: { cursor_json: '', config: { team: 'ENG' } }
		});
		expect(badDate.error).toBeDefined();

		mode = 'graphql_error';
		const gqlErr = await invokePlugin({
			jsonrpc: '2.0',
			id: 9,
			method: 'tracker.poll_issues',
			params: { cursor_json: '', config: { team: 'ENG' } }
		});
		expect(gqlErr.error).toBeDefined();

		mode = 'redirect';
		const redirErr = await invokePlugin({
			jsonrpc: '2.0',
			id: 10,
			method: 'tracker.poll_issues',
			params: { cursor_json: '', config: { team: 'ENG' } }
		});
		expect(redirErr.error).toBeDefined();
	});

	test('tracker.comment_pr_link inspects paginated comments fail-closed, deduplicates via HTML marker, and validates URLs', async () => {
		postedComments = [];
		const reqParams = {
			external_id: 'linear:issue:uuid-issue-412',
			external_key: 'LIN-412',
			pr_url: 'https://github.com/acme/api/pull/99',
			pr_number: 99,
			repo_slug: 'api',
			run_id: 'run-1',
			change_slug: 'ch-1',
			config: {}
		};

		// 1. Malformed comment body fails closed with zero writes
		mode = 'bad_comment_body';
		const badC = await invokePlugin({
			jsonrpc: '2.0',
			id: 20,
			method: 'tracker.comment_pr_link',
			params: reqParams
		});
		expect(badC.error).toBeDefined();
		expect(postedComments).toHaveLength(0);

		// 2. Marker on page 2 is detected cleanly (zero writes!)
		mode = 'page2_marker';
		const onP2 = await invokePlugin({
			jsonrpc: '2.0',
			id: 21,
			method: 'tracker.comment_pr_link',
			params: reqParams
		});
		expect(onP2.error).toBeUndefined();
		expect(onP2.result).toEqual({
			commented: false,
			already_linked: true,
			comment_url: 'https://linear.app/acme/issue/LIN-412#c2'
		});
		expect(postedComments).toHaveLength(0);

		// 3. Normal post + idempotent retry
		mode = 'normal';
		const c1 = await invokePlugin({
			jsonrpc: '2.0',
			id: 22,
			method: 'tracker.comment_pr_link',
			params: reqParams
		});
		expect(c1.error).toBeUndefined();
		expect(c1.result.commented).toBe(true);
		expect(postedComments).toHaveLength(1);

		const c2 = await invokePlugin({
			jsonrpc: '2.0',
			id: 23,
			method: 'tracker.comment_pr_link',
			params: reqParams
		});
		expect(c2.error).toBeUndefined();
		expect(c2.result.commented).toBe(false);
		expect(c2.result.already_linked).toBe(true);
		expect(postedComments).toHaveLength(1);

		// 4. Reject invalid PR URLs
		for (const bad of [
			'https://tok@github.com/acme/api/pull/99',
			'https://github.com/acme/api/pull/99?x=1',
			'https://github.com/acme/api/pull/99#frag',
			'https://bad_host.example/acme/api/pull/99',
			'https://github.com:0/acme/api/pull/99'
		]) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 24,
				method: 'tracker.comment_pr_link',
				params: { ...reqParams, pr_url: bad }
			});
			expect(r.error).toBeDefined();
		}
	});
});
