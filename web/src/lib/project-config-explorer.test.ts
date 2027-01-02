import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_WORKFLOWS } from './demo-snapshot';
import { resolveHubTab } from './hub';
import { buildProjectConfigExplorerModel } from './project-config-explorer';

describe('buildProjectConfigExplorerModel (#33 Project Config Explorer)', () => {
	it('counts only subscribed packs, including skills once and retaining missing slugs', () => {
		const snap = createStaticDemoSnapshot();
		const project = snap.projects.find((p) => p.id === 'proj-atlas')!;
		const memory = () => buildProjectConfigExplorerModel(snap, [], project.id, {
			workflowsLoaded: false, workflowsError: null
		})!.memory;
		const before = memory();
		expect(before.countsByLayer.project_template).toBe(0);
		project.memory_templates = ['ui-review', 'missing'];
		const after = memory();
		expect(after.templates).toEqual([
			{ slug: 'ui-review', docCount: 2, skillCount: 1 },
			{ slug: 'missing', docCount: 0, skillCount: 0 }
		]);
		expect(after.countsByLayer.project_template).toBe(2);
		expect(after.totalApplicableDocs).toBe(before.totalApplicableDocs + 2);
	});

	it('merges 3-layer MCP servers in ordinal order (with same-name overrides), filters fallback targets by real compatibility, separates online/offline nodes, and scopes legacy/v2 memory counts accurately', () => {
		const snap = createStaticDemoSnapshot();
		const proj = snap.projects.find((p) => p.id === 'proj-atlas')!;

		// Seed HarnessType default MCP + Profile declined/extra MCP (including same-name override!)
		snap.harness_types = [
			{
				kind: 'pi',
				extensions: [],
				skills: [],
				mcp_allowlist: {
					servers: [
						{ name: 'type-kept', command: 'npx', args: ['kept'], url: null, env_passthrough: [] },
						{ name: 'type-declined', command: 'npx', args: ['drop'], url: null, env_passthrough: [] },
						{ name: 'shared-mcp', command: 'npx', args: ['from-type'], url: null, env_passthrough: [] }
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
				},
				{
					name: 'shared-mcp',
					command: null,
					args: [],
					url: 'https://mcp.profile-override',
					env_passthrough: []
				}
			]
		};
		piPlain.declined_personas = ['docs-curator'];

		// Add TWO real target harness profiles: one compatible Pi profile, one that ALSO declines `docs-curator`!
		snap.harness_profiles.push(
			{
				...piPlain,
				id: 'pi-good-fallback',
				name: 'Good Fallback',
				declined_personas: [],
				default_models: [{ provider: 'anthropic', id: 'claude-sonnet-4-6', thinking: 'medium' }]
			},
			{
				...piPlain,
				id: 'pi-also-declines',
				name: 'Also Declines',
				declined_personas: ['docs-curator']
			}
		);

		// Mixed-case IDs (`Rule-B` < `rule-a` ordinally in ASCII/UTF-16, matching Rust `Ord`!)
		snap.harness_fallback_rules = [
			{
				id: 'rule-a',
				enabled: true,
				priority: 10,
				persona_id: 'docs-curator',
				from_harness_id: 'pi-plain',
				target_harness_ids: ['pi-missing', 'pi-also-declines', 'pi-good-fallback']
			},
			{
				id: 'Rule-B',
				enabled: true,
				priority: 10,
				persona_id: 'docs-curator',
				from_harness_id: 'pi-plain',
				target_harness_ids: ['pi-also-declines']
			},
			{
				id: 'rule-other-harness',
				enabled: true,
				priority: 1,
				persona_id: '*',
				from_harness_id: 'other-harness',
				target_harness_ids: ['pi-good-fallback']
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
			workflowsError: 'simulated v2 error'
		})!;

		// P2 #7: Legacy `default-sdlc-v1` suppresses unrelated v2 catalog errors!
		expect(model.workflow.isLegacyV1).toBe(true);
		expect(model.workflow.catalogError).toBeNull();

		// P1 #1 & P2: Base MCP merges in exact ordinal (BTreeMap) order with same-name profile override!
		expect(model.harness.baseMcpServers.map((s) => `${s.name}:${s.origin}`)).toEqual([
			'profile-extra:harness_profile',
			'shared-mcp:harness_profile',
			'type-kept:harness_type'
		]);

		// P1 #2: Offline `devbox-eu-1` separated from online eligible nodes, and offline-only NodeGroup excluded!
		expect(model.harness.onlineEligibleNodes.every((n) => n.health.status === 'online')).toBe(true);
		expect(model.harness.offlineCompatibleNodes.some((n) => n.id === 'devbox-eu-1')).toBe(true);
		expect(model.harness.qualifyingNodeGroups.map((g) => g.id)).toEqual(['ng-online']);

		// P1 #3 & P2: Ordinal tie-breaker (`Rule-B` before `rule-a`) AND incompatible/missing targets filtered out!
		expect(model.harness.applicableFallbackRules.map((r) => r.id)).toEqual(['Rule-B', 'rule-a']);
		const declinedDoc = model.personas.find((p) => p.personaId === 'docs-curator')!;
		expect(declinedDoc.eligibilityStatus).toBe('declined');
		expect(declinedDoc.fallbackTargets).toEqual(['pi-good-fallback']);

		// P1 #4: Legacy `default-sdlc-v1` excludes `merge-verifier` persona memory doc AND `refactor-stacked` workflow doc!
		expect(snap.memory_docs.some((d) => d.layer === 'persona' && d.scope_id === 'merge-verifier')).toBe(true);
		const legacyPersonaDocCount = snap.memory_docs.filter(
			(d) =>
				d.layer === 'persona' &&
				[
					'staff-explorer',
					'staff-architect',
					'careful-implementer',
					'test-verifier',
					'adversarial-reviewer',
					'release-operator'
				].includes(d.scope_id)
		).length;
		expect(model.memory.countsByLayer.persona).toBe(legacyPersonaDocCount);
		const expectedFeatureSdlcWfDocs = snap.memory_docs.filter(
			(d) => d.layer === 'workflow_type' && d.scope_id === 'feature-sdlc'
		).length;
		expect(model.memory.countsByLayer.workflow_type).toBe(expectedFeatureSdlcWfDocs);
	});

	it('handles empty merged MCP allowlist, unloaded/missing v2 workflow, and canonical Hub tab resolution', () => {
		const snap = createStaticDemoSnapshot();
		snap.harness_types = [];
		for (const hp of snap.harness_profiles) {
			hp.mcp_allowlist = { servers: [] };
		}
		for (const p of snap.personas) {
			p.mcp_allowlist = { servers: [] };
		}
		snap.projects[0].workflow_id = 'custom-missing-v2';

		const loadingModel = buildProjectConfigExplorerModel(snap, [], snap.projects[0].id, {
			workflowsLoaded: false,
			workflowsError: null
		})!;
		expect(loadingModel.workflow.catalogLoading).toBe(true);
		expect(loadingModel.workflow.missingInCatalog).toBe(false);
		expect(loadingModel.memory.countsByLayer.persona).toBe(0);
		expect(loadingModel.harness.baseMcpServers).toEqual([]);
		expect(loadingModel.personas.every((p) => p.effectiveMcpServers.length === 0)).toBe(true);

		const loadedModel = buildProjectConfigExplorerModel(
			snap,
			STATIC_DEMO_WORKFLOWS,
			snap.projects[0].id,
			{ workflowsLoaded: true, workflowsError: null }
		)!;
		expect(loadedModel.workflow.missingInCatalog).toBe(true);

		expect(resolveHubTab('models')).toBe('harnesses');
		expect(resolveHubTab('unknown-tab')).toBe('personas');
		expect(resolveHubTab('projects')).toBe('projects');
	});
});
