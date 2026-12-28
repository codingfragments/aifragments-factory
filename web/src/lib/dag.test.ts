import { describe, expect, it } from 'vitest';
import {
	buildRunTaskDag,
	computeNodeNeighborhood,
	computeViewportForBounds,
	CONTROLLER_RECOVER_STAGE_ID,
	hasActivePrSensorPlugin,
	isRunWaitingWithoutPrSensor,
	navigateDagNode,
	nextBulkLaneCollapseState
} from './dag';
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

	it('resolves reversed declaration order with visible upward attachment geometry and deduplicates repeated dependencies (P1 #2 & P1 #3)', () => {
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

		// Non-adjacent upward dependency (`ch-02` -> `ch-03` skipping intervening `ch-01` API lane!):
		// MUST route through the external left gutter (`gutterX < apiNode.x`) so BOTH the path AND
		// its label clear the intervening `API` rectangle cleanly!
		const fromNode = dag.nodes.find((n) => n.id === 'change:ch-gw-v2-sdk')!;
		const toNode = dag.nodes.find((n) => n.id === 'change:ch-gw-v2-web')!;
		const apiNode = dag.nodes.find((n) => n.id === 'change:ch-gw-v2-api')!;
		expect(fromNode.y).toBeGreaterThan(apiNode.y);
		expect(apiNode.y).toBeGreaterThan(toNode.y);
		expect(webDeps[0].labelX).toBeLessThan(apiNode.x);
		expect(webDeps[0].labelAnchor).toBe('end');
		expect(webDeps[0].path.startsWith(`M ${fromNode.x} `)).toBe(true);
		expect(webDeps[0].path.includes(` ${toNode.x} `)).toBe(true);

		// Non-adjacent stacked edge (`ch-02` -> `ch-03`) ALSO right-aligns in left gutter strictly clearing `API`!
		const webStack = dag.edges.find(
			(e) => e.kind === 'stack_dep' && e.fromId === 'change:ch-gw-v2-sdk' && e.toId === 'change:ch-gw-v2-web'
		)!;
		expect(webStack.labelX).toBeLessThan(apiNode.x);
		expect(webStack.labelAnchor).toBe('end');

		// Adjacent downward dependency geometry: api (`ch-01`) -> sdk (`ch-02`) connects source BOTTOM to target TOP!
		const apiToSdk = dag.edges.find(
			(e) => e.kind === 'depends_on' && e.fromId === 'change:ch-gw-v2-api' && e.toId === 'change:ch-gw-v2-sdk'
		)!;
		expect(apiNode.y).toBeLessThan(fromNode.y);
		expect(
			apiToSdk.path.startsWith(`M ${apiNode.x + apiNode.width * 0.65} ${apiNode.y + apiNode.height} `)
		).toBe(true);
		expect(apiToSdk.path.endsWith(` ${fromNode.x + fromNode.width * 0.65} ${fromNode.y}`)).toBe(true);
	});

	it('associates each Plan activation edge with its chronologically preceding sign-off during replanning (P1 #3)', () => {
		const snapshot = createStaticDemoSnapshot();
		const base = 1_760_000_000_000;
		// Add a second outer `plan` + `plan_signoff` cycle between Plan v1 (approved at BASE+35_000)
		// and Plan v2 (approved at BASE+42_000)!
		snapshot.stage_attempts.push(
			{
				id: 'att-gw-plan-2',
				run_id: 'run-atlas-stacked-v2',
				change_id: null,
				stage_id: 'plan',
				stage_kind: 'harness',
				board_column: 'plan',
				stage_label: 'Stacked Refactor Plan',
				attempt_no: 2,
				parent_attempt_id: 'att-gw-signoff-1',
				transition_reason: 'auto_replan_v2',
				node_id: 'local',
				harness_id: 'pi-plain',
				persona_id: 'staff-architect',
				mux_handle: null,
				last_event_offset: 900,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'pass',
				started_at_ms: base + 40_500,
				ended_at_ms: base + 41_000
			},
			{
				id: 'att-gw-signoff-2',
				run_id: 'run-atlas-stacked-v2',
				change_id: null,
				stage_id: 'plan_signoff',
				stage_kind: 'human',
				board_column: 'plan',
				stage_label: 'Plan Sign-Off',
				attempt_no: 2,
				parent_attempt_id: 'att-gw-plan-2',
				transition_reason: 'pass',
				node_id: null,
				harness_id: null,
				persona_id: null,
				mux_handle: null,
				last_event_offset: 0,
				status: 'succeeded',
				verdict: 'pass',
				outcome_transition: 'approve',
				started_at_ms: base + 41_500,
				ended_at_ms: base + 42_000
			}
		);

		const dag = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', { showSupersededPlans: true })!;
		// Plan v1 MUST be activated by signoff #1, NEVER by signoff #2!
		expect(
			dag.edges.some(
				(e) => e.fromId === 'att:att-gw-signoff-1' && e.toId === 'plan:plan-atlas-gw-v1' && e.label === 'activates'
			)
		).toBe(true);
		expect(
			dag.edges.some(
				(e) => e.fromId === 'att:att-gw-signoff-2' && e.toId === 'plan:plan-atlas-gw-v1'
			)
		).toBe(false);
		// Plan v2 MUST be activated by signoff #2 AND linked from Plan v1 by `replan`!
		expect(
			dag.edges.some(
				(e) => e.fromId === 'att:att-gw-signoff-2' && e.toId === 'plan:plan-atlas-gw-v2' && e.label === 'activates'
			)
		).toBe(true);
		expect(
			dag.edges.some(
				(e) => e.fromId === 'plan:plan-atlas-gw-v1' && e.toId === 'plan:plan-atlas-gw-v2' && e.kind === 'replan'
			)
		).toBe(true);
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
				harness_id: null,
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
				harness_id: null,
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

	it('hides superseded Plan lanes without reassigning Plan v1 sign-off to Plan v2 (P1 #3)', () => {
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
		expect(
			activeOnlyDag.edges.some(
				(e) => e.fromId === 'att:att-gw-signoff-1' && e.toId === 'plan:plan-atlas-gw-v2'
			)
		).toBe(false);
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

	it('supports collapsing Plan swimlanes (hiding child Changes) and Change swimlanes (hiding StageAttempts)', () => {
		const snapshot = createStaticDemoSnapshot();
		const full = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2')!;
		const collapsedPlan = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', {
			collapsedPlanIds: new Set(['plan-atlas-gw-v2'])
		})!;
		expect(collapsedPlan.lanes.length).toBeLessThan(full.lanes.length);
		const planLane = collapsedPlan.lanes.find((l) => l.entityId === 'plan-atlas-gw-v2');
		expect(planLane?.collapsible).toBe(true);
		expect(planLane?.collapsed).toBe(true);
		expect(
			collapsedPlan.nodes.filter((n) => n.kind === 'change' && n.change?.plan_id === 'plan-atlas-gw-v2')
		).toHaveLength(0);

		const changeWithAttempts = snapshot.changes.find(
			(c) =>
				c.plan_id === 'plan-atlas-gw-v2' &&
				snapshot.stage_attempts.some((a) => a.change_id === c.id)
		)!;
		const collapsedChange = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', {
			collapsedChangeIds: new Set([changeWithAttempts.id])
		})!;
		const chLane = collapsedChange.lanes.find((l) => l.entityId === changeWithAttempts.id);
		expect(chLane?.collapsible).toBe(true);
		expect(chLane?.collapsed).toBe(true);
		expect(collapsedChange.nodes.some((n) => n.id === `change:${changeWithAttempts.id}`)).toBe(true);
		expect(
			collapsedChange.nodes.filter(
				(n) => n.kind === 'attempt' && n.attempt?.change_id === changeWithAttempts.id
			)
		).toHaveLength(0);

		// Pass 5 P1 #1: Bulk "Expand all lanes" MUST expand collapsed Plans even when 0 Change lanes are visible
		// AND when mixed Plans (one collapsed, one expanded) exist!
		const onlyCollapsedPlan = nextBulkLaneCollapseState([], ['plan-atlas-gw-v2'], []);
		expect(onlyCollapsedPlan.shouldExpandAll).toBe(true);
		expect(onlyCollapsedPlan.nextCollapsedPlanIds).toEqual([]);
		expect(onlyCollapsedPlan.nextCollapsedChangeIds).toEqual([]);

		const mixedCollapsedPlan = nextBulkLaneCollapseState(
			['ch-visible-1'],
			['plan-atlas-gw-v1'],
			[]
		);
		expect(mixedCollapsedPlan.shouldExpandAll).toBe(true);
		expect(mixedCollapsedPlan.nextCollapsedPlanIds).toEqual([]);
		expect(mixedCollapsedPlan.nextCollapsedChangeIds).toEqual([]);
	});

	it('returns null for an unknown runId', () => {
		const snapshot = createStaticDemoSnapshot();
		expect(buildRunTaskDag(snapshot, 'nonexistent-run')).toBeNull();
	});

	it('marks active harnesses, concurrent Changes, Rex handles, canonical controller IDs & excludes non-harness/superseded agents (Phase D5 fb-f955bc6a)', () => {
		const snapshot = createStaticDemoSnapshot();
		const run = snapshot.runs.find((r) => r.id === 'run-atlas-stacked-v2')!;
		const activePlan = snapshot.plans.find((p) => p.run_id === run.id && p.status === 'active')!;
		const supersededPlan = snapshot.plans.find(
			(p) => p.run_id === run.id && p.status === 'superseded'
		)!;
		const activeChange = snapshot.changes.find(
			(c) =>
				c.plan_id === activePlan.id &&
				snapshot.stage_attempts.some((a) => a.change_id === c.id && a.stage_kind === 'harness')
		)!;
		const supersededChange = snapshot.changes.find((c) => c.plan_id === supersededPlan.id)!;
		const baseAtt = snapshot.stage_attempts.find(
			(a) => a.run_id === run.id && a.change_id === activeChange.id && a.stage_kind === 'harness'
		)!;

		// 1. Live harness Change attempt with Rex handle
		baseAtt.status = 'running';
		baseAtt.harness_id = 'pi-plain';
		baseAtt.mux_handle = {
			node_id: 'local',
			mux_kind: 'rex',
			session_id: 'sess-1',
			session_label: 'atlas-stacked',
			window_id: 'win-1',
			block_id: 'blk-live-1'
		};
		// 2. Controller detected strictly by literal canonical Rust wire stage ID (with custom persona)
		expect(CONTROLLER_RECOVER_STAGE_ID).toBe('factory-controller-recover');
		snapshot.stage_attempts.push({
			...baseAtt,
			id: 'att-ctrl-stage-only',
			change_id: null,
			stage_id: 'factory-controller-recover',
			stage_label: 'Controller Recovery',
			persona_id: 'custom-recoverer',
			status: 'running',
			started_at_ms: baseAtt.started_at_ms + 50_000,
			ended_at_ms: null
		});
		// 3. Controller detected strictly by persona ID (with custom stage ID)
		snapshot.stage_attempts.push({
			...baseAtt,
			id: 'att-ctrl-persona-only',
			change_id: null,
			stage_id: 'custom-recovery-stage',
			stage_label: 'Custom Recovery',
			persona_id: 'factory-controller',
			status: 'succeeded',
			started_at_ms: baseAtt.started_at_ms + 51_000,
			ended_at_ms: baseAtt.started_at_ms + 52_000
		});
		// 4. Non-harness (`wait` and `human`) stages MUST NOT inherit `run.harness_id`!
		snapshot.stage_attempts.push({
			...baseAtt,
			id: 'att-wait-no-harness',
			change_id: activeChange.id,
			stage_id: 'pr_review_wait',
			stage_kind: 'wait',
			stage_label: 'PR Review Wait',
			persona_id: null,
			harness_id: null,
			mux_handle: null,
			status: 'waiting_for_external',
			started_at_ms: baseAtt.started_at_ms + 53_000,
			ended_at_ms: null
		});
		snapshot.stage_attempts.push({
			...baseAtt,
			id: 'att-human-no-harness',
			change_id: activeChange.id,
			stage_id: 'pr_signoff',
			stage_kind: 'human',
			stage_label: 'PR Sign-off',
			persona_id: null,
			harness_id: null,
			mux_handle: null,
			status: 'waiting_for_human',
			started_at_ms: baseAtt.started_at_ms + 54_000,
			ended_at_ms: null
		});
		// 5. Running attempt under a SUPERSEDED plan/change MUST NOT count toward `activeAgentCount`!
		snapshot.stage_attempts.push({
			...baseAtt,
			id: 'att-superseded-running',
			change_id: supersededChange.id,
			status: 'running',
			started_at_ms: baseAtt.started_at_ms + 100,
			ended_at_ms: null
		});

		const dag = buildRunTaskDag(snapshot, run.id)!;
		const visibleLiveNodes = dag.nodes.filter(
			(n) => n.kind === 'attempt' && n.isActivelyExecuting
		);
		expect(dag.stats.activeAgentCount).toBe(visibleLiveNodes.length);
		expect(dag.nodes.find((n) => n.id === 'att:att-superseded-running')?.isActivelyExecuting).toBe(
			false
		);

		// Even when activeChange's lane is collapsed, its non-superseded running attempt STILL counts!
		const collapsedDag = buildRunTaskDag(snapshot, run.id, {
			collapsedChangeIds: new Set([activeChange.id])
		})!;
		expect(collapsedDag.stats.activeAgentCount).toBe(dag.stats.activeAgentCount);

		const liveNode = dag.nodes.find((n) => n.id === `att:${baseAtt.id}`)!;
		expect(liveNode.isLive).toBe(true);
		expect(liveNode.isActivelyExecuting).toBe(true);
		expect(liveNode.isController).toBe(false);
		expect(liveNode.activeHarnessId).toBe('pi-plain');
		expect(liveNode.hasRexHandle).toBe(true);

		const changeNode = dag.nodes.find((n) => n.id === `change:${baseAtt.change_id}`)!;
		expect(changeNode.isLive).toBe(true);
		expect(changeNode.isActivelyExecuting).toBe(true);

		expect(dag.nodes.find((n) => n.id === 'att:att-ctrl-stage-only')?.isController).toBe(true);
		expect(dag.nodes.find((n) => n.id === 'att:att-ctrl-persona-only')?.isController).toBe(true);
		expect(dag.nodes.find((n) => n.id === 'att:att-wait-no-harness')?.activeHarnessId).toBeNull();
		expect(dag.nodes.find((n) => n.id === 'att:att-human-no-harness')?.activeHarnessId).toBeNull();
	});

	it('computes 1-step / 2-step / full neighborhoods, centered viewport bounds, and keyboard cursor navigation (Phase D5 fb-e7666c2e)', () => {
		const snapshot = createStaticDemoSnapshot();
		const dag = buildRunTaskDag(snapshot, 'run-atlas-stacked-v2', { showSupersededPlans: true })!;
		const planV2 = dag.nodes.find((n) => n.id === 'plan:plan-atlas-gw-v2')!;

		const oneStep = computeNodeNeighborhood(dag, planV2.id, '1-step');
		const twoStep = computeNodeNeighborhood(dag, planV2.id, '2-step');
		const full = computeNodeNeighborhood(dag, planV2.id, 'full');

		expect(oneStep.nodeIds.has(planV2.id)).toBe(true);
		expect(oneStep.nodeIds.size).toBeGreaterThan(1);
		expect(twoStep.nodeIds.size).toBeGreaterThanOrEqual(oneStep.nodeIds.size);
		expect(full.nodeIds.size).toBe(dag.nodes.length);
		expect(oneStep.bounds.width).toBeLessThanOrEqual(full.bounds.width);

		const vp = computeViewportForBounds(oneStep.bounds, 640, 480);
		expect(vp.scale).toBeGreaterThanOrEqual(0.2);
		expect(vp.scale).toBeLessThanOrEqual(1.25);
		expect(Number.isFinite(vp.panX) && Number.isFinite(vp.panY)).toBe(true);

		// Keyboard navigation: right from root moves to child attempt, left returns to root, down moves to next lane
		const rootId = 'req:run-atlas-stacked-v2';
		const rightId = navigateDagNode(dag, rootId, 'right');
		expect(rightId).not.toBeNull();
		expect(navigateDagNode(dag, rightId!, 'left')).toBe(rootId);
		const downId = navigateDagNode(dag, rootId, 'down');
		expect(downId).not.toBeNull();
		expect(dag.nodes.find((n) => n.id === downId)!.laneId).not.toBe(
			dag.nodes.find((n) => n.id === rootId)!.laneId
		);
		expect(navigateDagNode(dag, downId!, 'up')).not.toBeNull();
	});

	it('detects waiting_for_external runs, waiting Changes, and pending ExternalWaits missing an active PR sensor plugin (Phase D5)', () => {
		const snapshot = createStaticDemoSnapshot();
		const run = snapshot.runs.find((r) => r.id === 'run-atlas-stacked-v2')!;
		// Start from a clean non-waiting baseline
		run.status = 'running';
		for (const c of snapshot.changes) {
			if (c.run_id === run.id) c.status = 'running';
		}
		for (const w of snapshot.external_waits) {
			if (w.run_id === run.id) w.status = 'resolved';
		}
		expect(isRunWaitingWithoutPrSensor(snapshot, run)).toBe(false);

		// 1. Run-level `waiting_for_external` triggers warning
		expect(isRunWaitingWithoutPrSensor(snapshot, { ...run, status: 'waiting_for_external' })).toBe(
			true
		);

		// 2. Waiting Change independently triggers warning even while Run status is 'running'
		const ch = snapshot.changes.find((c) => c.run_id === run.id)!;
		ch.status = 'waiting_for_external';
		expect(isRunWaitingWithoutPrSensor(snapshot, run)).toBe(true);
		ch.status = 'running';

		// 3. Pending ExternalWait independently triggers warning even while Run status is 'running'
		snapshot.external_waits.push({
			id: 'wait-test-1',
			run_id: run.id,
			attempt_id: 'att-any',
			plugin_id: 'github',
			status: 'pending',
			sensor_config_json: '{}',
			created_at_ms: 1,
			resolved_at_ms: null,
			consumed_at_ms: null
		});
		expect(isRunWaitingWithoutPrSensor(snapshot, run)).toBe(true);

		// 4. Terminal runs NEVER trigger the warning even with pending waits & no plugin
		expect(isRunWaitingWithoutPrSensor(snapshot, { ...run, status: 'completed' })).toBe(false);
		expect(isRunWaitingWithoutPrSensor(snapshot, { ...run, status: 'cancelled' })).toBe(false);

		// 5. Inactive/errored pr.poll plugin STILL triggers the warning
		snapshot.plugins.push({
			id: 'github-errored',
			name: 'External PR Sensor (github)',
			version: 'json-rpc-2.0',
			builtin: false,
			capabilities: ['pr.poll', 'pr.merge'],
			status: 'degraded',
			message: 'failed'
		});
		expect(hasActivePrSensorPlugin(snapshot)).toBe(false);
		expect(isRunWaitingWithoutPrSensor(snapshot, run)).toBe(true);

		// 6. Active pr.poll plugin clears the warning immediately
		snapshot.plugins.push({
			id: 'github',
			name: 'External PR Sensor (github)',
			version: 'json-rpc-2.0',
			builtin: false,
			capabilities: ['pr.poll', 'pr.merge'],
			status: 'active',
			message: null
		});
		expect(hasActivePrSensorPlugin(snapshot)).toBe(true);
		expect(isRunWaitingWithoutPrSensor(snapshot, run)).toBe(false);
	});
});
