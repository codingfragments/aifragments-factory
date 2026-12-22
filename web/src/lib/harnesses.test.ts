import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_HARNESS_CATALOGS } from './demo-snapshot';
import {
	auditPersonaModelAlignment,
	filterHarnessModels,
	formatContextWindow,
	splitQualifiedModelId
} from './harnesses';

describe('harnesses helpers & persona alignment auditing', () => {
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

	it('detects aligned, missing, and direct-API bypass states accurately', () => {
		const snap = createStaticDemoSnapshot();
		const explorer = snap.personas.find((p) => p.id === 'staff-explorer')!;

		const ok = auditPersonaModelAlignment(
			explorer,
			snap.harness_profiles,
			STATIC_DEMO_HARNESS_CATALOGS
		);
		expect(ok.status).toBe('aligned');

		// When a custom gateway catalog exists, builtin models trigger `direct_api_warning`
		const mixedCatalog = {
			...STATIC_DEMO_HARNESS_CATALOGS,
			'pi-plain': {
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
			}
		};
		const bypass = auditPersonaModelAlignment(explorer, snap.harness_profiles, mixedCatalog);
		expect(bypass.status).toBe('direct_api_warning');

		// Missing model in target catalog triggers `missing_model`
		const badPersona = {
			...explorer,
			models: [{ provider: 'unknown', id: 'nope', thinking: 'high' as const }]
		};
		const missing = auditPersonaModelAlignment(
			badPersona,
			snap.harness_profiles,
			STATIC_DEMO_HARNESS_CATALOGS
		);
		expect(missing.status).toBe('missing_model');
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
