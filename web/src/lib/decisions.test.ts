import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot } from './demo-snapshot';
import {
	buildDecisionTrail,
	classifyInteractiveSessionEntry,
	collectAttemptAncestry,
	formatFullBriefMarkdown,
	isStageAuditCommentBody,
	resolveStep1PromptFromTranscript
} from './decisions';
import type { SessionTranscriptEntry } from './generated';

describe('decisions & Q&A trail helpers (Phase C1 Item #3)', () => {
	it('collects attempt ancestry across parent_attempt_id links plus Run-level initiative stages', () => {
		const snap = createStaticDemoSnapshot();
		const runId = 'run-atlas-stacked-v2';
		const runAttempts = snap.stage_attempts.filter((a) => a.run_id === runId);
		const changeAttempt = runAttempts.find((a) => a.change_id !== null)!;
		const initAttempt = runAttempts.find((a) => a.change_id === null)!;

		const ancestry = collectAttemptAncestry(runAttempts, changeAttempt.id);
		expect(ancestry.has(changeAttempt.id)).toBe(true);
		expect(ancestry.has(initAttempt.id)).toBe(true);
	});

	it('builds chronological Human & AI decision trail scoped to stage-only vs full parent ancestry', () => {
		const snap = createStaticDemoSnapshot();
		const runId = 'run-atlas-stacked-v2';
		const runAttempts = snap.stage_attempts
			.filter((a) => a.run_id === runId)
			.sort((a, b) => a.started_at_ms - b.started_at_ms);
		const lateAttempt = runAttempts[runAttempts.length - 1];

		const stageOnly = buildDecisionTrail({
			snapshot: snap,
			runId,
			selectedAttemptId: lateAttempt.id,
			includeParents: false
		});
		const withParents = buildDecisionTrail({
			snapshot: snap,
			runId,
			selectedAttemptId: lateAttempt.id,
			includeParents: true
		});

		expect(withParents.length).toBeGreaterThanOrEqual(stageOnly.length);
		expect(withParents.some((i) => i.isFromParentStage)).toBe(true);
		expect(stageOnly.every((i) => !i.isFromParentStage)).toBe(true);
		for (let i = 1; i < withParents.length; i += 1) {
			expect(withParents[i].tsMs).toBeGreaterThanOrEqual(withParents[i - 1].tsMs);
		}
	});

	it('classifies interactive decision and stage-completion tool calls in Session History', () => {
		const askEntry: SessionTranscriptEntry = {
			id: 't1',
			kind: 'tool',
			title: 'Tool · factory_ask',
			body: JSON.stringify({
				questions: [
					{
						id: 'q1',
						question: 'Which persistence backend?',
						options: [{ label: 'SQLite' }, { label: 'Postgres' }]
					}
				]
			}),
			is_error: false
		};
		const askBadge = classifyInteractiveSessionEntry(askEntry);
		expect(askBadge?.toolKind).toBe('ask');
		expect(askBadge?.questions).toEqual([
			{ question: 'Which persistence backend?', options: ['SQLite', 'Postgres'] }
		]);

		const completeEntry: SessionTranscriptEntry = {
			id: 't2',
			kind: 'tool',
			title: 'Tool · factory_complete_stage',
			body: JSON.stringify({ verdict: 'pass', transition: 'pass', summary: 'All tests green.' }),
			is_error: false
		};
		const completeBadge = classifyInteractiveSessionEntry(completeEntry);
		expect(completeBadge?.toolKind).toBe('complete');
		expect(completeBadge?.label).toContain('pass → pass');
		expect(completeBadge?.summary).toBe('All tests green.');

		const bashEntry: SessionTranscriptEntry = {
			id: 't3',
			kind: 'tool',
			title: 'Tool · bash',
			body: JSON.stringify({ command: 'pnpm test' }),
			is_error: false
		};
		expect(classifyInteractiveSessionEntry(bashEntry)).toBeNull();

		// Pass 1 P2 #5: `factory_grill` uses singular `question` object in factory-bridge.ts!
		const grillEntry: SessionTranscriptEntry = {
			id: 't4',
			kind: 'tool',
			title: 'Tool · factory_grill',
			body: JSON.stringify({
				topic: 'SSH transport',
				question: {
					id: 'g1',
					question: 'Use ControlMaster multiplexing?',
					options: [{ label: 'Yes (Recommended)' }, { label: 'Fresh SSH per call' }]
				}
			}),
			is_error: false
		};
		const grillBadge = classifyInteractiveSessionEntry(grillEntry);
		expect(grillBadge?.toolKind).toBe('grill');
		expect(grillBadge?.questions).toEqual([
			{
				question: 'Use ControlMaster multiplexing?',
				options: ['Yes (Recommended)', 'Fresh SSH per call']
			}
		]);
	});

	it('captures briefing summary_questions + notes, accurate pending/cancelled headlines, and >128-link ancestry (Pass 1 P1 #2, P1 #4, P2 #8)', () => {
		const snap = createStaticDemoSnapshot();
		const runId = 'run-atlas-stacked-v2';
		const firstAtt = snap.stage_attempts.find((a) => a.run_id === runId)!;

		// Summary-only resolved briefing with canonical `notes` field
		snap.gates.push({
			id: 'gate-brief-summary-only',
			run_id: runId,
			attempt_id: firstAtt.id,
			gate_type: 'brief',
			status: 'resolved',
			request: {
				type: 'brief',
				title: 'M2 Transport Plan',
				goal: 'Review SSH assumptions',
				tray: null,
				chunks: [
					{
						title: 'Overview',
						main_point: 'One-way SSH only',
						purpose: null,
						key_points: [],
						details: null,
						remember: [],
						questions: []
					}
				],
				summary_questions: [
					{
						id: 'sq1',
						question: 'Approve ControlMaster default?',
						context: null,
						multi_select: false,
						options: [
							{
								label: 'Approve',
								description: 'Fast reuse',
								recommended: true,
								tradeoffs: []
							}
						]
					}
				]
			},
			response: {
				answers: { sq1: { selected: 'Approve', custom: 'with 60s persist' } },
				notes: 'Keep zero-inbound invariant strict.'
			},
			created_at_ms: firstAtt.started_at_ms + 1,
			resolved_at_ms: firstAtt.started_at_ms + 2
		});

		// Pending multi-question ask + cancelled stage approval
		snap.gates.push({
			id: 'gate-ask-pending',
			run_id: runId,
			attempt_id: firstAtt.id,
			gate_type: 'ask',
			status: 'pending',
			request: {
				type: 'ask',
				questions: [
					{ id: 'q1', question: 'Q1?', context: null, multi_select: false, options: [] },
					{ id: 'q2', question: 'Q2?', context: null, multi_select: false, options: [] }
				]
			},
			response: null,
			created_at_ms: firstAtt.started_at_ms + 3,
			resolved_at_ms: null
		});
		snap.gates.push({
			id: 'gate-approval-cancelled',
			run_id: runId,
			attempt_id: firstAtt.id,
			gate_type: 'stage_approval',
			status: 'cancelled',
			request: {
				type: 'stage_approval',
				stage_id: 'plan',
				artifact_ids: [],
				memory_proposal_ids: []
			},
			response: null,
			created_at_ms: firstAtt.started_at_ms + 4,
			resolved_at_ms: firstAtt.started_at_ms + 5
		});

		const trail = buildDecisionTrail({
			snapshot: snap,
			runId,
			selectedAttemptId: firstAtt.id,
			includeParents: false
		});

		const briefItem = trail.find((i) => i.id === 'gate:gate-brief-summary-only')!;
		expect(briefItem.qaPairs).toHaveLength(1);
		expect(briefItem.qaPairs[0].question).toBe('Approve ControlMaster default?');
		expect(briefItem.qaPairs[0].answer).toBe('Approve — with 60s persist');
		expect(briefItem.note).toBe('Keep zero-inbound invariant strict.');

		const pendingAsk = trail.find((i) => i.id === 'gate:gate-ask-pending')!;
		expect(pendingAsk.headline).toContain('Awaiting answers');
		expect(pendingAsk.headline).not.toContain('Answered');

		const cancelledApproval = trail.find((i) => i.id === 'gate:gate-approval-cancelled')!;
		expect(cancelledApproval.status).toBe('cancelled');
		expect(cancelledApproval.headline).toContain('Cancelled');

		// Ancestry chain > 128 attempts MUST NOT truncate, and cycles MUST terminate cleanly!
		const longChain = Array.from({ length: 150 }, (_, idx) => ({
			...firstAtt,
			id: `att-long-${idx}`,
			parent_attempt_id: idx === 0 ? null : `att-long-${idx - 1}`,
			started_at_ms: 1000 + idx
		}));
		const anc = collectAttemptAncestry(longChain, 'att-long-149');
		expect(anc.size).toBe(150);
		expect(anc.has('att-long-0')).toBe(true);

		const cyclic = [
			{ ...firstAtt, id: 'cyc-a', parent_attempt_id: 'cyc-b' },
			{ ...firstAtt, id: 'cyc-b', parent_attempt_id: 'cyc-a' }
		];
		expect(collectAttemptAncestry(cyclic, 'cyc-a').size).toBe(2);
	});

	it('classifies truncated fallback transcripts and individually truncated input bodies as non-cacheable (Pass 2 P1)', () => {
		// Truncated fallback (`harness_events`) MUST NOT cache partial tail prompt as ready
		const truncFallback = resolveStep1PromptFromTranscript({
			attempt_id: 'att-1',
			stage_id: 'discover',
			source: 'harness_events',
			loaded_skills: [],
			entries: [{ id: 'i1', kind: 'input', title: 'Prompt', body: 'partial tail', is_error: false }],
			truncated: true
		});
		expect(truncFallback).toEqual({ state: 'truncated', text: null, cacheable: false });

		// Individually truncated body (`\n… (truncated)`) MUST NOT cache as complete
		const truncBody = resolveStep1PromptFromTranscript({
			attempt_id: 'att-1',
			stage_id: 'discover',
			source: 'harness_events',
			loaded_skills: [],
			entries: [
				{
					id: 'i1',
					kind: 'input',
					title: 'Prompt',
					body: 'Very long prompt\n… (truncated)',
					is_error: false
				}
			],
			truncated: false
		});
		expect(truncBody.state).toBe('truncated');
		expect(truncBody.cacheable).toBe(false);
		expect(truncBody.text).toContain('Very long prompt');

		// Empty transcript -> not_recorded (non-cacheable so reopen retries)
		const emptyRes = resolveStep1PromptFromTranscript({
			attempt_id: 'att-1',
			stage_id: 'discover',
			source: 'pi_session_jsonl',
			loaded_skills: [],
			entries: [],
			truncated: false
		});
		expect(emptyRes).toEqual({ state: 'not_recorded', text: null, cacheable: false });

		// Complete non-truncated prompt -> ready & cacheable
		const okRes = resolveStep1PromptFromTranscript({
			attempt_id: 'att-1',
			stage_id: 'discover',
			source: 'pi_session_jsonl',
			loaded_skills: [],
			entries: [{ id: 'i1', kind: 'input', title: 'Prompt', body: 'Build todo app', is_error: false }],
			truncated: false
		});
		expect(okRes).toEqual({ state: 'ready', text: 'Build todo app', cacheable: true });
	});

	it('surfaces real canonical ledger PR review comments & changes_requested with clickable comment_url (Phase D2 #9)', () => {
		const snap = createStaticDemoSnapshot();
		const runId = 'run-atlas-stacked-v2';
		snap.external_events = [
			{
				id: 'ev-1',
				provider: 'github',
				repo_id: 'repo-atlas-sdk',
				pr_number: 102,
				external_event_id: 'inline_comment:77',
				// Canonical ledger value written by `sensor.rs` (`ExternalEvent::transition_key()`)!
				event_type: 'review_comment',
				head_sha: '4c3b2a109f8e7d6c5b4a32109f8e7d6c5b4a3210',
				payload_json: JSON.stringify({
					type: 'pr_review_comment',
					change_id: 'ch-gw-v2-sdk',
					author: 'alice',
					body: 'Check retry jitter bounds',
					path: 'src/client.ts',
					line: 44,
					comment_url: 'https://github.com/atlas-commerce/sdk/pull/102#discussion_r77',
					ts_ms: 1700000000000
				}),
				observed_at_ms: 1700000000000,
				consumed_by_wait_id: 'wait-cycle-1'
			},
			{
				id: 'ev-2',
				provider: 'github',
				repo_id: 'repo-atlas-sdk',
				pr_number: 102,
				external_event_id: 'review:88',
				event_type: 'changes_requested',
				head_sha: '4c3b2a109f8e7d6c5b4a32109f8e7d6c5b4a3210',
				payload_json: JSON.stringify({
					type: 'pr_changes_requested',
					change_id: 'ch-gw-v2-sdk',
					author: 'bob',
					body: 'Add timeout test',
					comment_url: 'https://github.com/atlas-commerce/sdk/pull/102#pullrequestreview-88',
					ts_ms: 1700000005000
				}),
				observed_at_ms: 1700000005000,
				consumed_by_wait_id: 'wait-cycle-2'
			}
		];
		const trail = buildDecisionTrail({
			snapshot: snap,
			runId,
			selectedAttemptId: null,
			includeParents: true
		});
		const prItems = trail.filter((i) => i.kind === 'pr_feedback');
		expect(prItems).toHaveLength(2);
		expect(prItems[0].headline).toContain('PR #102');
		expect(prItems[0].headline).toContain('@alice');
		expect(prItems[0].headline).toContain('src/client.ts:44');
		expect(prItems[0].externalUrl).toBe(
			'https://github.com/atlas-commerce/sdk/pull/102#discussion_r77'
		);
		expect(prItems[1].kindLabel).toBe('PR Changes Requested');
		expect(prItems[1].externalUrl).toBe(
			'https://github.com/atlas-commerce/sdk/pull/102#pullrequestreview-88'
		);

		// Stage-only scoping: selecting an earlier wait attempt must NOT include cycle 2's feedback!
		const baseAtt = snap.stage_attempts.find((a) => a.run_id === runId)!;
		snap.stage_attempts.push(
			{
				...baseAtt,
				id: 'att-wait-c1',
				change_id: 'ch-gw-v2-sdk',
				stage_id: 'pr_review_wait',
				stage_kind: 'wait',
				attempt_no: 1,
				parent_attempt_id: null
			},
			{
				...baseAtt,
				id: 'att-wait-c2',
				change_id: 'ch-gw-v2-sdk',
				stage_id: 'pr_review_wait',
				stage_kind: 'wait',
				attempt_no: 2,
				parent_attempt_id: 'att-wait-c1'
			}
		);
		snap.external_waits = [
			{
				id: 'wait-cycle-1',
				run_id: runId,
				attempt_id: 'att-wait-c1',
				plugin_id: 'github',
				status: 'resolved',
				sensor_config_json: '{}',
				created_at_ms: 1700000000000,
				resolved_at_ms: 1700000001000,
				consumed_at_ms: 1700000001000
			},
			{
				id: 'wait-cycle-2',
				run_id: runId,
				attempt_id: 'att-wait-c2',
				plugin_id: 'github',
				status: 'resolved',
				sensor_config_json: '{}',
				created_at_ms: 1700000004000,
				resolved_at_ms: 1700000006000,
				consumed_at_ms: 1700000006000
			}
		];
		const c1Only = buildDecisionTrail({
			snapshot: snap,
			runId,
			selectedAttemptId: 'att-wait-c1',
			includeParents: false
		}).filter((i) => i.kind === 'pr_feedback');
		expect(c1Only).toHaveLength(1);
		expect(c1Only[0].headline).toContain('@alice');

		const c2WithParents = buildDecisionTrail({
			snapshot: snap,
			runId,
			selectedAttemptId: 'att-wait-c2',
			includeParents: true
		}).filter((i) => i.kind === 'pr_feedback');
		expect(c2WithParents).toHaveLength(2);

		// Unconsumed feedback (consumed_by_wait_id: null) appears in run-wide trail, NOT unrelated stage-only trails!
		snap.external_events.push({
			id: 'ev-unconsumed',
			provider: 'github',
			repo_id: 'repo-atlas-sdk',
			pr_number: 102,
			external_event_id: 'comment:99',
			event_type: 'review_comment',
			head_sha: '4c3b2a109f8e7d6c5b4a32109f8e7d6c5b4a3210',
			payload_json: JSON.stringify({
				type: 'pr_review_comment',
				change_id: 'ch-gw-v2-sdk',
				author: 'carol',
				body: 'Observed during takeover',
				comment_url: null,
				ts_ms: 1700000009000
			}),
			observed_at_ms: 1700000009000,
			consumed_by_wait_id: null
		});
		const c1StillScoped = buildDecisionTrail({
			snapshot: snap,
			runId,
			selectedAttemptId: 'att-wait-c1',
			includeParents: false
		}).filter((i) => i.kind === 'pr_feedback');
		expect(c1StillScoped).toHaveLength(1);
		const runWideAll = buildDecisionTrail({
			snapshot: snap,
			runId,
			selectedAttemptId: null,
			includeParents: true
		}).filter((i) => i.kind === 'pr_feedback');
		expect(runWideAll).toHaveLength(3);
	});

	it('shows audit actor, action, outcome and reason only on the target run', () => {
		const snapshot = createStaticDemoSnapshot();
		const runId = 'run-atlas-stacked-v2';
		const entry = {
			id: 'audit-1', actor_token_id: 't1', actor_label: 'On call', actor_scope: 'operator',
			run_id: runId, action: 'unblock:retry_stage', outcome: 'rejected', reason: 'Retry stalled work',
			attempt_id: null, gate_id: null, wait_id: null, created_at_ms: 100, details_json: '{}'
		};
		snapshot.operator_audit_log = [entry, { ...entry, id: 'other', run_id: 'other-run' }];
		const trail = buildDecisionTrail({ snapshot, runId, selectedAttemptId: null, includeParents: false });
		expect(trail.filter((i) => i.kind === 'operator_audit')).toMatchObject([
			{ headline: 'On call · unblock:retry_stage · rejected', detail: 'Retry stalled work' }
		]);
	});

	it('surfaces persisted UI steerings, follow-ups, and handback notes in Decision Trail (Phase D3 #13)', () => {
		const snap = createStaticDemoSnapshot();
		const runId = 'run-atlas-stacked-v2';
		const firstAtt = snap.stage_attempts.find((a) => a.run_id === runId)!;
		snap.run_comments = [
			...(snap.run_comments ?? []),
			{
				id: 'rc-steer-1',
				run_id: runId,
				requirement_id: 'req-atlas-gw',
				stage_id: firstAtt.stage_id,
				attempt_id: firstAtt.id,
				body: '[steer:interrupt] Keep API backwards compatible',
				created_at_ms: 1700000010000
			},
			{
				id: 'rc-hb-1',
				run_id: runId,
				requirement_id: 'req-atlas-gw',
				stage_id: firstAtt.stage_id,
				attempt_id: firstAtt.id,
				body: '[handback] Resolved local port conflict',
				created_at_ms: 1700000020000
			}
		];
		const trail = buildDecisionTrail({
			snapshot: snap,
			runId,
			selectedAttemptId: firstAtt.id,
			includeParents: false
		});
		const steer = trail.find((i) => i.kind === 'operator_steer');
		const handback = trail.find((i) => i.kind === 'operator_handback');
		expect(steer?.kindLabel).toBe('Live Steer');
		expect(steer?.detail).toBe('Keep API backwards compatible');
		expect(handback?.kindLabel).toBe('Handback Note');
		expect(handback?.detail).toBe('Resolved local port conflict');
		expect(isStageAuditCommentBody('[steer:interrupt] hi')).toBe(true);
		expect(isStageAuditCommentBody('[handback] done')).toBe(true);
		expect(isStageAuditCommentBody('Regular operator comment')).toBe(false);

		const briefMd = formatFullBriefMarkdown({
			title: 'Architecture Brief',
			goal: 'Align on schema',
			tray: {
				running_summary: 'Summary line',
				key_context: ['ctx-1'],
				open_questions: ['Open Q1']
			},
			chunks: [
				{
					title: 'Storage',
					main_point: 'Use SQLite',
					purpose: null,
					key_points: ['WAL mode'],
					details: null,
					remember: ['Atomic writes'],
					questions: [
						{
							id: 'q1',
							question: 'Keep SQLite?',
							context: null,
							multi_select: false,
							options: [
								{ label: 'Yes', description: 'Local first', recommended: true, tradeoffs: [] }
							]
						}
					]
				}
			],
			summary_questions: [
				{
					id: 'sq1',
					question: 'Proceed?',
					context: null,
					multi_select: false,
					options: []
				}
			]
		});
		expect(briefMd).toContain('Open Q1');
		expect(briefMd).toContain('Keep SQLite?');
		expect(briefMd).toContain('Proceed?');
	});
});
