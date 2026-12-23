import { describe, expect, it } from 'vitest';
import {
	buildProjectSwimlanes,
	countTotalAttention,
	formatFeedbackMarkdown,
	KANBAN_COLUMNS,
	resolveRunColumn
} from './board';
import { createStaticDemoSnapshot } from './demo-snapshot';

describe('Unified Semantic Swimlane Kanban view-model (RFC-004 §3.2)', () => {
	it('groups v1 and v2 demo runs into the 7 semantic columns with private per-card stage labels', () => {
		const snapshot = createStaticDemoSnapshot();
		const swimlanes = buildProjectSwimlanes(snapshot);

		expect(swimlanes).toHaveLength(2);
		const factoryLane = swimlanes.find((s) => s.project.id === 'proj-factory')!;
		const atlasLane = swimlanes.find((s) => s.project.id === 'proj-atlas')!;

		expect(factoryLane.totalRuns).toBe(5);
		expect(atlasLane.totalRuns).toBe(2);

		// Legacy M1a `review` maps into semantic `verify` column with private display label preserved
		expect(atlasLane.byColumn.verify).toHaveLength(1);
		expect(atlasLane.byColumn.verify[0].pendingGates[0].gate_type).toBe('stage_approval');
		expect(atlasLane.byColumn.verify[0].stageLabel).toBe('Review / Arch / Docs');

		// Workflow v2 stacked multi-Change run lands in `pr_and_merge` with Plan v2 progress & HumanStageDecision!
		expect(atlasLane.byColumn.pr_and_merge).toHaveLength(1);
		const stackedCard = atlasLane.byColumn.pr_and_merge[0];
		expect(stackedCard.run.id).toBe('run-atlas-stacked-v2');
		expect(stackedCard.stageLabel).toBe('Pre-PR Sign-Off');
		expect(stackedCard.stageKind).toBe('human');
		expect(stackedCard.activePlan?.version).toBe(2);
		expect(stackedCard.planCount).toBe(2);
		expect(stackedCard.changes).toHaveLength(3);
		expect(stackedCard.mergedChangeCount).toBe(1);
		expect(stackedCard.pendingGates[0].gate_type).toBe('human_stage_decision');

		// Completed, failed, and cancelled terminal runs all land in Done column (PR 3)
		const completedRun = snapshot.runs.find((r) => r.id === 'run-m0-domain')!;
		expect(resolveRunColumn(completedRun)).toBe('done');
		expect(resolveRunColumn({ ...completedRun, status: 'failed' })).toBe('done');
		expect(resolveRunColumn({ ...completedRun, status: 'cancelled' })).toBe('done');
		expect(factoryLane.byColumn.done).toHaveLength(1);

		// All 7 canonical semantic columns exist on every swimlane
		expect(KANBAN_COLUMNS.map((c) => c.id)).toEqual([
			'intake',
			'discover',
			'plan',
			'implement',
			'verify',
			'pr_and_merge',
			'done'
		]);
		for (const col of KANBAN_COLUMNS) {
			expect(Array.isArray(factoryLane.byColumn[col.id])).toBe(true);
		}

		// 6 of 7 demo runs currently require human attention or takeover
		expect(countTotalAttention(snapshot)).toBe(6);
	});

	it('exports local feedback items to clean Markdown', () => {
		const snapshot = createStaticDemoSnapshot();
		const md = formatFeedbackMarkdown(snapshot.feedback_items);
		expect(md).toContain('# Local Feedback Backlog');
		expect(md).toContain('fb-demo-1');
		expect(md).toContain('WaitingForHuman');
	});
});
