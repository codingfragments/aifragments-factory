import { isPrConflicting } from './board';
import { CONTROLLER_RECOVER_STAGE_ID, isLiveAttemptStatus } from './dag';
import type {
	ChangePrState,
	ChangeRepoPr,
	ChangeStatus,
	FactorySnapshot,
	RepoApprovalPolicy,
	Repository,
	RunStatus
} from './generated';

export function canAcceptExternalMergeIntervention(snapshot: FactorySnapshot, runId: string): boolean {
	return findExternalMergeInterventionTarget(snapshot, runId) !== undefined;
}

// The sensor's parent_state is historical. Require the entire current lineage to
// be merged in this repository, even when the original wait reported Some(Open).
function mergedStackDepth(pr: ChangeRepoPr, rows: ChangeRepoPr[]): number | undefined {
	const seen = new Set<string>();
	let parentId = pr.parent_change_id;
	while (parentId !== null) {
		if (seen.has(parentId)) return undefined;
		seen.add(parentId);
		const parent = rows.find((p) => p.change_id === parentId && p.repo_id === pr.repo_id);
		if (parent?.state !== 'merged') return undefined;
		parentId = parent.parent_change_id;
	}
	return seen.size;
}

function canRecoverExternalHead(pr: ChangeRepoPr): boolean {
	if (pr.state === 'merged' || pr.state === 'closed_without_merge' ||
		!pr.expected_head_sha?.trim() || !pr.remote_head_sha?.trim()) return false;
	switch (pr.restack_state) {
		case 'idle': return pr.parent_change_id !== null || pr.expected_head_sha !== pr.remote_head_sha;
		case 'pending': return pr.parent_change_id !== null;
		case 'pushed_pending_retarget': return true;
		default: return false;
	}
}

/** Mirror the daemon's (depth, start time, attempt id) selection. It rechecks live state. */
export function findExternalMergeInterventionTarget(
	snapshot: FactorySnapshot, runId: string
): ChangeRepoPr | undefined {
	const run = snapshot.runs.find((r) => r.id === runId);
	if (run?.status !== 'needs_intervention') return undefined;
	const changes = snapshot.changes.filter((c) => c.run_id === runId);
	const attempts = snapshot.stage_attempts.filter((a) => a.run_id === runId);
	if (
		changes.some((c) => c.status === 'paused_for_takeover') ||
		attempts.some((a) => a.status === 'paused_for_takeover')
	) return undefined;

	// Only the latest non-controller attempt in each scope can be stuck.
	const latest = new Map<string | null, (typeof attempts)[number]>();
	for (const attempt of attempts) {
		if (attempt.stage_id === CONTROLLER_RECOVER_STAGE_ID) continue;
		const previous = latest.get(attempt.change_id);
		if (!previous || previous.started_at_ms <= attempt.started_at_ms) {
			latest.set(attempt.change_id, attempt);
		}
	}
	// Offside diagnoses never replace the wait. Only block their own scope while
	// live or when the current failure still has an unresolved controller.
	const blocked = new Set<string | null>();
	for (const controller of attempts) {
		if (controller.stage_id !== CONTROLLER_RECOVER_STAGE_ID) continue;
		const current = latest.get(controller.change_id);
		if (
			isLiveAttemptStatus(controller.status) ||
			(controller.parent_attempt_id === current?.id &&
				(controller.status === 'failed' ||
					(controller.status === 'needs_intervention' && controller.ended_at_ms === null)))
		) blocked.add(controller.change_id);
	}
	const plan = snapshot.plans.find((p) => p.run_id === runId && p.status === 'active');
	if (!plan) return undefined;
	const rows = snapshot.change_repo_prs.filter((p) => p.run_id === runId && p.plan_id === plan.id);
	const eligible = [];
	for (const wait of latest.values()) {
		const reason = wait.intervention_reason;
		if (wait.status !== 'needs_intervention' || wait.stage_kind !== 'wait' ||
			blocked.has(wait.change_id) || !reason) continue;
		const change = changes.find((c) => c.id === wait.change_id && c.plan_id === plan.id);
		if (change?.status !== 'needs_intervention') continue;
		const matches = rows.filter((p) =>
			p.change_id === change.id && change.target_repos.includes(p.repo_id) &&
			p.pr_number !== null && reason.startsWith(`PR #${p.pr_number} for repo \`${p.repo_slug}\` merged into `)
		);
		if (matches.length !== 1) continue;
		const pr = matches[0];
		const branch = snapshot.repositories.find((r) => r.id === pr.repo_id)?.default_branch;
		if (!canRecoverExternalHead(pr) || !branch ||
			!reason.includes(`merged into \`${branch}\` (`) ||
			!reason.endsWith(`live_head=\`${pr.remote_head_sha}\`, approved_green=true)`)) continue;
		const depth = mergedStackDepth(pr, rows);
		if (depth !== undefined) eligible.push({ pr, depth, wait });
	}
	eligible.sort((a, b) => a.depth - b.depth || a.wait.started_at_ms - b.wait.started_at_ms ||
		(a.wait.id < b.wait.id ? -1 : a.wait.id > b.wait.id ? 1 : 0));
	return eligible[0]?.pr;
}

