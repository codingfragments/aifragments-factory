import type { Project, UpdateProjectRequest } from '$lib/generated';

export interface ProjectSettingsDraft {
	name: string;
	workflow_id: string;
	memory_root: string;
	default_harness_id: string;
	trust_project_pi: boolean;
	trust_project_workflows: boolean;
	strict_arch_blocking: boolean;
}

export type ProjectDraftField = keyof ProjectSettingsDraft;

const ALL_FIELDS: ProjectDraftField[] = [
	'name',
	'workflow_id',
	'memory_root',
	'default_harness_id',
	'trust_project_pi',
	'trust_project_workflows',
	'strict_arch_blocking'
];

export function draftFromProject(p: Project): ProjectSettingsDraft {
	return {
		name: p.name,
		workflow_id: p.workflow_id,
		memory_root: p.memory_root,
		default_harness_id: p.default_harness_id ?? '',
		trust_project_pi: p.trust_project_pi,
		trust_project_workflows: p.trust_project_workflows,
		strict_arch_blocking: p.strict_arch_blocking
	};
}

function normalizedValue<K extends ProjectDraftField>(
	draft: ProjectSettingsDraft,
	field: K
): ProjectSettingsDraft[K] {
	const v = draft[field];
	if (typeof v === 'string') {
		return v.trim() as ProjectSettingsDraft[K];
	}
	return v;
}

export function isFieldDirty(
	baseline: ProjectSettingsDraft,
	draft: ProjectSettingsDraft,
	field: ProjectDraftField
): boolean {
	return normalizedValue(draft, field) !== normalizedValue(baseline, field);
}

export function getDirtyProjectFields(
	baseline: ProjectSettingsDraft,
	draft: ProjectSettingsDraft
): ProjectDraftField[] {
	return ALL_FIELDS.filter((field) => isFieldDirty(baseline, draft, field));
}

/**
 * Reconcile a background SSE snapshot update for the currently open Project against the form's
 * loaded `baseline` and in-progress `draft`.
 *
 * - Clean fields silently adopt the fresh remote value (so untouched forms never look dirty).
 * - Dirty fields preserve the operator's local edit while advancing the baseline to remote; if the
 *   remote value differs from both the previous baseline and the local draft, the field is reported
 *   in `conflictedFields` so the UI can warn the operator before saving.
 */
export function reconcileProjectSnapshotUpdate(
	baseline: ProjectSettingsDraft,
	draft: ProjectSettingsDraft,
	remote: ProjectSettingsDraft
): {
	baseline: ProjectSettingsDraft;
	draft: ProjectSettingsDraft;
	conflictedFields: ProjectDraftField[];
} {
	const nextBaseline: ProjectSettingsDraft = { ...baseline };
	const nextDraft: ProjectSettingsDraft = { ...draft };
	const conflictedFields: ProjectDraftField[] = [];

	for (const field of ALL_FIELDS) {
		const dirty = isFieldDirty(baseline, draft, field);
		const remoteChanged = normalizedValue(remote, field) !== normalizedValue(baseline, field);
		if (!dirty) {
			(nextBaseline as Record<ProjectDraftField, unknown>)[field] = remote[field];
			(nextDraft as Record<ProjectDraftField, unknown>)[field] = remote[field];
		} else if (remoteChanged) {
			(nextBaseline as Record<ProjectDraftField, unknown>)[field] = remote[field];
			if (normalizedValue(draft, field) !== normalizedValue(remote, field)) {
				conflictedFields.push(field);
			}
		}
	}

	return {
		baseline: nextBaseline,
		draft: nextDraft,
		conflictedFields
	};
}

/**
 * Build a minimal partial `UpdateProjectRequest` containing ONLY locally edited fields so saving an
 * unrelated field (e.g. `name`) can never overwrite a concurrently updated policy toggle.
 */
export function buildDirtyProjectPatch(
	baseline: ProjectSettingsDraft,
	draft: ProjectSettingsDraft
): UpdateProjectRequest {
	const patch: UpdateProjectRequest = {};
	if (isFieldDirty(baseline, draft, 'name')) {
		patch.name = draft.name.trim();
	}
	if (isFieldDirty(baseline, draft, 'workflow_id')) {
		patch.workflow_id = draft.workflow_id;
	}
	if (isFieldDirty(baseline, draft, 'memory_root')) {
		patch.memory_root = draft.memory_root.trim();
	}
	if (isFieldDirty(baseline, draft, 'default_harness_id')) {
		const trimmed = draft.default_harness_id.trim();
		patch.default_harness_id = trimmed ? trimmed : null;
	}
	if (isFieldDirty(baseline, draft, 'trust_project_pi')) {
		patch.trust_project_pi = draft.trust_project_pi;
	}
	if (isFieldDirty(baseline, draft, 'trust_project_workflows')) {
		patch.trust_project_workflows = draft.trust_project_workflows;
	}
	if (isFieldDirty(baseline, draft, 'strict_arch_blocking')) {
		patch.strict_arch_blocking = draft.strict_arch_blocking;
	}
	return patch;
}
