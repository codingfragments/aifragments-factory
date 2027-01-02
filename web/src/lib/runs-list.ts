import { isPrConflicting } from './board';
import { activePlanPrsForRun, buildAttentionInbox } from './attention';
import { buildTaskDisplaySummary, type TaskDisplaySummary } from './task-display';
import type {
	ChangeRepoPr,
	FactorySnapshot,
	Project,
	Requirement,
	Run
} from './generated';

export type RunListStatusFilter = 'all' | 'active' | 'attention' | 'terminal' | 'archived';
export type RunListSortKey = 'attention_first' | 'updated_desc' | 'created_desc' | 'cost_desc';

export interface RunListFilterState {
	query: string;
	projectId: string;
	status: RunListStatusFilter;
	workflowId: string;
	sort: RunListSortKey;
}

export interface RunQuickCopyTargets {
	runId: string;
	branch: string | null;
	worktree: string | null;
	extraBranches: string[];
}

export interface RunListRow {
	run: Run;
	requirement: Requirement | undefined;
	project: Project | undefined;
	projectId: string;
	projectName: string;
	title: string;
	display: TaskDisplaySummary;
	activePlanPrs: ChangeRepoPr[];
	isTerminal: boolean;
	isArchived: boolean;
	needsAttention: boolean;
	attentionPriority: number;
	attentionTone: 'red' | 'mauve' | 'yellow' | null;
	attentionLabel: string | null;
	copyTargets: RunQuickCopyTargets;
	costUsd: number;
	attemptCount: number;
	commentCount: number;
}

export interface RunListStatusCounts {
	all: number;
	active: number;
	attention: number;
	terminal: number;
	archived: number;
}

export function isTerminalRunStatus(status: Run['status']): boolean {
	return status === 'completed' || status === 'failed' || status === 'cancelled';
}

/**
 * Extract canonical 1-click Copy targets (Run ID, primary/extra branches, worktree path)
 * from a Run and its active-Plan PRs (Track 1B PR 2).
 */
export function extractRunQuickCopyTargets(
	run: Run,
	activePlanPrs: ChangeRepoPr[] = []
): RunQuickCopyTargets {
	const branchSet = new Set<string>();
	for (const pr of activePlanPrs) {
		const b = pr.branch?.trim();
		if (b) branchSet.add(b);
	}
	for (const repo of run.workspace.repos ?? []) {
		const b = repo.branch?.trim();
		if (b) branchSet.add(b);
	}
	const branches = [...branchSet];
	const worktree = run.workspace.active_cwd?.trim() || run.workspace.root?.trim() || null;
	return {
		runId: run.id,
		branch: branches[0] ?? null,
		worktree,
		extraBranches: branches.slice(1)
	};
}

export interface WorktreeInspectCommands {
	repoSlug: string;
	branch: string;
	worktreePath: string;
	/** Highlighted primary option: detached temp worktree so manual testing NEVER dirties Factory's worktree. */
	isolatedCheckoutCmd: string;
	/** Cleanup command for the detached temp worktree. */
	cleanupIsolatedCmd: string;
	/** Secondary option: open the Factory-managed worktree directly. */
	directCdCmd: string;
	/** Optional secondary option when a remote `git_url` is configured. */
	remoteCloneCmd: string | null;
}

