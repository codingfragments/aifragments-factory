import type {
	ArchiveRunRequest,
	ArchiveRunResponse,
	ArtifactContentResponse,
	CloseRunRequest,
	CloseRunResponse,
	CommandAck,
	CopyHostCatalogResponse,
	CreateFeedbackRequest,
	CreateProjectRequest,
	CreateProjectResponse,
	CreateRequirementRequest,
	CreateRequirementResponse,
	CreateRunCommentRequest,
	DeleteHarnessFallbackRuleResponse,
	DeleteHarnessProfileResponse,
	DeleteNodeGroupResponse,
	DeletePersonaResponse,
	ApplyMemoryToProjectsRequest,
	ApplyMemoryToProjectsResponse,
	DeleteMemoryDocResponse,
	DeletePluginProfileResponse,
	DeleteProjectResponse,
	FactorySettings,
	FactorySnapshot,
	FeedbackItem,
	FocusOutcome,
	FocusRexRequest,
	HandbackRequest,
	HarnessCatalogSnapshot,
	HarnessEvent,
	HarnessFallbackRule,
	HarnessFallbackRuleActionResponse,
	HarnessKind,
	HarnessProfile,
	HarnessProfileActionResponse,
	HarnessTestSession,
	HarnessTypeActionResponse,
	HarnessTypeConfig,
	HealthResponse,
	HidePrRequest,
	HidePrResponse,
	ImportHarnessProfileRequest,
	ImportRequirementsRequest,
	ImportRequirementsResponse,
	InterveneRunRequest,
	InterveneRunResponse,
	JsonValue,
	LaunchStageRequest,
	LaunchStageResponse,
	ListHarnessTestsResponse,
	ListPrsResponse,
	ListRequirementsResponse,
	ListRunCommentsResponse,
	MemoryAwarenessActionResponse,
	MemoryDocActionResponse,
	MemoryProposalDecisionResponse,
	MemorySearchResponse,
	MergePrRequest,
	MergePrResponse,
	NodeGroup,
	NodeGroupActionResponse,
	PatchRequirementRequest,
	PersonaActionResponse,
	PlanConcurrencyReport,
	PluginHealthTestResponse,
	PluginProfileActionResponse,
	PluginReposListResponse,
	PollPrRequest,
	PollPrResponse,
	ProjectReadmeResponse,
	PromoteRunToStackedResponse,
	PromoteFeedbackRequest,
	PromoteFeedbackResponse,
	RefreshHarnessCatalogRequest,
	RefreshHarnessCatalogResponse,
	RepositoryDeliveryMode,
	Requirement,
	ResolveEffectiveDeliveryResponse,
	ResolvedPersona,
	ResolveGateRequest,
	ResolveGateResponse,
	RunComment,
	StageSendInputRequest,
	StageSendInputResponse,
	StageSessionTranscriptResponse,
	StageTerminalResponse,
	StartHarnessTestRequest,
	StartHarnessTestResponse,
	SyncTrackerRequest,
	SyncTrackerResponse,
	StartQueuedRequirementRequest,
	StartRequirementRequest,
	StartRequirementResponse,
	SteerMode,
	SteerStageRequest,
	StopHarnessTestResponse,
	TestThisRequest,
	TestThisResponse,
	UpdateDefaultHarnessRequest,
	UpdateDefaultHarnessResponse,
	UpdateFeedbackStatusRequest,
	UpdateFeedbackStatusResponse,
	UpdateNodeHarnessesRequest,
	UpdateNodeHarnessesResponse,
	UpdateNodePathsRequest,
	UpdateNodePathsResponse,
	UpdateProjectHarnessRequest,
	UpdateProjectHarnessResponse,
	UpdateProjectRequest,
	UpdateRunAutoMergeRequest,
	UpdateRunAutoMergeResponse,
	UpdateProjectResponse,
	UpdateRepositorySettingsRequest,
	UpdateRepositorySettingsResponse,
	UpsertMemoryDocRequest,
	UpsertPluginProfileRequest,
	WorkflowCatalogResponse
} from './generated';

/**
 * Resolve the Coordinator API base URL:
 * 1. Explicit `VITE_FACTORY_API_URL` env var always wins.
 * 2. In production builds (`!isDevBuild`), when running in a browser over HTTP(S),
 *    ALWAYS use `window.location.origin` (same-origin on ANY `--bind` port, incl. 5173/4173).
 * 3. In Vite dev (`import.meta.env.DEV`) or SSR/Node tests, fall back to `http://127.0.0.1:4170`.
 */
