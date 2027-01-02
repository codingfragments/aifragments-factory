import type {
	Change,
	ChangeRepoPr,
	ExternalWait,
	FactorySnapshot,
	FeedbackItem,
	GateRecord,
	Plan,
	Project,
	Requirement,
	Run,
	RunStatus,
	SemanticBoardColumn,
	StageAttempt,
	StageKind
} from './generated';

export interface KanbanColumn {
	id: SemanticBoardColumn;
	label: string;
}

/**
 * Unified 7-column semantic Swimlane Kanban model (RFC-004 §3.2).
 * Heterogeneous workflows (v1 & v2 playbooks) share these 7 columns while each card
 * preserves its private per-stage display label (`stageLabel`) and semantic `stageKind`.
 */
export const KANBAN_COLUMNS: KanbanColumn[] = [
	{ id: 'intake', label: 'Intake' },
	{ id: 'discover', label: 'Discover' },
	{ id: 'plan', label: 'Plan' },
	{ id: 'implement', label: 'Implement' },
	{ id: 'verify', label: 'Verify' },
	{ id: 'pr_and_merge', label: 'PR & Merge' },
	{ id: 'done', label: 'Done' }
];

export const BOARD_COLUMN_ORDER: Record<SemanticBoardColumn, number> = {
	intake: 0,
	discover: 1,
	plan: 2,
	implement: 3,
	verify: 4,
	pr_and_merge: 5,
	done: 6
};

export type SubtaskDisplayMode = 'selected' | 'all' | 'collapsed';

export interface ChangeSubCardView {
	change: Change;
	parentRunId: string;
	parentRunTitle: string;
	projectId: string;
	index: number;
	totalChanges: number;
	columnId: SemanticBoardColumn;
	latestAttempt: StageAttempt | undefined;
	stageLabel: string;
	prs: ChangeRepoPr[];
	hasConflict: boolean;
	needsAttention: boolean;
	isQueued: boolean;
}

export interface RunCardView {
	run: Run;
	requirement: Requirement | undefined;
	project: Project | undefined;
	latestAttempt: StageAttempt | undefined;
	pendingGates: GateRecord[];
	pendingWaits: ExternalWait[];
	activePlan: Plan | undefined;
	planCount: number;
	changes: Change[];
	mergedChangeCount: number;
	/** Non-superseded active-Plan subtask sub-cards with their individual column placements (Phase C2 / fb-59f4c4b2). */
	subCards: ChangeSubCardView[];
	prs: ChangeRepoPr[];
	hasConflict: boolean;
	stageLabel: string;
	stageKind: StageKind | null;
	columnId: SemanticBoardColumn;
	needsAttention: boolean;
}

export interface ProjectSwimlane {
	project: Project;
	byColumn: Record<SemanticBoardColumn, RunCardView[]>;
	totalRuns: number;
	attentionCount: number;
}

export function fallbackColumnForStageId(stageId: string): SemanticBoardColumn {
	switch (stageId) {
		case 'intake':
		case 'enqueue':
			return 'intake';
		case 'discover':
		case 'discuss':
			return 'discover';
		case 'plan':
		case 'plan_signoff':
		case 'plan_gate':
			return 'plan';
		case 'implement':
		case 'conflict_resolve':
		case 'execute_changes':
			return 'implement';
		case 'test':
		case 'review':
		case 'test_review':
		case 'review_gate':
		case 'merge_verify':
			return 'verify';
		case 'pr_deploy':
		case 'pr_signoff':
		case 'push_pr':
		case 'pr_review_wait':
		case 'merge':
		case 'merge_confirm':
		case 'doc':
			return 'pr_and_merge';
		default:
			return 'discover';
	}
}

/**
 * Resolve an individual Change's semantic Kanban column (Phase C2 / Item #7 / fb-59f4c4b2):
 * - `merged` -> `done`
 * - `queued` -> `implement` (keeps `intake` strictly for unstarted Requirements/Stories!)
 * - Active / waiting / intervention -> latest Change-scoped attempt's `board_column` or stage fallback.
 */
export function resolveChangeColumn(
	change: Change,
	latestAttempt?: StageAttempt
): SemanticBoardColumn {
	if (change.status === 'merged') {
		return 'done';
	}
	if (change.status === 'queued') {
		return 'implement';
	}
	if (latestAttempt) {
		return latestAttempt.board_column;
	}
	if (change.current_stage) {
		return fallbackColumnForStageId(change.current_stage);
	}
	return 'implement';
}

