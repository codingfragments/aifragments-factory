import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_WORKFLOWS } from './demo-snapshot';
import {
	previewCompiledWorkflow,
	resolveEffectiveRepoDeliveryFallback,
	resolveWorkflowParams
} from './workflow-params';

describe('workflow-params & local delivery helpers (Track 2B)', () => {
	it.each(['never', 'on_conflict', 'on_merge'])('previews the %s drift binding without changing the source', (mode) => {
		const wf = structuredClone(STATIC_DEMO_WORKFLOWS.find((w) => w.id === 'feature-sdlc-v2')!);
		wf.parameters!.drift = { ...wf.parameters!.branch_strategy!, binds: 'auto_rebase_on_main_drift' };
		const preview = previewCompiledWorkflow(wf, { drift: mode });
		expect(preview.spec.delivery.rebase_on_main.auto_rebase_on_main_drift).toBe(mode);
		expect(wf.delivery.rebase_on_main.auto_rebase_on_main_drift).toBe('on_merge');
	});

	it('merges 3 layers + presets and prunes false when: stages cleanly for live WorkflowStepsDag preview', () => {
		const featureWf = STATIC_DEMO_WORKFLOWS.find((w) => w.id === 'feature-sdlc-v2')!;
		expect(featureWf.parameters).toBeDefined();
		expect(featureWf.presets?.['autopush-stacked']).toBeDefined();

		const resolved = resolveWorkflowParams(
			featureWf,
			{ merge_mode: 'rebase' },
			{},
			'autopush-stacked',
			{ skip_plan_signoff: true }
		);
		expect(resolved.merge_mode).toBe('rebase');
		expect(resolved.branch_strategy).toBe('stacked');
		expect(resolved.auto_push_pr).toBe(true);
		expect(resolved.skip_plan_signoff).toBe(true);

		const compiled = previewCompiledWorkflow(featureWf, resolved);
		expect(compiled.spec.delivery.branch_strategy).toBe('stacked');
		expect(compiled.spec.delivery.merge_mode).toBe('rebase');
		expect(compiled.skippedStageIds).toContain('plan_signoff');
		expect(compiled.skippedStageIds).toContain('pr_signoff');

		const planStage = compiled.spec.stages.find((s) => s.id === 'plan')!;
		expect(planStage.transitions.pass).toBe('execute_changes');

		const loopStage = compiled.spec.stages.find((s) => s.kind === 'change_loop')!;
		expect(loopStage.stages.some((s) => s.id === 'pr_signoff')).toBe(false);
		expect(loopStage.stages.find((s) => s.id === 'test_review')!.transitions.pass).toBe('push_pr');

		// P1 #12: Stage-zero entry pruning (`[A, B, C]` skipping `A -> C` promotes `C` to stages[0]!)
		const customEntry = structuredClone(featureWf);
		customEntry.stages = [
			{
				...customEntry.stages[0],
				id: 'stage_a',
				when: 'param.skip_plan_signoff == false',
				transitions: { pass: 'stage_c' }
			},
			{ ...customEntry.stages[0], id: 'stage_b', when: undefined, transitions: { pass: 'stage_c' } },
			{ ...customEntry.stages[0], id: 'stage_c', when: undefined, transitions: { pass: '$completed' } }
		];
		const entryPreview = previewCompiledWorkflow(customEntry, { skip_plan_signoff: true });
		expect(entryPreview.previewError).toBeNull();
		expect(entryPreview.spec.stages[0].id).toBe('stage_c');

		// P1 #12: Bypass cycle (`stage_a -> stage_b -> stage_a`) MUST surface `previewError`!
		const cyclicWf = structuredClone(featureWf);
		cyclicWf.stages = [
			{
				...featureWf.stages[0],
				id: 'stage_a',
				when: 'param.skip_plan_signoff == false',
				transitions: { pass: 'stage_b' }
			},
			{
				...featureWf.stages[0],
				id: 'stage_b',
				when: 'param.skip_plan_signoff == false',
				transitions: { pass: 'stage_a' }
			}
		];
		const cyclicPreview = previewCompiledWorkflow(cyclicWf, { skip_plan_signoff: true });
		expect(cyclicPreview.previewError).toContain('bypass cycle');
	});

	it('resolves effective per-repository DeliveryMode across auto, workflow override, and repo override', () => {
		const snap = createStaticDemoSnapshot();
		const repo = { ...snap.repositories[0], git_url: null, delivery_mode: 'auto' as const };
		expect(resolveEffectiveRepoDeliveryFallback(repo, 'auto', true)).toBe('local_merge');
		expect(resolveEffectiveRepoDeliveryFallback(repo, 'local_branch', true)).toBe('local_branch');

		const remoteRepo = {
			...repo,
			git_url: 'https://github.com/org/repo.git',
			delivery_mode: 'auto' as const
		};
		expect(resolveEffectiveRepoDeliveryFallback(remoteRepo, 'auto', true)).toBe('remote_pr');
		expect(resolveEffectiveRepoDeliveryFallback(remoteRepo, 'auto', false)).toBe('local_branch');
		expect(
			resolveEffectiveRepoDeliveryFallback(
				{ ...remoteRepo, delivery_mode: 'local_merge' },
				'auto',
				true
			)
		).toBe('local_merge');
	});
});
