import type {
	ChangeExecutionMode,
	FactorySnapshot,
	MemoryProposal,
	McpServerSpec,
	MemoryAwarenessEvent,
	MemoryDoc,
	MemoryLayer,
	MemorySourceKind,
	ModelSpec,
	ResolvedPersona,
	RunTelemetrySummary,
	ThinkingLevel,
	WorkflowSpecV2,
	WorkflowStageSpecV2
} from './generated';
import { deepClonePlain } from './harnesses';

export type GovernanceTier = 'strict_pr' | 'approval_gate' | 'auto_with_awareness';

export type HubTab =
	| 'projects'
	| 'personas'
	| 'harnesses'
	| 'workflows'
	| 'skills'
	| 'memory'
	| 'nodes'
	| 'telemetry';

export const VALID_HUB_TABS: readonly HubTab[] = [
	'projects',
	'personas',
	'harnesses',
	'workflows',
	'skills',
	'memory',
	'nodes',
	'telemetry'
];

/** Canonical Hub `?tab=` resolver shared between `AppSidebar` and `/hub` (Track 1B P2). */
export function resolveHubTab(raw: string | null | undefined): HubTab {
	if (raw === 'models') return 'harnesses';
	if (raw && (VALID_HUB_TABS as readonly string[]).includes(raw)) {
		return raw as HubTab;
	}
	return 'personas';
}

/**
 * Mirrors `factory_domain::persona::BUILTIN_PERSONA_IDS`.
 * Built-in personas are required by built-in workflows and cannot be deleted.
 */
export const BUILTIN_PERSONA_IDS: readonly string[] = [
	'staff-explorer',
	'spec-analyst',
	'staff-architect',
	'careful-implementer',
	'adversarial-reviewer',
	'test-verifier',
	'release-operator',
	'merge-verifier',
	'docs-curator',
	'factory-controller'
];

export function isBuiltinPersonaId(id: string): boolean {
	return BUILTIN_PERSONA_IDS.includes(id);
}

export interface MemoryDimensionMeta {
	layer: MemoryLayer;
	label: string;
	shortLabel: string;
	governance: GovernanceTier;
	governanceLabel: string;
	description: string;
}

/**
 * Canonical Orthogonal Hybrid Memory matrix (RFC-004 §8).
 */
export const MEMORY_DIMENSIONS: readonly MemoryDimensionMeta[] = [
	{
		layer: 'global',
		label: 'Global Standards',
		shortLabel: 'Global',
		governance: 'strict_pr',
		governanceLabel: 'Strict PR',
		description: 'Cross-organization engineering policies and security baselines.'
	},
	{
		layer: 'project',
		label: 'Project Topology',
		shortLabel: 'Project',
		governance: 'approval_gate',
		governanceLabel: 'Approval Gate',
		description: 'Multi-repo topology.yaml, shared contracts, and cross-service boundaries.'
	},
	{
		layer: 'project_template',
		label: 'Project Templates',
		shortLabel: 'Templates',
		governance: 'approval_gate',
		governanceLabel: 'Approval Gate',
		description: 'Shared notes and skills for subscribed projects only.'
	},
	{
		layer: 'repository',
		label: 'Repository Context',
		shortLabel: 'Repository',
		governance: 'approval_gate',
		governanceLabel: 'Approval Gate',
		description: 'Repo-specific conventions plus read-only in-repo AGENTS.md / docs.'
	},
	{
		layer: 'workflow_type',
		label: 'Workflow Playbook',
		shortLabel: 'WorkflowType',
		governance: 'auto_with_awareness',
		governanceLabel: 'Auto + Awareness',
		description: 'Durable heuristics learned per workflow family (e.g. refactor-stacked).'
	},
	{
		layer: 'persona',
		label: 'Persona Heuristics',
		shortLabel: 'Persona',
		governance: 'auto_with_awareness',
		governanceLabel: 'Auto + Awareness',
		description: 'Role-scoped checklists learned by personas like merge-verifier & docs-curator.'
	},
	{
		layer: 'task',
		label: 'Task Scratchpad',
		shortLabel: 'Task',
		governance: 'auto_with_awareness',
		governanceLabel: 'Ephemeral / Run',
		description: 'Initiative & Change scratchpads (non-durable, bounded by task_max_bytes).'
	}
];

