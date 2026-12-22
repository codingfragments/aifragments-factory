import type {
	HarnessAgentDirMode,
	HarnessCatalogSnapshot,
	HarnessKind,
	HarnessModelInfo,
	HarnessModelSource,
	HarnessProfile,
	HarnessTestStatus,
	ModelSpec,
	Node,
	Project,
	Repository,
	ResolvedPersona
} from './generated';

export type PersonaAlignmentStatus =
	| 'aligned'
	| 'direct_api_warning'
	| 'missing_model'
	| 'unknown_harness'
	| 'catalog_unloaded';

export type ModelResolutionSource = 'persona_mapping' | 'harness_default' | 'persona_legacy';

export interface PersonaModelAlignment {
	harnessId: string;
	effectiveModels: ModelSpec[];
	modelSource: ModelResolutionSource;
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

/**
 * Resolve the effective model chain for `persona` when executing on `profile`:
 * 1. `profile.persona_models[persona.id]` (explicit mapping owned by the Harness Profile)
 * 2. `profile.default_models` (Harness default fallback chain for unmapped Personas)
 * 3. `persona.models` (backward-compatible legacy fallback)
 */
export function resolveModelsForPersonaOnHarness(
	profile: HarnessProfile | undefined,
	persona: ResolvedPersona
): { models: ModelSpec[]; source: ModelResolutionSource } {
	if (profile) {
		const explicit = profile.persona_models?.[persona.id];
		if (explicit && explicit.length > 0) {
			return { models: explicit, source: 'persona_mapping' };
		}
		if (profile.default_models && profile.default_models.length > 0) {
			return { models: profile.default_models, source: 'harness_default' };
		}
	}
	return { models: persona.models, source: 'persona_legacy' };
}

export function auditPersonaOnHarness(
	profile: HarnessProfile,
	persona: ResolvedPersona,
	catalog: HarnessCatalogSnapshot | undefined
): PersonaModelAlignment {
	const { models: effectiveModels, source: modelSource } = resolveModelsForPersonaOnHarness(
		profile,
		persona
	);
	if (effectiveModels.length === 0) {
		return {
			harnessId: profile.id,
			effectiveModels,
			modelSource,
			status: 'missing_model',
			messages: [`No models configured for \`${persona.id}\` on \`${profile.id}\`.`]
		};
	}
	if (!catalog) {
		return {
			harnessId: profile.id,
			effectiveModels,
			modelSource,
			status: 'catalog_unloaded',
			messages: [`Catalog for \`${profile.id}\` not loaded yet.`]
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
			harnessId: profile.id,
			effectiveModels,
			modelSource,
			status: 'missing_model',
			messages: [`Not found in \`${profile.id}\` catalog: ${missing.join(', ')}`]
		};
	}
	if (directBypass.length > 0) {
		return {
			harnessId: profile.id,
			effectiveModels,
			modelSource,
			status: 'direct_api_warning',
			messages: [
				`Uses direct builtin API instead of custom/gateway provider: ${directBypass.join(', ')}`
			]
		};
	}
	return {
		harnessId: profile.id,
		effectiveModels,
		modelSource,
		status: 'aligned',
		messages: [`All ${effectiveModels.length} model(s) verified in \`${profile.id}\` catalog.`]
	};
}

export function auditPersonaModelAlignment(
	persona: ResolvedPersona,
	profiles: HarnessProfile[],
	catalogs: Record<string, HarnessCatalogSnapshot | undefined>,
	targetHarnessId = 'pi-plain'
): PersonaModelAlignment {
	const harnessId = targetHarnessId || 'pi-plain';
	const profile = profiles.find((p) => p.id === harnessId);
	if (!profile) {
		return {
			harnessId,
			effectiveModels: persona.models,
			modelSource: 'persona_legacy',
			status: 'unknown_harness',
			messages: [`Target harness \`${harnessId}\` is not configured.`]
		};
	}
	return auditPersonaOnHarness(profile, persona, catalogs[harnessId]);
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
		declined_skills: [],
		declined_extensions: [],
		declined_mcp_servers: [],
		declined_personas: [],
		stage_env: {},
		env_passthrough: [],
		mcp_allowlist: { servers: [] },
		enabled_models: [],
		default_models: [],
		persona_models: {},
		writable_dirs: [],
		catalog_refresh: null
	};
}

