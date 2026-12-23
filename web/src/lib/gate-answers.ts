import type { AskQuestion, JsonValue } from '$lib/generated';

export interface GateQuestionDraftState {
	selected: Record<string, string[]>;
	custom: Record<string, string>;
}

export function questionDraftKey(gateId: string, questionId: string): string {
	return `${gateId}:${questionId}`;
}

export function questionHasExplicitAnswer(
	state: GateQuestionDraftState,
	gateId: string,
	q: AskQuestion
): boolean {
	const key = questionDraftKey(gateId, q.id);
	const chosen = state.selected[key] ?? [];
	const typed = (state.custom[key] ?? '').trim();
	return chosen.length > 0 || typed.length > 0;
}

/**
 * Canonical `{ selected, custom }` question answer representation shared across both the full
 * `/runs/{id}` view and the Board `TaskSideDrawer` (PR 1 P1 #7).
 */
export function collectQuestionAnswer(
	state: GateQuestionDraftState,
	gateId: string,
	q: AskQuestion
): JsonValue {
	const key = questionDraftKey(gateId, q.id);
	return {
		selected: state.selected[key] ?? [],
		custom: (state.custom[key] ?? '').trim() || null
	};
}

export function buildAskGateResponse(
	state: GateQuestionDraftState,
	gateId: string,
	questions: AskQuestion[]
): JsonValue {
	const answers: Record<string, JsonValue> = {};
	for (const q of questions) {
		answers[q.id] = collectQuestionAnswer(state, gateId, q);
	}
	return { answers };
}

export function buildGrillGateResponse(
	state: GateQuestionDraftState,
	gateId: string,
	q: AskQuestion
): JsonValue {
	return {
		answer: collectQuestionAnswer(state, gateId, q)
	};
}

export function buildBriefGateResponse(
	state: GateQuestionDraftState,
	gateId: string,
	allQuestions: AskQuestion[],
	notes: string
): JsonValue {
	const answers: Record<string, JsonValue> = {};
	for (const q of allQuestions) {
		if (questionHasExplicitAnswer(state, gateId, q)) {
			answers[q.id] = collectQuestionAnswer(state, gateId, q);
		}
	}
	return {
		answers,
		notes: notes.trim() || null
	};
}
