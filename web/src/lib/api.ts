import type {
	FactorySnapshot,
	FeedbackItem,
	FeedbackKind,
	FeedbackStatus,
	FocusOutcome,
	HarnessEvent,
	JsonValue,
	MuxHandle
} from './generated';

export const DEFAULT_API_BASE =
	(typeof import.meta !== 'undefined' &&
		(import.meta as { env?: Record<string, string> }).env?.VITE_FACTORY_API_URL) ||
	'http://127.0.0.1:4170';

export interface LaunchStagePayload {
	project_name?: string;
	repo_path: string;
	title: string;
	prompt: string;
	stage_id?: string;
	persona_id?: string;
	trust_project_pi?: boolean;
}

export interface LaunchStageResult {
	run_id: string;
	attempt_id: string;
	mux_handle: MuxHandle;
}

async function fetchJson<T>(url: string, init?: RequestInit): Promise<T> {
	const resp = await fetch(url, {
		...init,
		headers: {
			'content-type': 'application/json',
			accept: 'application/json',
			...(init?.headers ?? {})
		}
	});
	if (!resp.ok) {
		let message = `${resp.status} ${resp.statusText}`;
		try {
			const errBody = (await resp.json()) as { error?: string };
			if (errBody.error) message = errBody.error;
		} catch {
			// keep status text
		}
		throw new Error(message);
	}
	return (await resp.json()) as T;
}

export const factoryApi = {
	async getState(base = DEFAULT_API_BASE): Promise<FactorySnapshot> {
		return fetchJson<FactorySnapshot>(`${base}/api/state`);
	},

	async getRunEvents(runId: string, base = DEFAULT_API_BASE): Promise<HarnessEvent[]> {
		return fetchJson<HarnessEvent[]>(`${base}/api/runs/${encodeURIComponent(runId)}/events`);
	},

	async launchStage(
		payload: LaunchStagePayload,
		base = DEFAULT_API_BASE
	): Promise<LaunchStageResult> {
		return fetchJson<LaunchStageResult>(`${base}/api/stages/launch`, {
			method: 'POST',
			body: JSON.stringify(payload)
		});
	},

	async steerStage(
		attemptId: string,
		mode: 'steer' | 'follow_up' | 'abort',
		message?: string,
		base = DEFAULT_API_BASE
	): Promise<{ ok: boolean; seq: number }> {
		return fetchJson(`${base}/api/stages/${encodeURIComponent(attemptId)}/steer`, {
			method: 'POST',
			body: JSON.stringify({ mode, message })
		});
	},

	async handbackStage(
		attemptId: string,
		note?: string,
		base = DEFAULT_API_BASE
	): Promise<{ ok: boolean; seq: number }> {
		return fetchJson(`${base}/api/stages/${encodeURIComponent(attemptId)}/handback`, {
			method: 'POST',
			body: JSON.stringify({ note })
		});
	},

	async focusRex(
		attemptId: string,
		clientId?: string,
		base = DEFAULT_API_BASE
	): Promise<FocusOutcome> {
		return fetchJson<FocusOutcome>(
			`${base}/api/stages/${encodeURIComponent(attemptId)}/focus-rex`,
			{
				method: 'POST',
				body: JSON.stringify({ client_id: clientId ?? null })
			}
		);
	},

	async resolveGate(
		gateId: string,
		response: JsonValue,
		base = DEFAULT_API_BASE
	): Promise<{ ok: boolean; gate_id: string }> {
		return fetchJson(`${base}/api/gates/${encodeURIComponent(gateId)}/resolve`, {
			method: 'POST',
			body: JSON.stringify({ response })
		});
	},

	async createFeedback(
		payload: {
			kind: FeedbackKind;
			title: string;
			notes: string;
			route: string;
			project_id?: string | null;
			run_id?: string | null;
			stage_id?: string | null;
		},
		base = DEFAULT_API_BASE
	): Promise<FeedbackItem> {
		return fetchJson<FeedbackItem>(`${base}/api/feedback`, {
			method: 'POST',
			body: JSON.stringify(payload)
		});
	},

	async updateFeedbackStatus(
		id: string,
		status: FeedbackStatus,
		base = DEFAULT_API_BASE
	): Promise<{ ok: boolean }> {
		return fetchJson(`${base}/api/feedback/${encodeURIComponent(id)}`, {
			method: 'PATCH',
			body: JSON.stringify({ status })
		});
	}
};
