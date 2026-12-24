import { runNeedsAttention } from './board';
import type { ChangeRepoPr, FactorySnapshot, Run } from './generated';
import { formatFriendlyStageName } from './task-display';

export interface AttentionInboxItem {
	runId: string;
	projectId: string | null;
	projectName: string;
	title: string;
	stageLabel: string;
	reasonLabel: string;
	tone: 'red' | 'mauve' | 'yellow';
	priority: number;
	updatedAtMs: number;
	drawerHref: string;
	fullHref: string;
}

export interface SidebarRunItem {
	runId: string;
	title: string;
	projectName: string;
	status: Run['status'];
	stageLabel: string;
	needsAttention: boolean;
	attentionTone: 'red' | 'mauve' | 'yellow' | null;
	updatedAtMs: number;
}

function isTerminalStatus(status: Run['status']): boolean {
	return status === 'completed' || status === 'failed' || status === 'cancelled';
}

/**
 * Mirror `board.ts`'s active-plan PR selection so superseded-plan PR conflicts never surface as
 * stale current attention in the sidebar or Attention Inbox (Track 1B P1 #5).
 */
export function activePlanPrsForRun(snapshot: FactorySnapshot, runId: string): ChangeRepoPr[] {
	const runPlans = snapshot.plans
		.filter((p) => p.run_id === runId)
		.sort((a, b) => b.version - a.version);
	const activePlan = runPlans.find((p) => p.status === 'active') ?? runPlans[0];
	return activePlan
		? snapshot.change_repo_prs.filter((p) => p.run_id === runId && p.plan_id === activePlan.id)
		: snapshot.change_repo_prs.filter((p) => p.run_id === runId);
}

/**
 * Build the prioritized Attention Inbox list for the sidebar jump-list (`#30` / Track 1B).
 * Includes every non-terminal, non-archived Run requiring operator action (NeedsIntervention,
 * Human Takeover, pending Gate, or active-plan stacked PR restack conflict), sorted by severity
 * then recency.
 */
export function buildAttentionInbox(snapshot: FactorySnapshot): AttentionInboxItem[] {
	const reqById = new Map(snapshot.requirements.map((r) => [r.id, r]));
	const projById = new Map(snapshot.projects.map((p) => [p.id, p]));
	const items: AttentionInboxItem[] = [];

	for (const run of snapshot.runs) {
		if (isTerminalStatus(run.status) || run.archived_at_ms != null) continue;
		const req = reqById.get(run.requirement_id);
		if (req?.status === 'archived') continue;
		const proj = req ? projById.get(req.project_id) : undefined;
		const pendingGates = snapshot.gates.filter(
			(g) => g.run_id === run.id && g.status === 'pending'
		);
		const runPrs = activePlanPrsForRun(snapshot, run.id);
		const hasConflict = runPrs.some((p) => p.restack_state === 'conflict');
		if (!runNeedsAttention(run, pendingGates, runPrs)) continue;

		const latestAttempt = snapshot.stage_attempts
			.filter((a) => a.run_id === run.id)
			.sort((a, b) => b.started_at_ms - a.started_at_ms)[0];
		const stageLabel = formatFriendlyStageName(
			latestAttempt?.stage_id ?? run.current_stage,
			latestAttempt?.stage_label
		);

		let reasonLabel = 'Needs attention';
		let tone: 'red' | 'mauve' | 'yellow' = 'yellow';
		let priority = 3;

		if (run.status === 'needs_intervention') {
			reasonLabel = run.intervention_reason?.trim()
				? `Intervention: ${run.intervention_reason.trim().slice(0, 72)}`
				: 'Needs intervention';
			tone = 'red';
			priority = 0;
		} else if (run.status === 'paused_for_takeover') {
			reasonLabel = 'Human Takeover active';
			tone = 'mauve';
			priority = 1;
		} else if (hasConflict) {
			reasonLabel = 'Stacked PR restack conflict';
			tone = 'red';
			priority = 1;
		} else if (pendingGates.length > 0) {
			const g = pendingGates[0];
			const gLabel =
				g.gate_type === 'ask'
					? 'Questions waiting'
					: g.gate_type === 'brief'
						? 'Briefing review'
						: g.gate_type === 'grill'
							? 'Grill confirmation'
							: g.gate_type === 'harness_selection'
								? 'Harness selection required'
								: 'Human sign-off required';
			reasonLabel =
				pendingGates.length > 1 ? `${gLabel} (+${pendingGates.length - 1})` : gLabel;
			tone = 'yellow';
			priority = 2;
		}

		items.push({
			runId: run.id,
			projectId: proj?.id ?? null,
			projectName: proj?.name ?? 'Unassigned',
			title: req?.title ?? run.id,
			stageLabel,
			reasonLabel,
			tone,
			priority,
			updatedAtMs: run.updated_at_ms,
			drawerHref: `/?run=${encodeURIComponent(run.id)}`,
			fullHref: `/runs/${encodeURIComponent(run.id)}`
		});
	}

	return items.sort((a, b) => a.priority - b.priority || b.updatedAtMs - a.updatedAtMs);
}

/**
 * Build the Level 2 Active Runs list shown in the left navigation sidebar (`#30`).
 */
export function buildSidebarActiveRuns(
	snapshot: FactorySnapshot,
	limit = Number.POSITIVE_INFINITY
): SidebarRunItem[] {
	const reqById = new Map(snapshot.requirements.map((r) => [r.id, r]));
	const projById = new Map(snapshot.projects.map((p) => [p.id, p]));
	const out: SidebarRunItem[] = [];

	for (const run of snapshot.runs) {
		if (isTerminalStatus(run.status) || run.archived_at_ms != null) continue;
		const req = reqById.get(run.requirement_id);
		if (req?.status === 'archived') continue;
		const proj = req ? projById.get(req.project_id) : undefined;
		const pendingGates = snapshot.gates.filter(
			(g) => g.run_id === run.id && g.status === 'pending'
		);
		const runPrs = activePlanPrsForRun(snapshot, run.id);
		const needsAttention = runNeedsAttention(run, pendingGates, runPrs);
		const hasConflict = runPrs.some((p) => p.restack_state === 'conflict');
		const attentionTone: 'red' | 'mauve' | 'yellow' | null = !needsAttention
			? null
			: run.status === 'needs_intervention' || hasConflict
				? 'red'
				: run.status === 'paused_for_takeover'
					? 'mauve'
					: 'yellow';

		const latestAttempt = snapshot.stage_attempts
			.filter((a) => a.run_id === run.id)
			.sort((a, b) => b.started_at_ms - a.started_at_ms)[0];

		out.push({
			runId: run.id,
			title: req?.title ?? run.id,
			projectName: proj?.name ?? 'Unassigned',
			status: run.status,
			stageLabel: formatFriendlyStageName(
				latestAttempt?.stage_id ?? run.current_stage,
				latestAttempt?.stage_label
			),
			needsAttention,
			attentionTone,
			updatedAtMs: run.updated_at_ms
		});
	}

	out.sort((a, b) => {
		if (a.needsAttention !== b.needsAttention) return a.needsAttention ? -1 : 1;
		return b.updatedAtMs - a.updatedAtMs;
	});

	return Number.isFinite(limit) ? out.slice(0, Math.max(0, limit)) : out;
}