function shellSingleQuote(value: string): string {
	return `'${value.replace(/'/g, `'\\''`)}'`;
}

/** Deterministic 8-hex FNV-1a digest so multi-repo shared branches & long prefixes never collide. */
function shortStableHash(input: string): string {
	let h = 0x811c9dc5;
	for (let i = 0; i < input.length; i += 1) {
		h ^= input.charCodeAt(i);
		h = Math.imul(h, 0x01000193) >>> 0;
	}
	return h.toString(16).padStart(8, '0');
}

/**
 * Build ready-to-copy shell commands (POSIX & fish compatible!) to manually test a Change/Run
 * during Verify or PR/Merge without dirtying Factory's managed worktree (Item #10 / P1 #4 & #5):
 * - Always runs `git -C` against the ACTUAL managed `worktreePath` (never a potentially stale
 *   legacy `Repository.local_path` when node overrides or mirrors are used!).
 * - Includes both sanitized `repoSlug`, `branch` prefix, AND an 8-hex hash so multi-repo
 *   workspaces sharing a branch or branches sharing a sanitized prefix NEVER collide!
 * - Uses safe non-forced `git worktree remove` for cleanup so uncommitted experiments aren't wiped!
 */
export function buildWorktreeInspectCommands(params: {
	repoSlug: string;
	branch: string;
	worktreePath: string;
	gitUrl?: string | null;
}): WorktreeInspectCommands {
	const safeRepo =
		params.repoSlug
			.replace(/[^A-Za-z0-9._-]+/g, '-')
			.replace(/^-+|-+$/g, '')
			.slice(0, 20) || 'repo';
	const safeBranch =
		params.branch
			.replace(/[^A-Za-z0-9._-]+/g, '-')
			.replace(/^-+|-+$/g, '')
			.slice(0, 28) || 'branch';
	const digest = shortStableHash(`${params.repoSlug}\0${params.branch}\0${params.worktreePath}`);
	const tempDir = `/tmp/inspect-${safeRepo}-${safeBranch}-${digest}`;
	const qWt = shellSingleQuote(params.worktreePath);
	const qTempDir = shellSingleQuote(tempDir);
	const qBranch = shellSingleQuote(params.branch);
	const cleanUrl = params.gitUrl?.trim() || null;

	return {
		repoSlug: params.repoSlug,
		branch: params.branch,
		worktreePath: params.worktreePath,
		isolatedCheckoutCmd: `git -C ${qWt} worktree add --detach ${qTempDir} ${qBranch} && cd ${qTempDir}`,
		cleanupIsolatedCmd: `git -C ${qWt} worktree remove ${qTempDir}`,
		directCdCmd: `cd ${qWt}`,
		remoteCloneCmd: cleanUrl
			? `git clone --branch ${qBranch} --single-branch ${shellSingleQuote(cleanUrl)} ${qTempDir} && cd ${qTempDir}`
			: null
	};
}

/**
 * Build enriched, scannable rows for the dedicated `/runs` task list view.
 * Uses the exact same active-Plan PR and attention priority rules as the Board & Attention Inbox.
 */
export function buildRunListRows(snapshot: FactorySnapshot): RunListRow[] {
	const reqById = new Map(snapshot.requirements.map((r) => [r.id, r]));
	const projById = new Map(snapshot.projects.map((p) => [p.id, p]));
	const summaryByRunId = new Map(
		(snapshot.telemetry_summaries ?? []).map((s) => [s.run_id, s])
	);
	const inboxByRunId = new Map(
		buildAttentionInbox(snapshot).map((item) => [item.runId, item])
	);

	const attemptsByRun = new Map<string, FactorySnapshot['stage_attempts']>();
	for (const att of snapshot.stage_attempts) {
		const list = attemptsByRun.get(att.run_id) ?? [];
		list.push(att);
		attemptsByRun.set(att.run_id, list);
	}
	for (const list of attemptsByRun.values()) {
		list.sort((a, b) => a.started_at_ms - b.started_at_ms);
	}

	const commentsCountByRun = new Map<string, number>();
	for (const c of snapshot.run_comments ?? []) {
		commentsCountByRun.set(c.run_id, (commentsCountByRun.get(c.run_id) ?? 0) + 1);
	}

	const plansByRun = new Map<string, NonNullable<FactorySnapshot['plans']>>();
	for (const p of snapshot.plans ?? []) {
		const list = plansByRun.get(p.run_id) ?? [];
		list.push(p);
		plansByRun.set(p.run_id, list);
	}

	const changesByRun = new Map<string, NonNullable<FactorySnapshot['changes']>>();
	for (const c of snapshot.changes ?? []) {
		const list = changesByRun.get(c.run_id) ?? [];
		list.push(c);
		changesByRun.set(c.run_id, list);
	}

	const pendingGatesByRun = new Map<string, FactorySnapshot['gates']>();
	for (const g of snapshot.gates) {
		if (g.status !== 'pending') continue;
		const list = pendingGatesByRun.get(g.run_id) ?? [];
		list.push(g);
		pendingGatesByRun.set(g.run_id, list);
	}

	return snapshot.runs.map((run) => {
		const requirement = reqById.get(run.requirement_id);
		const project = requirement ? projById.get(requirement.project_id) : undefined;
		const runPlans = [...(plansByRun.get(run.id) ?? [])].sort((a, b) => b.version - a.version);
		const activePlan = runPlans.find((p) => p.status === 'active') ?? runPlans[0];
		const activeChanges = (changesByRun.get(run.id) ?? []).filter(
			(c) => !activePlan || c.plan_id === activePlan.id
		);
		const activePlanPrs = activePlanPrsForRun(snapshot, run.id);
		const hasConflict = activePlanPrs.some(isPrConflicting);
		const attempts = attemptsByRun.get(run.id) ?? [];
		const pendingGates = pendingGatesByRun.get(run.id) ?? [];

		const display = buildTaskDisplaySummary({
			run,
			requirement,
			activePlan,
			changes: activeChanges,
			attempts,
			pendingGates,
			personas: snapshot.personas,
			hasConflict
		});

		const isTerminal = isTerminalRunStatus(run.status);
		const isArchived = run.archived_at_ms != null || requirement?.status === 'archived';
		const inboxItem = inboxByRunId.get(run.id);

		return {
			run,
			requirement,
			project,
			projectId: project?.id ?? requirement?.project_id ?? '',
			projectName: project?.name ?? 'Unknown project',
			title: requirement?.title ?? run.id,
			display,
			activePlanPrs,
			isTerminal,
			isArchived,
			needsAttention: Boolean(inboxItem),
			attentionPriority: inboxItem?.priority ?? 99,
			attentionTone: inboxItem?.tone ?? null,
			attentionLabel: inboxItem?.reasonLabel ?? null,
			copyTargets: extractRunQuickCopyTargets(run, activePlanPrs),
			costUsd: summaryByRunId.get(run.id)?.total_cost_usd ?? 0,
			attemptCount: attempts.length,
			commentCount: commentsCountByRun.get(run.id) ?? 0
		};
	});
}

function matchesSearchQuery(row: RunListRow, rawQuery: string): boolean {
	const q = rawQuery.trim().toLowerCase();
	if (!q) return true;
	const haystack: string[] = [
		row.title,
		row.run.id,
		row.run.workflow_id,
		row.run.harness_id,
		row.run.node_id,
		row.run.current_stage,
		row.display.stageDisplay,
		row.projectName,
		row.requirement?.slug ?? '',
		row.requirement?.description ?? '',
		row.copyTargets.branch ?? '',
		...row.copyTargets.extraBranches,
		row.copyTargets.worktree ?? '',
		...row.activePlanPrs.flatMap((pr) => [
			pr.repo_slug,
			pr.branch,
			pr.pr_number ? `#${pr.pr_number}` : ''
		])
	];
	return haystack.some((part) => part.toLowerCase().includes(q));
}

