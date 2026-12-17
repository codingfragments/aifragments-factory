import type {
	MemoryAwarenessEvent,
	MemoryDoc,
	MemoryLayer,
	MemorySourceKind,
	ModelSpec,
	McpServerSpec,
	ResolvedPersona,
	RunTelemetrySummary,
	ThinkingLevel,
	WorkflowSpecV2,
	WorkflowStageSpecV2
} from './generated';

export type GovernanceTier = 'strict_pr' | 'approval_gate' | 'auto_with_awareness';

export interface MemoryDimensionMeta {
	layer: MemoryLayer;
	label: string;
	shortLabel: string;
	governance: GovernanceTier;
	governanceLabel: string;
	description: string;
}

/**
 * Canonical 6-dimension Orthogonal Hybrid Memory matrix (RFC-004 §8).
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
	defaultDisabled: boolean;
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
			defaultDisabled: persona.mcp_allowlist.servers.length === 0,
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
}

export function summarizeWorkflowStages(spec: WorkflowSpecV2): WorkflowStageSummary {
	let outerCount = 0;
	let changeLoopCount = 0;
	let humanGateCount = 0;
	let waitSensorCount = 0;

	const countStage = (stage: WorkflowStageSpecV2, insideLoop: boolean) => {
		if (insideLoop) changeLoopCount += 1;
		else outerCount += 1;
		if (stage.kind === 'human') humanGateCount += 1;
		if (stage.kind === 'wait') waitSensorCount += 1;
		for (const child of stage.stages) {
			countStage(child, true);
		}
	};

	for (const s of spec.stages) {
		countStage(s, false);
	}

	return { outerCount, changeLoopCount, humanGateCount, waitSensorCount };
}

export interface PersonaFormDraft {
	id: string;
	name: string;
	role: string;
	system_instructions: string;
	/** One model per line in `provider/model-id:thinking` format (thinking optional, defaults to `medium`). */
	modelsText: string;
	max_transient_errors_before_failover: string;
	stage_budget_cap_usd: string;
	skillsText: string;
	extensionsText: string;
	/** Optional MCP server specs, one per line: `name|command|arg1 arg2|ENV1,ENV2` or `name|https://url|ENV1,ENV2`. */
	mcpServersText: string;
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
		mcpServersText: persona.mcp_allowlist.servers
			.map((s) => {
				const envs = s.env_passthrough.join(',');
				if (s.url) {
					return `${s.name}|${s.url}|${envs}`;
				}
				return `${s.name}|${s.command ?? ''}|${s.args.join(' ')}|${envs}`;
			})
			.join('\n')
	};
}

export function emptyPersonaFormDraft(): PersonaFormDraft {
	return {
		id: '',
		name: '',
		role: '',
		system_instructions: '',
		modelsText: 'anthropic/claude-sonnet-4-6:high\nopenai/gpt-6.3-astra:high',
		max_transient_errors_before_failover: '2',
		stage_budget_cap_usd: '2.50',
		skillsText: '',
		extensionsText: 'factory-bridge.ts',
		mcpServersText: ''
	};
}

export function parsePersonaFormDraft(
	draft: PersonaFormDraft
): { ok: true; persona: ResolvedPersona } | { ok: false; error: string } {
	const id = draft.id.trim();
	if (!id || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$/.test(id)) {
		return {
			ok: false,
			error: 'Persona ID must be 1–80 slug characters (letters, digits, ., _, -).'
		};
	}

	const name = draft.name.trim();
	if (!name || name.length > 120) {
		return { ok: false, error: 'Display name is required (1–120 characters).' };
	}

	const role = draft.role.trim();
	if (!role || role.length > 400) {
		return { ok: false, error: 'Role summary is required (1–400 characters).' };
	}

	const modelLines = draft.modelsText
		.split('\n')
		.map((l) => l.trim())
		.filter(Boolean);
	if (modelLines.length === 0) {
		return {
			ok: false,
			error: 'Provide at least one model in `provider/model-id:thinking` format.'
		};
	}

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
			const candidate = rest.slice(colonIdx + 1).trim().toLowerCase() as ThinkingLevel;
			if (!VALID_THINKING.includes(candidate)) {
				return {
					ok: false,
					error: `Unknown thinking level "${candidate}" in "${line}". Valid: ${VALID_THINKING.join(', ')}.`
				};
			}
			modelId = rest.slice(0, colonIdx).trim();
			thinking = candidate;
		}
		if (!provider || !modelId || /\s/.test(provider) || /\s/.test(modelId)) {
			return {
				ok: false,
				error: `Model entry "${line}" cannot contain whitespace in provider or model id.`
			};
		}
		models.push({ provider, id: modelId, thinking });
	}

	const failoverNum = Number(draft.max_transient_errors_before_failover.trim());
	if (!Number.isInteger(failoverNum) || failoverNum < 1 || failoverNum > 20) {
		return { ok: false, error: 'Failover threshold must be an integer between 1 and 20.' };
	}

	let budgetCap: number | null = null;
	if (draft.stage_budget_cap_usd.trim() !== '') {
		const parsed = Number(draft.stage_budget_cap_usd.trim());
		if (!Number.isFinite(parsed) || parsed < 0) {
			return { ok: false, error: 'Stage budget cap must be a non-negative number (or blank).' };
		}
		budgetCap = parsed;
	}

	const parseCsvTokens = (raw: string, label: string): { ok: true; values: string[] } | { ok: false; error: string } => {
		const seen = new Set<string>();
		const out: string[] = [];
		for (const part of raw.split(',')) {
			const v = part.trim();
			if (!v) continue;
			if (v.includes('/') || v.includes('\\') || v.includes('..')) {
				return { ok: false, error: `${label} entry "${v}" cannot contain path separators or "..".` };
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
	const mcpLines = draft.mcpServersText
		.split('\n')
		.map((l) => l.trim())
		.filter(Boolean);
	for (const line of mcpLines) {
		const parts = line.split('|').map((p) => p.trim());
		const srvName = parts[0] ?? '';
		const target = parts[1] ?? '';
		if (!srvName || /\s/.test(srvName)) {
			return { ok: false, error: `Invalid MCP server name in "${line}".` };
		}
		if (seenServerNames.has(srvName)) {
			return { ok: false, error: `Duplicate MCP server name "${srvName}".` };
		}
		seenServerNames.add(srvName);
		if (!target) {
			return {
				ok: false,
				error: `MCP server "${srvName}" requires a command or http(s) URL after "|".`
			};
		}
		const isUrl = target.startsWith('https://') || target.startsWith('http://');
		const args = isUrl ? [] : (parts[2] ?? '').split(/\s+/).filter(Boolean);
		const envField = isUrl ? (parts[2] ?? '') : (parts[3] ?? '');
		const envPassthrough = envField
			.split(',')
			.map((e) => e.trim())
			.filter(Boolean);
		for (const envVar of envPassthrough) {
			if (!/^[A-Za-z0-9_]+$/.test(envVar)) {
				return {
					ok: false,
					error: `MCP server "${srvName}" env_passthrough "${envVar}" must be an env var name (A-Z, 0-9, _).`
				};
			}
		}
		servers.push({
			name: srvName,
			command: isUrl ? null : target,
			args,
			url: isUrl ? target : null,
			env_passthrough: envPassthrough
		});
	}

	return {
		ok: true,
		persona: {
			id,
			name,
			role,
			system_instructions: draft.system_instructions.trim(),
			models,
			max_transient_errors_before_failover: failoverNum,
			stage_budget_cap_usd: budgetCap,
			skills: skills.values,
			extensions: extensions.values,
			mcp_allowlist: { servers }
		}
	};
}
