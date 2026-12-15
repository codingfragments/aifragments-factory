import { DEFAULT_API_BASE, factoryApi, type LaunchStagePayload } from './api';
import { formatFeedbackMarkdown } from './board';
import { createStaticDemoSnapshot, STATIC_DEMO_EVENTS } from './demo-snapshot';
import type {
	FactorySnapshot,
	FeedbackItem,
	FeedbackKind,
	FeedbackStatus,
	FocusOutcome,
	HarnessEvent,
	JsonValue
} from './generated';

export interface ToastNotice {
	id: number;
	tone: 'info' | 'success' | 'warn' | 'error';
	title: string;
	detail?: string;
	copyText?: string;
}

class FactoryMissionStore {
	snapshot = $state<FactorySnapshot>(createStaticDemoSnapshot());
	staticMode = $state<boolean>(false);
	connected = $state<boolean>(false);
	loading = $state<boolean>(false);
	lastError = $state<string | null>(null);
	runEvents = $state<Record<string, HarnessEvent[]>>({ ...STATIC_DEMO_EVENTS });
	notice = $state<ToastNotice | null>(null);

	private sse: EventSource | null = null;
	private noticeCounter = 1;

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

	async init(forceStatic = false): Promise<void> {
		if (forceStatic) {
			this.enableStaticDemoMode();
			return;
		}
		await this.connectLive();
	}

	enableStaticDemoMode(): void {
		this.disconnectSse();
		this.staticMode = true;
		this.connected = false;
		this.lastError = null;
		this.snapshot = createStaticDemoSnapshot();
		this.runEvents = structuredClone(STATIC_DEMO_EVENTS);
		this.showNotice(
			'info',
			'Static Demo Mode active',
			'Running locally against deterministic fixtures (no factoryd required).'
		);
	}

	async connectLive(): Promise<void> {
		this.staticMode = false;
		this.loading = true;
		this.lastError = null;
		try {
			this.snapshot = await factoryApi.getState();
			this.connected = true;
			this.subscribeSse();
		} catch (err) {
			this.connected = false;
			this.staticMode = true;
			this.snapshot = createStaticDemoSnapshot();
			this.runEvents = structuredClone(STATIC_DEMO_EVENTS);
			this.lastError = String(err);
			this.showNotice(
				'warn',
				'factoryd unreachable — switched to Static Demo Mode',
				`Start \`cargo run -p factory-daemon -- --demo\` (or live) on ${DEFAULT_API_BASE} and click Live.`
			);
		} finally {
			this.loading = false;
		}
	}

	async refreshState(): Promise<void> {
		if (this.staticMode) return;
		try {
			this.snapshot = await factoryApi.getState();
			this.connected = true;
		} catch (err) {
			this.lastError = String(err);
		}
	}

	async loadRunEvents(runId: string): Promise<void> {
		if (this.staticMode) {
			return;
		}
		try {
			const events = await factoryApi.getRunEvents(runId);
			this.runEvents = { ...this.runEvents, [runId]: events };
		} catch (err) {
			this.showNotice('error', 'Failed to load run events', String(err));
		}
	}

	private subscribeSse(): void {
		this.disconnectSse();
		if (typeof EventSource === 'undefined') return;
		const es = new EventSource(`${DEFAULT_API_BASE}/api/events`);
		es.onmessage = (msg) => {
			try {
				const parsed = JSON.parse(msg.data) as
					| { event_type: 'harness_event'; run_id: string; event: HarnessEvent }
					| { event_type: 'state_updated'; reason: string }
					| { event_type: 'gate_pending'; gate_id: string }
					| { event_type: 'gate_resolved'; gate_id: string };
				if (parsed.event_type === 'harness_event') {
					const existing = this.runEvents[parsed.run_id] ?? [];
					this.runEvents = {
						...this.runEvents,
						[parsed.run_id]: [...existing, parsed.event]
					};
				} else {
					void this.refreshState();
				}
			} catch {
				// ignore malformed SSE frame
			}
		};
		es.onerror = () => {
			this.connected = false;
		};
		this.sse = es;
	}

	disconnectSse(): void {
		if (this.sse) {
			this.sse.close();
			this.sse = null;
		}
	}