export function dimensionMetaFor(layer: MemoryLayer): MemoryDimensionMeta {
	return MEMORY_DIMENSIONS.find((d) => d.layer === layer) ?? MEMORY_DIMENSIONS[0];
}

export type MemoryScope = 'all' | 'global' | 'templates' | `project:${string}`;

export function filterMemoryDocsByScope(
	docs: readonly MemoryDoc[],
	scope: MemoryScope,
	{ projects, repositories, requirements, runs }: Pick<FactorySnapshot, 'projects' | 'repositories' | 'requirements' | 'runs'>
): readonly MemoryDoc[] {
	if (scope === 'all') return docs;
	if (scope === 'templates') return docs.filter((doc) => doc.layer === 'project_template');
	if (scope === 'global') return docs.filter((doc) => doc.layer === 'global');
	const project = projects.find((p) => `project:${p.id}` === scope);
	if (!project) return [];

	const requirementOwners = new Map(requirements.map((r) => [r.id, r.project_id]));
	const runOwners = new Map(runs.map((r) => [r.id, requirementOwners.get(r.requirement_id)]));
	return docs.filter(({ layer, scope_id, rel_path }) => {
		switch (layer) {
			case 'project_template':
				return project.memory_templates.includes(scope_id);
			case 'project': {
				const owner = projects.find((p) => p.id === scope_id) ?? projects.find((p) => p.slug === scope_id);
				return owner?.id === project.id;
			}
			case 'repository': {
				// Stable IDs win. Never guess the owner of an ambiguous legacy slug.
				const repo = repositories.find((r) => r.id === scope_id);
				if (repo) return repo.project_id === project.id;
				const matches = repositories.filter((r) => r.slug === scope_id);
				if (!matches.some((r) => r.project_id === project.id)) return false;
				const prefix = `repos/${project.slug}/${scope_id}/`;
				return matches.length === 1 || rel_path.replaceAll('\\', '/').startsWith(prefix);
			}
			case 'task':
				return (requirementOwners.get(scope_id) ?? runOwners.get(scope_id)) === project.id;
			default:
				return false;
		}
	});
}

export const PROPOSAL_TABS = ['Open', 'Approved', 'Rejected', 'Edited', 'All'] as const;
export type ProposalTab = (typeof PROPOSAL_TABS)[number];

export function filterMemoryProposals(
	proposals: MemoryProposal[],
	events: readonly MemoryAwarenessEvent[]
): Record<ProposalTab, MemoryProposal[]> {
	const edited = new Set(events.filter((e) => e.edited_block_sha256 != null).map((e) => e.proposal_id));
	const groups: Record<ProposalTab, MemoryProposal[]> = {
		Open: [], Approved: [], Rejected: [], Edited: [], All: proposals
	};
	for (const proposal of proposals) {
		switch (proposal.status) {
			case 'pending':
				groups.Open.push(proposal);
				break;
			case 'rejected':
				groups.Rejected.push(proposal);
				break;
			case 'accepted':
				groups[edited.has(proposal.id) ? 'Edited' : 'Approved'].push(proposal);
		}
	}
	return groups;
}

export function filterMemoryDocs(
	docs: readonly MemoryDoc[],
	layer: MemoryLayer | 'all',
	sourceKind: MemorySourceKind | 'all'
): MemoryDoc[] {
	return docs.filter((doc) => {
		if (layer !== 'all' && doc.layer !== layer) return false;
		if (sourceKind !== 'all' && doc.source_kind !== sourceKind) return false;
		return true;
	});
}