export type PrStatusBucket = 'all' | 'open' | 'attention' | 'merged' | 'closed';

export interface PrFilterState {
	projectId: string;
	bucket: PrStatusBucket;
	query: string;
	includeSuperseded: boolean;
	includeHidden?: boolean;
}

export interface PrRegistryRow {
	pr: ChangeRepoPr;
	projectId: string;
	projectName: string;
	runTitle: string;
	runStatus: RunStatus;
	changeTitle: string;
	changeSlug: string;
	changeStatus: ChangeStatus;
	planVersion: number;
	isActivePlan: boolean;
	repo: Repository | undefined;
	repoApprovalPolicy: RepoApprovalPolicy;
	parentPrId: string | null;
	parentPrNumber: number | null;
	parentPrState: ChangePrState | null;
	stackDepth: number;
	/** Head SHA used for head-SHA-pinned Active Merge (`expected_head_sha ?? remote_head_sha`). */
	mergeHeadSha: string | null;
	canActiveMerge: boolean;
	activeMergeBlockedReason: string | null;
}

export interface PrProjectGroup {
	projectId: string;
	projectName: string;
	openCount: number;
	mergedCount: number;
	rows: PrRegistryRow[];
}

export interface PrBucketCounts {
	all: number;
	open: number;
	attention: number;
	merged: number;
	closed: number;
}

export function isPrPluginActiveInSnapshot(snapshot: FactorySnapshot): boolean {
	return (snapshot.plugins ?? []).some(
		(p) =>
			!p.builtin &&
			p.status === 'active' &&
			(p.capabilities.includes('pr.poll') || p.capabilities.includes('pr.merge'))
	);
}

export function countOpenActivePlanPrs(snapshot: FactorySnapshot): number {
	const rows = buildPrRegistryRows(snapshot);
	return rows.filter(
		(r) =>
			r.isActivePlan &&
			!r.pr.hidden_at_ms &&
			r.pr.state !== 'merged' &&
			r.pr.state !== 'closed_without_merge'
	).length;
}

/**
 * Build vendor-neutral PR Registry rows from a live `FactorySnapshot` (#32 / Track 2A),
 * resolving active-Plan status, stacked parent→child linkage & depth, and exact Active Merge
 * readiness or blocker reasons.
 */
