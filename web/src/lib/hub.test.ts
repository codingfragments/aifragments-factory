import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_WORKFLOWS } from './demo-snapshot';
import {
	awarenessAttentionCount,
	buildSkillsExtensionsCatalog,
	computeTelemetryRollup,
	dimensionMetaFor,
	emptyPersonaFormDraft,
	filterMemoryDocs,
	filterMemoryDocsByScope,
	filterMemoryProposals,
	getWorkflowDisplayMeta,
	isBuiltinPersonaId,
	isValidHttpUrl,
	LEGACY_V1_WORKFLOW_META,
	MEMORY_DIMENSIONS,
	memoryDocsRevision,
	parsePersonaFormDraft,
	personaToFormDraft,
	summarizeWorkflowStages,
	utf8ByteLength
} from './hub';

describe('Factory Hub view-model helpers (M1b PR 2)', () => {
	it('limits scope to owned documents, including tasks and unambiguous legacy repositories', () => {
		const snap = createStaticDemoSnapshot();
		const docs = snap.memory_docs;
		expect(filterMemoryDocsByScope(docs, 'all', snap)).toEqual(docs);
		expect(filterMemoryDocsByScope(docs, 'global', snap).map((d) => d.layer)).toEqual(['global']);
		const atlas = filterMemoryDocsByScope(docs, 'project:proj-atlas', snap);
		expect(atlas.map((d) => d.scope_id)).toEqual(['repo-atlas-api', 'req-atlas-stacked-v2']);
		expect(filterMemoryDocs(atlas, 'repository', 'all')).toEqual([atlas[0]]);

		const run = snap.runs.find((r) => r.requirement_id === 'req-atlas-stacked-v2')!;
		const legacy = { ...atlas[0], scope_id: 'api', rel_path: 'repos/api/note.md' };
		expect(filterMemoryDocsByScope([legacy], 'project:proj-atlas', snap)).toEqual([legacy]);
		snap.repositories.push({ ...snap.repositories[0], slug: 'api', id: 'other', project_id: 'proj-factory' });
		const qualified = { ...legacy, rel_path: 'repos/atlas-commerce/api/note.md' };
		const task = { ...atlas[1], scope_id: run.id };
		const project = { ...docs.find((doc) => doc.layer === 'project')!, scope_id: 'atlas-commerce' };
		const results = [legacy, qualified, task, project];
		expect(filterMemoryDocsByScope(results, 'project:proj-atlas', snap)).toEqual([qualified, task, project]);
		expect(filterMemoryDocsByScope(results, 'project:proj-factory', snap)).toEqual([]);
	});

	it('keeps closed proposals out of Open and separates post-promotion edits from approvals', () => {
		const snap = createStaticDemoSnapshot();
		const [open] = snap.memory_proposals;
		const approved = { ...open, id: 'approved', status: 'accepted' as const };
		const edited = { ...approved, id: 'edited' };
		const rejected = { ...open, id: 'rejected', status: 'rejected' as const };
		const proposals = [approved, open, edited, rejected];
		const [event] = snap.memory_awareness_events;
		expect(filterMemoryProposals(proposals, [
			{ ...event, proposal_id: approved.id, edited_block_sha256: null },
			{ ...event, proposal_id: edited.id, edited_block_sha256: 'changed' }
		])).toEqual({ Open: [open], Approved: [approved], Edited: [edited], Rejected: [rejected], All: proposals });
		expect(filterMemoryProposals([approved], []).Open).toEqual([]);
	});

	it('filters packs by template scope or project subscription', () => {
		const snap = createStaticDemoSnapshot();
		const project = snap.projects[0];
		project.memory_templates = ['ui'];
		const global = snap.memory_docs.find((doc) => doc.layer === 'global')!;
		const ui = { ...global, layer: 'project_template' as const, scope_id: 'ui' };
		const packs = [ui, { ...ui, scope_id: 'api' }];
		expect(filterMemoryDocsByScope([...packs, global], 'templates', snap)).toEqual(packs);
		expect(filterMemoryDocsByScope(packs, `project:${project.id}`, snap)).toEqual([ui]);
	});

	it('covers all memory dimensions with governance tiers', () => {
		expect(MEMORY_DIMENSIONS.map((d) => d.layer)).toEqual([
			'global',
			'project',
			'project_template',
			'repository',
			'workflow_type',
			'persona',
			'task'
		]);
		expect(dimensionMetaFor('global').governance).toBe('strict_pr');
		expect(dimensionMetaFor('project').governance).toBe('approval_gate');
		expect(dimensionMetaFor('persona').governance).toBe('auto_with_awareness');

		const snap = createStaticDemoSnapshot();
		expect(dimensionMetaFor('project_template').governance).toBe('approval_gate');
		snap.memory_docs.push({ ...snap.memory_docs[0], layer: 'project_template', source_kind: 'factory_repo' });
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

	it('aggregates skills, extensions, and persona-layer MCP additions across personas', () => {
		const snap = createStaticDemoSnapshot();
		expect(snap.personas.some((p) => p.id === 'merge-verifier')).toBe(true);
		expect(snap.personas.some((p) => p.id === 'docs-curator')).toBe(true);
		expect(isBuiltinPersonaId('docs-curator')).toBe(true);
		expect(isBuiltinPersonaId('custom-auditor')).toBe(false);

		const catalog = buildSkillsExtensionsCatalog(snap.personas);
		expect(catalog.extensions[0].name).toBe('factory-bridge.ts');
		expect(catalog.extensions[0].personaIds.length).toBe(snap.personas.length);

		const archCheck = catalog.skills.find((s) => s.name === 'cross-arch-check');
		expect(archCheck?.personaIds).toContain('merge-verifier');
		expect(archCheck?.personaIds).toContain('adversarial-reviewer');

		const releaseAudit = catalog.mcpAudit.find((r) => r.personaId === 'release-operator');
		expect(releaseAudit?.hasPersonaAdditions).toBe(true);
		const release = snap.personas.find((p) => p.id === 'release-operator')!;
		expect(releaseAudit?.servers[0].name).toBe(release.mcp_allowlist.servers[0].name);

		const verifierAudit = catalog.mcpAudit.find((r) => r.personaId === 'merge-verifier');
		expect(verifierAudit?.hasPersonaAdditions).toBe(false);
	});

	it('computes telemetry rollup across all 7 seeded demo runs with exact run_id parity (P2-7)', () => {
		const snap = createStaticDemoSnapshot();
		expect(snap.telemetry_summaries.map((t) => t.run_id).sort()).toEqual(
			snap.runs.map((r) => r.id).sort()
		);
		const demoRollup = computeTelemetryRollup(snap.telemetry_summaries);
		expect(demoRollup.totalRuns).toBe(7);
		expect(demoRollup.totalCostUsd).toBeCloseTo(0.41, 6);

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

	it('leaves the stage budget unlimited unless explicitly set', () => {
		const draft = { ...emptyPersonaFormDraft(), id: 'writer', name: 'Writer', role: 'Writes docs' };
		expect(draft.stage_budget_cap_usd).toBe('');
		expect(parsePersonaFormDraft(draft)).toMatchObject({
			ok: true,
			persona: { stage_budget_cap_usd: null }
		});
		expect(parsePersonaFormDraft({ ...draft, stage_budget_cap_usd: '3.25' })).toMatchObject({
			ok: true,
			persona: { stage_budget_cap_usd: 3.25 }
		});
	});

	it('matches backend validation rules (P0-2 numeric coercion, P1-5 UTF-8/ID bounds, P1-6 lossless MCP, P2-1/P2-2)', () => {
		const snap = createStaticDemoSnapshot();
		const rel = snap.personas.find((p) => p.id === 'release-operator')!;
		const roundTrip = parsePersonaFormDraft(personaToFormDraft(rel));
		expect(roundTrip.ok).toBe(true);
		if (roundTrip.ok) {
			expect(roundTrip.persona).toEqual(rel);
		}

		// P0-2: Numeric failover threshold value must never throw `.trim is not a function`
		const numericThreshold = parsePersonaFormDraft({
			...emptyPersonaFormDraft(),
			id: '_leading_underscore_81_chars_' + 'a'.repeat(55),
			name: 'Numeric Binding Test',
			role: 'Verifies numeric binding safety',
			max_transient_errors_before_failover: 3
		});
		expect(numericThreshold.ok).toBe(true);
		if (numericThreshold.ok) {
			expect(numericThreshold.persona.max_transient_errors_before_failover).toBe(3);
		}

		// P1-5: Dotted ID rejected (backend validate_safe_id forbids '.'); 129-char rejected; 128-char accepted
		expect(
			parsePersonaFormDraft({
				...emptyPersonaFormDraft(),
				id: 'reviewer.v2',
				name: 'Dotted',
				role: 'Should fail'
			}).ok
		).toBe(false);
		expect(
			parsePersonaFormDraft({
				...emptyPersonaFormDraft(),
				id: 'a'.repeat(128),
				name: 'Max ID',
				role: 'Valid 128'
			}).ok
		).toBe(true);
		expect(
			parsePersonaFormDraft({
				...emptyPersonaFormDraft(),
				id: 'a'.repeat(129),
				name: 'Too Long',
				role: 'Invalid 129'
			}).ok
		).toBe(false);

		// P1-5: UTF-8 multi-byte length enforcement (40 four-byte emoji = 160 UTF-8 bytes > 120)
		const multiByteName = '🚀'.repeat(31);
		expect(utf8ByteLength(multiByteName)).toBe(124);
		expect(
			parsePersonaFormDraft({
				...emptyPersonaFormDraft(),
				id: 'utf8-name-test',
				name: multiByteName,
				role: 'Valid role'
			}).ok
		).toBe(false);

		// P2-2: Reject single-dot '.' and traversal in skills/extensions
		expect(
			parsePersonaFormDraft({
				...emptyPersonaFormDraft(),
				id: 'dot-skill',
				name: 'Dot Skill',
				role: 'Invalid',
				skillsText: '.'
			}).ok
		).toBe(false);
		expect(
			parsePersonaFormDraft({
				...emptyPersonaFormDraft(),
				id: 'escape-skill',
				name: 'Escape Skill',
				role: 'Invalid',
				skillsText: '../escape'
			}).ok
		).toBe(false);

		// P1-6: Lossless MCP round-trip preserving spaces, pipes, and empty string arguments!
		const complexPersona = {
			...rel,
			id: 'complex-mcp',
			mcp_allowlist: {
				servers: [
					{
						name: 'local-tool',
						command: 'node',
						args: ['--flag', 'value with spaces', '', 'pipe|arg'],
						url: null,
						env_passthrough: ['API_TOKEN_A', 'API_TOKEN_B']
					},
					{
						name: 'remote-ro',
						command: null,
						args: [],
						url: 'https://mcp.internal.local:8443/v1/readonly',
						env_passthrough: ['REMOTE_TOKEN']
					}
				]
			}
		};
		const complexRoundTrip = parsePersonaFormDraft(personaToFormDraft(complexPersona));
		expect(complexRoundTrip.ok).toBe(true);
		if (complexRoundTrip.ok) {
			expect(complexRoundTrip.persona).toEqual(complexPersona);
		}

		// P2-1 & P2-4: Strict RFC-3986 HTTP(S) URL authority validation (including IPv6 & port rules)
		expect(isValidHttpUrl('https://mcp.internal.local/v1')).toBe(true);
		expect(isValidHttpUrl('http://127.0.0.1:8080/mcp')).toBe(true);
		expect(isValidHttpUrl('http://[::1]:8080/mcp')).toBe(true);
		expect(isValidHttpUrl('https://')).toBe(false);
		expect(isValidHttpUrl('https:///no-host')).toBe(false);
		expect(isValidHttpUrl('https://[not-an-ip]/')).toBe(false);
		expect(isValidHttpUrl('https://example.com:80:90/')).toBe(false);
		expect(isValidHttpUrl('https://example.com:+80/')).toBe(false);
		expect(isValidHttpUrl('https://user@host.local')).toBe(false);
		expect(isValidHttpUrl('javascript:alert(1)')).toBe(false);

		// P2-5: C1 control character (U+0081) rejected matching Rust `char::is_control()`
		expect(
			parsePersonaFormDraft({
				...emptyPersonaFormDraft(),
				id: 'c1-ctrl-test',
				name: 'C1 Control',
				role: 'Valid',
				mcpServers: [
					{
						name: 'ctrl-srv',
						transport: 'command',
						command: 'node',
						args: ['ok', 'bad\u0081arg'],
						url: '',
						envPassthroughText: ''
					}
				]
			}).ok
		).toBe(false);

		// P2-6: Model IDs containing ':' round-trip losslessly
		const colonModelPersona = {
			...rel,
			id: 'local-model',
			models: [{ provider: 'local', id: 'model:8b', thinking: 'medium' as const }],
			mcp_allowlist: { servers: [] }
		};
		const colonRoundTrip = parsePersonaFormDraft(personaToFormDraft(colonModelPersona));
		expect(colonRoundTrip.ok).toBe(true);
		if (colonRoundTrip.ok) {
			expect(colonRoundTrip.persona).toEqual(colonModelPersona);
		}
	});

	it('uses exact Rust-exported Workflow v2 catalog fixture (10 playbooks + summary/description/best_use)', () => {
		expect(STATIC_DEMO_WORKFLOWS).toHaveLength(10);
		for (const wf of STATIC_DEMO_WORKFLOWS) {
			const meta = getWorkflowDisplayMeta(wf);
			expect(meta.summary.length).toBeGreaterThan(10);
			expect(meta.description && meta.description.length).toBeGreaterThanOrEqual(meta.summary.length);
			expect(meta.bestUse && meta.bestUse.length).toBeGreaterThan(10);
		}
		expect(LEGACY_V1_WORKFLOW_META.summary.length).toBeGreaterThan(10);
		expect(LEGACY_V1_WORKFLOW_META.bestUse && LEGACY_V1_WORKFLOW_META.bestUse.length).toBeGreaterThan(
			10
		);

		const feature = STATIC_DEMO_WORKFLOWS.find((w) => w.id === 'feature-sdlc-v2')!;
		expect(feature.memory_defaults.task_max_bytes).toBe(8192);
		expect(feature.stages.find((s) => s.id === 'plan')?.max_retries).toBe(4);
		expect(feature.stages.find((s) => s.id === 'plan_signoff')?.max_cycles).toBe(4);

		const docSync = STATIC_DEMO_WORKFLOWS.find((w) => w.id === 'doc-sync-v2')!;
		const docWait = docSync.stages.find((s) => s.id === 'pr_review_wait')!;
		expect(docWait.sensor?.plugin).toBe('pr-sensor');
		expect(docWait.transitions.merged_externally).toBe('$completed');
		expect(docWait.transitions.approved_and_green).toBeUndefined();

		const stacked = STATIC_DEMO_WORKFLOWS.find((w) => w.id === 'refactor-stacked-v2')!;
		const summary = summarizeWorkflowStages(stacked);
		expect(summary.outerCount).toBe(5);
		expect(summary.changeLoopCount).toBe(8);
		expect(summary.humanGateCount).toBe(2);
		expect(summary.waitSensorCount).toBe(1);
		expect(summary.changeExecutionMode).toBe('sequential');

		const gsd = STATIC_DEMO_WORKFLOWS.find((w) => w.id === 'gsd-waves-v2')!;
		expect(summarizeWorkflowStages(gsd).changeExecutionMode).toBe('dependency_dag');

		const ralph = STATIC_DEMO_WORKFLOWS.find((w) => w.id === 'ralph-oracle-v2')!;
		const ralphSummary = summarizeWorkflowStages(ralph);
		expect(ralphSummary.changeExecutionMode).toBe('dependency_dag');
		expect(ralphSummary.humanGateCount).toBe(1);
	});

	it('produces stable memoryDocsRevision across equivalent replacement snapshots and changes on actual edits', () => {
		const snapA = createStaticDemoSnapshot();
		const snapB = createStaticDemoSnapshot();
		// Cloned replacement array (as produced by unrelated SSE StateUpdated refresh) in reversed order
		const clonedReversed = [...snapB.memory_docs].reverse().map((d) => ({ ...d }));
		expect(memoryDocsRevision(snapA.memory_docs)).toBe(memoryDocsRevision(clonedReversed));

		// Actual content hash / timestamp update changes the revision
		const modified = snapB.memory_docs.map((d, i) =>
			i === 0 ? { ...d, content_sha256: 'f'.repeat(64) } : { ...d }
		);
		expect(memoryDocsRevision(modified)).not.toBe(memoryDocsRevision(snapA.memory_docs));

		// Adding a promoted doc changes the revision
		const withAdded = [
			...snapB.memory_docs,
			{ ...snapB.memory_docs[0], id: 'mem-new-promoted', rel_path: 'global/new.md' }
		];
		expect(memoryDocsRevision(withAdded)).not.toBe(memoryDocsRevision(snapA.memory_docs));
	});
});
