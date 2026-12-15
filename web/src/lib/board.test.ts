import { describe, expect, it } from 'vitest';
import {
	buildProjectSwimlanes,
	countTotalAttention,
	formatFeedbackMarkdown,
	KANBAN_COLUMNS,
	resolveRunColumn
} from './board';
import { createStaticDemoSnapshot } from './demo-snapshot';

describe('Swimlane Kanban view-model over Static Demo Snapshot', () => {
	it('groups demo runs across projects and prioritizes attention runs', () => {
		const snapshot = createStaticDemoSnapshot();
		const swimlanes = buildProjectSwimlanes(snapshot);

		expect(swimlanes).toHaveLength(2);
		const factoryLane = swimlanes.find((s) => s.project.id === 'proj-factory')!;
		const atlasLane = swimlanes.find((s) => s.project.id === 'proj-atlas')!;

		expect(factoryLane.totalRuns).toBe(5);
		expect(atlasLane.totalRuns).toBe(1);
		expect(atlasLane.byColumn.review).toHaveLength(1);
		expect(atlasLane.byColumn.review[0].pendingGates[0].gate_type).toBe('stage_approval');

		// Completed run lands in Done column
		const completedRun = snapshot.runs.find((r) => r.id === 'run-m0-domain')!;
		expect(resolveRunColumn(completedRun)).toBe('done');
		expect(factoryLane.byColumn.done).toHaveLength(1);

		// All 7 canonical columns exist on every swimlane
		for (const col of KANBAN_COLUMNS) {
			expect(Array.isArray(factoryLane.byColumn[col.id])).toBe(true);
		}

		// 5 of 6 demo runs currently require human attention or takeover
		expect(countTotalAttention(snapshot)).toBe(5);
	});

	it('exports local feedback items to clean Markdown', () => {
		const snapshot = createStaticDemoSnapshot();
		const md = formatFeedbackMarkdown(snapshot.feedback_items);
		expect(md).toContain('# Local Feedback Backlog');
		expect(md).toContain('fb-demo-1');
		expect(md).toContain('WaitingForHuman');
	});
});