export function buildPrRegistryRows(snapshot: FactorySnapshot): PrRegistryRow[] {
	const projById = new Map(snapshot.projects.map((p) => [p.id, p]));
	const repoById = new Map(snapshot.repositories.map((r) => [r.id, r]));
	const reqById = new Map(snapshot.requirements.map((r) => [r.id, r]));
	const runById = new Map(snapshot.runs.map((r) => [r.id, r]));
	const planById = new Map((snapshot.plans ?? []).map((p) => [p.id, p]));
	const changeById = new Map((snapshot.changes ?? []).map((c) => [c.id, c]));

	const activePlanIdByRun = new Map<string, string>();
	for (const run of snapshot.runs) {
		const runPlans = (snapshot.plans ?? [])
			.filter((p) => p.run_id === run.id && p.status === 'active')
			.sort((a, b) => b.version - a.version);
		if (runPlans[0]) activePlanIdByRun.set(run.id, runPlans[0].id);
	}

	const allPrs = snapshot.change_repo_prs ?? [];
	const prPluginActive = isPrPluginActiveInSnapshot(snapshot);

	const pausedRunIds = new Set(
		snapshot.runs.filter((r) => r.status === 'paused_for_takeover').map((r) => r.id)
	);
	const pausedChangeIds = new Set(
		(snapshot.changes ?? [])
			.filter((c) => c.status === 'paused_for_takeover')
			.map((c) => c.id)
	);
	for (const att of snapshot.stage_attempts) {
		if (att.status === 'paused_for_takeover') {
			if (att.change_id) pausedChangeIds.add(att.change_id);
			else pausedRunIds.add(att.run_id);
		}
	}

	const attemptsById = new Map(snapshot.stage_attempts.map((a) => [a.id, a]));
	const pendingGateRunIds = new Set<string>();
	const pendingGateChangeIds = new Set<string>();
	for (const g of snapshot.gates) {
		if (g.status !== 'pending') continue;
		const att = attemptsById.get(g.attempt_id);
		if (!att || !att.change_id) pendingGateRunIds.add(g.run_id);
		else pendingGateChangeIds.add(att.change_id);
	}

	// P1 #6: Require a live pending, unconsumed `ExternalWait` owned by a `WaitingForExternal` wait attempt!
	const latestWaitStartByChange = new Map<string, number>();
	const changesWithPendingWait = new Set<string>();
	for (const w of snapshot.external_waits ?? []) {
		if (w.status !== 'pending' || w.consumed_at_ms != null) continue;
		const att = attemptsById.get(w.attempt_id);
		if (
			att &&
			att.change_id &&
			att.stage_kind === 'wait' &&
			att.status === 'waiting_for_external'
		) {
			changesWithPendingWait.add(att.change_id);
			const prev = latestWaitStartByChange.get(att.change_id) ?? 0;
			if (att.started_at_ms > prev) latestWaitStartByChange.set(att.change_id, att.started_at_ms);
		}
	}

	// P1 #4: Ignore historical recovered/consumed `needs_intervention` attempts that ended before
	// (or started earlier than) the current active wait attempt!
	const activeNonWaitChangeIds = new Set<string>();
	for (const att of snapshot.stage_attempts) {
		if (!att.change_id || att.stage_kind === 'wait') continue;
		const isLiveNonWait =
			att.status === 'queued' ||
			att.status === 'running' ||
			att.status === 'waiting_for_human' ||
			att.status === 'paused_for_takeover';
		const waitStart = latestWaitStartByChange.get(att.change_id);
		const isUnrecoveredIntervention =
			att.status === 'needs_intervention' &&
			(waitStart === undefined || att.started_at_ms > waitStart);
		if (isLiveNonWait || isUnrecoveredIntervention) {
			activeNonWaitChangeIds.add(att.change_id);
		}
	}

	const findParentPr = (pr: ChangeRepoPr): ChangeRepoPr | undefined => {
		if (!pr.parent_change_id) return undefined;
		return allPrs.find(
			(other) =>
				other.plan_id === pr.plan_id &&
				other.change_id === pr.parent_change_id &&
				other.repo_id === pr.repo_id
		);
	};

	const computeDepth = (pr: ChangeRepoPr): number => {
		let depth = 0;
		let cur: ChangeRepoPr | undefined = pr;
		const seen = new Set<string>([pr.id]);
		while (cur && depth < 16) {
			const parent = findParentPr(cur);
			if (!parent || seen.has(parent.id)) break;
			seen.add(parent.id);
			depth += 1;
			cur = parent;
		}
		return depth;
	};

	return allPrs.map((pr) => {
		const run = runById.get(pr.run_id);
		const req = run ? reqById.get(run.requirement_id) : undefined;
		const proj = req ? projById.get(req.project_id) : undefined;
		const repo = repoById.get(pr.repo_id);
		const plan = planById.get(pr.plan_id);
		const change = changeById.get(pr.change_id);
		const isActivePlan = activePlanIdByRun.get(pr.run_id) === pr.plan_id;
		const parentPr = findParentPr(pr);
		// P1 #5: Strictly use Factory-authorized `expected_head_sha` (NEVER falling back to unverified `remote_head_sha`)!
		const mergeHeadSha = pr.expected_head_sha?.trim() || null;
		const headDrifted =
			Boolean(mergeHeadSha) &&
			Boolean(pr.remote_head_sha?.trim()) &&
			pr.remote_head_sha!.trim() !== mergeHeadSha;
		const runStatus: RunStatus = run?.status ?? 'cancelled';
		const changeStatus: ChangeStatus = change?.status ?? 'queued';
		const isRunBlocked =
			runStatus === 'completed' ||
			runStatus === 'failed' ||
			runStatus === 'cancelled' ||
			runStatus === 'needs_intervention' ||
			runStatus === 'paused';

		let blockedReason: string | null = null;
		if (pr.delivery_mode && pr.delivery_mode !== 'remote_pr') {
			blockedReason =
				pr.delivery_mode === 'local_merge'
					? 'Delivered via local git merge (no remote PR)'
					: 'Delivered as local branch (no remote PR)';
		} else if (!isActivePlan) {
			blockedReason = 'Belongs to a superseded plan';
		} else if (pr.state === 'merged') {
			blockedReason = 'Already merged';
		} else if (pr.state === 'closed_without_merge') {
			blockedReason = 'Closed without merge';
		} else if (pr.pr_number == null) {
			blockedReason = 'Draft — PR not opened on remote yet';
		} else if (!prPluginActive) {
			blockedReason = 'No active PR plugin (--pr-plugin) configured on daemon';
		} else if (isRunBlocked) {
			blockedReason = `Run is ${runStatus}`;
		} else if (pausedRunIds.has(pr.run_id) || pausedChangeIds.has(pr.change_id)) {
			blockedReason = 'Blocked by active Human Takeover (hand back first)';
		} else if (changeStatus !== 'waiting_for_external') {
			blockedReason = `Change is currently ${changeStatus} (must be in PR review wait)`;
		} else if (!changesWithPendingWait.has(pr.change_id)) {
			blockedReason = 'No pending unconsumed PR review wait is active for this Change';
		} else if (pendingGateRunIds.has(pr.run_id) || pendingGateChangeIds.has(pr.change_id)) {
			blockedReason = 'Blocked by a pending human gate';
		} else if (activeNonWaitChangeIds.has(pr.change_id)) {
			blockedReason = 'An active stage attempt is still in flight for this Change';
		} else if (isPrConflicting(pr)) {
			blockedReason = 'Merge conflict with the base branch';
		} else if (pr.restack_state !== 'idle') {
			blockedReason = `Waiting for restack (${pr.restack_state})`;
		} else if (pr.parent_change_id && parentPr?.state !== 'merged') {
			const parentLabel = parentPr?.pr_number ? `PR #${parentPr.pr_number}` : 'parent PR';
			blockedReason = `Stacked child — merge ${parentLabel} first`;
		} else if (repo && pr.base_branch !== repo.default_branch) {
			blockedReason = `Base branch is ${pr.base_branch} (expected ${repo.default_branch})`;
		} else if (!mergeHeadSha) {
			blockedReason = 'Missing Factory expected_head_sha — cannot pin merge safely';
		} else if (headDrifted) {
			blockedReason = 'Remote head SHA drifted from Factory expected head — verify new commits first';
		} else if (pr.state === 'changes_requested') {
			blockedReason = 'Blocked by CHANGES_REQUESTED review';
		} else if (pr.state === 'checks_failed') {
			blockedReason = 'Blocked by failing CI checks';
		} else if (
			pr.checks_summary &&
			(pr.checks_summary.failed > 0 || pr.checks_summary.pending > 0)
		) {
			blockedReason =
				pr.checks_summary.failed > 0
					? `${pr.checks_summary.failed} CI check(s) failing`
					: `${pr.checks_summary.pending} CI check(s) still pending`;
		}

		return {
			pr,
			projectId: proj?.id ?? req?.project_id ?? 'unknown',
			projectName: proj?.name ?? 'Unknown Project',
			runTitle: req?.title ?? pr.run_id,
			runStatus,
			changeTitle: change?.title ?? pr.change_id,
			changeSlug: change?.slug ?? pr.change_id,
			changeStatus,
			planVersion: plan?.version ?? 1,
			isActivePlan,
			repo,
			repoApprovalPolicy: repo?.approval_policy ?? 'allow_green_without_review_rule',
			parentPrId: parentPr?.id ?? null,
			parentPrNumber: parentPr?.pr_number ?? null,
			parentPrState: parentPr?.state ?? null,
			stackDepth: computeDepth(pr),
			mergeHeadSha,
			canActiveMerge: blockedReason === null,
			activeMergeBlockedReason: blockedReason
		};
	});
}

