import { describe, expect, it } from 'vitest';
import {
	buildMemorySkillTemplate,
	buildUpsertMemoryDocRequest,
	isMemoryDocEditable,
	normalizeMemoryFilename,
	previewCanonicalMemoryPath
} from './memory-docs';
import type { MemoryDoc } from './generated';

describe('memory-docs helpers', () => {
	it('targets template skills by safe slug and preserves canonical paths on edit', () => {
		const skill = buildMemorySkillTemplate('review');
		const draft = {
			layer: 'project_template' as const, scopeId: 'ui', scopeSlugForPrefix: 'ui',
			relPath: skill.relPath, content: skill.content, overwrite: false
		};
		const path = previewCanonicalMemoryPath(draft.layer, 'ui', draft.relPath);
		expect(path).toBe('templates/projects/ui/skills/review/SKILL.md');
		expect(buildUpsertMemoryDocRequest(draft)).toMatchObject({ ok: true, payload: { scope_id: 'ui' } });
		expect(buildUpsertMemoryDocRequest({ ...draft, scopeId: '../ui' }).ok).toBe(false);
		expect(buildUpsertMemoryDocRequest({ ...draft, relPath: 'templates/projects/api/a.md' }).ok).toBe(false);
		expect(buildUpsertMemoryDocRequest({ ...draft, docId: 'doc', relPath: path, overwrite: true }))
			.toMatchObject({ ok: true, payload: { doc_id: 'doc', rel_path: path, overwrite: true } });
	});

	it('auto-appends .md for bare filenames and previews canonical paths', () => {
		expect(normalizeMemoryFilename('invariants')).toBe('invariants.md');
		expect(normalizeMemoryFilename('skills/api-rules/SKILL.md')).toBe('skills/api-rules/SKILL.md');
		expect(previewCanonicalMemoryPath('project', 'todo', 'invariants')).toBe(
			'projects/todo/invariants.md'
		);
		expect(
			previewCanonicalMemoryPath('repository', 'todo/todo', 'repos/todo/todo/conventions.md')
		).toBe('repos/todo/todo/conventions.md');
	});

	it('identifies editable factory_repo durable docs vs read-only in_repo/task docs', () => {
		const base: MemoryDoc = {
			id: 'mem-1',
			layer: 'project',
			source_kind: 'factory_repo',
			scope_id: 'proj-1',
			rel_path: 'projects/todo/invariants.md',
			title: 'Invariants',
			body: '# Invariants',
			content_sha256: 'abc',
			updated_at_ms: 1
		};
		expect(isMemoryDocEditable(base)).toBe(true);
		expect(isMemoryDocEditable({ ...base, source_kind: 'in_repo' })).toBe(false);
		expect(isMemoryDocEditable({ ...base, layer: 'task' })).toBe(false);
	});

	it('validates paths, rejects traversal / wrong extension / cross-layer prefix, and builds request', () => {
		const ok = buildUpsertMemoryDocRequest({
			layer: 'project',
			scopeId: 'proj-todo',
			scopeSlugForPrefix: 'todo',
			relPath: 'invariants',
			content: '# Todoapp Invariants\n\n- Header X-Todo-Protocol: v2',
			overwrite: false
		});
		expect(ok.ok).toBe(true);
		if (!ok.ok) return;
		expect(ok.payload.rel_path).toBe('invariants.md');
		expect(ok.payload.overwrite).toBe(false);

		const traversal = buildUpsertMemoryDocRequest({
			layer: 'project',
			scopeId: 'proj-todo',
			scopeSlugForPrefix: 'todo',
			relPath: '../escape.md',
			content: 'nope',
			overwrite: false
		});
		expect(traversal.ok).toBe(false);

		const badExt = buildUpsertMemoryDocRequest({
			layer: 'project',
			scopeId: 'proj-todo',
			scopeSlugForPrefix: 'todo',
			relPath: 'script.sh',
			content: 'echo hi',
			overwrite: false
		});
		expect(badExt.ok).toBe(false);

		const crossLayer = buildUpsertMemoryDocRequest({
			layer: 'project',
			scopeId: 'proj-todo',
			scopeSlugForPrefix: 'todo',
			relPath: 'global/foo.md',
			content: '# Wrong prefix',
			overwrite: false
		});
		expect(crossLayer.ok).toBe(false);

		const skillTpl = buildMemorySkillTemplate('API Rules!');
		expect(skillTpl.relPath).toBe('skills/api-rules/SKILL.md');
		expect(skillTpl.content).toContain('kind: skill');

		// Editing an existing legacy repository doc by `docId` preserves its exact indexed path (P1 #2)
		const legacyEdit = buildUpsertMemoryDocRequest({
			docId: 'mem-legacy-api-1',
			layer: 'repository',
			scopeId: 'repo-api',
			scopeSlugForPrefix: 'atlas/api',
			relPath: 'repos/api/conventions.md',
			content: '# Updated legacy repo note',
			overwrite: true
		});
		expect(legacyEdit.ok).toBe(true);
		if (legacyEdit.ok) {
			expect(legacyEdit.payload.doc_id).toBe('mem-legacy-api-1');
			expect(legacyEdit.payload.rel_path).toBe('repos/api/conventions.md');
		}
	});
});
