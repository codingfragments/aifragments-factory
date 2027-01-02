import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot } from './demo-snapshot';
import type { MemoryDoc } from './generated';
import { linkDiff, memorySubpath, previewProject, templatePacks } from './memory-templates';

const snap = createStaticDemoSnapshot();
const project = { ...snap.projects[0], memory_templates: [] };
const linked = { ...snap.projects[1], memory_templates: ['ui'] };
const note: MemoryDoc = {
	...snap.memory_docs[0], layer: 'project_template', scope_id: 'ui',
	rel_path: 'templates/projects/ui/rules.md', content_sha256: 'a'.repeat(64)
};
const skill = { ...note, id: 'skill', rel_path: 'templates/projects/ui/skills/review/SKILL.md' };
const copy: MemoryDoc = {
	...note, layer: 'project', scope_id: project.id, rel_path: `projects/${project.slug}/rules.md`
};

describe('project template previews', () => {
	it('groups only template docs and sorts packs by relative path', () => {
		const other = { ...note, scope_id: 'api', rel_path: 'templates/projects/api/rules.md' };
		const packs = templatePacks([skill, copy, other, note]);
		expect(packs.get('ui')).toEqual([note, skill]);
		expect(packs.get('api')).toEqual([other]);
		expect(packs.size).toBe(2);
	});

	it('distinguishes absent, partial, identical and changed local copies by SHA, independent of body', () => {
		const preview = (docs: MemoryDoc[]) => previewProject(project, 'ui', [note, skill], docs);
		expect(preview([]).status).toBe('not_applied');
		const normalized = { ...copy, body: 'Rule\n', content_sha256: 'b'.repeat(64) };
		expect(previewProject(project, 'ui', [{ ...note, body: 'Rule' }], [normalized]).status)
			.toBe('copied_in_sync');
		expect(preview([copy]).status).toBe('copied_out_of_date');
		const path = `projects/${project.slug}/skills/review/SKILL.md`;
		const localSkill = { ...copy, rel_path: path };
		expect(preview([copy, localSkill]).status).toBe('copied_in_sync');
		const changed = preview([copy, { ...localSkill, content_sha256: 'b'.repeat(64) }]);
		expect(changed.status).toBe('copied_out_of_date');
		expect(changed.files[1]).toEqual({ path, change: 'conflict' });
		expect(changed.duplicates).toEqual([copy.rel_path, path]);
		expect(memorySubpath(localSkill)).toBe('skills/review/SKILL.md');
	});

	it('reports linked even with a local duplicate and isolates other projects', () => {
		const row = previewProject(linked, 'ui', [note], [copy]);
		expect(row.status).toBe('linked');
		expect(row.duplicates).toEqual([]);
		expect(previewProject({ ...project, memory_templates: ['ui'] }, 'ui', [note], [copy]))
			.toMatchObject({ status: 'linked', duplicates: [copy.rel_path] });
	});

	it('removes unchecked subscribers only for full roster sync, including unlink-all', () => {
		const projects = [project, linked];
		expect(linkDiff(projects, 'ui', [project.id], true)).toEqual({ link: 1, unlink: 1, unchanged: 0 });
		expect(linkDiff(projects, 'ui', [project.id], false)).toEqual({ link: 1, unlink: 0, unchanged: 1 });
		expect(linkDiff(projects, 'ui', [], true)).toEqual({ link: 0, unlink: 1, unchanged: 1 });
	});
});