function matchesPrBucket(row: PrRegistryRow, bucket: PrStatusBucket): boolean {
	switch (bucket) {
		case 'all':
			return true;
		case 'open':
			return row.pr.state !== 'merged' && row.pr.state !== 'closed_without_merge';
		case 'attention':
			return (
				row.pr.state === 'checks_failed' ||
				row.pr.state === 'changes_requested' ||
				(row.isActivePlan && isPrConflicting(row.pr)) ||
				Boolean(row.pr.last_poll_error)
			);
		case 'merged':
			return row.pr.state === 'merged';
		case 'closed':
			return row.pr.state === 'closed_without_merge';
	}
}

function matchesPrSearch(row: PrRegistryRow, rawQuery: string): boolean {
	const q = rawQuery.trim().toLowerCase();
	if (!q) return true;
	const parts = [
		row.projectName,
		row.runTitle,
		row.changeTitle,
		row.changeSlug,
		row.pr.id,
		row.pr.repo_slug,
		row.pr.branch,
		row.pr.base_branch,
		row.pr.pr_title ?? '',
		row.pr.pr_number != null ? `#${row.pr.pr_number}` : '',
		row.pr.state
	];
	return parts.some((p) => p.toLowerCase().includes(q));
}

function matchesNonBucketPrFilters(
	row: PrRegistryRow,
	filter: Pick<PrFilterState, 'projectId' | 'query' | 'includeSuperseded' | 'includeHidden'>
): boolean {
	if (!filter.includeHidden && row.pr.hidden_at_ms != null) return false;
	if (!filter.includeSuperseded && !row.isActivePlan) return false;
	if (filter.projectId && filter.projectId !== 'all' && row.projectId !== filter.projectId) {
		return false;
	}
	return matchesPrSearch(row, filter.query);
}