/**
 * Resolve a Run's semantic Kanban column with least-advanced anchoring for multi-Change
 * active Plans (Phase C2 / Item #7 / fb-59f4c4b2):
 * - Terminal Runs (`completed | failed | cancelled`) -> `done`.
 * - When a multi-Change active Plan has entered Change execution (>= 2 live Changes and at least
 *   one non-queued Change or Change-scoped attempt), anchor the parent Story at the earliest
 *   current unfinished column across all non-superseded/non-cancelled Changes (preventing faster
 *   sibling Changes from pulling the Story ahead, while still reflecting genuine workflow
 *   backtracking such as `backtrack_implement` or PR review remediation).
 * - Once ALL live Changes are `merged`, post-change stages (e.g. `doc`) or Run status govern.
 */
export function resolveRunColumn(
	run: Run,
	latestAttempt?: StageAttempt,
	activeChanges: Change[] = [],
	changeLatestAttempts?: Map<string, StageAttempt>
): SemanticBoardColumn {
	if (run.status === 'completed' || run.status === 'failed' || run.status === 'cancelled') {
		return 'done';
	}
	const liveChanges = activeChanges.filter(
		(c) => c.status !== 'superseded' && c.status !== 'cancelled'
	);
	const hasEnteredChangeExecution =
		liveChanges.some((c) => c.status !== 'queued') ||
		(latestAttempt?.change_id !== null && latestAttempt?.change_id !== undefined);

	if (liveChanges.length > 1 && hasEnteredChangeExecution) {
		const unfinished = liveChanges.filter((c) => c.status !== 'merged');
		if (unfinished.length > 0) {
			let minCol: SemanticBoardColumn = 'done';
			let minOrder = BOARD_COLUMN_ORDER.done;
			for (const ch of unfinished) {
				const col = resolveChangeColumn(ch, changeLatestAttempts?.get(ch.id));
				const ord = BOARD_COLUMN_ORDER[col];
				if (ord < minOrder) {
					minOrder = ord;
					minCol = col;
				}
			}
			return minCol;
		}
	}
	if (latestAttempt) {
		return latestAttempt.board_column;
	}
	return fallbackColumnForStageId(run.current_stage);
}

/**
 * Determine whether subtask (Change) sub-cards should be visible on the board for a given Run
 * under the operator's chosen 3-mode visibility setting (`selected` | `all` | `collapsed`) plus
 * optional per-Story manual overrides (Phase C2 / Item #7).
 */
export function shouldShowSubtasksForRun(params: {
	runId: string;
	subCardCount: number;
	mode: SubtaskDisplayMode;
	selectedRunId: string | null;
	manuallyExpandedRunIds: Set<string>;
	manuallyCollapsedRunIds?: Set<string>;
	isTerminalRun?: boolean;
}): boolean {
	const {
		runId,
		subCardCount,
		mode,
		selectedRunId,
		manuallyExpandedRunIds,
		manuallyCollapsedRunIds,
		isTerminalRun = false
	} = params;
	if (subCardCount < 2) return false;
	if (manuallyCollapsedRunIds?.has(runId)) return false;
	if (manuallyExpandedRunIds.has(runId)) return true;
	if (mode === 'all') return !isTerminalRun;
	if (mode === 'selected') return selectedRunId === runId;
	return false;
}

/**
 * Collect visible subtask (Change) sub-cards grouped by Kanban column for one Project swimlane.
 */
export function buildVisibleSubCardsByColumn(params: {
	lane: ProjectSwimlane;
	mode: SubtaskDisplayMode;
	selectedRunId: string | null;
	manuallyExpandedRunIds: Set<string>;
	manuallyCollapsedRunIds?: Set<string>;
}): Record<SemanticBoardColumn, ChangeSubCardView[]> {
	const byCol: Record<SemanticBoardColumn, ChangeSubCardView[]> = {
		intake: [],
		discover: [],
		plan: [],
		implement: [],
		verify: [],
		pr_and_merge: [],
		done: []
	};
	for (const col of KANBAN_COLUMNS) {
		for (const card of params.lane.byColumn[col.id]) {
			const isTerminalRun =
				card.run.status === 'completed' ||
				card.run.status === 'failed' ||
				card.run.status === 'cancelled';
			if (
				!shouldShowSubtasksForRun({
					runId: card.run.id,
					subCardCount: card.subCards.length,
					mode: params.mode,
					selectedRunId: params.selectedRunId,
					manuallyExpandedRunIds: params.manuallyExpandedRunIds,
					manuallyCollapsedRunIds: params.manuallyCollapsedRunIds,
					isTerminalRun
				})
			) {
				continue;
			}
			for (const sub of card.subCards) {
				byCol[sub.columnId].push(sub);
			}
		}
	}
	return byCol;
}

export function isAttentionStatus(status: RunStatus): boolean {
	return (
		status === 'waiting_for_human' ||
		status === 'paused_for_takeover' ||
		status === 'needs_intervention'
	);
}

