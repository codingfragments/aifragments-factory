import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_WORKFLOWS } from './demo-snapshot';
import { resolveHubTab } from './hub';
import { buildProjectConfigExplorerModel } from './project-config-explorer';

describe('buildProjectConfigExplorerModel (#33 Project Config Explorer)', () => {
	it('merges 3-layer MCP servers (harness_type - declined + profile + persona), separates online/offline nodes, filters fallback rules, and scopes memory counts accurately', () => {
		const snap = createStaticDemoSnapshot();
		const proj = snap.projects.find((p) => p.id === 'proj-atlas')!;

		// Seed HarnessType default MCP + Profile declined/extra MCP + Fallback rules for exact parity check!
		snap.harness_types = [
			{
				kind: 'pi',
				extensions: [],
				skills: [],
				mcp_allowlist: {
					servers: [
						{ name: 'type-kept', command: 'npx', args: ['kept'], url: null, env_passthrough: [] },
						{ name: 'type-declined', command: 'npx', args: ['drop'], url: null, env_passthrough: [] }
					]
				}
			}
		];
		const piPlain = snap.harness_profiles.find((h) => h.id === 'pi-plain')!;
		piPlain.declined_mcp_servers = ['type-declined'];
		piPlain.mcp_allowlist = {
			servers: [
				{
					name: 'profile-extra',
					command: null,
					args: [],
					url: 'https://mcp.internal',
					env_passthrough: ['API_KEY']
				}
			]
		};
		piPlain.declined_personas = ['docs-curator'];

		snap.harness_fallback_rules = [
			{
				id: 'rule-b',
				enabled: true,
				priority: 10,
				persona_id: 'docs-curator',
				from_harness_id: 'pi-plain',
				target_harness_ids: ['pi-fallback-1']
			},
			{
				id: 'rule-a',
				enabled: true,
				priority: 10,
				persona_id: 'docs-curator',
				from_harness_id: 'pi-plain',
				target_harness_ids: ['pi-fallback-0']
			},
			{
				id: 'rule-other-harness',
				enabled: true,
				priority: 1,
				persona_id: '*',
				from_harness_id: 'other-harness',
				target_harness_ids: ['pi-wrong']
			}
		];

		// Seed NodeGroup containing ONLY offline node `devbox-eu-1` vs group containing online `local`
		snap.node_groups = [
			{
				id: 'ng-offline',
				name: 'Offline Only',
				description: 'Offline pool',
				node_ids: ['devbox-eu-1'],
				provided_harnesses: []
			},
			{
				id: 'ng-online',
				name: 'Online Pool',
				description: 'Online pool',
				node_ids: ['local'],
				provided_harnesses: ['pi-plain']
			}
		];

		const model = buildProjectConfigExplorerModel(snap, STATIC_DEMO_WORKFLOWS, proj.id, {
			workflowsLoaded: true,
			workflowsError: null
		})!;

		// P1 #1: Base MCP merges harness_type minus declined plus profile extras!
		expect(model.harness.baseMcpServers.map((s) => `${s.name}:${s.origin}`)).toEqual([
			'type-kept:harness_type',
			'profile-extra:harness_profile'
		]);
		const archPersona = model.personas.find((p) => p.personaId === 'staff-architect')!;
		expect(archPersona.effectiveMcpServers.some((s) => s.name === 'type-kept')).toBe(true);
		expect(archPersona.effectiveMcpServers.some((s) => s.name === 'profile-extra')).toBe(true);
		expect(archPersona.effectiveMcpServers.some((s) => s.name === 'type-declined')).toBe(false);

		// P1 #2: Offline `devbox-eu-1` separated from online eligible nodes, and offline-only NodeGroup excluded!
		expect(model.harness.onlineEligibleNodes.every((n) => n.health.status === 'online')).toBe(true);
		expect(model.harness.offlineCompatibleNodes.some((n) => n.id === 'devbox-eu-1')).toBe(true);
		expect(model.harness.qualifyingNodeGroups.map((g) => g.id)).toEqual(['ng-online']);

		// P1 #3: Fallback rules filtered to `from_harness_id == pi-plain` and tie-broken by `id`!
		expect(model.harness.applicableFallbackRules.map((r) => r.id)).toEqual(['rule-a', 'rule-b']);
		const declinedDoc = model.personas.find((p) => p.personaId === 'docs-curator')!;
		expect(declinedDoc.eligibilityStatus).toBe('declined');
		expect(declinedDoc.fallbackTargets).toEqual(['pi-fallback-0', 'pi-fallback-1']);

		// P1 #4: Unrelated `refactor-stacked` workflow_type doc MUST NOT be counted for `feature-sdlc` project!
		const hasUnrelatedWfDoc = snap.memory_docs.some(
			(d) => d.layer === 'workflow_type' && d.scope_id === 'refactor-stacked'
		);
		expect(hasUnrelatedWfDoc).toBe(true);
		const expectedFeatureSdlcWfDocs = snap.memory_docs.filter(
			(d) => d.layer === 'workflow_type' && d.scope_id === 'feature-sdlc'
		).length;
		expect(model.memory.countsByLayer.workflow_type).toBe(expectedFeatureSdlcWfDocs);
	});

	it('does not falsely flag missing workflow while catalog is still loading, and resolves Hub URL tabs canonically', () => {
		const snap = createStaticDemoSnapshot();
		snap.projects[0].workflow_id = 'custom-missing-v2';

		const loadingModel = buildProjectConfigExplorerModel(snap, [], snap.projects[0].id, {
			workflowsLoaded: false,
			workflowsError: null
		})!;
		expect(loadingModel.workflow.catalogLoading).toBe(true);
		expect(loadingModel.workflow.missingInCatalog).toBe(false);

		const loadedModel = buildProjectConfigExplorerModel(snap, STATIC_DEMO_WORKFLOWS, snap.projects[0].id, {
			workflowsLoaded: true,
			workflowsError: null
		})!;
		expect(loadedModel.workflow.missingInCatalog).toBe(true);

		expect(resolveHubTab('models')).toBe('harnesses');
		expect(resolveHubTab('unknown-tab')).toBe('personas');
		expect(resolveHubTab('projects')).toBe('projects');
	});
});
