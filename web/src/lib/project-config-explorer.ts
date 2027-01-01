import type {
	FactorySnapshot,
	HarnessFallbackRule,
	HarnessProfile,
	McpServerSpec,
	Node,
	NodeGroup,
	PluginRecord,
	Project,
	Repository,
	WorkflowSpecV2
} from './generated';
import {
	isWorkflowExecutableHarness,
	nodeProvidesHarness,
	resolveModelsForPersonaOnHarness
} from './harnesses';

/** Canonical personas referenced by the built-in 6-stage `default-sdlc-v1` workflow (`workflow.rs:605–638`). */
const LEGACY_V1_PERSONA_IDS = new Set([
	'staff-explorer',
	'staff-architect',
	'careful-implementer',
	'test-verifier',
	'adversarial-reviewer',
	'release-operator'
]);

function ordinalCompare(a: string, b: string): number {
	return a < b ? -1 : a > b ? 1 : 0;
}

export interface ExplorerWorkflowStage {
	id: string;
	label: string;
	kind: string;
	persona: string | null;
	harnessOverride: string | null;
	outputs: string[];
}

export interface ExplorerEffectiveMcpServer {
	name: string;
	transport: string;
	envPassthrough: string[];
	origin: 'harness_type' | 'harness_profile' | 'persona';
}

export interface ExplorerPersonaResolution {
	personaId: string;
	name: string;
	role: string;
	eligibilityStatus: 'eligible' | 'declined' | 'missing_models';
	fallbackTargets: string[];
	resolvedModels: string[];
	modelSource: 'harness_override' | 'harness_default' | 'persona_default' | 'none';
	budgetCapUsd: number | null;
	effectiveMcpServers: ExplorerEffectiveMcpServer[];
}

export interface ExplorerRepoSummary {
	repo: Repository;
	docCount: number;
}

export interface ProjectConfigExplorerOptions {
	workflowsLoaded?: boolean;
	workflowsError?: string | null;
}

export interface ProjectConfigExplorerModel {
	project: Project;
	workflow: {
		id: string;
		isLegacyV1: boolean;
		catalogLoading: boolean;
		catalogError: string | null;
		missingInCatalog: boolean;
		spec: WorkflowSpecV2 | null;
		stages: ExplorerWorkflowStage[];
	};
	harness: {
		effectiveId: string;
		source: 'project_override' | 'factory_default';
		profile: HarnessProfile | null;
		baseMcpServers: ExplorerEffectiveMcpServer[];
		onlineEligibleNodes: Node[];
		offlineCompatibleNodes: Node[];
		qualifyingNodeGroups: NodeGroup[];
		applicableFallbackRules: HarnessFallbackRule[];
	};
	personas: ExplorerPersonaResolution[];
	memory: {
		memoryRoot: string;
		templates: { slug: string; docCount: number; skillCount: number }[];
		trustProjectPi: boolean;
		trustProjectWorkflows: boolean;
		strictArchBlocking: boolean;
		countsByLayer: Record<string, number>;
		totalApplicableDocs: number;
		repos: ExplorerRepoSummary[];
	};
	mcpPolicy: {
		note: string;
		baseServerCount: number;
	};
	plugins: PluginRecord[];
}

function flattenWorkflowStages(spec: WorkflowSpecV2): ExplorerWorkflowStage[] {
	const out: ExplorerWorkflowStage[] = [];
	for (const st of spec.stages) {
		out.push({
			id: st.id,
			label: st.label ?? st.id,
			kind: st.kind,
			persona: st.persona ?? null,
			harnessOverride: st.harness ?? null,
			outputs: st.outputs ?? []
		});
		if (st.stages && st.stages.length > 0) {
			for (const sub of st.stages) {
				out.push({
					id: `${st.id}/${sub.id}`,
					label: sub.label ?? sub.id,
					kind: sub.kind,
					persona: sub.persona ?? null,
					harnessOverride: sub.harness ?? null,
					outputs: sub.outputs ?? []
				});
			}
		}
	}
	return out;
}