/** Call with current-plan PRs only; plan status lives on Plan, not ChangeRepoPr. */
export function isPrConflicting(pr: ChangeRepoPr): boolean {
	return (
		pr.state !== 'merged' &&
		pr.state !== 'closed_without_merge' &&
		(pr.restack_state === 'conflict' || pr.mergeable_state === 'conflicting')
	);
}

export function currentPlanPrs(snapshot: FactorySnapshot, runId: string, plan?: Plan): ChangeRepoPr[] {
	if (plan?.status === 'superseded') return [];
	return snapshot.change_repo_prs.filter((p) => p.run_id === runId && (!plan || p.plan_id === plan.id));
}

export function runNeedsAttention(
	run: Run,
	pendingGates: GateRecord[],
	prs: ChangeRepoPr[]
): boolean {
	return (
		isAttentionStatus(run.status) ||
		pendingGates.length > 0 ||
		prs.some(isPrConflicting)
	);
}

export function buildProjectSwimlanes(snapshot: FactorySnapshot): ProjectSwimlane[] {
	const reqById = new Map(snapshot.requirements.map((r) => [r.id, r]));
	const projById = new Map(snapshot.projects.map((p) => [p.id, p]));

	const cardsByProject = new Map<string, RunCardView[]>();
	for (const run of snapshot.runs) {
		const requirement = reqById.get(run.requirement_id);
		const project = requirement ? projById.get(requirement.project_id) : undefined;
		// Pass 1 P1: Sort ascending by `started_at_ms` (preserving SQLite ascending rowid order for
		// equal timestamps) and reverse so equal-timestamp attempts select the NEWEST successor!
		const attempts = snapshot.stage_attempts
			.filter((a) => a.run_id === run.id)
			.sort((a, b) => a.started_at_ms - b.started_at_ms)
			.reverse();
		const latestAttempt = attempts[0];
		const pendingGates = snapshot.gates.filter(
			(g) => g.run_id === run.id && g.status === 'pending'
		);
		const pendingWaits = snapshot.external_waits.filter(
			(w) => w.run_id === run.id && w.status === 'pending'
		);
		const runPlans = snapshot.plans
			.filter((p) => p.run_id === run.id)
			.sort((a, b) => b.version - a.version);
		const activePlan = runPlans.find((p) => p.status === 'active') ?? runPlans[0];
		const changes = (
			activePlan
				? snapshot.changes.filter((c) => c.run_id === run.id && c.plan_id === activePlan.id)
				: snapshot.changes.filter((c) => c.run_id === run.id)
		)
			.slice()
			.sort((a, b) => a.created_at_ms - b.created_at_ms || a.id.localeCompare(b.id));
		const mergedChangeCount = changes.filter((c) => c.status === 'merged').length;
		const prs = currentPlanPrs(snapshot, run.id, activePlan);
		const hasConflict = prs.some(isPrConflicting);

		const changeLatestAttempts = new Map<string, StageAttempt>();
		for (const att of attempts) {
			if (att.change_id && !changeLatestAttempts.has(att.change_id)) {
				changeLatestAttempts.set(att.change_id, att);
			}
		}

		const liveChanges = changes.filter(
			(c) => c.status !== 'superseded' && c.status !== 'cancelled'
		);
		const parentTitle = requirement?.title ?? run.id;
		const subCards: ChangeSubCardView[] = liveChanges.map((ch, idx) => {
			const chAtt = changeLatestAttempts.get(ch.id);
			const chPrs = prs.filter((p) => p.change_id === ch.id);
			const chConflict = chPrs.some(isPrConflicting);
			const chGates = pendingGates.filter((g) => {
				const att = attempts.find((a) => a.id === g.attempt_id);
				return att?.change_id === ch.id;
			});
			const chNeedsAttention =
				chConflict ||
				chGates.length > 0 ||
				ch.status === 'needs_intervention' ||
				ch.status === 'paused_for_takeover' ||
				ch.status === 'waiting_for_human';
			return {
				change: ch,
				parentRunId: run.id,
				parentRunTitle: parentTitle,
				projectId: project?.id ?? 'unassigned',
				index: idx + 1,
				totalChanges: liveChanges.length,
				columnId: resolveChangeColumn(ch, chAtt),
				latestAttempt: chAtt,
				stageLabel:
					ch.status === 'queued'
						? 'Queued'
						: ch.status === 'merged'
							? 'Merged'
							: (chAtt?.stage_label ?? chAtt?.stage_id ?? ch.current_stage ?? 'Implement'),
				prs: chPrs,
				hasConflict: chConflict,
				needsAttention: chNeedsAttention,
				isQueued: ch.status === 'queued'
			};
		});

		const card: RunCardView = {
			run,
			requirement,
			project,
			latestAttempt,
			pendingGates,
			pendingWaits,
			activePlan,
			planCount: runPlans.length,
			changes,
			mergedChangeCount,
			subCards,
			prs,
			hasConflict,
			stageLabel: latestAttempt?.stage_label ?? latestAttempt?.stage_id ?? run.current_stage,
			stageKind: latestAttempt?.stage_kind ?? null,
			columnId: resolveRunColumn(run, latestAttempt, changes, changeLatestAttempts),
			needsAttention: runNeedsAttention(run, pendingGates, prs)
		};
		const pid = project?.id ?? 'unassigned';
		const list = cardsByProject.get(pid) ?? [];
		list.push(card);
		cardsByProject.set(pid, list);
	}

	return snapshot.projects.map((project) => {
		const cards = cardsByProject.get(project.id) ?? [];
		const byColumn = {
			intake: [],
			discover: [],
			plan: [],
			implement: [],
			verify: [],
			pr_and_merge: [],
			done: []
		} as Record<SemanticBoardColumn, RunCardView[]>;
		for (const card of cards) {
			byColumn[card.columnId].push(card);
		}
		for (const col of KANBAN_COLUMNS) {
			byColumn[col.id].sort((a, b) => {
				if (a.needsAttention !== b.needsAttention) {
					return a.needsAttention ? -1 : 1;
				}
				return b.run.updated_at_ms - a.run.updated_at_ms;
			});
		}
		return {
			project,
			byColumn,
			totalRuns: cards.length,
			attentionCount: cards.filter((c) => c.needsAttention).length
		};
	});
}

