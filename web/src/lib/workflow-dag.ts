import type {
	RequirementWorkKind,
	SemanticBoardColumn,
	StageKind,
	WorkflowSpecV2,
	WorkflowStageSpecV2
} from './generated';

export type WorkflowGroupKind = 'core' | 'methodology' | 'custom';

export const CORE_WORKFLOW_IDS: readonly string[] = [
	'feature-sdlc-v2',
	'bugfix-fast-v2',
	'refactor-stacked-v2',
	'research-spike-v2',
	'doc-sync-v2'
];

export const METHODOLOGY_WORKFLOW_IDS: readonly string[] = [
	'gsd-waves-v2',
	'superpowers-tdd-v2',
	'openspec-brownfield-v2',
	'ralph-oracle-v2',
	'bmad-agile-v2'
];

export interface WorkKindMeta {
	kind: RequirementWorkKind;
	label: string;
	shortHint: string;
	description: string;
	typicalChanges: string;
	recommendedWorkflowId: string;
	badgeClass: string;
}

export const REQUIREMENT_WORK_KINDS: readonly WorkKindMeta[] = [
	{
		kind: 'story',
		label: 'Story',
		shortHint: '1..N Changes',
		description: 'Larger product capability or user story decomposed via Plan into 1..N PRs.',
		typicalChanges: '1..N Changes (via Plan)',
		recommendedWorkflowId: 'feature-sdlc-v2',
		badgeClass: 'border-ctp-lavender/45 bg-ctp-lavender/15 text-ctp-lavender'
	},
	{
		kind: 'feature',
		label: 'Feature',
		shortHint: 'Usually 1 Change',
		description: 'Smaller focused new capability normally delivered in a single Change / PR.',
		typicalChanges: 'Usually 1 Change (1 PR)',
		recommendedWorkflowId: 'feature-sdlc-v2',
		badgeClass: 'border-ctp-blue/45 bg-ctp-blue/15 text-ctp-blue'
	},
	{
		kind: 'improvement',
		label: 'Improvement',
		shortHint: 'Neutral tweak · 1 PR',
		description: 'Refines or changes existing behavior without fixing a fault ("neutral bug").',
		typicalChanges: 'Usually 1 Change (1 PR)',
		recommendedWorkflowId: 'bugfix-fast-v2',
		badgeClass: 'border-ctp-teal/45 bg-ctp-teal/15 text-ctp-teal'
	},
	{
		kind: 'bug',
		label: 'Bug',
		shortHint: 'Fix · 1 PR',
		description: 'Defect or regression fix — fast reproduce, fix, test, and single PR.',
		typicalChanges: '1 Change (1 PR, no Plan)',
		recommendedWorkflowId: 'bugfix-fast-v2',
		badgeClass: 'border-ctp-red/45 bg-ctp-red/15 text-ctp-status-red'
	},
	{
		kind: 'refactor',
		label: 'Refactor',
		shortHint: 'Stacked PRs',
		description: 'Structural cleanup, module extraction, or cross-repo migration.',
		typicalChanges: '1..N Changes (stacked PRs)',
		recommendedWorkflowId: 'refactor-stacked-v2',
		badgeClass: 'border-ctp-mauve/45 bg-ctp-mauve/15 text-ctp-mauve'
	},
	{
		kind: 'spike',
		label: 'Spike',
		shortHint: 'Read-only · 0 PRs',
		description: 'Time-bounded exploration, feasibility study, RFC prep, or ADR distillation.',
		typicalChanges: '0 PRs (Read-Only)',
		recommendedWorkflowId: 'research-spike-v2',
		badgeClass: 'border-ctp-yellow/45 bg-ctp-yellow/15 text-ctp-status-yellow'
	},
	{
		kind: 'docs',
		label: 'Docs',
		shortHint: 'Docs · 1 PR',
		description: 'Documentation audit, README/manual refresh, or living-spec catch-up.',
		typicalChanges: '1 Change (Docs PR)',
		recommendedWorkflowId: 'doc-sync-v2',
		badgeClass: 'border-ctp-green/45 bg-ctp-green/15 text-ctp-status-green'
	}
];

