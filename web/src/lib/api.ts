import type {
	ArtifactContentResponse,
	CommandAck,
	CreateFeedbackRequest,
	CreateProjectRequest,
	CreateProjectResponse,
	DeletePersonaResponse,
	FactorySnapshot,
	FeedbackItem,
	FocusOutcome,
	FocusRexRequest,
	HandbackRequest,
	HarnessEvent,
	HealthResponse,
	JsonValue,
	LaunchStageRequest,
	LaunchStageResponse,
	MemoryAwarenessActionResponse,
	MemoryProposalDecisionResponse,
	MemorySearchResponse,
	PersonaActionResponse,
	ResolvedPersona,
	ResolveGateRequest,
	ResolveGateResponse,
	StartRequirementRequest,
	StartRequirementResponse,
	SteerMode,
	SteerStageRequest,
	UpdateFeedbackStatusRequest,
	UpdateFeedbackStatusResponse,
	WorkflowCatalogResponse
} from './generated';

const VITE_DEV_PORTS = new Set(['5173', '4173']);

/**
 * Resolve the Coordinator API base URL:
 * 1. Explicit `VITE_FACTORY_API_URL` env var always wins.
 * 2. When served directly from `factoryd` (embedded Web UI on any `--bind` port, i.e. not Vite dev/preview),
 *    use `window.location.origin` (same-origin, zero CORS overhead).
 * 3. Fall back to `http://127.0.0.1:4170` in Vite dev, SSR, and unit tests.
 */
export function resolveDefaultApiBase(
	envUrl?: string,
	locationOrigin?: string,
	locationPort?: string
): string {
	const trimmedEnv = envUrl?.trim();
	if (trimmedEnv) {
		return trimmedEnv.replace(/\/+$/, '');
	}
	if (
		locationOrigin &&
		(locationOrigin.startsWith('http://') || locationOrigin.startsWith('https://')) &&
		!VITE_DEV_PORTS.has(locationPort ?? '')
	) {
		return locationOrigin.replace(/\/+$/, '');
	}
	return 'http://127.0.0.1:4170';
}