export function countPrBuckets(
	rows: PrRegistryRow[],
	filter: Pick<PrFilterState, 'projectId' | 'query' | 'includeSuperseded' | 'includeHidden'>
): PrBucketCounts {
	const counts: PrBucketCounts = { all: 0, open: 0, attention: 0, merged: 0, closed: 0 };
	for (const row of rows) {
		if (!matchesNonBucketPrFilters(row, filter)) continue;
		counts.all += 1;
		if (matchesPrBucket(row, 'open')) counts.open += 1;
		if (matchesPrBucket(row, 'attention')) counts.attention += 1;
		if (matchesPrBucket(row, 'merged')) counts.merged += 1;
		if (matchesPrBucket(row, 'closed')) counts.closed += 1;
	}
	return counts;
}

export function filterPrRows(rows: PrRegistryRow[], filter: PrFilterState): PrRegistryRow[] {
	return rows.filter(
		(row) => matchesNonBucketPrFilters(row, filter) && matchesPrBucket(row, filter.bucket)
	);
}

/**
 * Group filtered PR rows by Project, ordering stacked chains parent → child within each Plan & Repo.
 */
export function groupPrRowsByProject(rows: PrRegistryRow[]): PrProjectGroup[] {
	const byProject = new Map<string, PrProjectGroup>();
	for (const row of rows) {
		let grp = byProject.get(row.projectId);
		if (!grp) {
			grp = {
				projectId: row.projectId,
				projectName: row.projectName,
				openCount: 0,
				mergedCount: 0,
				rows: []
			};
			byProject.set(row.projectId, grp);
		}
		if (row.pr.state === 'merged') grp.mergedCount += 1;
		else if (row.pr.state !== 'closed_without_merge') grp.openCount += 1;
		grp.rows.push(row);
	}

	const groups = [...byProject.values()].sort((a, b) =>
		a.projectName < b.projectName ? -1 : a.projectName > b.projectName ? 1 : 0
	);

	for (const grp of groups) {
		// Topologically sort stacked PRs so parent PRs immediately precede their children
		const byId = new Map(grp.rows.map((r) => [r.pr.id, r]));
		const childrenByParent = new Map<string, PrRegistryRow[]>();
		const roots: PrRegistryRow[] = [];
		const baseOrder = (a: PrRegistryRow, b: PrRegistryRow) =>
			a.pr.merge_order - b.pr.merge_order ||
			(a.pr.repo_slug < b.pr.repo_slug ? -1 : a.pr.repo_slug > b.pr.repo_slug ? 1 : 0) ||
			b.pr.updated_at_ms - a.pr.updated_at_ms;

		for (const r of grp.rows) {
			if (r.parentPrId && byId.has(r.parentPrId)) {
				const list = childrenByParent.get(r.parentPrId) ?? [];
				list.push(r);
				childrenByParent.set(r.parentPrId, list);
			} else {
				roots.push(r);
			}
		}
		roots.sort(baseOrder);
		const ordered: PrRegistryRow[] = [];
		const visited = new Set<string>();
		const visit = (node: PrRegistryRow) => {
			if (visited.has(node.pr.id)) return;
			visited.add(node.pr.id);
			ordered.push(node);
			const kids = childrenByParent.get(node.pr.id) ?? [];
			kids.sort(baseOrder);
			for (const k of kids) visit(k);
		};
		for (const root of roots) visit(root);
		for (const r of grp.rows) {
			if (!visited.has(r.pr.id)) ordered.push(r);
		}
		grp.rows = ordered;
	}

	return groups;
}