export function getWorkKindMeta(kind: RequirementWorkKind | undefined | null): WorkKindMeta {
	const found = REQUIREMENT_WORK_KINDS.find((k) => k.kind === kind);
	return found ?? REQUIREMENT_WORK_KINDS[0];
}

export function classifyWorkflowGroup(workflowId: string): WorkflowGroupKind {
	if (CORE_WORKFLOW_IDS.includes(workflowId)) return 'core';
	if (METHODOLOGY_WORKFLOW_IDS.includes(workflowId)) return 'methodology';
	return 'custom';
}

export interface WorkflowGroupSection {
	group: WorkflowGroupKind;
	title: string;
	subtitle: string;
	workflows: WorkflowSpecV2[];
}

export function groupWorkflowsForCatalog(workflows: readonly WorkflowSpecV2[]): WorkflowGroupSection[] {
	const core: WorkflowSpecV2[] = [];
	const methodology: WorkflowSpecV2[] = [];
	const custom: WorkflowSpecV2[] = [];

	for (const wf of workflows) {
		const g = classifyWorkflowGroup(wf.id);
		if (g === 'core') core.push(wf);
		else if (g === 'methodology') methodology.push(wf);
		else custom.push(wf);
	}

	const sections: WorkflowGroupSection[] = [];
	if (core.length > 0) {
		sections.push({
			group: 'core',
			title: 'Core Workflows',
			subtitle: 'Shaped by work type (Story, Feature, Bug, Refactor, Spike, Docs)',
			workflows: core
		});
	}
	if (methodology.length > 0) {
		sections.push({
			group: 'methodology',
			title: 'Methodology Playbooks',
			subtitle: 'Shaped by engineering process (GSD, TDD, OpenSpec, Ralph, BMAD)',
			workflows: methodology
		});
	}
	if (custom.length > 0) {
		sections.push({
			group: 'custom',
			title: 'Custom Workflows',
			subtitle: 'User-authored YAML playbooks from your config directory',
			workflows: custom
		});
	}
	return sections;
}

export function recommendWorkflowIdForWorkKind(
	workKind: RequirementWorkKind,
	availableWorkflows: readonly WorkflowSpecV2[],
	projectDefaultWorkflowId?: string | null
): string {
	const availableIds = new Set(availableWorkflows.map((w) => w.id));
	// For Story, prefer the project's configured default workflow when it's a v2 playbook in the catalog
	if (workKind === 'story' && projectDefaultWorkflowId && availableIds.has(projectDefaultWorkflowId)) {
		return projectDefaultWorkflowId;
	}
	const preferred = getWorkKindMeta(workKind).recommendedWorkflowId;
	if (availableIds.has(preferred)) {
		return preferred;
	}
	if (projectDefaultWorkflowId && availableIds.has(projectDefaultWorkflowId)) {
		return projectDefaultWorkflowId;
	}
	return availableWorkflows[0]?.id ?? 'feature-sdlc-v2';
}

export function formatStageKindPlain(kind: StageKind): string {
	switch (kind) {
		case 'harness':
			return 'AI Agent';
		case 'human':
			return 'Human Gate';
		case 'wait':
			return 'External Wait';
		case 'change_loop':
			return 'Per-Change Fan-Out';
	}
}

export function formatStageCostHint(stage: WorkflowStageSpecV2): string {
	switch (stage.kind) {
		case 'harness':
			return stage.persona ? `@${stage.persona}` : 'AI Agent';
		case 'human':
			return '0 tokens · Human';
		case 'wait':
			return stage.sensor
				? `0 tokens · ${stage.sensor.poll_interval_secs}s poll`
				: '0 tokens · Sensor';
		case 'change_loop':
			return '1..N Changes (1 PR each)';
	}
}

export function formatTerminalTarget(target: string): string {
	switch (target) {
		case '$completed':
			return 'Done';
		case '$change_done':
			return 'Change Merged';
		case '$replan':
			return 'Replan v(N+1)';
		case '$cancelled':
			return 'Cancelled';
		case '$needs_intervention':
			return 'Needs Human';
		default:
			return target;
	}
}

export type WorkflowDagEdgeKind = 'primary' | 'backtrack' | 'recovery' | 'replan';

