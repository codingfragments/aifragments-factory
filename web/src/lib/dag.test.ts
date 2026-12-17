import { describe, expect, it } from 'vitest';
import { buildRunTaskDag } from './dag';
import { createStaticDemoSnapshot } from './demo-snapshot';

describe('Interactive Task-History DAG engine (M1b PR 1)', () => {
	it('builds multi-Plan, stacked multi-Change, conflict-backtrack, human-gate & external-wait DAG for Workflow v2', () => {
		const snapshot = createStaticDemoSnapshot();
		const dag = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', { showSupersededPlans: true });
		expect(dag).not.toBeNull();
		if (!dag) return;

		// Both Plan v1 (superseded) and Plan v2 (active) are present with a `replan` edge
		expect(dag.stats.planCount).toBe(2);
		expect(dag.stats.supersededPlanCount).toBe(1);
		expect(dag.edges.some((e) => e.kind === 'replan')).toBe(true);

		// Stacked PR dependency edges link ch-01 -> ch-02 -> ch-03 under Plan v2
		const stackEdges = dag.edges.filter((e) => e.kind === 'stack_dep');
		expect(stackEdges.length).toBeGreaterThanOrEqual(2);
		expect(stackEdges.every((e) => e.label === 'stacked on')).toBe(true);

		// Conflict-resolution arc rendered as a distinct `backtrack` edge with curved path
		const conflictEdge = dag.edges.find(
			(e) => e.kind === 'backtrack' && (e.label ?? '').includes('restack_conflict')
		);
		expect(conflictEdge).toBeDefined();
		expect(conflictEdge?.path.startsWith('M ')).toBe(true);

		// Zero-harness `wait` and `human` nodes carry exact pending badges and artifact counts
		const waitNode = dag.nodes.find((n) => n.id === 'att:att-gw-sdk-wait-1');
		expect(waitNode?.stageKind).toBe('wait');
		expect(waitNode?.hasPendingWait).toBe(true);

		const signoffNode = dag.nodes.find((n) => n.id === 'att:att-gw-web-signoff-1');
		expect(signoffNode?.stageKind).toBe('human');
		expect(signoffNode?.hasPendingGate).toBe(true);

		const verifyNode = dag.nodes.find((n) => n.id === 'att:att-gw-sdk-mv-1');
		expect(verifyNode?.artifactCount).toBe(1);

		// Every node has valid positive SVG geometry
		for (const node of dag.nodes) {
			expect(node.x).toBeGreaterThanOrEqual(0);
			expect(node.y).toBeGreaterThanOrEqual(0);
			expect(node.width).toBeGreaterThan(0);
			expect(node.height).toBeGreaterThan(0);
		}
	});

	it('hides superseded Plan lanes and nodes when showSupersededPlans=false', () => {
		const snapshot = createStaticDemoSnapshot();
		const fullDag = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', {
			showSupersededPlans: true
		})!;
		const activeOnlyDag = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', {
			showSupersededPlans: false
		})!;

		expect(activeOnlyDag.nodes.some((n) => n.id === 'plan:plan-atlas-gw-v1')).toBe(false);
		expect(activeOnlyDag.nodes.some((n) => n.id === 'plan:plan-atlas-gw-v2')).toBe(true);
		expect(activeOnlyDag.lanes.length).toBeLessThan(fullDag.lanes.length);
	});

	it('renders legacy M1a v1 runs cleanly with branching backtrack arcs and linked artifacts', () => {
		const snapshot = createStaticDemoSnapshot();
		const dag = buildRunTaskDag(snapshot, 'run-atlas-checkout');
		expect(dag).not.toBeNull();
		if (!dag) return;

		expect(dag.stats.attemptCount).toBe(4);
		expect(dag.stats.backtrackCount).toBeGreaterThanOrEqual(1);
		const reviewNode = dag.nodes.find((n) => n.id === 'att:att-atlas-rev-1');
		expect(reviewNode?.artifactCount).toBe(2);
		expect(reviewNode?.hasPendingGate).toBe(true);
	});

	it('returns null for an unknown runId', () => {
		const snapshot = createStaticDemoSnapshot();
		expect(buildRunTaskDag(snapshot, 'nonexistent-run')).toBeNull();
	});
});