/**
 * Deterministic content-based revision signature for `memory_docs`.
 * Equivalent replacement snapshots from unrelated SSE `StateUpdated` refreshes produce the
 * identical signature, while actual promotions, edits, or reverts change it.
 */
export function memoryDocsRevision(docs: readonly MemoryDoc[]): string {
	return docs
		.map((d) =>
			[
				d.id,
				d.layer,
				d.source_kind,
				d.scope_id,
				d.rel_path,
				d.title,
				d.body,
				d.content_sha256,
				String(d.updated_at_ms)
			].join('\u001f')
		)
		.sort()
		.join('\u001e');
}

export function isAwarenessUnacknowledged(ev: MemoryAwarenessEvent): boolean {
	return ev.status === 'indexed' && ev.acknowledged_at_ms === null;
}

export function awarenessAttentionCount(events: readonly MemoryAwarenessEvent[]): number {
	return events.filter(isAwarenessUnacknowledged).length;
}

export interface CatalogCapabilityItem {
	name: string;
	kind: 'skill' | 'extension';
	personaIds: string[];
	personaNames: string[];
}

export interface PersonaMcpAuditRow {
	personaId: string;
	personaName: string;
	hasPersonaAdditions: boolean;
	servers: McpServerSpec[];
}

export interface SkillsExtensionsCatalog {
	skills: CatalogCapabilityItem[];
	extensions: CatalogCapabilityItem[];
	mcpAudit: PersonaMcpAuditRow[];
}

export function buildSkillsExtensionsCatalog(
	personas: readonly ResolvedPersona[]
): SkillsExtensionsCatalog {
	const skillMap = new Map<string, CatalogCapabilityItem>();
	const extMap = new Map<string, CatalogCapabilityItem>();

	const record = (
		map: Map<string, CatalogCapabilityItem>,
		name: string,
		kind: 'skill' | 'extension',
		persona: ResolvedPersona
	) => {
		const existing = map.get(name);
		if (existing) {
			if (!existing.personaIds.includes(persona.id)) {
				existing.personaIds.push(persona.id);
				existing.personaNames.push(persona.name);
			}
		} else {
			map.set(name, {
				name,
				kind,
				personaIds: [persona.id],
				personaNames: [persona.name]
			});
		}
	};

	const mcpAudit: PersonaMcpAuditRow[] = [];
	for (const persona of personas) {
		for (const skill of persona.skills) {
			record(skillMap, skill, 'skill', persona);
		}
		for (const ext of persona.extensions) {
			record(extMap, ext, 'extension', persona);
		}
		mcpAudit.push({
			personaId: persona.id,
			personaName: persona.name,
			hasPersonaAdditions: persona.mcp_allowlist.servers.length > 0,
			servers: persona.mcp_allowlist.servers
		});
	}

	const byUsageThenName = (a: CatalogCapabilityItem, b: CatalogCapabilityItem) =>
		b.personaIds.length - a.personaIds.length || a.name.localeCompare(b.name);

	return {
		skills: [...skillMap.values()].sort(byUsageThenName),
		extensions: [...extMap.values()].sort(byUsageThenName),
		mcpAudit: mcpAudit.sort((a, b) => a.personaId.localeCompare(b.personaId))
	};
}

export interface TelemetryRollup {
	totalRuns: number;
	totalCostUsd: number;
	totalInputTokens: number;
	totalOutputTokens: number;
	totalCacheReadTokens: number;
	totalFailovers: number;
	totalRetries: number;
}