export function nodeProvidesHarness(node: Node | undefined, harnessId: string): boolean {
	if (!node) return false;
	const list = node.provided_harnesses ?? [];
	return list.length === 0 || list.includes(harnessId);
}

export function harnessesForNode(node: Node | undefined, profiles: HarnessProfile[]): HarnessProfile[] {
	if (!node) return profiles;
	return profiles.filter((p) => nodeProvidesHarness(node, p.id));
}

export function nodesForHarness(harnessId: string, nodes: Node[]): Node[] {
	return nodes.filter((n) => nodeProvidesHarness(n, harnessId));
}

export interface ProjectRepoCwdOption {
	label: string;
	path: string;
	projectId: string;
	repoSlug: string;
}

export function collectProjectRepoCwdOptions(
	projects: Project[],
	repositories: Repository[]
): ProjectRepoCwdOption[] {
	const projectNames = new Map(projects.map((p) => [p.id, p.name]));
	const seenPaths = new Set<string>();
	const options: ProjectRepoCwdOption[] = [];
	for (const repo of repositories) {
		const path = repo.local_path?.trim();
		if (!path || seenPaths.has(path)) continue;
		seenPaths.add(path);
		const projectName = projectNames.get(repo.project_id) ?? repo.project_id;
		options.push({
			label: `${projectName} / ${repo.slug}`,
			path,
			projectId: repo.project_id,
			repoSlug: repo.slug
		});
	}
	return options;
}

export function harnessTestStatusBadge(
	status: HarnessTestStatus,
	exitCode: number | null
): { label: string; tone: 'green' | 'amber' | 'red' | 'muted' } {
	switch (status) {
		case 'running':
			return { label: 'running', tone: 'green' };
		case 'exited':
			return {
				label: exitCode != null ? `exited (${exitCode})` : 'exited',
				tone: exitCode === 0 ? 'muted' : 'red'
			};
		case 'missing':
			return { label: 'missing', tone: 'amber' };
		case 'stopped':
			return { label: 'stopped', tone: 'muted' };
	}
}

export function isWorkflowExecutableHarness(profile: HarnessProfile): boolean {
	return profile.kind === 'pi';
}

/**
 * Compute the exact `harness_id` payload for `POST /api/requirements/{id}/start`:
 * - Explicit override selected -> send that override.
 * - "Default" (`''`) selected while the queued requirement had a stored `preferred_harness_id` ->
 *   explicitly send `effectiveDefault` so the daemon does NOT silently reuse `preferred_harness_id`!
 * - "Default" (`''`) selected with no stored preference -> omit (`undefined`) so daemon resolves default.
 */
export function resolveQueuedStartHarnessId(
	selectedOverride: string,
	storedPreferred: string | null | undefined,
	effectiveDefault: string
): string | undefined {
	const trimmed = selectedOverride.trim();
	if (trimmed) return trimmed;
	if (storedPreferred && storedPreferred.trim()) {
		return effectiveDefault;
	}
	return undefined;
}

/**
 * Check whether a target working directory belongs to a registered repository whose owning
 * Project explicitly enables `trust_project_pi`. Matches daemon policy enforcement.
 */
export function cwdAllowsProjectTrust(
	cwd: string | null | undefined,
	projects: Project[],
	repositories: Repository[]
): boolean {
	const raw = cwd?.trim();
	if (!raw) return false;
	const norm = raw.replace(/\/+$/, '') || '/';
	const projectById = new Map(projects.map((p) => [p.id, p]));
	const matchedProjectIds = new Set<string>();
	for (const repo of repositories) {
		const repoRaw = repo.local_path?.trim();
		if (!repoRaw) continue;
		const repoNorm = repoRaw.replace(/\/+$/, '') || '/';
		if (norm === repoNorm || norm.startsWith(`${repoNorm}/`)) {
			matchedProjectIds.add(repo.project_id);
		}
	}
	if (matchedProjectIds.size === 0) return false;
	for (const pid of matchedProjectIds) {
		if (!projectById.get(pid)?.trust_project_pi) return false;
	}
	return true;
}
