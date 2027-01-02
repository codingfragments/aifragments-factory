import { DEFAULT_API_BASE, factoryApi } from './api';
import { queuedWorkflowId } from './intake';
import { formatFeedbackMarkdown } from './board';
import { deepClonePlain } from './harnesses';
import { isBuiltinPersonaId } from './hub';
import { SharedLiveTransport } from './live-sync';
import {
	isValidSafeId,
	normalizeOptionalPreferenceId,
	normalizeRequirementLabels,
	rustTrim,
	utf8ByteLength
} from './requirement-edit';
import {
	createStaticDemoSnapshot,
	STATIC_DEMO_ARTIFACTS,
	STATIC_DEMO_EVENTS,
	STATIC_DEMO_HARNESS_CATALOGS,
	STATIC_DEMO_WORKFLOWS
} from './demo-snapshot';
import type {
	ArtifactContentResponse,
	CopyHostCatalogResponse,
	CreateFeedbackRequest,
	DaemonSseEvent,
	FactorySnapshot,
	FeedbackItem,
	FeedbackStatus,
	FocusOutcome,
	HarnessCatalogSnapshot,
	HarnessEvent,
	HarnessFallbackRule,
	HarnessKind,
	HarnessProfile,
	HarnessTestSession,
	HarnessTypeConfig,
	InterveneAction,
	InterveneRunResponse,
	JsonValue,
	LaunchStageRequest,
	MemoryDoc,
	MergeMode,
	MergePrResponse,
	NodeGroup,
	PatchRequirementRequest,
	PollPrRequest,
	PollPrResponse,
	PromoteRunToStackedResponse,
	Project,
	ProjectReadmeResponse,
	RefreshHarnessCatalogRequest,
	RefreshHarnessCatalogResponse,
	Repository,
	Requirement,
	ResolvedPersona,
	RunComment,
	StartHarnessTestRequest,
	StartQueuedRequirementRequest,
	StartRequirementRequest,
	SyncTrackerRequest,
	SyncTrackerResponse,
	SteerMode,
	TestThisRequest,
	TestThisResponse,
	UpdateProjectRequest,
	UpdateRepositorySettingsRequest,
	UpdateRunAutoMergeResponse,
	WorkflowSpecV2
} from './generated';

export interface ToastNotice {
	id: number;
	tone: 'info' | 'success' | 'warn' | 'error';
	title: string;
	detail?: string;
	copyText?: string;
}


const LIVE_ATTEMPT_STATUSES = [
	'queued',
	'running',
	'waiting_for_human',
	'waiting_for_external',
	'paused_for_takeover',
	'needs_intervention'
];

/**
 * Static Demo Mode mirror of `FactoryStore::close_run_and_archive_requirement_atomic`:
 * cancels pending gates, aborts every non-terminal attempt, neutralizes pending external waits,
 * cancels only non-terminal Runs and archives the Requirement.
 */
function closeRunInSnapshot(
	snapshot: FactorySnapshot,
	runId: string,
	cancelRun: boolean,
	closureReason?: { label: string; reason?: string }
): void {
	const run = snapshot.runs.find((r) => r.id === runId);
	if (!run) return;
	const wasArchived = snapshot.requirements.find((r) => r.id === run.requirement_id)?.status === 'archived';
	for (const gate of snapshot.gates) {
		if (gate.run_id === runId && gate.status === 'pending') gate.status = 'cancelled';
	}
	for (const att of snapshot.stage_attempts) {
		if (att.run_id === runId && LIVE_ATTEMPT_STATUSES.includes(att.status)) {
			att.status = 'aborted';
			att.ended_at_ms = att.ended_at_ms ?? Date.now();
		}
	}
	for (const wait of snapshot.external_waits) {
		if (wait.run_id === runId && wait.status === 'pending') wait.status = 'cancelled';
	}
	for (const change of snapshot.changes) {
		if (
			change.run_id === runId &&
			['queued', 'running', 'waiting_for_human', 'waiting_for_external', 'paused_for_takeover', 'needs_intervention'].includes(
				change.status
			)
		) {
			change.status = 'cancelled';
		}
	}
	if (cancelRun && !['completed', 'failed', 'cancelled'].includes(run.status)) {
		run.status = 'cancelled';
	}
	const requirement = snapshot.requirements.find((r) => r.id === run.requirement_id);
	if (requirement) requirement.status = 'archived';
	// Mirrors the live store: the operator's closure reason is persisted once (first closure).
	if (!wasArchived && closureReason?.reason?.trim()) {
		snapshot.run_comments = [
			...snapshot.run_comments,
			{
				id: `rc-demo-close-${snapshot.run_comments.length + 1}`,
				run_id: runId,
				requirement_id: run.requirement_id,
				stage_id: null,
				attempt_id: null,
				body: `${closureReason.label}: ${closureReason.reason.trim()}`,
				created_at_ms: Date.now()
			}
		];
	}
}

export function createEmptyLiveSnapshot(): FactorySnapshot {
	return {
		demo_mode: false,
		default_harness_id: 'pi-plain',
		default_work_root: '',
		projects: [],
		repositories: [],
		nodes: [],
		node_groups: [],
		requirements: [],
		runs: [],
		plans: [],
		changes: [],
		change_repo_prs: [],
		stage_attempts: [],
		artifacts: [],
		gates: [],
		external_waits: [],
		external_events: [],
		telemetry_summaries: [],
		personas: [],
		harness_types: [],
		harness_profiles: [],
		harness_fallback_rules: [],
		memory_docs: [],
		memory_proposals: [],
		memory_awareness_events: [],
		plugins: [],
		plugin_profiles: [],
		feedback_items: [],
		operator_audit_log: [],
		run_comments: []
	};
}

export class FactoryMissionStore {
	snapshot = $state<FactorySnapshot>(createEmptyLiveSnapshot());
	workflows = $state<WorkflowSpecV2[]>([]);
	workflowsLoaded = $state<boolean>(false);
	workflowsError = $state<string | null>(null);
	harnessCatalogs = $state<Record<string, HarnessCatalogSnapshot>>({});
	harnessTests = $state<HarnessTestSession[]>([]);
	harnessTestsLoading = $state<boolean>(false);
	mutatingHarnessIds = $state<Record<string, boolean>>({});
	private harnessCatalogReadSeq = new Map<string, number>();
	private harnessCatalogMutationSeq = new Map<string, number>();
	private harnessTestReadSeq = 0;
	private harnessTestMutationSeq = 0;

	isHarnessMutating(harnessId: string | undefined | null): boolean {
		return Boolean(harnessId && this.mutatingHarnessIds[harnessId] === true);
	}
	staticMode = $state<boolean>(false);
	connected = $state<boolean>(false);
	reconnecting = $state<boolean>(false);
	hasLiveSnapshot = $state<boolean>(false);
	loading = $state<boolean>(false);
	/** Incremented on every mode switch / live snapshot load so page-local mutation state resets cleanly. */
	snapshotGeneration = $state<number>(0);
	lastError = $state<string | null>(null);

	/** True only when the displayed snapshot belongs to an active static or live session. */
	get canMutate(): boolean {
		return this.staticMode || this.connected;
	}
	/** True only when connected to a live daemon (Static Demo Mode never exposes Rex jump actions). */
	get canFocusRex(): boolean {
		return !this.staticMode && this.connected;
	}
	runEvents = $state<Record<string, HarnessEvent[]>>({});
	artifactContents = $state<Record<string, ArtifactContentResponse>>({});
	notice = $state<ToastNotice | null>(null);
	/** Item #5: Immediate inline confirmation banners for in-flight / advancing gate resolutions. */
	pendingGateSubmissions = $state<
		Record<string, { label: string; startedAtMs: number; status: 'submitting' | 'advancing' }>
	>({});

	private liveTransport: SharedLiveTransport | null = null;
	private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
	private reconnectAttempt = 0;
	private reconnectWakeHandler: (() => void) | null = null;
	private staticDemoNoticeId: number | null = null;
	/** Serialized copy of the most recently applied live snapshot to suppress no-op Svelte re-renders (`fb-80ecbfd3`). */
	private lastLiveSnapshotJson: string | null = null;
	private noticeCounter = 1;
	/** Monotonic token incremented on every mode switch to invalidate all in-flight live requests (P1-10). */
	private modeGeneration = 0;
	/** Monotonic token guarding out-of-order refreshState() completions (P1-9). */
	private refreshGeneration = 0;
	/** Monotonic token guarding overlapping loadWorkflowCatalog() requests (P1 #1). */
	private catalogGeneration = 0;
	private modeAbortController: AbortController | null = null;
	private activeRunId: string | null = null;

	showNotice(
		tone: ToastNotice['tone'],
		title: string,
		detail?: string,
		copyText?: string
	): void {
		this.notice = {
			id: this.noticeCounter++,
			tone,
			title,
			detail,
			copyText
		};
	}

	clearNotice(): void {
		this.notice = null;
	}

	setActiveRunId(runId: string | null): void {
		this.activeRunId = runId;
	}

	async init(forceStatic = false): Promise<void> {
		if (forceStatic) {
			this.enableStaticDemoMode();
			return;
		}
		await this.connectLive();
	}

	private clearReconnectLoop(): void {
		if (this.reconnectTimer !== null) {
			clearTimeout(this.reconnectTimer);
			this.reconnectTimer = null;
		}
		if (this.reconnectWakeHandler && typeof window !== 'undefined') {
			window.removeEventListener('focus', this.reconnectWakeHandler);
			window.removeEventListener('online', this.reconnectWakeHandler);
			if (typeof document !== 'undefined') {
				document.removeEventListener('visibilitychange', this.reconnectWakeHandler);
			}
			this.reconnectWakeHandler = null;
		}
	}

	private scheduleReconnect(gen: number): void {
		if (this.staticMode || gen !== this.modeGeneration || this.reconnectTimer !== null) {
			return;
		}
		const delaysMs = [1000, 2000, 4000, 5000];
		const delay = delaysMs[Math.min(this.reconnectAttempt, delaysMs.length - 1)];
		this.reconnectAttempt += 1;

		if (!this.reconnectWakeHandler && typeof window !== 'undefined') {
			const wake = () => {
				if (this.staticMode || this.connected || gen !== this.modeGeneration) return;
				if (typeof document !== 'undefined' && document.visibilityState === 'hidden') return;
				this.clearReconnectLoop();
				void this.connectLive({ isRetry: true });
			};
			this.reconnectWakeHandler = wake;
			window.addEventListener('focus', wake);
			window.addEventListener('online', wake);
			if (typeof document !== 'undefined') {
				document.addEventListener('visibilitychange', wake);
			}
		}

		this.reconnectTimer = setTimeout(() => {
			this.reconnectTimer = null;
			if (this.staticMode || this.connected || gen !== this.modeGeneration) return;
			void this.connectLive({ isRetry: true });
		}, delay);
	}

	private teardownLiveTransport(): void {
		this.clearReconnectLoop();
		if (this.liveTransport) {
			this.liveTransport.stop();
			this.liveTransport = null;
		}
	}

	private resetGeneration(): { gen: number; signal: AbortSignal } {
		this.modeGeneration += 1;
		this.refreshGeneration += 1;
		this.catalogGeneration += 1;
		// P1 #5: Always reset generation-scoped transient mutation/loading flags so aborted
		// harness/catalog operations never permanently lock a harness across reconnects!
		this.mutatingHarnessIds = {};
		this.harnessTestsLoading = false;
		this.harnessTestReadSeq += 1;
		this.harnessTestMutationSeq += 1;
		this.harnessCatalogReadSeq.clear();
		this.harnessCatalogMutationSeq.clear();
		this.modeAbortController?.abort();
		this.modeAbortController = new AbortController();
		this.teardownLiveTransport();
		return { gen: this.modeGeneration, signal: this.modeAbortController.signal };
	}

	enableStaticDemoMode(): void {
		this.resetGeneration();
		this.staticMode = true;
		this.connected = false;
		this.reconnecting = false;
		this.hasLiveSnapshot = false;
		this.lastLiveSnapshotJson = null;
		this.reconnectAttempt = 0;
		this.loading = false;
		this.lastError = null;
		this.snapshot = createStaticDemoSnapshot();
		this.workflows = STATIC_DEMO_WORKFLOWS;
		this.workflowsLoaded = true;
		this.workflowsError = null;
		this.runEvents = deepClonePlain(STATIC_DEMO_EVENTS);
		this.harnessCatalogs = deepClonePlain(STATIC_DEMO_HARNESS_CATALOGS);
		this.harnessTests = [];
		this.artifactContents = {};
		this.snapshotGeneration += 1;
		this.showNotice(
			'info',
			'Static Demo Mode active',
			'Running locally against deterministic fixtures (no factoryd required).'
		);
		this.staticDemoNoticeId = this.notice?.id ?? null;
	}

