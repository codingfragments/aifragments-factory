import { describe, expect, it } from 'vitest';
import type { Change, GateRecord, Plan, ResolvedPersona, Run, StageAttempt } from '$lib/generated';
import {
	buildTaskDisplaySummary,
	formatFriendlyStageName,
	getAttemptTerminalState
} from './task-display';

function makeRun(overrides: Partial<Run> = {}): Run {
	return {
		ephemeral: false,
		id: 'run-1',
		requirement_id: 'req-1',
		workflow_id: 'feature-sdlc-v2',
		workflow_yaml: 'version: 2',
		workflow_params: {},
		pinned_delivery_modes: {},
		auto_merge_when_green: false,
		harness_id: 'pi-plain',
		node_id: 'local',
		node_group_id: null,
		status: 'running',
		current_stage: 'plan',
		workspace: {
			root: '/tmp/ws',
			repos: [{ repo_id: 'r1', slug: 'todoapp', path: '/tmp/ws/todoapp', branch: 'f/1', base_ref: 'main' }],
			active_cwd: '/tmp/ws/todoapp'
		},
		workspace_materialized: true,
		pr_set: [],
		created_at_ms: 1000,
		updated_at_ms: 2000,
		...overrides
	};
}

function makeAttempt(overrides: Partial<StageAttempt> = {}): StageAttempt {
	return {
		id: 'att-1',
		run_id: 'run-1',
		change_id: null,
		stage_id: 'plan',
		stage_kind: 'harness',
		board_column: 'plan',
		stage_label: 'Multi-Change Planning',
		attempt_no: 1,
		parent_attempt_id: null,
		transition_reason: null,
		node_id: 'local',
		harness_id: 'pi-plain',
		persona_id: 'staff-architect',
		mux_handle: null,
		last_event_offset: 0,
		status: 'running',
		verdict: null,
		outcome_transition: null,
		started_at_ms: 1000,
		ended_at_ms: null,
		...overrides
	};
}

const PERSONAS: ResolvedPersona[] = [
	{
		id: 'staff-architect',
		name: 'Staff Architect',
		role: 'Plan',
		system_instructions: '',
		models: [],
		max_transient_errors_before_failover: 2,
		stage_budget_cap_usd: null,
		skills: [],
		extensions: [],
		mcp_allowlist: { servers: [] }
	}
];

