import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_HARNESS_CATALOGS } from './demo-snapshot';
import {
	auditPersonaModelAlignment,
	auditPersonaOnHarness,
	filterHarnessModels,
	formatContextWindow,
	resolveModelsForPersonaOnHarness,
	splitQualifiedModelId
} from './harnesses';

describe('harnesses helpers & harness-owned persona model alignment', () => {
	it('splits qualified model IDs strictly on the first slash for gateway models', () => {
		expect(splitQualifiedModelId('gw-anthropic/anthropic/claude-sonnet-5-5')).toEqual({
			provider: 'gw-anthropic',
			id: 'anthropic/claude-sonnet-5-5'
		});
		expect(splitQualifiedModelId('openai/gpt-6.3-astra')).toEqual({
			provider: 'openai',
			id: 'gpt-6.3-astra'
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
		expect(rArch.models[0].id).toBe('claude-opus-4-6');

		// docs-curator has no explicit entry in demo pi-plain -> uses harness default_models!
		const rDocs = resolveModelsForPersonaOnHarness(plain, docs);
		expect(rDocs.source).toBe('harness_default');
		expect(rDocs.models[0].id).toBe('claude-sonnet-4-6');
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
		expect(filterHarnessModels(models, { query: 'astra' })).toHaveLength(1);
		expect(filterHarnessModels(models, { source: 'custom' })).toHaveLength(0);
		expect(filterHarnessModels(models, { source: 'builtin', reasoningOnly: true })).toHaveLength(3);
		expect(formatContextWindow(1_000_000)).toBe('1M');
		expect(formatContextWindow(272_000)).toBe('272k');
	});
});
