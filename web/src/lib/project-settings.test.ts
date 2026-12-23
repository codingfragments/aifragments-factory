import { describe, expect, it } from 'vitest';
import type { Project } from '$lib/generated';
import {
	buildDirtyProjectPatch,
	draftFromProject,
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
		default_harness_id: 'pi-plain',
		created_at_ms: 1000,
		...overrides
	};
}

describe('project-settings draft reconciliation (Phase D)', () => {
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
		// Another operator disables `trust_project_pi` while we are renaming the project.
		const remote = draftFromProject(makeProject({ name: 'Delta', trust_project_pi: false }));

		const reconciled = reconcileProjectSnapshotUpdate(baseline, draft, remote);
		expect(reconciled.conflictedFields).toEqual([]);
		expect(reconciled.draft.name).toBe('Delta Renamed');
		expect(reconciled.draft.trust_project_pi).toBe(false);

		const patch = buildDirtyProjectPatch(reconciled.baseline, reconciled.draft);
		expect(patch).toEqual({ name: 'Delta Renamed' });
		expect('trust_project_pi' in patch).toBe(false);
	});

	it('surfaces a conflict when a remote SSE update changes an already-dirty field', () => {
		const baseline = draftFromProject(makeProject({ name: 'Delta' }));
		const draft = { ...baseline, name: 'My Local Rename' };
		const remote = draftFromProject(makeProject({ name: 'Other Operator Rename' }));

		const reconciled = reconcileProjectSnapshotUpdate(baseline, draft, remote);
		expect(reconciled.conflictedFields).toEqual(['name']);
		// Local edit is preserved so user can review and either save or reset.
		expect(reconciled.draft.name).toBe('My Local Rename');
		expect(buildDirtyProjectPatch(reconciled.baseline, reconciled.draft)).toEqual({
			name: 'My Local Rename'
		});
	});

	it('emits null for default_harness_id when cleared back to inherit Global Default', () => {
		const baseline = draftFromProject(makeProject({ default_harness_id: 'pi-gw' }));
		const draft = { ...baseline, default_harness_id: '' };

		expect(buildDirtyProjectPatch(baseline, draft)).toEqual({
			default_harness_id: null
		});
	});
});