export function resolveDefaultApiBase(
	envUrl?: string,
	isDevBuild = false,
	locationOrigin?: string
): string {
	const trimmedEnv = envUrl?.trim();
	if (trimmedEnv) {
		return trimmedEnv.replace(/\/+$/, '');
	}
	if (
		!isDevBuild &&
		locationOrigin &&
		(locationOrigin.startsWith('http://') || locationOrigin.startsWith('https://'))
	) {
		return locationOrigin.replace(/\/+$/, '');
	}
	return 'http://127.0.0.1:4170';
}

const _metaEnv =
	typeof import.meta !== 'undefined'
		? (import.meta as { env?: { VITE_FACTORY_API_URL?: string; DEV?: boolean } }).env
		: undefined;

export const DEFAULT_API_BASE = resolveDefaultApiBase(
	_metaEnv?.VITE_FACTORY_API_URL,
	Boolean(_metaEnv?.DEV),
	typeof window !== 'undefined' ? window.location?.origin : undefined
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

	async listRunComments(
		runId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<ListRunCommentsResponse> {
		return fetchJson<ListRunCommentsResponse>(
			`${base}/api/runs/${encodeURIComponent(runId)}/comments`,
			{ signal }
		);
	},

	async addRunComment(
		runId: string,
		payload: CreateRunCommentRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<RunComment> {
		return fetchJson<RunComment>(
			`${base}/api/runs/${encodeURIComponent(runId)}/comments`,
			{
				method: 'POST',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async abortRun(
		runId: string,
		reason?: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<CloseRunResponse> {
		const body: CloseRunRequest = { reason: reason ?? null };
		return fetchJson<CloseRunResponse>(
			`${base}/api/runs/${encodeURIComponent(runId)}/abort`,
			{
				method: 'POST',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async archiveRun(
		runId: string,
		unarchive = false,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<ArchiveRunResponse> {
		const body: ArchiveRunRequest = { unarchive };
		return fetchJson<ArchiveRunResponse>(
			`${base}/api/runs/${encodeURIComponent(runId)}/archive`,
			{
				method: 'POST',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async archiveRequirement(
		requirementId: string,
		reason?: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<CloseRunResponse> {
		const body: CloseRunRequest = { reason: reason ?? null };
		return fetchJson<CloseRunResponse>(
			`${base}/api/requirements/${encodeURIComponent(requirementId)}/archive`,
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

	async createRequirement(
		payload: CreateRequirementRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<CreateRequirementResponse> {
		return fetchJson<CreateRequirementResponse>(`${base}/api/requirements`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async importRequirements(
		payload: ImportRequirementsRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<ImportRequirementsResponse> {
		return fetchJson<ImportRequirementsResponse>(`${base}/api/requirements/import`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async listRequirements(
		params: { project?: string; status?: string; label?: string; source?: string } = {},
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<ListRequirementsResponse> {
		const qs = new URLSearchParams();
		if (params.project) qs.set('project', params.project);
		if (params.status) qs.set('status', params.status);
		if (params.label) qs.set('label', params.label);
		if (params.source) qs.set('source', params.source);
		const suffix = qs.toString() ? `?${qs.toString()}` : '';
		return fetchJson<ListRequirementsResponse>(`${base}/api/requirements${suffix}`, { signal });
	},

	async syncTracker(payload: SyncTrackerRequest, base = DEFAULT_API_BASE, signal?: AbortSignal) {
		return fetchJson<SyncTrackerResponse>(`${base}/api/requirements/sync-tracker`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async unarchiveRequirement(id: string, base = DEFAULT_API_BASE, signal?: AbortSignal) {
		// State is read back from the authoritative snapshot, not the mutation acknowledgement.
		await fetchJson(`${base}/api/requirements/${encodeURIComponent(id)}/unarchive`, {
			method: 'POST',
			body: '{}',
			signal
		});
	},

	async bulkPatchRequirements(
		ids: readonly string[],
		patch: PatchRequirementRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	) {
		const results: { id: string; error?: string }[] = [];
		const unique = [...new Set(ids)];
		// Bound concurrency even for large tracker imports. Preserve the input order for retries.
		for (let i = 0; i < unique.length; i += 6) {
			signal?.throwIfAborted();
			const batch = await Promise.all(
				unique.slice(i, i + 6).map(async (id) => {
					try {
						await factoryApi.patchRequirement(id, patch, base, signal);
						return { id };
					} catch (error) {
						return { id, error: String(error) };
					}
				})
			);
			results.push(...batch);
		}
		return results;
	},

	async patchRequirement(
		requirementId: string,
		payload: PatchRequirementRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<Requirement> {
		return fetchJson<Requirement>(
			`${base}/api/requirements/${encodeURIComponent(requirementId)}`,
			{
				method: 'PATCH',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async startQueuedRequirement(
		requirementId: string,
		payload: StartQueuedRequirementRequest = {
			target_repo_ids: null,
			workflow_id: null,
			workflow_yaml: null,
			delivery_override: null,
			skip_enqueue: false
		},
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<StartRequirementResponse> {
		return fetchJson<StartRequirementResponse>(
			`${base}/api/requirements/${encodeURIComponent(requirementId)}/start`,
			{
				method: 'POST',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async promoteFeedback(
		feedbackId: string,
		payload: PromoteFeedbackRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PromoteFeedbackResponse> {
		return fetchJson<PromoteFeedbackResponse>(
			`${base}/api/feedback/${encodeURIComponent(feedbackId)}/promote`,
			{
				method: 'POST',
				body: JSON.stringify(payload),
				signal
			}
		);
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

	async getRunConcurrencyReport(
		runId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PlanConcurrencyReport> {
		return fetchJson<PlanConcurrencyReport>(
			`${base}/api/runs/${encodeURIComponent(runId)}/concurrency-report`,
			{ signal }
		);
	},

	async analyzeRunPlan(
		runId: string,
		planYaml: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PlanConcurrencyReport> {
		return fetchJson<PlanConcurrencyReport>(
			`${base}/api/runs/${encodeURIComponent(runId)}/analyze-plan`,
			{
				method: 'POST',
				body: JSON.stringify({ plan_yaml: planYaml }),
				signal
			}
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

	async applyMemory(payload: ApplyMemoryToProjectsRequest, base = DEFAULT_API_BASE, signal?: AbortSignal) {
		return fetchJson<ApplyMemoryToProjectsResponse>(`${base}/api/memory/apply`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async upsertMemoryDoc(
		payload: UpsertMemoryDocRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<MemoryDocActionResponse> {
		return fetchJson<MemoryDocActionResponse>(`${base}/api/memory/docs`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async deleteMemoryDoc(
		docId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<DeleteMemoryDocResponse> {
		return fetchJson<DeleteMemoryDocResponse>(
			`${base}/api/memory/docs/${encodeURIComponent(docId)}`,
			{
				method: 'DELETE',
				signal
			}
		);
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
	},

	// ---- Multi-Harness Profiles, Model Catalog & Node Harness Bindings ----

	async listHarnesses(base = DEFAULT_API_BASE, signal?: AbortSignal): Promise<HarnessProfile[]> {
		return fetchJson<HarnessProfile[]>(`${base}/api/harnesses`, { signal });
	},

	async createHarness(
		profile: HarnessProfile,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessProfileActionResponse> {
		return fetchJson<HarnessProfileActionResponse>(`${base}/api/harnesses`, {
			method: 'POST',
			body: JSON.stringify(profile),
			signal
		});
	},

	async updateHarness(
		harnessId: string,
		profile: HarnessProfile,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessProfileActionResponse> {
		return fetchJson<HarnessProfileActionResponse>(
			`${base}/api/harnesses/${encodeURIComponent(harnessId)}`,
			{
				method: 'PUT',
				body: JSON.stringify(profile),
				signal
			}
		);
	},

	async deleteHarness(
		harnessId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<DeleteHarnessProfileResponse> {
		return fetchJson<DeleteHarnessProfileResponse>(
			`${base}/api/harnesses/${encodeURIComponent(harnessId)}`,
			{
				method: 'DELETE',
				signal
			}
		);
	},

	async importHarness(
		payload: ImportHarnessProfileRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessProfileActionResponse> {
		return fetchJson<HarnessProfileActionResponse>(`${base}/api/harnesses/import`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async exportHarnessYaml(
		harnessId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<string> {
		const res = await fetch(
			`${base}/api/harnesses/${encodeURIComponent(harnessId)}/export.yaml`,
			{ signal }
		);
		if (!res.ok) {
			const text = await res.text();
			throw new Error(`HTTP ${res.status}: ${text || res.statusText}`);
		}
		return res.text();
	},

	async getHarnessModels(
		harnessId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessCatalogSnapshot> {
		return fetchJson<HarnessCatalogSnapshot>(
			`${base}/api/harnesses/${encodeURIComponent(harnessId)}/models`,
			{ signal }
		);
	},

	async refreshHarnessCatalog(
		harnessId: string,
		payload: RefreshHarnessCatalogRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<RefreshHarnessCatalogResponse> {
		return fetchJson<RefreshHarnessCatalogResponse>(
			`${base}/api/harnesses/${encodeURIComponent(harnessId)}/refresh-catalog`,
			{
				method: 'POST',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async copyHostCatalog(
		harnessId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<CopyHostCatalogResponse> {
		return fetchJson<CopyHostCatalogResponse>(
			`${base}/api/harnesses/${encodeURIComponent(harnessId)}/copy-host-catalog`,
			{
				method: 'POST',
				signal
			}
		);
	},

	async updateNodeHarnesses(
		nodeId: string,
		providedHarnesses: string[],
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<UpdateNodeHarnessesResponse> {
		const body: UpdateNodeHarnessesRequest = { provided_harnesses: providedHarnesses };
		return fetchJson<UpdateNodeHarnessesResponse>(
			`${base}/api/nodes/${encodeURIComponent(nodeId)}/harnesses`,
			{
				method: 'PUT',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async listHarnessTypes(
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessTypeConfig[]> {
		return fetchJson<HarnessTypeConfig[]>(`${base}/api/harness-types`, { signal });
	},

	async updateHarnessType(
		kind: HarnessKind,
		config: HarnessTypeConfig,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessTypeActionResponse> {
		return fetchJson<HarnessTypeActionResponse>(
			`${base}/api/harness-types/${encodeURIComponent(kind)}`,
			{
				method: 'PUT',
				body: JSON.stringify(config),
				signal
			}
		);
	},

	async updateProjectHarness(
		projectId: string,
		defaultHarnessId: string | null,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<UpdateProjectHarnessResponse> {
		const body: UpdateProjectHarnessRequest = { default_harness_id: defaultHarnessId };
		return fetchJson<UpdateProjectHarnessResponse>(
			`${base}/api/projects/${encodeURIComponent(projectId)}/harness`,
			{
				method: 'PUT',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async updateProjectSettings(
		projectId: string,
		payload: UpdateProjectRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<UpdateProjectResponse> {
		return fetchJson<UpdateProjectResponse>(
			`${base}/api/projects/${encodeURIComponent(projectId)}`,
			{
				method: 'PUT',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async deleteProject(
		projectId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<DeleteProjectResponse> {
		return fetchJson<DeleteProjectResponse>(
			`${base}/api/projects/${encodeURIComponent(projectId)}`,
			{
				method: 'DELETE',
				signal
			}
		);
	},

	async updateRepositorySettings(
		projectId: string,
		repoId: string,
		payload: UpdateRepositorySettingsRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<UpdateRepositorySettingsResponse> {
		return fetchJson<UpdateRepositorySettingsResponse>(
			`${base}/api/projects/${encodeURIComponent(projectId)}/repositories/${encodeURIComponent(repoId)}`,
			{
				method: 'PUT',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async getSettings(base = DEFAULT_API_BASE, signal?: AbortSignal): Promise<FactorySettings> {
		return fetchJson<FactorySettings>(`${base}/api/settings`, { signal });
	},

	async setDefaultHarness(
		defaultHarnessId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<UpdateDefaultHarnessResponse> {
		const body: UpdateDefaultHarnessRequest = { default_harness_id: defaultHarnessId };
		return fetchJson<UpdateDefaultHarnessResponse>(`${base}/api/settings/default-harness`, {
			method: 'PUT',
			body: JSON.stringify(body),
			signal
		});
	},

	async createNodeGroup(
		group: NodeGroup,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<NodeGroupActionResponse> {
		return fetchJson<NodeGroupActionResponse>(`${base}/api/node-groups`, {
			method: 'POST',
			body: JSON.stringify(group),
			signal
		});
	},

	async updateNodeGroup(
		groupId: string,
		group: NodeGroup,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<NodeGroupActionResponse> {
		return fetchJson<NodeGroupActionResponse>(
			`${base}/api/node-groups/${encodeURIComponent(groupId)}`,
			{
				method: 'PUT',
				body: JSON.stringify(group),
				signal
			}
		);
	},

	async deleteNodeGroup(
		groupId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<DeleteNodeGroupResponse> {
		return fetchJson<DeleteNodeGroupResponse>(
			`${base}/api/node-groups/${encodeURIComponent(groupId)}`,
			{
				method: 'DELETE',
				signal
			}
		);
	},

	async createHarnessRule(
		rule: HarnessFallbackRule,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessFallbackRuleActionResponse> {
		return fetchJson<HarnessFallbackRuleActionResponse>(`${base}/api/harness-rules`, {
			method: 'POST',
			body: JSON.stringify(rule),
			signal
		});
	},

	async updateHarnessRule(
		ruleId: string,
		rule: HarnessFallbackRule,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessFallbackRuleActionResponse> {
		return fetchJson<HarnessFallbackRuleActionResponse>(
			`${base}/api/harness-rules/${encodeURIComponent(ruleId)}`,
			{
				method: 'PUT',
				body: JSON.stringify(rule),
				signal
			}
		);
	},

	async deleteHarnessRule(
		ruleId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<DeleteHarnessFallbackRuleResponse> {
		return fetchJson<DeleteHarnessFallbackRuleResponse>(
			`${base}/api/harness-rules/${encodeURIComponent(ruleId)}`,
			{
				method: 'DELETE',
				signal
			}
		);
	},

	async listHarnessTests(
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HarnessTestSession[]> {
		const res = await fetchJson<ListHarnessTestsResponse>(`${base}/api/harness-tests`, { signal });
		return res.sessions;
	},

	async startHarnessTest(
		payload: StartHarnessTestRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<StartHarnessTestResponse> {
		return fetchJson<StartHarnessTestResponse>(`${base}/api/harness-tests`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async focusHarnessTestRex(
		testId: string,
		clientId?: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<FocusOutcome> {
		const body: FocusRexRequest = { client_id: clientId ?? null };
		return fetchJson<FocusOutcome>(
			`${base}/api/harness-tests/${encodeURIComponent(testId)}/focus-rex`,
			{
				method: 'POST',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async handbackHarnessTest(
		testId: string,
		note?: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<CommandAck> {
		const body: HandbackRequest = { note: note ?? null };
		return fetchJson<CommandAck>(
			`${base}/api/harness-tests/${encodeURIComponent(testId)}/handback`,
			{
				method: 'POST',
				body: JSON.stringify(body),
				signal
			}
		);
	},

	async stopHarnessTest(
		testId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<StopHarnessTestResponse> {
		return fetchJson<StopHarnessTestResponse>(
			`${base}/api/harness-tests/${encodeURIComponent(testId)}/stop`,
			{
				method: 'POST',
				signal
			}
		);
	},

	async interveneRun(
		runId: string,
		payload: InterveneRunRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<InterveneRunResponse> {
		return fetchJson<InterveneRunResponse>(
			`${base}/api/runs/${encodeURIComponent(runId)}/intervene`,
			{
				method: 'POST',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async getStageSessionTranscript(
		attemptId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<StageSessionTranscriptResponse> {
		return fetchJson<StageSessionTranscriptResponse>(
			`${base}/api/stages/${encodeURIComponent(attemptId)}/session`,
			{ signal }
		);
	},

	async getStageTerminal(
		attemptId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<StageTerminalResponse> {
		return fetchJson<StageTerminalResponse>(
			`${base}/api/stages/${encodeURIComponent(attemptId)}/terminal`,
			{ signal }
		);
	},

	async sendStageInput(
		attemptId: string,
		payload: StageSendInputRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<StageSendInputResponse> {
		return fetchJson<StageSendInputResponse>(
			`${base}/api/stages/${encodeURIComponent(attemptId)}/input`,
			{
				method: 'POST',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async listPrs(
		params: { projectId?: string; state?: string; includeSuperseded?: boolean } = {},
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<ListPrsResponse> {
		const qs = new URLSearchParams();
		if (params.projectId && params.projectId !== 'all') qs.set('project_id', params.projectId);
		if (params.state && params.state !== 'all') qs.set('state', params.state);
		if (params.includeSuperseded) qs.set('include_superseded', 'true');
		const suffix = qs.toString() ? `?${qs.toString()}` : '';
		return fetchJson<ListPrsResponse>(`${base}/api/prs${suffix}`, { signal });
	},

	async pollSinglePr(
		prId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PollPrResponse> {
		return fetchJson<PollPrResponse>(
			`${base}/api/prs/${encodeURIComponent(prId)}/poll`,
			{ method: 'POST', signal }
		);
	},

	async pollPrs(
		payload: PollPrRequest = {},
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PollPrResponse> {
		return fetchJson<PollPrResponse>(`${base}/api/prs/poll`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async mergePr(
		prId: string,
		payload: MergePrRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<MergePrResponse> {
		return fetchJson<MergePrResponse>(
			`${base}/api/prs/${encodeURIComponent(prId)}/merge`,
			{
				method: 'POST',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async hidePr(
		prId: string,
		payload: HidePrRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<HidePrResponse> {
		return fetchJson<HidePrResponse>(
			`${base}/api/prs/${encodeURIComponent(prId)}/hide`,
			{
				method: 'POST',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async pollRunPrs(
		runId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PollPrResponse> {
		return fetchJson<PollPrResponse>(
			`${base}/api/runs/${encodeURIComponent(runId)}/poll-pr`,
			{
				method: 'POST',
				signal
			}
		);
	},

	async updateNodePaths(
		nodeId: string,
		payload: UpdateNodePathsRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<UpdateNodePathsResponse> {
		return fetchJson<UpdateNodePathsResponse>(
			`${base}/api/nodes/${encodeURIComponent(nodeId)}/paths`,
			{
				method: 'PUT',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async getProjectReadme(
		projectId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<ProjectReadmeResponse> {
		return fetchJson<ProjectReadmeResponse>(
			`${base}/api/projects/${encodeURIComponent(projectId)}/readme`,
			{ signal }
		);
	},

	async launchProjectTestThis(
		projectId: string,
		payload: TestThisRequest = {},
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<TestThisResponse> {
		return fetchJson<TestThisResponse>(
			`${base}/api/projects/${encodeURIComponent(projectId)}/test-this`,
			{
				method: 'POST',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async promoteRunToStacked(
		runId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PromoteRunToStackedResponse> {
		return fetchJson<PromoteRunToStackedResponse>(
			`${base}/api/runs/${encodeURIComponent(runId)}/stack-next`,
			{
				method: 'POST',
				signal
			}
		);
	},

	async updateRunAutoMerge(
		runId: string,
		payload: UpdateRunAutoMergeRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<UpdateRunAutoMergeResponse> {
		return fetchJson<UpdateRunAutoMergeResponse>(
			`${base}/api/runs/${encodeURIComponent(runId)}/auto-merge`,
			{
				method: 'PUT',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async getProjectEffectiveDelivery(
		projectId: string,
		workflowDeliveryMode?: RepositoryDeliveryMode,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<ResolveEffectiveDeliveryResponse> {
		const qs =
			workflowDeliveryMode && workflowDeliveryMode !== 'auto'
				? `?workflow_delivery_mode=${encodeURIComponent(workflowDeliveryMode)}`
				: '';
		return fetchJson<ResolveEffectiveDeliveryResponse>(
			`${base}/api/projects/${encodeURIComponent(projectId)}/effective-delivery${qs}`,
			{ signal }
		);
	},

	async listPluginRepos(
		pluginId: string,
		query = '',
		limit = 25,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PluginReposListResponse> {
		const params = new URLSearchParams();
		if (query.trim()) params.set('q', query.trim());
		if (limit > 0) params.set('limit', String(limit));
		const qs = params.toString() ? `?${params.toString()}` : '';
		return fetchJson<PluginReposListResponse>(
			`${base}/api/plugins/${encodeURIComponent(pluginId)}/repos${qs}`,
			{ signal }
		);
	},

	async testPlugin(
		pluginId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PluginHealthTestResponse> {
		return fetchJson<PluginHealthTestResponse>(
			`${base}/api/plugins/${encodeURIComponent(pluginId)}/test`,
			{
				method: 'POST',
				body: JSON.stringify({}),
				signal
			}
		);
	},

	async createPluginProfile(
		payload: UpsertPluginProfileRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PluginProfileActionResponse> {
		return fetchJson<PluginProfileActionResponse>(`${base}/api/plugins`, {
			method: 'POST',
			body: JSON.stringify(payload),
			signal
		});
	},

	async updatePluginProfile(
		pluginId: string,
		payload: UpsertPluginProfileRequest,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<PluginProfileActionResponse> {
		return fetchJson<PluginProfileActionResponse>(
			`${base}/api/plugins/${encodeURIComponent(pluginId)}`,
			{
				method: 'PUT',
				body: JSON.stringify(payload),
				signal
			}
		);
	},

	async deletePluginProfile(
		pluginId: string,
		base = DEFAULT_API_BASE,
		signal?: AbortSignal
	): Promise<DeletePluginProfileResponse> {
		return fetchJson<DeletePluginProfileResponse>(
			`${base}/api/plugins/${encodeURIComponent(pluginId)}`,
			{
				method: 'DELETE',
				signal
			}
		);
	}
};
