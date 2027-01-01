import type { MemoryDoc, MemoryLayer, UpsertMemoryDocRequest } from './generated';

import { isValidSafeId } from './requirement-edit';

export type DurableMemoryLayer = Exclude<MemoryLayer, 'task'>;

export const MAX_MEMORY_DOC_BYTES = 256 * 1024;
const ALLOWED_EXT_RE = /\.(md|markdown|ya?ml)$/i;
const KNOWN_LAYER_PREFIXES = ['global/', 'templates/', 'projects/', 'repos/', 'workflows/', 'personas/'] as const;

export function isMemoryDocEditable(doc: MemoryDoc): boolean {
	return doc.source_kind === 'factory_repo' && doc.layer !== 'task';
}

export function normalizeMemoryFilename(raw: string): string {
	const cleaned = raw.trim().replace(/\\/g, '/').replace(/^\/+|\/+$/g, '');
	if (!cleaned) return '';
	// Auto-append `.md` when operator types a bare note name like `invariants` or `api/rules`.
	const lastSeg = cleaned.split('/').pop() ?? '';
	if (!lastSeg.includes('.')) {
		return `${cleaned}.md`;
	}
	return cleaned;
}

export function expectedLayerPrefix(layer: DurableMemoryLayer, scopeSlug: string): string {
	switch (layer) {
		case 'global':
			return 'global/';
		case 'project_template':
			return `templates/projects/${scopeSlug}/`;
		case 'project':
			return `projects/${scopeSlug}/`;
		case 'repository':
			return `repos/${scopeSlug}/`;
		case 'workflow_type':
			return `workflows/${scopeSlug}/`;
		case 'persona':
			return `personas/${scopeSlug}/`;
	}
}

export function previewCanonicalMemoryPath(
	layer: DurableMemoryLayer,
	scopeSlug: string,
	rawRelPath: string
): string {
	const prefix = expectedLayerPrefix(layer, scopeSlug || '<scope>');
	const normalized = normalizeMemoryFilename(rawRelPath);
	if (!normalized) return `${prefix}<note>.md`;
	if (normalized.startsWith(prefix)) return normalized;
	return `${prefix}${normalized}`;
}

export function buildMemorySkillTemplate(slug = 'my-skill'): {
	relPath: string;
	content: string;
} {
	const clean =
		slug
			.trim()
			.toLowerCase()
			.replace(/[^a-z0-9_-]+/g, '-')
			.replace(/^[-_]+|[-_]+$/g, '') || 'my-skill';
	return {
		relPath: `skills/${clean}/SKILL.md`,
		content: [
			'---',
			`name: ${clean}`,
			'kind: skill',
			'description: Concise description of when an agent should follow this playbook.',
			'---',
			'',
			`# ${clean}`,
			'',
			'- Rule 1: ...',
			'- Rule 2: ...'
		].join('\n')
	};
}

export interface MemoryDocDraftInput {
	docId?: string | null;
	layer: DurableMemoryLayer;
	scopeId: string;
	scopeSlugForPrefix: string;
	relPath: string;
	content: string;
	projectId?: string | null;
	overwrite: boolean;
}

export function buildUpsertMemoryDocRequest(
	input: MemoryDocDraftInput
): { ok: true; payload: UpsertMemoryDocRequest } | { ok: false; error: string } {
	const scopeId = input.scopeId.trim();
	if (!scopeId) {
		return { ok: false, error: 'Select a target scope for this memory note.' };
	}
	if (input.layer === 'project_template' && !isValidSafeId(scopeId)) {
		return { ok: false, error: 'Template slug must use 1–128 letters, digits, hyphens or underscores.' };
	}
	if (input.layer === 'global' && scopeId !== 'global') {
		return { ok: false, error: 'Global memory notes must use scope `global`.' };
	}

	const editingDocId = input.docId?.trim() || undefined;
	const normalizedRel = editingDocId
		? input.relPath.trim().replace(/\\/g, '/')
		: normalizeMemoryFilename(input.relPath);
	if (!normalizedRel) {
		return { ok: false, error: 'Filename / relative path is required (e.g. `invariants.md`).' };
	}
	if (normalizedRel.includes('\0') || /[\r\n]/.test(normalizedRel)) {
		return { ok: false, error: 'Filename must not contain control characters.' };
	}
	const segments = normalizedRel.split('/');
	if (segments.some((s) => !s || s === '.' || s === '..' || s.startsWith('.'))) {
		return {
			ok: false,
			error: 'Filename must not contain empty, hidden (`.`), or traversal (`..`) path segments.'
		};
	}
	if (!ALLOWED_EXT_RE.test(normalizedRel)) {
		return {
			ok: false,
			error: 'Filename must end with `.md`, `.markdown`, `.yaml`, or `.yml`.'
		};
	}

	// Only enforce canonical project-qualified prefix on NEW notes; edits by `doc_id` preserve
	// valid already-indexed paths (including legacy `repos/<repo_slug>/...` layouts — P1 #2)!
	if (!editingDocId) {
		const expectedPrefix = expectedLayerPrefix(input.layer, input.scopeSlugForPrefix.trim());
		if (
			!normalizedRel.startsWith(expectedPrefix) &&
			KNOWN_LAYER_PREFIXES.some((p) => normalizedRel.startsWith(p))
		) {
			return {
				ok: false,
				error: `Path "${normalizedRel}" does not match expected prefix "${expectedPrefix}".`
			};
		}
	}

	if (!input.content.trim()) {
		return { ok: false, error: 'Memory note content must not be empty.' };
	}
	if (input.content.includes('\0')) {
		return { ok: false, error: 'Memory note content must not contain NUL bytes.' };
	}
	const byteLen = new TextEncoder().encode(
		input.content.endsWith('\n') ? input.content : `${input.content}\n`
	).length;
	if (byteLen > MAX_MEMORY_DOC_BYTES) {
		return {
			ok: false,
			error: `Memory note exceeds the 256 KiB size limit (${byteLen} bytes).`
		};
	}

	return {
		ok: true,
		payload: {
			doc_id: editingDocId,
			layer: input.layer,
			scope_id: scopeId,
			rel_path: normalizedRel,
			content: input.content,
			project_id: input.projectId?.trim() || undefined,
			overwrite: input.overwrite
		}
	};
}
