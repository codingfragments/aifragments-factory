import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_WORKFLOWS } from './demo-snapshot';
import {
	awarenessAttentionCount,
	buildSkillsExtensionsCatalog,
	computeTelemetryRollup,
	dimensionMetaFor,
	emptyPersonaFormDraft,
	filterMemoryDocs,
	MEMORY_DIMENSIONS,
	parsePersonaFormDraft,
	personaToFormDraft,
	summarizeWorkflowStages
} from './hub';

describe('Factory Hub view-model helpers (M1b PR 2)', () => {
	it('covers all 6 RFC-004 orthogonal memory dimensions with governance tiers', () => {
		expect(MEMORY_DIMENSIONS.map((d) => d.layer)).toEqual([
			'global',
			'project',
			'repository',
			'workflow_type',
			'persona',
			'task'
		]);
		expect(dimensionMetaFor('global').governance).toBe('strict_pr');
		expect(dimensionMetaFor('project').governance).toBe('approval_gate');
		expect(dimensionMetaFor('persona').governance).toBe('auto_with_awareness');

		const snap = createStaticDemoSnapshot();
		for (const dim of MEMORY_DIMENSIONS) {
			const matching = filterMemoryDocs(snap.memory_docs, dim.layer, 'all');
			expect(matching.length).toBeGreaterThanOrEqual(1);
		}
		expect(filterMemoryDocs(snap.memory_docs, 'all', 'in_repo')).toHaveLength(1);
		expect(filterMemoryDocs(snap.memory_docs, 'repository', 'in_repo')[0].rel_path).toBe(
			'AGENTS.md'
		);
	});

	it('counts only indexed unacknowledged awareness events as needing attention', () => {
		const snap = createStaticDemoSnapshot();
		expect(snap.memory_awareness_events).toHaveLength(2);
		expect(awarenessAttentionCount(snap.memory_awareness_events)).toBe(1);

		const allAck = snap.memory_awareness_events.map((e) => ({
			...e,
			acknowledged_at_ms: 123456
		}));
		expect(awarenessAttentionCount(allAck)).toBe(0);

		const reverted = snap.memory_awareness_events.map((e) => ({
			...e,
			status: 'reverted' as const,
			acknowledged_at_ms: null
		}));
		expect(awarenessAttentionCount(reverted)).toBe(0);
	});

	it('aggregates skills, extensions, and MCP opt-in allowlists across personas', () => {
		const snap = createStaticDemoSnapshot();
		expect(snap.personas.some((p) => p.id === 'merge-verifier')).toBe(true);
		expect(snap.personas.some((p) => p.id === 'docs-curator')).toBe(true);

		const catalog = buildSkillsExtensionsCatalog(snap.personas);
		expect(catalog.extensions[0].name).toBe('factory-bridge.ts');
		expect(catalog.extensions[0].personaIds.length).toBe(snap.personas.length);

		const archCheck = catalog.skills.find((s) => s.name === 'cross-arch-check');
		expect(archCheck?.personaIds).toContain('merge-verifier');
		expect(archCheck?.personaIds).toContain('adversarial-reviewer');

		const releaseAudit = catalog.mcpAudit.find((r) => r.personaId === 'release-operator');
		expect(releaseAudit?.defaultDisabled).toBe(false);
		expect(releaseAudit?.servers[0].name).toBe('github-ro');

		const verifierAudit = catalog.mcpAudit.find((r) => r.personaId === 'merge-verifier');
		expect(verifierAudit?.defaultDisabled).toBe(true);
	});

	it('computes telemetry rollup totals accurately', () => {
		const rollup = computeTelemetryRollup([
			{
				run_id: 'r1',
				total_input_tokens: 10_000,
				total_output_tokens: 2_000,
				total_cache_read_tokens: 4_000,
				total_cost_usd: 0.45,
				model_failover_count: 1,
				retry_count: 2,
				duration_ms: 42_000
			},
			{
				run_id: 'r2',
				total_input_tokens: 5_000,
				total_output_tokens: 1_500,
				total_cache_read_tokens: 1_000,
				total_cost_usd: 0.3,
				model_failover_count: 0,
				retry_count: 1,
				duration_ms: 18_000
			}
		]);
		expect(rollup.totalRuns).toBe(2);
		expect(rollup.totalInputTokens).toBe(15_000);
		expect(rollup.totalOutputTokens).toBe(3_500);
		expect(rollup.totalCacheReadTokens).toBe(5_000);
		expect(rollup.totalCostUsd).toBeCloseTo(0.75, 6);
		expect(rollup.totalFailovers).toBe(1);
		expect(rollup.totalRetries).toBe(3);
	});

	it('round-trips PersonaFormDraft <-> ResolvedPersona and rejects malformed entries', () => {
		const snap = createStaticDemoSnapshot();
		const rel = snap.personas.find((p) => p.id === 'release-operator')!;
		const roundTrip = parsePersonaFormDraft(personaToFormDraft(rel));
		expect(roundTrip.ok).toBe(true);
		if (roundTrip.ok) {
			expect(roundTrip.persona).toEqual(rel);
		}

		const badModel = parsePersonaFormDraft({
			...emptyPersonaFormDraft(),
			id: 'custom-reviewer',
			name: 'Custom Reviewer',
			role: 'Reviews things',
			modelsText: 'openai/gpt-6.3-astra:super-ultra'
		});
		expect(badModel.ok).toBe(false);

		const badSkill = parsePersonaFormDraft({
			...emptyPersonaFormDraft(),
			id: 'custom-reviewer',
			name: 'Custom Reviewer',
			role: 'Reviews things',
			skillsText: '../escape'
		});
		expect(badSkill.ok).toBe(false);

		const urlMcp = parsePersonaFormDraft({
			...emptyPersonaFormDraft(),
			id: 'sec-auditor',
			name: 'Security Auditor',
			role: 'Audits auth boundaries',
			mcpServersText: 'sec-ro|https://mcp.local/sec|SEC_TOKEN'
		});
		expect(urlMcp.ok).toBe(true);
		if (urlMcp.ok) {
			expect(urlMcp.persona.mcp_allowlist.servers[0]).toEqual({
				name: 'sec-ro',
				command: null,
				args: [],
				url: 'https://mcp.local/sec',
				env_passthrough: ['SEC_TOKEN']
			});
		}
	});

	it('summarizes Workflow v2 outer and nested change_loop stages accurately', () => {
		const stacked = STATIC_DEMO_WORKFLOWS.find((w) => w.id === 'refactor-stacked-v2')!;
		const summary = summarizeWorkflowStages(stacked);
		expect(summary.outerCount).toBe(5);
		expect(summary.changeLoopCount).toBe(8);
		expect(summary.humanGateCount).toBe(2);
		expect(summary.waitSensorCount).toBe(1);
	});
});