	async connectLive(opts?: { isRetry?: boolean }): Promise<void> {
		const isRetry = Boolean(opts?.isRetry);
		const wasStatic = this.staticMode;
		const { gen, signal } = this.resetGeneration();
		this.staticMode = false;
		this.connected = false;
		this.loading = !isRetry || !this.hasLiveSnapshot;
		// P2 #7: Dismiss only the mode-specific Static Demo banner when returning to Live!
		if (this.staticDemoNoticeId !== null && this.notice?.id === this.staticDemoNoticeId) {
			this.notice = null;
			this.staticDemoNoticeId = null;
		}
		if (!isRetry) {
			this.reconnectAttempt = 0;
			this.lastError = null;
		}
		// Never leak static demo fixtures into live mode; on retry preserve the last real live snapshot!
		const didResetMode = wasStatic || !this.hasLiveSnapshot;
		if (didResetMode) {
			this.hasLiveSnapshot = false;
			this.lastLiveSnapshotJson = null;
			this.snapshot = createEmptyLiveSnapshot();
			this.runEvents = {};
			this.harnessCatalogs = {};
			this.harnessTests = [];
			this.artifactContents = {};
			this.workflows = [];
			this.workflowsLoaded = false;
			this.workflowsError = null;
			this.snapshotGeneration += 1;
		}
		try {
			const snap = await factoryApi.getState(DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) {
				return;
			}
			this.applyLiveSnapshot(snap, false);
			this.connected = true;
			this.reconnecting = false;
			this.reconnectAttempt = 0;
			this.lastError = null;
			this.clearReconnectLoop();
			// Anti-flicker (`fb-80ecbfd3`): ONLY advance `snapshotGeneration` on actual mode/cold-start
			// transitions — NEVER on same-mode live reconnects so open Hub dialogs/searches stay open!
			if (didResetMode) {
				this.snapshotGeneration += 1;
			}
			void this.loadWorkflowCatalog();
			void this.loadAllHarnessCatalogs();
			void this.loadHarnessTests();
			this.subscribeSse(gen);
			// P1 #1: Only the authoritative leader broadcasts snapshots; a newly joined follower
			// requests a catch-up refresh from the leader to close any initial GET -> SSE gap!
			if (this.liveTransport?.isLeader) {
				this.liveTransport.broadcastSnapshot(snap);
			} else {
				this.liveTransport?.requestLeaderRefresh();
			}
			if (this.activeRunId) {
				void this.loadRunEvents(this.activeRunId);
			}
		} catch (err) {
			if (gen !== this.modeGeneration) {
				return;
			}
			// Stay in live mode and automatically reconnect — NEVER silently hijack into Static Demo!
			this.connected = false;
			this.staticMode = false;
			this.reconnecting = true;
			this.lastError = String(err);
			this.scheduleReconnect(gen);
		} finally {
			if (gen === this.modeGeneration) {
				this.loading = false;
			}
		}
	}

	/**
	 * Apply a fetched/remote live `FactorySnapshot` WITHOUT mutating connection lifecycle status
	 * (`connected` / `reconnecting`), which is strictly owned by `connectLive` & SSE open/error (P1 #3).
	 */
	private applyLiveSnapshot(snap: FactorySnapshot, broadcastIfLeader: boolean): void {
		const serialized = JSON.stringify(snap);
		const changed = serialized !== this.lastLiveSnapshotJson;
		if (changed) {
			this.lastLiveSnapshotJson = serialized;
			this.snapshot = snap;
			// Item #5: Auto-clear inline gate submission banners once SSE confirms the gate is no longer pending!
			if (Object.keys(this.pendingGateSubmissions).length > 0) {
				const pendingIds = new Set(
					snap.gates.filter((g) => g.status === 'pending').map((g) => g.id)
				);
				let prunedAny = false;
				const nextSubs: Record<
					string,
					{ label: string; startedAtMs: number; status: 'submitting' | 'advancing' }
				> = {};
				for (const [gid, meta] of Object.entries(this.pendingGateSubmissions)) {
					if (pendingIds.has(gid) || meta.status === 'submitting') {
						nextSubs[gid] = meta;
					} else {
						prunedAny = true;
					}
				}
				if (prunedAny) {
					this.pendingGateSubmissions = nextSubs;
				}
			}
			const validIds = new Set((snap.harness_profiles ?? []).map((h) => h.id));
			const pruned: Record<string, HarnessCatalogSnapshot> = {};
			for (const [k, v] of Object.entries(this.harnessCatalogs)) {
				if (validIds.has(k)) {
					pruned[k] = v;
				}
			}
			// Invalidate any in-flight catalog GET/refresh/copy for profiles that disappeared!
			for (const [k, seq] of this.harnessCatalogReadSeq.entries()) {
				if (!validIds.has(k)) {
					this.harnessCatalogReadSeq.set(k, seq + 1);
				}
			}
			for (const [k, seq] of this.harnessCatalogMutationSeq.entries()) {
				if (!validIds.has(k)) {
					this.harnessCatalogMutationSeq.set(k, seq + 1);
				}
			}
			this.harnessCatalogs = pruned;
		}
		this.hasLiveSnapshot = true;
		// P1 #5: ALWAYS publish authoritative leader broadcasts independently from local DOM
		// deduplication so stale newly-joined followers requesting catch-up ALWAYS receive the snapshot!
		if (broadcastIfLeader && this.liveTransport?.isLeader) {
			this.liveTransport.broadcastSnapshot(snap);
		}
	}

	async refreshState(): Promise<void> {
		if (this.staticMode) return;
		const gen = this.modeGeneration;
		const refGen = ++this.refreshGeneration;
		const startedAsLeader = Boolean(this.liveTransport?.isLeader);
		const signal = this.modeAbortController?.signal;
		try {
			const snap = await factoryApi.getState(DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration || refGen !== this.refreshGeneration) {
				return;
			}
			// P1 #1: Broadcast ONLY if this request was initiated AND completed as the authoritative
			// leader (a pre-promotion follower refresh can NEVER regress leader or peers!).
			const canBroadcast = startedAsLeader && Boolean(this.liveTransport?.isLeader);
			this.applyLiveSnapshot(snap, canBroadcast);
			if (this.liveTransport && !this.liveTransport.isLeader) {
				this.liveTransport.requestLeaderRefresh();
			}
		} catch (err) {
			if (gen !== this.modeGeneration) return;
			this.lastError = String(err);
		}
	}