export interface PinnedMergeConfirmation {
	prId: string;
	expectedHeadSha: string;
	baseBranch: string;
}

/**
 * Verify that an inline Active Merge confirmation panel is STILL pinned to the exact PR,
 * `expectedHeadSha`, and `baseBranch` the operator opened it for (Track 2A P1 #8).
 */
export function isConfirmingMergeStillValid(
	confirming: PinnedMergeConfirmation | null,
	row: PrRegistryRow | undefined,
	canMutate: boolean
): boolean {
	if (!confirming || !row || !canMutate) return false;
	return (
		row.pr.id === confirming.prId &&
		row.canActiveMerge &&
		row.mergeHeadSha === confirming.expectedHeadSha &&
		row.pr.base_branch === confirming.baseBranch
	);
}

// ---- Track 2C: Stack Merge Queue / Inbox & Mid-Run Stack Promotion ----

export interface StackMergeQueueGroup {
	runId: string;
	runTitle: string;
	runStatus: RunStatus;
	projectId: string;
	projectName: string;
	planVersion: number;
	autoMergeEnabled: boolean;
	isStacked: boolean;
	hasConflict: boolean;
	pauseReason: string | null;
	openCount: number;
	mergedCount: number;
	totalCount: number;
	/** Ordered parent→child active-Plan remote PR rows for this Run. */
	rows: PrRegistryRow[];
	/** Earliest head-of-stack PR currently eligible for 1-click `Merge Next`. */
	nextMergeableRow: PrRegistryRow | null;
}

/**
 * Deterministic Kahn topological ordering over Changes breaking ties by declaration/creation index
 * (exact TypeScript mirror of `factory_engine::plan_v2::topological_changes_order` — Track 2C Pass 2 P1 #5).
 */
function topologicalOrderChanges<T extends { id: string; slug: string; depends_on: string[] }>(
	changes: T[]
): T[] {
	const n = changes.length;
	const idxBySlug = new Map<string, number>();
	const idxById = new Map<string, number>();
	for (let i = 0; i < n; i++) {
		idxBySlug.set(changes[i].slug, i);
		idxById.set(changes[i].id, i);
	}
	const indeg = new Array<number>(n).fill(0);
	const adj: number[][] = Array.from({ length: n }, () => []);
	for (let i = 0; i < n; i++) {
		const seen = new Set<number>();
		for (const dep of changes[i].depends_on) {
			const d = idxBySlug.get(dep) ?? idxById.get(dep);
			if (d !== undefined && d !== i && !seen.has(d)) {
				seen.add(d);
				adj[d].push(i);
				indeg[i]++;
			}
		}
	}
	const ready: number[] = [];
	for (let i = 0; i < n; i++) {
		if (indeg[i] === 0) ready.push(i);
	}
	const out: T[] = [];
	const visited = new Set<number>();
	while (ready.length > 0) {
		ready.sort((a, b) => a - b);
		const u = ready.shift()!;
		visited.add(u);
		out.push(changes[u]);
		for (const v of adj[u]) {
			indeg[v]--;
			if (indeg[v] === 0) ready.push(v);
		}
	}
	for (let i = 0; i < n; i++) {
		if (!visited.has(i)) out.push(changes[i]);
	}
	return out;
}

/**
 * Group active-Plan remote PRs by Run into ordered parent→child Stack Merge Queues (Track 2C).
 * Mirrors the Rust coordinator's exact Change-level topological ordering (`topologicalOrderChanges`
 * -> `merge_order` -> `repo_slug` -> `pr.id`), earlier-unmerged-Change guard, and plan-wide
 * review/CI/conflict/gate/takeover pause semantics!
 */
