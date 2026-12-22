import type {
	ArtifactRecord,
	Change,
	ChangeRepoPr,
	ExternalWait,
	FactorySnapshot,
	GateRecord,
	Plan,
	Requirement,
	Run,
	SemanticBoardColumn,
	StageAttempt,
	StageKind
} from './generated';

export type DagNodeKind = 'requirement' | 'plan' | 'change' | 'attempt';
export type DagEdgeKind = 'forward' | 'backtrack' | 'replan' | 'stack_dep' | 'depends_on' | 'contains';

export interface DagNode {
	id: string;
	kind: DagNodeKind;
	label: string;
	sublabel: string;
	status: string;
	laneId: string;
	x: number;
	y: number;
	width: number;
	height: number;
	superseded: boolean;
	stageKind?: StageKind;
	boardColumn?: SemanticBoardColumn;
	attemptNo?: number;
	hasPendingGate: boolean;
	hasPendingWait: boolean;
	hasConflict: boolean;
	artifactCount: number;
	// Backing typed domain entities for inspector
	requirement?: Requirement;
	run?: Run;
	plan?: Plan;
	change?: Change;
	attempt?: StageAttempt;
	prs: ChangeRepoPr[];
	artifacts: ArtifactRecord[];
	gates: GateRecord[];
	waits: ExternalWait[];
}

export interface DagEdge {
	id: string;
	fromId: string;
	toId: string;
	kind: DagEdgeKind;
	label: string | null;
	path: string;
	labelX: number;
	labelY: number;
	labelAnchor: 'middle' | 'end';
}

export interface DagLane {
	id: string;
	title: string;
	subtitle: string;
	kind: 'outer' | 'plan_superseded' | 'change';
	y: number;
	height: number;
	superseded: boolean;
	collapsible?: boolean;
	collapsed?: boolean;
	entityKind?: 'plan' | 'change';
	entityId?: string;
	childCount?: number;
}

export interface RunTaskDag {
	runId: string;
	width: number;
	height: number;
	lanes: DagLane[];
	nodes: DagNode[];
	edges: DagEdge[];
	stats: {
		planCount: number;
		supersededPlanCount: number;
		changeCount: number;
		attemptCount: number;
		backtrackCount: number;
		conflictCount: number;
		prCount: number;
	};
}

/**
 * Shared bulk collapse/expand transition for TaskHistoryDag toolbar button (Pass 5 P1 #1):
 * guarantees button label and click handler always use the exact same predicate so collapsed Plans
 * always expand cleanly even when 0 Change lanes are currently visible!
 */
export function nextBulkLaneCollapseState(
	collapsibleChangeIds: readonly string[],
	collapsedPlanIds: readonly string[],
	collapsedChangeIds: readonly string[]
): {
	shouldExpandAll: boolean;
	nextCollapsedPlanIds: string[];
	nextCollapsedChangeIds: string[];
} {
	const changeSet = new Set(collapsedChangeIds);
	const allVisibleChangesCollapsed =
		collapsibleChangeIds.length > 0 && collapsibleChangeIds.every((id) => changeSet.has(id));
	const shouldExpandAll = allVisibleChangesCollapsed || collapsedPlanIds.length > 0;
	if (shouldExpandAll) {
		return {
			shouldExpandAll: true,
			nextCollapsedPlanIds: [],
			nextCollapsedChangeIds: []
		};
	}
	return {
		shouldExpandAll: false,
		nextCollapsedPlanIds: [...collapsedPlanIds],
		nextCollapsedChangeIds: [...collapsibleChangeIds]
	};
}

export interface BuildDagOptions {
	showSupersededPlans?: boolean;
	collapsedPlanIds?: ReadonlySet<string>;
	collapsedChangeIds?: ReadonlySet<string>;
}

const NODE_W = 196;
const NODE_H = 70;
const COL_GAP = 56;
const COL_STEP = NODE_W + COL_GAP;
const LANE_H = 112;
const LANE_GAP = 16;
const PAD_LEFT = 28;
const PAD_TOP = 24;
const LANE_HEADER_OFFSET = 26;

