import { describe, expect, it } from 'vitest';
import type { AskQuestion } from '$lib/generated';
import {
	buildAskGateResponse,
	buildBriefGateResponse,
	buildGrillGateResponse,
	questionHasExplicitAnswer,
	type GateQuestionDraftState
} from './gate-answers';

const Q1: AskQuestion = {
	id: 'q1',
	question: 'Pick database?',
	context: null,
	multi_select: false,
	options: [
		{ label: 'SQLite', description: 'Local', recommended: true, tradeoffs: [] },
		{ label: 'Postgres', description: 'Server', recommended: false, tradeoffs: [] }
	]
};

const Q2: AskQuestion = {
	id: 'q2',
	question: 'Extra checks?',
	context: null,
	multi_select: true,
	options: [
		{ label: 'Lint', description: '', recommended: true, tradeoffs: [] },
		{ label: 'E2E', description: '', recommended: false, tradeoffs: [] }
	]
};

describe('gate-answers canonical { selected, custom } payload builder (PR 1)', () => {
	it('serializes Ask answers with both selected option and custom text preserved', () => {
		const state: GateQuestionDraftState = {
			selected: { 'g1:q1': ['SQLite'], 'g1:q2': ['Lint', 'E2E'] },
			custom: { 'g1:q1': 'with WAL enabled' }
		};
		expect(questionHasExplicitAnswer(state, 'g1', Q1)).toBe(true);
		expect(buildAskGateResponse(state, 'g1', [Q1, Q2])).toEqual({
			answers: {
				q1: { selected: ['SQLite'], custom: 'with WAL enabled' },
				q2: { selected: ['Lint', 'E2E'], custom: null }
			}
		});
	});

	it('serializes Grill decision under `answer` with { selected, custom } shape', () => {
		const state: GateQuestionDraftState = {
			selected: { 'g2:q1': ['Postgres'] },
			custom: {}
		};
		expect(buildGrillGateResponse(state, 'g2', Q1)).toEqual({
			answer: { selected: ['Postgres'], custom: null }
		});
	});

	it('serializes Brief answers for answered chunk/summary questions alongside notes', () => {
		const state: GateQuestionDraftState = {
			selected: { 'g3:q1': ['SQLite'] },
			custom: {}
		};
		expect(buildBriefGateResponse(state, 'g3', [Q1, Q2], '  Looks solid  ')).toEqual({
			answers: {
				q1: { selected: ['SQLite'], custom: null }
			},
			notes: 'Looks solid'
		});
	});
});
