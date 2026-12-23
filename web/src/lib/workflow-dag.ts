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

export type WorkflowUseCaseFilter =
	| 'all'
	| 'core'
	| 'methodology'
	| 'custom'
	| 'parallel_dag'
	| 'stacked'
	| 'fast_low_gates'
	| 'spec_tdd'
	| 'readonly_docs';

export interface WorkflowFilterPill {
	id: WorkflowUseCaseFilter;
	label: string;
	hint: string;
}

export const WORKFLOW_FILTER_PILLS: readonly WorkflowFilterPill[] = [
	{ id: 'all', label: 'All', hint: 'Show every workflow' },
	{ id: 'core', label: 'Core', hint: 'Work-type defaults (feature, bug, refactor, spike, docs)' },
	{ id: 'methodology', label: 'Methodology', hint: 'GSD, Superpowers TDD, OpenSpec, Ralph, BMAD' },
	{ id: 'custom', label: 'Custom', hint: 'User-authored YAML workflows' },
	{ id: 'parallel_dag', label: 'Parallel DAG', hint: 'Fans out independent Changes concurrently' },
	{ id: 'stacked', label: 'Stacked PRs', hint: 'Branches dependent Changes off parent PRs' },
	{ id: 'fast_low_gates', label: 'Fast / Low Gates', hint: '0–1 human gates for rapid flow' },
	{ id: 'spec_tdd', label: 'Spec & TDD Rigor', hint: 'Multi-stage review, TDD, or PRD/spec sign-offs' },
	{ id: 'readonly_docs', label: 'Read-Only / Docs', hint: 'Zero-PR spikes or documentation workflows' }
];

export interface WorkflowRowOverview {
	group: WorkflowGroupKind;
	groupLabel: string;
	fanOutLabel: string;
	concurrencyBadge: string | null;
	overlapGuard: boolean;
	branchLabel: string;
	outerCount: number;
	innerCount: number;
	humanGateCount: number;
	waitSensorCount: number;
	isParallelDag: boolean;
	isStacked: boolean;
	isReadOnlyOrDocs: boolean;
}

function hasIdentifierToken(raw: string, tokens: readonly string[]): boolean {
	const parts = raw
		.toLowerCase()
		.split(/[^a-z0-9]+/)
		.filter((p) => p.length > 0);
	return tokens.some((tok) => parts.includes(tok));
}

export function getWorkflowRowOverview(wf: WorkflowSpecV2): WorkflowRowOverview {
	const group = classifyWorkflowGroup(wf.id);
	const groupLabel = group === 'core' ? 'Core' : group === 'methodology' ? 'Methodology' : 'Custom';
	const loop = wf.stages.find((s) => s.kind === 'change_loop') ?? null;
	const innerStages = loop?.stages ?? [];
	const allStages = [...wf.stages, ...innerStages];
	const humanGateCount = allStages.filter((s) => s.kind === 'human').length;
	const waitSensorCount = allStages.filter((s) => s.kind === 'wait').length;
	const execMode = loop?.execution ?? null;
	const isParallelDag = execMode === 'dependency_dag';
	const isStacked = wf.delivery.branch_strategy === 'stacked';
	const flatPr = !loop && isFlatDeliveryWorkflow(wf);
	// Pass 7 P2: Use strict token-boundary matching so unrelated IDs like `docker-build-v2` never match Docs!
	const isReadOnlyOrDocs =
		(!loop && !flatPr) ||
		hasIdentifierToken(wf.workflow_family, ['doc', 'docs', 'documentation', 'spike', 'research']) ||
		hasIdentifierToken(wf.id, ['doc', 'docs', 'documentation', 'spike', 'research']);

	const fanOutLabel = loop
		? isParallelDag
			? '1..N Changes · Parallel DAG'
			: '1..N Changes · Sequential'
		: flatPr
			? 'Single Change (1 PR)'
			: 'Read-only · 0 PRs';

	const concurrencyBadge =
		loop?.max_concurrent_changes != null
			? `max ${loop.max_concurrent_changes} active`
			: isParallelDag
				? 'unbounded'
				: null;

	return {
		group,
		groupLabel,
		fanOutLabel,
		concurrencyBadge,
		overlapGuard: loop?.concurrency_policy === 'block_on_overlap',
		branchLabel: isStacked ? 'Stacked PRs' : 'Rebase on main',
		outerCount: wf.stages.length,
		innerCount: innerStages.length,
		humanGateCount,
		waitSensorCount,
		isParallelDag,
		isStacked,
		isReadOnlyOrDocs
	};
}

export function matchesWorkflowFilter(
	wf: WorkflowSpecV2,
	filter: WorkflowUseCaseFilter
): boolean {
	if (filter === 'all') return true;
	const ov = getWorkflowRowOverview(wf);
	switch (filter) {
		case 'core':
			return ov.group === 'core';
		case 'methodology':
			return ov.group === 'methodology';
		case 'custom':
			return ov.group === 'custom';
		case 'parallel_dag':
			return ov.isParallelDag;
		case 'stacked':
			return ov.isStacked;
		case 'fast_low_gates':
			return ov.humanGateCount <= 1;
		case 'spec_tdd':
			return (
				hasIdentifierToken(wf.id, ['tdd', 'spec', 'openspec', 'bmad']) ||
				hasIdentifierToken(wf.workflow_family, ['tdd', 'spec', 'openspec', 'bmad']) ||
				ov.innerCount >= 9 ||
				ov.humanGateCount >= 3
			);
		case 'readonly_docs':
			return ov.isReadOnlyOrDocs;
	}
}

export type WorkflowPageSize = 'all' | 5 | 10;

