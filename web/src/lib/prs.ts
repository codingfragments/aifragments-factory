import type {
	ChangePrState,
	ChangeRepoPr,
	ChangeStatus,
	FactorySnapshot,
	RepoApprovalPolicy,
	Repository,
	RunStatus
} from './generated';

export type PrStatusBucket = 'all' | 'open' | 'attention' | 'merged' | 'closed';

export interface PrFilterState {
	projectId: string;
	bucket: PrStatusBucket;
	query: string;
	includeSuperseded: boolean;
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
				row.pr.restack_state === 'conflict' ||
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
	filter: Pick<PrFilterState, 'projectId' | 'query' | 'includeSuperseded'>
): boolean {
	if (!filter.includeSuperseded && !row.isActivePlan) return false;
	if (filter.projectId && filter.projectId !== 'all' && row.projectId !== filter.projectId) {
		return false;
	}
	return matchesPrSearch(row, filter.query);
}

export function countPrBuckets(
	rows: PrRegistryRow[],
	filter: Pick<PrFilterState, 'projectId' | 'query' | 'includeSuperseded'>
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