	async loadRunEvents(runId: string): Promise<void> {
		this.activeRunId = runId;
		if (this.staticMode) {
			return;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const fetched = await factoryApi.getRunEvents(runId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return;
			// Merge any SSE events that arrived while HTTP history fetch was in flight (P1-9).
			const existing = this.runEvents[runId] ?? [];
			const seen = new Set(fetched.map((e) => JSON.stringify(e)));
			const merged = [...fetched];
			for (const evt of existing) {
				const key = JSON.stringify(evt);
				if (!seen.has(key)) {
					seen.add(key);
					merged.push(evt);
				}
			}
			this.runEvents = { ...this.runEvents, [runId]: merged };
		} catch (err) {
			if (gen !== this.modeGeneration) return;
			this.showNotice('error', 'Failed to load run events', String(err));
		}
	}

	private subscribeSse(gen: number): void {
		this.teardownLiveTransport();
		const transport = new SharedLiveTransport(DEFAULT_API_BASE, {
			onLeadershipChange: (isLeader) => {
				if (gen !== this.modeGeneration) return;
				// P1 #1: Invalidate any pre-promotion follower refreshState() immediately on leadership change!
				this.refreshGeneration += 1;
				if (isLeader && !this.staticMode && this.connected) {
					void this.refreshState();
				}
			},
			onSseOpen: (isLeader) => {
				if (gen !== this.modeGeneration) {
					transport.stop();
					return;
				}
				this.connected = true;
				this.reconnecting = false;
				this.reconnectAttempt = 0;
				this.lastError = null;
				this.clearReconnectLoop();
				// Leader fetches state once & broadcasts snapshot to all followers; followers skip redundant GET /api/state!
				if (isLeader) {
					void this.refreshState();
					void this.loadWorkflowCatalog();
					void this.loadHarnessTests();
				} else {
					if (!this.workflowsLoaded) void this.loadWorkflowCatalog();
					void this.loadHarnessTests();
				}
				if (this.activeRunId) {
					void this.loadRunEvents(this.activeRunId);
				}
			},
			onSseEvent: (parsed, isLeader) => {
				if (gen !== this.modeGeneration) {
					transport.stop();
					return;
				}
				if (parsed.event_type === 'harness_event') {
					const existing = this.runEvents[parsed.run_id] ?? [];
					const key = JSON.stringify(parsed.event);
					if (!existing.some((e) => JSON.stringify(e) === key)) {
						this.runEvents = {
							...this.runEvents,
							[parsed.run_id]: [...existing, parsed.event]
						};
					}
				} else {
					// Leader performs the single GET /api/state and broadcasts the fresh snapshot to followers!
					if (isLeader) {
						void this.refreshState();
					}
					if (
						parsed.event_type === 'state_updated' &&
						(parsed.reason === 'harness_test_started' ||
							parsed.reason === 'harness_test_stopped' ||
							parsed.reason === 'harness_test_handback' ||
							parsed.reason === 'stream_lag_resync')
					) {
						void this.loadHarnessTests();
					}
					if (
						parsed.event_type === 'state_updated' &&
						parsed.reason === 'stream_lag_resync' &&
						this.activeRunId
					) {
						void this.loadRunEvents(this.activeRunId);
					}
				}
			},
			onRemoteSnapshot: (snap) => {
				if (gen !== this.modeGeneration || this.staticMode) return;
				// P1 #1 & #3: Invalidate any older in-flight follower refreshState() and apply without
				// falsely flipping `connected` when disconnected!
				this.refreshGeneration += 1;
				this.applyLiveSnapshot(snap, false);
			},
			onLeaderRefreshRequested: () => {
				if (gen !== this.modeGeneration || this.staticMode) return;
				void this.refreshState();
			},
			onSseError: (_isLeader) => {
				if (gen !== this.modeGeneration) return;
				this.connected = false;
				this.reconnecting = true;
				// P1 #3: Invalidate any in-flight refreshState() so a stale response settling after
				// disconnect cannot overwrite or mask the disconnected state!
				this.refreshGeneration += 1;
				// P1: Advance `catalogGeneration` AND clear cached specs on SSE disconnect so any
				// in-flight `/api/workflows` response that settles after disconnect is discarded!
				this.catalogGeneration += 1;
				this.workflows = [];
				this.workflowsLoaded = false;
			}
		});
		this.liveTransport = transport;
		transport.start();
	}

	/** Public teardown (e.g. layout unmount): invalidates active generation, aborts in-flight work, and stops transport (P1 #4). */
	disconnectSse(): void {
		this.resetGeneration();
		this.connected = false;
		this.reconnecting = false;
		this.loading = false;
	}

	async launchStage(payload: LaunchStageRequest): Promise<string | null> {
		if (this.staticMode || this.snapshot.demo_mode) {
			this.showNotice(
				'warn',
				'Live stage launch requires live factoryd',
				'Run `cargo run -p factory-daemon` without `--demo`, then switch to Live.'
			);
			return null;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.launchStage(payload, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return null;
			await this.refreshState();
			if (gen !== this.modeGeneration) return null;
			this.showNotice(
				'success',
				`Launched Pi stage in Rex (${res.attempt_id})`,
				`Session ${res.mux_handle.session_label} · block ${res.mux_handle.block_id}`
			);
			return res.run_id;
		} catch (err) {
			if (gen !== this.modeGeneration) return null;
			this.showNotice('error', 'Failed to launch stage', String(err));
			return null;
		}
	}

	async steerStage(attemptId: string, mode: SteerMode, message?: string): Promise<boolean> {
		if (this.staticMode) {
			this.showNotice('info', `Demo ${mode} queued`, message ?? 'Simulated in Static Demo Mode.');
			return true;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.steerStage(attemptId, mode, message, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return false;
			if (res.dispatch_failures.length > 0) {
				this.showNotice('warn', `Sent ${mode} with unreachable panes`, res.dispatch_failures.join('; '));
			} else {
				this.showNotice('success', `Sent ${mode} (seq ${res.seq})`, message);
			}
			return true;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', `Failed to send ${mode}`, String(err));
			return false;
		}
	}

	async addRunComment(
		runId: string,
		body: string,
		options: { stageId?: string | null; attemptId?: string | null } = {}
	): Promise<RunComment | null> {
		const trimmed = body.trim();
		if (!trimmed) return null;
		if (this.staticMode) {
			const comment: RunComment = {
				id: `rc-demo-${Date.now().toString(36)}`,
				run_id: runId,
				requirement_id:
					this.snapshot.runs.find((r) => r.id === runId)?.requirement_id ?? '',
				stage_id:
					options.stageId ??
					this.snapshot.stage_attempts.find((a) => a.id === options.attemptId)?.stage_id ??
					null,
				attempt_id: options.attemptId ?? null,
				body: trimmed,
				created_at_ms: Date.now()
			};
			this.snapshot.run_comments = [...this.snapshot.run_comments, comment];
			this.showNotice('success', 'Comment added (Demo)', trimmed);
			return comment;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const comment = await factoryApi.addRunComment(
				runId,
				{
					body: trimmed,
					stage_id: options.stageId ?? undefined,
					attempt_id: options.attemptId ?? undefined
				},
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) return null;
			await this.refreshState();
			if (gen !== this.modeGeneration) return null;
			this.showNotice(
				'success',
				'Comment saved for the agents',
				'Later stages of this Run will read it.'
			);
			return comment;
		} catch (err) {
			if (gen !== this.modeGeneration) return null;
			this.showNotice('error', 'Failed to add comment', String(err));
			return null;
		}
	}

	/** Abort a Run from ANY step (including a human gate with no live Pi pane). */
	async abortRun(runId: string, reason?: string): Promise<boolean> {
		if (this.staticMode) {
			closeRunInSnapshot(this.snapshot, runId, true, { label: 'aborted', reason });
			this.showNotice('success', 'Run aborted and task archived (Demo)', reason);
			return true;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.abortRun(runId, reason, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return false;
			await this.refreshState();
			if (gen !== this.modeGeneration) return false;
			const summary = `${res.cancelled_gates} gate(s) cancelled · ${res.aborted_attempts} attempt(s) aborted`;
			if (res.dispatch_failures.length > 0) {
				// The Run is closed durably, but at least one live agent could not be told to stop.
				this.showNotice(
					'warn',
					'Run aborted, but some agents could not be stopped',
					`${res.dispatch_failures.join('; ')} — ${summary}`
				);
			} else {
				this.showNotice('success', 'Run aborted and task archived', summary);
			}
			return true;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', 'Failed to abort run', String(err));
			return false;
		}
	}

	/** Archive or restore a finished (terminal) Run in the Board DONE column (PR 3 / #28). */
	async archiveRun(runId: string, unarchive = false): Promise<boolean> {
		if (this.staticMode) {
			const run = this.snapshot.runs.find((r) => r.id === runId);
			if (!run) return false;
			if (run.status !== 'completed' && run.status !== 'failed' && run.status !== 'cancelled') {
				this.showNotice(
					'error',
					`Cannot ${unarchive ? 'restore' : 'archive'} active run (Demo)`,
					`Run status is ${run.status}`
				);
				return false;
			}
			run.archived_at_ms = unarchive ? undefined : Date.now();
			run.updated_at_ms = Date.now();
			if (unarchive) {
				const req = this.snapshot.requirements.find((r) => r.id === run.requirement_id);
				if (req && req.status === 'archived') {
					req.status = 'completed';
				}
			}
			this.showNotice(
				'success',
				unarchive ? 'Run restored to DONE column (Demo)' : 'Run archived from DONE column (Demo)'
			);
			return true;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.archiveRun(runId, unarchive, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return false;
			await this.refreshState();
			if (gen !== this.modeGeneration) return false;
			this.showNotice(
				'success',
				unarchive ? 'Run restored to DONE column' : 'Run archived from DONE column'
			);
			return true;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice(
				'error',
				unarchive ? 'Failed to restore run' : 'Failed to archive run',
				String(err)
			);
			return false;
		}
	}

	private async intakeMutation<T>(send: (signal?: AbortSignal) => Promise<T>, refresh = true) {
		const gen = this.modeGeneration;
		const result = await send(this.modeAbortController?.signal);
		if (refresh && gen === this.modeGeneration) await this.refreshState();
		if (gen !== this.modeGeneration) throw new Error('Connection mode changed.');
		return result;
	}

	async syncTracker(payload: SyncTrackerRequest): Promise<SyncTrackerResponse> {
		if (!this.staticMode) {
			return this.intakeMutation(
				(signal) => factoryApi.syncTracker(payload, DEFAULT_API_BASE, signal),
				!payload.dry_run
			);
		}
		const { project_id, plugin_id, dry_run } = payload;
		if (!plugin_id) throw new Error('A tracker plugin is required for demo sync.');
		const id = `demo-sync-${project_id}-${plugin_id}`;
		const exists = this.snapshot.requirements.some((r) => r.id === id);
		const item: Requirement = {
			id,
			project_id,
			slug: id,
			title: `Investigate sync latency (${plugin_id})`,
			description: 'Simulated tracker issue',
			status: 'queued',
			priority: 'normal',
			labels: [],
			work_kind: 'story',
			workflow_family: 'feature-sdlc',
			target_repo_ids: [...payload.target_repo_ids],
			preferred_workflow_id: payload.preferred_workflow_id,
			preferred_workflow_params: {},
			preferred_harness_id: null,
			ephemeral: false,
			external_metadata_json: null,
			external_ref: {
				source_plugin: plugin_id,
				external_id: id,
				external_key: 'DEMO-42',
				external_url: null
			},
			created_at_ms: Date.now()
		};
		if (!dry_run && !exists) this.snapshot.requirements.push(item);
		return {
			ok: true,
			plugin_id,
			dry_run,
			fetched: 1,
			created: exists ? 0 : 1,
			updated: 0,
			skipped: exists ? 1 : 0,
			next_cursor_json: '{}',
			items: exists ? [] : [item]
		};
	}

	async unarchiveRequirement(id: string): Promise<boolean> {
		try {
			if (this.staticMode) {
				const req = this.snapshot.requirements.find((r) => r.id === id);
				if (req?.status !== 'archived' || this.snapshot.runs.some((r) => r.requirement_id === id))
					throw new Error('Only standalone archived requirements can be restored.');
				req.status = 'queued';
			} else {
				await this.intakeMutation((signal) =>
					factoryApi.unarchiveRequirement(id, DEFAULT_API_BASE, signal)
				);
			}
			this.showNotice('success', 'Requirement restored to Intake');
			return true;
		} catch (error) {
			this.showNotice('error', 'Failed to restore requirement', String(error));
			return false;
		}
	}

	async startQueuedRequirement(
		id: string,
		payload?: StartQueuedRequirementRequest
	): Promise<string> {
		if (!this.staticMode) {
			const result = await this.intakeMutation((signal) =>
				factoryApi.startQueuedRequirement(id, payload, DEFAULT_API_BASE, signal)
			);
			return result.run_id;
		}
		const req = this.snapshot.requirements.find((r) => r.id === id);
		if (req?.status !== 'queued' || this.snapshot.runs.some((r) => r.requirement_id === id))
			throw new Error('Requirement is no longer queued.');
		const project = this.snapshot.projects.find((p) => p.id === req.project_id);
		const targets = payload?.target_repo_ids ?? req.target_repo_ids;
		const workflowId = payload?.workflow_id ?? queuedWorkflowId(req, project?.workflow_id);
		const workflow = this.workflows.find((w) => w.id === workflowId);
		if (
			!project ||
			!workflow ||
			!targets.length ||
			!targets.every((target) =>
				this.snapshot.repositories.some((r) => r.id === target && r.project_id === project.id)
			)
		)
			throw new Error('Select a valid workflow and target repositories.');
		const now = Date.now();
		const runId = `demo-run-${id}-${now}`;
		this.snapshot.runs.push({
			id: runId,
			requirement_id: id,
			workflow_id: workflow.id,
			ephemeral: false,
			workflow_yaml: payload?.workflow_yaml ?? JSON.stringify(workflow),
			workflow_params: { ...req.preferred_workflow_params, ...payload?.workflow_params },
			pinned_delivery_modes: {},
			auto_merge_when_green: false,
			harness_id:
				payload?.harness_id ??
				req.preferred_harness_id ??
				project.default_harness_id ??
				this.snapshot.default_harness_id ??
				'pi-plain',
			node_id: payload?.node_id ?? 'local',
			node_group_id: payload?.node_group_id ?? null,
			status: 'waiting_for_human',
			current_stage: 'enqueue',
			workspace: { root: '', active_cwd: '', repos: [] },
			workspace_materialized: false,
			pr_set: [],
			created_at_ms: now,
			updated_at_ms: now
		});
		req.status = 'waiting_for_human';
		req.target_repo_ids = [...targets];
		return runId;
	}

	async bulkPatchRequirements(ids: readonly string[], patch: PatchRequirementRequest) {
		if (!this.staticMode)
			return this.intakeMutation((signal) =>
				factoryApi.bulkPatchRequirements(ids, patch, DEFAULT_API_BASE, signal)
			);
		return Promise.all(
			[...new Set(ids)].map(async (id) => {
				const result = await this.updateRequirement(id, patch, true);
				return { id, error: result.ok ? undefined : result.error };
			})
		);
	}

	async updateRequirement(
		requirementId: string,
		patch: PatchRequirementRequest,
		quiet = false
	): Promise<{ ok: true; requirement: Requirement } | { ok: false; error: string }> {
		if (this.staticMode) {
			const req = this.snapshot.requirements.find((r) => r.id === requirementId);
			if (!req) {
				return { ok: false, error: `Requirement ${requirementId} not found.` };
			}
			if (req.status !== 'queued') {
				const error = `Only queued requirements can be edited (status is ${req.status}).`;
				if (!quiet) this.showNotice('error', 'Cannot edit requirement (Demo)', error);
				return { ok: false, error };
			}
			if (patch.title !== undefined) {
				const trimmed = rustTrim(patch.title);
				if (!trimmed || utf8ByteLength(trimmed) > 300) {
					return { ok: false, error: 'requirement title must be 1..=300 non-empty characters' };
				}
			}
			if (patch.description !== undefined && utf8ByteLength(rustTrim(patch.description)) > 65_536) {
				return { ok: false, error: 'requirement description exceeds 65536 bytes' };
			}
			let normalizedLabels: string[] | undefined;
			if (patch.labels !== undefined) {
				const norm = normalizeRequirementLabels(patch.labels);
				if (!norm.ok) return norm;
				normalizedLabels = norm.labels;
			}
			let resolvedRepoIds: string[] | undefined;
			if (patch.target_repo_ids !== undefined) {
				const projRepos = this.snapshot.repositories.filter(
					(r) => r.project_id === req.project_id
				);
				const resolved: string[] = [];
				for (const sel of patch.target_repo_ids) {
					const found = projRepos.find((r) => r.id === sel || r.slug === sel);
					if (!found) {
						return {
							ok: false,
							error: `repository \`${sel}\` not found in project \`${req.project_id}\``
						};
					}
					if (!resolved.includes(found.id)) {
						resolved.push(found.id);
					}
				}
				resolvedRepoIds = resolved;
			}
			let normalizedWfId: string | null | undefined;
			if (patch.preferred_workflow_id !== undefined) {
				normalizedWfId = normalizeOptionalPreferenceId(patch.preferred_workflow_id);
				if (normalizedWfId !== null && !isValidSafeId(normalizedWfId)) {
					return {
						ok: false,
						error: `invalid preferred_workflow_id \`${normalizedWfId}\``
					};
				}
			}
			let normalizedHarnessId: string | null | undefined;
			if (patch.preferred_harness_id !== undefined) {
				normalizedHarnessId = normalizeOptionalPreferenceId(patch.preferred_harness_id);
				if (normalizedHarnessId !== null) {
					if (!isValidSafeId(normalizedHarnessId)) {
						return {
							ok: false,
							error: `invalid preferred_harness_id \`${normalizedHarnessId}\``
						};
					}
					const exists =
						normalizedHarnessId === 'pi-plain' ||
						(this.snapshot.harness_profiles ?? []).some((h) => h.id === normalizedHarnessId);
					if (!exists) {
						return {
							ok: false,
							error: `unknown preferred_harness_id \`${normalizedHarnessId}\``
						};
					}
				}
			}
			if (patch.title !== undefined) req.title = rustTrim(patch.title);
			if (patch.description !== undefined) req.description = rustTrim(patch.description);
			if (patch.work_kind !== undefined) req.work_kind = patch.work_kind;
			if (patch.priority !== undefined) req.priority = patch.priority;
			if (normalizedLabels !== undefined) req.labels = normalizedLabels;
			if (resolvedRepoIds !== undefined) req.target_repo_ids = resolvedRepoIds;
			if (normalizedWfId !== undefined) req.preferred_workflow_id = normalizedWfId;
			if (normalizedHarnessId !== undefined) req.preferred_harness_id = normalizedHarnessId;
			if (patch.archive) {
				req.status = 'archived';
			}
			if (!quiet)
				this.showNotice(
					'success',
					patch.archive ? 'Queued requirement archived (Demo)' : 'Requirement updated (Demo)',
					req.title
				);
			return { ok: true, requirement: req };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const updated = await factoryApi.patchRequirement(
				requirementId,
				patch,
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) {
				return { ok: false, error: 'Connection mode changed before save completed.' };
			}
			await this.refreshState();
			if (gen !== this.modeGeneration) {
				return { ok: false, error: 'Connection mode changed before refresh completed.' };
			}
			this.showNotice(
				'success',
				patch.archive ? 'Queued requirement archived' : 'Requirement updated',
				updated.title
			);
			return { ok: true, requirement: updated };
		} catch (err) {
			const error = err instanceof Error ? err.message : String(err);
			if (gen !== this.modeGeneration) return { ok: false, error };
			this.showNotice('error', 'Failed to update requirement', error);
			return { ok: false, error };
		}
	}

	/** Track 2A: Force an on-demand PR poll bypassing watcher backoff (`POST /api/prs/{id}/poll`). */
	async pollSinglePr(
		prId: string
	): Promise<{ ok: true; response: PollPrResponse } | { ok: false; error: string }> {
		if (this.staticMode) {
			const pr = (this.snapshot.change_repo_prs ?? []).find((p) => p.id === prId);
			if (!pr) return { ok: false, error: `PR ${prId} not found.` };
			pr.last_polled_at_ms = Date.now();
			pr.last_poll_error = null;
			pr.updated_at_ms = Date.now();
			this.showNotice('info', `Polled PR #${pr.pr_number ?? pr.id} (Demo)`);
			return {
				ok: true,
				response: { ok: true, polled_count: 1, advanced_runs: 0, prs: [pr], errors: [] }
			};
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const response = await factoryApi.pollSinglePr(prId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) {
				return { ok: false, error: 'Connection mode changed before poll completed.' };
			}
			await this.refreshState();
			this.showNotice(
				'success',
				`Polled PR (${response.advanced_runs > 0 ? 'run advanced' : 'up to date'})`
			);
			return { ok: true, response };
		} catch (err) {
			const error = err instanceof Error ? err.message : String(err);
			if (gen === this.modeGeneration) {
				await this.refreshState();
				this.showNotice('error', 'Failed to poll PR', error);
			}
			return { ok: false, error };
		}
	}

	/** Track 2A: Bulk poll open active-plan PRs (`POST /api/prs/poll`). */
	async pollAllPrs(
		req: PollPrRequest = {}
	): Promise<{ ok: true; response: PollPrResponse } | { ok: false; error: string }> {
		if (this.staticMode) {
			const now = Date.now();
			const open = (this.snapshot.change_repo_prs ?? []).filter(
				(p) => p.pr_number != null && p.state !== 'merged' && p.state !== 'closed_without_merge'
			);
			for (const p of open) {
				p.last_polled_at_ms = now;
				p.last_poll_error = null;
				p.updated_at_ms = now;
			}
			this.showNotice('info', `Polled ${open.length} open PR(s) (Demo)`);
			return {
				ok: true,
				response: {
					ok: true,
					polled_count: open.length,
					advanced_runs: 0,
					prs: open,
					errors: []
				}
			};
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const response = await factoryApi.pollPrs(req, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) {
				return { ok: false, error: 'Connection mode changed before poll completed.' };
			}
			await this.refreshState();
			this.showNotice(
				response.errors.length > 0 ? 'warn' : 'success',
				`Polled ${response.polled_count} PR(s) · ${response.advanced_runs} run(s) advanced`,
				response.errors.length > 0 ? response.errors.join('; ') : undefined
			);
			return { ok: true, response };
		} catch (err) {
			const error = err instanceof Error ? err.message : String(err);
			if (gen === this.modeGeneration) {
				this.showNotice('error', 'Failed to poll PRs', error);
			}
			return { ok: false, error };
		}
	}

	/** Track 2C: Mid-run `"Stack Next Change Now"` promotion (`POST /api/runs/{id}/stack-next`). */
	async promoteRunToStacked(
		runId: string
	): Promise<{ ok: true; response: PromoteRunToStackedResponse } | { ok: false; error: string }> {
		if (this.staticMode) {
			return {
				ok: false,
				error: 'Mid-run stack promotion requires a live daemon connection.'
			};
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const response = await factoryApi.promoteRunToStacked(runId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) {
				return { ok: false, error: 'Connection mode changed before promotion completed.' };
			}
			await this.refreshState();
			this.showNotice('success', 'Stacked next Change', response.message);
			return { ok: true, response };
		} catch (err) {
			const error = err instanceof Error ? err.message : String(err);
			if (gen === this.modeGeneration) {
				this.showNotice('error', 'Failed to promote run to stacked', error);
			}
			return { ok: false, error };
		}
	}

	/** Track 2C: Opt-in `"Auto-Merge Stack When Green"` toggle (`PUT /api/runs/{id}/auto-merge`). */
	async updateRunAutoMerge(
		runId: string,
		enabled: boolean
	): Promise<{ ok: true; response: UpdateRunAutoMergeResponse } | { ok: false; error: string }> {
		if (this.staticMode) {
			const run = this.snapshot.runs.find((r) => r.id === runId);
			if (!run) return { ok: false, error: `Run ${runId} not found.` };
			run.auto_merge_when_green = enabled;
			this.showNotice(
				'info',
				enabled
					? 'Demo Auto-Merge Stack enabled (preview only)'
					: 'Demo Auto-Merge Stack disabled'
			);
			return {
				ok: true,
				response: {
					ok: true,
					run,
					message: enabled ? 'Demo Auto-Merge enabled.' : 'Demo Auto-Merge disabled.'
				}
			};
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const response = await factoryApi.updateRunAutoMerge(
				runId,
				{ enabled },
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) {
				return { ok: false, error: 'Connection mode changed before update completed.' };
			}
			await this.refreshState();
			this.showNotice(
				'success',
				enabled ? 'Auto-Merge Stack enabled' : 'Auto-Merge Stack disabled',
				response.message
			);
			return { ok: true, response };
		} catch (err) {
			const error = err instanceof Error ? err.message : String(err);
			if (gen === this.modeGeneration) {
				this.showNotice('error', 'Failed to update Auto-Merge setting', error);
			}
			return { ok: false, error };
		}
	}

	/** Track 2A + Phase D2 #16: Head-SHA-pinned 1-click Active Merge (`POST /api/prs/{id}/merge`). */
	async mergePr(
		prId: string,
		expectedHeadSha: string,
		mergeMode?: MergeMode,
		commitTitle?: string,
		commitMessage?: string
	): Promise<{ ok: true; response: MergePrResponse } | { ok: false; error: string }> {
		if (this.staticMode) {
			const pr = (this.snapshot.change_repo_prs ?? []).find((p) => p.id === prId);
			if (!pr) return { ok: false, error: `PR ${prId} not found.` };
			if (pr.state === 'merged') return { ok: false, error: 'PR is already merged.' };
			pr.state = 'merged';
			pr.merge_commit_sha = `demo-merge-${Date.now().toString(16)}`;
			pr.last_polled_at_ms = Date.now();
			pr.last_poll_error = null;
			pr.updated_at_ms = Date.now();
			this.showNotice('success', `Merged PR #${pr.pr_number ?? pr.id} (Demo)`);
			return {
				ok: true,
				response: {
					ok: true,
					pr,
					change_merged: true,
					run_advanced: true,
					restacks_triggered: 0,
					already_merged_externally: false
				}
			};
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const cleanTitle = commitTitle?.trim() || undefined;
			const cleanMsg = commitMessage?.trim() || undefined;
			const response = await factoryApi.mergePr(
				prId,
				{
					expected_head_sha: expectedHeadSha,
					merge_mode: mergeMode,
					...(cleanTitle ? { commit_title: cleanTitle } : {}),
					...(cleanMsg ? { commit_message: cleanMsg } : {})
				},
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) {
				return { ok: false, error: 'Connection mode changed before merge completed.' };
			}
			await this.refreshState();
			this.showNotice(
				'success',
				`Merged PR #${response.pr.pr_number ?? response.pr.id}`,
				response.run_advanced
					? 'Change merged and workflow advanced.'
					: 'PR merged.'
			);
			return { ok: true, response };
		} catch (err) {
			const error = err instanceof Error ? err.message : String(err);
			if (gen === this.modeGeneration) {
				await this.refreshState();
				this.showNotice('error', 'Active Merge blocked', error);
			}
			return { ok: false, error };
		}
	}

	/** Archive a task on any human step or once it reached a stable final state. */
	async archiveRequirement(requirementId: string, reason?: string): Promise<boolean> {
		if (this.staticMode) {
			const run = this.snapshot.runs.find((r) => r.requirement_id === requirementId);
			if (run) closeRunInSnapshot(this.snapshot, run.id, true, { label: 'archived', reason });
			const requirement = this.snapshot.requirements.find((r) => r.id === requirementId);
			if (requirement) requirement.status = 'archived';
			this.showNotice('success', 'Task archived (Demo)', reason);
			return true;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.archiveRequirement(
				requirementId,
				reason,
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) return false;
			await this.refreshState();
			if (gen !== this.modeGeneration) return false;
			if (res.dispatch_failures.length > 0) {
				this.showNotice(
					'warn',
					'Task archived, but some agents could not be stopped',
					res.dispatch_failures.join('; ')
				);
			} else {
				this.showNotice('success', 'Task archived', reason);
			}
			return true;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', 'Failed to archive task', String(err));
			return false;
		}
	}

	async handbackStage(attemptId: string, note?: string): Promise<void> {
		if (this.staticMode) {
			const att = this.snapshot.stage_attempts.find((a) => a.id === attemptId);
			if (att && att.status === 'paused_for_takeover') {
				const hasPending = this.snapshot.gates.some(
					(g) => g.run_id === att.run_id && g.status === 'pending'
				);
				att.status = hasPending ? 'waiting_for_human' : 'running';
				const run = this.snapshot.runs.find((r) => r.id === att.run_id);
				if (run) run.status = hasPending ? 'waiting_for_human' : 'running';
			}
			this.showNotice('success', 'Handed control back to factory (Demo)', note);
			return;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const ack = await factoryApi.handbackStage(attemptId, note, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return;
			await this.refreshState();
			if (gen !== this.modeGeneration) return;
			if (ack.dispatch_failures && ack.dispatch_failures.length > 0) {
				this.showNotice(
					'info',
					'Handed control back to factory (audit warning)',
					ack.dispatch_failures.join('; ')
				);
			} else {
				this.showNotice('success', 'Handed control back to factory', note);
			}
		} catch (err) {
			if (gen !== this.modeGeneration) return;
			this.showNotice('error', 'Handback failed', String(err));
		}
	}

	async focusRex(attemptId: string): Promise<FocusOutcome | null> {
		const att = this.snapshot.stage_attempts.find((a) => a.id === attemptId);
		if (this.staticMode) {
			const cmd = att?.mux_handle
				? `rex focus -s ${att.mux_handle.session_id} ${att.mux_handle.block_id}`
				: 'rex ls';
			this.showNotice(
				'info',
				'Static Demo Mode: Rex focus hint',
				'In live mode this switches your connected Rex.app client straight to the agent pane.',
				cmd
			);
			return { outcome: 'manual_hint', reason: 'Static demo mode', cli_command: cmd };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const outcome = await factoryApi.focusRex(attemptId, undefined, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return null;
			if (outcome.outcome === 'focused') {
				this.showNotice('success', 'Switched Rex to agent pane', `Client: ${outcome.client_id}`);
			} else if (outcome.outcome === 'manual_hint') {
				this.showNotice('warn', 'Rex focus manual hint', outcome.reason, outcome.cli_command);
			} else {
				this.showNotice('info', 'Attach command', undefined, outcome.cli_command);
			}
			return outcome;
		} catch (err) {
			if (gen !== this.modeGeneration) return null;
			this.showNotice('error', 'Failed to switch Rex pane', String(err));
			return null;
		}
	}

	async resolveGate(
		gateId: string,
		response: JsonValue,
		feedbackLabel = 'decision'
	): Promise<boolean> {
		const startedAtMs = Date.now();
		this.pendingGateSubmissions = {
			...this.pendingGateSubmissions,
			[gateId]: { label: feedbackLabel, startedAtMs, status: 'submitting' }
		};
		const clearPending = () => {
			if (this.pendingGateSubmissions[gateId]) {
				const next = { ...this.pendingGateSubmissions };
				delete next[gateId];
				this.pendingGateSubmissions = next;
			}
		};
		if (this.staticMode) {
			const gate = this.snapshot.gates.find((g) => g.id === gateId);
			if (gate && gate.status === 'pending') {
				gate.status = 'resolved';
				gate.response = response;
				gate.resolved_at_ms = Date.now();
				const remaining = this.snapshot.gates.filter(
					(g) => g.run_id === gate.run_id && g.status === 'pending'
				);
				if (remaining.length === 0) {
					const att = this.snapshot.stage_attempts.find((a) => a.id === gate.attempt_id);
					if (att && att.status === 'waiting_for_human') {
						att.status = 'running';
					}
					const run = this.snapshot.runs.find((r) => r.id === gate.run_id);
					if (run && run.status === 'waiting_for_human') {
						run.status = 'running';
					}
				}
			}
			clearPending();
			this.showNotice('success', `Resolved gate ${gateId} (Demo)`);
			return true;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.resolveGate(gateId, response, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) {
				clearPending();
				return false;
			}
			this.pendingGateSubmissions = {
				...this.pendingGateSubmissions,
				[gateId]: { label: feedbackLabel, startedAtMs, status: 'advancing' }
			};
			await this.refreshState();
			if (gen !== this.modeGeneration) {
				clearPending();
				return false;
			}
			const stillPending = this.snapshot.gates.some(
				(g) => g.id === gateId && g.status === 'pending'
			);
			if (!stillPending) {
				clearPending();
			}
			this.showNotice('success', `Resolved gate ${gateId}`);
			return true;
		} catch (err) {
			clearPending();
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', 'Failed to resolve gate', String(err));
			return false;
		}
	}

	async submitFeedback(input: CreateFeedbackRequest): Promise<FeedbackItem | null> {
		if (this.staticMode) {
			const item: FeedbackItem = {
				id: `fb-local-${Date.now().toString(36)}`,
				kind: input.kind,
				title: input.title.trim(),
				notes: input.notes.trim(),
				route: input.route,
				project_id: input.project_id ?? null,
				run_id: input.run_id ?? null,
				stage_id: input.stage_id ?? null,
				screenshot_path: input.screenshot_path ?? null,
				status: 'new',
				created_at_ms: Date.now()
			};
			this.snapshot.feedback_items = [item, ...this.snapshot.feedback_items];
			this.showNotice('success', 'Feedback captured locally (Static Demo)', item.title);
			return item;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const created = await factoryApi.createFeedback(input, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return null;
			await this.refreshState();
			if (gen !== this.modeGeneration) return null;
			this.showNotice('success', 'Feedback saved to SQLite', created.title);
			return created;
		} catch (err) {
			if (gen !== this.modeGeneration) return null;
			this.showNotice('error', 'Failed to save feedback', String(err));
			return null;
		}
	}

	async updateFeedbackStatus(id: string, status: FeedbackStatus): Promise<void> {
		if (this.staticMode) {
			const item = this.snapshot.feedback_items.find((f) => f.id === id);
			if (item) item.status = status;
			return;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.updateFeedbackStatus(id, status, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return;
			await this.refreshState();
		} catch (err) {
			if (gen !== this.modeGeneration) return;
			this.showNotice('error', 'Failed to update feedback', String(err));
		}
	}

	getFeedbackMarkdown(): string {
		return formatFeedbackMarkdown(this.snapshot.feedback_items);
	}

	async startRequirement(payload: StartRequirementRequest): Promise<string | null> {
		if (this.staticMode || this.snapshot.demo_mode) {
			this.showNotice(
				'warn',
				'Full 6-stage requirement start requires live factoryd',
				'Run `mise run start` (without `--demo`) and switch to Live.'
			);
			return null;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.startRequirement(payload, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return null;
			await this.refreshState();
			if (gen !== this.modeGeneration) return null;
			this.showNotice(
				'success',
				`Started 6-stage DAG run (${res.run_id.slice(0, 12)})`,
				`Isolated worktrees ready at ${res.workspace.active_cwd}`
			);
			return res.run_id;
		} catch (err) {
			if (gen !== this.modeGeneration) return null;
			this.showNotice('error', 'Failed to start requirement', String(err));
			return null;
		}
	}

	async loadArtifactContent(artifactId: string): Promise<ArtifactContentResponse | null> {
		if (this.artifactContents[artifactId]) {
			return this.artifactContents[artifactId];
		}
		if (this.staticMode) {
			const artifact = this.snapshot.artifacts.find((a) => a.id === artifactId);
			if (!artifact) return null;
			const resp: ArtifactContentResponse = {
				artifact,
				content:
					STATIC_DEMO_ARTIFACTS[artifactId] ??
					`# Demo Artifact: ${artifact.name}\n\nStatic preview for ${artifact.rel_path}.\n`,
				truncated: false
			};
			this.artifactContents = { ...this.artifactContents, [artifactId]: resp };
			return resp;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const resp = await factoryApi.getArtifactContent(artifactId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return null;
			this.artifactContents = { ...this.artifactContents, [artifactId]: resp };
			return resp;
		} catch (err) {
			if (gen !== this.modeGeneration) return null;
			this.showNotice('error', `Failed to load artifact ${artifactId}`, String(err));
			return null;
		}
	}

	async loadWorkflowCatalog(): Promise<void> {
		if (this.staticMode) {
			this.workflows = STATIC_DEMO_WORKFLOWS;
			this.workflowsLoaded = true;
			this.workflowsError = null;
			return;
		}
		const gen = this.modeGeneration;
		const catGen = ++this.catalogGeneration;
		const signal = this.modeAbortController?.signal;
		this.workflows = [];
		this.workflowsLoaded = false;
		this.workflowsError = null;
		try {
			const resp = await factoryApi.getWorkflows(DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration || catGen !== this.catalogGeneration) return;
			this.workflows = resp.workflows;
			this.workflowsLoaded = true;
		} catch (err) {
			if (gen !== this.modeGeneration || catGen !== this.catalogGeneration) return;
			this.workflows = [];
			this.workflowsLoaded = false;
			this.workflowsError = String(err);
		}
	}

	async searchMemory(query: string): Promise<MemoryDoc[]> {
		const trimmed = query.trim();
		if (this.staticMode) {
			if (!trimmed) return this.snapshot.memory_docs;
			const lower = trimmed.toLowerCase();
			return this.snapshot.memory_docs.filter(
				(d) =>
					d.title.toLowerCase().includes(lower) ||
					d.body.toLowerCase().includes(lower) ||
					d.rel_path.toLowerCase().includes(lower)
			);
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const resp = await factoryApi.searchMemory(trimmed, 20, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return [];
			return resp.results;
		} catch (err) {
			if (gen !== this.modeGeneration) return [];
			this.showNotice('error', 'Memory search failed', String(err));
			return this.snapshot.memory_docs;
		}
	}

	async applyMemory(payload: import('./generated').ApplyMemoryToProjectsRequest) {
		if (this.staticMode || this.snapshot.demo_mode || !this.connected) {
			throw new Error('Connect to a live daemon to apply memory.');
		}
		const gen = this.modeGeneration;
		const result = await factoryApi.applyMemory(payload, DEFAULT_API_BASE, this.modeAbortController?.signal);
		if (gen !== this.modeGeneration) return;
		await this.refreshState();
		if (gen === this.modeGeneration) return result;
	}

	async saveMemoryDoc(payload: import('./generated').UpsertMemoryDocRequest): Promise<{
		ok: boolean;
		doc?: import('./generated').MemoryDoc;
		error?: string;
	}> {
		if (this.staticMode) {
			return {
				ok: false,
				error: 'Creating or editing Factory Memory notes is disabled in Static Demo Mode.'
			};
		}
		if (!this.connected) {
			return { ok: false, error: 'Daemon is not connected.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.upsertMemoryDoc(payload, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice(
				'success',
				payload.overwrite ? 'Updated memory note' : 'Saved memory note',
				`${res.doc.rel_path} indexed in FTS5.`
			);
			return { ok: true, doc: res.doc };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to save memory note', error);
			return { ok: false, error };
		}
	}

	async deleteMemoryDoc(docId: string): Promise<{ ok: boolean; error?: string }> {
		if (this.staticMode) {
			return {
				ok: false,
				error: 'Deleting Factory Memory notes is disabled in Static Demo Mode.'
			};
		}
		if (!this.connected) {
			return { ok: false, error: 'Daemon is not connected.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.deleteMemoryDoc(docId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', 'Deleted memory note', `Removed ${res.rel_path}.`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to delete memory note', error);
			return { ok: false, error };
		}
	}

	async acceptMemoryProposal(proposalId: string): Promise<boolean> {
		if (this.staticMode) {
			const prop = this.snapshot.memory_proposals.find((p) => p.id === proposalId);
			if (prop && prop.status === 'pending') {
				prop.status = 'accepted';
				this.snapshot.memory_docs = [
					...this.snapshot.memory_docs,
					{
						id: `mem-demo-${prop.id}`,
						layer: prop.target_layer,
						source_kind: 'factory_repo',
						scope_id: prop.scope_id,
						rel_path: prop.target_path,
						title: prop.target_path,
						body: prop.diff_markdown,
						content_sha256: '0'.repeat(64),
						updated_at_ms: Date.now()
					}
				];
				this.showNotice('success', `Promoted ${prop.target_path} (Demo)`);
				return true;
			}
			return false;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.acceptMemoryProposal(proposalId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return false;
			await this.refreshState();
			if (gen !== this.modeGeneration) return false;
			this.showNotice('success', `Promoted memory proposal ${proposalId}`);
			return true;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', 'Failed to accept memory proposal', String(err));
			return false;
		}
	}

	async rejectMemoryProposal(proposalId: string): Promise<boolean> {
		if (this.staticMode) {
			const prop = this.snapshot.memory_proposals.find((p) => p.id === proposalId);
			if (prop && prop.status === 'pending') {
				prop.status = 'rejected';
				this.showNotice('info', `Rejected memory proposal ${proposalId} (Demo)`);
				return true;
			}
			return false;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.rejectMemoryProposal(proposalId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return false;
			await this.refreshState();
			if (gen !== this.modeGeneration) return false;
			this.showNotice('info', `Rejected memory proposal ${proposalId}`);
			return true;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', 'Failed to reject memory proposal', String(err));
			return false;
		}
	}

	async acknowledgeMemoryAwareness(eventId: string): Promise<boolean> {
		if (!this.canMutate) return false;
		if (this.staticMode) {
			const ev = this.snapshot.memory_awareness_events.find((e) => e.id === eventId);
			if (!ev) return false;
			if (ev.status !== 'indexed') {
				this.showNotice('warn', `Cannot acknowledge awareness event in status ${ev.status} (Demo)`);
				return false;
			}
			// Match SQLite COALESCE idempotency: preserve original acknowledged_at_ms if already set.
			if (ev.acknowledged_at_ms === null) {
				ev.acknowledged_at_ms = Date.now();
			}
			this.showNotice('success', `Acknowledged memory update ${ev.rel_path} (Demo)`);
			return true;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.acknowledgeMemoryAwareness(eventId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return false;
			await this.refreshState();
			if (gen !== this.modeGeneration) return false;
			this.showNotice('success', `Acknowledged awareness event ${eventId}`);
			return true;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', 'Failed to acknowledge awareness event', String(err));
			return false;
		}
	}

	async revertMemoryAwareness(eventId: string): Promise<boolean> {
		if (!this.canMutate) return false;
		if (this.staticMode) {
			const ev = this.snapshot.memory_awareness_events.find((e) => e.id === eventId);
			if (!ev) return false;
			if (ev.status !== 'indexed') {
				this.showNotice('warn', `Cannot revert awareness event in status ${ev.status} (Demo)`);
				return false;
			}
			ev.status = 'reverted';
			ev.reverted_at_ms = Date.now();
			ev.revert_commit_sha = 'rev0demo1234';
			this.showNotice('info', `Reverted memory update ${ev.rel_path} (Demo)`);
			return true;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const resp = await factoryApi.revertMemoryAwareness(eventId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return false;
			await this.refreshState();
			if (gen !== this.modeGeneration) return false;
			if (resp.event.status === 'reverted') {
				this.showNotice('info', `Reverted awareness event ${eventId}`);
				return true;
			}
			if (resp.event.status === 'revert_conflict') {
				this.showNotice(
					'warn',
					`Revert conflict on ${resp.event.rel_path}`,
					'The target memory block changed since promotion and requires manual resolution.'
				);
				return false;
			}
			this.showNotice(
				'warn',
				`Awareness revert did not complete (${resp.event.status})`,
				`Event ${eventId} is currently in status ${resp.event.status}.`
			);
			return false;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', 'Failed to revert awareness event', String(err));
			return false;
		}
	}

	async createPersona(persona: ResolvedPersona): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before creating personas.' };
		}
		if (this.staticMode) {
			if (this.snapshot.personas.some((p) => p.id === persona.id)) {
				const error = `persona \`${persona.id}\` already exists`;
				this.showNotice('error', 'Create persona failed', error);
				return { ok: false, error };
			}
			this.snapshot.personas = [...this.snapshot.personas, deepClonePlain(persona)].sort((a, b) =>
				a.id.localeCompare(b.id)
			);
			this.showNotice('success', `Created persona ${persona.name} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.createPersona(persona, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Created persona ${persona.name}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to create persona', error);
			return { ok: false, error };
		}
	}

	async updatePersona(
		personaId: string,
		persona: ResolvedPersona
	): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before updating personas.' };
		}
		if (this.staticMode) {
			const idx = this.snapshot.personas.findIndex((p) => p.id === personaId);
			if (idx === -1) {
				const error = `persona \`${personaId}\` not found`;
				this.showNotice('error', 'Update persona failed', error);
				return { ok: false, error };
			}
			const next = [...this.snapshot.personas];
			next[idx] = deepClonePlain(persona);
			this.snapshot.personas = next;
			this.showNotice('success', `Updated persona ${persona.name} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.updatePersona(personaId, persona, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Updated persona ${persona.name}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to update persona', error);
			return { ok: false, error };
		}
	}

	async deletePersona(personaId: string): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before deleting personas.' };
		}
		if (this.staticMode) {
			if (isBuiltinPersonaId(personaId)) {
				const error = `built-in persona \`${personaId}\` is required by core workflows and cannot be deleted`;
				this.showNotice('warn', 'Cannot delete built-in persona', error);
				return { ok: false, error };
			}
			const refs = this.snapshot.stage_attempts.filter((a) => a.persona_id === personaId).length;
			if (refs > 0) {
				const error = `persona \`${personaId}\` is referenced by ${refs} stage attempt(s) and cannot be deleted`;
				this.showNotice('warn', 'Cannot delete active persona', error);
				return { ok: false, error };
			}
			const before = this.snapshot.personas.length;
			this.snapshot.personas = this.snapshot.personas.filter((p) => p.id !== personaId);
			if (this.snapshot.personas.length === before) {
				const error = `persona \`${personaId}\` not found`;
				this.showNotice('error', 'Delete persona failed', error);
				return { ok: false, error };
			}
			this.showNotice('info', `Deleted persona ${personaId} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.deletePersona(personaId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('info', `Deleted persona ${personaId}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to delete persona', error);
			return { ok: false, error };
		}
	}

	// ---- Multi-Harness Profiles, Model Catalog & Node Harness Bindings ----

	async loadHarnessModels(harnessId: string): Promise<HarnessCatalogSnapshot | null> {
		if (!harnessId) return null;
		if (this.staticMode) {
			const existing = this.harnessCatalogs[harnessId] ?? STATIC_DEMO_HARNESS_CATALOGS[harnessId];
			if (existing) {
				const cloned = deepClonePlain(existing);
				this.harnessCatalogs = { ...this.harnessCatalogs, [harnessId]: cloned };
				return cloned;
			}
			const empty: HarnessCatalogSnapshot = {
				harness_id: harnessId,
				agent_dir: `~/.aifragments-factory/harnesses/${harnessId}/agent`,
				models_json_exists: false,
				models_store_exists: false,
				last_modified_ms: null,
				models: [],
				warnings: ['Demo mode: no models configured for this custom profile yet.']
			};
			this.harnessCatalogs = { ...this.harnessCatalogs, [harnessId]: empty };
			return empty;
		}
		const gen = this.modeGeneration;
		const reqSeq = (this.harnessCatalogReadSeq.get(harnessId) ?? 0) + 1;
		this.harnessCatalogReadSeq.set(harnessId, reqSeq);
		const startMutSeq = this.harnessCatalogMutationSeq.get(harnessId) ?? 0;
		const signal = this.modeAbortController?.signal;
		try {
			const cat = await factoryApi.getHarnessModels(harnessId, DEFAULT_API_BASE, signal);
			if (
				gen !== this.modeGeneration ||
				this.harnessCatalogReadSeq.get(harnessId) !== reqSeq ||
				(this.harnessCatalogMutationSeq.get(harnessId) ?? 0) !== startMutSeq ||
				!(this.snapshot.harness_profiles ?? []).some((h) => h.id === harnessId)
			) {
				return null;
			}
			this.harnessCatalogs = { ...this.harnessCatalogs, [harnessId]: cat };
			return cat;
		} catch (err) {
			if (
				gen !== this.modeGeneration ||
				this.harnessCatalogReadSeq.get(harnessId) !== reqSeq ||
				(this.harnessCatalogMutationSeq.get(harnessId) ?? 0) !== startMutSeq
			) {
				return null;
			}
			this.showNotice('error', `Failed to load models for ${harnessId}`, String(err));
			return null;
		}
	}

	async loadAllHarnessCatalogs(): Promise<void> {
		const profiles = this.snapshot.harness_profiles ?? [];
		await Promise.all(profiles.map((p) => this.loadHarnessModels(p.id)));
	}

	async createHarness(profile: HarnessProfile): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before creating harness profiles.' };
		}
		if (this.staticMode) {
			if ((this.snapshot.harness_profiles ?? []).some((h) => h.id === profile.id)) {
				const error = `harness profile \`${profile.id}\` already exists`;
				this.showNotice('error', 'Create harness failed', error);
				return { ok: false, error };
			}
			this.snapshot.harness_profiles = [
				...(this.snapshot.harness_profiles ?? []),
				deepClonePlain(profile)
			].sort((a, b) => a.id.localeCompare(b.id));
			this.showNotice('success', `Created harness ${profile.name} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.createHarness(profile, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			await this.loadHarnessModels(profile.id);
			this.showNotice('success', `Created harness ${profile.name}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to create harness', error);
			return { ok: false, error };
		}
	}

	async updateHarness(
		harnessId: string,
		profile: HarnessProfile
	): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before updating harness profiles.' };
		}
		if (this.mutatingHarnessIds[harnessId] === true) {
			return {
				ok: false,
				error: `Another update for harness \`${harnessId}\` is already in progress.`
			};
		}
		if (this.staticMode) {
			const list = [...(this.snapshot.harness_profiles ?? [])];
			const idx = list.findIndex((h) => h.id === harnessId);
			if (idx === -1) {
				const error = `harness profile \`${harnessId}\` not found`;
				this.showNotice('error', 'Update harness failed', error);
				return { ok: false, error };
			}
			list[idx] = deepClonePlain(profile);
			this.snapshot.harness_profiles = list;
			this.showNotice('success', `Updated harness ${profile.name} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		this.mutatingHarnessIds = { ...this.mutatingHarnessIds, [harnessId]: true };
		try {
			await factoryApi.updateHarness(harnessId, profile, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			await this.loadHarnessModels(harnessId);
			this.showNotice('success', `Updated harness ${profile.name}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to update harness', error);
			return { ok: false, error };
		} finally {
			if (gen === this.modeGeneration) {
				const next = { ...this.mutatingHarnessIds };
				delete next[harnessId];
				this.mutatingHarnessIds = next;
			}
		}
	}

	async deleteHarness(harnessId: string): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before deleting harness profiles.' };
		}
		if (this.staticMode) {
			if (harnessId === 'pi-plain') {
				const error = 'built-in harness `pi-plain` cannot be deleted';
				this.showNotice('warn', 'Cannot delete built-in harness', error);
				return { ok: false, error };
			}
			if (this.snapshot.default_harness_id === harnessId) {
				const error = `harness \`${harnessId}\` is currently the Global Factory Default (switch the default first)`;
				this.showNotice('warn', 'Cannot delete Global Default harness', error);
				return { ok: false, error };
			}
			const refProjects = this.snapshot.projects
				.filter((p) => p.default_harness_id === harnessId)
				.map((p) => p.id);
			if (refProjects.length > 0) {
				const error = `harness \`${harnessId}\` is set as default harness on project(s): ${refProjects.join(', ')}`;
				this.showNotice('warn', 'Harness still in use', error);
				return { ok: false, error };
			}
			this.snapshot.harness_profiles = (this.snapshot.harness_profiles ?? []).filter(
				(h) => h.id !== harnessId
			);
			this.showNotice('info', `Deleted harness ${harnessId} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.deleteHarness(harnessId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('info', `Deleted harness ${harnessId}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to delete harness', error);
			return { ok: false, error };
		}
	}

	async importHarnessYaml(
		yaml: string,
		overwrite: boolean
	): Promise<{ ok: boolean; harness?: HarnessProfile; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before importing harness profiles.' };
		}
		if (this.staticMode) {
			const error = 'YAML import requires a live daemon connection.';
			this.showNotice('warn', 'Demo Mode', error);
			return { ok: false, error };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.importHarness({ yaml, overwrite }, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			await this.loadHarnessModels(res.harness.id);
			this.showNotice('success', `Imported harness ${res.harness.name}`);
			return { ok: true, harness: res.harness };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to import harness', error);
			return { ok: false, error };
		}
	}

	async refreshHarnessCatalog(
		harnessId: string,
		payload: RefreshHarnessCatalogRequest
	): Promise<RefreshHarnessCatalogResponse | null> {
		if (this.staticMode) {
			const cat =
				this.harnessCatalogs[harnessId] ??
				STATIC_DEMO_HARNESS_CATALOGS[harnessId] ?? {
					harness_id: harnessId,
					agent_dir: `~/.aifragments-factory/harnesses/${harnessId}/agent`,
					models_json_exists: false,
					models_store_exists: false,
					last_modified_ms: Date.now(),
					models: [],
					warnings: []
				};
			this.showNotice('info', `Catalog refresh ${payload.dry_run ? '(dry-run) ' : ''}(Demo)`);
			return {
				ok: true,
				harness_id: harnessId,
				dry_run: payload.dry_run,
				changed: false,
				exit_code: 0,
				added: [],
				removed: [],
				notices: ['Simulated catalog refresh in Static Demo Mode.'],
				stdout: '',
				stderr: '',
				catalog: cat
			};
		}
		const gen = this.modeGeneration;
		const mutSeq = (this.harnessCatalogMutationSeq.get(harnessId) ?? 0) + 1;
		this.harnessCatalogMutationSeq.set(harnessId, mutSeq);
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.refreshHarnessCatalog(
				harnessId,
				payload,
				DEFAULT_API_BASE,
				signal
			);
			if (
				gen !== this.modeGeneration ||
				this.harnessCatalogMutationSeq.get(harnessId) !== mutSeq ||
				!(this.snapshot.harness_profiles ?? []).some((h) => h.id === harnessId)
			) {
				return null;
			}
			// Supersede any concurrent GET that started while this refresh was in flight!
			this.harnessCatalogReadSeq.set(
				harnessId,
				(this.harnessCatalogReadSeq.get(harnessId) ?? 0) + 1
			);
			this.harnessCatalogs = { ...this.harnessCatalogs, [harnessId]: res.catalog };
			if (res.ok) {
				this.showNotice(
					'success',
					payload.dry_run
						? `Catalog refresh preview for ${harnessId}`
						: `Refreshed catalog for ${harnessId}`,
					`${res.catalog.models.length} model(s) discovered`
				);
			} else {
				this.showNotice('warn', `Catalog refresh exited with code ${res.exit_code}`, res.stderr);
			}
			return res;
		} catch (err) {
			if (gen !== this.modeGeneration) return null;
			this.showNotice('error', `Failed to refresh catalog for ${harnessId}`, String(err));
			return null;
		}
	}

	async copyHostCatalog(harnessId: string): Promise<CopyHostCatalogResponse | null> {
		if (this.staticMode) {
			const cat =
				this.harnessCatalogs['pi-plain'] ?? STATIC_DEMO_HARNESS_CATALOGS['pi-plain'];
			const copy: HarnessCatalogSnapshot = { ...deepClonePlain(cat), harness_id: harnessId };
			this.harnessCatalogs = { ...this.harnessCatalogs, [harnessId]: copy };
			this.showNotice('success', `Copied host models.json into ${harnessId} (Demo)`);
			return {
				ok: true,
				harness_id: harnessId,
				copied_files: ['models.json'],
				catalog: copy
			};
		}
		const gen = this.modeGeneration;
		const mutSeq = (this.harnessCatalogMutationSeq.get(harnessId) ?? 0) + 1;
		this.harnessCatalogMutationSeq.set(harnessId, mutSeq);
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.copyHostCatalog(harnessId, DEFAULT_API_BASE, signal);
			if (
				gen !== this.modeGeneration ||
				this.harnessCatalogMutationSeq.get(harnessId) !== mutSeq ||
				!(this.snapshot.harness_profiles ?? []).some((h) => h.id === harnessId)
			) {
				return null;
			}
			this.harnessCatalogReadSeq.set(
				harnessId,
				(this.harnessCatalogReadSeq.get(harnessId) ?? 0) + 1
			);
			this.harnessCatalogs = { ...this.harnessCatalogs, [harnessId]: res.catalog };
			this.showNotice(
				'success',
				`Copied host models.json into ${harnessId}`,
				`${res.catalog.models.length} model(s) available`
			);
			return res;
		} catch (err) {
			if (gen !== this.modeGeneration) return null;
			this.showNotice('error', `Failed to copy host catalog into ${harnessId}`, String(err));
			return null;
		}
	}

	/** Phase D2 #10: Manually hide or unhide a PR in the `/prs` registry. */
	async hidePr(prId: string, hidden: boolean): Promise<boolean> {
		if (this.staticMode) {
			const pr = (this.snapshot.change_repo_prs ?? []).find((p) => p.id === prId);
			if (!pr) return false;
			pr.hidden_at_ms = hidden ? Date.now() : null;
			this.showNotice('info', hidden ? 'PR hidden (Demo)' : 'PR restored (Demo)');
			return true;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.hidePr(prId, { hidden }, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return false;
			await this.refreshState();
			this.showNotice('info', hidden ? 'PR hidden from default view' : 'PR restored');
			return true;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', err instanceof Error ? err.message : String(err));
			return false;
		}
	}

	/** Phase D2 #12: Poll open PRs & active external waits for one Run in place (`POST /api/runs/{id}/poll-pr`). */
	async pollRunPrs(runId: string): Promise<boolean> {
		if (this.staticMode) {
			this.showNotice('info', 'PR poll complete (Demo)');
			return true;
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const resp = await factoryApi.pollRunPrs(runId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return false;
			await this.refreshState();
			if (resp.errors.length > 0) {
				this.showNotice('error', `PR poll completed with errors: ${resp.errors.join('; ')}`);
				return false;
			}
			this.showNotice(
				'success',
				resp.advanced_runs > 0
					? `Polled ${resp.polled_count} PR(s) — Run advanced!`
					: `Polled ${resp.polled_count} PR(s) — up to date.`
			);
			return true;
		} catch (err) {
			if (gen !== this.modeGeneration) return false;
			this.showNotice('error', err instanceof Error ? err.message : String(err));
			return false;
		}
	}

	/** Phase D2: Update per-Node `work_root` / `projects_root` paths (`PUT /api/nodes/{id}/paths`). */
	async updateNodePaths(
		nodeId: string,
		workRoot: string | null,
		projectsRoot: string | null
	): Promise<{ ok: true } | { ok: false; error: string }> {
		if (this.staticMode) {
			const node = this.snapshot.nodes.find((n) => n.id === nodeId);
			if (!node) return { ok: false, error: `Node ${nodeId} not found.` };
			node.work_root = workRoot?.trim() ?? '';
			node.projects_root = projectsRoot?.trim() || null;
			this.showNotice('success', `Updated paths for node ${node.label} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.updateNodePaths(
				nodeId,
				{
					work_root: workRoot?.trim() || null,
					projects_root: projectsRoot?.trim() || null
				},
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) return { ok: false, error: 'mode switched' };
			await this.refreshState();
			this.showNotice('success', `Updated work/projects paths for node ${nodeId}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false, error: 'mode switched' };
			const msg = err instanceof Error ? err.message : String(err);
			this.showNotice('error', msg);
			return { ok: false, error: msg };
		}
	}

	/** Phase D3 #23: Mode-aware Project README fetch (browser-memory preview in Static Demo!). */
	async getProjectReadme(projectId: string): Promise<ProjectReadmeResponse> {
		if (this.staticMode) {
			const proj = this.snapshot.projects.find((p) => p.id === projectId);
			const repos = this.snapshot.repositories.filter((r) => r.project_id === projectId);
			return {
				project_id: projectId,
				project_name: proj?.name ?? projectId,
				readmes: repos.map((r) => ({
					repo_id: r.id,
					repo_slug: r.slug,
					filename: 'README.md',
					content: `# ${proj?.name ?? projectId} (${r.slug})\n\nStatic Demo Mode README preview (no live daemon network call).\n\n- Default branch: \`${r.default_branch}\`\n- Arch role: \`${r.arch_role}\`\n`,
					truncated: false
				}))
			};
		}
		if (!this.connected) {
			throw new Error('Coordinator daemon is disconnected — reconnect to read project README.');
		}
		return factoryApi.getProjectReadme(
			projectId,
			DEFAULT_API_BASE,
			this.modeAbortController?.signal
		);
	}

	/** Phase D3 #21 & #22: Mode-aware non-destructive scratch worktree launcher (no network in Static Demo!). */
	async launchProjectTestThis(
		projectId: string,
		req: TestThisRequest = {}
	): Promise<TestThisResponse> {
		if (this.staticMode) {
			const proj = this.snapshot.projects.find((p) => p.id === projectId);
			const repos = this.snapshot.repositories.filter(
				(r) => r.project_id === projectId && (!req.repo_id || r.id === req.repo_id)
			);
			const wr = this.snapshot.default_work_root || '~/.aifragments-factory/work';
			return {
				ok: true,
				project_id: projectId,
				entries: repos.map((r) => {
					const scratch = `${wr}/tmp/test-${proj?.slug ?? projectId}-${r.slug}-demo`;
					return {
						repo_id: r.id,
						repo_slug: r.slug,
						git_ref: req.git_ref?.trim() || r.default_branch,
						scratch_path: scratch,
						fish_cd_cmd: `cd '${scratch}'`,
						cleanup_cmd: '',
						fallback_note:
							'Static Demo preview — connect to a live factoryd to create a real scratch worktree.'
					};
				})
			};
		}
		if (!this.connected) {
			throw new Error(
				'Coordinator daemon is disconnected — reconnect to create a scratch worktree.'
			);
		}
		return factoryApi.launchProjectTestThis(
			projectId,
			req,
			DEFAULT_API_BASE,
			this.modeAbortController?.signal
		);
	}

	async updateNodeHarnesses(
		nodeId: string,
		providedHarnesses: string[]
	): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before updating nodes.' };
		}
		if (this.staticMode) {
			const list = [...this.snapshot.nodes];
			const idx = list.findIndex((n) => n.id === nodeId);
			if (idx === -1) return { ok: false, error: `node \`${nodeId}\` not found` };
			list[idx] = { ...list[idx], provided_harnesses: [...providedHarnesses] };
			this.snapshot.nodes = list;
			this.showNotice('success', `Updated harnesses on node ${nodeId} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.updateNodeHarnesses(nodeId, providedHarnesses, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Updated harnesses on node ${nodeId}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to update node harnesses', error);
			return { ok: false, error };
		}
	}

	async updateHarnessType(
		kind: HarnessKind,
		config: HarnessTypeConfig
	): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before updating harness type defaults.' };
		}
		if (this.staticMode) {
			const list = [...(this.snapshot.harness_types ?? [])];
			const idx = list.findIndex((t) => t.kind === kind);
			const next = deepClonePlain(config);
			if (idx >= 0) list[idx] = next;
			else list.push(next);
			this.snapshot.harness_types = list;
			this.showNotice('success', `Updated ${kind} type defaults (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.updateHarnessType(kind, config, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Updated ${kind} type defaults`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to update harness type defaults', error);
			return { ok: false, error };
		}
	}

	async setGlobalDefaultHarness(
		harnessId: string
	): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before changing default harness.' };
		}
		if (this.staticMode) {
			this.snapshot.default_harness_id = harnessId;
			this.showNotice('success', `Global Factory Default set to ${harnessId} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.setDefaultHarness(harnessId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			this.lastLiveSnapshotJson = null;
			this.snapshot.default_harness_id = res.default_harness_id;
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Global Factory Default set to ${res.default_harness_id}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to update default harness', error);
			return { ok: false, error };
		}
	}

	async saveNodeGroup(
		group: NodeGroup,
		isEdit: boolean
	): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) return { ok: false, error: 'Daemon not connected.' };
		if (this.staticMode) {
			const list = [...(this.snapshot.node_groups ?? [])];
			const idx = list.findIndex((g) => g.id === group.id);
			const next = deepClonePlain(group);
			if (idx >= 0) list[idx] = next;
			else list.push(next);
			this.snapshot.node_groups = list;
			this.showNotice('success', `Saved node group ${group.id} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			if (isEdit) {
				await factoryApi.updateNodeGroup(group.id, group, DEFAULT_API_BASE, signal);
			} else {
				await factoryApi.createNodeGroup(group, DEFAULT_API_BASE, signal);
			}
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Saved node group ${group.id}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to save node group', error);
			return { ok: false, error };
		}
	}

	async deleteNodeGroup(groupId: string): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) return { ok: false, error: 'Daemon not connected.' };
		if (this.staticMode) {
			this.snapshot.node_groups = (this.snapshot.node_groups ?? []).filter((g) => g.id !== groupId);
			this.showNotice('info', `Deleted node group ${groupId} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.deleteNodeGroup(groupId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('info', `Deleted node group ${groupId}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to delete node group', error);
			return { ok: false, error };
		}
	}

	async saveHarnessRule(
		rule: HarnessFallbackRule,
		isEdit: boolean
	): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) return { ok: false, error: 'Daemon not connected.' };
		if (this.staticMode) {
			const list = [...(this.snapshot.harness_fallback_rules ?? [])];
			const idx = list.findIndex((r) => r.id === rule.id);
			const next = deepClonePlain(rule);
			if (idx >= 0) list[idx] = next;
			else list.push(next);
			list.sort((a, b) => a.priority - b.priority || a.id.localeCompare(b.id));
			this.snapshot.harness_fallback_rules = list;
			this.showNotice('success', `Saved fallback rule ${rule.id} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			if (isEdit) {
				await factoryApi.updateHarnessRule(rule.id, rule, DEFAULT_API_BASE, signal);
			} else {
				await factoryApi.createHarnessRule(rule, DEFAULT_API_BASE, signal);
			}
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Saved fallback rule ${rule.id}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to save fallback rule', error);
			return { ok: false, error };
		}
	}

	async deleteHarnessRule(ruleId: string): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) return { ok: false, error: 'Daemon not connected.' };
		if (this.staticMode) {
			this.snapshot.harness_fallback_rules = (this.snapshot.harness_fallback_rules ?? []).filter(
				(r) => r.id !== ruleId
			);
			this.showNotice('info', `Deleted fallback rule ${ruleId} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.deleteHarnessRule(ruleId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('info', `Deleted fallback rule ${ruleId}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to delete fallback rule', error);
			return { ok: false, error };
		}
	}

	async updateProjectHarness(
		projectId: string,
		defaultHarnessId: string | null
	): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before updating project harness.' };
		}
		if (this.staticMode) {
			const list = [...this.snapshot.projects];
			const idx = list.findIndex((p) => p.id === projectId);
			if (idx === -1) return { ok: false, error: `project \`${projectId}\` not found` };
			list[idx] = { ...list[idx], default_harness_id: defaultHarnessId };
			this.snapshot.projects = list;
			this.showNotice('success', 'Updated project default harness (Demo)');
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.updateProjectHarness(projectId, defaultHarnessId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', 'Updated project default harness');
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to update project harness', error);
			return { ok: false, error };
		}
	}

	async updateProjectSettings(
		projectId: string,
		payload: UpdateProjectRequest
	): Promise<{ ok: boolean; project?: Project; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before updating project settings.' };
		}
		if (this.staticMode) {
			const list = [...this.snapshot.projects];
			const idx = list.findIndex((p) => p.id === projectId);
			if (idx === -1) return { ok: false, error: `project \`${projectId}\` not found` };
			const cur = { ...list[idx] };
			if (payload.name !== undefined) cur.name = payload.name.trim();
			if (payload.workflow_id !== undefined) cur.workflow_id = payload.workflow_id.trim();
			if (payload.memory_root !== undefined) cur.memory_root = payload.memory_root.trim();
			if (payload.memory_templates !== undefined) cur.memory_templates = [...payload.memory_templates];
			if (payload.trust_project_pi !== undefined) cur.trust_project_pi = payload.trust_project_pi;
			if (payload.trust_project_workflows !== undefined) {
				cur.trust_project_workflows = payload.trust_project_workflows;
			}
			if (payload.strict_arch_blocking !== undefined) {
				cur.strict_arch_blocking = payload.strict_arch_blocking;
			}
			if (payload.pr_auto_reply !== undefined) {
				cur.pr_auto_reply = payload.pr_auto_reply;
			}
			if (payload.default_harness_id !== undefined) {
				cur.default_harness_id = payload.default_harness_id;
			}
			if (payload.pr_plugin_id !== undefined) {
				cur.pr_plugin_id = payload.pr_plugin_id;
			}
			if (payload.workflow_param_defaults !== undefined) {
				cur.workflow_param_defaults = { ...payload.workflow_param_defaults };
			}
			list[idx] = cur;
			this.snapshot.projects = list;
			this.showNotice('success', `Saved settings for ${cur.name} (Demo)`);
			return { ok: true, project: cur };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.updateProjectSettings(
				projectId,
				payload,
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) return { ok: false };
			// Install the authoritative PUT response immediately so callers never reload stale
			// snapshot values if `refreshState()` is superseded or transiently fails!
			const list = [...this.snapshot.projects];
			const idx = list.findIndex((p) => p.id === res.project.id);
			if (idx !== -1) {
				list[idx] = res.project;
				this.lastLiveSnapshotJson = null;
				this.snapshot.projects = list;
			}
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Saved settings for ${res.project.name}`);
			return { ok: true, project: res.project };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to update project settings', error);
			return { ok: false, error };
		}
	}

	async deleteProject(projectId: string): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before deleting a project.' };
		}
		if (this.staticMode) {
			const proj = this.snapshot.projects.find((p) => p.id === projectId);
			if (!proj) return { ok: false, error: `project \`${projectId}\` not found` };
			const projReqIds = new Set(
				this.snapshot.requirements.filter((r) => r.project_id === projectId).map((r) => r.id)
			);
			const activeRuns = this.snapshot.runs.filter(
				(r) =>
					projReqIds.has(r.requirement_id) &&
					r.status !== 'completed' &&
					r.status !== 'failed' &&
					r.status !== 'cancelled'
			);
			if (activeRuns.length > 0) {
				const msg = `Cannot delete project while ${activeRuns.length} active run(s) remain; abort or complete them first.`;
				this.showNotice('error', 'Cannot delete active project (Demo)', msg);
				return { ok: false, error: msg };
			}
			const deletedRunIds = new Set(
				this.snapshot.runs.filter((r) => projReqIds.has(r.requirement_id)).map((r) => r.id)
			);
			const deletedAttemptIds = new Set(
				this.snapshot.stage_attempts
					.filter((a) => deletedRunIds.has(a.run_id))
					.map((a) => a.id)
			);
			const deletedRepos = this.snapshot.repositories.filter((r) => r.project_id === projectId);
			const deletedRepoIds = new Set(deletedRepos.map((r) => r.id));
			const survivingProjects = this.snapshot.projects.filter((p) => p.id !== projectId);
			const survivingRepos = this.snapshot.repositories.filter((r) => r.project_id !== projectId);
			const survivingProjectKeys = new Set(
				survivingProjects.flatMap((p) => [p.id, p.slug])
			);
			const survivingRepoKeys = new Set(
				survivingRepos.flatMap((r) => [r.id, r.slug])
			);

			this.snapshot.projects = survivingProjects;
			this.snapshot.repositories = survivingRepos;
			this.snapshot.requirements = this.snapshot.requirements.filter(
				(r) => r.project_id !== projectId
			);
			this.snapshot.runs = this.snapshot.runs.filter((r) => !deletedRunIds.has(r.id));
			this.snapshot.plans = this.snapshot.plans.filter((p) => !deletedRunIds.has(p.run_id));
			this.snapshot.changes = this.snapshot.changes.filter((c) => !deletedRunIds.has(c.run_id));
			this.snapshot.change_repo_prs = this.snapshot.change_repo_prs.filter(
				(p) => !deletedRunIds.has(p.run_id) && !deletedRepoIds.has(p.repo_id)
			);
			this.snapshot.stage_attempts = this.snapshot.stage_attempts.filter(
				(a) => !deletedRunIds.has(a.run_id)
			);
			this.snapshot.artifacts = this.snapshot.artifacts.filter(
				(a) => !deletedAttemptIds.has(a.attempt_id)
			);
			this.snapshot.gates = this.snapshot.gates.filter((g) => !deletedRunIds.has(g.run_id));
			this.snapshot.external_waits = this.snapshot.external_waits.filter(
				(w) => !deletedRunIds.has(w.run_id)
			);
			this.snapshot.telemetry_summaries = this.snapshot.telemetry_summaries.filter(
				(t) => !deletedRunIds.has(t.run_id)
			);
			this.snapshot.memory_proposals = this.snapshot.memory_proposals.filter(
				(m) => !deletedRunIds.has(m.run_id)
			);
			this.snapshot.memory_awareness_events = this.snapshot.memory_awareness_events.filter(
				(e) => !deletedRunIds.has(e.run_id)
			);
			this.snapshot.run_comments = this.snapshot.run_comments.filter(
				(c) => !deletedRunIds.has(c.run_id) && !projReqIds.has(c.requirement_id)
			);
			this.snapshot.memory_docs = this.snapshot.memory_docs.filter((doc) => {
				if (doc.layer === 'task') {
					if (projReqIds.has(doc.scope_id) || deletedRunIds.has(doc.scope_id)) return false;
				}
				if (doc.layer === 'project') {
					if (doc.scope_id === projectId) return false;
					if (doc.scope_id === proj.slug && !survivingProjectKeys.has(proj.slug)) return false;
				}
				if (doc.layer === 'repository') {
					if (deletedRepoIds.has(doc.scope_id)) return false;
					for (const r of deletedRepos) {
						if (doc.scope_id === `${proj.slug}/${r.slug}`) return false;
						if (doc.scope_id === r.slug && !survivingRepoKeys.has(r.slug)) return false;
					}
				}
				return true;
			});
			const nextRunEvents: Record<string, HarnessEvent[]> = {};
			for (const [rid, evs] of Object.entries(this.runEvents)) {
				if (!deletedRunIds.has(rid)) {
					nextRunEvents[rid] = evs;
				}
			}
			this.runEvents = nextRunEvents;
			this.snapshot.feedback_items = this.snapshot.feedback_items.map((f) => ({
				...f,
				project_id: f.project_id === projectId ? null : f.project_id,
				run_id: f.run_id && deletedRunIds.has(f.run_id) ? null : f.run_id
			}));
			this.showNotice('success', `Deleted project ${proj.name} (Demo)`);
			return { ok: true };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.deleteProject(projectId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice(
				'success',
				'Project deleted',
				`Removed ${res.deleted_repositories} repo(s), ${res.deleted_requirements} requirement(s), and ${res.deleted_runs} run(s) from Factory (source git repos on disk untouched).`
			);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const msg = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to delete project', msg);
			return { ok: false, error: msg };
		}
	}

	async updateRepositorySettings(
		projectId: string,
		repoId: string,
		payload: UpdateRepositorySettingsRequest
	): Promise<{ ok: boolean; repository?: Repository; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before updating repository settings.' };
		}
		if (this.staticMode) {
			const list = [...this.snapshot.repositories];
			const idx = list.findIndex((r) => r.id === repoId && r.project_id === projectId);
			if (idx === -1) return { ok: false, error: `repository \`${repoId}\` not found` };
			const cur = { ...list[idx] };
			if (payload.default_branch !== undefined) cur.default_branch = payload.default_branch.trim();
			if (payload.arch_role !== undefined) cur.arch_role = payload.arch_role.trim();
			if (payload.in_repo_memory_paths !== undefined) {
				cur.in_repo_memory_paths = [...payload.in_repo_memory_paths];
			}
			if (payload.approval_policy !== undefined) {
				cur.approval_policy = payload.approval_policy;
			}
			if (payload.delivery_mode !== undefined) {
				cur.delivery_mode = payload.delivery_mode;
			}
			if (payload.pr_plugin_id !== undefined) {
				cur.pr_plugin_id = payload.pr_plugin_id;
			}
			list[idx] = cur;
			this.snapshot.repositories = list;
			this.showNotice('success', `Saved repository ${cur.slug} (Demo)`);
			return { ok: true, repository: cur };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.updateRepositorySettings(
				projectId,
				repoId,
				payload,
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) return { ok: false };
			const list = [...this.snapshot.repositories];
			const idx = list.findIndex(
				(r) => r.id === res.repository.id && r.project_id === res.repository.project_id
			);
			if (idx !== -1) {
				list[idx] = res.repository;
				this.lastLiveSnapshotJson = null;
				this.snapshot.repositories = list;
			}
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Saved repository ${res.repository.slug}`);
			return { ok: true, repository: res.repository };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to update repository settings', error);
			return { ok: false, error };
		}
	}

	async createProject(payload: import('./generated').CreateProjectRequest): Promise<{
		ok: boolean;
		project?: import('./generated').Project;
		error?: string;
	}> {
		if (this.staticMode || !this.canMutate) {
			return { ok: false, error: 'Creating projects is disabled in Demo Mode or offline.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.createProject(payload, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice(
				'success',
				`Created project ${res.project.name}`,
				`${res.repositories.length} repo(s) registered.`
			);
			return { ok: true, project: res.project };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', `Failed to create project ${payload.name}`, error);
			return { ok: false, error };
		}
	}

	async listPluginRepos(
		pluginId: string,
		query = '',
		limit = 25,
		callerSignal?: AbortSignal
	): Promise<{
		ok: boolean;
		result?: import('./generated').PluginReposListResponse;
		error?: string;
	}> {
		if (this.staticMode) {
			return {
				ok: false,
				error: 'Live remote repository lookup is disabled in Static Demo Mode.'
			};
		}
		if (!this.connected) {
			return { ok: false, error: 'Daemon is not connected.' };
		}
		const gen = this.modeGeneration;
		const modeSignal = this.modeAbortController?.signal;
		const combinedSignal =
			callerSignal && modeSignal && typeof AbortSignal.any === 'function'
				? AbortSignal.any([callerSignal, modeSignal])
				: (callerSignal ?? modeSignal);
		try {
			const res = await factoryApi.listPluginRepos(
				pluginId,
				query,
				limit,
				DEFAULT_API_BASE,
				combinedSignal
			);
			if (gen !== this.modeGeneration || callerSignal?.aborted) return { ok: false };
			return { ok: true, result: res };
		} catch (err) {
			if (gen !== this.modeGeneration || callerSignal?.aborted) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			return { ok: false, error };
		}
	}

	async testPlugin(
		pluginId: string,
		opts?: { silent?: boolean }
	): Promise<{
		ok: boolean;
		result?: import('./generated').PluginHealthTestResponse;
		error?: string;
	}> {
		if (this.staticMode) {
			return {
				ok: false,
				error: 'Live plugin health checks are disabled in Static Demo Mode.'
			};
		}
		if (!this.connected) {
			return { ok: false, error: 'Daemon is not connected.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.testPlugin(pluginId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			if (!opts?.silent) {
				if (res.ok) {
					this.showNotice('success', `Plugin ${pluginId} healthy`, `${res.message} (${res.latency_ms}ms)`);
				} else {
					this.showNotice('error', `Plugin ${pluginId} check failed`, res.message);
				}
			}
			return { ok: res.ok, result: res };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			if (!opts?.silent) {
				this.showNotice('error', `Failed to test plugin ${pluginId}`, error);
			}
			return { ok: false, error };
		}
	}

	async savePluginProfile(
		isEdit: boolean,
		payload: import('./generated').UpsertPluginProfileRequest
	): Promise<{
		ok: boolean;
		profile?: import('./generated').PluginProfileSummary;
		error?: string;
	}> {
		if (this.staticMode) {
			return {
				ok: false,
				error: 'Managing declarative plugin profiles is disabled in Static Demo Mode.'
			};
		}
		if (!this.connected) {
			return { ok: false, error: 'Daemon is not connected.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = isEdit
				? await factoryApi.updatePluginProfile(payload.id, payload, DEFAULT_API_BASE, signal)
				: await factoryApi.createPluginProfile(payload, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice(
				'success',
				isEdit ? `Updated plugin ${payload.id}` : `Created plugin ${payload.id}`,
				'Saved to ~/.aifragments-factory/plugins/ and reloaded live.'
			);
			return { ok: true, profile: res.profile };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', `Failed to save plugin ${payload.id}`, error);
			return { ok: false, error };
		}
	}

	async deletePluginProfile(pluginId: string): Promise<{ ok: boolean; error?: string }> {
		if (this.staticMode) {
			return {
				ok: false,
				error: 'Deleting declarative plugin profiles is disabled in Static Demo Mode.'
			};
		}
		if (!this.connected) {
			return { ok: false, error: 'Daemon is not connected.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.deletePluginProfile(pluginId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', `Deleted plugin profile ${pluginId}`);
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', `Failed to delete plugin ${pluginId}`, error);
			return { ok: false, error };
		}
	}

	async interveneRun(
		runId: string,
		action: InterveneAction,
		note?: string
	): Promise<{ ok: boolean; response?: InterveneRunResponse; error?: string }> {
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before intervening on a Run.' };
		}
		if (this.staticMode) {
			return { ok: false, error: 'Operator intervention is disabled in Static Demo Mode.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.interveneRun(
				runId,
				{ action, note: note?.trim() ? note.trim() : undefined },
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) return { ok: false };
			await this.refreshState();
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice('success', res.message);
			return { ok: true, response: res };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Intervention action failed', error);
			return { ok: false, error };
		}
	}

	async loadHarnessTests(): Promise<HarnessTestSession[]> {
		if (this.staticMode) {
			return this.harnessTests;
		}
		const gen = this.modeGeneration;
		const readSeq = ++this.harnessTestReadSeq;
		const mutSeq = this.harnessTestMutationSeq;
		const signal = this.modeAbortController?.signal;
		this.harnessTestsLoading = true;
		try {
			const sessions = await factoryApi.listHarnessTests(DEFAULT_API_BASE, signal);
			if (
				gen !== this.modeGeneration ||
				readSeq !== this.harnessTestReadSeq ||
				mutSeq !== this.harnessTestMutationSeq
			) {
				return this.harnessTests;
			}
			this.harnessTests = sessions;
			return sessions;
		} catch {
			return this.harnessTests;
		} finally {
			if (gen === this.modeGeneration && readSeq === this.harnessTestReadSeq) {
				this.harnessTestsLoading = false;
			}
		}
	}

	async startHarnessTest(
		payload: StartHarnessTestRequest
	): Promise<{ ok: boolean; session?: HarnessTestSession; warning?: string | null; error?: string }> {
		if (this.staticMode || this.snapshot.demo_mode) {
			const error =
				'Live harness tests require a live factoryd instance (restart without --demo).';
			this.showNotice('warn', 'Live harness test unavailable in demo mode', error);
			return { ok: false, error };
		}
		if (!this.canMutate) {
			return { ok: false, error: 'Wait for daemon connection before starting a harness test.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.startHarnessTest(payload, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			this.harnessTestMutationSeq += 1;
			this.harnessTestReadSeq += 1;
			this.harnessTestsLoading = false;
			// Never let a delayed Start response resurrect a session already known to be Stopped!
			const existing = this.harnessTests.find((s) => s.id === res.session.id);
			if (!existing || existing.status !== 'stopped') {
				this.harnessTests = [
					res.session,
					...this.harnessTests.filter((s) => s.id !== res.session.id)
				];
			}
			if (res.warning) {
				this.showNotice(
					'warn',
					`Started harness test (${res.session.harness_id}) with warning`,
					res.warning,
					res.session.manual_focus_command
				);
			} else {
				this.showNotice(
					'success',
					`Started harness test (${res.session.harness_id})`,
					`Persona ${res.session.persona_name} on ${res.session.node_id}.`,
					res.session.manual_focus_command
				);
			}
			return { ok: true, session: res.session, warning: res.warning ?? null };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to start harness test', error);
			return { ok: false, error };
		}
	}

	async handbackHarnessTest(
		testId: string,
		note?: string
	): Promise<{ ok: boolean; error?: string }> {
		if (!this.canMutate || this.staticMode) {
			return { ok: false, error: 'Daemon not connected.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			await factoryApi.handbackHarnessTest(testId, note, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			this.showNotice(
				'info',
				'Sent handback to Pi bridge',
				'Takeover lease release queued; you can now Stop & Clean Up once cleared.'
			);
			void this.loadHarnessTests();
			return { ok: true };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to hand back harness test', error);
			return { ok: false, error };
		}
	}

	async focusHarnessTestRex(
		testId: string,
		opts?: { suppressSuccessNotice?: boolean }
	): Promise<FocusOutcome | null> {
		const session = this.harnessTests.find((s) => s.id === testId);
		if (this.staticMode || this.snapshot.demo_mode) {
			const cmd = session?.manual_focus_command ?? 'rex ls';
			this.showNotice(
				'info',
				'Demo mode: Rex focus hint',
				'In live mode this switches your connected Rex.app client straight to the harness test pane.',
				cmd
			);
			return { outcome: 'manual_hint', reason: 'Demo mode', cli_command: cmd };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const outcome = await factoryApi.focusHarnessTestRex(
				testId,
				undefined,
				DEFAULT_API_BASE,
				signal
			);
			if (gen !== this.modeGeneration) return null;
			if (outcome.outcome === 'focused') {
				if (!opts?.suppressSuccessNotice) {
					this.showNotice(
						'success',
						'Switched Rex to harness test pane',
						`Client: ${outcome.client_id}`
					);
				}
			} else if (outcome.outcome === 'manual_hint') {
				this.showNotice('warn', 'Rex focus manual hint', outcome.reason, outcome.cli_command);
			} else {
				this.showNotice('info', 'Attach command', undefined, outcome.cli_command);
			}
			return outcome;
		} catch (err) {
			if (gen !== this.modeGeneration) return null;
			this.showNotice('error', 'Failed to switch Rex pane', String(err));
			return null;
		}
	}

	async stopHarnessTest(
		testId: string
	): Promise<{ ok: boolean; session?: HarnessTestSession; error?: string }> {
		if (!this.canMutate || this.staticMode) {
			return { ok: false, error: 'Daemon not connected.' };
		}
		const gen = this.modeGeneration;
		const signal = this.modeAbortController?.signal;
		try {
			const res = await factoryApi.stopHarnessTest(testId, DEFAULT_API_BASE, signal);
			if (gen !== this.modeGeneration) return { ok: false };
			this.harnessTestMutationSeq += 1;
			this.harnessTestReadSeq += 1;
			this.harnessTestsLoading = false;
			const exists = this.harnessTests.some((s) => s.id === testId);
			this.harnessTests = exists
				? this.harnessTests.map((s) => (s.id === testId ? res.session : s))
				: [res.session, ...this.harnessTests];
			this.showNotice('info', `Stopped harness test (${res.session.harness_id})`, 'Rex pane killed and scratch files cleaned up.');
			return { ok: true, session: res.session };
		} catch (err) {
			if (gen !== this.modeGeneration) return { ok: false };
			const error = err instanceof Error ? err.message : String(err);
			this.showNotice('error', 'Failed to stop harness test', error);
			return { ok: false, error };
		}
	}
}

export const missionStore = new FactoryMissionStore();
