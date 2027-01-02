import { KANBAN_COLUMNS, resolveRunColumn } from '$lib/board';
import type {
	Change,
	GateRecord,
	Plan,
	Requirement,
	ResolvedPersona,
	Run,
	StageAttempt
} from '$lib/generated';

export type AttentionTone = 'red' | 'yellow' | 'mauve';

export interface TaskDisplaySummary {
	headline: string;
	stageDisplay: string;
	activePersonaName: string | null;
	attentionBadge: { label: string; tone: AttentionTone } | null;
	progress: {
		label: string;
		percent: number;
	};
}

const FRIENDLY_STAGE_NAMES: Record<string, string> = {
	enqueue: 'Triage & Enqueue',
	discover: 'Discovery',
	discuss: 'Architecture Discussion',
	plan: 'Planning',
	plan_signoff: 'Plan Sign-Off',
	execute_changes: 'Change Delivery',
	implement: 'Implementation',
	test_review: 'Test & Review',
	pr_signoff: 'PR Sign-Off',
	push_pr: 'Push PR',
	pr_review_wait: 'Waiting on PR Review',
	merge: 'Merge',
	conflict_resolve: 'Conflict Resolution',
	merge_verify: 'Merge Verification',
	doc: 'Living Docs',
	'factory-controller-recover': 'Controller Recovery'
};

export type AttemptTerminalState = 'live' | 'archive' | 'hidden';

/**
 * Strict availability rule for the Terminal / Live Terminal button (Item #6):
 * - `'hidden'` for non-harness stages (`human`, `wait`, `change_loop`) and unstarted `queued` harness attempts.
 * - `'live'` ONLY for `harness` stages with a live `mux_handle` in `running | paused_for_takeover`.
 * - `'archive'` for harness stages that have started/finished (or exited with output history).
 */
export function getAttemptTerminalState(
	attempt: StageAttempt | null | undefined
): AttemptTerminalState {
	if (!attempt || attempt.stage_kind !== 'harness') {
		return 'hidden';
	}
	if (
		attempt.mux_handle !== null &&
		(attempt.status === 'running' || attempt.status === 'paused_for_takeover')
	) {
		return 'live';
	}
	if (
		attempt.status === 'queued' &&
		attempt.mux_handle === null &&
		attempt.ended_at_ms === null &&
		attempt.last_event_offset === 0
	) {
		return 'hidden';
	}
	return 'archive';
}

export function formatFriendlyStageName(stageId: string, stageLabel?: string | null): string {
	const cleanedLabel = stageLabel?.trim();
	if (cleanedLabel && cleanedLabel !== stageId) {
		return cleanedLabel;
	}
	if (FRIENDLY_STAGE_NAMES[stageId]) {
		return FRIENDLY_STAGE_NAMES[stageId];
	}
	return stageId
		.replace(/^[$_]+/, '')
		.replace(/[-_]+/g, ' ')
		.replace(/\b\w/g, (c) => c.toUpperCase());
}