export const DEFAULT_API_BASE = resolveDefaultApiBase(
	typeof import.meta !== 'undefined'
		? (import.meta as { env?: Record<string, string> }).env?.VITE_FACTORY_API_URL
		: undefined,
	typeof window !== 'undefined' ? window.location?.origin : undefined,
	typeof window !== 'undefined' ? window.location?.port : undefined
);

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
	async getHealth(base = DEFAULT_API_BASE, signal?: AbortSignal): Promise<HealthResponse> {
		return fetchJson<HealthResponse>(`${base}/api/health`, { signal });
	},

	async getState(base = DEFAULT_API_BASE, signal?: AbortSignal): Promise<FactorySnapshot> {
		return fetchJson<FactorySnapshot>(`${base}/api/state`, { signal });
	},

	async getWorkflows(
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<WorkflowCatalogResponse> {
		return fetchJson<WorkflowCatalogResponse>(`${base}/api/workflows`, { signal });
	},

	async getRunEvents(
		runId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessEvent[]> {
		return fetchJson<HarnessEvent[]>(`${base}/api/runs/${encodeURIComponent(runId)}/events`, {
			signal
		});
	},

	async launchStage(
		payload: LaunchStageRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<LaunchStageResponse> {
		return fetchJson<LaunchStageResponse>(`${base}/api/stages/launch`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async steerStage(
		attemptId: string,
		mode: SteerMode,
		message?: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<CommandAck> {
		const body: SteerStageRequest = { mode, message: message ?? null };
		return fetchJson<CommandAck>(`${base}/api/stages/${encodeURIComponent(attemptId)}/steer`, {
			method: 'POST',
			body: JSON.stringify(body),
			signal
		});
	},

	async handbackStage(
		attemptId: string,
		note?: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<CommandAck> {
		const body: HandbackRequest = { note: note ?? null };
		return fetchJson<CommandAck>(
			`${base}/api/stages/${encodeURIComponent(attemptId)}/handback`,
			{
				method: 'POST',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async focusRex(
		attemptId: string,
		clientId?: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<FocusOutcome> {
		const body: FocusRexRequest = { client_id: clientId ?? null };
		return fetchJson<FocusOutcome>(
			`${base}/api/stages/${encodeURIComponent(attemptId)}/focus-rex`,
			{
				method: 'POST',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async resolveGate(
		gateId: string,
		response: JsonValue,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<ResolveGateResponse> {
		const body: ResolveGateRequest = { response };
		return fetchJson<ResolveGateResponse>(
			`${base}/api/gates/${encodeURIComponent(gateId)}/resolve`,
			{
				method: 'POST',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async createFeedback(
		payload: CreateFeedbackRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<FeedbackItem> {
		return fetchJson<FeedbackItem>(`${base}/api/feedback`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async updateFeedbackStatus(
		id: string,
		status: UpdateFeedbackStatusRequest['status'],
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<UpdateFeedbackStatusResponse> {
		const body: UpdateFeedbackStatusRequest = { status };
		return fetchJson<UpdateFeedbackStatusResponse>(
			`${base}/api/feedback/${encodeURIComponent(id)}`,
			{
				method: 'PATCH',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async createProject(
		payload: CreateProjectRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<CreateProjectResponse> {
		return fetchJson<CreateProjectResponse>(`${base}/api/projects`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async startRequirement(
		payload: StartRequirementRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<StartRequirementResponse> {
		return fetchJson<StartRequirementResponse>(`${base}/api/requirements/start`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async getArtifactContent(
		artifactId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<ArtifactContentResponse> {
		return fetchJson<ArtifactContentResponse>(
			`${base}/api/artifacts/${encodeURIComponent(artifactId)}/content`,
			{ signal }
		);
	},

	async searchMemory(
		query: string,
		limit = 20,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<MemorySearchResponse> {
		const params = new URLSearchParams({ q: query, limit: String(limit) });
		return fetchJson<MemorySearchResponse>(`${base}/api/memory/search?${params.toString()}`, {
			signal
		});
	},

	async acceptMemoryProposal(
		proposalId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<MemoryProposalDecisionResponse> {
		return fetchJson<MemoryProposalDecisionResponse>(
			`${base}/api/memory/proposals/${encodeURIComponent(proposalId)}/accept`,
			{ method: 'POST', signal }
		);
	},

	async rejectMemoryProposal(
		proposalId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<MemoryProposalDecisionResponse> {
		return fetchJson<MemoryProposalDecisionResponse>(
			`${base}/api/memory/proposals/${encodeURIComponent(proposalId)}/reject`,
			{ method: 'POST', signal }
		);
	},

	async acknowledgeMemoryAwareness(
		eventId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<MemoryAwarenessActionResponse> {
		return fetchJson<MemoryAwarenessActionResponse>(
			`${base}/api/memory/awareness/${encodeURIComponent(eventId)}/acknowledge`,
			{ method: 'POST', signal }
		);
	},

	async revertMemoryAwareness(
		eventId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<MemoryAwarenessActionResponse> {
		return fetchJson<MemoryAwarenessActionResponse>(
			`${base}/api/memory/awareness/${encodeURIComponent(eventId)}/revert`,
			{ method: 'POST', signal }
		);
	},

	async createPersona(
		persona: ResolvedPersona,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PersonaActionResponse> {
		return fetchJson<PersonaActionResponse>(`${base}/api/personas`, {
			method: 'POST',
			body: JSON.stringify(persona),
			signal
		});
	},

	async updatePersona(
		personaId: string,
		persona: ResolvedPersona,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PersonaActionResponse> {
		return fetchJson<PersonaActionResponse>(
			`${base}/api/personas/${encodeURIComponent(personaId)}`,
			{
				method: 'PUT',
				body: JSON.stringify(persona),
				signal
			}
		);
	},

	async deletePersona(
		personaId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<DeletePersonaResponse> {
		return fetchJson<DeletePersonaResponse>(
			`${base}/api/personas/${encodeURIComponent(personaId)}`,
			{
				method: 'DELETE',
				signal
			}
		);
	}
};
