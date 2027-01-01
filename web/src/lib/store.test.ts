import { afterEach, describe, expect, it, vi } from 'vitest';
import { resolveDefaultApiBase } from './api';
import { createStaticDemoSnapshot } from './demo-snapshot';
import { FactoryMissionStore } from './store.svelte';

describe('intake and archive mutations', () => {
	const sync = {
		project_id: 'proj-atlas',
		plugin_id: 'issues',
		config: {},
		limit: null,
		target_repo_ids: ['repo-atlas-api'],
		preferred_workflow_id: null,
		dry_run: false,
		reset_cursor: false
	};

	it('previews and imports once, patches per row, restores and starts offline', async () => {
		const fetch = vi.fn();
		vi.stubGlobal('fetch', fetch);
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();
		const size = store.snapshot.requirements.length;
		await store.syncTracker({ ...sync, dry_run: true });
		expect(store.snapshot.requirements.length).toBe(size);
		const {
			items: [req]
		} = await store.syncTracker(sync);
		expect((await store.syncTracker(sync)).skipped).toBe(1);
		expect(store.snapshot.requirements.length).toBe(size + 1);
		const results = await store.bulkPatchRequirements([req.id, 'gone'], {
			priority: 'high',
			preferred_workflow_id: 'bugfix-fast-v2'
		});
		expect(results[0].error).toBeUndefined();
		expect(results[1].error).toContain('not found');
		expect(req.priority).toBe('high');
		await store.bulkPatchRequirements([req.id], { archive: true });
		expect(await store.unarchiveRequirement(req.id)).toBe(true);
		expect(await store.unarchiveRequirement(req.id)).toBe(false);
		const id = await store.startQueuedRequirement(req.id);
		expect(store.snapshot.runs.find((r) => r.id === id)).toMatchObject({
			requirement_id: req.id,
			workflow_id: 'bugfix-fast-v2',
			current_stage: 'enqueue'
		});
		await expect(store.startQueuedRequirement(req.id)).rejects.toThrow();
		await store.archiveRequirement(req.id);
		expect(await store.unarchiveRequirement(req.id)).toBe(false);
		expect(fetch).not.toHaveBeenCalled();
	});

	it('uses encoded live endpoints, keeps partial failures and refreshes once per mutation', async () => {
		const store = new FactoryMissionStore();
		const refresh = vi.spyOn(store, 'refreshState').mockResolvedValue();
		const fetch = vi.fn(async (url: string) =>
			url.endsWith('/bad')
				? new Response('conflict', { status: 409 })
				: Response.json({ run_id: 'run', ok: true })
		);
		vi.stubGlobal('fetch', fetch);
		await store.syncTracker({ ...sync, dry_run: true });
		expect(refresh).not.toHaveBeenCalled();
		await store.syncTracker(sync);
		expect(await store.unarchiveRequirement('a/b')).toBe(true);
		expect(await store.startQueuedRequirement('a/b')).toBe('run');
		const rows = await store.bulkPatchRequirements(['ok', 'bad', 'ok'], { archive: true });
		expect(rows).toEqual([{ id: 'ok' }, { id: 'bad', error: expect.any(String) }]);
		expect(refresh).toHaveBeenCalledTimes(4);
		expect(fetch.mock.calls.map(([url]) => url.split('/requirements/')[1])).toEqual([
			'sync-tracker',
			'sync-tracker',
			'a%2Fb/unarchive',
			'a%2Fb/start',
			'ok',
			'bad'
		]);
		expect(fetch).toHaveBeenLastCalledWith(
			expect.any(String),
			expect.objectContaining({ method: 'PATCH', body: '{"archive":true}' })
		);
	});

	it('discards a start completion after switching to demo', async () => {
		const store = new FactoryMissionStore();
		vi.stubGlobal('fetch', async () => Response.json({ run_id: 'late' }));
		const pending = store.startQueuedRequirement('id');
		store.enableStaticDemoMode();
		await expect(pending).rejects.toThrow('Connection mode changed');
	});
});

class FakeEventSource {
	static instances: FakeEventSource[] = [];
	url: string;
	closed = false;
	onopen: (() => void) | null = null;
	onmessage: ((ev: { data: string }) => void) | null = null;
	onerror: (() => void) | null = null;

	constructor(url: string) {
		this.url = url;
		FakeEventSource.instances.push(this);
	}

	close(): void {
		this.closed = true;
	}
}

