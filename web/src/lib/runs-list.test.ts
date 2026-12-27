import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot } from './demo-snapshot';
import {
	buildRunListRows,
	buildWorktreeInspectCommands,
	countRunListStatusBuckets,
	extractRunQuickCopyTargets,
	filterAndSortRunRows,
	type RunListFilterState
} from './runs-list';

describe('runs-list helpers (Track 1B PR 2)', () => {
	it('builds enriched rows, filters by status/project/workflow/query, and excludes archived runs from non-archived buckets', () => {
		const snap = createStaticDemoSnapshot();

		// Seed a second completed (non-archived) run so BOTH archived AND terminal buckets are non-empty!
		const doneRun = snap.runs.find((r) => r.status === 'completed')!;
		const archivedDoneRun = {
			...doneRun,
			id: 'run-archived-done',
			archived_at_ms: Date.now() - 10_000,
			updated_at_ms: doneRun.updated_at_ms - 5_000
		};
		snap.runs.push(archivedDoneRun);

		const rows = buildRunListRows(snap);
		const counts = countRunListStatusBuckets(rows, {
			projectId: 'all',
			workflowId: 'all',
			query: ''
		});

		expect(counts.archived).toBe(1);
		expect(counts.terminal).toBeGreaterThanOrEqual(1);
		expect(counts.all).toBe(snap.runs.length - counts.archived);

		const archivedOnly = filterAndSortRunRows(rows, {
			projectId: 'all',
			workflowId: 'all',
			query: '',
			status: 'archived',
			sort: 'updated_desc'
		});
		expect(archivedOnly.some((r) => r.run.id === archivedDoneRun.id)).toBe(true);

		const allNonArchived = filterAndSortRunRows(rows, {
			projectId: 'all',
			workflowId: 'all',
			query: '',
			status: 'all',
			sort: 'attention_first'
		});
		expect(allNonArchived.some((r) => r.run.id === archivedDoneRun.id)).toBe(false);
		// Attention-needing runs must sort ahead of quiet active/terminal runs
		expect(allNonArchived[0].needsAttention).toBe(true);

		// Directly exercise active, attention, terminal, project, workflow, requirement-archived, updated_desc, created_desc, cost_desc!
		const reqArchivedRun = snap.runs.find(
			(r) =>
				r.id !== doneRun.id &&
				r.id !== archivedDoneRun.id &&
				r.status !== 'completed' &&
				snap.requirements.find((req) => req.id === r.requirement_id)?.project_id !== 'proj-atlas'
		)!;
		const reqObj = snap.requirements.find((r) => r.id === reqArchivedRun.requirement_id)!;
		reqObj.status = 'archived';
		const rows2 = buildRunListRows(snap);

		const updatedDesc = filterAndSortRunRows(rows2, {
			projectId: 'all',
			workflowId: 'all',
			query: '',
			status: 'all',
			sort: 'updated_desc'
		});
		expect(updatedDesc.length).toBeGreaterThanOrEqual(2);
		for (let i = 1; i < updatedDesc.length; i += 1) {
			expect(updatedDesc[i - 1].run.updated_at_ms).toBeGreaterThanOrEqual(
				updatedDesc[i].run.updated_at_ms
			);
		}

		const archivedBucket = filterAndSortRunRows(rows2, {
			projectId: 'all',
			workflowId: 'all',
			query: '',
			status: 'archived',
			sort: 'updated_desc'
		});
		expect(archivedBucket.some((r) => r.run.id === reqArchivedRun.id)).toBe(true);

		const activeBucket = filterAndSortRunRows(rows2, {
			projectId: 'all',
			workflowId: 'all',
			query: '',
			status: 'active',
			sort: 'created_desc'
		});
		expect(activeBucket.every((r) => !r.isTerminal && !r.isArchived)).toBe(true);
		for (let i = 1; i < activeBucket.length; i += 1) {
			expect(activeBucket[i - 1].run.created_at_ms).toBeGreaterThanOrEqual(
				activeBucket[i].run.created_at_ms
			);
		}

		const attentionBucket = filterAndSortRunRows(rows2, {
			projectId: 'all',
			workflowId: 'all',
			query: '',
			status: 'attention',
			sort: 'cost_desc'
		});
		expect(attentionBucket.length).toBeGreaterThan(0);
		expect(attentionBucket.every((r) => r.needsAttention && !r.isArchived)).toBe(true);
		for (let i = 1; i < attentionBucket.length; i += 1) {
			expect(attentionBucket[i - 1].costUsd).toBeGreaterThanOrEqual(attentionBucket[i].costUsd);
		}

		const terminalBucket = filterAndSortRunRows(rows2, {
			projectId: 'all',
			workflowId: 'all',
			query: '',
			status: 'terminal',
			sort: 'updated_desc'
		});
		expect(terminalBucket.length).toBeGreaterThan(0);
		expect(terminalBucket.some((r) => r.run.id === doneRun.id)).toBe(true);
		expect(terminalBucket.every((r) => r.isTerminal && !r.isArchived)).toBe(true);

		const projFiltered = filterAndSortRunRows(rows2, {
			projectId: 'proj-atlas',
			workflowId: 'default-sdlc-v1',
			query: '',
			status: 'all',
			sort: 'updated_desc'
		});
		expect(projFiltered.length).toBeGreaterThan(0);
		expect(
			projFiltered.every(
				(r) => r.projectId === 'proj-atlas' && r.run.workflow_id === 'default-sdlc-v1'
			)
		).toBe(true);
	});

	it('searches across branch names, run IDs, and PR numbers and ignores superseded-plan conflicts', () => {
		const snap = createStaticDemoSnapshot();
		const targetRun = snap.runs.find((r) => r.status !== 'completed')!;
		targetRun.status = 'running';
		snap.gates = snap.gates.filter((g) => g.run_id !== targetRun.id);
		snap.plans = (snap.plans ?? []).filter((p) => p.run_id !== targetRun.id);
		snap.change_repo_prs = (snap.change_repo_prs ?? []).filter((p) => p.run_id !== targetRun.id);
		targetRun.workspace.repos[0].branch = 'feat/unique-copy-branch-42';

		// Seed a superseded plan with a conflict + clean active plan
		snap.plans = [
			...(snap.plans ?? []),
			{
				id: 'plan-old',
				run_id: targetRun.id,
				version: 1,
				implicit: false,
				status: 'superseded',
				summary: 'old',
				plan_yaml: '',
				delivery_override_json: null,
				created_at_ms: 100,
				approved_at_ms: null
			},
			{
				id: 'plan-new',
				run_id: targetRun.id,
				version: 2,
				implicit: false,
				status: 'active',
				summary: 'new',
				plan_yaml: '',
				delivery_override_json: null,
				created_at_ms: 200,
				approved_at_ms: null
			}
		];
		snap.change_repo_prs = [
			...(snap.change_repo_prs ?? []),
			{
				id: 'pr-old-conflict',
				run_id: targetRun.id,
				plan_id: 'plan-old',
				change_id: 'ch-old',
				repo_id: targetRun.workspace.repos[0].repo_id,
				repo_slug: targetRun.workspace.repos[0].slug,
				delivery_mode: 'remote_pr',
				branch: 'feat/superseded-conflict',
				base_branch: 'main',
				merge_order: 1,
				pr_number: 999,
				pr_url: null,
				pr_title: null,
				checks_summary: null,
				last_polled_at_ms: null,
				last_poll_error: null,
				expected_head_sha: null,
				remote_head_sha: null,
				pre_push_remote_sha: null,
				pending_push_head_sha: null,
				parent_change_id: null,
				branch_point_sha: null,
				restack_state: 'conflict',
				merge_commit_sha: null,
				state: 'open',
				cursor_json: '{}',
				hidden_at_ms: null,
				updated_at_ms: 100
			},
			{
				id: 'pr-active-clean',
				run_id: targetRun.id,
				plan_id: 'plan-new',
				change_id: 'ch-new',
				repo_id: targetRun.workspace.repos[0].repo_id,
				repo_slug: targetRun.workspace.repos[0].slug,
				delivery_mode: 'remote_pr',
				branch: 'feat/active-pr-branch',
				base_branch: 'main',
				merge_order: 1,
				pr_number: 777,
				pr_url: 'https://github.com/org/repo/pull/777',
				pr_title: null,
				checks_summary: null,
				last_polled_at_ms: null,
				last_poll_error: null,
				expected_head_sha: null,
				remote_head_sha: null,
				pre_push_remote_sha: null,
				pending_push_head_sha: null,
				parent_change_id: null,
				branch_point_sha: null,
				restack_state: 'idle',
				merge_commit_sha: null,
				state: 'open',
				cursor_json: '{}',
				hidden_at_ms: null,
				updated_at_ms: 200
			}
		];

		const rows = buildRunListRows(snap);
		const row = rows.find((r) => r.run.id === targetRun.id)!;
		// Superseded conflict must NOT mark the run as needing attention!
		expect(row.activePlanPrs.map((p) => p.id)).toEqual(['pr-active-clean']);
		expect(row.needsAttention).toBe(false);

		// Quick copy targets prioritize active-plan PR branch, then workspace branches
		const copy = extractRunQuickCopyTargets(targetRun, row.activePlanPrs);
		expect(copy.runId).toBe(targetRun.id);
		expect(copy.branch).toBe('feat/active-pr-branch');
		expect(copy.extraBranches).toContain('feat/unique-copy-branch-42');
		expect(copy.worktree).toBe(targetRun.workspace.active_cwd);

		const baseFilter: Omit<RunListFilterState, 'query'> = {
			projectId: 'all',
			workflowId: 'all',
			status: 'all',
			sort: 'updated_desc'
		};
		expect(filterAndSortRunRows(rows, { ...baseFilter, query: '#777' }).map((r) => r.run.id)).toEqual([
			targetRun.id
		]);
		expect(
			filterAndSortRunRows(rows, { ...baseFilter, query: 'unique-copy-branch-42' }).map(
				(r) => r.run.id
			)
		).toEqual([targetRun.id]);
		expect(
			filterAndSortRunRows(rows, { ...baseFilter, query: targetRun.id }).map((r) => r.run.id)
		).toEqual([targetRun.id]);
	});

	it('builds collision-free isolated temp worktree and remote clone commands for manual local testing (Item #10 / P1 #4 & #5)', () => {
		const cmds = buildWorktreeInspectCommands({
			repoSlug: 'todoapp',
			branch: 'factory/change-1-scaffold',
			worktreePath: "/tmp/wt/o'reilly/todoapp",
			gitUrl: 'git@github.com:org/todoapp.git'
		});
		// Always targets the ACTUAL managed worktreePath as git -C source (never stale local_path)
		expect(cmds.isolatedCheckoutCmd).toContain(
			"git -C '/tmp/wt/o'\\''reilly/todoapp' worktree add --detach '/tmp/inspect-todoapp-factory-change-1-scaffold-"
		);
		// Cleanup is non-forced by default so uncommitted local experiments are never silently wiped
		expect(cmds.cleanupIsolatedCmd).toContain("worktree remove '/tmp/inspect-todoapp-");
		expect(cmds.cleanupIsolatedCmd).not.toContain('--force');
		expect(cmds.directCdCmd).toBe("cd '/tmp/wt/o'\\''reilly/todoapp'");
		expect(cmds.remoteCloneCmd).toContain(
			"git clone --branch 'factory/change-1-scaffold' --single-branch 'git@github.com:org/todoapp.git'"
		);

		const extractTempDir = (cmd: string) => cmd.match(/\/tmp\/inspect-[^']+/)?.[0] ?? null;

		// Two repositories sharing the EXACT same branch MUST produce distinct `/tmp/inspect-...` paths!
		const repoA = buildWorktreeInspectCommands({
			repoSlug: 'api',
			branch: 'factory/shared-branch',
			worktreePath: '/work/ch1/repos/api'
		});
		const repoB = buildWorktreeInspectCommands({
			repoSlug: 'web',
			branch: 'factory/shared-branch',
			worktreePath: '/work/ch1/repos/web'
		});
		const destA = extractTempDir(repoA.isolatedCheckoutCmd);
		const destB = extractTempDir(repoB.isolatedCheckoutCmd);
		expect(destA).toBeTruthy();
		expect(destB).toBeTruthy();
		expect(destA).not.toBe(destB);

		// Two branches sharing a long sanitized prefix MUST produce distinct `/tmp/inspect-...` paths!
		const br1 = buildWorktreeInspectCommands({
			repoSlug: 'app',
			branch: 'factory/very-long-shared-feature-prefix-alpha-111',
			worktreePath: '/work/ch1/repos/app'
		});
		const br2 = buildWorktreeInspectCommands({
			repoSlug: 'app',
			branch: 'factory/very-long-shared-feature-prefix-beta-222',
			worktreePath: '/work/ch1/repos/app'
		});
		const dest1 = extractTempDir(br1.isolatedCheckoutCmd);
		const dest2 = extractTempDir(br2.isolatedCheckoutCmd);
		expect(dest1).toBeTruthy();
		expect(dest2).toBeTruthy();
		expect(dest1).not.toBe(dest2);
		expect(br1.remoteCloneCmd).toBeNull();
	});
});
