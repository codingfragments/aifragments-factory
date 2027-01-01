import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_HARNESS_CATALOGS } from './demo-snapshot';
import {
	auditPersonaModelAlignment,
	auditPersonaOnHarness,
	collectProjectRepoCwdOptions,
	cwdAllowsProjectTrust,
	filterHarnessModels,
	formatContextWindow,
	harnessesForNode,
	harnessTestStatusBadge,
	isWorkflowExecutableHarness,
	nodeProvidesHarness,
	nodesForHarness,
	resolveModelsForPersonaOnHarness,
	resolveQueuedStartHarnessId,
	splitQualifiedModelId
} from './harnesses';

describe('harnesses helpers & harness-owned persona model alignment', () => {
	it('omits the harness override from JSON when no preference is set', () => {
		const harness_id = resolveQueuedStartHarnessId('  ', undefined, 'pi-plain');
		expect(harness_id).toBeUndefined();
		expect(JSON.stringify({ harness_id })).toBe('{}');
	});

	it('splits qualified model IDs strictly on the first slash for gateway models', () => {
		expect(splitQualifiedModelId('gateway/provider/model-a')).toEqual({
			provider: 'gateway',
			id: 'provider/model-a'
		});
		expect(splitQualifiedModelId('provider/model-b')).toEqual({
			provider: 'provider',
			id: 'model-b'
		});
		expect(splitQualifiedModelId('invalid')).toBeNull();
	});

	it('resolves persona_models -> harness default_models -> legacy persona.models', () => {
		const snap = createStaticDemoSnapshot();
		const plain = snap.harness_profiles.find((h) => h.id === 'pi-plain')!;
		const architect = snap.personas.find((p) => p.id === 'staff-architect')!;
		const docs = snap.personas.find((p) => p.id === 'docs-curator')!;

		const rArch = resolveModelsForPersonaOnHarness(plain, architect);
		expect(rArch.source).toBe('persona_mapping');
		expect(rArch.models).toEqual(plain.persona_models[architect.id]);

		// docs-curator has no explicit entry in demo pi-plain -> uses harness default_models!
		const rDocs = resolveModelsForPersonaOnHarness(plain, docs);
		expect(rDocs.source).toBe('harness_default');
		expect(rDocs.models).toEqual(plain.default_models);
	});

	it('detects aligned, missing, and direct-API bypass states accurately', () => {
		const snap = createStaticDemoSnapshot();
		const explorer = snap.personas.find((p) => p.id === 'staff-explorer')!;
		const plain = snap.harness_profiles.find((h) => h.id === 'pi-plain')!;

		const ok = auditPersonaModelAlignment(
			explorer,
			snap.harness_profiles,
			STATIC_DEMO_HARNESS_CATALOGS
		);
		expect(ok.status).toBe('aligned');

		const mixedCatalog = {
			...STATIC_DEMO_HARNESS_CATALOGS['pi-plain'],
			models: [
				{
					provider: 'gw-a',
					id: 'vendor/model-1',
					qualified_id: 'gw-a/vendor/model-1',
					name: 'Gateway Model 1',
					source: 'custom' as const,
					reasoning: true,
					context_window: 200_000,
					max_tokens: 64_000,
					cost_input_per_m: 3,
					cost_output_per_m: 15,
					base_url_host: 'gw.example.invalid',
					curated: true
				},
				...STATIC_DEMO_HARNESS_CATALOGS['pi-plain'].models
			]
		};
		const bypass = auditPersonaOnHarness(plain, explorer, mixedCatalog);
		expect(bypass.status).toBe('direct_api_warning');

		const badHarness = {
			...plain,
			persona_models: {
				'staff-explorer': [{ provider: 'unknown', id: 'nope', thinking: 'high' as const }]
			}
		};
		const missing = auditPersonaOnHarness(
			badHarness,
			explorer,
			STATIC_DEMO_HARNESS_CATALOGS['pi-plain']
		);
		expect(missing.status).toBe('missing_model');

		// P2 regression: empty effective model chain MUST be `missing_model`, never `aligned`!
		const emptyHarness = { ...plain, default_models: [], persona_models: {} };
		const emptyPersona = { ...explorer, models: [] };
		const emptyAudit = auditPersonaOnHarness(
			emptyHarness,
			emptyPersona,
			STATIC_DEMO_HARNESS_CATALOGS['pi-plain']
		);
		expect(emptyAudit.status).toBe('missing_model');
	});

	it('filters catalog models by search query, source, reasoning, and curated flag', () => {
		const models = STATIC_DEMO_HARNESS_CATALOGS['pi-plain'].models;
		expect(filterHarnessModels(models, { query: models[0].id })).toEqual([models[0]]);
		expect(filterHarnessModels(models, { source: 'custom' })).toHaveLength(0);
		expect(filterHarnessModels(models, { source: 'builtin', reasoningOnly: true })).toHaveLength(3);
		expect(formatContextWindow(1_000_000)).toBe('1M');
		expect(formatContextWindow(272_000)).toBe('272k');
	});

	it('resolves node harness compatibility, repo cwd choices, and harness test badges', () => {
		const snap = createStaticDemoSnapshot();
		const local = snap.nodes[0]!;
		const unrestricted = { ...local, provided_harnesses: [] };
		const restricted = { ...local, provided_harnesses: ['pi-plain'] };

		expect(nodeProvidesHarness(unrestricted, 'pi-plain')).toBe(true);
		expect(nodeProvidesHarness(unrestricted, 'codex-local')).toBe(true);
		expect(nodeProvidesHarness(restricted, 'pi-plain')).toBe(true);
		expect(nodeProvidesHarness(restricted, 'codex-local')).toBe(false);
		expect(harnessesForNode(restricted, snap.harness_profiles).map((h) => h.id)).toEqual([
			'pi-plain'
		]);
		expect(nodesForHarness('pi-plain', [unrestricted, restricted])).toHaveLength(2);
		expect(nodesForHarness('codex-local', [unrestricted, restricted])).toHaveLength(1);

		const cwdOpts = collectProjectRepoCwdOptions(snap.projects, snap.repositories);
		expect(cwdOpts.length).toBeGreaterThan(0);
		expect(new Set(cwdOpts.map((o) => o.path)).size).toBe(cwdOpts.length);

		expect(harnessTestStatusBadge('running', null)).toEqual({ label: 'running', tone: 'green' });
		expect(harnessTestStatusBadge('exited', 0)).toEqual({ label: 'exited (0)', tone: 'muted' });
		expect(harnessTestStatusBadge('exited', 1)).toEqual({ label: 'exited (1)', tone: 'red' });
		expect(harnessTestStatusBadge('missing', null)).toEqual({ label: 'missing', tone: 'amber' });
		expect(harnessTestStatusBadge('stopped', null)).toEqual({ label: 'stopped', tone: 'muted' });

		// Project trust policy helper matches daemon rules
		const projects = [
			{ ...snap.projects[0]!, id: 'p-untrusted', trust_project_pi: false },
			{ ...snap.projects[0]!, id: 'p-trusted', trust_project_pi: true }
		];
		const repos = [
			{ ...snap.repositories[0]!, id: 'r-1', project_id: 'p-untrusted', local_path: '/ws/untrusted' },
			{ ...snap.repositories[0]!, id: 'r-2', project_id: 'p-trusted', local_path: '/ws/trusted' }
		];
		expect(cwdAllowsProjectTrust(null, projects, repos)).toBe(false);
		expect(cwdAllowsProjectTrust('/tmp/scratch', projects, repos)).toBe(false);
		expect(cwdAllowsProjectTrust('/ws/untrusted', projects, repos)).toBe(false);
		expect(cwdAllowsProjectTrust('/ws/trusted', projects, repos)).toBe(true);
		expect(cwdAllowsProjectTrust('/ws/trusted/subdir', projects, repos)).toBe(true);
		expect(cwdAllowsProjectTrust('/ws/trusted-other', projects, repos)).toBe(false);

		// Queued start harness resolution distinguishes "switch to Default" from "keep stored preference"
		expect(resolveQueuedStartHarnessId('', null, 'pi-plain')).toBeUndefined();
		expect(resolveQueuedStartHarnessId('pi-alt', null, 'pi-plain')).toBe('pi-alt');
		expect(resolveQueuedStartHarnessId('', 'pi-alt', 'pi-plain')).toBe('pi-plain');
		expect(resolveQueuedStartHarnessId('pi-gw', 'pi-alt', 'pi-plain')).toBe('pi-gw');

		const piProf = snap.harness_profiles.find((h) => h.kind === 'pi')!;
		expect(isWorkflowExecutableHarness(piProf)).toBe(true);
		expect(isWorkflowExecutableHarness({ ...piProf, kind: 'codex' })).toBe(false);
	});
});
