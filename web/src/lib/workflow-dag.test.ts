import { describe, expect, test } from 'vitest';
import builtinWorkflowsRaw from './generated/builtin-workflows.json';
import type { WorkflowSpecV2 } from './generated';
import {
	buildWorkflowStepsDag,
	clampPanToViewport,
	clampZoom,
	classifyWorkflowGroup,
	computeFitScale,
	filterAndPaginateWorkflows,
	formatStageKindPlain,
	getWorkKindMeta,
	getWorkflowRowOverview,
	groupWorkflowsForCatalog,
	isFlatDeliveryWorkflow,
	recommendWorkflowIdForWorkKind,
	REQUIREMENT_WORK_KINDS,
	resolveWorkflowSelection,
	shouldClearSelectionOnRecoveryCollapse,
	WORKFLOW_FILTER_PILLS,
	zoomAroundPoint
} from './workflow-dag';

const BUILTIN_WORKFLOWS = builtinWorkflowsRaw as unknown as WorkflowSpecV2[];

function segmentIntersectsRect(
	a: { x: number; y: number },
	b: { x: number; y: number },
	rect: { x: number; y: number; width: number; height: number }
): boolean {
	// Shrink rect slightly (2px) so boundary attachment points on non-excluded edges don't false-trigger
	const left = rect.x + 2;
	const right = rect.x + rect.width - 2;
	const top = rect.y + 2;
	const bottom = rect.y + rect.height - 2;
	// Sample 12 points along the segment for crisp, exact interior check
	for (let i = 0; i <= 12; i++) {
		const t = i / 12;
		const px = a.x + (b.x - a.x) * t;
		const py = a.y + (b.y - a.y) * t;
		if (px > left && px < right && py > top && py < bottom) {
			return true;
		}
	}
	return false;
}

