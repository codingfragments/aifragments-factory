import type { FactorySnapshot, Requirement, WorkflowSpecV2 } from './generated';
import { previewCompiledWorkflow, resolveWorkflowParams } from './workflow-params';

export function queuedRequirements(snapshot: FactorySnapshot) {
	const started = new Set(snapshot.runs.map((run) => run.requirement_id));
	return snapshot.requirements.filter((req) => req.status === 'queued' && !started.has(req.id));
}

export function sourcePlugin(req: Requirement) {
	return req.external_ref?.source_plugin.trim().toLowerCase() || 'manual';
}

/** Mirror the queued start endpoint's v2 fallback for legacy project defaults. */
export function queuedWorkflowId(req: Requirement, projectDefault?: string) {
	const id = projectDefault?.trim();
	return (
		req.preferred_workflow_id?.trim() || (!id || id === 'default-sdlc-v1' ? 'feature-sdlc-v2' : id)
	);
}

/** Only daemon-resolvable defaults qualify; a work-kind recommendation requires confirmation. */
export function resolveQueuedWorkflow(
	req: Requirement,
	snapshot: FactorySnapshot,
	workflows: readonly WorkflowSpecV2[]
) {
	const project = snapshot.projects.find((p) => p.id === req.project_id);
	const id = queuedWorkflowId(req, project?.workflow_id);
	const source = req.preferred_workflow_id?.trim() ? 'explicit' : 'project';
	const spec = workflows.find((w) => w.id === id);
	let warning: string | null = null;
	if (!project) warning = 'Project unavailable';
	else if (!spec?.stages.length) warning = 'Select an available v2 workflow';
	else if (
		!req.target_repo_ids.length ||
		!req.target_repo_ids.every((target) =>
			snapshot.repositories.some((r) => r.id === target && r.project_id === project.id)
		)
	)
		warning = 'Select valid target repositories';
	else {
		const params = resolveWorkflowParams(
			spec,
			project.workflow_param_defaults ?? {},
			req.preferred_workflow_params,
			null,
			{}
		);
		warning = previewCompiledWorkflow(spec, params).previewError ?? null;
	}
	return { id, source, warning, ready: warning === null } as const;
}

export function projectSearchFields(projects: FactorySnapshot['projects']) {
	return new Map(projects.map((p) => [p.id, [p.name, p.slug]]));
}

export function matchesRequirement(req: Requirement, query: string, ...extra: string[]) {
	return matchesFuzzyQuery(query, [
		req.id,
		req.slug,
		req.title,
		req.description,
		req.external_ref?.external_key,
		req.external_ref?.external_id,
		sourcePlugin(req),
		req.preferred_workflow_id,
		...req.labels,
		...extra
	]);
}

export function matchesFuzzyQuery(query: string, values: (string | null | undefined)[]) {
	if (!query.trim()) return true;
	const fields = values.map((s) => s?.toLowerCase() ?? '');
	return query
		.toLowerCase()
		.trim()
		.split(/\s+/)
		.every((term) =>
			fields.some((field) => {
				let next = 0;
				for (const char of term) {
					next = field.indexOf(char, next) + 1;
					if (!next) return false;
				}
				return true;
			})
		);
}

export interface IntakeFilters {
	projectId?: string;
	priority?: string;
	workKind?: string;
	label?: string;
	source?: string;
	query?: string;
	sort?: 'newest' | 'oldest' | 'priority' | 'title';
}

export function filterIntake(
	items: readonly Requirement[],
	f: IntakeFilters,
	projects: FactorySnapshot['projects']
) {
	const fields = projectSearchFields(projects);
	const rank = { urgent: 0, high: 1, normal: 2, low: 3 };
	return items
		.filter(
			(req) =>
				(!f.projectId || req.project_id === f.projectId) &&
				(!f.priority || req.priority === f.priority) &&
				(!f.workKind || req.work_kind === f.workKind) &&
				(!f.label || req.labels.includes(f.label)) &&
				(!f.source || sourcePlugin(req) === f.source) &&
				(!f.query || matchesRequirement(req, f.query, ...(fields.get(req.project_id) ?? [])))
		)
		.sort((a, b) => {
			if (f.sort === 'title') return a.title.localeCompare(b.title);
			if (f.sort === 'oldest') return a.created_at_ms - b.created_at_ms;
			if (f.sort === 'priority' && a.priority !== b.priority)
				return rank[a.priority] - rank[b.priority];
			return b.created_at_ms - a.created_at_ms;
		});
}

/** Reconcile against the entire queue, not just visible rows. */
export function reconcileSelection(selected: ReadonlySet<string>, queue: readonly Requirement[]) {
	const valid = new Set(queue.map((req) => req.id));
	return new Set([...selected].filter((id) => valid.has(id)));
}