function matchesNonStatusFilters(
	row: RunListRow,
	filter: Pick<RunListFilterState, 'projectId' | 'workflowId' | 'query'>
): boolean {
	if (filter.projectId && filter.projectId !== 'all' && row.projectId !== filter.projectId) {
		return false;
	}
	if (
		filter.workflowId &&
		filter.workflowId !== 'all' &&
		row.run.workflow_id !== filter.workflowId
	) {
		return false;
	}
	return matchesSearchQuery(row, filter.query);
}

function matchesStatusBucket(row: RunListRow, status: RunListStatusFilter): boolean {
	switch (status) {
		case 'all':
			return !row.isArchived;
		case 'active':
			return !row.isTerminal && !row.isArchived;
		case 'attention':
			return row.needsAttention && !row.isArchived;
		case 'terminal':
			return row.isTerminal && !row.isArchived;
		case 'archived':
			return row.isArchived;
	}
}

export function countRunListStatusBuckets(
	rows: RunListRow[],
	filter: Pick<RunListFilterState, 'projectId' | 'workflowId' | 'query'>
): RunListStatusCounts {
	const counts: RunListStatusCounts = {
		all: 0,
		active: 0,
		attention: 0,
		terminal: 0,
		archived: 0
	};
	for (const row of rows) {
		if (!matchesNonStatusFilters(row, filter)) continue;
		if (row.isArchived) {
			counts.archived += 1;
			continue;
		}
		counts.all += 1;
		if (row.isTerminal) {
			counts.terminal += 1;
		} else {
			counts.active += 1;
		}
		if (row.needsAttention) {
			counts.attention += 1;
		}
	}
	return counts;
}

export function filterAndSortRunRows(
	rows: RunListRow[],
	filter: RunListFilterState
): RunListRow[] {
	const filtered = rows.filter(
		(row) => matchesNonStatusFilters(row, filter) && matchesStatusBucket(row, filter.status)
	);

	return filtered.sort((a, b) => {
		switch (filter.sort) {
			case 'attention_first': {
				if (a.attentionPriority !== b.attentionPriority) {
					return a.attentionPriority - b.attentionPriority;
				}
				if (a.isTerminal !== b.isTerminal) {
					return a.isTerminal ? 1 : -1;
				}
				return b.run.updated_at_ms - a.run.updated_at_ms;
			}
			case 'updated_desc':
				return b.run.updated_at_ms - a.run.updated_at_ms;
			case 'created_desc':
				return b.run.created_at_ms - a.run.created_at_ms;
			case 'cost_desc':
				if (b.costUsd !== a.costUsd) return b.costUsd - a.costUsd;
				return b.run.updated_at_ms - a.run.updated_at_ms;
		}
	});
}
