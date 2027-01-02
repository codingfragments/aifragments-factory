import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot } from './demo-snapshot';
import {
	buildPrRegistryRows,
	buildStackMergeQueues,
	canAcceptExternalMergeIntervention,
	canPromoteRunToStacked,
	countOpenActivePlanPrs,
	countPrBuckets,
	filterPrRows,
	findExternalMergeInterventionTarget,
	groupPrRowsByProject,
	isConfirmingMergeStillValid
} from './prs';

describe('canAcceptExternalMergeIntervention', () => {
	function drift() {
		const snap = createStaticDemoSnapshot();
		const pr = snap.change_repo_prs.find((p) => p.id === 'pr-gw-sdk')!;
		const run = snap.runs.find((r) => r.id === pr.run_id)!;
		const change = snap.changes.find((c) => c.id === pr.change_id)!;
		const wait = snap.stage_attempts.find(
			(a) => a.change_id === change.id && a.stage_kind === 'wait'
		)!;
		run.status = change.status = wait.status = 'needs_intervention';
		pr.remote_head_sha = 'a'.repeat(40);
		wait.intervention_reason = `PR #102 for repo \`sdk\` merged into \`main\` (expected \`main\`, parent_state=None, restack=Idle, live_head=\`${pr.remote_head_sha}\`, approved_green=true)`;
		return { snap, run, change, wait, pr, visible: () => canAcceptExternalMergeIntervention(snap, run.id) };
	}

	function stack() {
		const { snap, run, change, wait, pr, visible } = drift();
		pr.pr_number = 1;
		wait.intervention_reason = wait.intervention_reason!.replace('#102', '#1');
		const rows = [pr];
		for (const number of [2, 3]) {
			const id = `child-${number}`;
			snap.changes.push({ ...change, id });
			const child = {
				...pr, id: `pr-${number}`, change_id: id, pr_number: number,
				parent_change_id: rows[number - 2].change_id,
				expected_head_sha: pr.remote_head_sha,
				restack_state: number === 2 ? 'pending' as const : 'idle' as const
			};
			rows.push(child);
			snap.change_repo_prs.unshift(child);
			snap.stage_attempts.unshift({
				...wait, id: `wait-${number}`, change_id: id, started_at_ms: wait.started_at_ms + number,
				intervention_reason: wait.intervention_reason!.replace('#1', `#${number}`)
					.replace('None', 'Some(Open)').replace('Idle', number === 2 ? 'Pending' : 'Idle')
			});
		}
		return { rows, visible, target: () => findExternalMergeInterventionTarget(snap, run.id) };
	}

	it('advances #1 → #2 → #3 using current ancestry despite stale open-parent diagnostics', () => {
		const { rows, visible, target } = stack();
		for (const pr of rows) {
			expect(visible()).toBe(true);
			expect(target()).toBe(pr);
			pr.state = 'merged';
		}
		expect(visible()).toBe(false);
	});

	it('prefers shallowest then oldest when separate waits are eligible', () => {
		const { rows: [root, middle, leaf], target } = stack();
		leaf.parent_change_id = null;
		leaf.restack_state = 'pushed_pending_retarget';
		expect(target()).toBe(root);
		root.state = 'merged';
		expect(target()).toBe(leaf);
		leaf.state = 'merged';
		expect(target()).toBe(middle);
	});

	it('rejects blocked, missing and cyclic ancestors even with a merged immediate parent', () => {
		const { rows: [root, middle], visible } = stack();
		middle.state = 'merged';
		root.restack_state = 'conflict';
		expect(visible()).toBe(false);
		root.state = 'merged';
		root.parent_change_id = 'missing';
		expect(visible()).toBe(false);
		root.parent_change_id = middle.change_id;
		expect(visible()).toBe(false);
	});

	it.each([true, false])('accepts pushed_pending_retarget (equal head: %s)', (equal) => {
		const { pr, wait, visible } = drift();
		pr.restack_state = 'pushed_pending_retarget';
		wait.intervention_reason = wait.intervention_reason!.replace('Idle', 'PushedPendingRetarget');
		if (equal) pr.expected_head_sha = pr.remote_head_sha;
		expect(visible()).toBe(true);
	});

	it.each(['pending', 'conflict', 'rebased_pending_push'] as const)('rejects standalone %s', (state) => {
		const { pr, visible } = drift();
		pr.restack_state = state;
		expect(visible()).toBe(false);
	});

	it('offers acceptance for the stuck wait even though local PR state is still open', () => {
		const { visible, pr } = drift();
		expect(visible()).toBe(true);
		pr.expected_head_sha = pr.remote_head_sha;
		expect(visible()).toBe(false);
	});

	it.each([
		['#102', '#103'], ['`sdk`', '`other`'], ['into `main`', 'into `feature`'],
		['approved_green=true', 'approved_green=false'], ['live_head=`a', 'live_head=`b']
	])('rejects mismatched sensor evidence: %s', (from, to) => {
		const { wait, visible } = drift();
		wait.intervention_reason = wait.intervention_reason!.replace(from, to);
		expect(visible()).toBe(false);
	});

	it.each([
		['succeeded', true, true],
		['needs_intervention', true, true],
		['needs_intervention', false, false],
		['running', false, false],
		['failed', true, false]
	] as const)('handles offside controller %s (exited: %s)', (status, exited, expected) => {
		const { snap, wait, visible } = drift();
		snap.stage_attempts.push({
			...wait,
			id: 'controller',
			stage_id: 'factory-controller-recover',
			parent_attempt_id: wait.id,
			intervention_reason: undefined,
			started_at_ms: wait.started_at_ms + 1,
			ended_at_ms: exited ? wait.started_at_ms + 2 : null,
			status
		});
		expect(visible()).toBe(expected);
	});

	it('hides stale waits, unrelated failures and takeover', () => {
		const { snap, run, wait, change, visible } = drift();
		run.status = 'running';
		expect(visible()).toBe(false);
		run.status = 'needs_intervention';
		change.status = 'paused_for_takeover';
		expect(visible()).toBe(false);
		change.status = 'needs_intervention';
		wait.stage_kind = 'human';
		expect(visible()).toBe(false);
		wait.stage_kind = 'wait';
		snap.stage_attempts.push({ ...wait, id: 'retry', status: 'running', started_at_ms: wait.started_at_ms + 1 });
		expect(visible()).toBe(false);
	});
});