export function buildStackMergeQueues(
	snapshot: FactorySnapshot,
	projectId = 'all'
): StackMergeQueueGroup[] {
	const allRows = buildPrRegistryRows(snapshot).filter(
		(r) =>
			r.isActivePlan &&
			r.pr.delivery_mode === 'remote_pr' &&
			(projectId === 'all' || r.projectId === projectId)
	);
	const byRun = new Map<string, PrRegistryRow[]>();
	for (const r of allRows) {
		const list = byRun.get(r.pr.run_id) ?? [];
		list.push(r);
		byRun.set(r.pr.run_id, list);
	}

	const runById = new Map(snapshot.runs.map((r) => [r.id, r]));
	const pendingGatesByRun = new Set(
		snapshot.gates.filter((g) => g.status === 'pending').map((g) => g.run_id)
	);

	const queues: StackMergeQueueGroup[] = [];
	for (const [runId, rawRows] of byRun) {
		const openCount = rawRows.filter(
			(r) => r.pr.state !== 'merged' && r.pr.state !== 'closed_without_merge'
		).length;
		if (openCount === 0) continue;

		// Exact coordinator parity: sort by topological Change order -> merge_order -> repo_slug -> id!
		const activePlan = (snapshot.plans ?? []).find(
			(p) => p.run_id === runId && p.status === 'active'
		);
		const planChangesRaw = (snapshot.changes ?? [])
			.filter((c) => c.run_id === runId && (!activePlan || c.plan_id === activePlan.id))
			.slice()
			.sort((a, b) => a.created_at_ms - b.created_at_ms || a.id.localeCompare(b.id));
		const topoChanges = topologicalOrderChanges(planChangesRaw);
		const changeRank = new Map<string, number>(topoChanges.map((c, idx) => [c.id, idx]));

		const ordered = rawRows.slice().sort((a, b) => {
			const ra = changeRank.get(a.pr.change_id) ?? Number.MAX_SAFE_INTEGER;
			const rb = changeRank.get(b.pr.change_id) ?? Number.MAX_SAFE_INTEGER;
			if (ra !== rb) return ra - rb;
			if (a.pr.merge_order !== b.pr.merge_order) return a.pr.merge_order - b.pr.merge_order;
			if (a.pr.repo_slug !== b.pr.repo_slug) return a.pr.repo_slug < b.pr.repo_slug ? -1 : 1;
			return a.pr.id < b.pr.id ? -1 : a.pr.id > b.pr.id ? 1 : 0;
		});

		const run = runById.get(runId);
		const first = ordered[0];
		const hasConflict = ordered.some((r) => isPrConflicting(r.pr));
		const hasPendingGate = pendingGatesByRun.has(runId);
		const hasStackReviewOrCiBlocker =
			ordered.some(
				(r) =>
					r.pr.state !== 'merged' &&
					r.pr.state !== 'closed_without_merge' &&
					(r.pr.state === 'checks_failed' ||
						r.pr.state === 'changes_requested' ||
						(r.pr.checks_summary?.failed ?? 0) > 0)
			) ||
			snapshot.stage_attempts.some((a) => {
				if (
					a.run_id !== runId ||
					(a.status !== 'queued' &&
						a.status !== 'running' &&
						a.status !== 'waiting_for_human')
				) {
					return false;
				}
				const raw = a.transition_reason ?? '';
				const norm = raw.startsWith('sensor:') ? raw.slice('sensor:'.length) : raw;
				return (
					norm === 'review_comment' ||
					norm === 'changes_requested' ||
					norm === 'ci_failed'
				);
			});
		const isStacked =
			ordered.length > 1 || ordered.some((r) => r.parentPrId !== null || r.stackDepth > 0);
		// Track 2C P1 #5 & #6: Strict queue-head-only ordering + earlier-unmerged-Change guard!
		const headOpen =
			ordered.find(
				(r) => r.pr.state !== 'merged' && r.pr.state !== 'closed_without_merge'
			) ?? null;
		const headRank = headOpen
			? (changeRank.get(headOpen.pr.change_id) ?? Number.MAX_SAFE_INTEGER)
			: Number.MAX_SAFE_INTEGER;
		const hasEarlierUnmergedChange = topoChanges.some(
			(c, i) =>
				i < headRank &&
				c.status !== 'merged' &&
				c.status !== 'superseded' &&
				c.status !== 'cancelled'
		);

		let pauseReason: string | null = null;
		let planWideBlocked = false;
		if (run?.status === 'paused_for_takeover') {
			pauseReason = 'Paused for Human Takeover';
			planWideBlocked = true;
		} else if (hasConflict) {
			pauseReason = 'Paused on merge conflict';
			planWideBlocked = true;
		} else if (hasPendingGate) {
			pauseReason = 'Waiting on pending human gate';
			planWideBlocked = true;
		} else if (run?.status === 'needs_intervention' || run?.status === 'paused') {
			pauseReason = 'Run requires operator intervention';
			planWideBlocked = true;
		} else if (hasStackReviewOrCiBlocker) {
			pauseReason = 'Paused: review feedback or failing CI in stack';
			planWideBlocked = true;
		} else if (hasEarlierUnmergedChange) {
			pauseReason = 'Waiting for earlier Change in plan to finish';
			planWideBlocked = true;
		}

		const nextMergeableRow =
			!planWideBlocked && headOpen && headOpen.canActiveMerge ? headOpen : null;
		if (!pauseReason && !nextMergeableRow) {
			pauseReason = headOpen?.activeMergeBlockedReason ?? 'Waiting for head PR checks/review';
		}

		queues.push({
			runId,
			runTitle: first.runTitle,
			runStatus: first.runStatus,
			projectId: first.projectId,
			projectName: first.projectName,
			planVersion: first.planVersion,
			autoMergeEnabled: run?.auto_merge_when_green ?? false,
			isStacked,
			hasConflict,
			pauseReason,
			openCount,
			mergedCount: ordered.filter((r) => r.pr.state === 'merged').length,
			totalCount: ordered.length,
			rows: ordered,
			nextMergeableRow
		});
	}

	// Prioritize stacks with a mergeable head PR first, then multi-PR stacks, then project/title
	queues.sort((a, b) => {
		const aReady = a.nextMergeableRow ? 0 : 1;
		const bReady = b.nextMergeableRow ? 0 : 1;
		if (aReady !== bReady) return aReady - bReady;
		if (a.isStacked !== b.isStacked) return a.isStacked ? -1 : 1;
		return a.runTitle.localeCompare(b.runTitle);
	});
	return queues;
}

