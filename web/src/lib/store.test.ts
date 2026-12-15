import { afterEach, describe, expect, it, vi } from 'vitest';
import { createStaticDemoSnapshot } from './demo-snapshot';
import { FactoryMissionStore } from './store.svelte';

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
});