describe('PR Registry helpers (#32 / Track 2A)', () => {
	it('groups PRs by project, preserves stacked parent->child ordering, and explains Active Merge blockers', () => {
		const snap = createStaticDemoSnapshot();
		snap.plugins.push({
			id: 'github-pr',
			name: 'GitHub PR Sensor',
			version: '0.2.0',
			builtin: false,
			capabilities: ['pr.poll', 'pr.merge', 'pr.retarget_base'],
			status: 'active',
			message: '/plugins/factory-plugin-github.mjs'
		});

		// Ensure the demo Change for `pr-gw-sdk` is parked in `waiting_for_external` with no active non-wait attempt
		const sdkChange = snap.changes.find((c) => c.id === 'ch-gw-v2-sdk')!;
		sdkChange.status = 'waiting_for_external';
		snap.stage_attempts = snap.stage_attempts.filter(
			(a) => !(a.change_id === 'ch-gw-v2-sdk' && a.stage_kind !== 'wait')
		);

		const rows = buildPrRegistryRows(snap);
		expect(countOpenActivePlanPrs(snap)).toBe(2);

		const sdkPr = rows.find((r) => r.pr.id === 'pr-gw-sdk')!;
		expect(sdkPr.isActivePlan).toBe(true);
		expect(sdkPr.canActiveMerge).toBe(true);
		sdkPr.pr.mergeable_state = 'conflicting';
		const conflictRows = buildPrRegistryRows(snap);
		const conflict = conflictRows.find((r) => r.pr.id === sdkPr.pr.id)!;
		expect(conflict.canActiveMerge).toBe(false);
		expect(conflict.activeMergeBlockedReason).toMatch(/merge conflict/i);
		expect(filterPrRows(conflictRows, {
			projectId: 'all', bucket: 'attention', query: '', includeSuperseded: false
		})).toContain(conflict);
		sdkPr.pr.mergeable_state = null;
		expect(sdkPr.activeMergeBlockedReason).toBeNull();
		expect(sdkPr.stackDepth).toBe(0);

		// P1 #8: Confirm panel stays valid for matching head/base, and immediately invalidates if SSE replaces head or base!
		const pinned = {
			prId: sdkPr.pr.id,
			expectedHeadSha: sdkPr.mergeHeadSha!,
			baseBranch: sdkPr.pr.base_branch
		};
		expect(isConfirmingMergeStillValid(pinned, sdkPr, true)).toBe(true);
		expect(
			isConfirmingMergeStillValid(
				pinned,
				{ ...sdkPr, mergeHeadSha: 'new-sse-head-sha' },
				true
			)
		).toBe(false);
		expect(
			isConfirmingMergeStillValid(
				pinned,
				{ ...sdkPr, pr: { ...sdkPr.pr, base_branch: 'develop' } },
				true
			)
		).toBe(false);

		// P1 #6: Consuming or removing the matching `external_wait` immediately invalidates `canActiveMerge` & confirmation!
		const snapConsumedWait = structuredClone(snap);
		snapConsumedWait.external_waits[0].consumed_at_ms = Date.now();
		const sdkConsumedRow = buildPrRegistryRows(snapConsumedWait).find((r) => r.pr.id === 'pr-gw-sdk')!;
		expect(sdkConsumedRow.canActiveMerge).toBe(false);
		expect(isConfirmingMergeStillValid(pinned, sdkConsumedRow, true)).toBe(false);

		// P1 #4: A historical recovered `needs_intervention` attempt older than the current wait MUST NOT block Active Merge!
		const snapRecovered = structuredClone(snap);
		const waitAtt = snapRecovered.stage_attempts.find((a) => a.id === 'att-gw-sdk-wait-1')!;
		snapRecovered.stage_attempts.push({
			...waitAtt,
			id: 'att-historical-intervention',
			stage_id: 'implement',
			stage_kind: 'harness',
			status: 'needs_intervention',
			started_at_ms: waitAtt.started_at_ms - 5_000,
			ended_at_ms: waitAtt.started_at_ms - 3_000
		});
		const sdkRecoveredRow = buildPrRegistryRows(snapRecovered).find((r) => r.pr.id === 'pr-gw-sdk')!;
		expect(sdkRecoveredRow.canActiveMerge).toBe(true);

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

	it('enforces non-empty expected_head_sha, remote head drift block, waiting_for_external stage, takeover, parent order, and strict Active plan status', () => {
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

		const sdkChange = snap.changes.find((c) => c.id === 'ch-gw-v2-sdk')!;
		const webChange = snap.changes.find((c) => c.id === 'ch-gw-v2-web')!;
		sdkChange.status = 'waiting_for_external';
		webChange.status = 'waiting_for_external';
		snap.stage_attempts = snap.stage_attempts.filter(
			(a) => !(a.change_id === 'ch-gw-v2-sdk' && a.stage_kind !== 'wait')
		);
		snap.stage_attempts = snap.stage_attempts.filter(
			(a) => !(a.change_id === 'ch-gw-v2-web' && a.stage_kind !== 'wait')
		);

		// Seed a pending wait for `ch-gw-v2-web` too so gate & parent-order checks are exercised cleanly
		snap.stage_attempts.push({
			id: 'att-gw-web-wait-1',
			run_id: 'run-atlas-stacked-v2',
			change_id: 'ch-gw-v2-web',
			stage_id: 'pr_review_wait',
			stage_kind: 'wait',
			board_column: 'pr_and_merge',
			stage_label: 'Waiting on PR #103',
			attempt_no: 1,
			persona_id: null,
			harness_id: null,
			node_id: 'local',
			status: 'waiting_for_external',
			mux_handle: null,
			last_event_offset: 0,
			verdict: null,
			outcome_transition: null,
			transition_reason: null,
			intervention_reason: undefined,
			parent_attempt_id: null,
			started_at_ms: 999_999,
			ended_at_ms: null
		});
		snap.external_waits.push({
			id: 'wait-gw-web-103',
			run_id: 'run-atlas-stacked-v2',
			attempt_id: 'att-gw-web-wait-1',
			plugin_id: 'github',
			status: 'pending',
			sensor_config_json: '{}',
			created_at_ms: 999_999,
			resolved_at_ms: null,
			consumed_at_ms: null
		});

		// Give stacked child PR a real pr_number & head SHA so parent-order blocker triggers cleanly
		const child = snap.change_repo_prs.find((p) => p.id === 'pr-gw-web-sdk')!;
		child.pr_number = 103;
		child.state = 'open';
		child.expected_head_sha = 'abc123';
		child.remote_head_sha = 'abc123';

		// P2 #1: Superseded-only plan must NOT be treated as active!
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

		// P0 #2: Pending human gate blocks Active Merge on `ch-gw-v2-web` first, then clearing gates exposes parent PR #102 order!
		let rows = buildPrRegistryRows(snap);
		expect(rows.find((r) => r.pr.id === 'pr-gw-web-sdk')!.activeMergeBlockedReason).toContain(
			'pending human gate'
		);

		snap.gates = snap.gates.filter((g) => g.run_id !== 'run-atlas-stacked-v2');
		rows = buildPrRegistryRows(snap);
		expect(rows.find((r) => r.pr.id === 'pr-gw-web-sdk')!.activeMergeBlockedReason).toContain(
			'PR #102'
		);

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
		expect(countsDefault.closed).toBe(0);

		// P1 #5: Missing expected_head_sha (even when remote_head_sha exists) MUST block Active Merge!
		const sdkPrObj = snap.change_repo_prs.find((p) => p.id === 'pr-gw-sdk')!;
		const origExpected = sdkPrObj.expected_head_sha;
		sdkPrObj.expected_head_sha = null;
		rows = buildPrRegistryRows(snap);
		expect(rows.find((r) => r.pr.id === 'pr-gw-sdk')!.canActiveMerge).toBe(false);
		expect(rows.find((r) => r.pr.id === 'pr-gw-sdk')!.mergeHeadSha).toBeNull();

		// P1 #8: Remote head drift relative to expected_head_sha MUST block Active Merge!
		sdkPrObj.expected_head_sha = origExpected;
		sdkPrObj.remote_head_sha = 'drifted-remote-sha';
		rows = buildPrRegistryRows(snap);
		expect(rows.find((r) => r.pr.id === 'pr-gw-sdk')!.canActiveMerge).toBe(false);
		expect(rows.find((r) => r.pr.id === 'pr-gw-sdk')!.activeMergeBlockedReason).toContain(
			'drifted'
		);
		sdkPrObj.remote_head_sha = origExpected;

		// P0 #2: Change back in `running` (`implement`) MUST block Active Merge!
		sdkChange.status = 'running';
		rows = buildPrRegistryRows(snap);
		expect(rows.find((r) => r.pr.id === 'pr-gw-sdk')!.canActiveMerge).toBe(false);
		expect(rows.find((r) => r.pr.id === 'pr-gw-sdk')!.activeMergeBlockedReason).toContain(
			'running'
		);
		sdkChange.status = 'waiting_for_external';

		// Active takeover blocks merge too
		const run = snap.runs.find((r) => r.id === 'run-atlas-stacked-v2')!;
		run.status = 'paused_for_takeover';
		rows = buildPrRegistryRows(snap);
		expect(rows.find((r) => r.pr.id === 'pr-gw-sdk')!.activeMergeBlockedReason).toContain(
			'Human Takeover'
		);
	});

	it('builds ordered Stack Merge Queues and surfaces head-of-stack Merge Next + pause reasons (Track 2C)', () => {
		const snap = createStaticDemoSnapshot();
		snap.plugins.push({
			id: 'github-pr',
			name: 'GitHub PR Sensor',
			version: '0.2.0',
			builtin: false,
			capabilities: ['pr.poll', 'pr.merge', 'pr.retarget_base'],
			status: 'active',
			message: '/plugins/factory-plugin-github.mjs'
		});
		const sdkChange = snap.changes.find((c) => c.id === 'ch-gw-v2-sdk')!;
		sdkChange.status = 'waiting_for_external';
		snap.stage_attempts = snap.stage_attempts.filter(
			(a) => !(a.change_id === 'ch-gw-v2-sdk' && a.stage_kind !== 'wait')
		);
		snap.gates = snap.gates.filter((g) => g.run_id !== 'run-atlas-stacked-v2');
		const queues = buildStackMergeQueues(snap);
		const stack = queues.find((q) => q.runId === 'run-atlas-stacked-v2');
		expect(stack).toBeDefined();
		expect(stack!.isStacked).toBe(true);
		const ids = stack!.rows.map((r) => r.pr.id);
		expect(ids.indexOf('pr-gw-sdk')).toBeLessThan(ids.indexOf('pr-gw-web-sdk'));
		expect(stack!.nextMergeableRow?.pr.id).toBe('pr-gw-sdk');
		expect(stack!.autoMergeEnabled).toBe(false);

		// Conflict pauses the stack queue cleanly AND blocks Merge Next across the entire stack (P1 #6)!
		const webPr = snap.change_repo_prs!.find((p) => p.id === 'pr-gw-web-sdk')!;
		webPr.mergeable_state = 'conflicting';
		expect(buildStackMergeQueues(snap).find((q) => q.runId === webPr.run_id)!.nextMergeableRow).toBeNull();
		webPr.mergeable_state = null;
		webPr.restack_state = 'conflict';
		const paused = buildStackMergeQueues(snap).find((q) => q.runId === 'run-atlas-stacked-v2')!;
		expect(paused.hasConflict).toBe(true);
		expect(paused.nextMergeableRow).toBeNull();
		expect(paused.pauseReason).toContain('conflict');
		webPr.restack_state = 'idle';

		// Blocked head PR MUST NOT be skipped to offer a downstream child PR (P1 #6)!
		const sdkPr = snap.change_repo_prs!.find((p) => p.id === 'pr-gw-sdk')!;
		sdkPr.state = 'checks_failed';
		const blockedHead = buildStackMergeQueues(snap).find(
			(q) => q.runId === 'run-atlas-stacked-v2'
		)!;
		expect(blockedHead.nextMergeableRow).toBeNull();
		expect(blockedHead.pauseReason).toBeTruthy();
		sdkPr.state = 'approved';

		// Pass 2 P1 #5: 2-Change × 2-Repo stack where Change 1 / Repo A is merged and Change 1 / Repo B
		// is still open MUST order Change 1 / Repo B ahead of Change 2 / Repo A (coordinator parity)!
		const snap2 = createStaticDemoSnapshot();
		snap2.plugins.push({
			id: 'github-pr',
			name: 'GitHub PR Sensor',
			version: '0.2.0',
			builtin: false,
			capabilities: ['pr.poll', 'pr.merge', 'pr.retarget_base'],
			status: 'active',
			message: '/plugins/factory-plugin-github.mjs'
		});
		const runId2 = 'run-atlas-stacked-v2';
		snap2.gates = snap2.gates.filter((g) => g.run_id !== runId2);
		for (const c of snap2.changes.filter((ch) => ch.run_id === runId2)) {
			c.status = c.id === 'ch-gw-v2-api' ? 'merged' : 'waiting_for_external';
		}
		snap2.stage_attempts = snap2.stage_attempts.filter(
			(a) => !(a.run_id === runId2 && a.stage_kind !== 'wait')
		);
		const sdkTemplate = snap2.change_repo_prs.find((p) => p.id === 'pr-gw-sdk')!;
		// Change 1 (`ch-gw-v2-sdk`) has Repo A merged (`pr-c1-a`) and Repo B open (`pr-c1-b`, merge_order=1).
		// Change 2 (`ch-gw-v2-web`, depends_on Change 1) has Repo A open (`pr-c2-a`, merge_order=0, parent=`ch-gw-v2-sdk`).
		snap2.change_repo_prs = [
			{
				...sdkTemplate,
				id: 'pr-c1-a',
				change_id: 'ch-gw-v2-sdk',
				repo_slug: 'api',
				merge_order: 0,
				parent_change_id: null,
				state: 'merged'
			},
			{
				...sdkTemplate,
				id: 'pr-c1-b',
				change_id: 'ch-gw-v2-sdk',
				repo_slug: 'sdk',
				merge_order: 1,
				parent_change_id: null,
				state: 'approved'
			},
			{
				...sdkTemplate,
				id: 'pr-c2-a',
				change_id: 'ch-gw-v2-web',
				repo_slug: 'api',
				merge_order: 0,
				parent_change_id: 'ch-gw-v2-sdk',
				state: 'approved'
			}
		];
		const q2 = buildStackMergeQueues(snap2).find((q) => q.runId === runId2)!;
		expect(q2.rows.map((r) => r.pr.id)).toEqual(['pr-c1-a', 'pr-c1-b', 'pr-c2-a']);
		expect(q2.nextMergeableRow?.pr.id).toBe('pr-c1-b');

		// Pass 3 P1 #3: An active `sensor:review_comment` remediation attempt on a child Change
		// MUST pause the entire stack queue even when head PR `pr-c1-b` is approved & green!
		snap2.stage_attempts.push({
			id: 'att-sensor-remed',
			run_id: runId2,
			change_id: 'ch-gw-v2-web',
			stage_id: 'implement',
			stage_kind: 'harness',
			board_column: 'implement',
			stage_label: 'Implement',
			attempt_no: 2,
			persona_id: 'dev',
			harness_id: 'pi-plain',
			node_id: 'local',
			status: 'running',
			mux_handle: null,
			last_event_offset: 0,
			verdict: null,
			outcome_transition: null,
			transition_reason: 'sensor:review_comment',
			parent_attempt_id: null,
			started_at_ms: 1_700_000_000_000,
			ended_at_ms: null
		});
		const q2Paused = buildStackMergeQueues(snap2).find((q) => q.runId === runId2)!;
		expect(q2Paused.nextMergeableRow).toBeNull();
		expect(q2Paused.pauseReason).toContain('review feedback');
	});

	it('evaluates mid-run Stack Next Change Now eligibility accurately (Track 2C)', () => {
		const snap = createStaticDemoSnapshot();
		const runId = 'run-atlas-stacked-v2';
		snap.gates = snap.gates.filter((g) => g.run_id !== runId);
		const sdkChange = snap.changes.find((c) => c.id === 'ch-gw-v2-sdk')!;
		sdkChange.status = 'waiting_for_external';
		const webChange = snap.changes.find((c) => c.id === 'ch-gw-v2-web')!;
		webChange.status = 'queued';
		expect(canPromoteRunToStacked(snap, runId)).toEqual({ eligible: true, queuedCount: 1 });

		// Human Takeover blocks promotion immediately
		const run = snap.runs.find((r) => r.id === runId)!;
		run.status = 'paused_for_takeover';
		expect(canPromoteRunToStacked(snap, runId).eligible).toBe(false);
		run.status = 'waiting_for_external';

		// Restack conflict blocks promotion immediately
		const sdkPr = snap.change_repo_prs!.find((p) => p.id === 'pr-gw-sdk')!;
		sdkPr.mergeable_state = 'conflicting';
		expect(canPromoteRunToStacked(snap, runId).eligible).toBe(false);
		sdkPr.mergeable_state = null;
		sdkPr.restack_state = 'conflict';
		expect(canPromoteRunToStacked(snap, runId).eligible).toBe(false);
	});

	it('excludes manually hidden PRs unless includeHidden is enabled (Phase D2 #10)', () => {
		const snap = createStaticDemoSnapshot();
		const sdkPr = snap.change_repo_prs!.find((p) => p.id === 'pr-gw-sdk')!;
		const beforeOpen = countOpenActivePlanPrs(snap);
		sdkPr.hidden_at_ms = Date.now();
		expect(countOpenActivePlanPrs(snap)).toBe(beforeOpen - 1);

		const rows = buildPrRegistryRows(snap);
		const hiddenExcluded = filterPrRows(rows, {
			projectId: 'all',
			bucket: 'open',
			query: '',
			includeSuperseded: false,
			includeHidden: false
		});
		expect(hiddenExcluded.some((r) => r.pr.id === 'pr-gw-sdk')).toBe(false);

		const hiddenIncluded = filterPrRows(rows, {
			projectId: 'all',
			bucket: 'open',
			query: '',
			includeSuperseded: false,
			includeHidden: true
		});
		expect(hiddenIncluded.some((r) => r.pr.id === 'pr-gw-sdk')).toBe(true);
	});
});