function isBacktrackAttempt(attempt: StageAttempt, parent: StageAttempt | undefined): boolean {
	if (attempt.attempt_no > 1) return true;
	const reason = (attempt.transition_reason ?? '').toLowerCase();
	if (
		reason.includes('backtrack') ||
		reason.includes('revise') ||
		reason.includes('re_discover') ||
		reason.includes('review_comment') ||
		reason.includes('ci_failed') ||
		reason.includes('conflict')
	) {
		return true;
	}
	if (parent && parent.verdict && parent.verdict !== 'pass') return true;
	return false;
}

function makeEdgePath(from: DagNode, to: DagNode, kind: DagEdgeKind): {
	path: string;
	labelX: number;
	labelY: number;
	labelAnchor: 'middle' | 'end';
} {
	const x1 = from.x + from.width;
	const y1 = from.y + from.height / 2;
	const x2 = to.x;
	const y2 = to.y + to.height / 2;

	if (kind === 'backtrack') {
		// Distinct arched curve above the horizontal centerline so retries/backtracks stand out visually
		const midX = (x1 + x2) / 2;
		const archY = Math.min(y1, y2) - 28;
		return {
			path: `M ${x1} ${y1} C ${x1 + 24} ${archY}, ${x2 - 24} ${archY}, ${x2} ${y2}`,
			labelX: midX,
			labelY: archY - 4,
			labelAnchor: 'middle'
		};
	}

	if (kind === 'stack_dep' || kind === 'depends_on') {
		const verticalSpan = Math.abs(to.y - from.y);
		const isNonAdjacent = verticalSpan > LANE_H + LANE_GAP + 4;
		if (isNonAdjacent) {
			// P1 #2 & P2: Route non-adjacent dependency/stack edges through the external left gutter
			// AND right-align labels (`text-anchor="end"`) so their full text extends leftward
			// strictly outside every Change rectangle with zero overlap!
			const gutterOffset = kind === 'stack_dep' ? 18 : 34;
			const gutterX = Math.max(12, Math.min(from.x, to.x) - gutterOffset);
			const yFrac = kind === 'stack_dep' ? 0.35 : 0.65;
			const sx = from.x;
			const sy = from.y + from.height * yFrac;
			const tx = to.x;
			const ty = to.y + to.height * yFrac;
			return {
				path: `M ${sx} ${sy} C ${gutterX} ${sy}, ${gutterX} ${ty}, ${tx} ${ty}`,
				labelX: gutterX - 6,
				labelY: (sy + ty) / 2 + (kind === 'stack_dep' ? -6 : 8),
				labelAnchor: 'end'
			};
		}
		// Adjacent Changes: direction-aware vertical attachment outside both node rectangles!
		const offsetFrac = kind === 'stack_dep' ? 0.25 : 0.65;
		const sx = from.x + from.width * offsetFrac;
		const tx = to.x + to.width * offsetFrac;
		const upward = from.y > to.y;
		const sy = upward ? from.y : from.y + from.height;
		const ty = upward ? to.y + to.height : to.y;
		const midY = (sy + ty) / 2;
		return {
			path: `M ${sx} ${sy} C ${sx} ${midY}, ${tx} ${midY}, ${tx} ${ty}`,
			labelX: (sx + tx) / 2 + 8,
			labelY: midY,
			labelAnchor: 'middle'
		};
	}

	const dx = Math.max(28, Math.abs(x2 - x1) * 0.45);
	return {
		path: `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`,
		labelX: (x1 + x2) / 2,
		labelY: (y1 + y2) / 2 - 6,
		labelAnchor: 'middle'
	};
}

/**
 * Deterministically build the interactive branching Task-History DAG for a Run:
 * `Requirement/Run -> Outer StageAttempts & Plans (v1..vN) -> Changes (with stacked PR edges) -> StageAttempts (with backtrack arcs)`.
 * Works natively on both RFC-004 Workflow v2 runs AND legacy M1a v1 runs.
 */
