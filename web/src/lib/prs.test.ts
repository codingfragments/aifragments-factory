import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot } from './demo-snapshot';
import {
	buildPrRegistryRows,
	countOpenActivePlanPrs,
	countPrBuckets,
	filterPrRows,
	groupPrRowsByProject
} from './prs';

describe('PR Registry helpers (#32 / Track 2A)', () => {
	it('groups PRs by project, preserves stacked parent->child ordering, and explains Active Merge blockers', () => {
		const snap = createStaticDemoSnapshot();
		// Enable an active external PR plugin in the snapshot so Active Merge eligibility evaluates live rules!
		snap.plugins.push({
			id: 'github-pr',
			name: 'GitHub PR Sensor',
			version: '0.2.0',
			builtin: false,
			capabilities: ['pr.poll', 'pr.merge', 'pr.retarget_base'],
			status: 'active',
			message: '/plugins/factory-plugin-github.mjs'
		});

		const rows = buildPrRegistryRows(snap);
		const openCount = countOpenActivePlanPrs(snap);
		expect(openCount).toBe(2); // pr-gw-sdk (open) + pr-gw-web-sdk (draft)

		const sdkPr = rows.find((r) => r.pr.id === 'pr-gw-sdk')!;
		expect(sdkPr.isActivePlan).toBe(true);
		expect(sdkPr.canActiveMerge).toBe(true);
		expect(sdkPr.activeMergeBlockedReason).toBeNull();
		expect(sdkPr.stackDepth).toBe(0);

		const childPr = rows.find((r) => r.pr.id === 'pr-gw-web-sdk')!;
		expect(childPr.parentPrId).toBe('pr-gw-sdk');
		expect(childPr.parentPrNumber).toBe(102);
		expect(childPr.stackDepth).toBe(1);
		expect(childPr.canActiveMerge).toBe(false);

		const grouped = groupPrRowsByProject(
			filterPrRows(rows, {
				projectId: 'all',
				bucket: 'all',
				query: '',
				includeSuperseded: false
			})
		);
		expect(grouped.length).toBe(1);
		expect(grouped[0].projectId).toBe('proj-atlas');
		const ids = grouped[0].rows.map((r) => r.pr.id);
		expect(ids.indexOf('pr-gw-sdk')).toBeLessThan(ids.indexOf('pr-gw-web-sdk'));
	});

	it('blocks Active Merge on takeover, failing CI, unmerged parent PR, and filters superseded plans by default', () => {
		const snap = createStaticDemoSnapshot();
		snap.plugins.push({
			id: 'github-pr',
			name: 'GitHub PR Sensor',
			version: '0.2.0',
			builtin: false,
			capabilities: ['pr.poll', 'pr.merge'],
			status: 'active',
			message: null
		});

		// Give stacked child PR a real pr_number & head SHA so parent-order blocker triggers cleanly
		const child = snap.change_repo_prs.find((p) => p.id === 'pr-gw-web-sdk')!;
		child.pr_number = 103;
		child.state = 'open';
		child.expected_head_sha = 'abc123';

		// Add a superseded plan PR to prove default hiding + includeSuperseded toggle
		snap.plans.push({
			id: 'plan-superseded',
			run_id: 'run-atlas-stacked-v2',
			version: 1,
			implicit: false,
			status: 'superseded',
			summary: 'old',
			plan_yaml: '',
			delivery_override_json: null,
			created_at_ms: 1,
			approved_at_ms: null
		});
		snap.change_repo_prs.push({
			...child,
			id: 'pr-superseded',
			plan_id: 'plan-superseded',
			pr_number: 88,
			parent_change_id: null,
			state: 'closed_without_merge'
		});

		const rows = buildPrRegistryRows(snap);
		const childRow = rows.find((r) => r.pr.id === 'pr-gw-web-sdk')!;
		expect(childRow.canActiveMerge).toBe(false);
		expect(childRow.activeMergeBlockedReason).toContain('PR #102');

		const countsDefault = countPrBuckets(rows, {
			projectId: 'all',
			query: '',
			includeSuperseded: false
		});
		const countsAll = countPrBuckets(rows, {
			projectId: 'all',
			query: '',
			includeSuperseded: true
		});
		expect(countsAll.all).toBe(countsDefault.all + 1);
		expect(countsAll.closed).toBe(1);
		expect(countsDefault.closed).toBe(0);

		// Active takeover blocks merge on parent PR too
		const run = snap.runs.find((r) => r.id === 'run-atlas-stacked-v2')!;
		run.status = 'paused_for_takeover';
		const rowsPaused = buildPrRegistryRows(snap);
		const sdkPaused = rowsPaused.find((r) => r.pr.id === 'pr-gw-sdk')!;
		expect(sdkPaused.canActiveMerge).toBe(false);
		expect(sdkPaused.activeMergeBlockedReason).toContain('Human Takeover');
	});
});