export function countTotalAttention(snapshot: FactorySnapshot): number {
	return snapshot.runs.filter((run) => {
		const pendingGates = snapshot.gates.filter(
			(g) => g.run_id === run.id && g.status === 'pending'
		);
		const runPlans = snapshot.plans
			.filter((p) => p.run_id === run.id)
			.sort((a, b) => b.version - a.version);
		const activePlan = runPlans.find((p) => p.status === 'active') ?? runPlans[0];
		return runNeedsAttention(run, pendingGates, currentPlanPrs(snapshot, run.id, activePlan));
	}).length;
}

export function statusBadgeClasses(status: RunStatus): string {
	switch (status) {
		case 'waiting_for_human':
			return 'bg-ctp-yellow/18 text-ctp-status-yellow border-ctp-yellow/50';
		case 'waiting_for_external':
			return 'bg-ctp-lavender/18 text-ctp-lavender border-ctp-lavender/50';
		case 'paused_for_takeover':
			return 'bg-ctp-mauve/18 text-ctp-status-mauve border-ctp-mauve/50';
		case 'needs_intervention':
			return 'bg-ctp-red/18 text-ctp-status-red border-ctp-red/50';
		case 'running':
			return 'bg-ctp-blue/18 text-ctp-status-blue border-ctp-blue/50';
		case 'completed':
			return 'bg-ctp-green/18 text-ctp-status-green border-ctp-green/50';
		default:
			return 'bg-ctp-surface0 text-ctp-subtext1 border-ctp-surface1';
	}
}

export function formatRunStatus(status: RunStatus): string {
	switch (status) {
		case 'waiting_for_human':
			return 'Waiting for Human';
		case 'waiting_for_external':
			return 'Awaiting External';
		case 'paused_for_takeover':
			return 'Human Takeover';
		case 'needs_intervention':
			return 'Needs Intervention';
		case 'running':
			return 'Running';
		case 'completed':
			return 'Completed';
		case 'queued':
			return 'Queued';
		case 'paused':
			return 'Paused';
		case 'failed':
			return 'Failed';
		case 'cancelled':
			return 'Cancelled';
	}
}

export function formatStageKind(kind: StageKind): string {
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

export function stageKindBadgeClasses(kind: StageKind): string {
	switch (kind) {
		case 'human':
			return 'bg-ctp-yellow/15 text-ctp-status-yellow border-ctp-yellow/45';
		case 'wait':
			return 'bg-ctp-lavender/15 text-ctp-lavender border-ctp-lavender/45';
		case 'change_loop':
			return 'bg-ctp-teal/15 text-ctp-teal border-ctp-teal/45';
		default:
			return 'bg-ctp-surface0 text-ctp-subtext1 border-ctp-surface1';
	}
}

export function formatFeedbackMarkdown(items: FeedbackItem[]): string {
	const lines = ['# Local Feedback Backlog', ''];
	if (items.length === 0) {
		lines.push('_No feedback captured yet._');
		return lines.join('\n') + '\n';
	}
	for (const item of items) {
		lines.push(
			`- **[${item.kind} | ${item.status}]** \`${item.id}\` — ${item.title} (\`route: ${item.route}\`)`
		);
		if (item.notes) {
			lines.push(`  - ${item.notes}`);
		}
	}
	return lines.join('\n') + '\n';
}
