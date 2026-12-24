import type {
	FactorySnapshot,
	HarnessFallbackRule,
	HarnessProfile,
	Node,
	NodeGroup,
	PluginRecord,
	Project,
	Repository,
	WorkflowSpecV2
} from './generated';
import { nodeProvidesHarness, resolveModelsForPersonaOnHarness } from './harnesses';

export interface ExplorerWorkflowStage {
	id: string;
	label: string;
	kind: string;
	persona: string | null;
	outputs: string[];
}

export interface ExplorerPersonaResolution {
	personaId: string;
	name: string;
	role: string;
	declinedOnHarness: boolean;
	resolvedModels: string[];
	modelSource: 'harness_override' | 'harness_default' | 'persona_default' | 'none';
	budgetCapUsd: number | null;
	mcpServers: Array<{ name: string; transport: string; envPassthrough: string[] }>;
}

export interface ExplorerRepoSummary {
	repo: Repository;
	docCount: number;
}

export interface ProjectConfigExplorerModel {
	project: Project;
	workflow: {
		id: string;
		isLegacyV1: boolean;
		missingInCatalog: boolean;
		spec: WorkflowSpecV2 | null;
		stages: ExplorerWorkflowStage[];
	};
	harness: {
		effectiveId: string;
		source: 'project_override' | 'factory_default';
		profile: HarnessProfile | null;
		eligibleNodes: Node[];
		eligibleNodeGroups: NodeGroup[];
		matchingFallbackRules: HarnessFallbackRule[];
	};
	personas: ExplorerPersonaResolution[];
	memory: {
		memoryRoot: string;
		trustProjectPi: boolean;
		trustProjectWorkflows: boolean;
		strictArchBlocking: boolean;
		countsByLayer: Record<string, number>;
		totalProjectDocs: number;
		repos: ExplorerRepoSummary[];
	};
	mcpLayers: {
		globalNote: string;
		projectTrustPi: boolean;
		personaServers: Array<{
			personaId: string;
			serverName: string;
			transport: string;
			envPassthrough: string[];
		}>;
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
			outputs: st.outputs ?? []
		});
		if (st.stages && st.stages.length > 0) {
			for (const sub of st.stages) {
				out.push({
					id: `${st.id}/${sub.id}`,
					label: sub.label ?? sub.id,
					kind: sub.kind,
					persona: sub.persona ?? null,
					outputs: sub.outputs ?? []
				});
			}
		}
	}
	return out;
}

/**
 * Pure, read-only resolver computing the effective per-Project configuration for the Factory Hub
 * Project Config Explorer (`#33` / Track 1B PR 1). Zero mutations, zero raw secret exposure.
 */
