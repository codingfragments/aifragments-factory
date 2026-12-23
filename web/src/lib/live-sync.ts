import type { DaemonSseEvent, FactorySnapshot } from './generated';

/**
 * Multi-tab live synchronization transport (`fb-ca64a29c`).
 *
 * Uses the standard Web Locks API (`navigator.locks`) + `BroadcastChannel` so that
 * across ANY number of open Factory browser tabs on the same origin + API base:
 *   - Exactly ONE leader tab holds the single `EventSource("/api/events")` HTTP/1.1 connection
 *     (never exhausting Chrome's 6-connection-per-origin HTTP/1.1 pool!).
 *   - Incoming SSE events and fetched `FactorySnapshot`s are broadcast instantaneously to all
 *     follower tabs, eliminating N× redundant `GET /api/state` fetches.
 *   - If the leader tab closes, crashes, or switches to Static Demo Mode, the browser atomically
 *     releases the Web Lock and a waiting follower immediately promotes to leader.
 *   - Gracefully falls back to a direct per-tab `EventSource` when `navigator.locks` or
 *     `BroadcastChannel` is unavailable (SSR / Node tests).
 */

export type SyncBusMessage =
	| { type: 'sse_open'; senderId: string; ts: number }
	| { type: 'sse_error'; senderId: string; ts: number }
	| { type: 'sse_event'; senderId: string; event: DaemonSseEvent }
	| { type: 'snapshot'; senderId: string; snapshot: FactorySnapshot; ts: number };

export interface SharedLiveTransportCallbacks {
	onLeadershipChange?: (isLeader: boolean) => void;
	onSseOpen: (isLeader: boolean) => void;
	onSseError: (isLeader: boolean) => void;
	onSseEvent: (event: DaemonSseEvent, isLeader: boolean) => void;
	onRemoteSnapshot: (snapshot: FactorySnapshot) => void;
}

export interface SharedLiveTransportEnv {
	EventSourceCtor?: typeof EventSource;
	BroadcastChannelCtor?: typeof BroadcastChannel;
	locks?: Pick<LockManager, 'request'>;
}

