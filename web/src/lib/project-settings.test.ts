import { describe, expect, it } from 'vitest';
import type { Project, Repository } from '$lib/generated';
import {
	applyLocalFieldEdit,
	buildDirtyProjectPatch,
	buildDirtyRepoPatch,
	draftFromProject,
	filterActiveConflicts,
	getDirtyProjectFields,
	reconcileProjectSnapshotUpdate
} from './project-settings';

function makeProject(overrides: Partial<Project> = {}): Project {
	return {
		id: 'proj-1',
		slug: 'delta',
		name: 'Delta',
		workflow_id: 'feature-sdlc-v2',
		memory_root: '/tmp/memory',
		trust_project_pi: true,
		trust_project_workflows: false,
		strict_arch_blocking: false,
		pr_auto_reply: true,
		tracker_link: null,
		workflow_param_defaults: {},
		memory_templates: [],
		default_harness_id: 'pi-plain',
		pr_plugin_id: null,
		created_at_ms: 1000,
		...overrides
	};
}

function makeRepo(overrides: Partial<Repository> = {}): Repository {
	return {
		id: 'repo-1',
		project_id: 'proj-1',
		slug: 'api',
		local_path: '/tmp/repo',
		git_url: null,
		rel_path: null,
		default_branch: 'main',
		arch_role: 'service',
		in_repo_memory_paths: ['AGENTS.md'],
		approval_policy: 'allow_green_without_review_rule',
		delivery_mode: 'auto',
		pr_plugin_id: null,
		...overrides
	};
}