	async launchStage(payload: LaunchStagePayload): Promise<string | null> {
		if (this.staticMode || this.snapshot.demo_mode) {
			this.showNotice(
				'warn',
				'Live stage launch requires live factoryd',
				'Run `cargo run -p factory-daemon` without `--demo`, then switch to Live.'
			);
			return null;
		}
		try {
			const res = await factoryApi.launchStage(payload);
			await this.refreshState();
			this.showNotice(
				'success',
				`Launched Pi stage in Rex (${res.attempt_id})`,
				`Session ${res.mux_handle.session_label} · block ${res.mux_handle.block_id}`
			);
			return res.run_id;
		} catch (err) {
			this.showNotice('error', 'Failed to launch stage', String(err));
			return null;
		}
	}

	async steerStage(
		attemptId: string,
		mode: 'steer' | 'follow_up' | 'abort',
		message?: string
	): Promise<void> {
		if (this.staticMode) {
			this.showNotice('info', `Demo ${mode} queued`, message ?? 'Simulated in Static Demo Mode.');
			return;
		}
		try {
			const res = await factoryApi.steerStage(attemptId, mode, message);
			this.showNotice('success', `Sent ${mode} (seq ${res.seq})`, message);
		} catch (err) {
			this.showNotice('error', `Failed to send ${mode}`, String(err));
		}
	}

	async handbackStage(attemptId: string, note?: string): Promise<void> {
		if (this.staticMode) {
			const att = this.snapshot.stage_attempts.find((a) => a.id === attemptId);
			if (att) {
				att.status = 'running';
				const run = this.snapshot.runs.find((r) => r.id === att.run_id);
				if (run) run.status = 'running';
			}
			this.showNotice('success', 'Handed control back to factory (Demo)', note);
			return;
		}
		try {
			await factoryApi.handbackStage(attemptId, note);
			await this.refreshState();
			this.showNotice('success', 'Handed control back to factory', note);
		} catch (err) {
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
		try {
			const outcome = await factoryApi.focusRex(attemptId);
			if (outcome.outcome === 'focused') {
				this.showNotice('success', 'Switched Rex to agent pane', `Client: ${outcome.client_id}`);
			} else if (outcome.outcome === 'manual_hint') {
				this.showNotice('warn', 'Rex focus manual hint', outcome.reason, outcome.cli_command);
			} else {
				this.showNotice('info', 'Attach command', undefined, outcome.cli_command);
			}
			return outcome;
		} catch (err) {
			this.showNotice('error', 'Failed to switch Rex pane', String(err));
			return null;
		}
	}

	async resolveGate(gateId: string, response: JsonValue): Promise<void> {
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
					const run = this.snapshot.runs.find((r) => r.id === gate.run_id);
					if (run && run.status === 'waiting_for_human') run.status = 'running';
				}
			}
			this.showNotice('success', `Resolved gate ${gateId} (Demo)`);
			return;
		}
		try {
			await factoryApi.resolveGate(gateId, response);
			await this.refreshState();
			this.showNotice('success', `Resolved gate ${gateId}`);
		} catch (err) {
			this.showNotice('error', 'Failed to resolve gate', String(err));
		}
	}

	async submitFeedback(input: {
		kind: FeedbackKind;
		title: string;
		notes: string;
		route: string;
		project_id?: string | null;
		run_id?: string | null;
		stage_id?: string | null;
	}): Promise<FeedbackItem | null> {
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
				screenshot_path: null,
				status: 'new',
				created_at_ms: Date.now()
			};
			this.snapshot.feedback_items = [item, ...this.snapshot.feedback_items];
			this.showNotice('success', 'Feedback captured locally (Static Demo)', item.title);
			return item;
		}
		try {
			const created = await factoryApi.createFeedback(input);
			await this.refreshState();
			this.showNotice('success', 'Feedback saved to SQLite', created.title);
			return created;
		} catch (err) {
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
		try {
			await factoryApi.updateFeedbackStatus(id, status);
			await this.refreshState();
		} catch (err) {
			this.showNotice('error', 'Failed to update feedback', String(err));
		}
	}

	getFeedbackMarkdown(): string {
		return formatFeedbackMarkdown(this.snapshot.feedback_items);
	}
}

export const missionStore = new FactoryMissionStore();
