import { describe, expect, it, vi } from 'vitest';
import { createStaticDemoSnapshot } from './demo-snapshot';
import { SharedLiveTransport, type SyncBusMessage } from './live-sync';

class FakeEventSource {
	static instances: FakeEventSource[] = [];
	url: string;
	readyState = 0;
	closed = false;
	onopen: ((ev: Event) => void) | null = null;
	onmessage: ((ev: MessageEvent) => void) | null = null;
	onerror: ((ev: Event) => void) | null = null;

	constructor(url: string) {
		this.url = url;
		FakeEventSource.instances.push(this);
	}

	close(): void {
		this.closed = true;
		this.readyState = 2;
	}
}

class FakeBroadcastChannel {
	static channels = new Map<string, Set<FakeBroadcastChannel>>();
	name: string;
	onmessage: ((ev: MessageEvent<SyncBusMessage>) => void) | null = null;
	private closed = false;

	constructor(name: string) {
		this.name = name;
		let set = FakeBroadcastChannel.channels.get(name);
		if (!set) {
			set = new Set();
			FakeBroadcastChannel.channels.set(name, set);
		}
		set.add(this);
	}

	postMessage(data: SyncBusMessage): void {
		if (this.closed) return;
		const peers = FakeBroadcastChannel.channels.get(this.name);
		if (!peers) return;
		for (const peer of peers) {
			if (peer === this || peer.closed) continue;
			peer.onmessage?.({ data } as MessageEvent<SyncBusMessage>);
		}
	}

	close(): void {
		this.closed = true;
		FakeBroadcastChannel.channels.get(this.name)?.delete(this);
	}
}

class FakeLockManager {
	private queues = new Map<
		string,
		Array<{
			signal?: AbortSignal;
			cb: () => Promise<void>;
			resolveReq: () => void;
			rejectReq: (err: unknown) => void;
		}>
	>();
	private held = new Set<string>();

	request(
		name: string,
		options: LockOptions,
		callback: (lock: Lock | null) => Promise<void>
	): Promise<void> {
		return new Promise((resolveReq, rejectReq) => {
			if (options.signal?.aborted) {
				rejectReq(new DOMException('Aborted', 'AbortError'));
				return;
			}
			const entry = {
				signal: options.signal,
				cb: () => callback({ name, mode: 'exclusive' } as Lock),
				resolveReq,
				rejectReq
			};
			let q = this.queues.get(name);
			if (!q) {
				q = [];
				this.queues.set(name, q);
			}
			q.push(entry);
			options.signal?.addEventListener('abort', () => {
				const idx = q!.indexOf(entry);
				if (idx !== -1) {
					q!.splice(idx, 1);
					rejectReq(new DOMException('Aborted', 'AbortError'));
				}
			});
			this.pump(name);
		});
	}

	private pump(name: string): void {
		if (this.held.has(name)) return;
		const q = this.queues.get(name);
		if (!q || q.length === 0) return;
		const next = q.shift()!;
		if (next.signal?.aborted) {
			this.pump(name);
			return;
		}
		this.held.add(name);
		void next
			.cb()
			.then(() => {
				this.held.delete(name);
				next.resolveReq();
				this.pump(name);
			})
			.catch((err) => {
				this.held.delete(name);
				next.rejectReq(err);
				this.pump(name);
			});
	}
}

