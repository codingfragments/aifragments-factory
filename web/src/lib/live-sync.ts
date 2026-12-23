import type { DaemonSseEvent, FactorySnapshot } from './generated';

/**
 * Multi-tab live synchronization transport (`fb-ca64a29c`).
 *
 * Uses the standard Web Locks API (`navigator.locks`) + `BroadcastChannel` so that
 * across ANY number of open Factory browser tabs on the same origin + API base:
 *   - Exactly ONE leader tab holds the single `EventSource("/api/events")` HTTP/1.1 connection
 *     (never exhausting Chrome's 6-connection-per-origin HTTP/1.1 pool!).
 *   - ONLY the elected leader is authoritative for broadcasting `FactorySnapshot` updates (with
 *     monotonic `seq`) — followers never overwrite the leader with stale HTTP responses, and can
 *     request an authoritative leader refresh via `requestRefresh()`.
 *   - Terminal `EventSource` failures (`readyState === CLOSED` or stalled reconnects) are
 *     recovered by a single leader-only bounded backoff loop without opening duplicate streams.
 *   - If the leader tab closes, crashes, or switches to Static Demo Mode, the browser atomically
 *     releases the Web Lock and a waiting follower immediately promotes to leader.
 *   - If Web Locks are unavailable or fail, direct per-tab fallback closes the shared
 *     `BroadcastChannel` so independent streams never cross-broadcast duplicate events.
 */

export type SyncBusMessage =
	| { type: 'sse_open'; senderId: string; ts: number }
	| { type: 'sse_error'; senderId: string; ts: number }
	| { type: 'sse_event'; senderId: string; event: DaemonSseEvent }
	| { type: 'snapshot'; senderId: string; seq: number; snapshot: FactorySnapshot; ts: number }
	| { type: 'request_refresh'; senderId: string; ts: number };

export interface SharedLiveTransportCallbacks {
	onLeadershipChange?: (isLeader: boolean) => void;
	onSseOpen: (isLeader: boolean) => void;
	onSseError: (isLeader: boolean) => void;
	onSseEvent: (event: DaemonSseEvent, isLeader: boolean) => void;
	onRemoteSnapshot: (snapshot: FactorySnapshot) => void;
	onLeaderRefreshRequested?: () => void;
}

export interface SharedLiveTransportEnv {
	EventSourceCtor?: typeof EventSource;
	BroadcastChannelCtor?: typeof BroadcastChannel;
	locks?: Pick<LockManager, 'request'>;
}

