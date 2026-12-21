import { describe, expect, test } from 'vitest';
import builtinWorkflowsRaw from './generated/builtin-workflows.json';
import type { WorkflowSpecV2 } from './generated';
import {
	buildWorkflowStepsDag,
	classifyWorkflowGroup,
	formatStageKindPlain,
	getWorkKindMeta,
	groupWorkflowsForCatalog,
	recommendWorkflowIdForWorkKind,
	REQUIREMENT_WORK_KINDS
} from './workflow-dag';

const BUILTIN_WORKFLOWS = builtinWorkflowsRaw as unknown as WorkflowSpecV2[];

describe('workflow-dag glossary, grouping, work-kind recommendations & compound SVG layout', () => {
	test('covers all 7 RequirementWorkKind variants including feature and improvement', () => {
		expect(REQUIREMENT_WORK_KINDS.map((k) => k.kind)).toEqual([
			'story',
			'feature',
			'improvement',
			'bug',
			'refactor',
			'spike',
			'docs'
		]);
		expect(getWorkKindMeta('improvement').recommendedWorkflowId).toBe('bugfix-fast-v2');
		expect(getWorkKindMeta('feature').recommendedWorkflowId).toBe('feature-sdlc-v2');
		expect(recommendWorkflowIdForWorkKind('bug', BUILTIN_WORKFLOWS, 'gsd-waves-v2')).toBe(
			'bugfix-fast-v2'
		);
		expect(recommendWorkflowIdForWorkKind('story', BUILTIN_WORKFLOWS, 'gsd-waves-v2')).toBe(
			'gsd-waves-v2'
		);
		expect(recommendWorkflowIdForWorkKind('refactor', BUILTIN_WORKFLOWS)).toBe(
			'refactor-stacked-v2'
		);
		expect(recommendWorkflowIdForWorkKind('spike', BUILTIN_WORKFLOWS)).toBe('research-spike-v2');
		expect(recommendWorkflowIdForWorkKind('docs', BUILTIN_WORKFLOWS)).toBe('doc-sync-v2');
	});

	test('groups all 10 built-in workflows into 5 Core + 5 Methodology + Custom', () => {
		expect(BUILTIN_WORKFLOWS).toHaveLength(10);
		const customWf: WorkflowSpecV2 = {
			...BUILTIN_WORKFLOWS[0],
			id: 'custom-team-flow-v2'
		};
		const sections = groupWorkflowsForCatalog([...BUILTIN_WORKFLOWS, customWf]);
		expect(sections.map((s) => s.group)).toEqual(['core', 'methodology', 'custom']);
		expect(sections[0].workflows).toHaveLength(5);
		expect(sections[1].workflows).toHaveLength(5);
		expect(sections[2].workflows.map((w) => w.id)).toEqual(['custom-team-flow-v2']);
		expect(classifyWorkflowGroup('feature-sdlc-v2')).toBe('core');
		expect(classifyWorkflowGroup('bmad-agile-v2')).toBe('methodology');
		expect(classifyWorkflowGroup('my-custom-v2')).toBe('custom');
	});

	test('formats plain-English stage executor kinds consistently', () => {
		expect(formatStageKindPlain('harness')).toBe('AI Agent');
		expect(formatStageKindPlain('human')).toBe('Human Gate');
		expect(formatStageKindPlain('wait')).toBe('External Wait');
		expect(formatStageKindPlain('change_loop')).toBe('Per-Change Fan-Out');
	});

	test('builds clean non-overlapping compound DAG layouts for all 10 built-in workflows', () => {
		for (const wf of BUILTIN_WORKFLOWS) {
			const dag = buildWorkflowStepsDag(wf);
			expect(dag.width).toBeGreaterThan(400);
			expect(dag.height).toBeGreaterThan(150);
			expect(dag.nodes.length).toBeGreaterThanOrEqual(wf.stages.length);
			expect(dag.edges.length).toBeGreaterThan(0);

			// Verify zero bounding-box overlap between any pair of nodes
			for (let i = 0; i < dag.nodes.length; i++) {
				for (let j = i + 1; j < dag.nodes.length; j++) {
					const a = dag.nodes[i];
					const b = dag.nodes[j];
					const overlapsX = a.x < b.x + b.width && a.x + a.width > b.x;
					const overlapsY = a.y < b.y + b.height && a.y + a.height > b.y;
					expect(overlapsX && overlapsY).toBe(false);
				}
			}

			// Verify RFC-006 concurrency badges surface cleanly on built-in parallel/agile workflows
			if (wf.id === 'gsd-waves-v2') {
				expect(dag.containers).toHaveLength(1);
				expect(dag.containers[0].concurrencyBadge).toBe('max 3 active');
				expect(dag.containers[0].overlapGuard).toBe(true);
				expect(dag.containers[0].hasRecoveryLane).toBe(true);
			}
			if (wf.id === 'ralph-oracle-v2') {
				expect(dag.containers).toHaveLength(1);
				expect(dag.containers[0].concurrencyBadge).toBe('max 4 active');
				expect(dag.containers[0].overlapGuard).toBe(true);
			}
			if (wf.id === 'bmad-agile-v2') {
				expect(dag.containers).toHaveLength(1);
				expect(dag.containers[0].concurrencyBadge).toBe('max 1 active');
				expect(dag.containers[0].overlapGuard).toBe(true);
			}
			if (wf.id === 'superpowers-tdd-v2') {
				const innerHappy = dag.nodes.filter((n) => n.scope === 'inner' && n.lane === 'happy');
				const innerRec = dag.nodes.filter((n) => n.scope === 'inner' && n.lane === 'recovery');
				expect(innerHappy).toHaveLength(8);
				expect(innerRec.map((n) => n.stageId)).toEqual(['conflict_resolve', 'merge_verify']);
			}
			if (wf.id === 'bugfix-fast-v2' || wf.id === 'research-spike-v2' || wf.id === 'doc-sync-v2') {
				expect(dag.containers).toHaveLength(0);
			}
		}
	});
});
