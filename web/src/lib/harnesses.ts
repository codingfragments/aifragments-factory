import type {
	HarnessAgentDirMode,
	HarnessCatalogSnapshot,
	HarnessKind,
	HarnessModelInfo,
	HarnessModelSource,
	HarnessProfile,
	ModelSpec,
	ResolvedPersona
} from './generated';

export type PersonaAlignmentStatus =
	| 'aligned'
	| 'direct_api_warning'
	| 'missing_model'
	| 'unknown_harness'
	| 'catalog_unloaded';

export interface PersonaModelAlignment {
	harnessId: string;
	effectiveModels: ModelSpec[];
	status: PersonaAlignmentStatus;
	messages: string[];
}

export function harnessKindLabel(kind: HarnessKind): string {
	switch (kind) {
		case 'pi':
			return 'Pi (Live)';
		case 'codex':
			return 'Codex (M3)';
		case 'claude_code':
			return 'Claude Code (M3)';
		case 'custom_pty':
			return 'Custom PTY';
	}
}

export function agentDirModeLabel(mode: HarnessAgentDirMode): string {
	return mode === 'factory_managed' ? 'Factory Managed' : 'Host Symlink';
}

export function formatContextWindow(tokens: number | null | undefined): string {
	if (!tokens || tokens <= 0) return '—';
	if (tokens >= 1_000_000) {
		const m = tokens / 1_000_000;
		return `${Number.isInteger(m) ? m : m.toFixed(1)}M`;
	}
	return `${Math.round(tokens / 1_000)}k`;
}

export function formatModelCost(
	input: number | null | undefined,
	output: number | null | undefined
): string {
	if (input == null && output == null) return '—';
	const i = input != null ? `${input}` : '?';
	const o = output != null ? `${output}` : '?';
	return `${i} / ${o} USD/1M`;
}

/**
 * Split a qualified model identifier (`provider/model-id`) on the FIRST `/` only,
 * preserving slashes inside gateway model IDs (e.g. `gw-anthropic/anthropic/claude-sonnet-5-5`).
 */
export function splitQualifiedModelId(qualified: string): { provider: string; id: string } | null {
	const trimmed = qualified.trim();
	const idx = trimmed.indexOf('/');
	if (idx <= 0 || idx === trimmed.length - 1) return null;
	return {
		provider: trimmed.slice(0, idx),
		id: trimmed.slice(idx + 1)
	};
}

export function effectivePersonaModels(persona: ResolvedPersona, harnessId: string): ModelSpec[] {
	const override = persona.harness_model_overrides?.[harnessId];
	if (override && override.length > 0) {
		return override;
	}
	return persona.models;
}

export function auditPersonaModelAlignment(
	persona: ResolvedPersona,
	profiles: HarnessProfile[],
	catalogs: Record<string, HarnessCatalogSnapshot | undefined>
): PersonaModelAlignment {
	const harnessId = persona.default_harness_id || 'pi-plain';
	const effectiveModels = effectivePersonaModels(persona, harnessId);
	const profile = profiles.find((p) => p.id === harnessId);
	if (!profile) {
		return {
			harnessId,
			effectiveModels,
			status: 'unknown_harness',
			messages: [`Target harness \`${harnessId}\` is not configured.`]
		};
	}

	const catalog = catalogs[harnessId];
	if (!catalog) {
		return {
			harnessId,
			effectiveModels,
			status: 'catalog_unloaded',
			messages: [`Catalog for \`${harnessId}\` not loaded yet.`]
		};
	}

	const byQualified = new Map(catalog.models.map((m) => [m.qualified_id, m]));
	const hasCustomGateway = catalog.models.some((m) => m.source === 'custom');
	const missing: string[] = [];
	const directBypass: string[] = [];

	for (const spec of effectiveModels) {
		const qid = `${spec.provider}/${spec.id}`;
		const found = byQualified.get(qid);
		if (!found) {
			missing.push(qid);
		} else if (hasCustomGateway && found.source === 'builtin') {
			directBypass.push(qid);
		}
	}

	if (missing.length > 0) {
		return {
			harnessId,
			effectiveModels,
			status: 'missing_model',
			messages: [
				`Not found in \`${harnessId}\` catalog: ${missing.join(', ')}`
			]
		};
	}
	if (directBypass.length > 0) {
		return {
			harnessId,
			effectiveModels,
			status: 'direct_api_warning',
			messages: [
				`Uses direct builtin API instead of custom/gateway provider: ${directBypass.join(', ')}`
			]
		};
	}
	return {
		harnessId,
		effectiveModels,
		status: 'aligned',
		messages: [`All ${effectiveModels.length} model(s) verified in \`${harnessId}\` catalog.`]
	};
}

export interface ModelFilterOptions {
	query?: string;
	source?: 'all' | HarnessModelSource;
	reasoningOnly?: boolean;
	curatedOnly?: boolean;
}

export function filterHarnessModels(
	models: HarnessModelInfo[],
	opts: ModelFilterOptions
): HarnessModelInfo[] {
	const q = (opts.query ?? '').trim().toLowerCase();
	return models.filter((m) => {
		if (opts.source && opts.source !== 'all' && m.source !== opts.source) return false;
		if (opts.reasoningOnly && !m.reasoning) return false;
		if (opts.curatedOnly && !m.curated) return false;
		if (!q) return true;
		return (
			m.qualified_id.toLowerCase().includes(q) ||
			m.name.toLowerCase().includes(q) ||
			m.provider.toLowerCase().includes(q) ||
			(m.base_url_host ?? '').toLowerCase().includes(q)
		);
	});
}

/**
 * Proxy-safe deep clone for JSON-serializable DTOs (avoids browser `DataCloneError`
 * when cloning Svelte 5 `$state` reactive proxies via `structuredClone`).
 */
export function deepClonePlain<T>(value: T): T {
	return JSON.parse(JSON.stringify(value)) as T;
}

export function emptyHarnessProfileDraft(): HarnessProfile {
	return {
		id: '',
		name: '',
		description: '',
		kind: 'pi',
		binary: 'pi',
		builtin: false,
		agent_dir_mode: 'factory_managed',
		managed_agent_dir: null,
		host_symlinks: [],
		extra_extensions: [],
		extra_skills: [],
		stage_env: {},
		env_passthrough: [],
		mcp_allowlist: { servers: [] },
		enabled_models: [],
		writable_dirs: [],
		catalog_refresh: null
	};
}
