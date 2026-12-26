import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot } from './demo-snapshot';
import {
	buildDecisionTrail,
	classifyInteractiveSessionEntry,
	collectAttemptAncestry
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
	});
});
