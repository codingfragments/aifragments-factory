import { expect, it } from 'vitest';
import { partitionArchive } from './archive';
import { createStaticDemoSnapshot } from './demo-snapshot';

it('counts archived runs once, never their backing requirement, including multiple runs', () => {
	const snapshot = createStaticDemoSnapshot();
	const { runs, requirements, total } = partitionArchive(snapshot);
	expect(total).toBe(2);
	const req = snapshot.requirements.find((r) => r.id === runs[0].requirement_id)!;
	req.status = 'archived';
	snapshot.runs.push({ ...runs[0], id: 'second', archived_at_ms: undefined });
	const archive = partitionArchive(snapshot);
	expect(archive.total).toBe(3);
	expect(archive.requirements).toEqual(requirements);
	expect(
		partitionArchive(snapshot, { projectId: req.project_id, query: 'scnd' }).runs.map((r) => r.id)
	).toEqual(['second']);
	expect(partitionArchive(snapshot, { query: 'lgy xprt' }).requirements).toEqual(requirements);
	expect(partitionArchive(snapshot, { projectId: 'removed' }).total).toBe(0);
});

it.each([
	['24h', 1],
	['7d', 7],
	['30d', 30]
] as const)('includes the exact %s boundary', (range, days) => {
	const snapshot = createStaticDemoSnapshot();
	const { runs, requirements } = partitionArchive(snapshot);
	const now = Date.now();
	const cutoff = now - days * 86_400_000;
	runs[0].archived_at_ms = requirements[0].created_at_ms = cutoff;
	expect(partitionArchive(snapshot, { range }, now).total).toBe(2);
	expect(partitionArchive(snapshot, { range }, now + 1).total).toBe(0);
	expect(partitionArchive(snapshot, { range: 'all' }, now + 1).total).toBe(2);
});