describe('SharedLiveTransport (multi-tab single-leader SSE)', () => {
	it('elects ONE leader across 3 tabs, enforces leader-only snapshot authority, supports follower refresh requests, and fails over cleanly', async () => {
		FakeEventSource.instances = [];
		FakeBroadcastChannel.channels.clear();
		const locks = new FakeLockManager();

		const eventsByTab: Record<string, string[]> = { t1: [], t2: [], t3: [] };
		const snapshotsByTab: Record<string, number> = { t1: 0, t2: 0, t3: 0 };
		let leaderRefreshRequests = 0;

		const makeTab = (name: string) =>
			new SharedLiveTransport(
				'http://127.0.0.1:4170',
				{
					onSseOpen: (isLeader) => eventsByTab[name].push(`open:${isLeader}`),
					onSseError: (isLeader) => eventsByTab[name].push(`err:${isLeader}`),
					onSseEvent: (ev, isLeader) => eventsByTab[name].push(`${ev.event_type}:${isLeader}`),
					onRemoteSnapshot: () => {
						snapshotsByTab[name] += 1;
					},
					onLeaderRefreshRequested: () => {
						leaderRefreshRequests += 1;
					}
				},
				{
					EventSourceCtor: FakeEventSource as unknown as typeof EventSource,
					BroadcastChannelCtor: FakeBroadcastChannel as unknown as typeof BroadcastChannel,
					locks: locks as unknown as Pick<LockManager, 'request'>
				}
			);

		const t1 = makeTab('t1');
		const t2 = makeTab('t2');
		const t3 = makeTab('t3');
		t1.start();
		t2.start();
		t3.start();

		expect(FakeEventSource.instances).toHaveLength(1);
		expect(t1.isLeader).toBe(true);
		expect(t2.isLeader).toBe(false);
		expect(t3.isLeader).toBe(false);

		const es1 = FakeEventSource.instances[0];
		es1.onopen?.(new Event('open'));
		es1.onmessage?.({
			data: JSON.stringify({ event_type: 'state_updated', reason: 'stage_done', ts_ms: 1 })
		} as MessageEvent);

		expect(eventsByTab.t1).toEqual(['open:true', 'state_updated:true']);
		expect(eventsByTab.t2).toEqual(['open:false', 'state_updated:false']);
		expect(eventsByTab.t3).toEqual(['open:false', 'state_updated:false']);

		// P1 #1: Follower calling broadcastSnapshot() MUST be a no-op (never overwrites leader or peers!)
		t2.broadcastSnapshot(createStaticDemoSnapshot());
		expect(snapshotsByTab).toEqual({ t1: 0, t2: 0, t3: 0 });

		// Follower requesting a refresh notifies the authoritative leader!
		t2.requestLeaderRefresh();
		expect(leaderRefreshRequests).toBe(1);

		// Leader broadcasts snapshot -> followers receive it; leader does not overwrite itself
		t1.broadcastSnapshot(createStaticDemoSnapshot());
		expect(snapshotsByTab).toEqual({ t1: 0, t2: 1, t3: 1 });

		// Leader closes -> lock releases and follower t2 immediately promotes to new leader!
		t1.stop();
		await Promise.resolve();
		await Promise.resolve();
		expect(es1.closed).toBe(true);
		expect(t1.isLeader).toBe(false);
		expect(t2.isLeader).toBe(true);
		expect(t3.isLeader).toBe(false);
		expect(FakeEventSource.instances).toHaveLength(2);
		expect(FakeEventSource.instances[1].closed).toBe(false);

		t2.stop();
		t3.stop();
	});

	it('P1 #2: recreates EventSource with bounded backoff on terminal EventSource.CLOSED without duplicate streams', async () => {
		vi.useFakeTimers();
		try {
			FakeEventSource.instances = [];
			FakeBroadcastChannel.channels.clear();
			const locks = new FakeLockManager();

			const log: string[] = [];
			const t1 = new SharedLiveTransport(
				'http://127.0.0.1:4170',
				{
					onSseOpen: () => log.push('open'),
					onSseError: () => log.push('error'),
					onSseEvent: () => {},
					onRemoteSnapshot: () => {}
				},
				{
					EventSourceCtor: FakeEventSource as unknown as typeof EventSource,
					BroadcastChannelCtor: FakeBroadcastChannel as unknown as typeof BroadcastChannel,
					locks: locks as unknown as Pick<LockManager, 'request'>
				}
			);
			t1.start();
			expect(FakeEventSource.instances).toHaveLength(1);

			// Simulate terminal CLOSED failure where native EventSource stops retrying
			const es1 = FakeEventSource.instances[0];
			es1.readyState = 2;
			es1.onerror?.(new Event('error'));
			expect(log).toEqual(['error']);
			expect(es1.closed).toBe(true);

			// After 1s backoff, leader recreates ONE replacement stream cleanly
			await vi.advanceTimersByTimeAsync(1000);
			expect(FakeEventSource.instances).toHaveLength(2);
			const es2 = FakeEventSource.instances[1];
			expect(es2.closed).toBe(false);
			es2.onopen?.(new Event('open'));
			expect(log).toEqual(['error', 'open']);

			t1.stop();
		} finally {
			vi.useRealTimers();
		}
	});

	it('P2 #6: isolates tabs completely when BroadcastChannel exists without usable Web Locks', () => {
		FakeEventSource.instances = [];
		FakeBroadcastChannel.channels.clear();

		const eventsA: string[] = [];
		const eventsB: string[] = [];
		const tA = new SharedLiveTransport(
			'http://127.0.0.1:4170',
			{
				onSseOpen: () => eventsA.push('open'),
				onSseError: () => eventsA.push('error'),
				onSseEvent: (e) => eventsA.push(e.event_type),
				onRemoteSnapshot: () => eventsA.push('snap')
			},
			{
				EventSourceCtor: FakeEventSource as unknown as typeof EventSource,
				BroadcastChannelCtor: FakeBroadcastChannel as unknown as typeof BroadcastChannel,
				locks: undefined
			}
		);
		const tB = new SharedLiveTransport(
			'http://127.0.0.1:4170',
			{
				onSseOpen: () => eventsB.push('open'),
				onSseError: () => eventsB.push('error'),
				onSseEvent: (e) => eventsB.push(e.event_type),
				onRemoteSnapshot: () => eventsB.push('snap')
			},
			{
				EventSourceCtor: FakeEventSource as unknown as typeof EventSource,
				BroadcastChannelCtor: FakeBroadcastChannel as unknown as typeof BroadcastChannel,
				locks: undefined
			}
		);
		tA.start();
		tB.start();

		expect(FakeEventSource.instances).toHaveLength(2);
		FakeEventSource.instances[0].onerror?.(new Event('error'));
		// Tab A's error MUST NOT cross-broadcast and mark Tab B disconnected!
		expect(eventsA).toEqual(['error']);
		expect(eventsB).toEqual([]);

		tA.stop();
		tB.stop();
	});
});