export function buildTaskDisplaySummary(params: {
	run: Run;
	requirement: Requirement | undefined;
	activePlan: Plan | undefined;
	changes: Change[];
	attempts: StageAttempt[];
	pendingGates: GateRecord[];
	personas: ResolvedPersona[];
	/** Authoritative PR restack/merge conflict signal computed by `board.ts` (never conflating general `needs_intervention` with merge conflicts!). */
	hasConflict?: boolean;
}): TaskDisplaySummary {
	const { run, activePlan, changes, attempts, pendingGates, personas } = params;
	const latestAttempt = attempts.length > 0 ? attempts[attempts.length - 1] : undefined;
	const stageId = latestAttempt?.stage_id ?? run.current_stage;
	const stageDisplay = formatFriendlyStageName(stageId, latestAttempt?.stage_label);

	const activePersona = latestAttempt?.persona_id
		? personas.find((p) => p.id === latestAttempt.persona_id)
		: undefined;
	const activePersonaName = activePersona?.name ?? latestAttempt?.persona_id ?? null;

	const mergedChanges = changes.filter((c) => c.status === 'merged').length;
	const hasConflict =
		params.hasConflict ??
		changes.some(
			(c) => c.current_stage === 'conflict_resolve' || c.current_stage === 'merge_verify'
		);

	// Compute progress bar: Change-based when an active multi-Change Plan exists; otherwise semantic column progress.
	let progress: { label: string; percent: number };
	if (run.status === 'completed') {
		progress = {
			label:
				activePlan && changes.length > 0
					? `${mergedChanges}/${changes.length} Changes merged`
					: 'Completed',
			percent: 100
		};
	} else if (activePlan && changes.length > 0) {
		const pct = Math.max(12, Math.round((mergedChanges / changes.length) * 100));
		progress = {
			label: `${mergedChanges}/${changes.length} Changes merged`,
			percent: Math.min(100, pct)
		};
	} else {
		const col = resolveRunColumn(run, latestAttempt);
		const colIdx = Math.max(
			0,
			KANBAN_COLUMNS.findIndex((c) => c.id === col)
		);
		const stepNo = colIdx + 1;
		const totalSteps = KANBAN_COLUMNS.length;
		progress = {
			label: `Step ${stepNo} of ${totalSteps} · ${stageDisplay}`,
			percent: Math.round((stepNo / totalSteps) * 100)
		};
	}

	// Determine attention badge & plain-English headline in strict priority order.
	if (run.status === 'paused_for_takeover') {
		return {
			headline: 'Paused — you have live control in Rex',
			stageDisplay,
			activePersonaName,
			attentionBadge: { label: 'Human Takeover', tone: 'mauve' },
			progress
		};
	}

	if (run.status === 'needs_intervention') {
		return {
			headline: hasConflict
				? 'Merge conflict needs your attention'
				: 'Needs your intervention — review reason & recover',
			stageDisplay,
			activePersonaName,
			attentionBadge: { label: hasConflict ? 'Merge Conflict' : 'Needs Intervention', tone: 'red' },
			progress
		};
	}

	if (pendingGates.length > 0) {
		const gate = pendingGates[0];
		switch (gate.gate_type) {
			case 'harness_selection':
				return {
					headline: 'Choose a compatible harness to continue',
					stageDisplay,
					activePersonaName,
					attentionBadge: { label: 'Select Harness', tone: 'yellow' },
					progress
				};
			case 'human_stage_decision':
				return {
					headline: `Waiting for your sign-off on ${stageDisplay}`,
					stageDisplay,
					activePersonaName,
					attentionBadge: { label: 'Sign-Off Needed', tone: 'yellow' },
					progress
				};
			case 'ask':
				return {
					headline: 'Agent has questions waiting for your answers',
					stageDisplay,
					activePersonaName,
					attentionBadge: { label: 'Questions Waiting', tone: 'yellow' },
					progress
				};
			case 'brief':
				return {
					headline: 'Briefing ready for your review & feedback',
					stageDisplay,
					activePersonaName,
					attentionBadge: { label: 'Brief Ready', tone: 'yellow' },
					progress
				};
			case 'grill':
				return {
					headline: 'Design pressure-test questions waiting for you',
					stageDisplay,
					activePersonaName,
					attentionBadge: { label: 'Grill Review', tone: 'yellow' },
					progress
				};
			case 'stage_approval':
				return {
					headline: `Approve ${stageDisplay} outputs to advance`,
					stageDisplay,
					activePersonaName,
					attentionBadge: { label: 'Approval Needed', tone: 'yellow' },
					progress
				};
		}
	}

	if (run.status === 'completed') {
		return {
			headline:
				activePlan && changes.length > 0
					? `Finished — ${mergedChanges} of ${changes.length} Changes merged`
					: 'Completed successfully',
			stageDisplay,
			activePersonaName,
			attentionBadge: null,
			progress
		};
	}

	if (run.status === 'cancelled') {
		return {
			headline: 'Cancelled',
			stageDisplay,
			activePersonaName,
			attentionBadge: null,
			progress
		};
	}

	if (run.status === 'failed') {
		return {
			headline: `Failed during ${stageDisplay}`,
			stageDisplay,
			activePersonaName,
			attentionBadge: { label: 'Failed', tone: 'red' },
			progress
		};
	}

	if (run.status === 'waiting_for_human') {
		return {
			headline: `Waiting for your input in ${stageDisplay}`,
			stageDisplay,
			activePersonaName,
			attentionBadge: { label: 'Waiting on You', tone: 'yellow' },
			progress
		};
	}

	if (hasConflict) {
		return {
			headline: `Merge conflict detected · ${stageDisplay}`,
			stageDisplay,
			activePersonaName,
			attentionBadge: { label: 'Merge Conflict', tone: 'red' },
			progress
		};
	}

	if (run.status === 'waiting_for_external') {
		return {
			headline: `Waiting on external checks (${stageDisplay})`,
			stageDisplay,
			activePersonaName,
			attentionBadge: null,
			progress
		};
	}

	if (stageId === 'factory-controller-recover') {
		return {
			headline: 'Factory Controller is diagnosing & repairing a blocker…',
			stageDisplay,
			activePersonaName,
			attentionBadge: null,
			progress
		};
	}

	if (run.status === 'running') {
		const actor = activePersonaName ? `${activePersonaName} is working on ` : 'Working on ';
		return {
			headline: `${actor}${stageDisplay}`,
			stageDisplay,
			activePersonaName,
			attentionBadge: null,
			progress
		};
	}

	return {
		headline: `Queued for ${stageDisplay}`,
		stageDisplay,
		activePersonaName,
		attentionBadge: null,
		progress
	};
}
