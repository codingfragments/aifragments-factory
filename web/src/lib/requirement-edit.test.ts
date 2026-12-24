import { describe, expect, it } from 'vitest';
import { createStaticDemoSnapshot } from './demo-snapshot';
import {
	buildDirtyRequirementPatch,
	createRequirementEditBaseline,
	normalizeRequirementLabels,
	reconcileCommentDraftAfterSave
} from './requirement-edit';
import { missionStore } from './store.svelte';

describe('queued requirement edit & async comment draft helpers (Track 1B PR 2)', () => {
	it('produces a dirty-only PATCH, preserves untouched comma-containing labels, and allows empty or cleared target_repo_ids', () => {
		const snap = createStaticDemoSnapshot();
		const queued = snap.requirements.find((r) => r.status === 'queued')!;
		expect(queued.target_repo_ids).toEqual([]);
		expect(queued.labels).toContain('reliability, p1');

		const baseline = createRequirementEditBaseline(queued);

		// Title-only edit on an untargeted requirement emits ONLY `title` (never touching labels or repos!)
		const titleOnly = buildDirtyRequirementPatch(baseline, {
			...baseline,
			title: 'Updated title only'
		});
		expect(titleOnly.ok).toBe(true);
		if (titleOnly.ok) {
			expect(titleOnly.hasChanges).toBe(true);
			expect(titleOnly.patch).toEqual({ title: 'Updated title only' });
		}

		// Clearing existing target_repo_ids and clearing a preferred_workflow_id emits `[]` and explicit `null`
		const populatedBaseline = createRequirementEditBaseline({
			...queued,
			target_repo_ids: ['repo-atlas-web'],
			preferred_workflow_id: 'feature-sdlc-v2',
			preferred_harness_id: 'pi-plain'
		});
		const cleared = buildDirtyRequirementPatch(populatedBaseline, {
			...populatedBaseline,
			target_repo_ids: [],
			preferred_workflow_id: '   ',
			preferred_harness_id: 'pi-plain' // untouched -> omitted!
		});
		expect(cleared.ok).toBe(true);
		if (cleared.ok) {
			expect(cleared.patch).toEqual({
				target_repo_ids: [],
				preferred_workflow_id: null
			});
			expect('preferred_harness_id' in cleared.patch).toBe(false);
		}
	});

	it('normalizes labels with exact Rust validation rules (dedup, max 32, max 64 bytes, no control chars)', () => {
		const ok = normalizeRequirementLabels([' billing ', 'reliability, p1', 'billing', '\uFEFFbilling']);
		// Rust `str::trim()` excludes U+FEFF, so "\uFEFFbilling" stays distinct from "billing"!
		expect(ok).toEqual({ ok: true, labels: ['billing', 'reliability, p1', '\uFEFFbilling'] });

		const badControl = normalizeRequirementLabels(['bad\nlabel']);
		expect(badControl.ok).toBe(false);

		const tooMany = normalizeRequirementLabels(
			Array.from({ length: 33 }, (_, i) => `lbl-${i}`)
		);
		expect(tooMany.ok).toBe(false);

		// UTF-8 byte-length parity: 151 `é` chars = 302 UTF-8 bytes (> 300 byte limit!)
		const snap = createStaticDemoSnapshot();
		const q = snap.requirements.find((r) => r.status === 'queued')!;
		const base = createRequirementEditBaseline(q);
		const overUtf8Title = buildDirtyRequirementPatch(base, {
			...base,
			title: 'é'.repeat(151)
		});
		expect(overUtf8Title.ok).toBe(false);
	});

	it('preserves another run draft and mid-flight edits when an async drawer comment save resolves (P1 #3)', () => {
		// Case 1: submitted on run A, switched to run B and typed a draft before A resolved
		const afterSwitch = reconcileCommentDraftAfterSave(
			{ 'run-a': 'Check retry logic', 'run-b': 'Work in progress on B' },
			'run-a',
			'Check retry logic'
		);
		expect(afterSwitch['run-a']).toBe('');
		expect(afterSwitch['run-b']).toBe('Work in progress on B');

		// Case 2: submitted on run A, then typed additional text on run A before response arrived
		const afterMidFlightEdit = reconcileCommentDraftAfterSave(
			{ 'run-a': 'Check retry logic + also verify metrics' },
			'run-a',
			'Check retry logic'
		);
		expect(afterMidFlightEdit['run-a']).toBe('Check retry logic + also verify metrics');
	});

	it('validates and applies PATCH edits in Static Demo Mode via missionStore.updateRequirement', async () => {
		missionStore.enableStaticDemoMode();
		const queued = missionStore.snapshot.requirements.find((r) => r.status === 'queued')!;
		const bad = await missionStore.updateRequirement(queued.id, {
			labels: ['ok', 'bad\u0007bell']
		});
		expect(bad.ok).toBe(false);

		const badRepo = await missionStore.updateRequirement(queued.id, {
			target_repo_ids: ['repo-does-not-exist']
		});
		expect(badRepo.ok).toBe(false);

		const badDottedWf = await missionStore.updateRequirement(queued.id, {
			preferred_workflow_id: 'workflow.v1'
		});
		expect(badDottedWf.ok).toBe(false);

		const badHarness = await missionStore.updateRequirement(queued.id, {
			preferred_harness_id: 'unknown-harness'
		});
		expect(badHarness.ok).toBe(false);

		const atlasRepo = missionStore.snapshot.repositories.find(
			(r) => r.project_id === queued.project_id
		)!;
		const good = await missionStore.updateRequirement(queued.id, {
			title: 'Backoff & DLQ alerts',
			labels: [' billing ', 'billing', 'reliability, p1'],
			target_repo_ids: [atlasRepo.slug, atlasRepo.id],
			preferred_harness_id: '   '
		});
		expect(good.ok).toBe(true);
		if (good.ok) {
			expect(good.requirement.title).toBe('Backoff & DLQ alerts');
			expect(good.requirement.labels).toEqual(['billing', 'reliability, p1']);
			// Slug + ID deduplicated to canonical ID matching Rust `patch_requirement`!
			expect(good.requirement.target_repo_ids).toEqual([atlasRepo.id]);
			expect(good.requirement.preferred_harness_id).toBeNull();
		}
	});
});