export function buildProjectConfigExplorerModel(
	snapshot: FactorySnapshot,
	workflows: WorkflowSpecV2[],
	projectId: string
): ProjectConfigExplorerModel | null {
	const project = snapshot.projects.find((p) => p.id === projectId);
	if (!project) return null;

	const workflowId = project.workflow_id || 'default-sdlc-v1';
	const isLegacyV1 = workflowId === 'default-sdlc-v1';
	const workflowSpec = isLegacyV1
		? null
		: (workflows.find((w) => w.id === workflowId) ?? null);
	const missingInCatalog = !isLegacyV1 && workflowSpec === null;

	const hasProjectHarness = Boolean(project.default_harness_id?.trim());
	const effectiveHarnessId =
		project.default_harness_id?.trim() || snapshot.default_harness_id || 'pi-plain';
	const harnessProfile =
		(snapshot.harness_profiles ?? []).find((h) => h.id === effectiveHarnessId) ?? null;

	const eligibleNodes = snapshot.nodes.filter((n) => nodeProvidesHarness(n, effectiveHarnessId));
	const eligibleNodeGroups = (snapshot.node_groups ?? []).filter(
		(g) => g.provided_harnesses.length === 0 || g.provided_harnesses.includes(effectiveHarnessId)
	);
	const matchingFallbackRules = (snapshot.harness_fallback_rules ?? [])
		.filter((r) => r.enabled)
		.sort((a, b) => a.priority - b.priority);

	const declinedSet = new Set(harnessProfile?.declined_personas ?? []);
	const personaServers: ProjectConfigExplorerModel['mcpLayers']['personaServers'] = [];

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

		const mcpServers = (persona.mcp_allowlist?.servers ?? []).map((s) => {
			const transport = s.url ? s.url : s.command ? `${s.command} ${(s.args ?? []).join(' ')}`.trim() : 'stdio';
			personaServers.push({
				personaId: persona.id,
				serverName: s.name,
				transport,
				envPassthrough: s.env_passthrough ?? []
			});
			return {
				name: s.name,
				transport,
				envPassthrough: s.env_passthrough ?? []
			};
		});

		return {
			personaId: persona.id,
			name: persona.name,
			role: persona.role,
			declinedOnHarness: declinedSet.has(persona.id),
			resolvedModels: res.models.map((m) => `${m.provider}/${m.id} (${m.thinking})`),
			modelSource,
			budgetCapUsd: persona.stage_budget_cap_usd ?? null,
			mcpServers
		};
	});

	const projectRepos = snapshot.repositories.filter((r) => r.project_id === project.id);
	const projectReqIds = new Set(
		snapshot.requirements.filter((r) => r.project_id === project.id).map((r) => r.id)
	);
	const projectRunIds = new Set(
		snapshot.runs.filter((r) => projectReqIds.has(r.requirement_id)).map((r) => r.id)
	);

	const countsByLayer: Record<string, number> = {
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
		} else if (doc.layer === 'repository') {
			const matchedRepo = projectRepos.find(
				(r) =>
					doc.scope_id === r.id ||
					doc.scope_id === r.slug ||
					doc.scope_id === `${project.slug}/${r.slug}`
			);
			if (matchedRepo) {
				countsByLayer.repository += 1;
				repoDocCounts.set(matchedRepo.id, (repoDocCounts.get(matchedRepo.id) ?? 0) + 1);
			}
		} else if (doc.layer === 'workflow_type') {
			countsByLayer.workflow_type += 1;
		} else if (doc.layer === 'persona') {
			countsByLayer.persona += 1;
		} else if (
			doc.layer === 'task' &&
			(projectReqIds.has(doc.scope_id) || projectRunIds.has(doc.scope_id))
		) {
			countsByLayer.task += 1;
		}
	}

	const totalProjectDocs = Object.values(countsByLayer).reduce((a, b) => a + b, 0);

	return {
		project,
		workflow: {
			id: workflowId,
			isLegacyV1,
			missingInCatalog,
			spec: workflowSpec,
			stages: workflowSpec ? flattenWorkflowStages(workflowSpec) : []
		},
		harness: {
			effectiveId: effectiveHarnessId,
			source: hasProjectHarness ? 'project_override' : 'factory_default',
			profile: harnessProfile,
			eligibleNodes,
			eligibleNodeGroups,
			matchingFallbackRules
		},
		personas,
		memory: {
			memoryRoot: project.memory_root,
			trustProjectPi: project.trust_project_pi,
			trustProjectWorkflows: project.trust_project_workflows,
			strictArchBlocking: project.strict_arch_blocking,
			countsByLayer,
			totalProjectDocs,
			repos: projectRepos.map((repo) => ({
				repo,
				docCount: repoDocCounts.get(repo.id) ?? 0
			}))
		},
		mcpLayers: {
			globalNote:
				'Factory enforces strict 3-layer opt-in MCP allowlists (Global Factory → Project → Persona) and defaults to --no-mcp when empty; personal ~/.pi/agent/mcp.json is never silently inherited.',
			projectTrustPi: project.trust_project_pi,
			personaServers
		},
		plugins: snapshot.plugins
	};
}