afterEach(() => {
	FakeEventSource.instances = [];
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

describe('FactoryMissionStore mode isolation, SSE reconnect resync & static gates', () => {
	it('P1-10: switching to Static Demo invalidates an in-flight connectLive() response', async () => {
		let resolveFetch!: (value: Response) => void;
		const delayedFetch = vi.fn(
			() =>
				new Promise<Response>((resolve) => {
					resolveFetch = resolve;
				})
		);
		vi.stubGlobal('fetch', delayedFetch);
		vi.stubGlobal('EventSource', FakeEventSource);

		const store = new FactoryMissionStore();
		const livePromise = store.connectLive();

		// User switches to Static Demo BEFORE the live fetch resolves
		store.enableStaticDemoMode();
		expect(store.staticMode).toBe(true);

		// Now the stale live response resolves with a distinct non-demo snapshot
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		liveSnap.projects = [];
		resolveFetch(
			new Response(JSON.stringify(liveSnap), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await livePromise;

		// Static Demo fixtures must remain intact and zero live EventSource opened
		expect(store.staticMode).toBe(true);
		expect(store.snapshot.demo_mode).toBe(true);
		expect(store.snapshot.projects).toHaveLength(2);
		expect(FakeEventSource.instances).toHaveLength(0);
	});

	it('P1-9: SSE open/reconnect and stream_lag_resync trigger snapshot and active run resync', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;

		let stateCalls = 0;
		let runEventCalls = 0;
		vi.stubGlobal(
			'fetch',
			vi.fn(async (input: string) => {
				if (input.endsWith('/api/state')) {
					stateCalls += 1;
					return new Response(JSON.stringify(liveSnap), {
						status: 200,
						headers: { 'content-type': 'application/json' }
					});
				}
				if (input.includes('/api/runs/run-atlas-checkout/events')) {
					runEventCalls += 1;
					return new Response(JSON.stringify([]), {
						status: 200,
						headers: { 'content-type': 'application/json' }
					});
				}
				return new Response('not found', { status: 404 });
			})
		);
		vi.stubGlobal('EventSource', FakeEventSource);

		const store = new FactoryMissionStore();
		store.setActiveRunId('run-atlas-checkout');
		await store.connectLive();
		expect(FakeEventSource.instances).toHaveLength(1);
		const es = FakeEventSource.instances[0];

		const stateBefore = stateCalls;
		const eventsBefore = runEventCalls;

		// Simulate EventSource error -> reconnect -> onopen
		es.onerror?.();
		expect(store.connected).toBe(false);
		es.onopen?.();
		await new Promise((r) => setTimeout(r, 15));
		expect(store.connected).toBe(true);
		expect(stateCalls).toBeGreaterThan(stateBefore);
		expect(runEventCalls).toBeGreaterThan(eventsBefore);

		// Simulate server broadcast lag resync event
		const stateBeforeLag = stateCalls;
		es.onmessage?.({
			data: JSON.stringify({
				event_type: 'state_updated',
				reason: 'stream_lag_resync',
				ts_ms: 999
			})
		});
		await new Promise((r) => setTimeout(r, 15));
		expect(stateCalls).toBeGreaterThan(stateBeforeLag);
	});

	it('P1-10: static demo gate resolution updates both run and stage attempt consistently', async () => {
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();

		const ok = await store.resolveGate('gate-m2-herder-ask', {
			answers: { 'q-herder-scrollback': { selected: ['2,000 lines (Recommended)'], custom: null } }
		});
		expect(ok).toBe(true);

		const run = store.snapshot.runs.find((r) => r.id === 'run-m2-herder')!;
		const att = store.snapshot.stage_attempts.find((a) => a.id === 'att-m2-herder-disc-1')!;
		expect(run.status).toBe('running');
		expect(att.status).toBe('running');
	});

	it('P1-6 & P1-7: connectLive clears static telemetry and mode switch invalidates in-flight launchStage', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		const backendTurn = [
			{
				kind: 'turn_ended',
				turn_index: 4,
				model: 'anthropic/claude-opus-4-6',
				input_tokens: 42_800,
				output_tokens: 6_150,
				cache_read_tokens: 28_000,
				cost_usd: 0.41,
				ts_ms: 1_760_000_037_500
			}
		];

		let resolveLaunch!: (resp: Response) => void;
		vi.stubGlobal(
			'fetch',
			vi.fn((input: string) => {
				if (input.endsWith('/api/state')) {
					return Promise.resolve(
						new Response(JSON.stringify(liveSnap), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.includes('/api/runs/run-atlas-checkout/events')) {
					return Promise.resolve(
						new Response(JSON.stringify(backendTurn), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/stages/launch')) {
					return new Promise<Response>((resolve) => {
						resolveLaunch = resolve;
					});
				}
				return Promise.resolve(new Response('not found', { status: 404 }));
			})
		);
		vi.stubGlobal('EventSource', FakeEventSource);

		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();
		// Static Demo holds openai/gpt-6.3-astra fixture for run-atlas-checkout
		expect(store.runEvents['run-atlas-checkout']).toHaveLength(2);

		await store.connectLive();
		await store.loadRunEvents('run-atlas-checkout');
		// P1-7: Only backend's 1 event exists — zero static fixture contamination!
		expect(store.runEvents['run-atlas-checkout']).toHaveLength(1);
		expect(
			store.runEvents['run-atlas-checkout'][0].kind === 'turn_ended' &&
				store.runEvents['run-atlas-checkout'][0].model
		).toBe('anthropic/claude-opus-4-6');

		// P1-6: Start live launchStage, switch to Static Demo mid-flight -> MUST return null!
		const launchPromise = store.launchStage({
			project_name: 'p',
			repo_path: '/tmp/r',
			title: 't',
			prompt: 'p',
			stage_id: 'discover',
			persona_id: null,
			trust_project_pi: null
		});
		store.enableStaticDemoMode();
		resolveLaunch(
			new Response(
				JSON.stringify({
					run_id: 'run-stale-live',
					attempt_id: 'att-stale',
					mux_handle: {
						node_id: 'local',
						mux_kind: 'rex',
						session_id: 's',
						window_id: 'w',
						block_id: 'b',
						session_label: 'l'
					}
				}),
				{ status: 200, headers: { 'content-type': 'application/json' } }
			)
		);
		const returnedRunId = await launchPromise;
		expect(returnedRunId).toBeNull();
	});

	it('M1a: loads static artifacts, filters memory search, and accepts/rejects memory proposals cleanly', async () => {
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();

		const art = await store.loadArtifactContent('art-atlas-arch');
		expect(art).not.toBeNull();
		expect(art!.content).toContain('"advisory"');

		const hits = await store.searchMemory('vendor neutral');
		expect(hits).toHaveLength(1);
		expect(hits[0].id).toBe('mem-proj-factory-arch');

		const docCountBefore = store.snapshot.memory_docs.length;
		const accepted = await store.acceptMemoryProposal('mp-atlas-idempotency');
		expect(accepted).toBe(true);
		expect(store.snapshot.memory_docs.length).toBe(docCountBefore + 1);
		expect(
			store.snapshot.memory_proposals.find((p) => p.id === 'mp-atlas-idempotency')?.status
		).toBe('accepted');
	});

	it('P1 #1: reconnect clears previously loaded workflow catalog and exposes failure when /api/workflows fails', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		let failCatalog = false;
		vi.stubGlobal('EventSource', FakeEventSource);
		vi.stubGlobal(
			'fetch',
			vi.fn(async (input: string) => {
				if (input.endsWith('/api/state')) {
					return new Response(JSON.stringify(liveSnap), {
						status: 200,
						headers: { 'content-type': 'application/json' }
					});
				}
				if (input.endsWith('/api/workflows')) {
					if (failCatalog) {
						return new Response(JSON.stringify({ error: 'catalog unavailable' }), {
							status: 503,
							headers: { 'content-type': 'application/json' }
						});
					}
					return new Response(
						JSON.stringify({
							workflows: [
								{
									id: 'feature-sdlc-v2',
									version: 2,
									workflow_family: 'feature-sdlc',
									summary: 'Live v2 short summary',
									description: 'Live v2 detailed description',
									best_use: 'Standard product features',
									delivery: {
										branch_strategy: 'rebase_on_main',
										on_plan_invalidated: 'escalate_human',
										max_plan_revisions: 3,
										stacked: {
											start_next_after: 'push_pr',
											restack_timing: 'on_parent_merge',
											retarget_base: true,
											push_mode: 'force_with_lease'
										},
										rebase_on_main: {
											auto_rebase_before_pr: true,
											auto_rebase_on_main_drift: 'on_merge'
										},
										conflict_policy: {
											mode: 'harness_resolve',
											resolver_persona: 'careful-implementer',
											verifier_persona: 'merge-verifier',
											require_test_review: true
										},
										merge_mode: 'squash'
									},
									memory_defaults: { task_max_bytes: 24576 },
									task_memory: { initiative: [], change: [] },
									stages: [{ id: 'discover', kind: 'harness', board_column: 'discover', transitions: {} }]
								}
							]
						}),
						{ status: 200, headers: { 'content-type': 'application/json' } }
					);
				}
				return new Response('not found', { status: 404 });
			})
		);

		const store = new FactoryMissionStore();
		await store.connectLive();
		// Allow async loadWorkflowCatalog() to settle
		await new Promise((r) => setTimeout(r, 15));
		expect(store.workflowsLoaded).toBe(true);
		expect(store.workflowsError).toBeNull();
		expect(store.workflows).toHaveLength(1);

		// Automatic SSE disconnect invalidates readiness, and SSE reconnect reloads /api/workflows!
		const es = FakeEventSource.instances[FakeEventSource.instances.length - 1]!;
		failCatalog = true;
		es.onerror?.();
		expect(store.workflowsLoaded).toBe(false);
		es.onopen?.();
		await new Promise((r) => setTimeout(r, 15));
		expect(store.workflowsLoaded).toBe(false);
		expect(store.workflowsError).toContain('catalog unavailable');
		expect(store.workflows).toHaveLength(0);

		// Explicit reconnect when /api/workflows recovers restores live catalog cleanly!
		failCatalog = false;
		await store.connectLive();
		await new Promise((r) => setTimeout(r, 15));
		expect(store.workflowsLoaded).toBe(true);
		expect(store.workflowsError).toBeNull();
		expect(store.workflows).toHaveLength(1);
	});

	it('P1: an in-flight /api/workflows response settling AFTER SSE disconnect MUST NOT restore readiness', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		let resolveCatalog!: (resp: Response) => void;
		let deferNextCatalog = true;
		vi.stubGlobal('EventSource', FakeEventSource);
		vi.stubGlobal(
			'fetch',
			vi.fn(async (input: string) => {
				if (input.endsWith('/api/state')) {
					return new Response(JSON.stringify(liveSnap), {
						status: 200,
						headers: { 'content-type': 'application/json' }
					});
				}
				if (input.endsWith('/api/workflows')) {
					if (deferNextCatalog) {
						deferNextCatalog = false;
						return new Promise<Response>((resolve) => {
							resolveCatalog = resolve;
						});
					}
					return new Response(JSON.stringify({ workflows: [] }), {
						status: 200,
						headers: { 'content-type': 'application/json' }
					});
				}
				return new Response('not found', { status: 404 });
			})
		);

		const store = new FactoryMissionStore();
		await store.connectLive();
		// Catalog request #1 is still in flight; now SSE disconnects BEFORE #1 settles!
		const es = FakeEventSource.instances[FakeEventSource.instances.length - 1]!;
		es.onerror?.();
		expect(store.connected).toBe(false);
		expect(store.workflowsLoaded).toBe(false);

		// Stale catalog response #1 now resolves after disconnect -> MUST be ignored!
		resolveCatalog(
			new Response(
				JSON.stringify({
					workflows: [
						{
							id: 'stale-v2',
							version: 2,
							workflow_family: 'feature-sdlc',
							summary: 'Stale summary',
							description: 'Stale',
							best_use: 'Stale test fixture',
							delivery: {
								branch_strategy: 'rebase_on_main',
								on_plan_invalidated: 'escalate_human',
								max_plan_revisions: 3,
								stacked: {
									start_next_after: 'push_pr',
									restack_timing: 'on_parent_merge',
									retarget_base: true,
									push_mode: 'force_with_lease'
								},
								rebase_on_main: {
									auto_rebase_before_pr: true,
									auto_rebase_on_main_drift: 'on_merge'
								},
								conflict_policy: {
									mode: 'harness_resolve',
									resolver_persona: 'careful-implementer',
									verifier_persona: 'merge-verifier',
									require_test_review: true
								},
								merge_mode: 'squash'
							},
							memory_defaults: { task_max_bytes: 24576 },
							task_memory: { initiative: [], change: [] },
							stages: [{ id: 'discover', kind: 'harness', board_column: 'discover', transitions: {} }]
						}
					]
				}),
				{ status: 200, headers: { 'content-type': 'application/json' } }
			)
		);
		await new Promise((r) => setTimeout(r, 15));
		expect(store.workflowsLoaded).toBe(false);
		expect(store.workflows).toHaveLength(0);

		// Fresh SSE reconnect loads fresh catalog and restores readiness!
		es.onopen?.();
		await new Promise((r) => setTimeout(r, 15));
		expect(store.connected).toBe(true);
		expect(store.workflowsLoaded).toBe(true);
	});

	it('M1b PR 2: supports Persona CRUD and Awareness acknowledge/revert in Static Demo Mode', async () => {
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();

		const initialCount = store.snapshot.personas.length;
		const created = await store.createPersona({
			id: 'sec-auditor',
			name: 'Security Auditor',
			role: 'Audit auth boundaries',
			system_instructions: 'Check zero-inbound boundaries.',
			models: [{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' }],
			max_transient_errors_before_failover: 2,
			stage_budget_cap_usd: 3.0,
			skills: ['threat-model'],
			extensions: ['factory-bridge.ts'],
			mcp_allowlist: { servers: [] }
		});
		expect(created.ok).toBe(true);
		expect(store.snapshot.personas).toHaveLength(initialCount + 1);

		const dup = await store.createPersona({
			id: 'sec-auditor',
			name: 'Duplicate',
			role: 'Dup',
			system_instructions: '',
			models: [{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'medium' }],
			max_transient_errors_before_failover: 2,
			stage_budget_cap_usd: null,
			skills: [],
			extensions: [],
			mcp_allowlist: { servers: [] }
		});
		expect(dup.ok).toBe(false);

		const updated = await store.updatePersona('sec-auditor', {
			id: 'sec-auditor',
			name: 'Principal Security Auditor',
			role: 'Audit auth boundaries',
			system_instructions: 'Check zero-inbound boundaries.',
			models: [{ provider: 'openai', id: 'gpt-6.3-astra', thinking: 'high' }],
			max_transient_errors_before_failover: 3,
			stage_budget_cap_usd: 4.5,
			skills: ['threat-model'],
			extensions: ['factory-bridge.ts'],
			mcp_allowlist: { servers: [] }
		});
		expect(updated.ok).toBe(true);
		expect(store.snapshot.personas.find((p) => p.id === 'sec-auditor')?.name).toBe(
			'Principal Security Auditor'
		);

		// Deleting a built-in unreferenced persona (`docs-curator`) OR referenced (`merge-verifier`) must be blocked
		const blockedBuiltin = await store.deletePersona('docs-curator');
		expect(blockedBuiltin.ok).toBe(false);
		const blocked = await store.deletePersona('merge-verifier');
		expect(blocked.ok).toBe(false);

		// Deleting unreferenced custom persona succeeds
		const deleted = await store.deletePersona('sec-auditor');
		expect(deleted.ok).toBe(true);
		expect(store.snapshot.personas).toHaveLength(initialCount);

		// Awareness feed acknowledge (idempotent timestamp) & revert
		expect(
			store.snapshot.memory_awareness_events.find((e) => e.id === 'aware-mv-01')?.acknowledged_at_ms
		).toBeNull();
		expect(await store.acknowledgeMemoryAwareness('aware-mv-01')).toBe(true);
		const firstAckTs = store.snapshot.memory_awareness_events.find(
			(e) => e.id === 'aware-mv-01'
		)?.acknowledged_at_ms;
		expect(firstAckTs).not.toBeNull();

		// Re-acknowledging preserves original timestamp (COALESCE parity)
		await new Promise((r) => setTimeout(r, 5));
		expect(await store.acknowledgeMemoryAwareness('aware-mv-01')).toBe(true);
		expect(
			store.snapshot.memory_awareness_events.find((e) => e.id === 'aware-mv-01')?.acknowledged_at_ms
		).toBe(firstAckTs);

		expect(await store.revertMemoryAwareness('aware-mv-01')).toBe(true);
		const reverted = store.snapshot.memory_awareness_events.find((e) => e.id === 'aware-mv-01')!;
		expect(reverted.status).toBe('reverted');
		expect(reverted.revert_commit_sha).toBeTruthy();
	});

	it('P1-3 & P1-8: reports revert_conflict truthfully, stays in live reconnecting mode on unreachable daemon (never hijacks to Static Demo), and auto-recovers', async () => {
		vi.useFakeTimers();
		try {
			// 1. Unreachable daemon MUST stay in live reconnecting mode (NOT auto-switch to Static Demo!)
			let reachable = false;
			const liveSnap = createStaticDemoSnapshot();
			liveSnap.demo_mode = false;
			const conflictEvent = {
				...liveSnap.memory_awareness_events[0],
				status: 'revert_conflict' as const
			};

			vi.stubGlobal(
				'fetch',
				vi.fn((input: string) => {
					if (!reachable) {
						return Promise.reject(new Error('ECONNREFUSED'));
					}
					if (input.endsWith('/api/state')) {
						return Promise.resolve(
							new Response(JSON.stringify(liveSnap), {
								status: 200,
								headers: { 'content-type': 'application/json' }
							})
						);
					}
					if (input.endsWith('/api/workflows')) {
						return Promise.resolve(
							new Response(JSON.stringify({ workflows: [] }), {
								status: 200,
								headers: { 'content-type': 'application/json' }
							})
						);
					}
					if (input.endsWith('/api/harness-tests')) {
						return Promise.resolve(
							new Response(JSON.stringify({ sessions: [] }), {
								status: 200,
								headers: { 'content-type': 'application/json' }
							})
						);
					}
					if (input.endsWith('/api/memory/awareness/aware-mv-01/revert')) {
						return Promise.resolve(
							new Response(JSON.stringify({ ok: true, event: conflictEvent }), {
								status: 200,
								headers: { 'content-type': 'application/json' }
							})
						);
					}
					return Promise.resolve(new Response('{}', { status: 200 }));
				})
			);

			const fallbackStore = new FactoryMissionStore();
			await fallbackStore.connectLive();
			expect(fallbackStore.staticMode).toBe(false);
			expect(fallbackStore.connected).toBe(false);
			expect(fallbackStore.reconnecting).toBe(true);
			expect(fallbackStore.snapshot.runs).toHaveLength(0);

			// Once daemon comes back, automatic backoff reconnect recovers without manual clicks!
			reachable = true;
			await vi.advanceTimersByTimeAsync(1100);
			expect(fallbackStore.staticMode).toBe(false);
			expect(fallbackStore.connected).toBe(true);
			expect(fallbackStore.reconnecting).toBe(false);
			expect(fallbackStore.snapshot.runs.length).toBe(liveSnap.runs.length);
			fallbackStore.disconnectSse();

			// Explicit enableStaticDemoMode still restores STATIC_DEMO_WORKFLOWS cleanly!
			fallbackStore.enableStaticDemoMode();
			expect(fallbackStore.staticMode).toBe(true);
			expect(fallbackStore.reconnecting).toBe(false);
			expect(fallbackStore.workflowsLoaded).toBe(true);
			expect(fallbackStore.workflows.length).toBe(10);
			expect(fallbackStore.notice?.title).toBe('Static Demo Mode active');

			// P2 #7: Switching back to Live dismisses the Static Demo notice cleanly!
			await fallbackStore.connectLive();
			expect(fallbackStore.staticMode).toBe(false);
			expect(fallbackStore.notice).toBeNull();
			fallbackStore.disconnectSse();
		} finally {
			vi.useRealTimers();
		}

		// 2. Live revert_conflict returns false and surfaces warn notice instead of success (P1-3)
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		const conflictEvent = {
			...liveSnap.memory_awareness_events[0],
			status: 'revert_conflict' as const
		};

		vi.stubGlobal(
			'fetch',
			vi.fn((input: string) => {
				if (input.endsWith('/api/state')) {
					return Promise.resolve(
						new Response(JSON.stringify(liveSnap), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/workflows')) {
					return Promise.resolve(
						new Response(JSON.stringify({ workflows: [] }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/memory/awareness/aware-mv-01/revert')) {
					return Promise.resolve(
						new Response(JSON.stringify({ ok: true, event: conflictEvent }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				return Promise.resolve(new Response('not found', { status: 404 }));
			})
		);
		vi.stubGlobal('EventSource', FakeEventSource);

		const liveStore = new FactoryMissionStore();
		await liveStore.connectLive();
		const ok = await liveStore.revertMemoryAwareness('aware-mv-01');
		expect(ok).toBe(false);
		expect(liveStore.notice?.tone).toBe('warn');
		expect(liveStore.notice?.title).toContain('Revert conflict');
	});

	it('RFC-005: resolveDefaultApiBase prefers env override, uses same-origin in production on ANY port (incl. 5173/4173), and falls back in Vite DEV/SSR', () => {
		expect(resolveDefaultApiBase('http://127.0.0.1:9999/', false, 'http://127.0.0.1:5555')).toBe(
			'http://127.0.0.1:9999'
		);
		expect(resolveDefaultApiBase(undefined, false, 'http://127.0.0.1:5555')).toBe(
			'http://127.0.0.1:5555'
		);
		// Production embedded daemon bound on 5173 or 4173 MUST still talk same-origin (never cross-daemon to 4170!)
		expect(resolveDefaultApiBase(undefined, false, 'http://127.0.0.1:5173')).toBe(
			'http://127.0.0.1:5173'
		);
		expect(resolveDefaultApiBase(undefined, false, 'http://127.0.0.1:4173')).toBe(
			'http://127.0.0.1:4173'
		);
		// Vite dev server (`DEV === true`) defaults to daemon on 4170 unless VITE_FACTORY_API_URL overrides
		expect(resolveDefaultApiBase(undefined, true, 'http://localhost:5173')).toBe(
			'http://127.0.0.1:4170'
		);
		expect(resolveDefaultApiBase(undefined, false, undefined)).toBe('http://127.0.0.1:4170');
	});
});

describe('Operator comments, run abort & task archiving (fb-37dc8f1d / fb-6fa47fc4 / fb-5d70e3ee)', () => {
	it('static demo: comments append to the snapshot and are scoped to their run', async () => {
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();
		const before = store.snapshot.run_comments.length;

		const saved = await store.addRunComment('run-atlas-checkout', '  use Postgres  ', {
			stageId: 'plan_signoff'
		});
		expect(saved?.body).toBe('use Postgres');
		expect(saved?.stage_id).toBe('plan_signoff');
		expect(store.snapshot.run_comments.length).toBe(before + 1);
		expect(store.snapshot.run_comments.filter((c) => c.run_id === 'run-atlas-checkout')).toHaveLength(
			2
		);

		// Blank comments are ignored (never persisted).
		expect(await store.addRunComment('run-atlas-checkout', '   ')).toBeNull();
		expect(store.snapshot.run_comments.length).toBe(before + 1);
	});

	it('static demo: abortRun cancels the run, its gates and archives the task', async () => {
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();

		expect(await store.abortRun('run-m2-herder', 'operator_abort')).toBe(true);

		const run = store.snapshot.runs.find((r) => r.id === 'run-m2-herder')!;
		expect(run.status).toBe('cancelled');
		const requirement = store.snapshot.requirements.find((r) => r.id === run.requirement_id)!;
		expect(requirement.status).toBe('archived');
		expect(
			store.snapshot.gates.filter((g) => g.run_id === 'run-m2-herder' && g.status === 'pending')
		).toHaveLength(0);
		expect(
			store.snapshot.stage_attempts
				.filter((a) => a.run_id === 'run-m2-herder')
				.every(
					(a) =>
						![
							'queued',
							'running',
							'waiting_for_human',
							'waiting_for_external',
							'paused_for_takeover',
							'needs_intervention'
						].includes(a.status)
				)
		).toBe(true);
		// Mirrors the live store: the closure reason is recorded once (idempotent retries).
		const reasonComments = () =>
			store.snapshot.run_comments.filter(
				(c) => c.run_id === 'run-m2-herder' && c.body === 'aborted: operator_abort'
			).length;
		expect(reasonComments()).toBe(1);
		await store.abortRun('run-m2-herder', 'operator_abort');
		expect(reasonComments()).toBe(1);
	});

	it('static demo: archiveRequirement archives the task and closes a non-terminal run', async () => {
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();

		const runBefore = store.snapshot.runs.find((r) => r.requirement_id === 'req-atlas-checkout')!;
		expect(['completed', 'failed', 'cancelled']).not.toContain(runBefore.status);

		expect(await store.archiveRequirement('req-atlas-checkout', 'operator_archive')).toBe(true);
		expect(
			store.snapshot.requirements.find((r) => r.id === 'req-atlas-checkout')!.status
		).toBe('archived');
		// Live semantics: a non-terminal Run is cancelled, its gates and waits neutralized.
		expect(store.snapshot.runs.find((r) => r.id === runBefore.id)!.status).toBe('cancelled');
		expect(
			store.snapshot.gates.filter((g) => g.run_id === runBefore.id && g.status === 'pending')
		).toHaveLength(0);
	});

	it('static demo: archiveRun archives and restores finished DONE runs (including aborted/archived requirements) while refusing active runs in both directions (PR 3)', async () => {
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();

		const activeRun = store.snapshot.runs.find((r) => r.status !== 'completed' && r.status !== 'failed' && r.status !== 'cancelled')!;
		const prevUpdated = activeRun.updated_at_ms;
		expect(await store.archiveRun(activeRun.id, false)).toBe(false);
		expect(await store.archiveRun(activeRun.id, true)).toBe(false);
		expect(activeRun.archived_at_ms).toBeUndefined();
		expect(activeRun.updated_at_ms).toBe(prevUpdated);

		// Aborted run has requirement.status === 'archived': restoring MUST restore requirement visibility!
		await store.abortRun('run-m2-herder', 'operator_abort');
		const abortedRun = store.snapshot.runs.find((r) => r.id === 'run-m2-herder')!;
		expect(abortedRun.status).toBe('cancelled');
		expect(
			store.snapshot.requirements.find((r) => r.id === abortedRun.requirement_id)!.status
		).toBe('archived');
		expect(await store.archiveRun('run-m2-herder', true)).toBe(true);
		expect(abortedRun.archived_at_ms).toBeUndefined();
		expect(
			store.snapshot.requirements.find((r) => r.id === abortedRun.requirement_id)!.status
		).toBe('completed');

		// Archive + restore completed run cleanly
		expect(await store.archiveRun('run-m2-herder', false)).toBe(true);
		expect(typeof abortedRun.archived_at_ms).toBe('number');
		expect(await store.archiveRun('run-m2-herder', true)).toBe(true);
		expect(abortedRun.archived_at_ms).toBeUndefined();
	});
});

describe('Harness profiles & model catalog mode isolation (P0 #4 / P0 #5)', () => {
	it('connectLive clears static-demo catalogs, loads live catalog, and Static Demo restores fixtures', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		const liveCatalog = {
			harness_id: 'pi-plain',
			agent_dir: '/live/agent',
			models_json_exists: true,
			models_store_exists: false,
			last_modified_ms: 999,
			models: [
				{
					provider: 'live-gw',
					id: 'vendor/live-model',
					qualified_id: 'live-gw/vendor/live-model',
					name: 'Live Only Model',
					source: 'custom',
					reasoning: true,
					context_window: 500_000,
					max_tokens: 64_000,
					cost_input_per_m: 1,
					cost_output_per_m: 2,
					base_url_host: 'live.example.invalid',
					curated: true
				}
			],
			warnings: []
		};

		vi.stubGlobal(
			'fetch',
			vi.fn((input: string) => {
				if (input.endsWith('/api/state')) {
					return Promise.resolve(
						new Response(JSON.stringify(liveSnap), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/workflows')) {
					return Promise.resolve(
						new Response(JSON.stringify({ workflows: [] }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.includes('/api/harnesses/pi-plain/models')) {
					return Promise.resolve(
						new Response(JSON.stringify(liveCatalog), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.includes('/api/harnesses/codex-cli/models')) {
					return Promise.resolve(
						new Response(JSON.stringify({ ...liveCatalog, harness_id: 'codex-cli', models: [] }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				return Promise.resolve(new Response('not found', { status: 404 }));
			})
		);
		vi.stubGlobal('EventSource', FakeEventSource);

		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();
		// In Static Demo mode: fixture catalog has 3 builtin models
		expect(store.harnessCatalogs['pi-plain']?.models).toHaveLength(3);

		await store.connectLive();
		await new Promise((r) => setTimeout(r, 20));
		expect(store.staticMode).toBe(false);
		expect(store.harnessCatalogs['pi-plain']?.models).toHaveLength(1);
		expect(store.harnessCatalogs['pi-plain']?.models[0].qualified_id).toBe(
			'live-gw/vendor/live-model'
		);

		// Switching back to Static Demo restores deterministic fixtures (never retains live catalog!)
		store.enableStaticDemoMode();
		expect(store.harnessCatalogs['pi-plain']?.models).toHaveLength(3);
		expect(store.harnessCatalogs['pi-plain']?.models[0].qualified_id).toBe(
			'anthropic/claude-sonnet-4-6'
		);
	});

	it('static demo: harness CRUD, built-in protection, and node provided_harnesses work cleanly', async () => {
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();

		const created = await store.createHarness({
			id: 'pi-gw-demo',
			name: 'Pi Gateway Demo',
			description: 'Managed gateway',
			kind: 'pi',
			binary: 'pi',
			builtin: false,
			agent_dir_mode: 'factory_managed',
			managed_agent_dir: null,
			host_symlinks: [],
			extra_extensions: [],
			extra_skills: [],
			declined_skills: [],
			declined_extensions: [],
			declined_mcp_servers: [],
			declined_personas: [],
			stage_env: { FLAG: '1' },
			env_passthrough: [],
			mcp_allowlist: { servers: [] },
			enabled_models: [],
			default_models: [],
			persona_models: {},
			writable_dirs: [],
			catalog_refresh: null
		});
		expect(created.ok).toBe(true);
		expect(store.snapshot.harness_profiles.some((h) => h.id === 'pi-gw-demo')).toBe(true);

		// Built-in `pi-plain` cannot be deleted
		expect((await store.deleteHarness('pi-plain')).ok).toBe(false);

		// Update node provided harnesses
		const nodeUpd = await store.updateNodeHarnesses('local', ['pi-plain', 'pi-gw-demo']);
		expect(nodeUpd.ok).toBe(true);
		expect(store.snapshot.nodes.find((n) => n.id === 'local')?.provided_harnesses).toEqual([
			'pi-plain',
			'pi-gw-demo'
		]);

		// Delete unreferenced custom harness succeeds
		expect((await store.deleteHarness('pi-gw-demo')).ok).toBe(true);
		expect(store.snapshot.harness_profiles.some((h) => h.id === 'pi-gw-demo')).toBe(false);
	});

	it('P1 #5: stale in-flight catalog GET cannot overwrite a newer refresh or resurrect a deleted profile', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		let currentSnap = JSON.parse(JSON.stringify(liveSnap));

		let resolveSlowGet!: (resp: Response) => void;
		let getCalls = 0;
		const staleCat = {
			harness_id: 'codex-cli',
			agent_dir: '/old',
			models_json_exists: true,
			models_store_exists: false,
			last_modified_ms: 1,
			models: [
				{
					provider: 'old',
					id: 'stale-model',
					qualified_id: 'old/stale-model',
					name: 'Stale',
					source: 'custom',
					reasoning: false,
					context_window: 1000,
					max_tokens: 1000,
					cost_input_per_m: null,
					cost_output_per_m: null,
					base_url_host: null,
					curated: true
				}
			],
			warnings: []
		};
		const freshCat = {
			...staleCat,
			agent_dir: '/fresh',
			models: [
				{
					...staleCat.models[0],
					provider: 'fresh',
					id: 'new-model',
					qualified_id: 'fresh/new-model',
					name: 'Fresh'
				}
			]
		};

		vi.stubGlobal(
			'fetch',
			vi.fn((input: string) => {
				if (input.endsWith('/api/state')) {
					return Promise.resolve(
						new Response(JSON.stringify(currentSnap), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/workflows')) {
					return Promise.resolve(
						new Response(JSON.stringify({ workflows: [] }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.includes('/api/harnesses/codex-cli/models')) {
					getCalls += 1;
					if (getCalls >= 2) {
						return new Promise<Response>((resolve) => {
							resolveSlowGet = resolve;
						});
					}
					return Promise.resolve(
						new Response(JSON.stringify(staleCat), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.includes('/api/harnesses/codex-cli/refresh-catalog')) {
					return Promise.resolve(
						new Response(
							JSON.stringify({
								ok: true,
								harness_id: 'codex-cli',
								dry_run: false,
								changed: true,
								exit_code: 0,
								added: ['fresh/new-model'],
								removed: [],
								notices: [],
								stdout: '',
								stderr: '',
								catalog: freshCat
							}),
							{ status: 200, headers: { 'content-type': 'application/json' } }
						)
					);
				}
				if (input.includes('/api/harnesses/pi-plain/models')) {
					return Promise.resolve(
						new Response(JSON.stringify({ ...freshCat, harness_id: 'pi-plain', models: [] }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				return Promise.resolve(new Response('not found', { status: 404 }));
			})
		);
		vi.stubGlobal('EventSource', FakeEventSource);

		const store = new FactoryMissionStore();
		await store.connectLive();
		await new Promise((r) => setTimeout(r, 15));

		// Start a slow GET for codex-cli, then complete a newer refresh BEFORE the slow GET resolves!
		const slowGetPromise = store.loadHarnessModels('codex-cli');
		await store.refreshHarnessCatalog('codex-cli', { dry_run: false, args: [] });
		expect(store.harnessCatalogs['codex-cli']?.models[0].qualified_id).toBe('fresh/new-model');

		// Now the stale GET finishes — MUST NOT overwrite the newer refresh!
		resolveSlowGet(
			new Response(JSON.stringify(staleCat), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await slowGetPromise;
		expect(store.harnessCatalogs['codex-cli']?.models[0].qualified_id).toBe('fresh/new-model');

		// Start another slow GET for codex-cli, then delete codex-cli in state & refreshState()!
		const deletedGetPromise = store.loadHarnessModels('codex-cli');
		currentSnap = {
			...currentSnap,
			harness_profiles: currentSnap.harness_profiles.filter(
				(h: { id: string }) => h.id !== 'codex-cli'
			)
		};
		await store.refreshState();
		expect(store.harnessCatalogs['codex-cli']).toBeUndefined();
		resolveSlowGet(
			new Response(JSON.stringify(staleCat), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await deletedGetPromise;
		expect(store.harnessCatalogs['codex-cli']).toBeUndefined();
	});

	it('P1: a GET started during an in-flight refresh cannot suppress the refresh result', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		let resolveRefresh!: (resp: Response) => void;
		const oldCat = {
			harness_id: 'codex-cli',
			agent_dir: '/old',
			models_json_exists: true,
			models_store_exists: false,
			last_modified_ms: 1,
			models: [
				{
					provider: 'old',
					id: 'before-refresh',
					qualified_id: 'old/before-refresh',
					name: 'Old',
					source: 'custom',
					reasoning: false,
					context_window: 1000,
					max_tokens: 1000,
					cost_input_per_m: null,
					cost_output_per_m: null,
					base_url_host: null,
					curated: true
				}
			],
			warnings: []
		};
		const newCat = {
			...oldCat,
			agent_dir: '/new',
			models: [
				{
					...oldCat.models[0],
					provider: 'new',
					id: 'after-refresh',
					qualified_id: 'new/after-refresh',
					name: 'New'
				}
			]
		};

		vi.stubGlobal(
			'fetch',
			vi.fn((input: string) => {
				if (input.endsWith('/api/state')) {
					return Promise.resolve(
						new Response(JSON.stringify(liveSnap), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/workflows')) {
					return Promise.resolve(
						new Response(JSON.stringify({ workflows: [] }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.includes('/api/harnesses/codex-cli/models')) {
					return Promise.resolve(
						new Response(JSON.stringify(oldCat), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.includes('/api/harnesses/codex-cli/refresh-catalog')) {
					return new Promise<Response>((resolve) => {
						resolveRefresh = resolve;
					});
				}
				if (input.includes('/api/harnesses/pi-plain/models')) {
					return Promise.resolve(
						new Response(JSON.stringify({ ...oldCat, harness_id: 'pi-plain', models: [] }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				return Promise.resolve(new Response('not found', { status: 404 }));
			})
		);
		vi.stubGlobal('EventSource', FakeEventSource);

		const store = new FactoryMissionStore();
		await store.connectLive();
		await new Promise((r) => setTimeout(r, 15));

		// 1. Start slow refresh
		const refreshPromise = store.refreshHarnessCatalog('codex-cli', { dry_run: false, args: [] });
		// 2. While refresh is in flight, user triggers Reload Catalog (GET returns oldCat)
		await store.loadHarnessModels('codex-cli');
		expect(store.harnessCatalogs['codex-cli']?.models[0].qualified_id).toBe('old/before-refresh');
		// 3. Now refresh finishes — its fresh catalog MUST win (NOT be suppressed by the earlier GET!)
		resolveRefresh(
			new Response(
				JSON.stringify({
					ok: true,
					harness_id: 'codex-cli',
					dry_run: false,
					changed: true,
					exit_code: 0,
					added: ['new/after-refresh'],
					removed: [],
					notices: [],
					stdout: '',
					stderr: '',
					catalog: newCat
				}),
				{ status: 200, headers: { 'content-type': 'application/json' } }
			)
		);
		await refreshPromise;
		expect(store.harnessCatalogs['codex-cli']?.models[0].qualified_id).toBe('new/after-refresh');
	});

	it('P1 #5: persistent store mutation guard survives component remounts and blocks concurrent PUTs', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		let resolvePut!: (resp: Response) => void;
		let putCount = 0;

		vi.stubGlobal(
			'fetch',
			vi.fn((input: string, init?: RequestInit) => {
				if (input.endsWith('/api/state')) {
					return Promise.resolve(
						new Response(JSON.stringify(liveSnap), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/workflows')) {
					return Promise.resolve(
						new Response(JSON.stringify({ workflows: [] }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.includes('/models')) {
					return Promise.resolve(
						new Response(
							JSON.stringify({
								harness_id: 'pi-plain',
								agent_dir: '/live',
								models_json_exists: true,
								models_store_exists: false,
								last_modified_ms: 1,
								models: [],
								warnings: []
							}),
							{ status: 200, headers: { 'content-type': 'application/json' } }
						)
					);
				}
				if (input.endsWith('/api/harnesses/pi-plain') && init?.method === 'PUT') {
					putCount += 1;
					return new Promise<Response>((resolve) => {
						resolvePut = resolve;
					});
				}
				return Promise.resolve(new Response('not found', { status: 404 }));
			})
		);
		vi.stubGlobal('EventSource', FakeEventSource);

		const store = new FactoryMissionStore();
		await store.connectLive();
		const plain = store.snapshot.harness_profiles.find((h) => h.id === 'pi-plain')!;

		const firstPut = store.updateHarness('pi-plain', {
			...plain,
			declined_extensions: ['/opt/ext-a.ts']
		});
		// Store-level guard stays active (surviving any Hub tab switch/remount!)
		expect(store.isHarnessMutating('pi-plain')).toBe(true);
		const overlapping = await store.updateHarness('pi-plain', {
			...plain,
			name: 'Stale Draft'
		});
		expect(overlapping.ok).toBe(false);
		expect(putCount).toBe(1);

		resolvePut(
			new Response(JSON.stringify({ ok: true, harness: plain }), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		const firstRes = await firstPut;
		expect(firstRes.ok).toBe(true);
		expect(store.isHarnessMutating('pi-plain')).toBe(false);
	});

	it('harness test store ignores stale GETs resolved out-of-order or across start/stop mutations', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;

		const makeSession = (
			id: string,
			status: 'running' | 'exited' | 'missing' | 'stopped'
		) => ({
			id,
			harness_id: 'pi-plain',
			harness_name: 'Pi Plain',
			harness_kind: 'pi' as const,
			tier: 'structured' as const,
			node_id: 'local',
			persona_id: 'staff-explorer',
			persona_name: 'Staff Explorer',
			cwd: `/tmp/${id}/workspace`,
			stage_dir: `/tmp/${id}/stage`,
			scratch_workspace: true,
			mux_handle: {
				node_id: 'local',
				mux_kind: 'rex' as const,
				session_id: `sess-${id}`,
				session_label: `factory-test-${id}`,
				window_id: 'win-1',
				block_id: `blk-${id}`
			},
			manual_focus_command: `rex focus -s sess-${id} blk-${id}`,
			primary_model: 'anthropic/claude-sonnet-4-6',
			model_chain: ['anthropic/claude-sonnet-4-6'],
			agent_dir_mode: 'host_symlink' as const,
			mcp_enabled: false,
			mcp_servers: [],
			extensions: [],
			skills: [],
			status,
			exit_code: null,
			takeover_active: false,
			started_at_ms: 1000,
			ended_at_ms: status === 'stopped' ? 2000 : null
		});

		const pendingGets: Array<(resp: Response) => void> = [];
		let deferStart = false;
		let resolveDeferredStart!: (resp: Response) => void;
		const s1 = makeSession('htest-1', 'running');
		const s2 = makeSession('htest-2', 'running');
		const s2Stopped = makeSession('htest-2', 'stopped');
		const s3 = makeSession('htest-3', 'running');
		const s3Stopped = makeSession('htest-3', 'stopped');

		vi.stubGlobal(
			'fetch',
			vi.fn((input: string, init?: RequestInit) => {
				if (input.endsWith('/api/state')) {
					return Promise.resolve(
						new Response(JSON.stringify(liveSnap), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/workflows')) {
					return Promise.resolve(
						new Response(JSON.stringify({ workflows: [] }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.includes('/models')) {
					return Promise.resolve(
						new Response(
							JSON.stringify({
								harness_id: 'pi-plain',
								agent_dir: '/live',
								models_json_exists: true,
								models_store_exists: false,
								last_modified_ms: 1,
								models: [],
								warnings: []
							}),
							{ status: 200, headers: { 'content-type': 'application/json' } }
						)
					);
				}
				if (input.endsWith('/api/harness-tests') && (!init?.method || init.method === 'GET')) {
					return new Promise<Response>((resolve) => {
						pendingGets.push(resolve);
					});
				}
				if (input.endsWith('/api/harness-tests') && init?.method === 'POST') {
					if (deferStart) {
						return new Promise<Response>((resolve) => {
							resolveDeferredStart = resolve;
						});
					}
					return Promise.resolve(
						new Response(JSON.stringify({ ok: true, session: s2, warning: null }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/harness-tests/htest-2/focus-rex') && init?.method === 'POST') {
					return Promise.resolve(
						new Response(JSON.stringify({ outcome: 'focused', client_id: 'rex-main' }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/harness-tests/htest-3/focus-rex') && init?.method === 'POST') {
					return Promise.resolve(
						new Response(JSON.stringify({ outcome: 'focused', client_id: 'rex-main' }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/harness-tests/htest-2/handback') && init?.method === 'POST') {
					return Promise.resolve(
						new Response(JSON.stringify({ ok: true, seq: 1, cmd_id: 'cmd-1' }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/harness-tests/htest-2/stop') && init?.method === 'POST') {
					return Promise.resolve(
						new Response(JSON.stringify({ ok: true, session: s2Stopped }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				if (input.endsWith('/api/harness-tests/htest-3/stop') && init?.method === 'POST') {
					return Promise.resolve(
						new Response(JSON.stringify({ ok: true, session: s3Stopped }), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				return Promise.resolve(new Response('not found', { status: 404 }));
			})
		);
		vi.stubGlobal('EventSource', FakeEventSource);

		const store = new FactoryMissionStore();
		await store.connectLive();
		// Flush connectLive's initial GET
		while (pendingGets.length > 0) {
			pendingGets.shift()!(
				new Response(JSON.stringify({ sessions: [] }), {
					status: 200,
					headers: { 'content-type': 'application/json' }
				})
			);
		}
		await Promise.resolve();

		// 1. Overlapping GET #1 (older) and GET #2 (newer), resolved in reverse order!
		const get1 = store.loadHarnessTests();
		const get2 = store.loadHarnessTests();
		expect(store.harnessTestsLoading).toBe(true);
		const resolveGet1 = pendingGets.shift()!;
		const resolveGet2 = pendingGets.shift()!;

		resolveGet2(
			new Response(JSON.stringify({ sessions: [s1] }), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await get2;
		expect(store.harnessTests.map((s) => s.id)).toEqual(['htest-1']);
		expect(store.harnessTestsLoading).toBe(false);

		// Older GET #1 arrives late with empty list -> MUST be ignored!
		resolveGet1(
			new Response(JSON.stringify({ sessions: [] }), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await get1;
		expect(store.harnessTests.map((s) => s.id)).toEqual(['htest-1']);

		// 2. Stale GET racing with startHarnessTest -> must NOT drop newly started htest-2!
		const getDuringStart = store.loadHarnessTests();
		const resolveDuringStart = pendingGets.shift()!;
		const started = await store.startHarnessTest({
			harness_id: 'pi-plain',
			node_id: 'local',
			persona_id: 'staff-explorer',
			cwd: null,
			prompt: null,
			trust_project_pi: false
		});
		expect(started.ok).toBe(true);
		expect(store.harnessTests.map((s) => s.id)).toEqual(['htest-2', 'htest-1']);

		resolveDuringStart(
			new Response(JSON.stringify({ sessions: [s1] }), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await getDuringStart;
		expect(store.harnessTests.map((s) => s.id)).toEqual(['htest-2', 'htest-1']);

		// 3. Focus + Stop racing with stale GET -> must NOT revert htest-2 back to running!
		const focusOutcome = await store.focusHarnessTestRex('htest-2');
		expect(focusOutcome).toEqual({ outcome: 'focused', client_id: 'rex-main' });

		const getDuringStop = store.loadHarnessTests();
		const resolveDuringStop = pendingGets.shift()!;
		const stopped = await store.stopHarnessTest('htest-2');
		expect(stopped.ok).toBe(true);
		expect(store.harnessTests.find((s) => s.id === 'htest-2')?.status).toBe('stopped');

		resolveDuringStop(
			new Response(JSON.stringify({ sessions: [s2, s1] }), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await getDuringStop;
		expect(store.harnessTests.find((s) => s.id === 'htest-2')?.status).toBe('stopped');

		// 4. Handback posts cleanly
		const hb = await store.handbackHarnessTest('htest-2');
		expect(hb.ok).toBe(true);
		// Flush handback's triggered GET
		while (pendingGets.length > 0) {
			pendingGets.shift()!(
				new Response(JSON.stringify({ sessions: [s2Stopped, s1] }), {
					status: 200,
					headers: { 'content-type': 'application/json' }
				})
			);
		}
		await Promise.resolve();

		// 5. Delayed Start POST resolving AFTER Stop must NEVER resurrect htest-3 back to running,
		//    and must still surface nonfatal delivery warnings!
		deferStart = true;
		const slowStart = store.startHarnessTest({
			harness_id: 'pi-plain',
			node_id: 'local',
			persona_id: 'staff-explorer',
			cwd: null,
			prompt: 'hello',
			trust_project_pi: false
		});
		// Simulate another client/SSE discovering htest-3 and stopping it before POST returns.
		store.harnessTests = [s3, ...store.harnessTests];
		const stoppedS3 = await store.stopHarnessTest('htest-3');
		expect(stoppedS3.ok).toBe(true);
		expect(store.harnessTests.find((s) => s.id === 'htest-3')?.status).toBe('stopped');

		resolveDeferredStart(
			new Response(
				JSON.stringify({
					ok: true,
					session: s3,
					warning: 'optional initial prompt could not be delivered'
				}),
				{
					status: 200,
					headers: { 'content-type': 'application/json' }
				}
			)
		);
		const slowRes = await slowStart;
		expect(slowRes.ok).toBe(true);
		expect(slowRes.warning).toContain('optional initial prompt');
		expect(store.harnessTests.find((s) => s.id === 'htest-3')?.status).toBe('stopped');
		expect(store.notice?.tone).toBe('warn');

		// Autofocus immediately after a Start-with-warning must preserve the warning notice!
		await store.focusHarnessTestRex('htest-3', {
			suppressSuccessNotice: Boolean(slowRes.warning)
		});
		expect(store.notice?.tone).toBe('warn');
		expect(store.notice?.detail).toContain('optional initial prompt');
	});

	it('P1 #3 / #4 / #5: delayed refresh never masks SSE disconnect, disconnectSse aborts pending connectLive, and reconnect clears mutatingHarnessIds', async () => {
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;

		// 1. P1 #3: In-flight refreshState() resolving AFTER SSE error MUST NOT restore connected=true!
		let resolveRefresh!: (r: Response) => void;
		let stateCalls = 0;
		vi.stubGlobal('EventSource', FakeEventSource);
		vi.stubGlobal(
			'fetch',
			vi.fn((input: string) => {
				if (input.endsWith('/api/state')) {
					stateCalls += 1;
					if (stateCalls === 1) {
						return Promise.resolve(
							new Response(JSON.stringify(liveSnap), {
								status: 200,
								headers: { 'content-type': 'application/json' }
							})
						);
					}
					return new Promise<Response>((res) => {
						resolveRefresh = res;
					});
				}
				return Promise.resolve(
					new Response(JSON.stringify({ workflows: [], sessions: [] }), {
						status: 200,
						headers: { 'content-type': 'application/json' }
					})
				);
			})
		);

		const store = new FactoryMissionStore();
		await store.connectLive();
		expect(store.connected).toBe(true);

		const pendingRefresh = store.refreshState();
		const es = FakeEventSource.instances[FakeEventSource.instances.length - 1]!;
		es.onerror?.();
		expect(store.connected).toBe(false);
		expect(store.reconnecting).toBe(true);

		resolveRefresh(
			new Response(JSON.stringify(liveSnap), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await pendingRefresh;
		expect(store.connected).toBe(false);
		expect(store.reconnecting).toBe(true);

		// 2. P1 #5: Reconnecting while a harness is mid-mutation MUST clear mutatingHarnessIds!
		store.mutatingHarnessIds = { 'pi-plain': true };
		expect(store.isHarnessMutating('pi-plain')).toBe(true);
		stateCalls = 0;
		await store.connectLive({ isRetry: true });
		expect(store.isHarnessMutating('pi-plain')).toBe(false);
		store.disconnectSse();

		// 3. P1 #4: Public disconnectSse() during pending connectLive() MUST NOT open SSE on resolve or schedule retry on reject!
		FakeEventSource.instances = [];
		let resolvePending!: (r: Response) => void;
		let rejectPending!: (err: unknown) => void;
		let callMode: 'resolve' | 'reject' = 'resolve';
		vi.stubGlobal(
			'fetch',
			vi.fn(
				() =>
					new Promise<Response>((res, rej) => {
						if (callMode === 'resolve') resolvePending = res;
						else rejectPending = rej;
					})
			)
		);

		const store2 = new FactoryMissionStore();
		const pRes = store2.connectLive();
		store2.disconnectSse();
		resolvePending(
			new Response(JSON.stringify(liveSnap), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await pRes;
		expect(FakeEventSource.instances).toHaveLength(0);
		expect(store2.connected).toBe(false);

		callMode = 'reject';
		const pRej = store2.connectLive();
		store2.disconnectSse();
		rejectPending(new Error('ECONNREFUSED'));
		await pRej;
		expect(store2.reconnecting).toBe(false);
		expect(FakeEventSource.instances).toHaveLength(0);
	});

	it('P1 #1: pre-promotion follower refreshState() settling after leader snapshot + promotion is discarded and never broadcast', async () => {
		// Minimal browser-like multi-tab harness on globalThis so FactoryMissionStore runs SharedLiveTransport with Web Locks!
		const channels = new Map<string, Set<{ postMessage: (d: unknown) => void; onmessage: ((ev: { data: unknown }) => void) | null; close: () => void }>>();
		class TestBC {
			name: string;
			onmessage: ((ev: { data: unknown }) => void) | null = null;
			closed = false;
			constructor(name: string) {
				this.name = name;
				let set = channels.get(name);
				if (!set) {
					set = new Set();
					channels.set(name, set);
				}
				set.add(this);
			}
			postMessage(data: unknown) {
				if (this.closed) return;
				for (const peer of channels.get(this.name) ?? []) {
					if (peer !== this) peer.onmessage?.({ data });
				}
			}
			close() {
				this.closed = true;
				channels.get(this.name)?.delete(this);
			}
		}
		const held = new Set<string>();
		const queue: Array<() => Promise<void>> = [];
		const pump = (name: string) => {
			if (held.has(name) || queue.length === 0) return;
			const next = queue.shift()!;
			held.add(name);
			void next().finally(() => {
				held.delete(name);
				pump(name);
			});
		};
		const fakeLocks = {
			request(name: string, _opts: unknown, cb: () => Promise<void>) {
				return new Promise<void>((resolve) => {
					queue.push(async () => {
						await cb();
						resolve();
					});
					pump(name);
				});
			}
		};

		vi.stubGlobal('window', {
			addEventListener: () => {},
			removeEventListener: () => {}
		});
		vi.stubGlobal('navigator', { locks: fakeLocks });
		vi.stubGlobal('BroadcastChannel', TestBC);
		vi.stubGlobal('EventSource', FakeEventSource);

		const snapV1 = createStaticDemoSnapshot();
		snapV1.demo_mode = false;
		snapV1.default_harness_id = 'v1-stale';

		const snapV2 = createStaticDemoSnapshot();
		snapV2.demo_mode = false;
		snapV2.default_harness_id = 'v2-fresh';

		const snapV3 = createStaticDemoSnapshot();
		snapV3.demo_mode = false;
		snapV3.default_harness_id = 'v3-leader-promoted';

		let resolveSlowFollowerRefresh: ((r: Response) => void) | null = null;
		let deferNextStateFetch = false;
		let currentSnap = snapV1;
		vi.stubGlobal(
			'fetch',
			vi.fn((input: string) => {
				if (input.endsWith('/api/state')) {
					if (deferNextStateFetch) {
						deferNextStateFetch = false;
						return new Promise<Response>((res) => {
							resolveSlowFollowerRefresh = res;
						});
					}
					return Promise.resolve(
						new Response(JSON.stringify(currentSnap), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				return Promise.resolve(
					new Response(JSON.stringify({ workflows: [], sessions: [] }), {
						status: 200,
						headers: { 'content-type': 'application/json' }
					})
				);
			})
		);

		const leaderA = new FactoryMissionStore();
		const followerB = new FactoryMissionStore();
		await leaderA.connectLive();
		await followerB.connectLive();

		// 1. Follower B starts slow refreshState() (will resolve later with stale V1)
		deferNextStateFetch = true;
		const slowRefresh = followerB.refreshState();
		expect(resolveSlowFollowerRefresh).not.toBeNull();

		// 2. Leader A fetches & broadcasts fresher V2 -> Follower B applies V2 (invalidating slowRefresh!)
		currentSnap = snapV2;
		await leaderA.refreshState();
		expect(followerB.snapshot.default_harness_id).toBe('v2-fresh');

		// 3. Leader A disconnects -> Follower B promotes to leader before onopen!
		currentSnap = snapV3;
		leaderA.disconnectSse();
		await Promise.resolve();
		await Promise.resolve();

		// 4. Follower B's pre-promotion stale V1 response settles -> MUST be discarded!
		resolveSlowFollowerRefresh!(
			new Response(JSON.stringify(snapV1), {
				status: 200,
				headers: { 'content-type': 'application/json' }
			})
		);
		await slowRefresh;
		expect(followerB.snapshot.default_harness_id).not.toBe('v1-stale');

		followerB.disconnectSse();
	});

	it('Track 1A: deleteProject refuses active runs, deletes finished projects cleanly, and refreshState deduplicates unchanged snapshots', async () => {
		const store = new FactoryMissionStore();
		store.enableStaticDemoMode();

		const proj = store.snapshot.projects.find((p) => p.id === 'proj-atlas')!;
		expect(proj).toBeDefined();
		// Confirm Atlas fixtures actually have run_comments, task memory_docs, and runEvents BEFORE delete!
		expect(
			store.snapshot.run_comments.some((c) =>
				store.snapshot.requirements
					.filter((r) => r.project_id === proj.id)
					.some((r) => r.id === c.requirement_id)
			)
		).toBe(true);
		expect(store.runEvents['run-atlas-checkout']?.length).toBeGreaterThan(0);
		expect(
			store.snapshot.memory_docs.some(
				(d) => d.layer === 'task' && d.scope_id === 'req-atlas-stacked-v2'
			)
		).toBe(true);

		// Active runs block deletion
		const blocked = await store.deleteProject(proj.id);
		expect(blocked.ok).toBe(false);
		expect(store.snapshot.projects.some((p) => p.id === proj.id)).toBe(true);

		// Mark all runs for this project terminal -> deletion succeeds cleanly!
		const reqIds = new Set(
			store.snapshot.requirements.filter((r) => r.project_id === proj.id).map((r) => r.id)
		);
		for (const r of store.snapshot.runs) {
			if (reqIds.has(r.requirement_id)) {
				r.status = 'completed';
			}
		}
		const deleted = await store.deleteProject(proj.id);
		expect(deleted.ok).toBe(true);
		expect(store.snapshot.projects.some((p) => p.id === proj.id)).toBe(false);
		// P2 #9: Static demo deleteProject MUST clean ALL dependent records (incl. task memory & runEvents)!
		expect(store.snapshot.run_comments.some((c) => reqIds.has(c.requirement_id))).toBe(false);
		expect(store.snapshot.feedback_items.some((f) => f.project_id === proj.id)).toBe(false);
		expect(store.runEvents['run-atlas-checkout']).toBeUndefined();
		expect(
			store.snapshot.memory_docs.some(
				(d) =>
					(d.layer === 'project' && (d.scope_id === proj.id || d.scope_id === proj.slug)) ||
					(d.layer === 'task' && reqIds.has(d.scope_id))
			)
		).toBe(false);

		// Anti-flicker (`fb-80ecbfd3`): identical consecutive live snapshots skip object reassignment,
		// and same-mode reconnect does NOT bump `snapshotGeneration`!
		const liveSnap = createStaticDemoSnapshot();
		liveSnap.demo_mode = false;
		vi.stubGlobal('EventSource', FakeEventSource);
		vi.stubGlobal(
			'fetch',
			vi.fn((input: string) => {
				if (input.endsWith('/api/state')) {
					return Promise.resolve(
						new Response(JSON.stringify(liveSnap), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				return Promise.resolve(
					new Response(JSON.stringify({ workflows: [], sessions: [] }), {
						status: 200,
						headers: { 'content-type': 'application/json' }
					})
				);
			})
		);

		const liveStore = new FactoryMissionStore();
		await liveStore.connectLive();
		const snapRef1 = liveStore.snapshot;
		const gen1 = liveStore.snapshotGeneration;
		await liveStore.refreshState();
		expect(liveStore.snapshot).toBe(snapRef1);
		await liveStore.connectLive({ isRetry: true });
		expect(liveStore.snapshotGeneration).toBe(gen1);
		liveStore.disconnectSse();

		// P1 #5: Stale joining follower requesting refresh MUST receive leader broadcast EVEN when
		// leader's own GET /api/state returns an unchanged snapshot!
		const channels = new Map<
			string,
			Set<{
				postMessage: (d: unknown) => void;
				onmessage: ((ev: { data: unknown }) => void) | null;
				close: () => void;
			}>
		>();
		class CatchupBC {
			name: string;
			onmessage: ((ev: { data: unknown }) => void) | null = null;
			closed = false;
			constructor(name: string) {
				this.name = name;
				let set = channels.get(name);
				if (!set) {
					set = new Set();
					channels.set(name, set);
				}
				set.add(this);
			}
			postMessage(data: unknown) {
				if (this.closed) return;
				for (const peer of channels.get(this.name) ?? []) {
					if (peer !== this) peer.onmessage?.({ data });
				}
			}
			close() {
				this.closed = true;
				channels.get(this.name)?.delete(this);
			}
		}
		const held = new Set<string>();
		const lockQ: Array<() => Promise<void>> = [];
		const pump = (name: string) => {
			if (held.has(name) || lockQ.length === 0) return;
			const next = lockQ.shift()!;
			held.add(name);
			void next().finally(() => {
				held.delete(name);
				pump(name);
			});
		};
		vi.stubGlobal('window', { addEventListener: () => {}, removeEventListener: () => {} });
		vi.stubGlobal('navigator', {
			locks: {
				request(name: string, _opts: unknown, cb: () => Promise<void>) {
					return new Promise<void>((res) => {
						lockQ.push(async () => {
							await cb();
							res();
						});
						pump(name);
					});
				}
			}
		});
		vi.stubGlobal('BroadcastChannel', CatchupBC);

		const freshSnap = createStaticDemoSnapshot();
		freshSnap.demo_mode = false;
		freshSnap.default_harness_id = 'fresh-leader-val';

		const staleSnap = createStaticDemoSnapshot();
		staleSnap.demo_mode = false;
		staleSnap.default_harness_id = 'stale-follower-val';

		let stateFetchCount = 0;
		vi.stubGlobal(
			'fetch',
			vi.fn((input: string) => {
				if (input.endsWith('/api/state')) {
					stateFetchCount += 1;
					// Fetch 1 (leader connect): freshSnap
					// Fetch 2 (follower initial GET): staleSnap
					// Fetch 3 (leader catch-up refresh, unchanged vs leader's freshSnap!): freshSnap
					const body = stateFetchCount === 2 ? staleSnap : freshSnap;
					return Promise.resolve(
						new Response(JSON.stringify(body), {
							status: 200,
							headers: { 'content-type': 'application/json' }
						})
					);
				}
				return Promise.resolve(
					new Response(JSON.stringify({ workflows: [], sessions: [] }), {
						status: 200,
						headers: { 'content-type': 'application/json' }
					})
				);
			})
		);

		const leader = new FactoryMissionStore();
		const staleFollower = new FactoryMissionStore();
		await leader.connectLive();
		await staleFollower.connectLive();
		// Flush async leader catch-up refresh triggered by follower's `requestLeaderRefresh()`!
		await new Promise((r) => setTimeout(r, 15));
		expect(staleFollower.snapshot.default_harness_id).toBe('fresh-leader-val');
		leader.disconnectSse();
		staleFollower.disconnectSse();
	});
});