export function computeTelemetryRollup(
	summaries: readonly RunTelemetrySummary[]
): TelemetryRollup {
	let totalCostUsd = 0;
	let totalInputTokens = 0;
	let totalOutputTokens = 0;
	let totalCacheReadTokens = 0;
	let totalFailovers = 0;
	let totalRetries = 0;

	for (const s of summaries) {
		totalCostUsd += s.total_cost_usd;
		totalInputTokens += s.total_input_tokens;
		totalOutputTokens += s.total_output_tokens;
		totalCacheReadTokens += s.total_cache_read_tokens;
		totalFailovers += s.model_failover_count;
		totalRetries += s.retry_count;
	}

	return {
		totalRuns: summaries.length,
		totalCostUsd,
		totalInputTokens,
		totalOutputTokens,
		totalCacheReadTokens,
		totalFailovers,
		totalRetries
	};
}

export interface WorkflowStageSummary {
	outerCount: number;
	changeLoopCount: number;
	humanGateCount: number;
	waitSensorCount: number;
	changeExecutionMode: ChangeExecutionMode | null;
}

export interface WorkflowDisplayMeta {
	summary: string;
	description: string | null;
	bestUse: string | null;
}

export const LEGACY_V1_WORKFLOW_META: WorkflowDisplayMeta = {
	summary: 'Legacy M1a 6-stage linear SDLC pipeline (single-PR).',
	description:
		'Versionless M1a single-PR workflow running Discover → Plan → Implement → Test → Review/Arch/Docs → PR/Deploy with interactive plan and pre-PR approval gates.',
	bestUse: 'Backwards-compatible single-PR runs or validating legacy M1a workflow behavior.'
};

export function getWorkflowDisplayMeta(spec: WorkflowSpecV2): WorkflowDisplayMeta {
	const summary =
		spec.summary?.trim() || spec.description?.trim() || spec.workflow_family || spec.id;
	const description = spec.description?.trim() || null;
	const bestUse = spec.best_use?.trim() || null;
	return { summary, description, bestUse };
}

export function summarizeWorkflowStages(spec: WorkflowSpecV2): WorkflowStageSummary {
	let outerCount = 0;
	let changeLoopCount = 0;
	let humanGateCount = 0;
	let waitSensorCount = 0;
	let changeExecutionMode: ChangeExecutionMode | null = null;

	const countStage = (stage: WorkflowStageSpecV2, insideLoop: boolean) => {
		if (insideLoop) changeLoopCount += 1;
		else outerCount += 1;
		if (stage.kind === 'human') humanGateCount += 1;
		if (stage.kind === 'wait') waitSensorCount += 1;
		if (stage.kind === 'change_loop') {
			changeExecutionMode = stage.execution ?? 'sequential';
		}
		for (const child of stage.stages) {
			countStage(child, true);
		}
	};

	for (const s of spec.stages) {
		countStage(s, false);
	}

	return { outerCount, changeLoopCount, humanGateCount, waitSensorCount, changeExecutionMode };
}

/**
 * Lossless structured MCP server draft preserving whitespace, pipes, and empty string arguments.
 */
export interface McpServerDraft {
	name: string;
	transport: 'command' | 'url';
	command: string;
	args: string[];
	url: string;
	envPassthroughText: string;
}

export interface PersonaFormDraft {
	id: string;
	name: string;
	role: string;
	system_instructions: string;
	/** One model per line in `provider/model-id:thinking` format (thinking optional, defaults to `medium`). */
	modelsText: string;
	/** String or numeric value (coerced safely so numeric input bindings can never throw). */
	max_transient_errors_before_failover: string | number;
	stage_budget_cap_usd: string;
	skillsText: string;
	extensionsText: string;
	mcpServers: McpServerDraft[];
}

const VALID_THINKING: readonly ThinkingLevel[] = [
	'off',
	'minimal',
	'low',
	'medium',
	'high',
	'xhigh',
	'max'
];

const utf8Encoder = new TextEncoder();

export function utf8ByteLength(value: string): number {
	return utf8Encoder.encode(value).length;
}

function hasControlChars(value: string): boolean {
	// Matches Rust `char::is_control()` (Unicode General Category Cc: U+0000..U+001F & U+007F..U+009F).
	return /\p{Cc}/u.test(value);
}