export interface WorkflowDagNode {
	key: string;
	stageId: string;
	label: string;
	kind: StageKind | 'terminal';
	kindLabel: string;
	costHint: string;
	boardColumn: SemanticBoardColumn | null;
	persona: string | null;
	scope: 'outer' | 'inner';
	lane: 'happy' | 'recovery';
	parentLoopId: string | null;
	x: number;
	y: number;
	width: number;
	height: number;
	stage: WorkflowStageSpecV2 | null;
}

export interface WorkflowDagContainer {
	loopStageId: string;
	label: string;
	executionLabel: string;
	concurrencyBadge: string | null;
	overlapGuard: boolean;
	branchStrategyLabel: string;
	x: number;
	y: number;
	width: number;
	height: number;
	hasRecoveryLane: boolean;
	recoveryLaneY: number | null;
	stage: WorkflowStageSpecV2;
}

export interface WorkflowDagEdge {
	id: string;
	fromKey: string;
	toKey: string;
	kind: WorkflowDagEdgeKind;
	triggers: string[];
	label: string;
	path: string;
	labelX: number;
	labelY: number;
}

export interface WorkflowDagLayout {
	workflowId: string;
	width: number;
	height: number;
	nodes: WorkflowDagNode[];
	containers: WorkflowDagContainer[];
	edges: WorkflowDagEdge[];
	hasRecoveryElements: boolean;
	fanOutSummary: string;
}

const OUTER_W = 154;
const OUTER_H = 66;
const INNER_W = 148;
const INNER_H = 64;
const OUTER_GAP = 36;
const INNER_GAP = 28;
const LOOP_PAD_X = 24;
const LOOP_HEADER_H = 48;
const LOOP_PAD_TOP = 18;
const LOOP_PAD_BOTTOM = 24;
const RECOVERY_GAP_Y = 58;
const TERMINAL_W = 92;
const TERMINAL_H = 44;

const PRIMARY_TRIGGER_PRIORITY = ['pass', 'approve', 'approved_and_green', 'start', 'all_merged'];

function transitionEntries(stage: WorkflowStageSpecV2): Array<[string, string]> {
	return Object.entries(stage.transitions ?? {}).filter(
		(pair): pair is [string, string] => typeof pair[1] === 'string' && pair[1].length > 0
	);
}

function pickPrimaryNext(
	stage: WorkflowStageSpecV2,
	validIds: Set<string>,
	visited: Set<string>
): string | null {
	const entries = transitionEntries(stage);
	for (const pref of PRIMARY_TRIGGER_PRIORITY) {
		const found = entries.find(([k, tgt]) => k === pref && validIds.has(tgt) && !visited.has(tgt));
		if (found) return found[1];
	}
	const fallback = entries.find(
		([, tgt]) => !tgt.startsWith('$') && validIds.has(tgt) && !visited.has(tgt)
	);
	return fallback ? fallback[1] : null;
}

function partitionSpineAndRecovery(stages: readonly WorkflowStageSpecV2[]): {
	happy: WorkflowStageSpecV2[];
	recovery: WorkflowStageSpecV2[];
} {
	if (stages.length === 0) return { happy: [], recovery: [] };
	const byId = new Map(stages.map((s) => [s.id, s]));
	const validIds = new Set(stages.map((s) => s.id));
	const visited = new Set<string>();
	const happy: WorkflowStageSpecV2[] = [];

	let cur: WorkflowStageSpecV2 | undefined = stages[0];
	while (cur && !visited.has(cur.id)) {
		visited.add(cur.id);
		happy.push(cur);
		const nextId = pickPrimaryNext(cur, validIds, visited);
		cur = nextId ? byId.get(nextId) : undefined;
	}

	const remaining = stages.filter((s) => !visited.has(s.id));
	// Order recovery nodes along their own primary forward chain when present
	const remVisited = new Set<string>();
	const remIds = new Set(remaining.map((s) => s.id));
	const recovery: WorkflowStageSpecV2[] = [];
	for (const seed of remaining) {
		let rcur: WorkflowStageSpecV2 | undefined = seed;
		while (rcur && !remVisited.has(rcur.id)) {
			remVisited.add(rcur.id);
			recovery.push(rcur);
			const nextId = pickPrimaryNext(rcur, remIds, remVisited);
			rcur = nextId ? byId.get(nextId) : undefined;
		}
	}

	return { happy, recovery };
}