export function buildRunTaskDag(
	snapshot: FactorySnapshot,
	runId: string,
	options: BuildDagOptions = {}
): RunTaskDag | null {
	const showSuperseded = options.showSupersededPlans ?? true;
	const collapsedPlanIds = options.collapsedPlanIds ?? new Set<string>();
	const collapsedChangeIds = options.collapsedChangeIds ?? new Set<string>();
	const run = snapshot.runs.find((r) => r.id === runId);
	if (!run) return null;

	const requirement = snapshot.requirements.find((r) => r.id === run.requirement_id);
	const allPlans = snapshot.plans
		.filter((p) => p.run_id === run.id)
		.sort((a, b) => a.version - b.version);
	const visiblePlans = showSuperseded
		? allPlans
		: allPlans.filter((p) => p.status !== 'superseded');
	const allChanges = snapshot.changes
		.filter((c) => c.run_id === run.id)
		.sort((a, b) => a.created_at_ms - b.created_at_ms);
	const allPrs = snapshot.change_repo_prs.filter((p) => p.run_id === run.id);
	const allAttempts = snapshot.stage_attempts
		.filter((a) => a.run_id === run.id)
		.sort((a, b) => a.started_at_ms - b.started_at_ms);
	const attemptById = new Map(allAttempts.map((a) => [a.id, a]));
	const allArtifacts = snapshot.artifacts.filter((a) => attemptById.has(a.attempt_id));
	const allGates = snapshot.gates.filter((g) => g.run_id === run.id);
	const allWaits = snapshot.external_waits.filter((w) => w.run_id === run.id);
	const artifactsByAttempt = new Map<string, ArtifactRecord[]>();
	for (const art of allArtifacts) {
		const list = artifactsByAttempt.get(art.attempt_id) ?? [];
		list.push(art);
		artifactsByAttempt.set(art.attempt_id, list);
	}
	const gatesByAttempt = new Map<string, GateRecord[]>();
	for (const g of allGates) {
		const list = gatesByAttempt.get(g.attempt_id) ?? [];
		list.push(g);
		gatesByAttempt.set(g.attempt_id, list);
	}
	const waitsByAttempt = new Map<string, ExternalWait[]>();
	for (const w of allWaits) {
		const list = waitsByAttempt.get(w.attempt_id) ?? [];
		list.push(w);
		waitsByAttempt.set(w.attempt_id, list);
	}

	const lanes: DagLane[] = [];
	const nodes: DagNode[] = [];
	const nodeById = new Map<string, DagNode>();
	const edges: DagEdge[] = [];
	const seenEdgeKeys = new Set<string>();
	let backtrackCount = 0;

	const pushNode = (node: DagNode) => {
		nodes.push(node);
		nodeById.set(node.id, node);
	};

	const pushEdge = (fromId: string, toId: string, kind: DagEdgeKind, label: string | null) => {
		const from = nodeById.get(fromId);
		const to = nodeById.get(toId);
		if (!from || !to) return;
		const dedupKey = `${fromId}->${toId}:${kind}:${label ?? ''}`;
		if (seenEdgeKeys.has(dedupKey)) return;
		seenEdgeKeys.add(dedupKey);
		if (kind === 'backtrack') backtrackCount += 1;
		const geom = makeEdgePath(from, to, kind);
		edges.push({
			id: `edge:${dedupKey}`,
			fromId,
			toId,
			kind,
			label,
			...geom
		});
	};

	// --- Lane 0: Outer / Run Timeline (`Requirement` -> outer attempts -> Plans -> closing outer attempts) ---
	let nextLaneY = PAD_TOP;
	const outerLaneId = 'lane:outer';
	const outerLaneY = nextLaneY;
	lanes.push({
		id: outerLaneId,
		title: 'Run & Outer Stages',
		subtitle: `${run.workflow_id} · ${requirement?.workflow_family ?? 'workflow'}`,
		kind: 'outer',
		y: outerLaneY,
		height: LANE_H,
		superseded: false
	});
	nextLaneY += LANE_H + LANE_GAP;

	const rootId = `req:${run.id}`;
	pushNode({
		id: rootId,
		kind: 'requirement',
		label: requirement?.title ?? run.id,
		sublabel: `${run.workflow_id} · ${run.workspace.repos.length} repo${run.workspace.repos.length === 1 ? '' : 's'}`,
		status: run.status,
		laneId: outerLaneId,
		x: PAD_LEFT,
		y: outerLaneY + LANE_HEADER_OFFSET,
		width: NODE_W,
		height: NODE_H,
		superseded: false,
		hasPendingGate: false,
		hasPendingWait: false,
		hasConflict: false,
		artifactCount: 0,
		requirement,
		run,
		prs: [],
		artifacts: [],
		gates: [],
		waits: []
	});

	// P1 #4: Partition outer attempts (`change_id === null`) by chronology & lineage (NOT hardcoded
	// stage ID `'doc'`!) so arbitrary `all_merged` outer targets (e.g. `release_signoff`, `doc`,
	// `post_merge_qa`) and their retries/backtracks are placed after the Change loop!
	const changeAttempts = allAttempts.filter((a) => a.change_id !== null);
	const firstChangeStart =
		changeAttempts.length > 0 ? changeAttempts[0].started_at_ms : Number.POSITIVE_INFINITY;
	const lastChangeEnd =
		changeAttempts.length > 0
			? Math.max(...changeAttempts.map((a) => a.ended_at_ms ?? a.started_at_ms))
			: Number.POSITIVE_INFINITY;
	const outerAttempts = allAttempts.filter((a) => a.change_id === null);
	const postOuterIds = new Set<string>();
	for (const att of outerAttempts) {
		const isPostByLineage =
			att.transition_reason === 'all_changes_merged' ||
			(att.parent_attempt_id !== null && postOuterIds.has(att.parent_attempt_id));
		const isPostByChronology =
			changeAttempts.length > 0 &&
			att.started_at_ms > firstChangeStart &&
			att.started_at_ms >= lastChangeEnd &&
			att.stage_id !== 'plan' &&
			att.stage_id !== 'plan_signoff';
		if (isPostByLineage || isPostByChronology) {
			postOuterIds.add(att.id);
		}
	}
	const preOuter = outerAttempts.filter((a) => !postOuterIds.has(a.id));
	const postOuter = outerAttempts.filter((a) => postOuterIds.has(a.id));

	let outerCol = 1;
	let prevOuterNodeId = rootId;
	for (const att of preOuter) {
		const nid = `att:${att.id}`;
		const attGates = gatesByAttempt.get(att.id) ?? [];
		const attWaits = waitsByAttempt.get(att.id) ?? [];
		const attArts = artifactsByAttempt.get(att.id) ?? [];
		const parent = att.parent_attempt_id ? attemptById.get(att.parent_attempt_id) : undefined;
		const bt = isBacktrackAttempt(att, parent);

		pushNode({
			id: nid,
			kind: 'attempt',
			label: att.stage_label ?? att.stage_id,
			sublabel: `${att.stage_id} #${att.attempt_no} · ${att.persona_id ?? att.stage_kind}`,
			status: att.status,
			laneId: outerLaneId,
			x: PAD_LEFT + outerCol * COL_STEP,
			y: outerLaneY + LANE_HEADER_OFFSET,
			width: NODE_W,
			height: NODE_H,
			superseded: false,
			stageKind: att.stage_kind,
			boardColumn: att.board_column,
			attemptNo: att.attempt_no,
			hasPendingGate: attGates.some((g) => g.status === 'pending'),
			hasPendingWait: attWaits.some((w) => w.status === 'pending'),
			hasConflict: false,
			artifactCount: attArts.length,
			attempt: att,
			prs: [],
			artifacts: attArts,
			gates: attGates,
			waits: attWaits
		});

		const sourceId =
			att.parent_attempt_id && nodeById.has(`att:${att.parent_attempt_id}`)
				? `att:${att.parent_attempt_id}`
				: prevOuterNodeId;
		const edgeLabel = att.transition_reason ?? parent?.outcome_transition ?? null;
		pushEdge(sourceId, nid, bt ? 'backtrack' : 'forward', edgeLabel);
		prevOuterNodeId = nid;
		outerCol += 1;
	}

	// --- Plans & Change Swimlanes (RFC-004 §3.1) ---
	// P1 #3: Compute chronological Plan activation attribution over `allPlans` BEFORE applying the
	// visibility filter so hiding superseded Plans NEVER reassigns Plan v1's sign-off to Plan v2!
	const activatorByPlanId = new Map<string, string | null>();
	{
		let cutoffFloor = Number.NEGATIVE_INFINITY;
		for (const plan of allPlans) {
			const cutoff = plan.approved_at_ms ?? plan.created_at_ms;
			let best: StageAttempt | null = null;
			for (const att of preOuter) {
				if (att.started_at_ms > cutoffFloor && att.started_at_ms <= cutoff) {
					if (!best || att.started_at_ms >= best.started_at_ms) {
						best = att;
					}
				}
			}
			activatorByPlanId.set(plan.id, best ? `att:${best.id}` : null);
			cutoffFloor = cutoff;
		}
	}

	let maxChangeRightCol = outerCol;
	let prevPlanNodeId: string | null = null;
	const activeChangeLastNodeIds: string[] = [];

	for (const plan of visiblePlans) {
		const isSuperseded = plan.status === 'superseded';
		const planLaneId = `lane:plan:${plan.id}`;
		const planLaneY = nextLaneY;
		const planChanges = allChanges.filter((c) => c.plan_id === plan.id);
		const planCollapsed = planChanges.length > 0 && collapsedPlanIds.has(plan.id);
		lanes.push({
			id: planLaneId,
			title: `Plan v${plan.version} (${plan.status})`,
			subtitle: `${plan.summary} · ${planChanges.length} change${planChanges.length === 1 ? '' : 's'}`,
			kind: isSuperseded ? 'plan_superseded' : 'outer',
			y: planLaneY,
			height: LANE_H,
			superseded: isSuperseded,
			collapsible: planChanges.length > 0,
			collapsed: planCollapsed,
			entityKind: 'plan',
			entityId: plan.id,
			childCount: planChanges.length
		});
		nextLaneY += LANE_H + LANE_GAP;

		const planNodeId = `plan:${plan.id}`;
		const activatorId = activatorByPlanId.get(plan.id) ?? null;
		const activatorNode = activatorId ? nodeById.get(activatorId) : undefined;
		const planCol = activatorNode
			? Math.max(1, Math.round((activatorNode.x - PAD_LEFT) / COL_STEP))
			: Math.max(1, outerCol - 1);
		pushNode({
			id: planNodeId,
			kind: 'plan',
			label: `Plan v${plan.version}${plan.implicit ? ' (Implicit)' : ''}`,
			sublabel: plan.summary,
			status: plan.status,
			laneId: planLaneId,
			x: PAD_LEFT + planCol * COL_STEP,
			y: planLaneY + LANE_HEADER_OFFSET,
			width: NODE_W,
			height: NODE_H,
			superseded: isSuperseded,
			hasPendingGate: false,
			hasPendingWait: false,
			hasConflict: false,
			artifactCount: 0,
			plan,
			prs: [],
			artifacts: [],
			gates: [],
			waits: []
		});

		if (prevPlanNodeId) {
			pushEdge(prevPlanNodeId, planNodeId, 'replan', `replan v${plan.version}`);
			if (activatorId) {
				pushEdge(activatorId, planNodeId, 'contains', 'activates');
			}
		} else if (activatorId) {
			pushEdge(activatorId, planNodeId, 'contains', 'activates');
		} else {
			pushEdge(
				rootId,
				planNodeId,
				plan.version > 1 ? 'replan' : 'contains',
				plan.version > 1 ? `replan v${plan.version}` : 'activates'
			);
		}
		prevPlanNodeId = planNodeId;

		if (planCollapsed) {
			if (!isSuperseded) {
				activeChangeLastNodeIds.push(planNodeId);
			}
			if (planCol + 1 > maxChangeRightCol) {
				maxChangeRightCol = planCol + 1;
			}
			continue;
		}

		// P1 #3: Pass 1 — materialize ALL Change nodes & their attempts first so forward/reversed
		// declaration order NEVER drops a valid dependency edge!
		const changeNodeBySlug = new Map<string, string>();
		const changeNodeById = new Map<string, string>();
		for (const ch of planChanges) {
			const chLaneId = `lane:change:${ch.id}`;
			const chLaneY = nextLaneY;
			const chPrs = allPrs.filter((p) => p.change_id === ch.id);
			const chConflict = chPrs.some((p) => p.restack_state === 'conflict');
			const chSuperseded = isSuperseded || ch.status === 'superseded';
			const chAttempts = allAttempts.filter((a) => a.change_id === ch.id);
			const chCollapsed = chAttempts.length > 0 && collapsedChangeIds.has(ch.id);
			lanes.push({
				id: chLaneId,
				title: `${ch.slug} · ${ch.title}`,
				subtitle: `${ch.branch_strategy} · ${ch.target_repos.length} repo${ch.target_repos.length === 1 ? '' : 's'}${chPrs.length > 0 ? ` · ${chPrs.length} PR${chPrs.length === 1 ? '' : 's'}` : ''}`,
				kind: 'change',
				y: chLaneY,
				height: LANE_H,
				superseded: chSuperseded,
				collapsible: chAttempts.length > 0,
				collapsed: chCollapsed,
				entityKind: 'change',
				entityId: ch.id,
				childCount: chAttempts.length
			});
			nextLaneY += LANE_H + LANE_GAP;

			const chNodeId = `change:${ch.id}`;
			const chCol = planCol + 1;
			pushNode({
				id: chNodeId,
				kind: 'change',
				label: ch.slug,
				sublabel: ch.title,
				status: ch.status,
				laneId: chLaneId,
				x: PAD_LEFT + chCol * COL_STEP,
				y: chLaneY + LANE_HEADER_OFFSET,
				width: NODE_W,
				height: NODE_H,
				superseded: chSuperseded,
				hasPendingGate: false,
				hasPendingWait: false,
				hasConflict: chConflict,
				artifactCount: 0,
				change: ch,
				prs: chPrs,
				artifacts: [],
				gates: [],
				waits: []
			});
			changeNodeBySlug.set(ch.slug, chNodeId);
			changeNodeBySlug.set(ch.id, chNodeId);
			changeNodeById.set(ch.id, chNodeId);
			pushEdge(planNodeId, chNodeId, 'contains', null);

			// Change-scoped StageAttempts laid out left-to-right inside this Change's swimlane (unless collapsed)
			let attCol = chCol + 1;
			let prevChNodeId = chNodeId;
			if (!chCollapsed) {
				for (const att of chAttempts) {
					const nid = `att:${att.id}`;
					const attGates = gatesByAttempt.get(att.id) ?? [];
					const attWaits = waitsByAttempt.get(att.id) ?? [];
					const attArts = artifactsByAttempt.get(att.id) ?? [];
					const parent = att.parent_attempt_id ? attemptById.get(att.parent_attempt_id) : undefined;
					const bt = isBacktrackAttempt(att, parent);

					pushNode({
						id: nid,
						kind: 'attempt',
						label: att.stage_label ?? att.stage_id,
						sublabel: `${att.stage_id} #${att.attempt_no} · ${att.persona_id ?? att.stage_kind}`,
						status: att.status,
						laneId: chLaneId,
						x: PAD_LEFT + attCol * COL_STEP,
						y: chLaneY + LANE_HEADER_OFFSET,
						width: NODE_W,
						height: NODE_H,
						superseded: chSuperseded,
						stageKind: att.stage_kind,
						boardColumn: att.board_column,
						attemptNo: att.attempt_no,
						hasPendingGate: attGates.some((g) => g.status === 'pending'),
						hasPendingWait: attWaits.some((w) => w.status === 'pending'),
						hasConflict:
							chConflict &&
							(att.stage_id === 'conflict_resolve' || att.stage_id === 'merge_verify'),
						artifactCount: attArts.length,
						attempt: att,
						change: ch,
						prs: chPrs,
						artifacts: attArts,
						gates: attGates,
						waits: attWaits
					});

					const sourceId =
						att.parent_attempt_id && nodeById.has(`att:${att.parent_attempt_id}`)
							? `att:${att.parent_attempt_id}`
							: prevChNodeId;
					const edgeLabel = att.transition_reason ?? parent?.outcome_transition ?? null;
					pushEdge(sourceId, nid, bt ? 'backtrack' : 'forward', edgeLabel);
					prevChNodeId = nid;
					attCol += 1;
				}
			}
			if (attCol > maxChangeRightCol) {
				maxChangeRightCol = attCol;
			}
			if (!chSuperseded) {
				activeChangeLastNodeIds.push(prevChNodeId);
			}
		}

		// P1 #2 & P1 #3: Pass 2 — resolve deduplicated logical `depends_on` edges AND actual
		// same-repository Git stacked lineage strictly from `change_repo_prs.parent_change_id`!
		for (const ch of planChanges) {
			const chNodeId = changeNodeById.get(ch.id);
			if (!chNodeId) continue;

			// 1. Actual same-repo Git branch stack lineage from `change_repo_prs.parent_change_id`
			const chPrs = allPrs.filter((p) => p.change_id === ch.id && p.plan_id === plan.id);
			const stackedParentIds = new Set<string>();
			for (const pr of chPrs) {
				if (pr.parent_change_id) {
					const parentNodeId = changeNodeById.get(pr.parent_change_id);
					if (parentNodeId && parentNodeId !== chNodeId) {
						stackedParentIds.add(parentNodeId);
						pushEdge(parentNodeId, chNodeId, 'stack_dep', `stacked (${pr.repo_slug})`);
					}
				}
			}

			// 2. Logical `depends_on` edges (distinct from Git branch stacking, deduplicated!)
			for (const dep of new Set(ch.depends_on)) {
				const depNodeId = changeNodeBySlug.get(dep);
				if (depNodeId && depNodeId !== chNodeId) {
					pushEdge(depNodeId, chNodeId, 'depends_on', 'depends on');
				}
			}
		}
	}

	// Closing outer stage attempts (arbitrary `all_merged` targets + retries/backtracks — P1 #4!)
	let postCol = Math.max(outerCol, maxChangeRightCol);
	let prevPostId: string | null = null;
	for (const att of postOuter) {
		const nid = `att:${att.id}`;
		const attGates = gatesByAttempt.get(att.id) ?? [];
		const attWaits = waitsByAttempt.get(att.id) ?? [];
		const attArts = artifactsByAttempt.get(att.id) ?? [];
		const parent = att.parent_attempt_id ? attemptById.get(att.parent_attempt_id) : undefined;
		const bt = isBacktrackAttempt(att, parent);
		pushNode({
			id: nid,
			kind: 'attempt',
			label: att.stage_label ?? att.stage_id,
			sublabel: `${att.stage_id} #${att.attempt_no} · ${att.persona_id ?? att.stage_kind}`,
			status: att.status,
			laneId: outerLaneId,
			x: PAD_LEFT + postCol * COL_STEP,
			y: outerLaneY + LANE_HEADER_OFFSET,
			width: NODE_W,
			height: NODE_H,
			superseded: false,
			stageKind: att.stage_kind,
			boardColumn: att.board_column,
			attemptNo: att.attempt_no,
			hasPendingGate: attGates.some((g) => g.status === 'pending'),
			hasPendingWait: attWaits.some((w) => w.status === 'pending'),
			hasConflict: false,
			artifactCount: attArts.length,
			attempt: att,
			prs: [],
			artifacts: attArts,
			gates: attGates,
			waits: attWaits
		});
		if (att.parent_attempt_id && nodeById.has(`att:${att.parent_attempt_id}`)) {
			const edgeLabel = att.transition_reason ?? parent?.outcome_transition ?? 'pass';
			pushEdge(`att:${att.parent_attempt_id}`, nid, bt ? 'backtrack' : 'forward', edgeLabel);
		} else if (prevPostId) {
			pushEdge(prevPostId, nid, bt ? 'backtrack' : 'forward', att.transition_reason ?? 'pass');
		} else if (activeChangeLastNodeIds.length > 0) {
			for (const src of activeChangeLastNodeIds) {
				pushEdge(src, nid, 'forward', 'all_merged');
			}
		} else {
			pushEdge(prevOuterNodeId, nid, 'forward', att.transition_reason ?? 'all_merged');
		}
		prevPostId = nid;
		postCol += 1;
	}

	const maxX = nodes.reduce((acc, n) => Math.max(acc, n.x + n.width), 640) + PAD_LEFT;
	const totalHeight = Math.max(220, nextLaneY + PAD_TOP);

	return {
		runId: run.id,
		width: maxX,
		height: totalHeight,
		lanes,
		nodes,
		edges,
		stats: {
			planCount: allPlans.length,
			supersededPlanCount: allPlans.filter((p) => p.status === 'superseded').length,
			changeCount: allChanges.length,
			attemptCount: allAttempts.length,
			backtrackCount,
			conflictCount: allPrs.filter((p) => p.restack_state === 'conflict').length,
			prCount: allPrs.length
		}
	};
}