describe('task-display human-friendly summaries (PR 1)', () => {
	it('formats friendly stage names including synthetic controller recovery', () => {
		expect(formatFriendlyStageName('factory-controller-recover')).toBe('Controller Recovery');
		expect(formatFriendlyStageName('plan_signoff')).toBe('Plan Sign-Off');
		expect(formatFriendlyStageName('plan', 'Multi-Change Planning')).toBe('Multi-Change Planning');
	});

	it('produces persona-aware plain-English headline for running stages', () => {
		const summary = buildTaskDisplaySummary({
			run: makeRun({ status: 'running', current_stage: 'plan' }),
			requirement: undefined,
			activePlan: undefined,
			changes: [],
			attempts: [makeAttempt()],
			pendingGates: [],
			personas: PERSONAS
		});
		expect(summary.headline).toBe('Staff Architect is working on Multi-Change Planning');
		expect(summary.attentionBadge).toBeNull();
		expect(summary.progress.percent).toBeGreaterThan(0);
	});

	it('surfaces controller recovery phrasing clearly when factory-controller is diagnosing', () => {
		const summary = buildTaskDisplaySummary({
			run: makeRun({ status: 'running', current_stage: 'factory-controller-recover' }),
			requirement: undefined,
			activePlan: undefined,
			changes: [],
			attempts: [
				makeAttempt({
					stage_id: 'factory-controller-recover',
					stage_label: 'Controller Recovery',
					persona_id: 'factory-controller'
				})
			],
			pendingGates: [],
			personas: PERSONAS
		});
		expect(summary.headline).toContain('Factory Controller is diagnosing');
		expect(summary.stageDisplay).toBe('Controller Recovery');
	});

	it('prioritizes human takeover, needs_intervention, and pending gates cleanly', () => {
		const takeover = buildTaskDisplaySummary({
			run: makeRun({ status: 'paused_for_takeover' }),
			requirement: undefined,
			activePlan: undefined,
			changes: [],
			attempts: [makeAttempt({ status: 'paused_for_takeover' })],
			pendingGates: [],
			personas: PERSONAS
		});
		expect(takeover.attentionBadge).toEqual({ label: 'Human Takeover', tone: 'mauve' });

		const gate: GateRecord = {
			id: 'g-1',
			run_id: 'run-1',
			attempt_id: 'att-1',
			gate_type: 'human_stage_decision',
			status: 'pending',
			request: {
				type: 'human_stage_decision',
				stage_id: 'plan_signoff',
				stage_label: 'Plan Sign-Off',
				prompt: null,
				artifact_ids: [],
				transitions: ['approve', 'revise'],
				allow_plan_edit: true,
				concurrency_review_required: false
			},
			response: null,
			created_at_ms: 1000,
			resolved_at_ms: null
		};
		const waiting = buildTaskDisplaySummary({
			run: makeRun({ status: 'waiting_for_human', current_stage: 'plan_signoff' }),
			requirement: undefined,
			activePlan: undefined,
			changes: [],
			attempts: [makeAttempt({ stage_id: 'plan_signoff', stage_label: 'Plan Sign-Off' })],
			pendingGates: [gate],
			personas: PERSONAS
		});
		expect(waiting.headline).toBe('Waiting for your sign-off on Plan Sign-Off');
		expect(waiting.attentionBadge).toEqual({ label: 'Sign-Off Needed', tone: 'yellow' });
	});

	it('computes Change-based progress when an active Plan has Changes', () => {
		const plan: Plan = {
			id: 'p-1',
			run_id: 'run-1',
			version: 1,
			implicit: false,
			status: 'active',
			summary: 'TodoApp',
			plan_yaml: '',
			delivery_override_json: null,
			created_at_ms: 1000,
			approved_at_ms: 1000
		};
		const mkChange = (id: string, status: Change['status']): Change => ({
			id,
			run_id: 'run-1',
			plan_id: 'p-1',
			slug: id,
			title: id,
			target_repos: ['r1'],
			depends_on: [],
			acceptance_criteria: [],
			status,
			workspace: makeRun().workspace,
			branch_strategy: 'rebase_on_main',
			current_stage: 'implement',
			review_cycle_count: 0,
			created_at_ms: 1000,
			updated_at_ms: 1000,
			merged_at_ms: null
		});
		const summary = buildTaskDisplaySummary({
			run: makeRun({ status: 'running', current_stage: 'implement' }),
			requirement: undefined,
			activePlan: plan,
			changes: [mkChange('c1', 'merged'), mkChange('c2', 'merged'), mkChange('c3', 'running')],
			attempts: [makeAttempt()],
			pendingGates: [],
			personas: PERSONAS
		});
		expect(summary.progress.label).toBe('2/3 Changes merged');
		expect(summary.progress.percent).toBe(67);
	});

	it('does not misclassify non-conflict Change intervention as a merge conflict and handles gate-less waiting_for_human', () => {
		const stuckNonConflictChange: Change = {
			id: 'c1',
			run_id: 'run-1',
			plan_id: 'p-1',
			slug: 'c1',
			title: 'Change 1',
			target_repos: ['r1'],
			depends_on: [],
			acceptance_criteria: [],
			status: 'needs_intervention',
			workspace: makeRun().workspace,
			branch_strategy: 'rebase_on_main',
			current_stage: 'implement',
			review_cycle_count: 0,
			created_at_ms: 1000,
			updated_at_ms: 1000,
			merged_at_ms: null
		};
		const nonConflict = buildTaskDisplaySummary({
			run: makeRun({ status: 'needs_intervention', current_stage: 'implement' }),
			requirement: undefined,
			activePlan: undefined,
			changes: [stuckNonConflictChange],
			attempts: [makeAttempt({ stage_id: 'implement', status: 'needs_intervention' })],
			pendingGates: [],
			personas: PERSONAS,
			hasConflict: false
		});
		expect(nonConflict.attentionBadge).toEqual({ label: 'Needs Intervention', tone: 'red' });
		expect(nonConflict.headline).not.toContain('Merge conflict');

		const gateLessWaiting = buildTaskDisplaySummary({
			run: makeRun({ status: 'waiting_for_human', current_stage: 'discuss' }),
			requirement: undefined,
			activePlan: undefined,
			changes: [],
			attempts: [makeAttempt({ stage_id: 'discuss', stage_label: 'Architecture Discussion', status: 'waiting_for_human' })],
			pendingGates: [],
			personas: PERSONAS
		});
		expect(gateLessWaiting.headline).toBe('Waiting for your input in Architecture Discussion');
		expect(gateLessWaiting.attentionBadge).toEqual({ label: 'Waiting on You', tone: 'yellow' });
	});

	it('enforces strict Terminal button availability by stage kind and execution state (Item #6)', () => {
		expect(getAttemptTerminalState(null)).toBe('hidden');
		expect(
			getAttemptTerminalState(
				makeAttempt({ stage_kind: 'human', status: 'waiting_for_human', mux_handle: null })
			)
		).toBe('hidden');
		expect(
			getAttemptTerminalState(
				makeAttempt({ stage_kind: 'wait', status: 'waiting_for_external', mux_handle: null })
			)
		).toBe('hidden');
		expect(
			getAttemptTerminalState(
				makeAttempt({
					stage_kind: 'harness',
					status: 'queued',
					mux_handle: null,
					ended_at_ms: null,
					last_event_offset: 0
				})
			)
		).toBe('hidden');
		expect(
			getAttemptTerminalState(
				makeAttempt({
					stage_kind: 'harness',
					status: 'running',
					mux_handle: {
						node_id: 'local',
						mux_kind: 'rex',
						session_id: 's1',
						window_id: 'w1',
						block_id: 'b1',
						session_label: 'lbl'
					}
				})
			)
		).toBe('live');
		expect(
			getAttemptTerminalState(
				makeAttempt({
					stage_kind: 'harness',
					status: 'succeeded',
					mux_handle: null,
					ended_at_ms: 2000
				})
			)
		).toBe('archive');
	});
});