function collapseEdgesByEndpoints(
	raw: Array<{ fromKey: string; toKey: string; trigger: string; kind: WorkflowDagEdgeKind }>
): Array<{ fromKey: string; toKey: string; triggers: string[]; kind: WorkflowDagEdgeKind }> {
	const map = new Map<
		string,
		{ fromKey: string; toKey: string; triggers: string[]; kind: WorkflowDagEdgeKind }
	>();
	for (const e of raw) {
		const id = `${e.fromKey}-->${e.toKey}::${e.kind}`;
		const existing = map.get(id);
		if (existing) {
			if (!existing.triggers.includes(e.trigger)) existing.triggers.push(e.trigger);
		} else {
			map.set(id, { fromKey: e.fromKey, toKey: e.toKey, triggers: [e.trigger], kind: e.kind });
		}
	}
	return Array.from(map.values());
}

/**
 * Pure deterministic compound SVG DAG layout engine for any Workflow v2 spec (`#44`).
 * - Outer stages flow left-to-right on a clean primary spine.
 * - `change_loop` stages expand into a layered multi-card compound container ("Change (1 PR)")
 *   with Happy Path on the top row and Recovery (`conflict_resolve -> merge_verify`) tucked below.
 * - Backtrack loops route neatly underneath with staggered vertical clearance and collapsed labels.
 */