const SSE_CLOSED_STATE = 2;
const RECREATE_DELAYS_MS = [1000, 2000, 4000, 5000];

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
	private sseCtor: typeof EventSource | null = null;
	private lockAbort: AbortController | null = null;
	private releaseLeaderLock: (() => void) | null = null;
	private recreateTimer: ReturnType<typeof setTimeout> | null = null;
	private recreateAttempt = 0;
	private broadcastSeq = 0;
	private lastRemoteSeqBySender = new Map<string, number>();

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
		this.sseCtor = EventSourceCtor;

		const inBrowser = typeof window !== 'undefined';
		const BroadcastChannelCtor =
			this.env.BroadcastChannelCtor ??
			(inBrowser && typeof BroadcastChannel !== 'undefined' ? BroadcastChannel : undefined);
		const locks =
			this.env.locks ??
			(inBrowser && typeof navigator !== 'undefined' && navigator.locks
				? navigator.locks
				: undefined);

		// Only open a shared BroadcastChannel when Web Locks are ALSO available for single-leader
		// coordination! In direct per-tab fallback mode (no locks), keep each tab completely isolated
		// so independent EventSource streams never cross-broadcast duplicate events or errors (P2 #6).
		if (locks && BroadcastChannelCtor) {
			const channelName = `factory:live-sync:v1:${this.apiBase}`;
			try {
				const ch = new BroadcastChannelCtor(channelName);
				ch.onmessage = (ev: MessageEvent<SyncBusMessage>) => {
					if (this.stopped) return;
					const msg = ev.data;
					if (!msg || typeof msg !== 'object' || msg.senderId === this.tabId) return;
					switch (msg.type) {
						case 'sse_open':
							if (!this.leader) this.callbacks.onSseOpen(false);
							break;
						case 'sse_error':
							if (!this.leader) this.callbacks.onSseError(false);
							break;
						case 'sse_event':
							if (!this.leader) this.callbacks.onSseEvent(msg.event, false);
							break;
						case 'snapshot': {
							// Leader is strictly authoritative — never let a remote snapshot overwrite leader!
							if (this.leader) break;
							const prevSeq = this.lastRemoteSeqBySender.get(msg.senderId) ?? 0;
							if (msg.seq <= prevSeq) break;
							this.lastRemoteSeqBySender.set(msg.senderId, msg.seq);
							this.callbacks.onRemoteSnapshot(msg.snapshot);
							break;
						}
						case 'request_refresh':
							if (this.leader) {
								this.callbacks.onLeaderRefreshRequested?.();
							}
							break;
					}
				};
				this.channel = ch;
			} catch {
				this.channel = null;
			}
		}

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
					// disable the shared channel and fall back to an isolated direct EventSource (P2 #6).
					if (!this.stopped && !abort.signal.aborted && !this.sse) {
						this.closeChannel();
						this.leader = true;
						this.callbacks.onLeadershipChange?.(true);
						this.openEventSource(EventSourceCtor);
					}
				});
		} else {
			// Isolated direct single-tab fallback (Node tests / environments without Web Locks)
			this.closeChannel();
			this.leader = true;
			this.callbacks.onLeadershipChange?.(true);
			this.openEventSource(EventSourceCtor);
		}
	}

	/** Broadcast a fresh snapshot to followers — strictly a no-op unless this tab is the leader (P1 #1). */
	broadcastSnapshot(snapshot: FactorySnapshot): void {
		if (this.stopped || !this.leader || !this.channel) return;
		this.broadcastSeq += 1;
		this.postBus({
			type: 'snapshot',
			senderId: this.tabId,
			seq: this.broadcastSeq,
			snapshot,
			ts: Date.now()
		});
	}

	/** Follower asks the authoritative leader to fetch and fan out a fresh canonical snapshot (P1 #1). */
	requestLeaderRefresh(): void {
		if (this.stopped || this.leader || !this.channel) return;
		this.postBus({
			type: 'request_refresh',
			senderId: this.tabId,
			ts: Date.now()
		});
	}

	stop(): void {
		if (this.stopped) return;
		this.stopped = true;
		const wasLeader = this.leader;
		this.leader = false;

		this.clearRecreateTimer();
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
		this.closeChannel();
		if (wasLeader) {
			this.callbacks.onLeadershipChange?.(false);
		}
	}

	private closeChannel(): void {
		if (this.channel) {
			try {
				this.channel.close();
			} catch {
				// ignore close error
			}
			this.channel = null;
		}
	}

	private clearRecreateTimer(): void {
		if (this.recreateTimer !== null) {
			clearTimeout(this.recreateTimer);
			this.recreateTimer = null;
		}
	}

	private scheduleStreamRecreate(): void {
		if (this.stopped || !this.leader || !this.sseCtor || this.recreateTimer !== null) {
			return;
		}
		const delay =
			RECREATE_DELAYS_MS[Math.min(this.recreateAttempt, RECREATE_DELAYS_MS.length - 1)];
		this.recreateAttempt += 1;
		this.recreateTimer = setTimeout(() => {
			this.recreateTimer = null;
			if (this.stopped || !this.leader || !this.sseCtor) return;
			this.openEventSource(this.sseCtor);
		}, delay);
	}

	private postBus(msg: SyncBusMessage): void {
		if (this.stopped || !this.channel) return;
		try {
			this.channel.postMessage(msg);
		} catch {
			// ignore closed channel / non-cloneable payload
		}
	}

	private openEventSource(EventSourceCtor: typeof EventSource): void {
		if (this.stopped) return;
		this.clearRecreateTimer();
		if (this.sse) {
			this.sse.close();
			this.sse = null;
		}
		const es = new EventSourceCtor(`${this.apiBase}/api/events`);
		es.onopen = () => {
			if (this.stopped || this.sse !== es) {
				es.close();
				return;
			}
			this.clearRecreateTimer();
			this.recreateAttempt = 0;
			this.postBus({ type: 'sse_open', senderId: this.tabId, ts: Date.now() });
			this.callbacks.onSseOpen(true);
		};
		es.onmessage = (msg) => {
			if (this.stopped || this.sse !== es) {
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
			if (this.stopped || this.sse !== es) return;
			this.postBus({ type: 'sse_error', senderId: this.tabId, ts: Date.now() });
			this.callbacks.onSseError(true);
			// P1 #2: On terminal EventSource.CLOSED (where native EventSource stops retrying),
			// or stalled stream errors, explicitly schedule a single leader-only stream recreation!
			if ((es as { readyState?: number }).readyState === SSE_CLOSED_STATE) {
				es.close();
				if (this.sse === es) {
					this.sse = null;
				}
				this.scheduleStreamRecreate();
			}
		};
		this.sse = es;
	}
}
