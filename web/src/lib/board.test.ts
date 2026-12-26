import { describe, expect, it } from 'vitest';
import {
	buildProjectSwimlanes,
	buildVisibleSubCardsByColumn,
	countTotalAttention,
	formatFeedbackMarkdown,
	KANBAN_COLUMNS,
	resolveChangeColumn,
	resolveRunColumn,
	shouldShowSubtasksForRun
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

	it('anchors multi-Change parent Stories at their least-advanced unfinished column and places subtasks across columns (Phase C2 / fb-59f4c4b2)', () => {
		const snapshot = createStaticDemoSnapshot();
		const runId = 'run-atlas-stacked-v2';
		const run = snapshot.runs.find((r) => r.id === runId)!;
		const existingChanges = snapshot.changes.filter((c) => c.run_id === runId);
		const templateCh = existingChanges[0];
		const baseAtt = snapshot.stage_attempts.find((a) => a.run_id === runId)!;

		// Build a 5-Change partial execution spread across Done, PR & Merge, Verify, Implement, and Queued!
		const ch1 = { ...templateCh, id: 'ch-5-1', slug: 'change-1', status: 'merged' as const, created_at_ms: 1 };
		const ch2 = { ...templateCh, id: 'ch-5-2', slug: 'change-2', status: 'waiting_for_external' as const, current_stage: 'pr_review_wait', created_at_ms: 2 };
		const ch3 = { ...templateCh, id: 'ch-5-3', slug: 'change-3', status: 'running' as const, current_stage: 'test_review', created_at_ms: 3 };
		const ch4 = { ...templateCh, id: 'ch-5-4', slug: 'change-4', status: 'running' as const, current_stage: 'implement', created_at_ms: 4 };
		const ch5 = { ...templateCh, id: 'ch-5-5', slug: 'change-5', status: 'queued' as const, current_stage: null, created_at_ms: 5 };

		const attMap = new Map([
			['ch-5-2', { ...baseAtt, id: 'a2', change_id: 'ch-5-2', stage_id: 'pr_review_wait', board_column: 'pr_and_merge' as const }],
			['ch-5-3', { ...baseAtt, id: 'a3', change_id: 'ch-5-3', stage_id: 'test_review', board_column: 'verify' as const }],
			['ch-5-4', { ...baseAtt, id: 'a4', change_id: 'ch-5-4', stage_id: 'implement', board_column: 'implement' as const }]
		]);

		expect(resolveChangeColumn(ch1)).toBe('done');
		expect(resolveChangeColumn(ch2, attMap.get('ch-5-2'))).toBe('pr_and_merge');
		expect(resolveChangeColumn(ch3, attMap.get('ch-5-3'))).toBe('verify');
		expect(resolveChangeColumn(ch4, attMap.get('ch-5-4'))).toBe('implement');
		// Queued Change maps to `implement` (never `intake`)!
		expect(resolveChangeColumn(ch5)).toBe('implement');

		// Even if latestAttempt is on Change 2 (`pr_and_merge`), Story MUST stay anchored in `implement`!
		const latestPrAtt = attMap.get('ch-5-2');
		expect(resolveRunColumn(run, latestPrAtt, [ch1, ch2, ch3, ch4, ch5], attMap)).toBe('implement');

		// Once ch4 & ch5 reach `verify`, Story advances to `verify`!
		const ch4v = { ...ch4, current_stage: 'test_review' };
		const ch5v = { ...ch5, status: 'running' as const, current_stage: 'test_review' };
		attMap.set('ch-5-4', { ...baseAtt, id: 'a4v', change_id: 'ch-5-4', board_column: 'verify' as const });
		attMap.set('ch-5-5', { ...baseAtt, id: 'a5v', change_id: 'ch-5-5', board_column: 'verify' as const });
		expect(resolveRunColumn(run, latestPrAtt, [ch1, ch2, ch3, ch4v, ch5v], attMap)).toBe('verify');

		// Once ALL 5 are merged while the Run is still running a post-Change stage (`doc`),
		// the all-merged fallback delegates to the post-Change attempt's column (`pr_and_merge`)!
		const allMerged = [ch1, ch2, ch3, ch4, ch5].map((c) => ({ ...c, status: 'merged' as const }));
		const postDocAtt = {
			...baseAtt,
			id: 'a-doc',
			change_id: null,
			stage_id: 'doc',
			board_column: 'pr_and_merge' as const
		};
		expect(
			resolveRunColumn({ ...run, status: 'running' }, postDocAtt, allMerged, attMap)
		).toBe('pr_and_merge');
		expect(resolveRunColumn({ ...run, status: 'completed' }, postDocAtt, allMerged, attMap)).toBe(
			'done'
		);

		// Genuine workflow backtracking (`backtrack_implement`) moves parent Story back to `implement`!
		const ch4Backtracked = { ...ch4v, current_stage: 'implement' };
		attMap.set('ch-5-4', {
			...baseAtt,
			id: 'a4-bt',
			change_id: 'ch-5-4',
			stage_id: 'implement',
			board_column: 'implement' as const
		});
		expect(
			resolveRunColumn(run, latestPrAtt, [ch1, ch2, ch3, ch4Backtracked, ch5v], attMap)
		).toBe('implement');

		// Superseded and cancelled Changes are excluded from anchoring!
		const supersededCh = { ...ch5, id: 'ch-sup', status: 'superseded' as const };
		const cancelledCh = { ...ch5, id: 'ch-can', status: 'cancelled' as const };
		expect(
			resolveRunColumn(run, latestPrAtt, [ch1, ch2, ch3, supersededCh, cancelledCh], attMap)
		).toBe('verify');

		// Pre-change-loop Run (still in `plan` with all Changes `queued`) stays in `plan`!
		const planAtt = { ...baseAtt, id: 'a-plan', change_id: null, stage_id: 'plan_signoff', board_column: 'plan' as const };
		const allQueued = [ch1, ch2].map((c) => ({ ...c, status: 'queued' as const }));
		expect(resolveRunColumn(run, planAtt, allQueued)).toBe('plan');
	});

	it('breaks equal-timestamp attempt ties in favor of the newer store-ordered attempt (Pass 1 P1)', () => {
		const snapshot = createStaticDemoSnapshot();
		const trAtt = snapshot.stage_attempts.find((a) => a.id === 'att-gw-web-tr-1')!;
		const signoffAtt = snapshot.stage_attempts.find((a) => a.id === 'att-gw-web-signoff-1')!;
		// Give both attempts the exact same `started_at_ms` (signoff appears later in ascending store order)
		signoffAtt.started_at_ms = trAtt.started_at_ms;

		const atlasLane = buildProjectSwimlanes(snapshot).find((s) => s.project.id === 'proj-atlas')!;
		expect(atlasLane.byColumn.pr_and_merge.map((c) => c.run.id)).toContain('run-atlas-stacked-v2');
		const card = atlasLane.byColumn.pr_and_merge.find((c) => c.run.id === 'run-atlas-stacked-v2')!;
		const webSub = card.subCards.find((s) => s.change.id === 'ch-gw-v2-web')!;
		expect(webSub.columnId).toBe('pr_and_merge');
		expect(webSub.latestAttempt?.id).toBe('att-gw-web-signoff-1');
	});

	it('respects 3-mode subtask visibility (selected, all, collapsed), manual overrides, and terminal-run exclusion in all mode', () => {
		const snapshot = createStaticDemoSnapshot();
		// Add superseded & cancelled Changes onto the ACTIVE v2 Plan (`ch-gw-v2-api`'s plan_id) to
		// prove BOTH are excluded by the status filter from the `subCards` denominator!
		const chTemplate = snapshot.changes.find((c) => c.id === 'ch-gw-v2-api')!;
		snapshot.changes.push(
			{
				...chTemplate,
				id: 'ch-superseded-extra',
				slug: 'superseded-extra',
				status: 'superseded'
			},
			{
				...chTemplate,
				id: 'ch-cancelled-extra',
				slug: 'cancelled-extra',
				status: 'cancelled'
			}
		);
		const atlasLane = buildProjectSwimlanes(snapshot).find((s) => s.project.id === 'proj-atlas')!;
		const stackedId = 'run-atlas-stacked-v2';
		const stackedCard = atlasLane.byColumn.pr_and_merge.find((c) => c.run.id === stackedId)!;
		expect(stackedCard.subCards).toHaveLength(3);

		// `selected` mode: hidden when nothing selected, visible when stacked Story is selected,
		// and manual collapse overrides `selected` and `all`!
		expect(
			shouldShowSubtasksForRun({
				runId: stackedId,
				subCardCount: 3,
				mode: 'selected',
				selectedRunId: null,
				manuallyExpandedRunIds: new Set()
			})
		).toBe(false);
		expect(
			shouldShowSubtasksForRun({
				runId: stackedId,
				subCardCount: 3,
				mode: 'selected',
				selectedRunId: stackedId,
				manuallyExpandedRunIds: new Set()
			})
		).toBe(true);
		expect(
			shouldShowSubtasksForRun({
				runId: stackedId,
				subCardCount: 3,
				mode: 'selected',
				selectedRunId: stackedId,
				manuallyExpandedRunIds: new Set(),
				manuallyCollapsedRunIds: new Set([stackedId])
			})
		).toBe(false);
		expect(
			shouldShowSubtasksForRun({
				runId: stackedId,
				subCardCount: 3,
				mode: 'all',
				selectedRunId: null,
				manuallyExpandedRunIds: new Set(),
				manuallyCollapsedRunIds: new Set([stackedId])
			})
		).toBe(false);

		// Terminal runs are automatically excluded in `all` mode unless manually expanded!
		expect(
			shouldShowSubtasksForRun({
				runId: stackedId,
				subCardCount: 3,
				mode: 'all',
				selectedRunId: null,
				manuallyExpandedRunIds: new Set(),
				isTerminalRun: true
			})
		).toBe(false);
		expect(
			shouldShowSubtasksForRun({
				runId: stackedId,
				subCardCount: 3,
				mode: 'all',
				selectedRunId: null,
				manuallyExpandedRunIds: new Set([stackedId]),
				isTerminalRun: true
			})
		).toBe(true);

		// `all` mode: shows sub-cards across their real columns (`done` and `pr_and_merge` in demo)
		const subByCol = buildVisibleSubCardsByColumn({
			lane: atlasLane,
			mode: 'all',
			selectedRunId: null,
			manuallyExpandedRunIds: new Set()
		});
		expect(subByCol.done).toHaveLength(1);
		expect(subByCol.pr_and_merge).toHaveLength(2);

		// `collapsed` mode hides all unless manually expanded per-Story
		const collapsedByCol = buildVisibleSubCardsByColumn({
			lane: atlasLane,
			mode: 'collapsed',
			selectedRunId: stackedId,
			manuallyExpandedRunIds: new Set()
		});
		expect(collapsedByCol.done).toHaveLength(0);
		expect(collapsedByCol.pr_and_merge).toHaveLength(0);

		const manualOverride = buildVisibleSubCardsByColumn({
			lane: atlasLane,
			mode: 'collapsed',
			selectedRunId: null,
			manuallyExpandedRunIds: new Set([stackedId])
		});
		expect(manualOverride.done).toHaveLength(1);
		expect(manualOverride.pr_and_merge).toHaveLength(2);
	});
});
