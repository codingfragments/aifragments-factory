import type {
	FactorySnapshot,
	FeedbackItem,
	GateRecord,
	Project,
	Requirement,
	Run,
	RunStatus,
	StageAttempt
} from './generated';

export interface KanbanColumn {
	id: string;
	label: string;
}

export const KANBAN_COLUMNS: KanbanColumn[] = [
	{ id: 'discover', label: 'Discover' },
	{ id: 'plan', label: 'Plan' },
	{ id: 'implement', label: 'Implement' },
	{ id: 'test', label: 'Test' },
	{ id: 'review', label: 'Review / Arch / Docs' },
	{ id: 'pr_deploy', label: 'PR / Deploy' },
	{ id: 'done', label: 'Done' }
];

export interface RunCardView {
	run: Run;
	requirement: Requirement | undefined;
	project: Project | undefined;
	latestAttempt: StageAttempt | undefined;
	pendingGates: GateRecord[];
	columnId: string;
	needsAttention: boolean;
}

export interface ProjectSwimlane {
	project: Project;
	byColumn: Record<string, RunCardView[]>;
	totalRuns: number;
	attentionCount: number;
}

export function resolveRunColumn(run: Run): string {
	if (run.status === 'completed') {
		return 'done';
	}
	const known = KANBAN_COLUMNS.some((c) => c.id === run.current_stage);
	return known ? run.current_stage : 'discover';
}

export function isAttentionStatus(status: RunStatus): boolean {
	return (
		status === 'waiting_for_human' ||
		status === 'paused_for_takeover' ||
		status === 'needs_intervention'
	);
}

export function buildProjectSwimlanes(snapshot: FactorySnapshot): ProjectSwimlane[] {
	const reqById = new Map(snapshot.requirements.map((r) => [r.id, r]));
	const projById = new Map(snapshot.projects.map((p) => [p.id, p]));

	const cardsByProject = new Map<string, RunCardView[]>();
	for (const run of snapshot.runs) {
		const requirement = reqById.get(run.requirement_id);
		const project = requirement ? projById.get(requirement.project_id) : undefined;
		const attempts = snapshot.stage_attempts
			.filter((a) => a.run_id === run.id)
			.sort((a, b) => b.started_at_ms - a.started_at_ms);
		const pendingGates = snapshot.gates.filter(
			(g) => g.run_id === run.id && g.status === 'pending'
		);
		const card: RunCardView = {
			run,
			requirement,
			project,
			latestAttempt: attempts[0],
			pendingGates,
			columnId: resolveRunColumn(run),
			needsAttention: isAttentionStatus(run.status) || pendingGates.length > 0
		};
		const pid = project?.id ?? 'unassigned';
		const list = cardsByProject.get(pid) ?? [];
		list.push(card);
		cardsByProject.set(pid, list);
	}

	return snapshot.projects.map((project) => {
		const cards = cardsByProject.get(project.id) ?? [];
		const byColumn: Record<string, RunCardView[]> = {};
		for (const col of KANBAN_COLUMNS) {
			byColumn[col.id] = [];
		}
		for (const card of cards) {
			byColumn[card.columnId].push(card);
		}
		// Sort cards needing attention first in every column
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
	return snapshot.runs.filter(
		(run) =>
			isAttentionStatus(run.status) ||
			snapshot.gates.some((g) => g.run_id === run.id && g.status === 'pending')
	).length;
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

export function formatFeedbackMarkdown(items: FeedbackItem[]): string {
	const lines = ['# Local Feedback Backlog', ''];
	if (items.length === 0) {
		lines.push('_No feedback captured yet._');
		return lines.join('\n') + '\n';
	}
	for (const item of items) {
		lines.push(`- **[${item.kind} | ${item.status}]** \`${item.id}\` — ${item.title} (\`route: ${item.route}\`)`);
		if (item.notes) {
			lines.push(`  - ${item.notes}`);
		}
	}
	return lines.join('\n') + '\n';
}
