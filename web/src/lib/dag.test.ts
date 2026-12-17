import { describe, expect, it } from 'vitest';
import { buildRunTaskDag } from './dag';
import { createStaticDemoSnapshot } from './demo-snapshot';

describe('Interactive Task-History DAG engine (M1b PR 1)', () => {
	it('distinguishes logical depends_on from actual same-repo Git stacked PR lineage (P1 #2)', () => {
		const snapshot = createStaticDemoSnapshot();
		const dag = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', { showSupersededPlans: true });
		expect(dag).not.toBeNull();
		if (!dag) return;

		// Both Plan v1 (superseded) and Plan v2 (active) are present with a `replan` edge
		expect(dag.stats.planCount).toBe(2);
		expect(dag.stats.supersededPlanCount).toBe(1);
		expect(dag.edges.some((e) => e.kind === 'replan')).toBe(true);

		// Logical cross-repo `depends_on` edges are distinct from Git `stack_dep` edges
		const dependsEdges = dag.edges.filter((e) => e.kind === 'depends_on');
		expect(dependsEdges.length).toBeGreaterThanOrEqual(2);
		expect(dependsEdges.every((e) => e.label === 'depends on')).toBe(true);

		// Genuine same-repo Git stack lineage comes strictly from `change_repo_prs.parent_change_id`!
		const stackEdges = dag.edges.filter((e) => e.kind === 'stack_dep');
		expect(stackEdges).toHaveLength(1);
		expect(stackEdges[0].fromId).toBe('change:ch-gw-v2-sdk');
		expect(stackEdges[0].toId).toBe('change:ch-gw-v2-web');
		expect(stackEdges[0].label).toBe('stacked (sdk)');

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

		// Every node has valid positive SVG geometry and every edge ID is strictly unique
		const edgeIds = new Set(dag.edges.map((e) => e.id));
		expect(edgeIds.size).toBe(dag.edges.length);
		for (const node of dag.nodes) {
			expect(node.x).toBeGreaterThanOrEqual(0);
			expect(node.y).toBeGreaterThanOrEqual(0);
			expect(node.width).toBeGreaterThan(0);
			expect(node.height).toBeGreaterThan(0);
		}
	});

	it('resolves reversed declaration order and deduplicates repeated dependencies (P1 #3)', () => {
		const snapshot = createStaticDemoSnapshot();
		const planV2Changes = snapshot.changes.filter((c) => c.plan_id === 'plan-atlas-gw-v2');
		// Declare dependent (`ch-03-gateway-web`) BEFORE prerequisite (`ch-02-gateway-sdk`) with duplicate deps!
		const webCh = planV2Changes.find((c) => c.id === 'ch-gw-v2-web')!;
		const sdkCh = planV2Changes.find((c) => c.id === 'ch-gw-v2-sdk')!;
		webCh.created_at_ms = sdkCh.created_at_ms - 500;
		webCh.depends_on = ['ch-02-gateway-sdk', 'ch-02-gateway-sdk'];

		const dag = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', { showSupersededPlans: false })!;
		const webDeps = dag.edges.filter(
			(e) => e.kind === 'depends_on' && e.toId === 'change:ch-gw-v2-web'
		);
		expect(webDeps).toHaveLength(1);
		expect(webDeps[0].fromId).toBe('change:ch-gw-v2-sdk');
		expect(new Set(dag.edges.map((e) => e.id)).size).toBe(dag.edges.length);
	});

	it('places arbitrary declarative `all_merged` closing stages (e.g. `release_signoff`) after Changes with retry arcs (P1 #4)', () => {
		const snapshot = createStaticDemoSnapshot();
		const baseTs = 1_760_000_070_000;
		snapshot.stage_attempts.push(
			{
				id: 'att-gw-release-1',
				run_id: 'run-atlas-stacked-v2',
				change_id: null,
				stage_id: 'release_signoff',
				stage_kind: 'human',
				board_column: 'pr_and_merge',
				stage_label: 'Release Sign-Off',
				attempt_no: 1,
				parent_attempt_id: null,
				transition_reason: 'all_changes_merged',
				node_id: null,
				persona_id: null,
				mux_handle: null,
				last_event_offset: 0,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'revise',
				started_at_ms: baseTs,
				ended_at_ms: baseTs + 500
			},
			{
				id: 'att-gw-release-2',
				run_id: 'run-atlas-stacked-v2',
				change_id: null,
				stage_id: 'release_signoff',
				stage_kind: 'human',
				board_column: 'pr_and_merge',
				stage_label: 'Release Sign-Off',
				attempt_no: 2,
				parent_attempt_id: 'att-gw-release-1',
				transition_reason: 'human:revise',
				node_id: null,
				persona_id: null,
				mux_handle: null,
				last_event_offset: 0,
				status: 'waiting_for_human',
				verdict: null,
				outcome_transition: null,
				started_at_ms: baseTs + 1_000,
				ended_at_ms: null
			}
		);

		const dag = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', { showSupersededPlans: false })!;
		const planNode = dag.nodes.find((n) => n.id === 'plan:plan-atlas-gw-v2')!;
		const rel1 = dag.nodes.find((n) => n.id === 'att:att-gw-release-1')!;
		const rel2 = dag.nodes.find((n) => n.id === 'att:att-gw-release-2')!;

		// Placed AFTER the Plan & Change attempts (NOT before Plan!)
		expect(rel1.x).toBeGreaterThan(planNode.x);
		expect(rel2.x).toBeGreaterThan(rel1.x);
		expect(dag.edges.some((e) => e.fromId === 'att:att-gw-release-1' && e.toId === 'plan:plan-atlas-gw-v2')).toBe(false);
		// Retry of closing outer stage renders as a `'backtrack'` edge!
		expect(
			dag.edges.some(
				(e) =>
					e.fromId === 'att:att-gw-release-1' &&
					e.toId === 'att:att-gw-release-2' &&
					e.kind === 'backtrack'
			)
		).toBe(true);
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