export function filterAndPaginateWorkflows(
	workflows: readonly WorkflowSpecV2[],
	opts: {
		filter: WorkflowUseCaseFilter;
		query?: string;
		page?: number;
		pageSize?: WorkflowPageSize;
	}
): {
	filtered: WorkflowSpecV2[];
	items: WorkflowSpecV2[];
	page: number;
	totalPages: number;
} {
	const needle = (opts.query ?? '').trim().toLowerCase();
	const filtered = workflows.filter((wf) => {
		if (!matchesWorkflowFilter(wf, opts.filter)) return false;
		if (!needle) return true;
		const hay = `${wf.id} ${wf.workflow_family} ${wf.summary ?? ''} ${wf.best_use ?? ''} ${wf.description ?? ''}`.toLowerCase();
		return hay.includes(needle);
	});
	const pageSize = opts.pageSize ?? 'all';
	if (pageSize === 'all') {
		return {
			filtered,
			items: filtered,
			page: 1,
			totalPages: 1
		};
	}
	const totalPages = Math.max(1, Math.ceil(filtered.length / pageSize));
	const safePage = Math.min(totalPages, Math.max(1, Math.floor(opts.page ?? 1)));
	const start = (safePage - 1) * pageSize;
	return {
		filtered,
		items: filtered.slice(start, start + pageSize),
		page: safePage,
		totalPages
	};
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
			subtitle: `Shaped by work type (${REQUIREMENT_WORK_KINDS.map((k) => k.label).join(', ')})`,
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

export interface WorkflowSelectionInput {
	explicitOverrideId: string | null;
	workKind: RequirementWorkKind;
	storedPreferredId?: string | null;
	projectDefaultId?: string | null;
	availableWorkflows: readonly WorkflowSpecV2[];
	catalogReady: boolean;
	allowLegacyV1?: boolean;
}

export interface ResolvedWorkflowSelection {
	effectiveId: string;
	recommendedId: string | null;
	recommendedSpec: WorkflowSpecV2 | null;
	effectiveSpec: WorkflowSpecV2 | null;
	unresolvedPreferredId: string | null;
	unresolvedProjectDefaultId: string | null;
	groupedWithoutRecommended: WorkflowGroupSection[];
	usingStoredPreferredWithoutOverride: boolean;
}

/**
 * Pure, reactive workflow selection resolver (Pass 1 P1 #3 & #4; Phase D P1):
 * - Derives effective selection from nullable explicit user override + live catalog recommendation.
 * - Preserves an unavailable stored `preferred_workflow_id` (`unresolvedPreferredId`) OR an
 *   unavailable non-legacy `project.workflow_id` (`unresolvedProjectDefaultId`) instead of
 *   silently substituting another workflow when starting a requirement.
 * - Removes `recommendedId` from `Core`/`Methodology`/`Custom` optgroups so `<select>` never
 *   renders duplicate `<option value>` elements.
 */
export function resolveWorkflowSelection(input: WorkflowSelectionInput): ResolvedWorkflowSelection {
	const byId = new Map(input.availableWorkflows.map((w) => [w.id, w]));
	const storedPref = input.storedPreferredId?.trim() || null;
	const projectDefault = input.projectDefaultId?.trim() || null;

	let unresolvedPreferredId: string | null = null;
	let unresolvedProjectDefaultId: string | null = null;
	let recommendedId: string | null = null;

	if (storedPref) {
		if (byId.has(storedPref)) {
			recommendedId = storedPref;
		} else if (input.catalogReady) {
			unresolvedPreferredId = storedPref;
			recommendedId = recommendWorkflowIdForWorkKind(
				input.workKind,
				input.availableWorkflows,
				input.projectDefaultId
			);
		} else {
			// Still loading catalog — keep stored preference pending without flashing a substitute
			recommendedId = null;
		}
	} else {
		if (
			projectDefault &&
			projectDefault !== 'default-sdlc-v1' &&
			input.catalogReady &&
			!byId.has(projectDefault)
		) {
			unresolvedProjectDefaultId = projectDefault;
		}
		if (input.availableWorkflows.length > 0) {
			recommendedId = recommendWorkflowIdForWorkKind(
				input.workKind,
				input.availableWorkflows,
				input.projectDefaultId
			);
		}
	}

	const recommendedSpec = recommendedId ? (byId.get(recommendedId) ?? null) : null;

	let effectiveId: string;
	let usingStoredPreferredWithoutOverride = false;
	if (input.explicitOverrideId) {
		// Reserve legacy `default-sdlc-v1` strictly for explicit user overrides when allowed
		effectiveId =
			input.explicitOverrideId === 'default-sdlc-v1' && !input.allowLegacyV1
				? ''
				: input.explicitOverrideId;
	} else if (unresolvedPreferredId || unresolvedProjectDefaultId) {
		// Require explicit user replacement when stored preference or non-legacy project default vanished
		effectiveId = '';
	} else if (storedPref && byId.has(storedPref)) {
		effectiveId = storedPref;
		usingStoredPreferredWithoutOverride = true;
	} else if (storedPref && !input.catalogReady) {
		effectiveId = storedPref;
		usingStoredPreferredWithoutOverride = true;
	} else {
		// Pass 2 P1: Never silently fall back to legacy `default-sdlc-v1` while catalog is loading/unavailable!
		effectiveId = input.catalogReady ? (recommendedId ?? '') : '';
	}

	const effectiveSpec = effectiveId ? (byId.get(effectiveId) ?? null) : null;

	// Deduplicate recommendedId from the remaining optgroups so every `<option value>` is unique
	const groupedWithoutRecommended = groupWorkflowsForCatalog(input.availableWorkflows)
		.map((sec) => ({
			...sec,
			workflows: sec.workflows.filter((w) => w.id !== recommendedId)
		}))
		.filter((sec) => sec.workflows.length > 0);

	return {
		effectiveId,
		recommendedId,
		recommendedSpec,
		effectiveSpec,
		unresolvedPreferredId,
		unresolvedProjectDefaultId,
		groupedWithoutRecommended,
		usingStoredPreferredWithoutOverride
	};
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

export type WorkflowDagEdgeKind = 'primary' | 'skip' | 'backtrack' | 'recovery' | 'replan';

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
	collapsed: boolean;
	innerStageCount: number;
	hasRecoveryLane: boolean;
	recoveryStageCount: number;
	recoveryCollapsed: boolean;
	recoveryLaneY: number | null;
	stage: WorkflowStageSpecV2;
}

export interface WorkflowDagLayoutOptions {
	collapsedLoops?: ReadonlySet<string>;
	collapsedRecoveryLoops?: ReadonlySet<string>;
}

export const MIN_DAG_ZOOM = 0.35;
export const MIN_FIT_ZOOM = 0.15;
export const MAX_DAG_ZOOM = 2.2;

export function clampZoom(scale: number, minZoom = MIN_DAG_ZOOM): number {
	if (!Number.isFinite(scale)) return 1;
	const floor = Math.min(MIN_DAG_ZOOM, Math.max(MIN_FIT_ZOOM, minZoom));
	return Math.min(MAX_DAG_ZOOM, Math.max(floor, Math.round(scale * 1000) / 1000));
}

/**
 * Compute scale that fits `(contentWidth, contentHeight)` cleanly inside the viewport padding.
 * Allows fitting down to `MIN_FIT_ZOOM` (0.15) so wide DAGs (e.g. `superpowers-tdd-v2`) fit
 * completely inside compact modal viewports (Pass 4 P1 #2).
 */
export function computeFitScale(
	contentWidth: number,
	contentHeight: number,
	viewportWidth: number,
	viewportHeight?: number,
	maxAutoScale = 1
): number {
	if (contentWidth <= 0 || viewportWidth <= 0) return 1;
	const padW = Math.max(16, viewportWidth - 24);
	let scale = padW / contentWidth;
	if (viewportHeight && viewportHeight > 0 && contentHeight > 0) {
		const padH = Math.max(16, viewportHeight - 24);
		scale = Math.min(scale, padH / contentHeight);
	}
	return clampZoom(Math.min(maxAutoScale, scale), MIN_FIT_ZOOM);
}

/**
 * Compute new pan offset `(panX, panY)` so the SVG world coordinate directly under the cursor
 * `(pointerX, pointerY)` remains stationary when zooming from `oldScale` to `newScale`.
 */
export function zoomAroundPoint(
	oldScale: number,
	newScale: number,
	panX: number,
	panY: number,
	pointerX: number,
	pointerY: number,
	minZoom = MIN_DAG_ZOOM
): { scale: number; panX: number; panY: number } {
	const clamped = clampZoom(newScale, minZoom);
	const safeOld = oldScale > 0 ? oldScale : 1;
	const worldX = (pointerX - panX) / safeOld;
	const worldY = (pointerY - panY) / safeOld;
	return {
		scale: clamped,
		panX: pointerX - worldX * clamped,
		panY: pointerY - worldY * clamped
	};
}

/**
 * Constrain pan offsets after layout dimension changes (e.g. collapsing a wide fan-out or
 * recovery lane after manually panning right/down) so the DAG never disappears off-canvas (Pass 4 P1 #3).
 */
export function clampPanToViewport(
	panX: number,
	panY: number,
	contentWidth: number,
	contentHeight: number,
	scale: number,
	viewportWidth: number,
	viewportHeight: number
): { panX: number; panY: number } {
	const scaledW = contentWidth * scale;
	const scaledH = contentHeight * scale;
	const pad = 16;
	let nextX = panX;
	let nextY = panY;

	if (viewportWidth > 0) {
		if (scaledW + pad * 2 <= viewportWidth) {
			nextX = Math.round((viewportWidth - scaledW) / 2);
		} else {
			const minX = viewportWidth - scaledW - pad;
			nextX = Math.min(pad, Math.max(minX, panX));
		}
	}
	if (viewportHeight > 0) {
		if (scaledH + pad * 2 <= viewportHeight) {
			nextY = 8;
		} else {
			const minY = viewportHeight - scaledH - pad;
			nextY = Math.min(pad, Math.max(minY, panY));
		}
	}
	return { panX: nextX, panY: nextY };
}

/**
 * Pure check evaluated BEFORE toggling recovery collapse so stale recovery selections are always
 * cleared cleanly while happy-path selections stay intact (Pass 4 P1 #1).
 */
export function shouldClearSelectionOnRecoveryCollapse(
	selectedKey: string | null,
	loopId: string,
	nodesBeforeCollapse: readonly WorkflowDagNode[]
): boolean {
	if (!selectedKey || !selectedKey.startsWith(`inner:${loopId}:`)) return false;
	const node = nodesBeforeCollapse.find((n) => n.key === selectedKey);
	return node?.lane === 'recovery';
}

export interface WorkflowDagEdge {
	id: string;
	fromKey: string;
	toKey: string;
	kind: WorkflowDagEdgeKind;
	triggers: string[];
	label: string;
	path: string;
	/** Sampled polyline points along `path` for deterministic collision testing. */
	waypoints: Array<{ x: number; y: number }>;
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
const OUTER_GAP = 42;
const INNER_GAP = 36;
const LOOP_PAD_X = 24;
const LOOP_HEADER_H = 48;
const LOOP_PAD_BOTTOM = 28;
const TERMINAL_W = 96;
const TERMINAL_H = 46;

const PRIMARY_TRIGGER_PRIORITY = ['pass', 'approve', 'approved_and_green', 'start', 'all_merged'];
const SUCCESS_TERMINALS = new Set(['$change_done', '$completed']);

function transitionEntries(stage: WorkflowStageSpecV2): Array<[string, string]> {
	return Object.entries(stage.transitions ?? {}).filter(
		(pair): pair is [string, string] => typeof pair[1] === 'string' && pair[1].length > 0
	);
}

/**
 * Pass 1 P1 #1: Resolve the highest-priority forward trigger BEFORE filtering destinations.
 * If that primary trigger terminates the successful path (`$change_done` / `$completed`), stop
 * happy-path traversal instead of falling back to secondary recovery branches like
 * `conflict: conflict_resolve`!
 */
function pickPrimaryNext(
	stage: WorkflowStageSpecV2,
	validIds: Set<string>,
	visited: Set<string>
): string | null {
	const entries = transitionEntries(stage);
	for (const pref of PRIMARY_TRIGGER_PRIORITY) {
		const found = entries.find(([k]) => k === pref);
		if (!found) continue;
		const tgt = found[1];
		if (SUCCESS_TERMINALS.has(tgt)) return null;
		if (validIds.has(tgt) && !visited.has(tgt)) return tgt;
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

function sampleCubicBezier(
	p0: { x: number; y: number },
	p1: { x: number; y: number },
	p2: { x: number; y: number },
	p3: { x: number; y: number },
	steps = 16
): Array<{ x: number; y: number }> {
	const pts: Array<{ x: number; y: number }> = [];
	for (let i = 0; i <= steps; i++) {
		const t = i / steps;
		const mt = 1 - t;
		pts.push({
			x: mt ** 3 * p0.x + 3 * mt ** 2 * t * p1.x + 3 * mt * t ** 2 * p2.x + t ** 3 * p3.x,
			y: mt ** 3 * p0.y + 3 * mt ** 2 * t * p1.y + 3 * mt * t ** 2 * p2.y + t ** 3 * p3.y
		});
	}
	return pts;
}

/**
 * Determine structurally whether a flat (no `change_loop`) workflow delivers a PR or is read-only
 * (Pass 1 P2 #10 — mirrors engine structural detection in `workflow_v2.rs`, never hardcoding IDs).
 */
export function isFlatDeliveryWorkflow(workflow: WorkflowSpecV2): boolean {
	return workflow.stages.some(
		(s) => s.kind === 'wait' || s.id === 'push_pr' || s.id === 'merge'
	);
}

/**
 * Pure deterministic compound SVG DAG layout engine for any Workflow v2 spec (`#44`).
 * - Terminal-aware happy-path partitioning keeps recovery chains (`conflict_resolve -> merge_verify`)
 *   in the muted lower sub-lane across all workflows.
 * - Non-adjacent forward transitions (e.g. `bugfix-fast-v2` `pr_review_wait -> Done` skipping `merge`)
 *   route through an elevated overhead clearance lane so zero edges cross unrelated nodes.
 * - Compound `change_loop` containers expand cleanly to fit the wider of happy/recovery rows and
 *   all stacked backtrack routing tiers.
 */
export function buildWorkflowStepsDag(
	workflow: WorkflowSpecV2,
	options: WorkflowDagLayoutOptions = {}
): WorkflowDagLayout {
	const collapsedLoops = options.collapsedLoops ?? new Set<string>();
	const collapsedRecoveryLoops = options.collapsedRecoveryLoops ?? new Set<string>();
	const nodes: WorkflowDagNode[] = [];
	const containers: WorkflowDagContainer[] = [];
	const edges: WorkflowDagEdge[] = [];

	const outerOrder = workflow.stages;
	const outerIdxMap = new Map(outerOrder.map((s, i) => [s.id, i]));
	const doneOuterIdx = outerOrder.length;
	const hasAnyLoop = outerOrder.some((s) => s.kind === 'change_loop');
	const hasExpandedLoop = outerOrder.some(
		(s) => s.kind === 'change_loop' && !collapsedLoops.has(s.id)
	);

	// Pre-count outer overhead edges (replan + non-adjacent skip edges) to guarantee clean top margin!
	const preOuterReplanPairs = new Set<string>();
	const preOuterSkipPairs = new Set<string>();
	for (const stage of outerOrder) {
		const fromIdx = outerIdxMap.get(stage.id) ?? 0;
		for (const [trigger, target] of transitionEntries(stage)) {
			if (target === '$completed') {
				if (doneOuterIdx > fromIdx + 1) preOuterSkipPairs.add(`${stage.id}->$completed`);
				continue;
			}
			if (target.startsWith('$')) continue;
			const toIdx = outerIdxMap.get(target);
			if (toIdx === undefined) continue;
			if (stage.kind === 'change_loop' && trigger === 'plan_invalidated') {
				preOuterReplanPairs.add(`${stage.id}->${target}`);
			} else if (toIdx > fromIdx + 1) {
				preOuterSkipPairs.add(`${stage.id}->${target}`);
			}
		}
	}

	// Pre-compute per-loop partition & routing tier counts BEFORE placing ANY coordinates (Pass 1 P1 #5)!
	const loopPreMetrics = new Map<
		string,
		{
			happy: WorkflowStageSpecV2[];
			recovery: WorkflowStageSpecV2[];
			innerSkipCount: number;
			innerBacktrackCount: number;
			recBacktrackCount: number;
		}
	>();
	let maxInnerSkipCount = 0;
	for (const stage of outerOrder) {
		if (stage.kind !== 'change_loop') continue;
		const { happy, recovery } = partitionSpineAndRecovery(stage.stages);
		const happyIdx = new Map(happy.map((s, i) => [s.id, i]));
		const recIdx = new Map(recovery.map((s, i) => [s.id, i]));
		const skipSet = new Set<string>();
		const backSet = new Set<string>();
		const recBackSet = new Set<string>();
		for (const child of stage.stages) {
			const hFrom = happyIdx.get(child.id);
			const rFrom = recIdx.get(child.id);
			for (const [, target] of transitionEntries(child)) {
				if (target.startsWith('$')) continue;
				const hTo = happyIdx.get(target);
				const rTo = recIdx.get(target);
				if (hFrom !== undefined && hTo !== undefined) {
					if (hTo > hFrom + 1) skipSet.add(`${child.id}->${target}`);
					else if (hTo <= hFrom) backSet.add(`${child.id}->${target}`);
				} else if (rFrom !== undefined && rTo !== undefined && rTo <= rFrom) {
					recBackSet.add(`${child.id}->${target}`);
				}
			}
		}
		maxInnerSkipCount = Math.max(maxInnerSkipCount, skipSet.size);
		loopPreMetrics.set(stage.id, {
			happy,
			recovery,
			innerSkipCount: skipSet.size,
			innerBacktrackCount: backSet.size,
			recBacktrackCount: recBackSet.size
		});
	}

	const outerOverheadArcs = preOuterReplanPairs.size + preOuterSkipPairs.size;
	const topMargin = 32 + outerOverheadArcs * 24;
	const loopTopPad = 24 + maxInnerSkipCount * 22;
	const happyRowY = hasExpandedLoop ? topMargin + LOOP_HEADER_H + loopTopPad : topMargin + 16;
	const outerNodeY = happyRowY + Math.round((INNER_H - OUTER_H) / 2);

	let cursorX = 24;
	const nodeByKey = new Map<string, WorkflowDagNode>();
	const outerAnchorByStageId = new Map<
		string,
		{ x: number; y: number; width: number; height: number; key: string; idx: number }
	>();
	let maxBottomY = outerNodeY + OUTER_H;

	// 1. Place outer stages & dynamically-sized compound change_loop containers
	for (const stage of outerOrder) {
		const idx = outerIdxMap.get(stage.id) ?? 0;
		if (stage.kind === 'change_loop') {
			const metrics = loopPreMetrics.get(stage.id)!;
			const { happy, recovery, innerBacktrackCount, recBacktrackCount } = metrics;
			const isLoopCollapsed = collapsedLoops.has(stage.id);
			const isRecCollapsed = collapsedRecoveryLoops.has(stage.id);
			const hasRec = recovery.length > 0;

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

			if (isLoopCollapsed) {
				const collapsedW = 248;
				const collapsedH = 84;
				const collapsedY = outerNodeY + Math.round((OUTER_H - collapsedH) / 2);
				const container: WorkflowDagContainer = {
					loopStageId: stage.id,
					label: stage.label ?? stage.id,
					executionLabel,
					concurrencyBadge,
					overlapGuard: stage.concurrency_policy === 'block_on_overlap',
					branchStrategyLabel,
					x: cursorX,
					y: collapsedY,
					width: collapsedW,
					height: collapsedH,
					collapsed: true,
					innerStageCount: stage.stages.length,
					hasRecoveryLane: hasRec,
					recoveryStageCount: recovery.length,
					recoveryCollapsed: isRecCollapsed,
					recoveryLaneY: null,
					stage
				};
				containers.push(container);
				outerAnchorByStageId.set(stage.id, {
					x: container.x,
					y: container.y,
					width: container.width,
					height: container.height,
					key: `loop:${stage.id}`,
					idx
				});
				maxBottomY = Math.max(maxBottomY, collapsedY + collapsedH + 14);
				cursorX += collapsedW + OUTER_GAP;
				continue;
			}

			const happyCols = Math.max(happy.length, 1);
			const happyRowWidth = happyCols * INNER_W + Math.max(0, happyCols - 1) * INNER_GAP;
			const recRowWidth =
				hasRec && !isRecCollapsed
					? recovery.length * INNER_W + Math.max(0, recovery.length - 1) * INNER_GAP
					: 0;
			// Pass 1 P1 #5: Expand container to fit the WIDER of happy and recovery rows!
			const containerW = Math.max(happyRowWidth, recRowWidth, 320) + LOOP_PAD_X * 2;
			// Pre-allocate full vertical clearance for all inner backtrack tiers!
			const backtrackBandH = innerBacktrackCount > 0 ? 22 + innerBacktrackCount * 18 : 22;
			const recSeparatorY = happyRowY + INNER_H + backtrackBandH + 14;
			const recY = recSeparatorY + 26;
			const recBottomClearance =
				hasRec && !isRecCollapsed && recBacktrackCount > 0 ? 24 + recBacktrackCount * 16 : 0;
			const containerInnerBottom = hasRec
				? isRecCollapsed
					? recSeparatorY + 34
					: recY + INNER_H + recBottomClearance + LOOP_PAD_BOTTOM
				: happyRowY + INNER_H + backtrackBandH + LOOP_PAD_BOTTOM;
			const containerY = topMargin;
			const containerH = containerInnerBottom - containerY;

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
				collapsed: false,
				innerStageCount: stage.stages.length,
				hasRecoveryLane: hasRec,
				recoveryStageCount: recovery.length,
				recoveryCollapsed: isRecCollapsed,
				recoveryLaneY: hasRec ? recSeparatorY : null,
				stage
			};
			containers.push(container);

			happy.forEach((child, cIdx) => {
				const nx = cursorX + LOOP_PAD_X + cIdx * (INNER_W + INNER_GAP);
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

			if (hasRec && !isRecCollapsed) {
				const recStartX = Math.max(
					cursorX + LOOP_PAD_X,
					cursorX + containerW - LOOP_PAD_X - recRowWidth
				);
				recovery.forEach((child, rIdx) => {
					const nx = recStartX + rIdx * (INNER_W + INNER_GAP);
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
				y: container.y,
				width: container.width,
				height: container.height,
				key: `loop:${stage.id}`,
				idx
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
				key,
				idx
			});
			cursorX += OUTER_W + OUTER_GAP;
		}
	}

	const flatDeliversPr = isFlatDeliveryWorkflow(workflow);
	const doneKey = 'terminal:done';
	const doneNode: WorkflowDagNode = {
		key: doneKey,
		stageId: '$completed',
		label: 'Done',
		kind: 'terminal',
		kindLabel: 'Completed',
		costHint: hasAnyLoop ? 'All PRs merged' : flatDeliversPr ? 'PR merged' : '0 PRs · Read-only',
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
	cursorX += TERMINAL_W + 28;

	// 2. Build outer edges (distinguishing adjacent primary vs non-adjacent skip vs backtrack vs replan)
	const rawOuterEdges: Array<{
		fromKey: string;
		toKey: string;
		trigger: string;
		kind: WorkflowDagEdgeKind;
	}> = [];
	for (const stage of outerOrder) {
		const fromAnchor = outerAnchorByStageId.get(stage.id);
		if (!fromAnchor) continue;
		const fromIdx = fromAnchor.idx;
		for (const [trigger, target] of transitionEntries(stage)) {
			if (target === '$completed') {
				rawOuterEdges.push({
					fromKey: fromAnchor.key,
					toKey: doneKey,
					trigger,
					kind: doneOuterIdx > fromIdx + 1 ? 'skip' : 'primary'
				});
				continue;
			}
			if (target.startsWith('$')) continue;
			const toAnchor = outerAnchorByStageId.get(target);
			if (!toAnchor) continue;
			const toIdx = toAnchor.idx;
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
			} else if (toIdx > fromIdx + 1) {
				rawOuterEdges.push({
					fromKey: fromAnchor.key,
					toKey: toAnchor.key,
					trigger,
					kind: 'skip'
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

	let outerOverheadTier = 0;
	let outerBacktrackTier = 0;
	for (const edge of collapseEdgesByEndpoints(rawOuterEdges)) {
		const fromBox = edge.fromKey.startsWith('loop:')
			? containers.find((c) => `loop:${c.loopStageId}` === edge.fromKey)
			: nodeByKey.get(edge.fromKey);
		const toBox = edge.toKey.startsWith('loop:')
			? containers.find((c) => `loop:${c.loopStageId}` === edge.toKey)
			: nodeByKey.get(edge.toKey);
		if (!fromBox || !toBox) continue;

		const fromAnchorY =
			'loopStageId' in fromBox
				? fromBox.collapsed
					? fromBox.y + fromBox.height / 2
					: happyRowY + INNER_H / 2
				: fromBox.y + fromBox.height / 2;
		const toAnchorY =
			'loopStageId' in toBox
				? toBox.collapsed
					? toBox.y + toBox.height / 2
					: happyRowY + INNER_H / 2
				: toBox.y + toBox.height / 2;

		if (edge.kind === 'replan' || edge.kind === 'skip') {
			// Pass 1 P1 #2: Route non-adjacent forward skips & replan arcs cleanly ABOVE all intervening nodes!
			outerOverheadTier += 1;
			const sx =
				edge.kind === 'replan'
					? fromBox.x + Math.min(fromBox.width * 0.25, 160)
					: fromBox.x + fromBox.width * 0.65;
			const sy = fromBox.y;
			const tx = toBox.x + toBox.width * 0.5;
			const ty = toBox.y;
			const archY = Math.max(16, Math.min(sy, ty) - 18 - (outerOverheadTier - 1) * 22);
			const p0 = { x: sx, y: sy };
			const p1 = { x: sx, y: archY };
			const p2 = { x: tx, y: archY };
			const p3 = { x: tx, y: ty };
			edges.push({
				id: `outer:${edge.fromKey}:${edge.toKey}:${edge.kind}`,
				fromKey: edge.fromKey,
				toKey: edge.toKey,
				kind: edge.kind,
				triggers: edge.triggers,
				label: edge.triggers.join(' · '),
				path: `M ${sx} ${sy} C ${sx} ${archY}, ${tx} ${archY}, ${tx} ${ty}`,
				waypoints: sampleCubicBezier(p0, p1, p2, p3),
				labelX: (sx + tx) / 2,
				labelY: archY - 3
			});
		} else if (edge.kind === 'backtrack') {
			outerBacktrackTier += 1;
			const sx = fromBox.x + fromBox.width * 0.4;
			const sy = fromBox.y + fromBox.height;
			const tx = toBox.x + toBox.width * 0.6;
			const ty = toBox.y + toBox.height;
			const dipY = Math.max(sy, ty) + 22 + (outerBacktrackTier - 1) * 20;
			maxBottomY = Math.max(maxBottomY, dipY + 20);
			const p0 = { x: sx, y: sy };
			const p1 = { x: sx, y: dipY };
			const p2 = { x: tx, y: dipY };
			const p3 = { x: tx, y: ty };
			edges.push({
				id: `outer:${edge.fromKey}:${edge.toKey}:backtrack`,
				fromKey: edge.fromKey,
				toKey: edge.toKey,
				kind: 'backtrack',
				triggers: edge.triggers,
				label: edge.triggers.join(' · '),
				path: `M ${sx} ${sy} C ${sx} ${dipY}, ${tx} ${dipY}, ${tx} ${ty}`,
				waypoints: sampleCubicBezier(p0, p1, p2, p3),
				labelX: (sx + tx) / 2,
				labelY: dipY + 4
			});
		} else {
			const sx = fromBox.x + fromBox.width;
			const sy = fromAnchorY;
			const tx = toBox.x;
			const ty = toAnchorY;
			const midX = (sx + tx) / 2;
			const labelClearY = Math.min(fromBox.y, toBox.y) - 10;
			const p0 = { x: sx, y: sy };
			const p1 = { x: midX, y: sy };
			const p2 = { x: midX, y: ty };
			const p3 = { x: tx, y: ty };
			edges.push({
				id: `outer:${edge.fromKey}:${edge.toKey}:primary`,
				fromKey: edge.fromKey,
				toKey: edge.toKey,
				kind: 'primary',
				triggers: edge.triggers,
				label: edge.triggers.join(' · '),
				path: `M ${sx} ${sy} C ${midX} ${sy}, ${midX} ${ty}, ${tx} ${ty}`,
				waypoints: sampleCubicBezier(p0, p1, p2, p3),
				labelX: midX,
				labelY: labelClearY
			});
		}
	}

	// 3. Build inner edges for every expanded `change_loop` container
	for (const container of containers) {
		if (container.collapsed) continue;
		const loopStage = container.stage;
		const metrics = loopPreMetrics.get(loopStage.id)!;
		const happyIdx = new Map(metrics.happy.map((s, i) => [s.id, i]));
		const recIdx = new Map(metrics.recovery.map((s, i) => [s.id, i]));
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
				} else {
					const fIdx = happyIdx.get(child.id) ?? 0;
					const tIdx = happyIdx.get(target) ?? 0;
					if (tIdx <= fIdx) {
						rawInner.push({
							fromKey: fromNode.key,
							toKey: toNode.key,
							trigger,
							kind: 'backtrack'
						});
					} else if (tIdx > fIdx + 1) {
						rawInner.push({
							fromKey: fromNode.key,
							toKey: toNode.key,
							trigger,
							kind: 'skip'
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
		}

		let innerSkipTier = 0;
		let innerBacktrackTier = 0;
		let recBacktrackTier = 0;
		for (const edge of collapseEdgesByEndpoints(rawInner)) {
			const fromNode = nodeByKey.get(edge.fromKey);
			const toNode = nodeByKey.get(edge.toKey);
			if (!fromNode || !toNode) continue;

			if (edge.kind === 'primary') {
				const sx = fromNode.x + fromNode.width;
				const sy = fromNode.y + fromNode.height / 2;
				const tx = toNode.x;
				const ty = toNode.y + toNode.height / 2;
				edges.push({
					id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:primary`,
					fromKey: edge.fromKey,
					toKey: edge.toKey,
					kind: 'primary',
					triggers: edge.triggers,
					label: edge.triggers.join(' · '),
					path: `M ${sx} ${sy} L ${tx} ${ty}`,
					waypoints: [
						{ x: sx, y: sy },
						{ x: tx, y: ty }
					],
					labelX: (sx + tx) / 2,
					labelY: fromNode.y - 10
				});
			} else if (edge.kind === 'skip') {
				innerSkipTier += 1;
				const sx = fromNode.x + fromNode.width * 0.65;
				const sy = fromNode.y;
				const tx = toNode.x + toNode.width * 0.35;
				const ty = toNode.y;
				const archY = fromNode.y - 14 - (innerSkipTier - 1) * 18;
				const p0 = { x: sx, y: sy };
				const p1 = { x: sx, y: archY };
				const p2 = { x: tx, y: archY };
				const p3 = { x: tx, y: ty };
				edges.push({
					id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:skip`,
					fromKey: edge.fromKey,
					toKey: edge.toKey,
					kind: 'skip',
					triggers: edge.triggers,
					label: edge.triggers.join(' · '),
					path: `M ${sx} ${sy} C ${sx} ${archY}, ${tx} ${archY}, ${tx} ${ty}`,
					waypoints: sampleCubicBezier(p0, p1, p2, p3),
					labelX: (sx + tx) / 2,
					labelY: archY - 3
				});
			} else if (edge.kind === 'backtrack') {
				innerBacktrackTier += 1;
				const sx = fromNode.x + fromNode.width * 0.45;
				const sy = fromNode.y + fromNode.height;
				const tx = toNode.x + toNode.width * 0.55;
				const ty = toNode.y + toNode.height;
				const dipY = fromNode.y + fromNode.height + 16 + (innerBacktrackTier - 1) * 18;
				const p0 = { x: sx, y: sy };
				const p1 = { x: sx, y: dipY };
				const p2 = { x: tx, y: dipY };
				const p3 = { x: tx, y: ty };
				edges.push({
					id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:backtrack`,
					fromKey: edge.fromKey,
					toKey: edge.toKey,
					kind: 'backtrack',
					triggers: edge.triggers,
					label: edge.triggers.join(' · '),
					path: `M ${sx} ${sy} C ${sx} ${dipY}, ${tx} ${dipY}, ${tx} ${ty}`,
					waypoints: sampleCubicBezier(p0, p1, p2, p3),
					labelX: (sx + tx) / 2,
					labelY: dipY + 4
				});
			} else {
				// Recovery lane edges
				if (fromNode.lane === 'recovery' && toNode.lane === 'recovery') {
					const fR = recIdx.get(fromNode.stageId) ?? 0;
					const tR = recIdx.get(toNode.stageId) ?? 0;
					if (tR === fR + 1) {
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
							waypoints: [
								{ x: sx, y: sy },
								{ x: tx, y: ty }
							],
							labelX: (sx + tx) / 2,
							labelY: fromNode.y - 10
						});
					} else if (tR > fR + 1) {
						const sx = fromNode.x + fromNode.width * 0.65;
						const sy = fromNode.y;
						const tx = toNode.x + toNode.width * 0.35;
						const ty = toNode.y;
						const archY = fromNode.y - 14;
						const p0 = { x: sx, y: sy };
						const p1 = { x: sx, y: archY };
						const p2 = { x: tx, y: archY };
						const p3 = { x: tx, y: ty };
						edges.push({
							id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:rec-skip`,
							fromKey: edge.fromKey,
							toKey: edge.toKey,
							kind: 'recovery',
							triggers: edge.triggers,
							label: edge.triggers.join(' · '),
							path: `M ${sx} ${sy} C ${sx} ${archY}, ${tx} ${archY}, ${tx} ${ty}`,
							waypoints: sampleCubicBezier(p0, p1, p2, p3),
							labelX: (sx + tx) / 2,
							labelY: archY - 3
						});
					} else {
						recBacktrackTier += 1;
						const sx = fromNode.x + fromNode.width * 0.35;
						const sy = fromNode.y + fromNode.height;
						const tx = toNode.x + toNode.width * 0.65;
						const ty = toNode.y + toNode.height;
						const dipY = sy + 16 + (recBacktrackTier - 1) * 16;
						const p0 = { x: sx, y: sy };
						const p1 = { x: sx, y: dipY };
						const p2 = { x: tx, y: dipY };
						const p3 = { x: tx, y: ty };
						edges.push({
							id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:rec-back`,
							fromKey: edge.fromKey,
							toKey: edge.toKey,
							kind: 'recovery',
							triggers: edge.triggers,
							label: edge.triggers.join(' · '),
							path: `M ${sx} ${sy} C ${sx} ${dipY}, ${tx} ${dipY}, ${tx} ${ty}`,
							waypoints: sampleCubicBezier(p0, p1, p2, p3),
							labelX: (sx + tx) / 2,
							labelY: dipY + 4
						});
					}
				} else if (fromNode.lane === 'happy' && toNode.lane === 'recovery') {
					const sx = fromNode.x + fromNode.width * 0.65;
					const sy = fromNode.y + fromNode.height;
					const tx = toNode.x + toNode.width * 0.5;
					const ty = toNode.y;
					const midY = (sy + ty) / 2;
					const p0 = { x: sx, y: sy };
					const p1 = { x: sx, y: midY };
					const p2 = { x: tx, y: midY };
					const p3 = { x: tx, y: ty };
					edges.push({
						id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:to-rec`,
						fromKey: edge.fromKey,
						toKey: edge.toKey,
						kind: 'recovery',
						triggers: edge.triggers,
						label: edge.triggers.join(' · '),
						path: `M ${sx} ${sy} C ${sx} ${midY}, ${tx} ${midY}, ${tx} ${ty}`,
						waypoints: sampleCubicBezier(p0, p1, p2, p3),
						labelX: (sx + tx) / 2,
						labelY: midY - 2
					});
				} else {
					const sx = fromNode.x + fromNode.width * 0.25;
					const sy = fromNode.y;
					const tx = toNode.x + toNode.width * 0.5;
					const ty = toNode.y + toNode.height;
					const midY = (sy + ty) / 2;
					const p0 = { x: sx, y: sy };
					const p1 = { x: sx, y: midY };
					const p2 = { x: tx, y: midY };
					const p3 = { x: tx, y: ty };
					edges.push({
						id: `inner:${loopStage.id}:${edge.fromKey}:${edge.toKey}:from-rec`,
						fromKey: edge.fromKey,
						toKey: edge.toKey,
						kind: 'recovery',
						triggers: edge.triggers,
						label: edge.triggers.join(' · '),
						path: `M ${sx} ${sy} C ${sx} ${midY}, ${tx} ${midY}, ${tx} ${ty}`,
						waypoints: sampleCubicBezier(p0, p1, p2, p3),
						labelX: (sx + tx) / 2,
						labelY: midY - 2
					});
				}
			}
		}
	}

	const firstLoop = containers[0];
	const fanOutSummary = firstLoop
		? `1..N Changes (1 PR each) · ${firstLoop.executionLabel}${firstLoop.concurrencyBadge ? ` · ${firstLoop.concurrencyBadge}` : ''} · ${firstLoop.branchStrategyLabel}`
		: flatDeliversPr
			? `Single Change (1 PR) · ${workflow.delivery.branch_strategy === 'stacked' ? 'Stacked PRs' : 'Rebase on main'}`
			: 'Read-only · 0 PRs';

	return {
		workflowId: workflow.id,
		width: Math.max(cursorX, 520),
		height: Math.max(maxBottomY + 24, 176),
		nodes,
		containers,
		edges,
		hasRecoveryElements:
			containers.some((c) => c.hasRecoveryLane) ||
			edges.some((e) => e.kind === 'backtrack' || e.kind === 'recovery' || e.kind === 'replan'),
		fanOutSummary
	};
}
