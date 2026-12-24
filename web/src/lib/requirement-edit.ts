import type {
	PatchRequirementRequest,
	Requirement,
	RequirementPriority,
	RequirementWorkKind
} from './generated';

export interface RequirementEditDraft {
	title: string;
	description: string;
	work_kind: RequirementWorkKind;
	priority: RequirementPriority;
	labels: string[];
	target_repo_ids: string[];
	preferred_workflow_id: string;
	preferred_harness_id: string;
}

const utf8Encoder = new TextEncoder();

export function utf8ByteLength(value: string): number {
	return utf8Encoder.encode(value).length;
}

/**
 * Mirror Rust `str::trim()` (Unicode `White_Space`, including U+0085 and excluding U+FEFF).
 */
export function rustTrim(value: string): string {
	return value.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, '');
}

/** Mirror `crates/factory-daemon/src/state.rs::validate_safe_id`. */
export function isValidSafeId(value: string): boolean {
	return (
		value.length >= 1 &&
		value.length <= 128 &&
		/^[A-Za-z0-9._-]+$/.test(value) &&
		value !== '.' &&
		value !== '..' &&
		!value.includes('..')
	);
}

/**
 * Mirror `crates/factory-daemon/src/routes.rs::normalize_requirement_labels` 1:1
 * (max 32 labels, each trimmed 1..=64 UTF-8 bytes with no control characters, exact deduplication).
 */
export function normalizeRequirementLabels(
	labels: readonly string[]
): { ok: true; labels: string[] } | { ok: false; error: string } {
	if (labels.length > 32) {
		return { ok: false, error: 'requirements may specify at most 32 labels' };
	}
	const out: string[] = [];
	for (const raw of labels) {
		const trimmed = rustTrim(raw);
		const hasControl = [...trimmed].some((ch) => {
			const cp = ch.codePointAt(0) ?? 0;
			return cp <= 0x1f || (cp >= 0x7f && cp <= 0x9f);
		});
		if (!trimmed || utf8ByteLength(trimmed) > 64 || hasControl) {
			return { ok: false, error: 'each label must be 1..=64 non-control characters' };
		}
		if (!out.includes(trimmed)) {
			out.push(trimmed);
		}
	}
	return { ok: true, labels: out };
}

export function normalizeOptionalPreferenceId(raw: string | null | undefined): string | null {
	const trimmed = rustTrim(raw ?? '');
	return trimmed.length > 0 ? trimmed : null;
}

/**
 * Capture an immutable baseline draft when opening the Edit Queued Requirement dialog
 * so saving produces a dirty-field-only PATCH (Track 1B PR 2 P1 #2).
 */
export function createRequirementEditBaseline(req: Requirement): RequirementEditDraft {
	return {
		title: req.title,
		description: req.description,
		work_kind: req.work_kind,
		priority: req.priority,
		labels: [...(req.labels ?? [])],
		target_repo_ids: [...(req.target_repo_ids ?? [])],
		preferred_workflow_id: req.preferred_workflow_id ?? '',
		preferred_harness_id: req.preferred_harness_id ?? ''
	};
}

function sameStringArray(a: readonly string[], b: readonly string[]): boolean {
	if (a.length !== b.length) return false;
	for (let i = 0; i < a.length; i += 1) {
		if (a[i] !== b[i]) return false;
	}
	return true;
}

/**
 * Build a partial `PatchRequirementRequest` containing ONLY fields modified relative to `baseline`.
 * - Untouched fields (including untouched comma-containing labels) are omitted so concurrent
 *   tracker/operator updates over SSE are never overwritten.
 * - Explicit clears of `preferred_workflow_id` / `preferred_harness_id` emit `null`; untouched
 *   preferences are omitted.
 * - Empty `target_repo_ids` (`[]`) is explicitly permitted for queued requirements (`api.rs:284-286`).
 */
export function buildDirtyRequirementPatch(
	baseline: RequirementEditDraft,
	draft: RequirementEditDraft
): { ok: true; patch: PatchRequirementRequest; hasChanges: boolean } | { ok: false; error: string } {
	const patch: PatchRequirementRequest = {};
	let hasChanges = false;

	const baseTitle = rustTrim(baseline.title);
	const nextTitle = rustTrim(draft.title);
	if (draft.title !== baseline.title && nextTitle !== baseTitle) {
		if (!nextTitle || utf8ByteLength(nextTitle) > 300) {
			return {
				ok: false,
				error: 'requirement title must be 1..=300 non-empty characters'
			};
		}
		patch.title = nextTitle;
		hasChanges = true;
	} else if (!nextTitle) {
		return {
			ok: false,
			error: 'requirement title must be 1..=300 non-empty characters'
		};
	}

	const nextDesc = rustTrim(draft.description);
	if (draft.description !== baseline.description) {
		if (utf8ByteLength(nextDesc) > 65_536) {
			return { ok: false, error: 'requirement description exceeds 65536 bytes' };
		}
		patch.description = nextDesc;
		hasChanges = true;
	}

	if (draft.work_kind !== baseline.work_kind) {
		patch.work_kind = draft.work_kind;
		hasChanges = true;
	}

	if (draft.priority !== baseline.priority) {
		patch.priority = draft.priority;
		hasChanges = true;
	}

	if (!sameStringArray(baseline.labels, draft.labels)) {
		const normalized = normalizeRequirementLabels(draft.labels);
		if (!normalized.ok) return normalized;
		patch.labels = normalized.labels;
		hasChanges = true;
	}

	if (!sameStringArray(baseline.target_repo_ids, draft.target_repo_ids)) {
		patch.target_repo_ids = [...draft.target_repo_ids];
		hasChanges = true;
	}

	const baseWf = normalizeOptionalPreferenceId(baseline.preferred_workflow_id);
	const nextWf = normalizeOptionalPreferenceId(draft.preferred_workflow_id);
	if (nextWf !== baseWf) {
		patch.preferred_workflow_id = nextWf;
		hasChanges = true;
	}

	const baseHarness = normalizeOptionalPreferenceId(baseline.preferred_harness_id);
	const nextHarness = normalizeOptionalPreferenceId(draft.preferred_harness_id);
	if (nextHarness !== baseHarness) {
		patch.preferred_harness_id = nextHarness;
		hasChanges = true;
	}

	return { ok: true, patch, hasChanges };
}

/**
 * Safely reconcile per-run operator comment drafts after an async `addRunComment` resolves
 * (Track 1B PR 2 P1 #3): clears ONLY `submittedRunId`'s draft and ONLY if the user has not
 * edited it while the request was in flight, never touching another run's draft!
 */
export function reconcileCommentDraftAfterSave(
	draftsByRun: Readonly<Record<string, string>>,
	submittedRunId: string,
	submittedRawDraft: string
): Record<string, string> {
	if (draftsByRun[submittedRunId] !== submittedRawDraft) {
		return { ...draftsByRun };
	}
	return {
		...draftsByRun,
		[submittedRunId]: ''
	};
}