/**
 * Mirrors backend `is_valid_http_url`: strict RFC-3986 http(s) URL with valid host/IPv6,
 * no userinfo, no whitespace/control chars, ASCII-digit-only port 1..=65535, and <= 400 UTF-8 bytes.
 */
export function isValidHttpUrl(raw: string): boolean {
	if (utf8ByteLength(raw) > 400 || /\s/.test(raw) || hasControlChars(raw)) {
		return false;
	}
	if (!raw.startsWith('https://') && !raw.startsWith('http://')) {
		return false;
	}
	let parsed: URL;
	try {
		parsed = new URL(raw);
	} catch {
		return false;
	}
	if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
		return false;
	}
	if (parsed.username || parsed.password || !parsed.hostname) {
		return false;
	}
	// Reject explicit authority edge cases like leading '+' in port or userinfo '@' before host
	const rest = raw.slice(parsed.protocol.length + 2);
	const authority = rest.split(/[/?#]/, 1)[0] ?? '';
	if (!authority || authority.includes('@')) {
		return false;
	}
	if (authority.startsWith('[')) {
		const end = authority.indexOf(']');
		if (end === -1) return false;
		const after = authority.slice(end + 1);
		if (after.length > 0) {
			if (!after.startsWith(':')) return false;
			const portStr = after.slice(1);
			if (!/^\d+$/.test(portStr) || Number(portStr) < 1 || Number(portStr) > 65535) return false;
		}
	} else {
		const colonIdx = authority.lastIndexOf(':');
		if (colonIdx !== -1) {
			const host = authority.slice(0, colonIdx);
			const portStr = authority.slice(colonIdx + 1);
			if (
				!host ||
				host.includes(':') ||
				!/^\d+$/.test(portStr) ||
				Number(portStr) < 1 ||
				Number(portStr) > 65535
			) {
				return false;
			}
		}
		const bareHost = colonIdx !== -1 ? authority.slice(0, colonIdx) : authority;
		if (
			!bareHost ||
			!/^[A-Za-z0-9.-]+$/.test(bareHost) ||
			bareHost.startsWith('.') ||
			bareHost.endsWith('.') ||
			bareHost.includes('..') ||
			bareHost.split('.').some((l) => !l || l.startsWith('-') || l.endsWith('-'))
		) {
			return false;
		}
	}
	return true;
}

export function emptyMcpServerDraft(): McpServerDraft {
	return {
		name: '',
		transport: 'command',
		command: '',
		args: [],
		url: '',
		envPassthroughText: ''
	};
}

export function personaToFormDraft(persona: ResolvedPersona): PersonaFormDraft {
	return {
		id: persona.id,
		name: persona.name,
		role: persona.role,
		system_instructions: persona.system_instructions,
		modelsText: persona.models.map((m) => `${m.provider}/${m.id}:${m.thinking}`).join('\n'),
		max_transient_errors_before_failover: String(persona.max_transient_errors_before_failover),
		stage_budget_cap_usd:
			persona.stage_budget_cap_usd !== null ? String(persona.stage_budget_cap_usd) : '',
		skillsText: persona.skills.join(', '),
		extensionsText: persona.extensions.join(', '),
		mcpServers: persona.mcp_allowlist.servers.map((s) => ({
			name: s.name,
			transport: s.url && !s.command ? 'url' : 'command',
			command: s.command ?? '',
			args: [...s.args],
			url: s.url ?? '',
			envPassthroughText: s.env_passthrough.join(', ')
		}))
	};
}

export function emptyPersonaFormDraft(): PersonaFormDraft {
	return {
		id: '',
		name: '',
		role: '',
		system_instructions: '',
		modelsText: '',
		max_transient_errors_before_failover: '2',
		stage_budget_cap_usd: '',
		skillsText: '',
		extensionsText: 'factory-bridge.ts',
		mcpServers: []
	};
}

export function parsePersonaFormDraft(
	draft: PersonaFormDraft
): { ok: true; persona: ResolvedPersona } | { ok: false; error: string } {
	// Matches backend `validate_safe_id`: `[A-Za-z0-9_-]{1,128}` (no dots).
	const id = String(draft.id ?? '').trim();
	if (!id || !/^[A-Za-z0-9_-]{1,128}$/.test(id)) {
		return {
			ok: false,
			error: 'Persona ID must be 1–128 characters using only letters, digits, `_`, or `-`.'
		};
	}

	const name = String(draft.name ?? '').trim();
	if (!name || utf8ByteLength(name) > 120) {
		return { ok: false, error: 'Display name is required (1–120 UTF-8 bytes).' };
	}

	const role = String(draft.role ?? '').trim();
	if (!role || utf8ByteLength(role) > 400) {
		return { ok: false, error: 'Role summary is required (1–400 UTF-8 bytes).' };
	}

	const systemInstructions = String(draft.system_instructions ?? '').trim();
	if (utf8ByteLength(systemInstructions) > 16_000) {
		return { ok: false, error: 'System instructions exceed 16,000 UTF-8 bytes.' };
	}

	const modelLines = String(draft.modelsText ?? '')
		.split('\n')
		.map((l) => l.trim())
		.filter(Boolean);

	const models: ModelSpec[] = [];
	for (const line of modelLines) {
		const slashIdx = line.indexOf('/');
		if (slashIdx <= 0 || slashIdx === line.length - 1) {
			return {
				ok: false,
				error: `Invalid model entry "${line}". Expected provider/model-id:thinking.`
			};
		}
		const provider = line.slice(0, slashIdx).trim();
		const rest = line.slice(slashIdx + 1).trim();
		const colonIdx = rest.lastIndexOf(':');
		let modelId = rest;
		let thinking: ThinkingLevel = 'medium';
		if (colonIdx > 0) {
			const candidate = rest
				.slice(colonIdx + 1)
				.trim()
				.toLowerCase() as ThinkingLevel;
			if (!VALID_THINKING.includes(candidate)) {
				return {
					ok: false,
					error: `Unknown thinking level "${candidate}" in "${line}". Valid: ${VALID_THINKING.join(', ')}.`
				};
			}
			modelId = rest.slice(0, colonIdx).trim();
			thinking = candidate;
		}
		if (
			!provider ||
			utf8ByteLength(provider) > 80 ||
			/\s/.test(provider) ||
			provider.includes('/') ||
			hasControlChars(provider)
		) {
			return {
				ok: false,
				error: `Model provider "${provider}" must be 1–80 UTF-8 bytes without whitespace, "/", or control chars.`
			};
		}
		if (
			!modelId ||
			utf8ByteLength(modelId) > 120 ||
			/\s/.test(modelId) ||
			hasControlChars(modelId)
		) {
			return {
				ok: false,
				error: `Model ID "${modelId}" must be 1–120 UTF-8 bytes without whitespace or control chars.`
			};
		}
		models.push({ provider, id: modelId, thinking });
	}

	const failoverRaw = String(draft.max_transient_errors_before_failover ?? '').trim();
	const failoverNum = /^\d+$/.test(failoverRaw) ? Number(failoverRaw) : NaN;
	if (!Number.isInteger(failoverNum) || failoverNum < 1 || failoverNum > 20) {
		return { ok: false, error: 'Failover threshold must be an integer between 1 and 20.' };
	}

	let budgetCap: number | null = null;
	const budgetRaw = String(draft.stage_budget_cap_usd ?? '').trim();
	if (budgetRaw !== '') {
		const parsed = Number(budgetRaw);
		if (!Number.isFinite(parsed) || parsed < 0) {
			return { ok: false, error: 'Stage budget cap must be a non-negative number (or blank).' };
		}
		budgetCap = parsed;
	}

	const parseCsvTokens = (
		raw: string,
		label: string
	): { ok: true; values: string[] } | { ok: false; error: string } => {
		const seen = new Set<string>();
		const out: string[] = [];
		for (const part of String(raw ?? '').split(',')) {
			const v = part.trim();
			if (!v) continue;
			if (utf8ByteLength(v) > 120 || hasControlChars(v)) {
				return {
					ok: false,
					error: `${label} entry "${v}" must be 1–120 UTF-8 bytes without control characters.`
				};
			}
			if (v === '.' || v.includes('/') || v.includes('\\') || v.includes('..')) {
				return {
					ok: false,
					error: `${label} entry "${v}" cannot be "." or contain path separators or "..".`
				};
			}
			if (!seen.has(v)) {
				seen.add(v);
				out.push(v);
			}
		}
		return { ok: true, values: out };
	};

	const skills = parseCsvTokens(draft.skillsText, 'Skill');
	if (!skills.ok) return skills;
	const extensions = parseCsvTokens(draft.extensionsText, 'Extension');
	if (!extensions.ok) return extensions;

	const servers: McpServerSpec[] = [];
	const seenServerNames = new Set<string>();
	for (const srv of draft.mcpServers) {
		const srvName = String(srv.name ?? '').trim();
		if (
			!srvName ||
			utf8ByteLength(srvName) > 80 ||
			/\s/.test(srvName) ||
			hasControlChars(srvName)
		) {
			return {
				ok: false,
				error: `MCP server name "${srvName}" must be 1–80 UTF-8 bytes without whitespace or control chars.`
			};
		}
		if (seenServerNames.has(srvName)) {
			return { ok: false, error: `Duplicate MCP server name "${srvName}".` };
		}
		seenServerNames.add(srvName);

		let command: string | null = null;
		let url: string | null = null;
		let args: string[] = [];

		if (srv.transport === 'url') {
			const u = String(srv.url ?? '').trim();
			if (!isValidHttpUrl(u)) {
				return {
					ok: false,
					error: `MCP server "${srvName}" URL must be a valid http:// or https:// URL with a host.`
				};
			}
			url = u;
		} else {
			const cmd = String(srv.command ?? '').trim();
			if (!cmd || utf8ByteLength(cmd) > 240 || hasControlChars(cmd)) {
				return {
					ok: false,
					error: `MCP server "${srvName}" command must be 1–240 UTF-8 bytes without control chars.`
				};
			}
			for (const arg of srv.args) {
				if (utf8ByteLength(arg) > 400 || hasControlChars(arg)) {
					return {
						ok: false,
						error: `MCP server "${srvName}" contains an arg exceeding 400 UTF-8 bytes or containing control chars.`
					};
				}
			}
			command = cmd;
			args = [...srv.args];
		}

		const envPassthrough: string[] = [];
		const seenEnvs = new Set<string>();
		for (const rawEnv of String(srv.envPassthroughText ?? '').split(',')) {
			const envVar = rawEnv.trim();
			if (!envVar) continue;
			if (utf8ByteLength(envVar) > 120 || !/^[A-Za-z0-9_]+$/.test(envVar)) {
				return {
					ok: false,
					error: `MCP server "${srvName}" env_passthrough "${envVar}" must be 1–120 ASCII alphanumeric/_ characters.`
				};
			}
			if (!seenEnvs.has(envVar)) {
				seenEnvs.add(envVar);
				envPassthrough.push(envVar);
			}
		}

		servers.push({
			name: srvName,
			command,
			args,
			url,
			env_passthrough: envPassthrough
		});
	}

	return {
		ok: true,
		persona: {
			id,
			name,
			role,
			system_instructions: systemInstructions,
			models,
			max_transient_errors_before_failover: failoverNum,
			stage_budget_cap_usd: budgetCap,
			skills: skills.values,
			extensions: extensions.values,
			mcp_allowlist: { servers }
		}
	};
}
