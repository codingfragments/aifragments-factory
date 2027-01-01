import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_WORKFLOWS } from './demo-snapshot';
import {
	filterIntake,
	queuedRequirements,
	reconcileSelection,
	resolveQueuedWorkflow,
	sourcePlugin
} from './intake';

describe('intake', () => {
	it('excludes run-backed items and reconciles against the full queue after SSE replacement', () => {
		const snapshot = createStaticDemoSnapshot();
		const [first, second] = queuedRequirements(snapshot);
		const selection = new Set([first.id, second.id, 'removed']);
		snapshot.runs[0].requirement_id = first.id;
		const queue = queuedRequirements(structuredClone(snapshot));
		expect(queue.map((r) => r.id)).toEqual([second.id]);
		expect(reconcileSelection(selection, queue)).toEqual(new Set([second.id]));
		expect(selection.size).toBe(3);
	});

	it('distinguishes stored, inherited, legacy fallback and invalid settings', () => {
		const snapshot = createStaticDemoSnapshot();
		const req = queuedRequirements(snapshot).find((r) => r.preferred_workflow_id)!;
		const resolve = () => resolveQueuedWorkflow(req, snapshot, STATIC_DEMO_WORKFLOWS);
		expect(resolve()).toMatchObject({ source: 'explicit', ready: true });
		req.preferred_workflow_id = 'removed';
		expect(resolve().ready).toBe(false);
		req.preferred_workflow_id = null;
		expect(resolve()).toMatchObject({ source: 'project', id: 'feature-sdlc-v2', ready: true });
		const project = snapshot.projects.find((p) => p.id === req.project_id)!;
		project.workflow_id = 'bugfix-fast-v2';
		for (const preferred of ['', '   ', null]) {
			req.preferred_workflow_id = preferred;
			expect(resolve()).toMatchObject({ id: project.workflow_id, source: 'project' });
		}
		expect(resolveQueuedWorkflow(req, snapshot, []).ready).toBe(false);
		req.target_repo_ids = [snapshot.repositories.find((r) => r.project_id !== project.id)!.id];
		expect(resolve().ready).toBe(false);
		req.target_repo_ids = [];
		expect(resolve().warning).toContain('repositories');
	});

	it('combines filters, tokenized subsequence search and stable non-mutating sorts', () => {
		const snapshot = createStaticDemoSnapshot();
		const items = queuedRequirements(snapshot);
		const { projects } = snapshot;
		const [first, second] = items;
		second.external_ref!.source_plugin = ' Demo-Tracker ';
		expect(sourcePlugin(first)).toBe('manual');
		const project = projects.find((p) => p.id === second.project_id)!;
		project.name = 'Quartz';
		project.slug = 'zircon';
		second.slug = 'sapphire';
		expect(filterIntake(items, { query: 'qrtz zrcn spphr' }, projects)).toEqual([second]);
		const filters = {
			projectId: second.project_id,
			source: 'demo-tracker',
			priority: 'urgent',
			workKind: 'bug',
			label: 'billing',
			query: 'AT18 chkt'
		};
		expect(filterIntake(items, filters, projects)).toEqual([second]);
		for (const key of Object.keys(filters))
			expect(filterIntake(items, { ...filters, [key]: 'missing' }, projects)).toEqual([]);
		expect(filterIntake(items, { sort: 'priority' }, projects)).toEqual([second, first]);
		expect(filterIntake(items, { sort: 'oldest' }, projects)).toEqual([first, second]);
		expect(items[0]).toBe(first);
	});
});
