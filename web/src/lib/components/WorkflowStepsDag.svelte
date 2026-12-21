<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import type { WorkflowSpecV2 } from '$lib/generated';
	import {
		buildWorkflowStepsDag,
		clampPanToViewport,
		clampZoom,
		computeFitScale,
		formatTerminalTarget,
		MAX_DAG_ZOOM,
		MIN_DAG_ZOOM,
		shouldClearSelectionOnRecoveryCollapse,
		zoomAroundPoint,
		type WorkflowDagContainer,
		type WorkflowDagEdge,
		type WorkflowDagNode
	} from '$lib/workflow-dag';

	let {
		workflow,
		compact = false
	}: {
		workflow: WorkflowSpecV2;
		compact?: boolean;
	} = $props();

	// Hydration-stable per-instance ID prevents duplicate SVG `<marker>` IDs across multiple mounted DAGs
	const instanceUid = $props.id();

	let showAllEdgeLabels = $state(false);
	let selectedKey = $state<string | null>(null);
	let collapsedLoopIds = $state<string[]>([]);
	let collapsedRecoveryIds = $state<string[]>([]);

	// Modern interactive zoom & pan viewport state
	let viewportEl = $state<HTMLDivElement | null>(null);
	let viewportWidth = $state(0);
	let viewportHeight = $state(0);
	let zoom = $state(1);
	let panX = $state(0);
	let panY = $state(0);
	let isPanning = $state(false);
	let panPointerId: number | null = null;
	let panOriginX = 0;
	let panOriginY = 0;
	let panStartX = 0;
	let panStartY = 0;
	const activePointers = new Map<number, { x: number; y: number }>();
	let lastPinchDist = 0;
	let userAdjustedZoom = $state(false);

	const collapsedLoopsSet = $derived(new Set(collapsedLoopIds));
	const collapsedRecoverySet = $derived(new Set(collapsedRecoveryIds));

	const dag = $derived(
		buildWorkflowStepsDag(workflow, {
			collapsedLoops: collapsedLoopsSet,
			collapsedRecoveryLoops: collapsedRecoverySet
		})
	);

	const allLoopIds = $derived(
		workflow.stages.filter((s) => s.kind === 'change_loop').map((s) => s.id)
	);
	const allLoopsCollapsed = $derived(
		allLoopIds.length > 0 && allLoopIds.every((id) => collapsedLoopsSet.has(id))
	);
	const zoomPct = $derived(Math.round(zoom * 100));
	const currentFitScale = $derived(
		viewportWidth > 0
			? computeFitScale(
					dag.width,
					dag.height,
					viewportWidth,
					compact ? viewportHeight : undefined,
					compact ? 0.92 : 1
				)
			: 1
	);
	const effectiveMinZoom = $derived(Math.min(MIN_DAG_ZOOM, currentFitScale));

	function fitToViewport(width = viewportWidth, height = viewportHeight) {
		if (width <= 0) return;
		const nextScale = computeFitScale(
			dag.width,
			dag.height,
			width,
			compact ? height : undefined,
			compact ? 0.92 : 1
		);
		zoom = nextScale;
		const clamped = clampPanToViewport(12, 8, dag.width, dag.height, nextScale, width, height);
		panX = clamped.panX;
		panY = clamped.panY;
	}

	function resetZoom100() {
		userAdjustedZoom = true;
		zoom = 1;
		panX = 12;
		panY = 8;
	}

	function handleFitClick() {
		userAdjustedZoom = false;
		fitToViewport();
	}

	function stepZoom(delta: number) {
		userAdjustedZoom = true;
		const cx = viewportWidth > 0 ? viewportWidth / 2 : dag.width / 2;
		const cy = viewportHeight > 0 ? viewportHeight / 2 : dag.height / 2;
		const next = zoomAroundPoint(
			zoom,
			clampZoom(zoom + delta, effectiveMinZoom),
			panX,
			panY,
			cx,
			cy,
			effectiveMinZoom
		);
		zoom = next.scale;
		panX = next.panX;
		panY = next.panY;
	}

	function handleWheel(e: WheelEvent) {
		if (!(e.ctrlKey || e.metaKey)) return;
		e.preventDefault();
		if (!viewportEl) return;
		const rect = viewportEl.getBoundingClientRect();
		const px = e.clientX - rect.left;
		const py = e.clientY - rect.top;
		const factor = Math.exp(-e.deltaY * 0.0045);
		const next = zoomAroundPoint(zoom, zoom * factor, panX, panY, px, py, effectiveMinZoom);
		userAdjustedZoom = true;
		zoom = next.scale;
		panX = next.panX;
		panY = next.panY;
	}

	function handlePointerDown(e: PointerEvent) {
		if (e.pointerType === 'mouse' && e.button !== 0) return;
		const target = e.target as Element | null;
		if (target?.closest('[data-dag-interactive]')) return;
		(e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
		activePointers.set(e.pointerId, { x: e.clientX, y: e.clientY });

		if (activePointers.size === 1) {
			isPanning = true;
			panPointerId = e.pointerId;
			panStartX = e.clientX;
			panStartY = e.clientY;
			panOriginX = panX;
			panOriginY = panY;
			lastPinchDist = 0;
		} else if (activePointers.size === 2) {
			isPanning = false;
			panPointerId = null;
			const pts = Array.from(activePointers.values());
			lastPinchDist = Math.hypot(pts[1].x - pts[0].x, pts[1].y - pts[0].y);
		}
	}

	function handlePointerMove(e: PointerEvent) {
		if (!activePointers.has(e.pointerId)) return;
		activePointers.set(e.pointerId, { x: e.clientX, y: e.clientY });

		if (activePointers.size === 2 && viewportEl) {
			const pts = Array.from(activePointers.values());
			const dist = Math.hypot(pts[1].x - pts[0].x, pts[1].y - pts[0].y);
			if (lastPinchDist > 8 && dist > 8) {
				const rect = viewportEl.getBoundingClientRect();
				const midX = (pts[0].x + pts[1].x) / 2 - rect.left;
				const midY = (pts[0].y + pts[1].y) / 2 - rect.top;
				const next = zoomAroundPoint(
					zoom,
					zoom * (dist / lastPinchDist),
					panX,
					panY,
					midX,
					midY,
					effectiveMinZoom
				);
				userAdjustedZoom = true;
				zoom = next.scale;
				panX = next.panX;
				panY = next.panY;
			}
			lastPinchDist = dist;
			return;
		}

		if (isPanning && e.pointerId === panPointerId) {
			userAdjustedZoom = true;
			panX = panOriginX + (e.clientX - panStartX);
			panY = panOriginY + (e.clientY - panStartY);
		}
	}

	function handlePointerUp(e: PointerEvent) {
		activePointers.delete(e.pointerId);
		const el = e.currentTarget as HTMLElement;
		if (el.hasPointerCapture(e.pointerId)) {
			el.releasePointerCapture(e.pointerId);
		}
		if (activePointers.size === 1) {
			const [remId, remPt] = Array.from(activePointers.entries())[0];
			isPanning = true;
			panPointerId = remId;
			panStartX = remPt.x;
			panStartY = remPt.y;
			panOriginX = panX;
			panOriginY = panY;
			lastPinchDist = 0;
		} else {
			isPanning = false;
			panPointerId = null;
			lastPinchDist = 0;
		}
	}

	// Reset selection & collapse state and auto-fit cleanly when switching workflows
	$effect(() => {
		const _wfId = workflow.id;
		selectedKey = null;
		collapsedLoopIds = [];
		collapsedRecoveryIds = [];
		userAdjustedZoom = false;
		untrack(() => {
			if (viewportWidth > 0) fitToViewport(viewportWidth, viewportHeight);
		});
	});

	// Re-fit smoothly on resize/collapse when auto-fitted, OR clamp pan bounds when user manually panned (Pass 4 P1 #3)
	$effect(() => {
		const w = dag.width;
		const h = dag.height;
		const vw = viewportWidth;
		const vh = viewportHeight;
		if (vw <= 0) return;
		if (!userAdjustedZoom) {
			untrack(() => fitToViewport(vw, vh));
		} else {
			untrack(() => {
				const clamped = clampPanToViewport(panX, panY, w, h, zoom, vw, vh);
				panX = clamped.panX;
				panY = clamped.panY;
			});
		}
	});

	onMount(() => {
		if (!viewportEl) return;
		const updateSize = () => {
			if (!viewportEl) return;
			viewportWidth = viewportEl.clientWidth;
			viewportHeight = viewportEl.clientHeight;
		};
		updateSize();
		const ro = new ResizeObserver(() => updateSize());
		ro.observe(viewportEl);
		return () => ro.disconnect();
	});

	function toggleLoopCollapse(loopId: string) {
		if (collapsedLoopsSet.has(loopId)) {
			collapsedLoopIds = collapsedLoopIds.filter((id) => id !== loopId);
		} else {
			collapsedLoopIds = [...collapsedLoopIds, loopId];
			// Clear selection if it pointed to an inner node inside the newly collapsed loop
			if (selectedKey?.startsWith(`inner:${loopId}:`)) {
				selectedKey = null;
			}
		}
	}

	function toggleAllLoops() {
		if (allLoopsCollapsed) {
			collapsedLoopIds = [];
		} else {
			collapsedLoopIds = [...allLoopIds];
			if (selectedKey?.startsWith('inner:')) {
				selectedKey = null;
			}
		}
	}

	function toggleRecoveryCollapse(loopId: string) {
		if (collapsedRecoverySet.has(loopId)) {
			collapsedRecoveryIds = collapsedRecoveryIds.filter((id) => id !== loopId);
		} else {
			// Pass 4 P1 #1: Inspect `dag.nodes` BEFORE mutating `collapsedRecoveryIds` so stale
			// recovery selections are cleared cleanly instead of reading the post-collapse DAG!
			const shouldClear = shouldClearSelectionOnRecoveryCollapse(selectedKey, loopId, dag.nodes);
			collapsedRecoveryIds = [...collapsedRecoveryIds, loopId];
			if (shouldClear) selectedKey = null;
		}
	}

	const selectedNode = $derived.by((): WorkflowDagNode | null => {
		if (!selectedKey) return null;
		return dag.nodes.find((n) => n.key === selectedKey) ?? null;
	});

	const selectedContainer = $derived.by((): WorkflowDagContainer | null => {
		if (!selectedKey || !selectedKey.startsWith('loop:')) return null;
		const loopId = selectedKey.slice('loop:'.length);
		return dag.containers.find((c) => c.loopStageId === loopId) ?? null;
	});

	function selectKey(key: string) {
		if (compact) return;
		selectedKey = selectedKey === key ? null : key;
	}

	function handleKeySelect(e: KeyboardEvent, fn: () => void) {
		if (e.key === 'Enter' || e.key === ' ') {
			e.preventDefault();
			fn();
		}
	}

	function nodeStroke(node: WorkflowDagNode): string {
		if (node.kind === 'terminal') return 'var(--ctp-green)';
		if (node.kind === 'human') return 'var(--ctp-yellow)';
		if (node.kind === 'wait') return 'var(--ctp-lavender)';
		if (node.lane === 'recovery') return 'var(--ctp-peach)';
		return 'var(--ctp-blue)';
	}

	function nodeFill(node: WorkflowDagNode): string {
		if (node.kind === 'terminal' || node.lane === 'recovery') return 'var(--ctp-mantle)';
		return 'var(--ctp-base)';
	}

	function nodeDash(node: WorkflowDagNode): string | undefined {
		if (node.kind === 'wait') return '5 3';
		return undefined;
	}

	function badgeColor(node: WorkflowDagNode): string {
		if (node.kind === 'terminal') return 'var(--ctp-status-green)';
		if (node.kind === 'human') return 'var(--ctp-status-yellow)';
		if (node.kind === 'wait') return 'var(--ctp-lavender)';
		if (node.lane === 'recovery') return 'var(--ctp-peach)';
		return 'var(--ctp-status-blue)';
	}

	function edgeStroke(edge: WorkflowDagEdge): string {
		switch (edge.kind) {
			case 'replan':
				return 'var(--ctp-peach)';
			case 'recovery':
				return 'var(--ctp-mauve)';
			case 'backtrack':
				return 'var(--ctp-overlay1)';
			case 'skip':
				return 'var(--ctp-teal)';
			default:
				return 'var(--ctp-blue)';
		}
	}

	function edgeDash(edge: WorkflowDagEdge): string | undefined {
		if (edge.kind === 'backtrack') return '4 4';
		if (edge.kind === 'replan') return '7 3';
		if (edge.kind === 'recovery') return '3 3';
		if (edge.kind === 'skip') return '6 3';
		return undefined;
	}

	function truncateLabel(text: string, maxChars: number): string {
		if (text.length <= maxChars) return text;
		return `${text.slice(0, maxChars - 1)}…`;
	}

	function markerForEdge(edge: WorkflowDagEdge): string {
		if (edge.kind === 'replan') return `url(#wf-arrow-replan-${instanceUid})`;
		if (edge.kind === 'recovery') return `url(#wf-arrow-rec-${instanceUid})`;
		if (edge.kind === 'backtrack') return `url(#wf-arrow-back-${instanceUid})`;
		if (edge.kind === 'skip') return `url(#wf-arrow-skip-${instanceUid})`;
		return `url(#wf-arrow-pri-${instanceUid})`;
	}

	function visibleEdgeLabels(edges: readonly WorkflowDagEdge[]): WorkflowDagEdge[] {
		return edges.filter(
			(e) => Boolean(e.label) && (showAllEdgeLabels || e.kind === 'replan' || e.kind === 'skip')
		);
	}

	const canvasHeightPx = $derived(
		compact
			? Math.min(250, Math.max(165, Math.round(dag.height * 0.72) + 20))
			: Math.min(540, Math.max(260, Math.round(dag.height * Math.min(zoom, 1.15)) + 28))
	);
</script>

<div class="space-y-2.5 min-w-0">
	<!-- Toolbar / Legend + Modern Zoom & Subflow Collapse Controls -->
	<div class="flex flex-wrap items-center justify-between gap-2 text-[11px]">
		<div class="flex flex-wrap items-center gap-2 text-ctp-subtext0">
			<span class="font-semibold text-ctp-text">
				{compact ? 'Workflow Steps Preview' : 'Interactive Workflow Steps DAG'}
			</span>
			<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-teal">
				{dag.fanOutSummary}
			</span>
		</div>

		<div class="flex flex-wrap items-center gap-2 text-[10px]">
			{#if !compact}
				<span class="inline-flex items-center gap-1 text-ctp-subtext0">
					<span class="inline-block h-2.5 w-2.5 rounded-sm border border-ctp-blue bg-ctp-base"></span>
					AI Agent
				</span>
				<span class="inline-flex items-center gap-1 text-ctp-subtext0">
					<span class="inline-block h-2.5 w-2.5 rounded-sm border border-ctp-yellow bg-ctp-base"></span>
					Human Gate (0 tok)
				</span>
				<span class="inline-flex items-center gap-1 text-ctp-subtext0">
					<span class="inline-block h-2.5 w-2.5 rounded-sm border border-dashed border-ctp-lavender bg-ctp-base"></span>
					External Wait (0 tok)
				</span>
				<span class="inline-flex items-center gap-1 text-ctp-subtext0">
					<span class="inline-block h-2.5 w-2.5 rounded-sm border border-ctp-teal bg-ctp-teal/15"></span>
					Change (1 PR) Fan-Out
				</span>
			{/if}

			{#if allLoopIds.length > 0}
				<button
					type="button"
					onclick={toggleAllLoops}
					class="rounded border border-ctp-teal/45 bg-ctp-teal/10 hover:bg-ctp-teal/18 px-2 py-0.5 font-mono text-[10px] text-ctp-teal transition cursor-pointer"
				>
					{allLoopsCollapsed ? '▸ Expand fan-out' : '▾ Collapse fan-out'}
				</button>
			{/if}

			{#if !compact}
				<button
					type="button"
					aria-pressed={showAllEdgeLabels}
					onclick={() => (showAllEdgeLabels = !showAllEdgeLabels)}
					class="rounded border px-2 py-0.5 font-mono text-[10px] transition cursor-pointer {showAllEdgeLabels
						? 'border-ctp-lavender/60 bg-ctp-lavender/15 text-ctp-lavender'
						: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0 hover:text-ctp-text'}"
				>
					{showAllEdgeLabels ? 'Hide labels' : 'Show all labels'}
				</button>
			{/if}

			<!-- Modern Zoom Controls -->
			<div
				class="inline-flex items-center rounded border border-ctp-surface1 bg-ctp-base divide-x divide-ctp-surface0 font-mono text-[10px]"
				role="group"
				aria-label="DAG zoom controls"
			>
				<button
					type="button"
					aria-label="Zoom out"
					disabled={zoom <= effectiveMinZoom}
					onclick={() => stepZoom(-0.15)}
					class="px-1.5 py-0.5 text-ctp-subtext1 hover:text-ctp-text hover:bg-ctp-surface0 disabled:opacity-35 cursor-pointer"
				>
					−
				</button>
				<span class="px-1.5 py-0.5 text-ctp-text tabular-nums min-w-[40px] text-center">
					{zoomPct}%
				</span>
				<button
					type="button"
					aria-label="Zoom in"
					disabled={zoom >= MAX_DAG_ZOOM}
					onclick={() => stepZoom(0.15)}
					class="px-1.5 py-0.5 text-ctp-subtext1 hover:text-ctp-text hover:bg-ctp-surface0 disabled:opacity-35 cursor-pointer"
				>
					+
				</button>
				<button
					type="button"
					title="Fit full DAG to viewport"
					onclick={handleFitClick}
					class="px-1.5 py-0.5 text-ctp-subtext1 hover:text-ctp-text hover:bg-ctp-surface0 cursor-pointer"
				>
					Fit
				</button>
				<button
					type="button"
					title="Reset to 100%"
					onclick={resetZoom100}
					class="px-1.5 py-0.5 text-ctp-subtext1 hover:text-ctp-text hover:bg-ctp-surface0 cursor-pointer"
				>
					1:1
				</button>
			</div>
		</div>
	</div>

	<!-- Interactive Zoom & Drag-Pan Canvas -->
	<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
	<div
		bind:this={viewportEl}
		role="region"
		aria-label="Zoomable workflow DAG canvas — pinch or Ctrl/Cmd+scroll to zoom, drag background to pan"
		onwheel={handleWheel}
		onpointerdown={handlePointerDown}
		onpointermove={handlePointerMove}
		onpointerup={handlePointerUp}
		onpointercancel={handlePointerUp}
		style="height: {canvasHeightPx}px;"
		class="relative overflow-hidden rounded-lg border border-ctp-surface0 bg-ctp-crust/55 touch-none select-none {isPanning
			? 'cursor-grabbing'
			: 'cursor-grab'}"
	>
		<svg
			width="100%"
			height="100%"
			role={compact ? 'img' : 'group'}
			aria-label="Workflow steps DAG for {workflow.id}"
			class="block h-full w-full"
		>
			<defs>
				<marker
					id="wf-arrow-pri-{instanceUid}"
					viewBox="0 0 10 10"
					refX="9"
					refY="5"
					markerWidth="6"
					markerHeight="6"
					orient="auto-start-reverse"
				>
					<path d="M 0 1 L 10 5 L 0 9 z" fill="var(--ctp-blue)" />
				</marker>
				<marker
					id="wf-arrow-skip-{instanceUid}"
					viewBox="0 0 10 10"
					refX="9"
					refY="5"
					markerWidth="6"
					markerHeight="6"
					orient="auto-start-reverse"
				>
					<path d="M 0 1 L 10 5 L 0 9 z" fill="var(--ctp-teal)" />
				</marker>
				<marker
					id="wf-arrow-back-{instanceUid}"
					viewBox="0 0 10 10"
					refX="9"
					refY="5"
					markerWidth="5.5"
					markerHeight="5.5"
					orient="auto-start-reverse"
				>
					<path d="M 0 1 L 10 5 L 0 9 z" fill="var(--ctp-overlay1)" />
				</marker>
				<marker
					id="wf-arrow-rec-{instanceUid}"
					viewBox="0 0 10 10"
					refX="9"
					refY="5"
					markerWidth="5.5"
					markerHeight="5.5"
					orient="auto-start-reverse"
				>
					<path d="M 0 1 L 10 5 L 0 9 z" fill="var(--ctp-mauve)" />
				</marker>
				<marker
					id="wf-arrow-replan-{instanceUid}"
					viewBox="0 0 10 10"
					refX="9"
					refY="5"
					markerWidth="6"
					markerHeight="6"
					orient="auto-start-reverse"
				>
					<path d="M 0 1 L 10 5 L 0 9 z" fill="var(--ctp-peach)" />
				</marker>
			</defs>

			<g transform="translate({panX}, {panY}) scale({zoom})">
				<!-- 1. Compound Fan-Out Containers (`change_loop`: layered multi-card visual + Collapse/Expand!) -->
				{#each dag.containers as c (c.loopStageId)}
					{@const isSelected = selectedKey === `loop:${c.loopStageId}`}
					<g>
						<!-- Stacked card echoes behind the main box -->
						<rect
							x={c.x + 8}
							y={c.y + 8}
							width={c.width}
							height={c.height}
							rx="12"
							fill="var(--ctp-mantle)"
							stroke="var(--ctp-teal)"
							stroke-opacity="0.22"
							stroke-width="1.2"
						/>
						<rect
							x={c.x + 4}
							y={c.y + 4}
							width={c.width}
							height={c.height}
							rx="12"
							fill="var(--ctp-mantle)"
							stroke="var(--ctp-teal)"
							stroke-opacity="0.38"
							stroke-width="1.2"
						/>
						<rect
							x={c.x}
							y={c.y}
							width={c.width}
							height={c.height}
							rx="12"
							fill="var(--ctp-mantle)"
							stroke={isSelected ? 'var(--ctp-lavender)' : 'var(--ctp-teal)'}
							stroke-opacity={isSelected ? '0.95' : '0.78'}
							stroke-width={isSelected ? '2.2' : '1.6'}
						/>

						{#if c.collapsed}
							<!-- Collapsed Fan-Out Summary Block -->
							<g
								data-dag-interactive
								role="button"
								tabindex={compact ? -1 : 0}
								aria-disabled={compact ? 'true' : undefined}
								aria-pressed={!compact ? isSelected : undefined}
								aria-label="Collapsed Per-Change Fan-Out {c.label} ({c.innerStageCount} inner steps)"
								class={compact ? '' : 'cursor-pointer'}
								onclick={() => selectKey(`loop:${c.loopStageId}`)}
								onkeydown={(e) => handleKeySelect(e, () => selectKey(`loop:${c.loopStageId}`))}
							>
								<title>
									Collapsed Per-Change Fan-Out ({c.loopStageId}) — click Expand to inspect all {c.innerStageCount} inner stages
								</title>
								<text
									x={c.x + 12}
									y={c.y + 18}
									fill="var(--ctp-teal)"
									font-size="9"
									font-weight="700"
									font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
								>
									PER-CHANGE FAN-OUT · CHANGE (1 PR)
								</text>
								<text
									x={c.x + 12}
									y={c.y + 37}
									fill="var(--ctp-text)"
									font-size="11.5"
									font-weight="600"
								>
									{truncateLabel(c.label, 27)}
								</text>
								<text
									x={c.x + 12}
									y={c.y + 53}
									fill="var(--ctp-subtext0)"
									font-size="9"
									font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
								>
									{truncateLabel(
										`${c.executionLabel}${c.concurrencyBadge ? ` · ${c.concurrencyBadge}` : ''}`,
										34
									)}
								</text>
							</g>
							<!-- Expand Pill Button -->
							<g
								data-dag-interactive
								role="button"
								tabindex="0"
								aria-expanded="false"
								aria-label="Expand {c.label} ({c.innerStageCount} steps)"
								class="cursor-pointer"
								onclick={(e) => {
									e.stopPropagation();
									toggleLoopCollapse(c.loopStageId);
								}}
								onkeydown={(e) => handleKeySelect(e, () => toggleLoopCollapse(c.loopStageId))}
							>
								<rect
									x={c.x + 12}
									y={c.y + 60}
									width="118"
									height="18"
									rx="5"
									fill="var(--ctp-surface0)"
									stroke="var(--ctp-teal)"
									stroke-width="1"
								/>
								<text
									x={c.x + 71}
									y={c.y + 72}
									text-anchor="middle"
									fill="var(--ctp-teal)"
									font-size="9"
									font-weight="700"
									font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
								>
									▸ Expand {c.innerStageCount} steps
								</text>
							</g>
						{:else}
							<!-- Expanded Fan-Out Header Banner (Pass 4 P2 #4: budget text strictly left of 88px Collapse pill) -->
							{@const headerAvailPx = Math.max(120, c.width - 108)}
							{@const headerTitleChars = Math.max(14, Math.floor(headerAvailPx / 6.6))}
							{@const headerSubChars = Math.max(18, Math.floor(headerAvailPx / 5.9))}
							{@const fullHeaderTitle = `PER-CHANGE FAN-OUT · CHANGE (1 PR) · ${c.label}`}
							{@const fullHeaderSub = `${c.executionLabel}${c.concurrencyBadge ? ` · ${c.concurrencyBadge}` : ''}${c.overlapGuard ? ' · overlap-guard' : ''} · ${c.branchStrategyLabel}`}
							<g
								data-dag-interactive
								role="button"
								tabindex={compact ? -1 : 0}
								aria-disabled={compact ? 'true' : undefined}
								aria-pressed={!compact ? isSelected : undefined}
								aria-label="Inspect Per-Change Fan-Out {c.label} ({c.loopStageId})"
								class={compact ? '' : 'cursor-pointer'}
								onclick={() => selectKey(`loop:${c.loopStageId}`)}
								onkeydown={(e) => handleKeySelect(e, () => selectKey(`loop:${c.loopStageId}`))}
							>
								<title>
									Per-Change Fan-Out ({c.loopStageId} · kind: change_loop) — spawns 1..N isolated Changes (1 PR each)
								</title>
								<rect
									x={c.x + 1}
									y={c.y + 1}
									width={c.width - 2}
									height="38"
									rx="11"
									fill="var(--ctp-surface0)"
									fill-opacity="0.55"
								/>
								<text
									x={c.x + 14}
									y={c.y + 16}
									fill="var(--ctp-teal)"
									font-size="10.5"
									font-weight="700"
									font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
								>
									{truncateLabel(fullHeaderTitle, headerTitleChars)}
								</text>
								<text
									x={c.x + 14}
									y={c.y + 31}
									fill="var(--ctp-subtext0)"
									font-size="9.5"
									font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
								>
									{truncateLabel(fullHeaderSub, headerSubChars)}
								</text>
							</g>

							<!-- Collapse Subflow Pill Button (top-right of header) -->
							<g
								data-dag-interactive
								role="button"
								tabindex="0"
								aria-expanded="true"
								aria-label="Collapse {c.label} subflow"
								class="cursor-pointer"
								onclick={(e) => {
									e.stopPropagation();
									toggleLoopCollapse(c.loopStageId);
								}}
								onkeydown={(e) => handleKeySelect(e, () => toggleLoopCollapse(c.loopStageId))}
							>
								<rect
									x={c.x + c.width - 88}
									y={c.y + 9}
									width="76"
									height="20"
									rx="5"
									fill="var(--ctp-base)"
									stroke="var(--ctp-teal)"
									stroke-opacity="0.7"
									stroke-width="1"
								/>
								<text
									x={c.x + c.width - 50}
									y={c.y + 22}
									text-anchor="middle"
									fill="var(--ctp-teal)"
									font-size="9"
									font-weight="700"
									font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
								>
									▾ Collapse
								</text>
							</g>

							<!-- Interactive Recovery Sub-Lane Divider + Collapse/Expand Toggle -->
							{#if c.hasRecoveryLane && c.recoveryLaneY !== null}
								<line
									x1={c.x + 16}
									y1={c.recoveryLaneY}
									x2={c.x + c.width - 16}
									y2={c.recoveryLaneY}
									stroke="var(--ctp-surface1)"
									stroke-dasharray="4 4"
									stroke-width="1"
								/>
								<g
									data-dag-interactive
									role="button"
									tabindex="0"
									aria-expanded={!c.recoveryCollapsed}
									aria-label={c.recoveryCollapsed
										? `Show recovery sub-lane (${c.recoveryStageCount} steps)`
										: `Hide recovery sub-lane (${c.recoveryStageCount} steps)`}
									class="cursor-pointer"
									onclick={(e) => {
										e.stopPropagation();
										toggleRecoveryCollapse(c.loopStageId);
									}}
									onkeydown={(e) => handleKeySelect(e, () => toggleRecoveryCollapse(c.loopStageId))}
								>
									<rect
										x={c.x + 16}
										y={c.recoveryLaneY + 4}
										width="265"
										height="17"
										rx="4"
										fill="var(--ctp-base)"
										stroke="var(--ctp-surface1)"
										stroke-width="0.9"
									/>
									<text
										x={c.x + 24}
										y={c.recoveryLaneY + 15.5}
										fill="var(--ctp-overlay1)"
										font-size="8.8"
										font-weight="600"
										font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
									>
										{c.recoveryCollapsed
											? `▸ SHOW RECOVERY & CONFLICT SUB-LANE (${c.recoveryStageCount} steps)`
											: `▾ RECOVERY & CONFLICT SUB-LANE (${c.recoveryStageCount} steps · muted)`}
									</text>
								</g>
							{/if}
						{/if}
					</g>
				{/each}

				<!-- 2. Directed Edge Paths -->
				{#each dag.edges as edge (edge.id)}
					<path
						d={edge.path}
						fill="none"
						opacity={edge.kind === 'backtrack' ? 0.65 : edge.kind === 'recovery' ? 0.78 : 0.95}
						stroke={edgeStroke(edge)}
						stroke-width={edge.kind === 'primary' ? '1.8' : '1.3'}
						stroke-dasharray={edgeDash(edge)}
						marker-end={markerForEdge(edge)}
					/>
				{/each}

				<!-- 3. Stage & Terminal Nodes -->
				{#each dag.nodes as node (node.key)}
					{@const isSelected = selectedKey === node.key}
					{@const isInteractive = !compact && node.kind !== 'terminal'}
					<g
						data-dag-interactive={isInteractive ? 'true' : undefined}
						role="button"
						tabindex={isInteractive ? 0 : -1}
						aria-disabled={isInteractive ? undefined : 'true'}
						aria-pressed={isInteractive ? isSelected : undefined}
						aria-label={isInteractive
							? `Inspect stage ${node.label} (${node.kindLabel}, id ${node.stageId})`
							: `${node.label}: ${node.costHint}`}
						class={isInteractive ? 'cursor-pointer' : ''}
						opacity={node.lane === 'recovery' && !isSelected ? 0.85 : 1}
						onclick={() => {
							if (isInteractive) selectKey(node.key);
						}}
						onkeydown={(e) => {
							if (isInteractive) handleKeySelect(e, () => selectKey(node.key));
						}}
					>
						<title>
							{node.label} ({node.stageId} · YAML kind: {node.kind}{node.boardColumn ? ` · col: ${node.boardColumn}` : ''})
						</title>
						<rect
							x={node.x}
							y={node.y}
							width={node.width}
							height={node.height}
							rx={node.kind === 'terminal' ? '22' : node.kind === 'human' ? '14' : '9'}
							fill={nodeFill(node)}
							stroke={isSelected ? 'var(--ctp-lavender)' : nodeStroke(node)}
							stroke-width={isSelected ? '2.4' : node.kind === 'human' ? '1.9' : '1.4'}
							stroke-dasharray={nodeDash(node)}
						/>
						{#if node.kind === 'terminal'}
							<text
								x={node.x + node.width / 2}
								y={node.y + 19}
								text-anchor="middle"
								fill="var(--ctp-status-green)"
								font-size="11"
								font-weight="700"
							>
								✓ {node.label}
							</text>
							<text
								x={node.x + node.width / 2}
								y={node.y + 34}
								text-anchor="middle"
								fill="var(--ctp-subtext0)"
								font-size="8.5"
								font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
							>
								{truncateLabel(node.costHint, 17)}
							</text>
						{:else}
							<text
								x={node.x + 10}
								y={node.y + 16}
								fill={badgeColor(node)}
								font-size="8.5"
								font-weight="700"
								font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
							>
								{node.kindLabel.toUpperCase()}
							</text>
							<text
								x={node.x + 10}
								y={node.y + 35}
								fill="var(--ctp-text)"
								font-size="11"
								font-weight="600"
							>
								{truncateLabel(node.label, 20)}
							</text>
							<text
								x={node.x + 10}
								y={node.y + 52}
								fill="var(--ctp-subtext0)"
								font-size="9"
								font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
							>
								{truncateLabel(node.costHint, 22)}
							</text>
						{/if}
					</g>
				{/each}

				<!-- 4. Top Transition-Label Layer rendered ABOVE nodes with clean pill backdrops -->
				{#each visibleEdgeLabels(dag.edges) as edge (`lbl:${edge.id}`)}
					{@const txt = truncateLabel(edge.label, 34)}
					{@const pillW = Math.max(36, txt.length * 5.6 + 10)}
					<g pointer-events="none">
						<rect
							x={edge.labelX - pillW / 2}
							y={edge.labelY - 10}
							width={pillW}
							height="13"
							rx="4"
							fill="var(--ctp-mantle)"
							fill-opacity="0.92"
							stroke={edge.kind === 'replan' ? 'var(--ctp-peach)' : 'var(--ctp-surface1)'}
							stroke-width="0.7"
						/>
						<text
							x={edge.labelX}
							y={edge.labelY - 0.5}
							text-anchor="middle"
							fill={edge.kind === 'replan'
								? 'var(--ctp-peach)'
								: edge.kind === 'skip'
									? 'var(--ctp-teal)'
									: 'var(--ctp-subtext0)'}
							font-size="8.4"
							font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
						>
							{txt}
						</text>
					</g>
				{/each}
			</g>
		</svg>

		<!-- Subtle bottom-right interaction hint -->
		<div
			class="pointer-events-none absolute bottom-1.5 right-2 rounded bg-ctp-mantle/85 border border-ctp-surface0 px-1.5 py-0.5 font-mono text-[9px] text-ctp-overlay1"
		>
			Pinch or ⌘/Ctrl+scroll to zoom · Drag to pan
		</div>
	</div>

	<!-- Click-to-Inspect Step Panel (Full mode only) -->
	{#if !compact}
		{#if selectedNode && selectedNode.stage}
			{@const st = selectedNode.stage}
			<div class="rounded-lg border border-ctp-lavender/45 bg-ctp-base p-3.5 space-y-2.5 text-xs">
				<div class="flex flex-wrap items-center justify-between gap-2">
					<div class="flex flex-wrap items-center gap-2">
						<span class="font-semibold text-ctp-text">{selectedNode.label}</span>
						<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0">
							id: {st.id}
						</span>
						<span class="rounded border border-ctp-lavender/40 bg-ctp-lavender/12 px-1.5 py-0.5 font-mono text-[10px] text-ctp-lavender">
							{selectedNode.kindLabel} (yaml: {st.kind})
						</span>
						<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0">
							column: {st.board_column}
						</span>
					</div>
					<button
						type="button"
						onclick={() => (selectedKey = null)}
						class="text-[11px] text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
					>
						Close ✕
					</button>
				</div>

				<div class="flex flex-wrap gap-2 text-[11px] font-mono text-ctp-subtext1">
					{#if st.persona}
						<span class="text-ctp-lavender">persona: @{st.persona}</span>
					{/if}
					{#if st.sensor}
						<span class="text-ctp-teal">
							sensor: {st.sensor.plugin} (poll every {st.sensor.poll_interval_secs}s)
						</span>
					{/if}
					{#if st.allow_plan_edit}
						<span class="text-ctp-status-yellow">allow_plan_edit: true</span>
					{/if}
					{#if st.require_human_confirm}
						<span class="text-ctp-status-yellow">head-bound human confirm</span>
					{/if}
					{#if st.max_retries}
						<span>max_retries: {st.max_retries}</span>
					{/if}
				</div>

				{#if st.prompt}
					<p class="text-[11px] text-ctp-subtext1 leading-relaxed bg-ctp-mantle/80 rounded border border-ctp-surface0 px-2.5 py-2">
						{st.prompt}
					</p>
				{/if}

				{#if st.memory && (st.memory.read.length > 0 || st.memory.write.length > 0 || st.memory.propose_promotions.length > 0)}
					<div class="rounded border border-ctp-surface0 bg-ctp-mantle/70 p-2.5 space-y-1 text-[10px] font-mono text-ctp-subtext1">
						<div class="font-semibold uppercase tracking-wider text-ctp-subtext0">Memory Slices</div>
						{#if st.memory.read.length > 0}
							<div>
								read: {st.memory.read
									.map((r) => `${r.scope}${r.max_bytes ? ` (${Math.round(r.max_bytes / 1024)} KiB)` : ''}`)
									.join(', ')}
							</div>
						{/if}
						{#if st.memory.write.length > 0}
							<div>write: {st.memory.write.join(', ')}</div>
						{/if}
						{#if st.memory.propose_promotions.length > 0}
							<div>propose_promotions: {st.memory.propose_promotions.join(', ')}</div>
						{/if}
					</div>
				{/if}

				{#if Object.keys(st.transitions ?? {}).length > 0}
					<div class="flex flex-wrap gap-1.5 text-[10px] font-mono">
						{#each Object.entries(st.transitions ?? {}) as [trig, tgt] (trig)}
							{#if tgt}
								<span class="rounded border border-ctp-surface0 bg-ctp-mantle px-2 py-0.5 text-ctp-subtext1">
									{trig} → <span class="text-ctp-text font-semibold">{formatTerminalTarget(tgt)}</span>
								</span>
							{/if}
						{/each}
					</div>
				{/if}
			</div>
		{:else if selectedContainer}
			{@const st = selectedContainer.stage}
			<div class="rounded-lg border border-ctp-teal/50 bg-ctp-base p-3.5 space-y-2 text-xs">
				<div class="flex flex-wrap items-center justify-between gap-2">
					<div class="flex flex-wrap items-center gap-2">
						<span class="font-semibold text-ctp-teal">
							Per-Change Fan-Out · Change (1 PR): {selectedContainer.label}
						</span>
						<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0">
							id: {st.id} · yaml: change_loop
						</span>
					</div>
					<button
						type="button"
						onclick={() => (selectedKey = null)}
						class="text-[11px] text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
					>
						Close ✕
					</button>
				</div>
				<p class="text-[11px] text-ctp-subtext1">
					Spawns 1..N isolated git worktrees &amp; PR pipelines from <code>{st.source ?? 'plan.yaml#changes'}</code> —
					mode: <strong>{selectedContainer.executionLabel}</strong>
					{#if selectedContainer.concurrencyBadge}
						(<strong>{selectedContainer.concurrencyBadge}</strong>)
					{/if}
					{#if selectedContainer.overlapGuard}
						· <strong>overlap guard enabled</strong>
					{/if}
					· branch strategy: <strong>{selectedContainer.branchStrategyLabel}</strong>.
				</p>
			</div>
		{:else}
			<p class="text-[11px] text-ctp-overlay1">
				Click any step or the Per-Change Fan-Out header in the DAG above to inspect its Persona, YAML ID, memory slices, and transitions.
			</p>
		{/if}
	{/if}
</div>
