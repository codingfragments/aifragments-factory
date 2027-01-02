import type { MemoryDoc, Project } from './generated';

export function templatePacks(docs: readonly MemoryDoc[]) {
	const packs = new Map<string, MemoryDoc[]>();
	for (const doc of docs) {
		if (doc.layer !== 'project_template') continue;
		const pack = packs.get(doc.scope_id) ?? [];
		pack.push(doc);
		packs.set(doc.scope_id, pack);
	}
	for (const pack of packs.values()) pack.sort((a, b) => a.rel_path.localeCompare(b.rel_path));
	return packs;
}

// Match the daemon's apply_subpath; project scope IDs need not be path slugs.
export function memorySubpath(doc: MemoryDoc) {
	return doc.rel_path.split('/').slice(doc.layer === 'project_template' ? 3 : 2).join('/');
}

export function fileChange(source: MemoryDoc, target?: MemoryDoc) {
	if (!target) return 'create';
	// Direct writes append a missing final LF; the daemon accepts either form.
	const normalized = !source.body.endsWith('\n') && target.body === `${source.body}\n`;
	return source.content_sha256 === target.content_sha256 || normalized ? 'in_sync' : 'conflict';
}

export function previewProject(project: Project, slug: string, sources: MemoryDoc[], docs: MemoryDoc[]) {
	const local = docs.filter((d) => d.layer === 'project' && d.scope_id === project.id);
	const targets = new Map(local.map((d) => [d.rel_path, d]));
	const paths = new Set(sources.map(memorySubpath));
	const duplicates = local.filter((d) => paths.has(memorySubpath(d))).map((d) => d.rel_path);
	const files = sources.map((source) => {
		const path = `projects/${project.slug}/${memorySubpath(source)}`;
		return { path, change: fileChange(source, targets.get(path)) };
	});
	const linked = !!slug && project.memory_templates.includes(slug);
	const status = linked ? 'linked'
		: files.every((f) => f.change === 'create') ? 'not_applied'
		: files.every((f) => f.change === 'in_sync') ? 'copied_in_sync'
		: 'copied_out_of_date';
	return { project, status, duplicates, files };
}

export function linkDiff(projects: Project[], slug: string, selected: string[], fullRoster: boolean) {
	let link = 0;
	let unlink = 0;
	for (const project of projects) {
		const linked = project.memory_templates.includes(slug);
		if (selected.includes(project.id)) {
			if (!linked) link++;
		} else if (fullRoster && linked) unlink++;
	}
	return { link, unlink, unchanged: projects.length - link - unlink };
}
