import { describe, expect, it } from 'vitest';
import { buildAttentionInbox, buildSidebarActiveRuns } from './attention';
import { createStaticDemoSnapshot } from './demo-snapshot';

describe('attention inbox & sidebar active runs (Track 1B PR 1)', () => {
	it('prioritizes NeedsIntervention > PausedForTakeover > Pending Gate and excludes terminal/archived runs', () => {
		const snap = createStaticDemoSnapshot();
		// Construct explicit NeedsIntervention + archived fixtures alongside demo takeover/gate runs
		const runGate = snap.runs.find((r) => r.id === 'run-atlas-checkout')!;
		const runTakeover = snap.runs.find((r) => r.status === 'paused_for_takeover')!;
		const runIntervene = {
			...runGate,
			id: 'run-explicit-intervene',
			status: 'needs_intervention' as const,
			intervention_reason: 'malformed plan.yaml',
			updated_at_ms: 1
		};
		const runArchivedReq = snap.requirements.find((r) => r.id === runGate.requirement_id)!;
		snap.requirements.push({
			...runArchivedReq,
			id: 'req-archived-ignore',
			status: 'archived'
		});
		snap.runs.push(runIntervene, {
			...runGate,
			id: 'run-archived-ignore',
			requirement_id: 'req-archived-ignore',
			status: 'needs_intervention'
		});

		const inbox = buildAttentionInbox(snap);
		expect(inbox[0].runId).toBe('run-explicit-intervene');
		expect(inbox[0].tone).toBe('red');
		expect(inbox[0].reasonLabel).toContain('malformed plan.yaml');
		expect(inbox.some((i) => i.runId === runTakeover.id && i.tone === 'mauve')).toBe(true);
		expect(inbox.some((i) => i.runId === 'run-m0-domain')).toBe(false);
		expect(inbox.some((i) => i.runId === 'run-archived-ignore')).toBe(false);

		for (let i = 1; i < inbox.length; i++) {
			expect(inbox[i].priority).toBeGreaterThanOrEqual(inbox[i - 1].priority);
		}
		for (const item of inbox) {
			expect(item.drawerHref).toBe(`/?run=${encodeURIComponent(item.runId)}`);
			expect(item.fullHref).toBe(`/runs/${encodeURIComponent(item.runId)}`);
		}
	});

	it('P1 #5: ignores superseded-plan PR restack conflicts when an active replan has no conflicts', () => {
		const snap = createStaticDemoSnapshot();
		const run = snap.runs.find((r) => r.id === 'run-atlas-stacked-v2')!;
		// Make run itself healthy `running` with no pending gates; ensure active plan has NO conflicts
		// while a superseded plan v1 PR still has `restack_state: 'conflict'`!
		run.status = 'running';
		snap.gates = snap.gates.filter((g) => g.run_id !== run.id);
		const plans = snap.plans.filter((p) => p.run_id === run.id).sort((a, b) => b.version - a.version);
		const activePlan = plans.find((p) => p.status === 'active')!;
		const supersededPlan = plans.find((p) => p.status === 'superseded')!;
		for (const pr of snap.change_repo_prs) {
			if (pr.run_id === run.id) {
				pr.restack_state = pr.plan_id === supersededPlan.id ? 'conflict' : 'idle';
			}
		}
		// Ensure superseded plan actually has at least one conflicted PR
		snap.change_repo_prs.push({
			...snap.change_repo_prs.find((p) => p.run_id === run.id)!,
			id: 'pr-superseded-conflict',
			plan_id: supersededPlan.id,
			restack_state: 'conflict'
		});
		expect(activePlan.id).not.toBe(supersededPlan.id);

		const inbox = buildAttentionInbox(snap);
		expect(inbox.some((i) => i.runId === run.id)).toBe(false);
		const sidebarRun = buildSidebarActiveRuns(snap, 20).find((r) => r.runId === run.id);
		expect(sidebarRun).toBeDefined();
		expect(sidebarRun!.needsAttention).toBe(false);
	});
});