function makeTabId(): string {
	if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
		return crypto.randomUUID();
	}
	return `tab-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

export class SharedLiveTransport {
	readonly tabId: string;
	private readonly apiBase: string;
	private readonly callbacks: SharedLiveTransportCallbacks;
	private readonly env: SharedLiveTransportEnv;

	private stopped = false;
	private leader = false;
	private channel: BroadcastChannel | null = null;
	private sse: EventSource | null = null;
	private lockAbort: AbortController | null = null;
	private releaseLeaderLock: (() => void) | null = null;

	constructor(
		apiBase: string,
		callbacks: SharedLiveTransportCallbacks,
		env: SharedLiveTransportEnv = {}
	) {
		this.tabId = makeTabId();
		this.apiBase = apiBase.replace(/\/+$/, '');
		this.callbacks = callbacks;
		this.env = env;
	}

	get isLeader(): boolean {
		return this.leader;
	}

	start(): void {
		if (this.stopped) return;
		const EventSourceCtor =
			this.env.EventSourceCtor ?? (typeof EventSource !== 'undefined' ? EventSource : undefined);
		if (!EventSourceCtor) return;

		const inBrowser = typeof window !== 'undefined';
		const BroadcastChannelCtor =
			this.env.BroadcastChannelCtor ??
			(inBrowser && typeof BroadcastChannel !== 'undefined' ? BroadcastChannel : undefined);
		const locks =
			this.env.locks ??
			(inBrowser && typeof navigator !== 'undefined' && navigator.locks
				? navigator.locks
				: undefined);

		const channelName = `factory:live-sync:v1:${this.apiBase}`;
		if (BroadcastChannelCtor) {
			try {
				const ch = new BroadcastChannelCtor(channelName);
				ch.onmessage = (ev: MessageEvent<SyncBusMessage>) => {
					if (this.stopped) return;
					const msg = ev.data;
					if (!msg || typeof msg !== 'object' || msg.senderId === this.tabId) return;
					switch (msg.type) {
						case 'sse_open':
							this.callbacks.onSseOpen(false);
							break;
						case 'sse_error':
							this.callbacks.onSseError(false);
							break;
						case 'sse_event':
							this.callbacks.onSseEvent(msg.event, false);
							break;
						case 'snapshot':
							this.callbacks.onRemoteSnapshot(msg.snapshot);
							break;
					}
				};
				this.channel = ch;
			} catch {
				// Fall back cleanly if BroadcastChannel is blocked by privacy policy.
				this.channel = null;
			}
		}

		// When Web Locks + BroadcastChannel are both available, elect ONE single SSE leader tab!
		if (locks && this.channel) {
			const lockName = `factory:sse-leader:v1:${this.apiBase}`;
			const abort = new AbortController();
			this.lockAbort = abort;
			void locks
				.request(
					lockName,
					{ mode: 'exclusive', signal: abort.signal },
					() =>
						new Promise<void>((resolve) => {
							if (this.stopped || abort.signal.aborted) {
								resolve();
								return;
							}
							this.releaseLeaderLock = resolve;
							this.leader = true;
							this.callbacks.onLeadershipChange?.(true);
							this.openEventSource(EventSourceCtor);
						})
				)
				.catch(() => {
					// AbortError on stop() is expected; if locks unexpectedly fail while still active,
					// fall back to direct EventSource so the tab stays live!
					if (!this.stopped && !abort.signal.aborted && !this.sse) {
						this.leader = true;
						this.callbacks.onLeadershipChange?.(true);
						this.openEventSource(EventSourceCtor);
					}
				});
		} else {
			// Single-tab fallback (Node tests / browsers without Web Locks)
			this.leader = true;
			this.callbacks.onLeadershipChange?.(true);
			this.openEventSource(EventSourceCtor);
		}
	}

	broadcastSnapshot(snapshot: FactorySnapshot): void {
		if (this.stopped || !this.channel) return;
		try {
			const msg: SyncBusMessage = {
				type: 'snapshot',
				senderId: this.tabId,
				snapshot,
				ts: Date.now()
			};
			this.channel.postMessage(msg);
		} catch {
			// Structured-clone failure or closed channel must never break local state updates.
		}
	}

	stop(): void {
		if (this.stopped) return;
		this.stopped = true;
		const wasLeader = this.leader;
		this.leader = false;

		if (this.sse) {
			this.sse.close();
			this.sse = null;
		}
		if (this.lockAbort) {
			this.lockAbort.abort();
			this.lockAbort = null;
		}
		if (this.releaseLeaderLock) {
			const rel = this.releaseLeaderLock;
			this.releaseLeaderLock = null;
			rel();
		}
		if (this.channel) {
			try {
				this.channel.close();
			} catch {
				// ignore close error
			}
			this.channel = null;
		}
		if (wasLeader) {
			this.callbacks.onLeadershipChange?.(false);
		}
	}

	private postBus(msg: SyncBusMessage): void {
		if (this.stopped || !this.channel) return;
		try {
			this.channel.postMessage(msg);
		} catch {
			// ignore closed channel
		}
	}

	private openEventSource(EventSourceCtor: typeof EventSource): void {
		if (this.stopped) return;
		if (this.sse) {
			this.sse.close();
			this.sse = null;
		}
		const es = new EventSourceCtor(`${this.apiBase}/api/events`);
		es.onopen = () => {
			if (this.stopped) {
				es.close();
				return;
			}
			this.postBus({ type: 'sse_open', senderId: this.tabId, ts: Date.now() });
			this.callbacks.onSseOpen(true);
		};
		es.onmessage = (msg) => {
			if (this.stopped) {
				es.close();
				return;
			}
			try {
				const parsed = JSON.parse(msg.data) as DaemonSseEvent;
				this.postBus({ type: 'sse_event', senderId: this.tabId, event: parsed });
				this.callbacks.onSseEvent(parsed, true);
			} catch {
				// ignore malformed SSE frame
			}
		};
		es.onerror = () => {
			if (this.stopped) return;
			this.postBus({ type: 'sse_error', senderId: this.tabId, ts: Date.now() });
			this.callbacks.onSseError(true);
		};
		this.sse = es;
	}
}
