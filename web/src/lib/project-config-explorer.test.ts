import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot, STATIC_DEMO_WORKFLOWS } from './demo-snapshot';
import { buildProjectConfigExplorerModel } from './project-config-explorer';

describe('buildProjectConfigExplorerModel (#33 Project Config Explorer)', () => {
	it('resolves effective workflow, harness/node eligibility, persona models, memory counts, MCP layers, and plugins', () => {
		const snap = createStaticDemoSnapshot();
		const proj = snap.projects[0];
		const model = buildProjectConfigExplorerModel(snap, STATIC_DEMO_WORKFLOWS, proj.id);
		expect(model).not.toBeNull();
		expect(model!.project.id).toBe(proj.id);
		expect(model!.harness.effectiveId).toBe(
			proj.default_harness_id || snap.default_harness_id || 'pi-plain'
		);
		expect(model!.harness.source).toBe(
			proj.default_harness_id ? 'project_override' : 'factory_default'
		);
		expect(model!.personas.length).toBe(snap.personas.length);
		expect(model!.memory.repos.length).toBe(
			snap.repositories.filter((r) => r.project_id === proj.id).length
		);
		expect(model!.plugins.length).toBe(snap.plugins.length);
	});

	it('flags unavailable custom workflow IDs cleanly and returns null for unknown project IDs', () => {
		const snap = createStaticDemoSnapshot();
		snap.projects[0].workflow_id = 'custom-missing-v2';
		const model = buildProjectConfigExplorerModel(snap, STATIC_DEMO_WORKFLOWS, snap.projects[0].id);
		expect(model!.workflow.missingInCatalog).toBe(true);
		expect(model!.workflow.spec).toBeNull();
		expect(buildProjectConfigExplorerModel(snap, STATIC_DEMO_WORKFLOWS, 'proj-missing')).toBeNull();
	});
});