function formatMcpTransport(s: McpServerSpec): string {
	if (s.url) return s.url;
	if (s.command) return `${s.command} ${(s.args ?? []).join(' ')}`.trim();
	return 'stdio';
}

/**
 * Exact TypeScript mirror of `crates/factory-domain/src/harness.rs::resolve_effective_harness_capabilities`
 * for MCP servers: `(harness_type.mcp_servers - profile.declined_mcp_servers) + profile.extra_mcp_servers + persona.mcp_allowlist.servers`
 * merged by `server.name` (last layer wins).
 */
function mergeEffectiveMcpServers(
	typeServers: McpServerSpec[],
	declinedNames: string[],
	profileExtras: McpServerSpec[],
	personaServers: McpServerSpec[]
): ExplorerEffectiveMcpServer[] {
	const declined = new Set(declinedNames);
	const byName = new Map<string, ExplorerEffectiveMcpServer>();

	for (const s of typeServers) {
		if (declined.has(s.name)) continue;
		byName.set(s.name, {
			name: s.name,
			transport: formatMcpTransport(s),
			envPassthrough: s.env_passthrough ?? [],
			origin: 'harness_type'
		});
	}
	for (const s of profileExtras) {
		byName.set(s.name, {
			name: s.name,
			transport: formatMcpTransport(s),
			envPassthrough: s.env_passthrough ?? [],
			origin: 'harness_profile'
		});
	}
	for (const s of personaServers) {
		byName.set(s.name, {
			name: s.name,
			transport: formatMcpTransport(s),
			envPassthrough: s.env_passthrough ?? [],
			origin: 'persona'
		});
	}
	return [...byName.values()].sort((a, b) => ordinalCompare(a.name, b.name));
}

/**
 * Pure, read-only resolver computing the effective per-Project configuration for the Factory Hub
 * Project Config Explorer (`#33` / Track 1B PR 1). Zero mutations, zero raw secret exposure.
 */
