import type {
	Project,
	RepoApprovalPolicy,
	Repository,
	RepositoryDeliveryMode,
	UpdateProjectRequest,
	UpdateRepositorySettingsRequest
} from '$lib/generated';

export interface ProjectSettingsDraft {
	name: string;
	workflow_id: string;
	memory_root: string;
	memory_templates: string[];
	default_harness_id: string;
	pr_plugin_id: string;
	trust_project_pi: boolean;
	trust_project_workflows: boolean;
	strict_arch_blocking: boolean;
	pr_auto_reply: boolean;
}

export type ProjectDraftField = keyof ProjectSettingsDraft;

export interface RepoSettingsDraft {
	default_branch: string;
	arch_role: string;
	in_repo_memory_paths: string[];
	approval_policy: RepoApprovalPolicy;
	delivery_mode: RepositoryDeliveryMode;
	pr_plugin_id: string;
}

const ALL_FIELDS: ProjectDraftField[] = [
	'name',
	'workflow_id',
	'memory_root',
	'memory_templates',
	'default_harness_id',
	'pr_plugin_id',
	'trust_project_pi',
	'trust_project_workflows',
	'strict_arch_blocking',
	'pr_auto_reply'
];

export function draftFromProject(p: Project): ProjectSettingsDraft {
	return {
		name: p.name,
		workflow_id: p.workflow_id,
		memory_root: p.memory_root,
		memory_templates: [...p.memory_templates],
		default_harness_id: p.default_harness_id ?? '',
		pr_plugin_id: p.pr_plugin_id ?? '',
		trust_project_pi: p.trust_project_pi,
		trust_project_workflows: p.trust_project_workflows,
		strict_arch_blocking: p.strict_arch_blocking,
		pr_auto_reply: p.pr_auto_reply ?? true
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
	if (field === 'memory_templates') {
		const before = baseline.memory_templates;
		return before.length !== draft.memory_templates.length ||
			before.some((slug, index) => slug !== draft.memory_templates[index]);
	}
	return normalizedValue(draft, field) !== normalizedValue(baseline, field);
}

export function getDirtyProjectFields(
	baseline: ProjectSettingsDraft,
	draft: ProjectSettingsDraft
): ProjectDraftField[] {
	return ALL_FIELDS.filter((field) => isFieldDirty(baseline, draft, field));
}

export function filterActiveConflicts(
	conflictedFields: ProjectDraftField[],
	baseline: ProjectSettingsDraft,
	draft: ProjectSettingsDraft
): ProjectDraftField[] {
	return conflictedFields.filter((field) => isFieldDirty(baseline, draft, field));
}

/**
 * Update local ownership (`locallyTouched`) and stored `conflictedFields` after a local edit.
 *
 * When a field is edited back to match `baseline` OUTSIDE an in-flight save, it drops both local
 * ownership and any prior conflict marker so editing it again later cannot resurrect a stale
 * conflict warning or misclassify a future remote update. During an in-flight save, ownership is
 * retained so a toggle-back still beats an incoming SSE acknowledgement.
 */
export function applyLocalFieldEdit(
	field: ProjectDraftField,
	baseline: ProjectSettingsDraft,
	draft: ProjectSettingsDraft,
	locallyTouched: ReadonlySet<ProjectDraftField>,
	conflictedFields: ProjectDraftField[],
	isSaving: boolean
): {
	locallyTouched: Set<ProjectDraftField>;
	conflictedFields: ProjectDraftField[];
} {
	const nextTouched = new Set(locallyTouched);
	let nextConflicts = conflictedFields;
	if (!isSaving && !isFieldDirty(baseline, draft, field)) {
		nextTouched.delete(field);
		nextConflicts = conflictedFields.filter((f) => f !== field);
	} else {
		nextTouched.add(field);
	}
	return {
		locallyTouched: nextTouched,
		conflictedFields: nextConflicts
	};
}

/**
 * Reconcile a background SSE snapshot update for the currently open Project against the form's
 * loaded `baseline`, in-progress `draft`, and set of `locallyTouchedFields`.
 *
 * - Clean, untouched fields silently adopt the fresh remote value (so untouched forms never look dirty).
 * - Dirty OR locally touched fields (including a toggle-back made while a save is in flight!)
 *   preserve the operator's local edit while advancing the baseline to remote; if the remote value
 *   differs from both the previous baseline and the local draft, the field is reported in
 *   `conflictedFields`.
 */
export function reconcileProjectSnapshotUpdate(
	baseline: ProjectSettingsDraft,
	draft: ProjectSettingsDraft,
	remote: ProjectSettingsDraft,
	locallyTouchedFields: ReadonlySet<ProjectDraftField> = new Set(),
	isSaving = false
): {
	baseline: ProjectSettingsDraft;
	draft: ProjectSettingsDraft;
	conflictedFields: ProjectDraftField[];
	locallyTouched: Set<ProjectDraftField>;
} {
	const nextBaseline: ProjectSettingsDraft = { ...baseline };
	const nextDraft: ProjectSettingsDraft = { ...draft };
	const nextTouched = new Set(locallyTouchedFields);
	const conflictedFields: ProjectDraftField[] = [];

	for (const field of ALL_FIELDS) {
		const locallyOwned = isFieldDirty(baseline, draft, field) || locallyTouchedFields.has(field);
		const remoteChanged = isFieldDirty(baseline, remote, field);
		if (!locallyOwned) {
			(nextBaseline as Record<ProjectDraftField, unknown>)[field] = remote[field];
			(nextDraft as Record<ProjectDraftField, unknown>)[field] = remote[field];
		} else if (remoteChanged) {
			(nextBaseline as Record<ProjectDraftField, unknown>)[field] = remote[field];
			if (isFieldDirty(remote, draft, field)) {
				conflictedFields.push(field);
			}
		}
		// Outside an in-flight save, once a field converges to match its reconciled baseline,
		// drop stale local ownership so future remote SSE updates adopt cleanly without false conflict!
		if (!isSaving && !isFieldDirty(nextBaseline, nextDraft, field)) {
			nextTouched.delete(field);
		}
	}

	return {
		baseline: nextBaseline,
		draft: nextDraft,
		conflictedFields,
		locallyTouched: nextTouched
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
	if (isFieldDirty(baseline, draft, 'memory_templates')) {
		patch.memory_templates = [...draft.memory_templates];
	}
	if (isFieldDirty(baseline, draft, 'default_harness_id')) {
		const trimmed = draft.default_harness_id.trim();
		patch.default_harness_id = trimmed ? trimmed : null;
	}
	if (isFieldDirty(baseline, draft, 'pr_plugin_id')) {
		const trimmed = draft.pr_plugin_id.trim();
		patch.pr_plugin_id = trimmed ? trimmed : null;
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
	if (isFieldDirty(baseline, draft, 'pr_auto_reply')) {
		patch.pr_auto_reply = draft.pr_auto_reply;
	}
	return patch;
}

/**
 * Build a minimal partial `UpdateRepositorySettingsRequest` containing ONLY locally edited fields
 * so editing a repository's branch or memory paths never overwrites a concurrently updated `arch_role`.
 */
export function buildDirtyRepoPatch(
	repo: Repository,
	draft: RepoSettingsDraft
): UpdateRepositorySettingsRequest {
	const patch: UpdateRepositorySettingsRequest = {};
	const nextBranch = draft.default_branch.trim();
	const nextRole = draft.arch_role.trim();
	const prevPaths = repo.in_repo_memory_paths ?? [];
	const pathsChanged =
		draft.in_repo_memory_paths.length !== prevPaths.length ||
		draft.in_repo_memory_paths.some((p, i) => p !== prevPaths[i]);

	if (nextBranch !== repo.default_branch) {
		patch.default_branch = nextBranch;
	}
	if (nextRole !== repo.arch_role) {
		patch.arch_role = nextRole;
	}
	if (pathsChanged) {
		patch.in_repo_memory_paths = draft.in_repo_memory_paths;
	}
	if (draft.approval_policy !== (repo.approval_policy ?? 'allow_green_without_review_rule')) {
		patch.approval_policy = draft.approval_policy;
	}
	if (draft.delivery_mode !== (repo.delivery_mode ?? 'auto')) {
		patch.delivery_mode = draft.delivery_mode;
	}
	const nextPrPlugin = draft.pr_plugin_id.trim();
	const prevPrPlugin = (repo.pr_plugin_id ?? '').trim();
	if (nextPrPlugin !== prevPrPlugin) {
		patch.pr_plugin_id = nextPrPlugin ? nextPrPlugin : null;
	}
	return patch;
}
