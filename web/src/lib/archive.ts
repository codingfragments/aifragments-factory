import type { FactorySnapshot } from './generated';
import { matchesFuzzyQuery, matchesRequirement, projectSearchFields } from './intake';

export interface ArchiveFilters {
	projectId?: string;
	query?: string;
	range?: 'all' | '24h' | '7d' | '30d';
}

export function partitionArchive(
	snapshot: FactorySnapshot,
	filters: ArchiveFilters = {},
	now = Date.now()
) {
	const fields = projectSearchFields(snapshot.projects);
	const byId = new Map(snapshot.requirements.map((req) => [req.id, req]));
	const started = new Set(snapshot.runs.map((run) => run.requirement_id));
	const days = { all: Infinity, '24h': 1, '7d': 7, '30d': 30 }[filters.range ?? 'all'];
	const since = now - days * 86_400_000;
	const matches = (id: string, timestamp: number, ...extra: string[]) => {
		const req = byId.get(id);
		return (
			timestamp >= since &&
			(!filters.projectId || req?.project_id === filters.projectId) &&
			(!filters.query ||
				(req
					? matchesRequirement(req, filters.query, ...(fields.get(req.project_id) ?? []), ...extra)
					: matchesFuzzyQuery(filters.query, [id, ...extra])))
		);
	};
	const runs = snapshot.runs.filter(
		(run) =>
			(run.archived_at_ms != null || byId.get(run.requirement_id)?.status === 'archived') &&
			matches(
				run.requirement_id,
				run.archived_at_ms ?? run.updated_at_ms,
				run.id,
				run.workflow_id,
				run.status
			)
	);
	// Standalone requirements have no archive timestamp in the snapshot.
	const requirements = snapshot.requirements.filter(
		(req) => req.status === 'archived' && !started.has(req.id) && matches(req.id, req.created_at_ms)
	);
	return { runs, requirements, total: runs.length + requirements.length };
}