describe('project-settings draft reconciliation (Phase D)', () => {
	it('preserves subscription order and local edits across concurrent roster updates', () => {
		const base = draftFromProject(makeProject({ memory_templates: ['ui', 'api'] }));
		const local = { ...base, memory_templates: ['api', 'ui'] };
		const remote = { ...base, memory_templates: [] };
		expect(buildDirtyProjectPatch(base, { ...base, memory_templates: ['ui', 'api'] })).toEqual({});
		expect(buildDirtyProjectPatch(base, remote)).toEqual({ memory_templates: [] });
		expect(reconcileProjectSnapshotUpdate(base, base, remote).draft.memory_templates).toEqual([]);
		const result = reconcileProjectSnapshotUpdate(base, local, remote);
		expect(result.conflictedFields).toEqual(['memory_templates']);
		expect(buildDirtyProjectPatch(result.baseline, result.draft)).toEqual({ memory_templates: ['api', 'ui'] });
		expect(reconcileProjectSnapshotUpdate(base, local, { ...local, memory_templates: ['api', 'ui'] }).conflictedFields).toEqual([]);
	});

	it('refreshes untouched fields from SSE without making a clean form appear dirty', () => {
		const initial = draftFromProject(makeProject({ trust_project_pi: true }));
		const remote = draftFromProject(makeProject({ trust_project_pi: false, name: 'Delta v2' }));

		const reconciled = reconcileProjectSnapshotUpdate(initial, { ...initial }, remote);
		expect(reconciled.conflictedFields).toEqual([]);
		expect(reconciled.draft.trust_project_pi).toBe(false);
		expect(reconciled.draft.name).toBe('Delta v2');
		expect(getDirtyProjectFields(reconciled.baseline, reconciled.draft)).toEqual([]);
	});

	it('preserves dirty name edits while adopting remote policy changes and submits only dirty fields', () => {
		const baseline = draftFromProject(makeProject({ name: 'Delta', trust_project_pi: true }));
		const draft = { ...baseline, name: 'Delta Renamed' };
		const remote = draftFromProject(makeProject({ name: 'Delta', trust_project_pi: false }));

		const reconciled = reconcileProjectSnapshotUpdate(
			baseline,
			draft,
			remote,
			new Set(['name'])
		);
		expect(reconciled.conflictedFields).toEqual([]);
		expect(reconciled.draft.name).toBe('Delta Renamed');
		expect(reconciled.draft.trust_project_pi).toBe(false);

		const patch = buildDirtyProjectPatch(reconciled.baseline, reconciled.draft);
		expect(patch).toEqual({ name: 'Delta Renamed' });
		expect('trust_project_pi' in patch).toBe(false);
	});

	it('preserves a toggle-back made during an in-flight save when SSE delivers the prior save result', () => {
		// Start false -> user enables true -> saves -> immediately toggles back to false before SSE arrives.
		const baseline = draftFromProject(makeProject({ trust_project_pi: false }));
		const draftAfterToggleBack = { ...baseline, trust_project_pi: false };
		const touched = new Set<'trust_project_pi'>(['trust_project_pi']);
		const remoteFromInFlightSave = draftFromProject(makeProject({ trust_project_pi: true }));

		const reconciled = reconcileProjectSnapshotUpdate(
			baseline,
			draftAfterToggleBack,
			remoteFromInFlightSave,
			touched
		);
		// Newer local edit (`false`) MUST survive SSE acknowledgement (`true`) and stay dirty!
		expect(reconciled.draft.trust_project_pi).toBe(false);
		expect(reconciled.baseline.trust_project_pi).toBe(true);
		expect(buildDirtyProjectPatch(reconciled.baseline, reconciled.draft)).toEqual({
			trust_project_pi: false
		});
	});

	it('surfaces conflicts on concurrent remote edits and clears them once draft matches baseline', () => {
		const baseline = draftFromProject(makeProject({ name: 'Delta' }));
		const draft = { ...baseline, name: 'My Local Rename' };
		const remote = draftFromProject(makeProject({ name: 'Other Operator Rename' }));

		const reconciled = reconcileProjectSnapshotUpdate(
			baseline,
			draft,
			remote,
			new Set(['name'])
		);
		expect(reconciled.conflictedFields).toEqual(['name']);
		expect(
			filterActiveConflicts(reconciled.conflictedFields, reconciled.baseline, reconciled.draft)
		).toEqual(['name']);

		// Once user aligns draft with remote baseline, applyLocalFieldEdit clears BOTH stored conflict
		// AND local ownership so editing again later does NOT resurrect the old conflict warning!
		const resolvedDraft = { ...reconciled.draft, name: 'Other Operator Rename' };
		const afterResolve = applyLocalFieldEdit(
			'name',
			reconciled.baseline,
			resolvedDraft,
			new Set(['name']),
			reconciled.conflictedFields,
			false
		);
		expect(afterResolve.conflictedFields).toEqual([]);
		expect(afterResolve.locallyTouched.has('name')).toBe(false);

		const editedAgain = { ...resolvedDraft, name: 'Fresh Edit Later' };
		const afterSecondEdit = applyLocalFieldEdit(
			'name',
			reconciled.baseline,
			editedAgain,
			afterResolve.locallyTouched,
			afterResolve.conflictedFields,
			false
		);
		expect(afterSecondEdit.conflictedFields).toEqual([]);
		expect(
			filterActiveConflicts(afterSecondEdit.conflictedFields, reconciled.baseline, editedAgain)
		).toEqual([]);
	});

	it('prunes local ownership when SSE converges onto the local edit so later remote updates adopt cleanly', () => {
		const baseline = draftFromProject(makeProject({ name: 'Delta' }));
		const draft = { ...baseline, name: 'Shared Target Name' };

		// Step 1: Remote SSE independently converges to 'Shared Target Name'.
		const remoteMatch = draftFromProject(makeProject({ name: 'Shared Target Name' }));
		const r1 = reconcileProjectSnapshotUpdate(
			baseline,
			draft,
			remoteMatch,
			new Set(['name']),
			false
		);
		expect(r1.conflictedFields).toEqual([]);
		expect(r1.locallyTouched.has('name')).toBe(false);
		expect(getDirtyProjectFields(r1.baseline, r1.draft)).toEqual([]);

		// Step 2: Later remote SSE changes name again — must adopt cleanly without false conflict!
		const remoteNext = draftFromProject(makeProject({ name: 'Later Remote Name' }));
		const r2 = reconcileProjectSnapshotUpdate(
			r1.baseline,
			r1.draft,
			remoteNext,
			r1.locallyTouched,
			false
		);
		expect(r2.conflictedFields).toEqual([]);
		expect(r2.draft.name).toBe('Later Remote Name');
		expect(getDirtyProjectFields(r2.baseline, r2.draft)).toEqual([]);
	});

	it('emits null for default_harness_id when cleared back to inherit Global Default', () => {
		const baseline = draftFromProject(makeProject({ default_harness_id: 'pi-gw' }));
		const draft = { ...baseline, default_harness_id: '' };

		expect(buildDirtyProjectPatch(baseline, draft)).toEqual({
			default_harness_id: null
		});
	});

	it('submits only locally modified repository fields and never overwrites an untouched arch_role', () => {
		const repo = makeRepo({
			default_branch: 'main',
			arch_role: 'service',
			in_repo_memory_paths: ['AGENTS.md']
		});

		expect(
			buildDirtyRepoPatch(repo, {
				default_branch: 'main',
				arch_role: 'service',
				in_repo_memory_paths: ['AGENTS.md'],
				approval_policy: 'allow_green_without_review_rule',
				delivery_mode: 'auto',
				pr_plugin_id: ''
			})
		).toEqual({});

		const branchOnlyPatch = buildDirtyRepoPatch(repo, {
			default_branch: 'develop',
			arch_role: 'service',
			in_repo_memory_paths: ['AGENTS.md'],
			approval_policy: 'allow_green_without_review_rule',
			delivery_mode: 'auto',
			pr_plugin_id: ''
		});
		expect(branchOnlyPatch).toEqual({ default_branch: 'develop' });
		expect('arch_role' in branchOnlyPatch).toBe(false);
		expect('in_repo_memory_paths' in branchOnlyPatch).toBe(false);
		expect('approval_policy' in branchOnlyPatch).toBe(false);

		const policyOnlyPatch = buildDirtyRepoPatch(repo, {
			default_branch: 'main',
			arch_role: 'service',
			in_repo_memory_paths: ['AGENTS.md'],
			approval_policy: 'require_approved',
			delivery_mode: 'auto',
			pr_plugin_id: ''
		});
		expect(policyOnlyPatch).toEqual({ approval_policy: 'require_approved' });

		// Phase D6: Explicit PR plugin binding & clearing back to null
		const pluginPatch = buildDirtyRepoPatch(repo, {
			default_branch: 'main',
			arch_role: 'service',
			in_repo_memory_paths: ['AGENTS.md'],
			approval_policy: 'allow_green_without_review_rule',
			delivery_mode: 'auto',
			pr_plugin_id: 'github-work'
		});
		expect(pluginPatch).toEqual({ pr_plugin_id: 'github-work' });

		const boundRepo = makeRepo({ pr_plugin_id: 'github-work' });
		const clearPluginPatch = buildDirtyRepoPatch(boundRepo, {
			default_branch: 'main',
			arch_role: 'service',
			in_repo_memory_paths: ['AGENTS.md'],
			approval_policy: 'allow_green_without_review_rule',
			delivery_mode: 'auto',
			pr_plugin_id: ''
		});
		expect(clearPluginPatch).toEqual({ pr_plugin_id: null });
	});
});