describe('workflow-dag glossary, grouping, selection & collision-free compound SVG layout', () => {
	test('covers all 7 RequirementWorkKind variants including feature and improvement', () => {
		expect(REQUIREMENT_WORK_KINDS.map((k) => k.kind)).toEqual([
			'story',
			'feature',
			'improvement',
			'bug',
			'refactor',
			'spike',
			'docs'
		]);
		expect(getWorkKindMeta('improvement').recommendedWorkflowId).toBe('bugfix-fast-v2');
		expect(getWorkKindMeta('feature').recommendedWorkflowId).toBe('feature-sdlc-v2');
		expect(recommendWorkflowIdForWorkKind('bug', BUILTIN_WORKFLOWS, 'gsd-waves-v2')).toBe(
			'bugfix-fast-v2'
		);
		expect(recommendWorkflowIdForWorkKind('story', BUILTIN_WORKFLOWS, 'gsd-waves-v2')).toBe(
			'gsd-waves-v2'
		);
	});

	test('groups all 10 built-in workflows into 5 Core + 5 Methodology + Custom', () => {
		expect(BUILTIN_WORKFLOWS).toHaveLength(10);
		const customWf: WorkflowSpecV2 = {
			...BUILTIN_WORKFLOWS[0],
			id: 'custom-team-flow-v2'
		};
		const sections = groupWorkflowsForCatalog([...BUILTIN_WORKFLOWS, customWf]);
		expect(sections.map((s) => s.group)).toEqual(['core', 'methodology', 'custom']);
		expect(sections[0].workflows).toHaveLength(5);
		expect(sections[0].subtitle).toContain('Improvement');
		expect(sections[1].workflows).toHaveLength(5);
		expect(classifyWorkflowGroup('feature-sdlc-v2')).toBe('core');
		expect(classifyWorkflowGroup('bmad-agile-v2')).toBe('methodology');
		expect(classifyWorkflowGroup('my-custom-v2')).toBe('custom');
	});

	test('Pass 1 P1 #3 & #4: resolveWorkflowSelection handles async catalog arrival, missing stored preferences, explicit overrides & duplicate-free optgroups', () => {
		// 1. Before catalog loads: queued Bug with NO stored preference waits without latching wrong override
		const loadingBug = resolveWorkflowSelection({
			explicitOverrideId: null,
			workKind: 'bug',
			storedPreferredId: null,
			projectDefaultId: 'feature-sdlc-v2',
			availableWorkflows: [],
			catalogReady: false
		});
		expect(loadingBug.effectiveId).toBe('');
		// Once catalog arrives asynchronously -> resolves cleanly to bugfix-fast-v2 AND removes it from Core optgroup!
		const loadedBug = resolveWorkflowSelection({
			explicitOverrideId: null,
			workKind: 'bug',
			storedPreferredId: null,
			projectDefaultId: 'feature-sdlc-v2',
			availableWorkflows: BUILTIN_WORKFLOWS,
			catalogReady: true
		});
		expect(loadedBug.effectiveId).toBe('bugfix-fast-v2');
		expect(loadedBug.recommendedId).toBe('bugfix-fast-v2');
		const allGroupedIds = loadedBug.groupedWithoutRecommended.flatMap((s) =>
			s.workflows.map((w) => w.id)
		);
		expect(allGroupedIds).not.toContain('bugfix-fast-v2');

		// 1b. Pass 2 P1: New Requirement (`allowLegacyV1: true`) with unavailable/loading catalog MUST
		//     keep automatic selection empty (NEVER silently fall back to `default-sdlc-v1`!) while still
		//     allowing an explicit user override to `default-sdlc-v1`!
		const loadingNewReq = resolveWorkflowSelection({
			explicitOverrideId: null,
			workKind: 'bug',
			storedPreferredId: null,
			projectDefaultId: 'feature-sdlc-v2',
			availableWorkflows: [],
			catalogReady: false,
			allowLegacyV1: true
		});
		expect(loadingNewReq.effectiveId).toBe('');
		expect(loadingNewReq.effectiveSpec).toBeNull();

		const explicitLegacyV1 = resolveWorkflowSelection({
			explicitOverrideId: 'default-sdlc-v1',
			workKind: 'story',
			storedPreferredId: null,
			projectDefaultId: 'feature-sdlc-v2',
			availableWorkflows: [],
			catalogReady: false,
			allowLegacyV1: true
		});
		expect(explicitLegacyV1.effectiveId).toBe('default-sdlc-v1');

		// 2. Stored preferred workflow that disappeared from catalog MUST surface unresolvedPreferredId & block implicit substitution!
		const missingPref = resolveWorkflowSelection({
			explicitOverrideId: null,
			workKind: 'story',
			storedPreferredId: 'custom-removed-v2',
			projectDefaultId: 'feature-sdlc-v2',
			availableWorkflows: BUILTIN_WORKFLOWS,
			catalogReady: true
		});
		expect(missingPref.unresolvedPreferredId).toBe('custom-removed-v2');
		expect(missingPref.effectiveId).toBe('');

		// 3. Explicit replacement clears the block cleanly
		const explicitReplacement = resolveWorkflowSelection({
			explicitOverrideId: 'gsd-waves-v2',
			workKind: 'story',
			storedPreferredId: 'custom-removed-v2',
			projectDefaultId: 'feature-sdlc-v2',
			availableWorkflows: BUILTIN_WORKFLOWS,
			catalogReady: true
		});
		expect(explicitReplacement.unresolvedPreferredId).toBe('custom-removed-v2');
		expect(explicitReplacement.effectiveId).toBe('gsd-waves-v2');
		expect(explicitReplacement.usingStoredPreferredWithoutOverride).toBe(false);

		// 4. Available stored preferred workflow is kept verbatim without override
		const keptPref = resolveWorkflowSelection({
			explicitOverrideId: null,
			workKind: 'story',
			storedPreferredId: 'refactor-stacked-v2',
			projectDefaultId: 'feature-sdlc-v2',
			availableWorkflows: BUILTIN_WORKFLOWS,
			catalogReady: true
		});
		expect(keptPref.unresolvedPreferredId).toBeNull();
		expect(keptPref.effectiveId).toBe('refactor-stacked-v2');
		expect(keptPref.usingStoredPreferredWithoutOverride).toBe(true);

		// 5. Phase D P1: Missing non-legacy project default MUST surface unresolvedProjectDefaultId
		// and refuse silent substitution on both immediate and queued starts until explicitly overridden!
		const missingProjImmediate = resolveWorkflowSelection({
			explicitOverrideId: null,
			workKind: 'story',
			storedPreferredId: null,
			projectDefaultId: 'removed-custom-project-wf',
			availableWorkflows: BUILTIN_WORKFLOWS,
			catalogReady: true,
			allowLegacyV1: true
		});
		expect(missingProjImmediate.unresolvedProjectDefaultId).toBe('removed-custom-project-wf');
		expect(missingProjImmediate.effectiveId).toBe('');

		const missingProjQueued = resolveWorkflowSelection({
			explicitOverrideId: null,
			workKind: 'bug',
			storedPreferredId: null,
			projectDefaultId: 'removed-custom-project-wf',
			availableWorkflows: BUILTIN_WORKFLOWS,
			catalogReady: true,
			allowLegacyV1: false
		});
		expect(missingProjQueued.unresolvedProjectDefaultId).toBe('removed-custom-project-wf');
		expect(missingProjQueued.effectiveId).toBe('');

		const missingProjOverridden = resolveWorkflowSelection({
			explicitOverrideId: 'bugfix-fast-v2',
			workKind: 'bug',
			storedPreferredId: null,
			projectDefaultId: 'removed-custom-project-wf',
			availableWorkflows: BUILTIN_WORKFLOWS,
			catalogReady: true,
			allowLegacyV1: false
		});
		expect(missingProjOverridden.unresolvedProjectDefaultId).toBe('removed-custom-project-wf');
		expect(missingProjOverridden.effectiveId).toBe('bugfix-fast-v2');

		// Legacy `default-sdlc-v1` as project default is NOT treated as missing from the v2 catalog.
		const legacyProjDefault = resolveWorkflowSelection({
			explicitOverrideId: null,
			workKind: 'story',
			storedPreferredId: null,
			projectDefaultId: 'default-sdlc-v1',
			availableWorkflows: BUILTIN_WORKFLOWS,
			catalogReady: true,
			allowLegacyV1: true
		});
		expect(legacyProjDefault.unresolvedProjectDefaultId).toBeNull();
		expect(legacyProjDefault.effectiveId).toBe('feature-sdlc-v2');
	});

	test('formats plain-English stage executor kinds consistently', () => {
		expect(formatStageKindPlain('harness')).toBe('AI Agent');
		expect(formatStageKindPlain('human')).toBe('Human Gate');
		expect(formatStageKindPlain('wait')).toBe('External Wait');
		expect(formatStageKindPlain('change_loop')).toBe('Per-Change Fan-Out');
	});

	test('Pass 1 P1 #1 & #2: ALL 7 multi-Change workflows place conflict_resolve -> merge_verify in recovery lane & zero edges cross unrelated nodes', () => {
		const multiChangeIds = [
			'feature-sdlc-v2',
			'refactor-stacked-v2',
			'gsd-waves-v2',
			'superpowers-tdd-v2',
			'openspec-brownfield-v2',
			'ralph-oracle-v2',
			'bmad-agile-v2'
		];

		for (const wf of BUILTIN_WORKFLOWS) {
			const dag = buildWorkflowStepsDag(wf);
			expect(dag.width).toBeGreaterThan(400);
			expect(dag.height).toBeGreaterThan(150);

			// Every node stays strictly within the SVG viewport
			for (const n of dag.nodes) {
				expect(n.x).toBeGreaterThanOrEqual(0);
				expect(n.y).toBeGreaterThanOrEqual(0);
				expect(n.x + n.width).toBeLessThanOrEqual(dag.width);
				expect(n.y + n.height).toBeLessThanOrEqual(dag.height);
			}

			// Zero node-to-node overlaps
			for (let i = 0; i < dag.nodes.length; i++) {
				for (let j = i + 1; j < dag.nodes.length; j++) {
					const a = dag.nodes[i];
					const b = dag.nodes[j];
					const overlapsX = a.x < b.x + b.width && a.x + a.width > b.x;
					const overlapsY = a.y < b.y + b.height && a.y + a.height > b.y;
					expect(overlapsX && overlapsY).toBe(false);
				}
			}

			// Pass 1 P1 #2: Zero edges intersect ANY unrelated node rectangle (including bugfix-fast-v2 external merge skip!)
			for (const edge of dag.edges) {
				for (let k = 0; k < edge.waypoints.length - 1; k++) {
					const p1 = edge.waypoints[k];
					const p2 = edge.waypoints[k + 1];
					for (const n of dag.nodes) {
						if (n.key === edge.fromKey || n.key === edge.toKey) continue;
						expect(segmentIntersectsRect(p1, p2, n)).toBe(false);
					}
				}
				// Pass 1 P2 #9: Forward edge labels sit OUTSIDE node boxes
				if (edge.kind === 'primary' || edge.kind === 'skip') {
					for (const n of dag.nodes) {
						const insideNodeY = edge.labelY > n.y + 1 && edge.labelY < n.y + n.height - 1;
						const insideNodeX = edge.labelX > n.x + 1 && edge.labelX < n.x + n.width - 1;
						expect(insideNodeX && insideNodeY).toBe(false);
					}
				}
			}

			// Pass 1 P1 #1: Every multi-Change built-in places conflict_resolve -> merge_verify in recovery lane!
			if (multiChangeIds.includes(wf.id)) {
				expect(dag.containers).toHaveLength(1);
				expect(dag.containers[0].hasRecoveryLane).toBe(true);
				const recIds = dag.nodes
					.filter((n) => n.scope === 'inner' && n.lane === 'recovery')
					.map((n) => n.stageId);
				expect(recIds).toEqual(['conflict_resolve', 'merge_verify']);
				const happyIds = dag.nodes
					.filter((n) => n.scope === 'inner' && n.lane === 'happy')
					.map((n) => n.stageId);
				expect(happyIds).not.toContain('conflict_resolve');
				expect(happyIds).not.toContain('merge_verify');
			}

			if (wf.id === 'bugfix-fast-v2') {
				const extMergeEdge = dag.edges.find(
					(e) => e.fromKey === 'outer:pr_review_wait' && e.toKey === 'terminal:done'
				);
				expect(extMergeEdge).toBeDefined();
				expect(extMergeEdge!.kind).toBe('skip');
			}
		}
	});

	test('Pass 1 P1 #5 & P2 #10: wide custom recovery lane stays inside compound container & renamed research workflow is structurally 0-PR read-only', () => {
		const researchBase = BUILTIN_WORKFLOWS.find((w) => w.id === 'research-spike-v2')!;
		const renamedResearch: WorkflowSpecV2 = {
			...researchBase,
			id: 'custom-architecture-study-v2'
		};
		expect(isFlatDeliveryWorkflow(renamedResearch)).toBe(false);
		const researchDag = buildWorkflowStepsDag(renamedResearch);
		expect(researchDag.fanOutSummary).toBe('Read-only · 0 PRs');
		expect(researchDag.nodes.find((n) => n.kind === 'terminal')?.costHint).toBe('0 PRs · Read-only');

		// Pass 2 P2: True custom geometry fixture with 4 happy stages, a genuine non-adjacent skip edge (`h1 -> h4`),
		// 3 distinct stacked backtrack pairs in the happy lane (`h2 -> h1`, `h3 -> h1`, `h4 -> h2`), and 4 wide recovery stages!
		const featureBase = BUILTIN_WORKFLOWS.find((w) => w.id === 'feature-sdlc-v2')!;
		const loopTemplate = featureBase.stages.find((s) => s.kind === 'change_loop')!;
		const stageProto = loopTemplate.stages[0];
		const wideCustom: WorkflowSpecV2 = {
			...featureBase,
			id: 'custom-wide-recovery-v2',
			stages: [
				featureBase.stages[0],
				featureBase.stages[3],
				{
					...loopTemplate,
					stages: [
						{ ...stageProto, id: 'h1', label: 'H1', transitions: { pass: 'h2', fast_skip: 'h4' } },
						{ ...stageProto, id: 'h2', label: 'H2', transitions: { pass: 'h3', retry_h1: 'h1' } },
						{ ...stageProto, id: 'h3', label: 'H3', transitions: { pass: 'h4', redo_h1: 'h1' } },
						{
							...stageProto,
							id: 'h4',
							label: 'H4',
							transitions: {
								pass: '$change_done',
								rework_h2: 'h2',
								conflict: 'r1'
							}
						},
						{ ...stageProto, id: 'r1', label: 'R1', transitions: { pass: 'r2' } },
						{ ...stageProto, id: 'r2', label: 'R2', transitions: { pass: 'r3' } },
						{ ...stageProto, id: 'r3', label: 'R3', transitions: { pass: 'r4', retry_r2: 'r2' } },
						{ ...stageProto, id: 'r4', label: 'R4', transitions: { pass: 'h3', retry_r1: 'r1' } }
					]
				},
				featureBase.stages[featureBase.stages.length - 1]
			]
		};
		const customDag = buildWorkflowStepsDag(wideCustom);
		const box = customDag.containers[0];
		const customSkip = customDag.edges.find(
			(e) => e.fromKey.endsWith(':h1') && e.toKey.endsWith(':h4')
		);
		expect(customSkip).toBeDefined();
		expect(customSkip!.kind).toBe('skip');
		const happyBacktracks = customDag.edges.filter(
			(e) => e.kind === 'backtrack' && e.id.startsWith('inner:')
		);
		expect(happyBacktracks).toHaveLength(3);
		for (const n of customDag.nodes.filter((x) => x.scope === 'inner')) {
			expect(n.x).toBeGreaterThanOrEqual(box.x);
			expect(n.x + n.width).toBeLessThanOrEqual(box.x + box.width);
			expect(n.y).toBeGreaterThanOrEqual(box.y);
			expect(n.y + n.height).toBeLessThanOrEqual(box.y + box.height);
		}
		// Verify zero edge intersections with unrelated nodes across the entire custom fixture!
		for (const edge of customDag.edges) {
			for (let k = 0; k < edge.waypoints.length - 1; k++) {
				for (const n of customDag.nodes) {
					if (n.key === edge.fromKey || n.key === edge.toKey) continue;
					expect(segmentIntersectsRect(edge.waypoints[k], edge.waypoints[k + 1], n)).toBe(false);
				}
			}
		}
		expect(box.x + box.width).toBeLessThanOrEqual(customDag.width);
		expect(box.y + box.height).toBeLessThanOrEqual(customDag.height);
	});

	test('collapsing fan-out blocks and recovery sub-lanes compacts layout cleanly & zoom helpers keep cursor point stationary', () => {
		const tdd = BUILTIN_WORKFLOWS.find((w) => w.id === 'superpowers-tdd-v2')!;
		const expanded = buildWorkflowStepsDag(tdd);
		const collapsedLoop = buildWorkflowStepsDag(tdd, {
			collapsedLoops: new Set(['execute_tdd'])
		});
		const collapsedRec = buildWorkflowStepsDag(tdd, {
			collapsedRecoveryLoops: new Set(['execute_tdd'])
		});

		// Collapsing the fan-out container removes inner nodes/edges and dramatically shrinks total width
		expect(collapsedLoop.containers[0].collapsed).toBe(true);
		expect(collapsedLoop.containers[0].innerStageCount).toBe(10);
		expect(collapsedLoop.nodes.filter((n) => n.scope === 'inner')).toHaveLength(0);
		expect(collapsedLoop.width).toBeLessThan(expanded.width * 0.65);
		// Outer approve, all_merged, and replan edges remain intact & non-intersecting!
		expect(collapsedLoop.edges.some((e) => e.kind === 'replan')).toBe(true);
		expect(collapsedLoop.edges.some((e) => e.toKey === 'loop:execute_tdd')).toBe(true);
		expect(collapsedLoop.edges.some((e) => e.fromKey === 'loop:execute_tdd' && e.kind === 'primary')).toBe(true);
		for (const edge of collapsedLoop.edges) {
			for (let k = 0; k < edge.waypoints.length - 1; k++) {
				for (const n of collapsedLoop.nodes) {
					if (n.key === edge.fromKey || n.key === edge.toKey) continue;
					expect(segmentIntersectsRect(edge.waypoints[k], edge.waypoints[k + 1], n)).toBe(false);
				}
			}
		}

		// Collapsing just the recovery sub-lane hides recovery nodes/edges and shrinks height while keeping happy path!
		expect(collapsedRec.containers[0].recoveryCollapsed).toBe(true);
		expect(collapsedRec.nodes.filter((n) => n.lane === 'recovery')).toHaveLength(0);
		expect(collapsedRec.nodes.filter((n) => n.scope === 'inner' && n.lane === 'happy')).toHaveLength(8);
		expect(collapsedRec.height).toBeLessThan(expanded.height);

		// Pass 4 P1 #1: Recovery collapse clears a selected recovery stage while preserving happy-path selection!
		expect(
			shouldClearSelectionOnRecoveryCollapse(
				'inner:execute_tdd:conflict_resolve',
				'execute_tdd',
				expanded.nodes
			)
		).toBe(true);
		expect(
			shouldClearSelectionOnRecoveryCollapse(
				'inner:execute_tdd:implement',
				'execute_tdd',
				expanded.nodes
			)
		).toBe(false);

		// Pass 4 P1 #2: Fit scale fits wide TDD DAG completely inside a compact 600px modal viewport!
		const compactViewportW = 600;
		const fitCompact = computeFitScale(expanded.width, expanded.height, compactViewportW);
		expect(expanded.width * fitCompact).toBeLessThanOrEqual(compactViewportW - 24 + 2);

		// Pass 4 P1 #3: After manually panning right to the end of expanded TDD at 1:1, collapsing
		// clamps pan offsets back so the collapsed graph stays strictly visible (never a blank canvas)!
		const pannedFarRightX = 1000 - expanded.width;
		const clampedAfterCollapse = clampPanToViewport(
			pannedFarRightX,
			0,
			collapsedLoop.width,
			collapsedLoop.height,
			1,
			1000,
			320
		);
		expect(clampedAfterCollapse.panX + collapsedLoop.width).toBeGreaterThan(200);
		expect(clampedAfterCollapse.panX).toBeLessThanOrEqual(16);

		// Zoom helpers clamp bounds, fit wide DAGs cleanly, and preserve the exact world coordinate under the cursor
		expect(clampZoom(0.05)).toBe(0.35);
		expect(clampZoom(fitCompact, fitCompact)).toBe(fitCompact);
		expect(clampZoom(0.1, fitCompact)).toBe(fitCompact);
		expect(clampZoom(5.0)).toBe(2.2);
		expect(computeFitScale(2000, 400, 1000)).toBeCloseTo(0.488, 2);
		expect(computeFitScale(500, 200, 1200)).toBe(1);

		// Pass 5 P1 #2: Tall narrow Run Details DAG (e.g. 600×816 inside 1000×580 canvas) scales to fit BOTH axes!
		const tallFit = computeFitScale(600, 816, 1000, 580);
		expect(600 * tallFit).toBeLessThanOrEqual(1000 - 24 + 1);
		expect(816 * tallFit).toBeLessThanOrEqual(580 - 24 + 1);

		const z = zoomAroundPoint(1, 1.5, 20, 10, 320, 160);
		const worldBeforeX = (320 - 20) / 1;
		const worldBeforeY = (160 - 10) / 1;
		const worldAfterX = (320 - z.panX) / z.scale;
		const worldAfterY = (160 - z.panY) / z.scale;
		expect(worldAfterX).toBeCloseTo(worldBeforeX, 6);
		expect(worldAfterY).toBeCloseTo(worldBeforeY, 6);
	});

	test('filters and paginates Workflow Catalog rows cleanly across use-case pills, token boundaries & search queries', () => {
		expect(WORKFLOW_FILTER_PILLS.map((p) => p.id)).toEqual([
			'all',
			'core',
			'methodology',
			'custom',
			'parallel_dag',
			'stacked',
			'fast_low_gates',
			'spec_tdd',
			'readonly_docs'
		]);

		const parallel = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, { filter: 'parallel_dag' });
		expect(parallel.filtered.map((w) => w.id)).toEqual(['gsd-waves-v2', 'ralph-oracle-v2']);

		const stacked = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, { filter: 'stacked' });
		expect(stacked.filtered.map((w) => w.id)).toEqual(['refactor-stacked-v2', 'gsd-waves-v2']);

		const lowGates = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, { filter: 'fast_low_gates' });
		expect(lowGates.filtered.map((w) => w.id)).toContain('bugfix-fast-v2');
		expect(lowGates.filtered.map((w) => w.id)).toContain('ralph-oracle-v2');

		const specTdd = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, { filter: 'spec_tdd' });
		expect(specTdd.filtered.map((w) => w.id)).toContain('superpowers-tdd-v2');
		expect(specTdd.filtered.map((w) => w.id)).toContain('openspec-brownfield-v2');
		expect(specTdd.filtered.map((w) => w.id)).toContain('bmad-agile-v2');

		const roDocs = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, { filter: 'readonly_docs' });
		expect(roDocs.filtered.map((w) => w.id)).toEqual(['research-spike-v2', 'doc-sync-v2']);

		// Pass 7 P2: Token-boundary matching prevents false positives on `docker-build-v2` and `inspection-v2`!
		const bugBase = BUILTIN_WORKFLOWS.find((w) => w.id === 'bugfix-fast-v2')!;
		const customDocker: WorkflowSpecV2 = {
			...bugBase,
			id: 'docker-build-v2',
			workflow_family: 'docker-build'
		};
		const customInspection: WorkflowSpecV2 = {
			...bugBase,
			id: 'inspection-v2',
			workflow_family: 'inspection'
		};
		expect(
			filterAndPaginateWorkflows([customDocker, customInspection], { filter: 'readonly_docs' })
				.filtered
		).toHaveLength(0);
		expect(
			filterAndPaginateWorkflows([customDocker, customInspection], { filter: 'spec_tdd' }).filtered
		).toHaveLength(0);
		expect(
			filterAndPaginateWorkflows([customDocker, customInspection], { filter: 'custom' }).filtered.map(
				(w) => w.id
			)
		).toEqual(['docker-build-v2', 'inspection-v2']);

		// Paged mode (5/page & 10/page)
		const p1 = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, {
			filter: 'all',
			page: 1,
			pageSize: 5
		});
		expect(p1.totalPages).toBe(2);
		expect(p1.items).toHaveLength(5);
		const p2 = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, {
			filter: 'all',
			page: 99,
			pageSize: 5
		});
		expect(p2.page).toBe(2);
		expect(p2.items).toHaveLength(5);
		const p10 = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, {
			filter: 'all',
			page: 1,
			pageSize: 10
		});
		expect(p10.totalPages).toBe(1);
		expect(p10.items).toHaveLength(10);

		// Combined filter + search + empty match
		const searched = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, {
			filter: 'parallel_dag',
			query: 'oracle'
		});
		expect(searched.filtered.map((w) => w.id)).toEqual(['ralph-oracle-v2']);
		const emptySearch = filterAndPaginateWorkflows(BUILTIN_WORKFLOWS, {
			filter: 'core',
			query: 'oracle'
		});
		expect(emptySearch.filtered).toHaveLength(0);

		const gsdOv = getWorkflowRowOverview(BUILTIN_WORKFLOWS.find((w) => w.id === 'gsd-waves-v2')!);
		expect(gsdOv.concurrencyBadge).toBe('max 3 active');
		expect(gsdOv.overlapGuard).toBe(true);
		expect(gsdOv.branchLabel).toBe('Stacked PRs');
	});
});