export function buildWorkflowStepsDag(workflow: WorkflowSpecV2): WorkflowDagLayout {
	const nodes: WorkflowDagNode[] = [];
	const containers: WorkflowDagContainer[] = [];
	const edges: WorkflowDagEdge[] = [];

	const hasAnyLoop = workflow.stages.some((s) => s.kind === 'change_loop');
	const hasAnyReplan = workflow.stages.some(
		(s) =>
			s.kind === 'change_loop' &&
			(Boolean(s.transitions?.plan_invalidated) ||
				s.stages.some((c) => Object.values(c.transitions ?? {}).includes('$replan')))
	);

	const topMargin = hasAnyReplan ? 58 : 28;
	const happyRowY = hasAnyLoop ? topMargin + LOOP_HEADER_H + LOOP_PAD_TOP : topMargin + 12;
	const outerNodeY = happyRowY + Math.round((INNER_H - OUTER_H) / 2);

	let cursorX = 24;
	const nodeByKey = new Map<string, WorkflowDagNode>();
	const outerAnchorByStageId = new Map<
		string,
		{ x: number; y: number; width: number; height: number; key: string }
	>();

	// 1. Place outer stages & compound change_loop containers left-to-right
	const outerOrder = workflow.stages;
	const outerIdxMap = new Map(outerOrder.map((s, i) => [s.id, i]));
	let maxBottomY = outerNodeY + OUTER_H;

	for (const stage of outerOrder) {
		if (stage.kind === 'change_loop') {
			const { happy, recovery } = partitionSpineAndRecovery(stage.stages);
			const happyCols = Math.max(happy.length, 1);
			const innerRowWidth = happyCols * INNER_W + Math.max(0, happyCols - 1) * INNER_GAP;
			const containerW = Math.max(innerRowWidth + LOOP_PAD_X * 2, 340);
			const hasRec = recovery.length > 0;
			const recY = happyRowY + INNER_H + RECOVERY_GAP_Y;
			// Extra bottom room inside loop for tidy backtrack arcs under happy row
			const containerInnerBottom = hasRec ? recY + INNER_H + LOOP_PAD_BOTTOM : happyRowY + INNER_H + 54;
			const containerY = topMargin;
			const containerH = containerInnerBottom - containerY;

			const execMode = stage.execution ?? 'sequential';
			const executionLabel =
				execMode === 'dependency_dag' ? 'Parallel DAG' : 'Sequential (1 at a time)';
			const concurrencyBadge =
				stage.max_concurrent_changes != null
					? `max ${stage.max_concurrent_changes} active`
					: execMode === 'dependency_dag'
						? 'unbounded parallel'
						: null;
			const branchStrategyLabel =
				workflow.delivery.branch_strategy === 'stacked' ? 'Stacked PRs' : 'Rebase on main';

			const container: WorkflowDagContainer = {
				loopStageId: stage.id,
				label: stage.label ?? stage.id,
				executionLabel,
				concurrencyBadge,
				overlapGuard: stage.concurrency_policy === 'block_on_overlap',
				branchStrategyLabel,
				x: cursorX,
				y: containerY,
				width: containerW,
				height: containerH,
				hasRecoveryLane: hasRec,
				recoveryLaneY: hasRec ? recY - 16 : null,
				stage
			};
			containers.push(container);

			// Place happy-path inner nodes
			happy.forEach((child, idx) => {
				const nx = cursorX + LOOP_PAD_X + idx * (INNER_W + INNER_GAP);
				const key = `inner:${stage.id}:${child.id}`;
				const n: WorkflowDagNode = {
					key,
					stageId: child.id,
					label: child.label ?? child.id,
					kind: child.kind,
					kindLabel: formatStageKindPlain(child.kind),
					costHint: formatStageCostHint(child),
					boardColumn: child.board_column,
					persona: child.persona ?? null,
					scope: 'inner',
					lane: 'happy',
					parentLoopId: stage.id,
					x: nx,
					y: happyRowY,
					width: INNER_W,
					height: INNER_H,
					stage: child
				};
				nodes.push(n);
				nodeByKey.set(key, n);
			});

			// Place recovery inner nodes cleanly centered under the right half (near PR wait/merge)
			if (hasRec) {
				const recWidth = recovery.length * INNER_W + Math.max(0, recovery.length - 1) * INNER_GAP;
				const recStartX = Math.max(
					cursorX + LOOP_PAD_X,
					cursorX + containerW - LOOP_PAD_X - recWidth
				);
				recovery.forEach((child, idx) => {
					const nx = recStartX + idx * (INNER_W + INNER_GAP);
					const key = `inner:${stage.id}:${child.id}`;
					const n: WorkflowDagNode = {
						key,
						stageId: child.id,
						label: child.label ?? child.id,
						kind: child.kind,
						kindLabel: formatStageKindPlain(child.kind),
						costHint: formatStageCostHint(child),
						boardColumn: child.board_column,
						persona: child.persona ?? null,
						scope: 'inner',
						lane: 'recovery',
						parentLoopId: stage.id,
						x: nx,
						y: recY,
						width: INNER_W,
						height: INNER_H,
						stage: child
					};
					nodes.push(n);
					nodeByKey.set(key, n);
				});
			}

			outerAnchorByStageId.set(stage.id, {
				x: container.x,
				y: happyRowY,
				width: container.width,
				height: INNER_H,
				key: `loop:${stage.id}`
			});
			maxBottomY = Math.max(maxBottomY, containerY + containerH + 14);
			cursorX += containerW + OUTER_GAP;
		} else {
			const key = `outer:${stage.id}`;
			const n: WorkflowDagNode = {
				key,
				stageId: stage.id,
				label: stage.label ?? stage.id,
				kind: stage.kind,
				kindLabel: formatStageKindPlain(stage.kind),
				costHint: formatStageCostHint(stage),
				boardColumn: stage.board_column,
				persona: stage.persona ?? null,
				scope: 'outer',
				lane: 'happy',
				parentLoopId: null,
				x: cursorX,
				y: outerNodeY,
				width: OUTER_W,
				height: OUTER_H,
				stage
			};
			nodes.push(n);
			nodeByKey.set(key, n);
			outerAnchorByStageId.set(stage.id, {
				x: n.x,
				y: n.y,
				width: n.width,
				height: n.height,
				key
			});
			cursorX += OUTER_W + OUTER_GAP;
		}
	}

	// Add compact terminal "Done" node on the right
	const doneKey = 'terminal:done';
	const doneNode: WorkflowDagNode = {
		key: doneKey,
		stageId: '$completed',
		label: 'Done',
		kind: 'terminal',
		kindLabel: 'Completed',
		costHint: hasAnyLoop ? 'All PRs merged' : workflow.id === 'research-spike-v2' ? '0 PRs · ADR saved' : 'PR merged',
		boardColumn: 'done',
		persona: null,
		scope: 'outer',
		lane: 'happy',
		parentLoopId: null,
		x: cursorX,
		y: outerNodeY + Math.round((OUTER_H - TERMINAL_H) / 2),
		width: TERMINAL_W,
		height: TERMINAL_H,
		stage: null
	};
	nodes.push(doneNode);
	nodeByKey.set(doneKey, doneNode);
	cursorX += TERMINAL_W + 24;

	// 2. Build outer edges (collapsed by endpoints)
	const rawOuterEdges: Array<{
		fromKey: string;
		toKey: string;
		trigger: string;
		kind: WorkflowDagEdgeKind;
	}> = [];
	for (const stage of outerOrder) {
		const fromAnchor = outerAnchorByStageId.get(stage.id);
		if (!fromAnchor) continue;
		const fromIdx = outerIdxMap.get(stage.id) ?? 0;
		for (const [trigger, target] of transitionEntries(stage)) {
			if (target === '$completed') {
				rawOuterEdges.push({
					fromKey: fromAnchor.key,
					toKey: doneKey,
					trigger,
					kind: 'primary'
				});
				continue;
			}
			if (target.startsWith('$')) continue;
			const toAnchor = outerAnchorByStageId.get(target);
			if (!toAnchor) continue;
			const toIdx = outerIdxMap.get(target) ?? 0;
			if (stage.kind === 'change_loop' && trigger === 'plan_invalidated') {
				rawOuterEdges.push({
					fromKey: fromAnchor.key,
					toKey: toAnchor.key,
					trigger: 'replan -> Plan v(N+1)',
					kind: 'replan'
				});
			} else if (toIdx <= fromIdx) {
				rawOuterEdges.push({
					fromKey: fromAnchor.key,
					toKey: toAnchor.key,
					trigger,
					kind: 'backtrack'
				});
			} else {
				rawOuterEdges.push({
					fromKey: fromAnchor.key,
					toKey: toAnchor.key,
					trigger,
					kind: 'primary'
				});
			}
		}
	}

	let outerBacktrackTier = 0;
	for (const edge of collapseEdgesByEndpoints(rawOuterEdges)) {
		const fromBox =
			edge.fromKey.startsWith('loop:')
				? containers.find((c) => `loop:${c.loopStageId}` === edge.fromKey)
				: nodeByKey.get(edge.fromKey);
		const toBox =
			edge.toKey.startsWith('loop:')
				? containers.find((c) => `loop:${c.loopStageId}` === edge.toKey)
				: nodeByKey.get(edge.toKey);
		if (!fromBox || !toBox) continue;

		const fromAnchorY =
			'loopStageId' in fromBox ? happyRowY + INNER_H / 2 : fromBox.y + fromBox.height / 2;
		const toAnchorY =
			'loopStageId' in toBox ? happyRowY + INNER_H / 2 : toBox.y + toBox.height / 2;

		if (edge.kind === 'replan') {
			const sx = fromBox.x + Math.min(fromBox.width * 0.25, 160);
			const sy = fromBox.y;
			const tx = toBox.x + toBox.width / 2;
			const ty = toBox.y;
			const archY = Math.max(16, Math.min(sy, ty) - 34);
			edges.push({
				id: `outer:${edge.fromKey}:${edge.toKey}:replan`,
				fromKey: edge.fromKey,
				toKey: edge.toKey,
				kind: 'replan',
				triggers: edge.triggers,
				label: edge.triggers.join(' · '),
				path: `M ${sx} ${sy} C ${sx} ${archY}, ${tx} ${archY}, ${tx} ${ty}`,
				labelX: (sx + tx) / 2,
				labelY: archY + 2
			});
		} else if (edge.kind === 'backtrack') {
			outerBacktrackTier += 1;
			const sx = fromBox.x + fromBox.width * 0.4;
			const sy = fromBox.y + fromBox.height;
			const tx = toBox.x + toBox.width * 0.6;
			const ty = toBox.y + toBox.height;
			const dipY = Math.max(sy, ty) + 22 + (outerBacktrackTier - 1) * 18;
			maxBottomY = Math.max(maxBottomY, dipY + 18);
			edges.push({
				id: `outer:${edge.fromKey}:${edge.toKey}:backtrack`,
				fromKey: edge.fromKey,
				toKey: edge.toKey,
				kind: 'backtrack',
				triggers: edge.triggers,
				label: edge.triggers.join(' · '),
				path: `M ${sx} ${sy} C ${sx} ${dipY}, ${tx} ${dipY}, ${tx} ${ty}`,
				labelX: (sx + tx) / 2,
				labelY: dipY - 3
			});
		} else {
			const sx = fromBox.x + fromBox.width;
			const sy = fromAnchorY;
			const tx = toBox.x;
			const ty = toAnchorY;
			const midX = (sx + tx) / 2;
			edges.push({
				id: `outer:${edge.fromKey}:${edge.toKey}:primary`,
				fromKey: edge.fromKey,
				toKey: edge.toKey,
				kind: 'primary',
				triggers: edge.triggers,
				label: edge.triggers.join(' · '),
				path: `M ${sx} ${sy} C ${midX} ${sy}, ${midX} ${ty}, ${tx} ${ty}`,
				labelX: midX,
				labelY: Math.min(sy, ty) - 8
			});
		}
	}

	// 3. Build inner edges for every `change_loop` container
	for (const container of containers) {
		const loopStage = container.stage;
		const innerNodes = nodes.filter((n) => n.parentLoopId === loopStage.id);
		const innerByStageId = new Map(innerNodes.map((n) => [n.stageId, n]));
		const rawInner: Array<{
			fromKey: string;
			toKey: string;
			trigger: string;
			kind: WorkflowDagEdgeKind;
		}> = [];

		for (const child of loopStage.stages) {
			const fromNode = innerByStageId.get(child.id);
			if (!fromNode) continue;
			for (const [trigger, target] of transitionEntries(child)) {
				if (target.startsWith('$')) continue;
				const toNode = innerByStageId.get(target);
				if (!toNode) continue;
				if (fromNode.lane === 'recovery' || toNode.lane === 'recovery') {
					rawInner.push({
						fromKey: fromNode.key,
						toKey: toNode.key,
						trigger,
						kind: 'recovery'
					});
				} else if (toNode.x <= fromNode.x) {
					rawInner.push({
						fromKey: fromNode.key,
						toKey: toNode.key,
						trigger,
						kind: 'backtrack'
					});
				} else {
					rawInner.push({
						fromKey: fromNode.key,
						toKey: toNode.key,
						trigger,
						kind: 'primary'
					});
				}
			}
		}

		let innerBacktrackTier = 0;
		for (const edge of collapseEdgesByEndpoints(rawInner)) {
			const fromNode = nodeByKey.get(edge.fromKey);
			const toNode = nodeByKey.get(edge.toKey);
			if (!fromNode || !toNode) continue;

			if (edge.kind === 'primary') {
				const sx = fromNode.x + fromNode.width;
				const sy = fromNode.y + fromNode.height / 2;
				const tx = toNode.x;
				const ty = toNode.y + toNode.height / 2;
				const midX = (sx + tx) / 2;
				edges.push({
					id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:primary`,
					fromKey: edge.fromKey,
					toKey: edge.toKey,
					kind: 'primary',
					triggers: edge.triggers,
					label: edge.triggers.join(' · '),
					path: `M ${sx} ${sy} L ${tx} ${ty}`,
					labelX: midX,
					labelY: sy - 8
				});
			} else if (edge.kind === 'backtrack') {
				innerBacktrackTier += 1;
				const sx = fromNode.x + fromNode.width * 0.45;
				const sy = fromNode.y + fromNode.height;
				const tx = toNode.x + toNode.width * 0.55;
				const ty = toNode.y + toNode.height;
				const dipY = fromNode.y + fromNode.height + 16 + (innerBacktrackTier - 1) * 14;
				edges.push({
					id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:backtrack`,
					fromKey: edge.fromKey,
					toKey: edge.toKey,
					kind: 'backtrack',
					triggers: edge.triggers,
					label: edge.triggers.join(' · '),
					path: `M ${sx} ${sy} C ${sx} ${dipY}, ${tx} ${dipY}, ${tx} ${ty}`,
					labelX: (sx + tx) / 2,
					labelY: dipY - 2
				});
			} else {
				// Recovery lane edges: happy -> recovery, recovery -> recovery, recovery -> happy
				if (fromNode.lane === 'recovery' && toNode.lane === 'recovery') {
					if (toNode.x > fromNode.x) {
						const sx = fromNode.x + fromNode.width;
						const sy = fromNode.y + fromNode.height / 2;
						const tx = toNode.x;
						const ty = toNode.y + toNode.height / 2;
						edges.push({
							id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:rec-fwd`,
							fromKey: edge.fromKey,
							toKey: edge.toKey,
							kind: 'recovery',
							triggers: edge.triggers,
							label: edge.triggers.join(' · '),
							path: `M ${sx} ${sy} L ${tx} ${ty}`,
							labelX: (sx + tx) / 2,
							labelY: sy - 8
						});
					} else {
						const sx = fromNode.x + fromNode.width * 0.35;
						const sy = fromNode.y + fromNode.height;
						const tx = toNode.x + toNode.width * 0.65;
						const ty = toNode.y + toNode.height;
						const dipY = sy + 16;
						edges.push({
							id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:rec-back`,
							fromKey: edge.fromKey,
							toKey: edge.toKey,
							kind: 'recovery',
							triggers: edge.triggers,
							label: edge.triggers.join(' · '),
							path: `M ${sx} ${sy} C ${sx} ${dipY}, ${tx} ${dipY}, ${tx} ${ty}`,
							labelX: (sx + tx) / 2,
							labelY: dipY - 2
						});
					}
				} else if (fromNode.lane === 'happy' && toNode.lane === 'recovery') {
					const sx = fromNode.x + fromNode.width * 0.65;
					const sy = fromNode.y + fromNode.height;
					const tx = toNode.x + toNode.width * 0.5;
					const ty = toNode.y;
					const midY = (sy + ty) / 2;
					edges.push({
						id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:to-rec`,
						fromKey: edge.fromKey,
						toKey: edge.toKey,
						kind: 'recovery',
						triggers: edge.triggers,
						label: edge.triggers.join(' · '),
						path: `M ${sx} ${sy} C ${sx} ${midY}, ${tx} ${midY}, ${tx} ${ty}`,
						labelX: (sx + tx) / 2,
						labelY: midY - 3
					});
				} else {
					// recovery -> happy (e.g. merge_verify -> test_review)
					const sx = fromNode.x + fromNode.width * 0.25;
					const sy = fromNode.y;
					const tx = toNode.x + toNode.width * 0.5;
					const ty = toNode.y + toNode.height;
					const midY = (sy + ty) / 2;
					edges.push({
						id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:from-rec`,
						fromKey: edge.fromKey,
						toKey: edge.toKey,
						kind: 'recovery',
						triggers: edge.triggers,
						label: edge.triggers.join(' · '),
						path: `M ${sx} ${sy} C ${sx} ${midY}, ${tx} ${midY}, ${tx} ${ty}`,
						labelX: (sx + tx) / 2,
						labelY: midY - 3
					});
				}
			}
		}
	}

	const firstLoop = containers[0];
	const fanOutSummary = firstLoop
		? `1..N Changes (1 PR each) · ${firstLoop.executionLabel}${firstLoop.concurrencyBadge ? ` · ${firstLoop.concurrencyBadge}` : ''} · ${firstLoop.branchStrategyLabel}`
		: workflow.id === 'research-spike-v2'
			? 'Read-only · 0 PRs'
			: `Single Change (1 PR) · ${workflow.delivery.branch_strategy === 'stacked' ? 'Stacked PRs' : 'Rebase on main'}`;

	return {
		workflowId: workflow.id,
		width: Math.max(cursorX, 520),
		height: Math.max(maxBottomY + 20, 170),
		nodes,
		containers,
		edges,
		hasRecoveryElements:
			containers.some((c) => c.hasRecoveryLane) ||
			edges.some((e) => e.kind === 'backtrack' || e.kind === 'recovery' || e.kind === 'replan'),
		fanOutSummary
	};
}
