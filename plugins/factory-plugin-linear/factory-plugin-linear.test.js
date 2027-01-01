import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { resolve } from 'node:path';

const PLUGIN_PATH = resolve(import.meta.dir, 'factory-plugin-linear.mjs');

let server;
let serverUrl;
let mode = 'normal';
let postedComments = [];
let recordedRequests = [];
let commentPageCalls = 0;

function makeUuid(n) {
	const hex = n.toString(16).padStart(12, '0');
	return `11111111-2222-4333-8444-${hex}`;
}

function makeIssue(n, updatedAt, overrides = {}) {
	return {
		id: makeUuid(n),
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
		child.stdout.setEncoding('utf8').on('data', (d) => (out += d));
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
		recordedRequests.push({ auth: req.headers.authorization, variables: body.variables, query: body.query });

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
			if (mode === 'missing_page_info') {
				res.writeHead(200, { 'content-type': 'application/json' });
				res.end(
					JSON.stringify({
						data: {
							issues: {
								nodes: [makeIssue(412, '2026-12-10T10:00:00.000Z')]
							}
						}
					})
				);
				return;
			}
			if (mode === 'repeated_end_cursor') {
				res.writeHead(200, { 'content-type': 'application/json' });
				res.end(
					JSON.stringify({
						data: {
							issues: {
								nodes: [makeIssue(412, '2026-12-10T10:00:00.000Z')],
								pageInfo: { hasNextPage: true, endCursor: 'stuck-cursor' }
							}
						}
					})
				);
				return;
			}
			if (mode === 'non_uuid_id') {
				res.writeHead(200, { 'content-type': 'application/json' });
				res.end(
					JSON.stringify({
						data: {
							issues: {
								nodes: [makeIssue(412, '2026-12-10T10:00:00.000Z', { id: 'LIN-412' })],
								pageInfo: { hasNextPage: false, endCursor: null }
							}
						}
					})
				);
				return;
			}
			if (mode === 'non_string_url') {
				res.writeHead(200, { 'content-type': 'application/json' });
				res.end(
					JSON.stringify({
						data: {
							issues: {
								nodes: [makeIssue(412, '2026-12-10T10:00:00.000Z', { url: 12345 })],
								pageInfo: { hasNextPage: false, endCursor: null }
							}
						}
					})
				);
				return;
			}
			if (mode === 'sub_ms_timestamp') {
				res.writeHead(200, { 'content-type': 'application/json' });
				res.end(
					JSON.stringify({
						data: {
							issues: {
								nodes: [makeIssue(412, '2026-12-10T10:00:00.123456Z')],
								pageInfo: { hasNextPage: false, endCursor: null }
							}
						}
					})
				);
				return;
			}

			const filter = body.variables?.filter || {};
			const gt = filter.updatedAt?.gt ? Date.parse(filter.updatedAt.gt) : null;
			const gte = filter.updatedAt?.gte ? Date.parse(filter.updatedAt.gte) : null;
			const lt = filter.updatedAt?.lt ? Date.parse(filter.updatedAt.lt) : null;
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
			} else if (mode === 'hierarchy') {
				const ts = '2026-12-10T10:00:00.000Z';
				dataset = [
					makeIssue(18, ts, {
						parent: null,
						children: {
							nodes: [
								makeIssue(32, ts, { title: 'Add\u0007checks', description: 'Verify:\n\t- OK\u0085' }),
								null,
								makeIssue(30, ts, { state: null, description: null }),
								makeIssue(31, ts, { description: '' })
							],
							pageInfo: { hasNextPage: true }
						}
					}),
					makeIssue(30, ts, { parent: { identifier: ' LIN-18\u0000' }, children: { nodes: [] } }),
					makeIssue(33, ts, { children: null }),
					makeIssue(34, ts, { children: { nodes: [null, { identifier: 'bad' }] } })
				];
			} else if (mode === 'large_hierarchy') {
				const ts = '2026-12-10T10:00:00.000Z';
				const child = makeIssue(99, ts, { description: '🚀'.repeat(12_000) });
				for (let n = 1; n <= 16; n++) {
					dataset.push(makeIssue(n, ts, {
						description: 'A'.repeat(20_000),
						children: { nodes: [child] }
					}));
				}
			} else if (mode === 'large_1050_with_boundary_tie') {
				// 1,050 issues where #49..#53 share the EXACT page-cap boundary timestamp T(51)!
				for (let n = 1; n <= 1050; n++) {
					const sec = n >= 49 && n <= 53 ? 51 : n;
					const ts = new Date(Date.UTC(2026, 11, 1, 0, 0, sec)).toISOString();
					dataset.push(makeIssue(n, ts, { priority: 2 }));
				}
			} else if (mode === 'one_older_plus_1000_tied') {
				// Pass 2 P0 reproduction: 1 older issue at T0 + EXACTLY 1,000 tied newer issues at T1!
				dataset.push(makeIssue(1, '2026-12-01T00:00:00.000Z', { priority: 1 }));
				for (let n = 2; n <= 1001; n++) {
					dataset.push(makeIssue(n, '2026-12-10T10:00:00.000Z', { priority: 2 }));
				}
			} else if (mode === 'one_older_moved_to_t2_plus_1000_tied') {
				// Pass 3 P1 dynamic mutation: issue #1 moved from T0 -> T2 between inclusive & exclusive probes!
				for (let n = 2; n <= 1001; n++) {
					dataset.push(makeIssue(n, '2026-12-10T10:00:00.000Z', { priority: 2 }));
				}
				dataset.push(makeIssue(1, '2026-12-12T00:00:00.000Z', { priority: 1 }));
			} else if (mode === 'large_descriptions_20x60kb') {
				// Pass 3 P1: 20 coordinator-valid issues each carrying a 60 KiB description (<= 65,536 B
				// per-item coordinator cap, ~1.2 MiB combined > 1 MiB JSON-RPC transport cap!)
				const bigDesc = 'D'.repeat(60 * 1024);
				for (let n = 1; n <= 20; n++) {
					const ts = new Date(Date.UTC(2026, 11, 1, 0, 0, n)).toISOString();
					dataset.push(makeIssue(n, ts, { description: bigDesc }));
				}
			} else if (mode === 'over_64kb_multibyte_description') {
				// Issue exceeding coordinator's 65,536-byte description cap, 300-byte title cap,
				// 32-label cap, 64-byte label cap (17 four-byte emoji = 68 bytes), and control-char rule,
				// followed by a second normal issue to confirm batch delivery & cursor advancement!
				const manyLabels = [
					{ name: '🚀'.repeat(17) },
					{ name: 'ctrl\u0007\u0085label' },
					{ name: 'ctrl\u0007\u0085label' }, // duplicate after normalization
					...Array.from({ length: 35 }, (_, i) => ({ name: `lbl-${i + 1}` }))
				];
				dataset = [
					makeIssue(1, '2026-12-01T00:00:01.000Z', {
						title: '🚀'.repeat(90),
						description: '🚀'.repeat(20_000),
						labels: { nodes: manyLabels }
					}),
					makeIssue(2, '2026-12-01T00:00:02.000Z', {
						title: 'Follow-up normal issue'
					})
				];
			} else if (mode === 'oversized_1001_single_ms') {
				for (let n = 1; n <= 1001; n++) {
					dataset.push(makeIssue(n, '2026-12-10T10:00:00.000Z', { priority: 2 }));
				}
			} else if (mode === 'bad_calendar_date') {
				dataset = [makeIssue(900, '2026-02-30T00:00:00Z')];
			}

			// Linear `orderBy: updatedAt` returns DESCENDING order!
			const filtered = dataset.filter((it) => {
				const t = Date.parse(it.updatedAt);
				if (gt !== null && !(t > gt)) return false;
				if (gte !== null && !(t >= gte)) return false;
				if (lt !== null && !(t < lt)) return false;
				if (lte !== null && !(t <= lte)) return false;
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
			commentPageCalls += 1;
			if (mode === 'bad_comment_body') {
				res.writeHead(200, { 'content-type': 'application/json' });
				res.end(
					JSON.stringify({
						data: {
							issue: {
								id: makeUuid(412),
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
			if (mode === 'missing_comment_page_info') {
				res.writeHead(200, { 'content-type': 'application/json' });
				res.end(
					JSON.stringify({
						data: {
							issue: {
								id: makeUuid(412),
								identifier: 'LIN-412',
								comments: {
									nodes: [{ id: 'c1', body: 'hi', url: null }],
									pageInfo: { hasNextPage: null, endCursor: null }
								}
							}
						}
					})
				);
				return;
			}
			if (mode === 'inconsistent_issue_uuid_across_pages') {
				const afterIdx = body.variables?.after ? Number(body.variables.after) : 0;
				res.writeHead(200, { 'content-type': 'application/json' });
				res.end(
					JSON.stringify({
						data: {
							issue: {
								id: afterIdx === 0 ? makeUuid(412) : makeUuid(999),
								identifier: 'LIN-412',
								comments: {
									nodes: [{ id: `c-${afterIdx}`, body: 'hello', url: null }],
									pageInfo: {
										hasNextPage: afterIdx === 0,
										endCursor: afterIdx === 0 ? '1' : null
									}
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
			const pageSize = mode === 'page2_marker' ? 1 : 100;
			const slice = allComments.slice(afterIdx, afterIdx + pageSize);
			const nextAfter = afterIdx + slice.length;
			const hasNextPage = nextAfter < allComments.length;
			res.writeHead(200, { 'content-type': 'application/json' });
			res.end(
				JSON.stringify({
					data: {
						issue: {
							id: makeUuid(412),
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
	test('tracker.poll_issues inlines ordered sub-issues and records hierarchy without credentials', async () => {
		mode = 'hierarchy';
		recordedRequests = [];
		const response = await invokePlugin({
			jsonrpc: '2.0', id: 1, method: 'tracker.poll_issues', params: { config: { team: 'ENG' } }
		});
		const query = recordedRequests[0].query.replace(/\s+/g, ' ');
		expect(query).toContain('parent { id identifier title }');
		expect(query).toContain('children(first: 25) { nodes { id identifier title description state { name type } } pageInfo { hasNextPage } }');
		expect(JSON.stringify(response)).not.toContain('lin_api_test_secret_key');
		expect(JSON.stringify(response)).not.toContain('LINEAR_API_KEY');
		const [story, child, flat, invalid] = response.result.issues;
		expect(story.description).toBe([
			'Body for LIN-18', '## Sub-Issues', '### LIN-32: Add checks [Todo]', 'Verify:\n\t- OK',
			'### LIN-30: Linear Issue 30', '### LIN-31: Linear Issue 31 [Todo]',
			'[Sub-issues truncated after 25 — see remaining sub-issues in Linear]'
		].join('\n\n'));
		expect(story.metadata_json).toMatchObject({
			parent_key: null, child_keys: ['LIN-32', 'LIN-30', 'LIN-31'], children_truncated: true
		});
		expect(child.metadata_json.parent_key).toBe('LIN-18');
		for (const issue of [child, flat, invalid]) {
			expect(issue.description).toBe(`Body for ${issue.external_key}`);
			expect(issue.metadata_json.child_keys).toBeUndefined();
			expect(issue.metadata_json.children_truncated).toBeUndefined();
		}
	});

	test('tracker.poll_issues bounds combined UTF-8 descriptions and the serialized hierarchy batch', async () => {
		mode = 'large_hierarchy';
		const response = await invokePlugin({
			jsonrpc: '2.0', id: 2, method: 'tracker.poll_issues', params: { limit: 20, config: { team: 'ENG' } }
		});
		expect(Buffer.byteLength(JSON.stringify(response)) + 1).toBeLessThan(850 * 1024);
		expect(response.result.issues.length).toBeLessThan(16);
		const issue = response.result.issues[0];
		expect(issue.metadata_json.description_truncated).toBe(true);
		expect(issue.description).toContain('## Sub-Issues\n\n### LIN-99: Linear Issue 99 [Todo]\n\n🚀');
		expect(issue.description.endsWith('[Truncated by factory-plugin-linear — see full issue in Linear]')).toBe(true);
		expect(Buffer.byteLength(issue.description)).toBeLessThanOrEqual(65_536);
		expect(Buffer.byteLength(issue.description)).toBeGreaterThan(65_532);
		expect(issue.description).not.toMatch(/[\p{Cs}\uFFFD]/u);
	});

	test('tracker.poll_issues sends exact filters, drains all 1,050 issues w/ boundary ties with zero stalls/dups, and enforces strict validation', async () => {
		mode = 'normal';
		recordedRequests = [];

		// 1. Poll with full team + states + labels + assignee + project filters and verify exact GraphQL filter variables!
		const p1 = await invokePlugin({
			jsonrpc: '2.0',
			id: 1,
			method: 'tracker.poll_issues',
			params: {
				cursor_json: '',
				limit: 2,
				config: {
					team: 'ENG',
					project: 'Atlas',
					states: ['Todo', 'Backlog'],
					labels: ['factory-intake', 'backend'],
					assignee: 'alice@acme.test',
					target_repo_slugs: ['api']
				}
			}
		});
		expect(p1.error).toBeUndefined();
		expect(recordedRequests[0].auth).toBe('lin_api_test_secret_key');
		expect(recordedRequests[0].variables.filter).toEqual({
			team: { key: { eqIgnoreCase: 'ENG' } },
			project: { name: { eqIgnoreCase: 'Atlas' } },
			state: { name: { in: ['Todo', 'Backlog'] } },
			and: [
				{ labels: { some: { name: { eqIgnoreCase: 'factory-intake' } } } },
				{ labels: { some: { name: { eqIgnoreCase: 'backend' } } } }
			],
			assignee: { email: { eqIgnoreCase: 'alice@acme.test' } }
		});
		expect(p1.result.issues).toHaveLength(2);
		expect(p1.result.issues[0]).toMatchObject({
			external_id: `linear:issue:${makeUuid(412)}`,
			external_key: 'LIN-412',
			external_url: 'https://linear.app/acme/issue/LIN-412',
			priority: 'urgent',
			target_repo_slugs: ['api']
		});
		expect(p1.result.issues[1].priority).toBe('high');

		// 2. Follow-up poll with cursor picks up tied #414 and newer #415 with ZERO duplicates!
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

		// 3. Pass 1 P0: Full drain of ALL 1,050 issues with a 5-issue tie (#49..#53) spanning the 1,000-item
		//    page-cap boundary -> every issue emitted EXACTLY ONCE, then subsequent poll is empty & stable!
		mode = 'large_1050_with_boundary_tie';
		let cursor = '';
		const seenKeys = [];
		const seenSet = new Set();
		for (let round = 0; round < 20; round++) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 100 + round,
				method: 'tracker.poll_issues',
				params: { cursor_json: cursor, limit: 200, config: { team: 'ENG' } }
			});
			expect(r.error).toBeUndefined();
			for (const it of r.result.issues) {
				expect(seenSet.has(it.external_key)).toBe(false);
				seenSet.add(it.external_key);
				seenKeys.push(it.external_key);
			}
			cursor = r.result.next_cursor_json;
			if (seenKeys.length === 1050) break;
		}
		expect(seenKeys).toHaveLength(1050);
		// Pass 2 P2: Verify the COMPLETE exact ascending sequence of all 1,050 keys!
		const expected1050 = Array.from({ length: 1050 }, (_, i) => `LIN-${i + 1}`);
		expect(seenKeys).toEqual(expected1050);
		// Subsequent poll returns 0 issues and preserves identical cursor!
		const afterDrain = await invokePlugin({
			jsonrpc: '2.0',
			id: 199,
			method: 'tracker.poll_issues',
			params: { cursor_json: cursor, limit: 200, config: { team: 'ENG' } }
		});
		expect(afterDrain.error).toBeUndefined();
		expect(afterDrain.result.issues).toHaveLength(0);
		expect(afterDrain.result.next_cursor_json).toBe(cursor);

		// 3b. Pass 2 P0: 1 older issue at T0 + EXACTLY 1,000 tied newer issues at T1 ->
		//     drains ALL 1,001 distinct issues cleanly without throwing or stalling!
		mode = 'one_older_plus_1000_tied';
		let c1001 = '';
		const keys1001 = [];
		const set1001 = new Set();
		for (let round = 0; round < 15; round++) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 150 + round,
				method: 'tracker.poll_issues',
				params: { cursor_json: c1001, limit: 200, config: { team: 'ENG' } }
			});
			expect(r.error).toBeUndefined();
			for (const it of r.result.issues) {
				expect(set1001.has(it.external_key)).toBe(false);
				set1001.add(it.external_key);
				keys1001.push(it.external_key);
			}
			c1001 = r.result.next_cursor_json;
			if (keys1001.length === 1001) break;
		}
		expect(keys1001).toHaveLength(1001);
		expect(keys1001[0]).toBe('LIN-1');
		expect(keys1001[1000]).toBe('LIN-1001');

		// 3b-ii. Pass 3 P1 dynamic mutation: older issue #1 moves from T0 -> T2 right before the
		//        exclusive `< T1` probe! Plugin transitions cleanly to `verify_equality_ts: T1`,
		//        drains all 1,000 tied issues at T1, then picks up moved #1 at T2 with ZERO stranding!
		mode = 'one_older_plus_1000_tied';
		const dynP1 = await invokePlugin({
			jsonrpc: '2.0',
			id: 170,
			method: 'tracker.poll_issues',
			params: { cursor_json: '', limit: 200, config: { team: 'ENG' } }
		});
		expect(dynP1.error).toBeUndefined();
		const dynP2 = await invokePlugin({
			jsonrpc: '2.0',
			id: 171,
			method: 'tracker.poll_issues',
			params: { cursor_json: dynP1.result.next_cursor_json, limit: 200, config: { team: 'ENG' } }
		});
		expect(dynP2.error).toBeUndefined();
		expect(JSON.parse(dynP2.result.next_cursor_json).upper_bound_exclusive).toBe(true);
		// Mutate upstream between inclusive and exclusive probes: move #1 from T0 -> T2!
		mode = 'one_older_moved_to_t2_plus_1000_tied';
		let dynCursor = dynP2.result.next_cursor_json;
		const dynSet = new Set();
		for (let round = 0; round < 15 && dynSet.size < 1001; round++) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 172 + round,
				method: 'tracker.poll_issues',
				params: { cursor_json: dynCursor, limit: 200, config: { team: 'ENG' } }
			});
			expect(r.error).toBeUndefined();
			for (const it of r.result.issues) {
				expect(dynSet.has(it.external_key)).toBe(false);
				dynSet.add(it.external_key);
			}
			dynCursor = r.result.next_cursor_json;
		}
		expect(dynSet.size).toBe(1001);
		expect(dynSet.has('LIN-1')).toBe(true);
		expect(dynSet.has('LIN-1001')).toBe(true);

		// 3c. Pass 3 P1: 20 coordinator-valid issues each with 60 KiB descriptions (<= 65,536 B each,
		//     ~1.2 MiB combined) split automatically into < 1 MiB JSON-RPC responses across polls!
		mode = 'large_descriptions_20x60kb';
		let bigCursor = '';
		const bigKeys = [];
		let bigRounds = 0;
		for (let round = 0; round < 5 && bigKeys.length < 20; round++) {
			bigRounds += 1;
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 180 + round,
				method: 'tracker.poll_issues',
				params: { cursor_json: bigCursor, limit: 200, config: { team: 'ENG' } }
			});
			expect(r.error).toBeUndefined();
			expect(Buffer.byteLength(JSON.stringify(r), 'utf8')).toBeLessThan(1024 * 1024);
			for (const it of r.result.issues) {
				expect(Buffer.byteLength(it.description, 'utf8')).toBeLessThanOrEqual(65_536);
				bigKeys.push(it.external_key);
			}
			bigCursor = r.result.next_cursor_json;
		}
		expect(bigRounds).toBeGreaterThanOrEqual(2);
		expect(bigKeys).toEqual(Array.from({ length: 20 }, (_, i) => `LIN-${i + 1}`));

		// 3d. Over-65,536-byte multibyte descriptions & >300-byte titles are UTF-8-safely truncated
		//     to coordinator intake bounds (`<= 65,536 B` / `<= 300 B`) without splitting surrogate pairs,
		//     AND genuinely >1,000-issue single-ms buckets fail closed via `verify_equality_ts`!
		mode = 'over_64kb_multibyte_description';
		const truncRes = await invokePlugin({
			jsonrpc: '2.0',
			id: 190,
			method: 'tracker.poll_issues',
			params: { cursor_json: '', limit: 50, config: { team: 'ENG' } }
		});
		expect(truncRes.error).toBeUndefined();
		expect(truncRes.result.issues).toHaveLength(2);
		const truncIssue = truncRes.result.issues[0];
		expect(Buffer.byteLength(truncIssue.title, 'utf8')).toBeLessThanOrEqual(300);
		expect(Buffer.byteLength(truncIssue.description, 'utf8')).toBeLessThanOrEqual(65_536);
		expect(truncIssue.labels.length).toBeLessThanOrEqual(32);
		for (const lbl of truncIssue.labels) {
			expect(Buffer.byteLength(lbl, 'utf8')).toBeGreaterThanOrEqual(1);
			expect(Buffer.byteLength(lbl, 'utf8')).toBeLessThanOrEqual(64);
			expect(/\p{Cc}/u.test(lbl)).toBe(false);
		}
		expect(truncIssue.labels[0]).toBe('🚀'.repeat(16));
		expect(truncIssue.labels[1]).toBe('ctrl label');
		expect(new Set(truncIssue.labels).size).toBe(truncIssue.labels.length);
		expect(truncIssue.metadata_json.title_truncated).toBe(true);
		expect(truncIssue.metadata_json.description_truncated).toBe(true);
		expect(truncIssue.metadata_json.labels_truncated).toBe(true);
		expect(truncRes.result.issues[1].external_key).toBe('LIN-2');
		// Verify zero lone UTF-16 surrogates after truncation
		expect(/[\uD800-\uDFFF]/.test(truncIssue.description.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, ''))).toBe(false);

		mode = 'oversized_1001_single_ms';
		let overCursor = '';
		let overErr = null;
		for (let round = 0; round < 6; round++) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 191 + round,
				method: 'tracker.poll_issues',
				params: { cursor_json: overCursor, limit: 200, config: { team: 'ENG' } }
			});
			if (r.error) {
				overErr = r.error;
				break;
			}
			overCursor = r.result.next_cursor_json;
		}
		expect(overErr).not.toBeNull();
		expect(overErr.message).toContain('exceeds 1000 issues in a single millisecond');

		// 4. Malformed filter types AND unsupported CLI filters (`repo`, `milestone`) MUST fail closed
		//    with ZERO outbound HTTP requests!
		mode = 'normal';
		const reqCountBeforeBadCfg = recordedRequests.length;
		for (const badCfg of [
			{ team: ['ENG'] },
			{ states: 'Todo' },
			{ labels: 'factory-intake' },
			{ target_repo_slugs: 'api' },
			{ assignee: 123 },
			{ repo: 'acme/api' },
			{ milestone: 'Sprint-12' }
		]) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 200,
				method: 'tracker.poll_issues',
				params: { cursor_json: '', config: badCfg }
			});
			expect(r.error).toBeDefined();
		}
		expect(recordedRequests.length).toBe(reqCountBeforeBadCfg);

		// 5. Reject camelCase, separator, and nested secret keys in config JSON!
		for (const secCfg of [
			{ team: 'ENG', api_key: 'x' },
			{ team: 'ENG', apiKey: 'x' },
			{ team: 'ENG', 'api-key': 'x' },
			{ team: 'ENG', accessToken: 'x' },
			{ team: 'ENG', linearApiKey: 'x' },
			{ team: 'ENG', nested: [{ Authorization: 'Bearer x' }] }
		]) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 201,
				method: 'tracker.poll_issues',
				params: { cursor_json: '', config: secCfg }
			});
			expect(r.error).toBeDefined();
			expect(r.error.message).toContain('LINEAR_API_KEY');
		}

		// 6. Reject missing API key, bad endpoint URL (?/#), bad limits, missing pageInfo, repeated cursor, non-UUID id, non-string url, sub-ms timestamp, bad calendar date, GraphQL errors & redirects!
		const noKey = await invokePlugin(
			{ jsonrpc: '2.0', id: 202, method: 'tracker.poll_issues', params: { cursor_json: '', config: { team: 'ENG' } } },
			{ LINEAR_API_KEY: null }
		);
		expect(noKey.error).toBeDefined();

		for (const badEndpoint of [`${serverUrl}?`, `${serverUrl}#`, 'http://example.com/graphql']) {
			const r = await invokePlugin(
				{ jsonrpc: '2.0', id: 203, method: 'tracker.poll_issues', params: { cursor_json: '', config: { team: 'ENG' } } },
				{ LINEAR_API_URL: badEndpoint }
			);
			expect(r.error).toBeDefined();
		}

		for (const badLim of [0, 1.5, 201, -1]) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 204,
				method: 'tracker.poll_issues',
				params: { cursor_json: '', limit: badLim, config: { team: 'ENG' } }
			});
			expect(r.error).toBeDefined();
		}

		for (const badMode of [
			'missing_page_info',
			'repeated_end_cursor',
			'non_uuid_id',
			'non_string_url',
			'sub_ms_timestamp',
			'bad_calendar_date',
			'graphql_error',
			'redirect'
		]) {
			mode = badMode;
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 205,
				method: 'tracker.poll_issues',
				params: { cursor_json: '', config: { team: 'ENG' } }
			});
			expect(r.error).toBeDefined();
		}
	});

	test('tracker.comment_pr_link validates UUID pinning, pageInfo, comments fail-closed, marker dedup & strict URLs', async () => {
		postedComments = [];
		commentPageCalls = 0;
		const reqParams = {
			external_id: `linear:issue:${makeUuid(412)}`,
			external_key: 'LIN-412',
			pr_url: 'https://github.com/acme/api/pull/99',
			pr_number: 99,
			repo_slug: 'api',
			run_id: 'run-1',
			change_slug: 'ch-1',
			config: {}
		};

		// 1. Malformed comments, missing pageInfo, and inconsistent UUID across pages MUST fail closed with ZERO writes!
		for (const badMode of [
			'bad_comment_body',
			'missing_comment_page_info',
			'inconsistent_issue_uuid_across_pages'
		]) {
			mode = badMode;
			const res = await invokePlugin({
				jsonrpc: '2.0',
				id: 300,
				method: 'tracker.comment_pr_link',
				params: reqParams
			});
			expect(res.error).toBeDefined();
			expect(postedComments).toHaveLength(0);
		}

		// 2. Reject non-UUID external_id and forbidden secret keys in comment config
		mode = 'normal';
		const badExtId = await invokePlugin({
			jsonrpc: '2.0',
			id: 301,
			method: 'tracker.comment_pr_link',
			params: { ...reqParams, external_id: 'linear:issue:not-a-uuid' }
		});
		expect(badExtId.error).toBeDefined();

		const secComment = await invokePlugin({
			jsonrpc: '2.0',
			id: 302,
			method: 'tracker.comment_pr_link',
			params: { ...reqParams, config: { accessToken: 'leak' } }
		});
		expect(secComment.error).toBeDefined();

		// 3. Marker on page 2 is detected cleanly (zero writes!)
		mode = 'page2_marker';
		const onP2 = await invokePlugin({
			jsonrpc: '2.0',
			id: 303,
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

		// 4. Normal post + idempotent retry
		mode = 'normal';
		const c1 = await invokePlugin({
			jsonrpc: '2.0',
			id: 304,
			method: 'tracker.comment_pr_link',
			params: reqParams
		});
		expect(c1.error).toBeUndefined();
		expect(c1.result.commented).toBe(true);
		expect(postedComments).toHaveLength(1);

		const c2 = await invokePlugin({
			jsonrpc: '2.0',
			id: 305,
			method: 'tracker.comment_pr_link',
			params: reqParams
		});
		expect(c2.error).toBeUndefined();
		expect(c2.result.commented).toBe(false);
		expect(c2.result.already_linked).toBe(true);
		expect(postedComments).toHaveLength(1);

		// 5. Reject invalid PR URLs including >253-char DNS hostname
		const longHost = `${'a'.repeat(60)}.${'b'.repeat(60)}.${'c'.repeat(60)}.${'d'.repeat(60)}.${'e'.repeat(30)}.com`;
		for (const bad of [
			'https://tok@github.com/acme/api/pull/99',
			'https://github.com/acme/api/pull/99?x=1',
			'https://github.com/acme/api/pull/99#frag',
			'https://bad_host.example/acme/api/pull/99',
			'https://github.com:0/acme/api/pull/99',
			`https://${longHost}/pull/1`
		]) {
			const r = await invokePlugin({
				jsonrpc: '2.0',
				id: 306,
				method: 'tracker.comment_pr_link',
				params: { ...reqParams, pr_url: bad }
			});
			expect(r.error).toBeDefined();
		}
	});
});
