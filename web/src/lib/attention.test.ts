import { describe, expect, it } from 'vitest';
import { buildAttentionInbox, buildSidebarActiveRuns } from './attention';
import { createStaticDemoSnapshot } from './demo-snapshot';

describe('attention inbox & sidebar active runs (Track 1B PR 1)', () => {
	it('prioritizes NeedsIntervention > PausedForTakeover > Pending Gate and excludes terminal/archived runs', () => {
		const snap = createStaticDemoSnapshot();
		const inbox = buildAttentionInbox(snap);
		expect(inbox.length).toBeGreaterThan(0);

		// Completed demo run MUST NOT appear in attention inbox
		expect(inbox.some((i) => i.runId === 'run-m0-domain')).toBe(false);

		// Sorted by priority ascending (red/needs_intervention -> mauve/takeover -> yellow/gate)
		for (let i = 1; i < inbox.length; i++) {
			expect(inbox[i].priority).toBeGreaterThanOrEqual(inbox[i - 1].priority);
		}

		// Every item carries direct Board Drawer and Full View links
		for (const item of inbox) {
			expect(item.drawerHref).toBe(`/?run=${encodeURIComponent(item.runId)}`);
			expect(item.fullHref).toBe(`/runs/${encodeURIComponent(item.runId)}`);
		}
	});

	it('builds active sidebar runs capped by limit with attention runs sorted first', () => {
		const snap = createStaticDemoSnapshot();
		const active = buildSidebarActiveRuns(snap, 4);
		expect(active.length).toBeLessThanOrEqual(4);
		expect(active.every((r) => r.status !== 'completed' && r.status !== 'cancelled')).toBe(true);
		const firstNonAttentionIdx = active.findIndex((r) => !r.needsAttention);
		if (firstNonAttentionIdx !== -1) {
			expect(active.slice(firstNonAttentionIdx).every((r) => !r.needsAttention)).toBe(true);
		}
	});
});