/**
 * Exact client mirror of `promote_active_plan_to_stacked_atomic` eligibility (Track 2C):
 * returns `true` when the Run is parked in `pr_review_wait` with a verified head SHA and has at
 * least one `queued` successor Change ready to stack right now.
 */
export function canPromoteRunToStacked(
	snapshot: FactorySnapshot,
	runId: string
): { eligible: boolean; queuedCount: number } {
	const run = snapshot.runs.find((r) => r.id === runId);
	if (!run) return { eligible: false, queuedCount: 0 };
	if (
		run.status === 'paused_for_takeover' ||
		run.status === 'needs_intervention' ||
		run.status === 'paused' ||
		run.status === 'completed' ||
		run.status === 'failed' ||
		run.status === 'cancelled'
	) {
		return { eligible: false, queuedCount: 0 };
	}
	if (snapshot.gates.some((g) => g.run_id === runId && g.status === 'pending')) {
		return { eligible: false, queuedCount: 0 };
	}
	if (
		snapshot.stage_attempts.some(
			(a) => a.run_id === runId && a.status === 'paused_for_takeover'
		)
	) {
		return { eligible: false, queuedCount: 0 };
	}
	const activePlan = (snapshot.plans ?? []).find(
		(p) => p.run_id === runId && p.status === 'active'
	);
	if (!activePlan) return { eligible: false, queuedCount: 0 };

	const planChanges = (snapshot.changes ?? []).filter(
		(c) => c.run_id === runId && c.plan_id === activePlan.id
	);
	if (planChanges.some((c) => c.status === 'paused_for_takeover')) {
		return { eligible: false, queuedCount: 0 };
	}
	const planPrs = (snapshot.change_repo_prs ?? []).filter(
		(p) => p.run_id === runId && p.plan_id === activePlan.id
	);
	if (planPrs.some(isPrConflicting)) {
		return { eligible: false, queuedCount: 0 };
	}
	const hasWaitingPredecessor = planChanges.some(
		(c) =>
			c.status === 'waiting_for_external' &&
			c.target_repos.length > 0 &&
			c.target_repos.every((rid) =>
				planPrs.some(
					(p) =>
						p.change_id === c.id &&
						p.repo_id === rid &&
						Boolean(p.expected_head_sha?.trim())
				)
			)
	);
	const queuedCount = planChanges.filter((c) => c.status === 'queued').length;
	return { eligible: hasWaitingPredecessor && queuedCount > 0, queuedCount };
}