export function buildProjectConfigExplorerModel(
	snapshot: FactorySnapshot,
	workflows: WorkflowSpecV2[],
	projectId: string,
	options: ProjectConfigExplorerOptions = {}
): ProjectConfigExplorerModel | null {
	const project = snapshot.projects.find((p) => p.id === projectId);
	if (!project) return null;

	const workflowsLoaded = options.workflowsLoaded ?? true;
	const workflowsError = options.workflowsError ?? null;

	const workflowId = project.workflow_id || 'default-sdlc-v1';
	const isLegacyV1 = workflowId === 'default-sdlc-v1';
	const workflowSpec = isLegacyV1
		? null
		: (workflows.find((w) => w.id === workflowId) ?? null);
	// P2: Never flag an unloaded/errored catalog as a missing workflow!
	const catalogLoading = !isLegacyV1 && !workflowsLoaded && !workflowsError;
	const missingInCatalog =
		!isLegacyV1 && workflowsLoaded && !workflowsError && workflowSpec === null;
	const flattenedStages = workflowSpec ? flattenWorkflowStages(workflowSpec) : [];

	const hasProjectHarness = Boolean(project.default_harness_id?.trim());
	const effectiveHarnessId =
		project.default_harness_id?.trim() || snapshot.default_harness_id || 'pi-plain';
	const harnessProfile =
		(snapshot.harness_profiles ?? []).find((h) => h.id === effectiveHarnessId) ?? null;
	const harnessTypeCfg = harnessProfile
		? ((snapshot.harness_types ?? []).find((t) => t.kind === harnessProfile.kind) ?? null)
		: null;

	// P1 #2: Distinguish online eligible nodes from offline compatible nodes, and require at least
	// one online eligible member node for a NodeGroup to qualify!
	const compatibleNodes = snapshot.nodes.filter((n) => nodeProvidesHarness(n, effectiveHarnessId));
	const onlineEligibleNodes = compatibleNodes.filter((n) => n.health.status === 'online');
	const offlineCompatibleNodes = compatibleNodes.filter((n) => n.health.status !== 'online');
	const onlineEligibleNodeIds = new Set(onlineEligibleNodes.map((n) => n.id));
	const qualifyingNodeGroups = (snapshot.node_groups ?? []).filter(
		(g) =>
			(g.provided_harnesses.length === 0 || g.provided_harnesses.includes(effectiveHarnessId)) &&
			g.node_ids.some((nid) => onlineEligibleNodeIds.has(nid))
	);

	// P1 #3 & P2: Filter fallback rules to this effective source harness with Rust's exact ordinal (priority, id) order!
	const applicableFallbackRules = (snapshot.harness_fallback_rules ?? [])
		.filter((r) => r.enabled && (!r.from_harness_id || r.from_harness_id === effectiveHarnessId))
		.sort((a, b) => a.priority - b.priority || ordinalCompare(a.id, b.id));

	// P1 #1: Compute base harness MCP servers (`harness_type.mcp_allowlist - declined + profile.mcp_allowlist`)!
	const typeMcp = harnessTypeCfg?.mcp_allowlist?.servers ?? [];
	const declinedMcp = harnessProfile?.declined_mcp_servers ?? [];
	const profileExtraMcp = harnessProfile?.mcp_allowlist?.servers ?? [];
	const baseMcpServers = mergeEffectiveMcpServers(typeMcp, declinedMcp, profileExtraMcp, []);

	const profilesById = new Map((snapshot.harness_profiles ?? []).map((h) => [h.id, h]));
	const declinedPersonas = new Set(harnessProfile?.declined_personas ?? []);
	const personas: ExplorerPersonaResolution[] = snapshot.personas.map((persona) => {
		const res = resolveModelsForPersonaOnHarness(harnessProfile ?? undefined, persona);
		const modelSource: ExplorerPersonaResolution['modelSource'] =
			res.models.length === 0
				? 'none'
				: res.source === 'persona_mapping'
					? 'harness_override'
					: res.source === 'harness_default'
						? 'harness_default'
						: 'persona_default';

		const eligibilityStatus: ExplorerPersonaResolution['eligibilityStatus'] = declinedPersonas.has(
			persona.id
		)
			? 'declined'
			: res.models.length === 0
				? 'missing_models'
				: 'eligible';

		// P1 #3: Filter fallback candidate targets by exact Rust compatibility (profile exists,
		// workflow-executable Pi kind, does not decline persona, and resolves >= 1 model)!
		const fallbackTargets: string[] = [];
		if (eligibilityStatus !== 'eligible') {
			for (const rule of applicableFallbackRules) {
				if (rule.persona_id !== '*' && rule.persona_id !== persona.id) continue;
				for (const targetId of rule.target_harness_ids) {
					const targetProfile = profilesById.get(targetId);
					if (!targetProfile || !isWorkflowExecutableHarness(targetProfile)) continue;
					if ((targetProfile.declined_personas ?? []).includes(persona.id)) continue;
					const targetModels = resolveModelsForPersonaOnHarness(targetProfile, persona);
					if (targetModels.models.length === 0) continue;
					if (!fallbackTargets.includes(targetId)) {
						fallbackTargets.push(targetId);
					}
				}
			}
		}

		const effectiveMcpServers = mergeEffectiveMcpServers(
			typeMcp,
			declinedMcp,
			profileExtraMcp,
			persona.mcp_allowlist?.servers ?? []
		);

		return {
			personaId: persona.id,
			name: persona.name,
			role: persona.role,
			eligibilityStatus,
			fallbackTargets,
			resolvedModels: res.models.map((m) => `${m.provider}/${m.id} (${m.thinking})`),
			modelSource,
			budgetCapUsd: persona.stage_budget_cap_usd ?? null,
			effectiveMcpServers
		};
	});

	// P1 #4: Scope project-applicable memory counts strictly to this project's real runtime scopes!
	const projectRepos = snapshot.repositories.filter((r) => r.project_id === project.id);
	const otherRepoSlugs = new Set(
		snapshot.repositories.filter((r) => r.project_id !== project.id).map((r) => r.slug)
	);
	const projectReqIds = new Set(
		snapshot.requirements.filter((r) => r.project_id === project.id).map((r) => r.id)
	);
	const projectRunIds = new Set(
		snapshot.runs.filter((r) => projectReqIds.has(r.requirement_id)).map((r) => r.id)
	);
	const activeWorkflowFamily = workflowSpec?.workflow_family ?? (isLegacyV1 ? 'feature-sdlc' : null);
	// P1 #4: Resolve exact workflow persona scope (v2 stages, legacy 6-stage set, or empty when unknown/unloaded).
	const workflowPersonaIds: Set<string> = workflowSpec
		? new Set(flattenedStages.map((s) => s.persona).filter((p): p is string => Boolean(p)))
		: isLegacyV1
			? LEGACY_V1_PERSONA_IDS
			: new Set<string>();

	const templates = new Map(project.memory_templates.map((slug) => [
		slug, { slug, docCount: 0, skillCount: 0 }
	]));
	const countsByLayer: Record<string, number> = {
		project_template: 0,
		global: 0,
		project: 0,
		repository: 0,
		workflow_type: 0,
		persona: 0,
		task: 0
	};
	const repoDocCounts = new Map<string, number>();

	for (const doc of snapshot.memory_docs) {
		if (doc.layer === 'global') {
			countsByLayer.global += 1;
		} else if (
			doc.layer === 'project' &&
			(doc.scope_id === project.id || doc.scope_id === project.slug)
		) {
			countsByLayer.project += 1;
		} else if (doc.layer === 'project_template') {
			const pack = templates.get(doc.scope_id);
			if (!pack) continue;
			countsByLayer.project_template++;
			pack.docCount++;
			if (doc.rel_path.startsWith(`templates/projects/${pack.slug}/skills/`)) pack.skillCount++;
		} else if (doc.layer === 'repository') {
			const matchedRepo = projectRepos.find(
				(r) =>
					doc.scope_id === r.id ||
					doc.scope_id === `${project.slug}/${r.slug}` ||
					(doc.scope_id === r.slug && !otherRepoSlugs.has(r.slug))
			);
			if (matchedRepo) {
				countsByLayer.repository += 1;
				repoDocCounts.set(matchedRepo.id, (repoDocCounts.get(matchedRepo.id) ?? 0) + 1);
			}
		} else if (
			doc.layer === 'workflow_type' &&
			activeWorkflowFamily !== null &&
			doc.scope_id === activeWorkflowFamily
		) {
			countsByLayer.workflow_type += 1;
		} else if (doc.layer === 'persona' && workflowPersonaIds.has(doc.scope_id)) {
			countsByLayer.persona += 1;
		} else if (
			doc.layer === 'task' &&
			(projectReqIds.has(doc.scope_id) || projectRunIds.has(doc.scope_id))
		) {
			countsByLayer.task += 1;
		}
	}

	const totalApplicableDocs = Object.values(countsByLayer).reduce((a, b) => a + b, 0);

	return {
		project,
		workflow: {
			id: workflowId,
			isLegacyV1,
			catalogLoading,
			catalogError: isLegacyV1 ? null : workflowsError,
			missingInCatalog,
			spec: workflowSpec,
			stages: flattenedStages
		},
		harness: {
			effectiveId: effectiveHarnessId,
			source: hasProjectHarness ? 'project_override' : 'factory_default',
			profile: harnessProfile,
			baseMcpServers,
			onlineEligibleNodes,
			offlineCompatibleNodes,
			qualifyingNodeGroups,
			applicableFallbackRules
		},
		personas,
		memory: {
			memoryRoot: project.memory_root,
			templates: [...templates.values()],
			trustProjectPi: project.trust_project_pi,
			trustProjectWorkflows: project.trust_project_workflows,
			strictArchBlocking: project.strict_arch_blocking,
			countsByLayer,
			totalApplicableDocs,
			repos: projectRepos.map((repo) => ({
				repo,
				docCount: repoDocCounts.get(repo.id) ?? 0
			}))
		},
		mcpPolicy: {
			note: 'Pi execution merges (Harness Type defaults − Profile declined) + Profile extra_mcp_servers + Persona mcp_allowlist by name, passing --no-mcp only when the merged set is empty; personal ~/.pi/agent/mcp.json is never silently inherited.',
			baseServerCount: baseMcpServers.length
		},
		plugins: snapshot.plugins
	};
}
