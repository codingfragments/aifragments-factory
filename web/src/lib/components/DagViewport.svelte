<script lang="ts">
	import { onMount, untrack, type Snippet } from 'svelte';
	import { computeViewportForBounds, type DagBoundingBox } from '$lib/dag';
	import {
		clampPanToViewport,
		clampZoom,
		computeFitScale,
		MAX_DAG_ZOOM,
		MIN_DAG_ZOOM,
		zoomAroundPoint
	} from '$lib/workflow-dag';

	interface Props {
		/** Unique key (e.g. workflow ID or run ID) that resets auto-fit when changed. */
		resetKey: string;
		contentWidth: number;
		contentHeight: number;
		compact?: boolean;
		/** When true (e.g. inside the 40/60 Mindmap modal), stretch canvas to fill parent height. */
		fillHeight?: boolean;
		/** Optional bounding box to auto-zoom and center on (Phase D5 Mindmap popup). */
		focusBounds?: DagBoundingBox | null;
		/** Changing this key triggers a smooth re-focus onto `focusBounds`. */
		focusKey?: string;
		svgRole?: 'group' | 'img';
		ariaLabel: string;
		toolbarLeft?: Snippet;
		toolbarActions?: Snippet;
		defs?: Snippet;
		children: Snippet;
	}

	let {
		resetKey,
		contentWidth,
		contentHeight,
		compact = false,
		fillHeight = false,
		focusBounds = null,
		focusKey = '',
		svgRole = 'group',
		ariaLabel,
		toolbarLeft,
		toolbarActions,
		defs,
		children
	}: Props = $props();

	let viewportEl = $state<HTMLDivElement | null>(null);
	let viewportWidth = $state(0);
	let viewportHeight = $state(0);
	let zoom = $state(1);
	let panX = $state(12);
	let panY = $state(8);
	let isPanning = $state(false);
	let panPointerId: number | null = null;
	let panOriginX = 0;
	let panOriginY = 0;
	let panStartX = 0;
	let panStartY = 0;
	const activePointers = new Map<number, { x: number; y: number }>();
	let lastPinchDist = 0;
	// Explicit viewport mode state machine (Phase D5 P1 #4):
	// - 'auto-fit': initial full fit before any focus or manual interaction
	// - 'focus': intentionally focused on `focusBounds` for the latest `focusKey`
	// - 'explicit-fit': user clicked Fit — stays fitted on full DAG across SSE ticks until next `focusKey`
	// - 'manual': user panned/zoomed — never snaps back on unchanged SSE geometry refreshes!
	let viewportMode = $state<'auto-fit' | 'focus' | 'explicit-fit' | 'manual'>('auto-fit');

	const MAX_FULL_CANVAS_HEIGHT = 580;

	const zoomPct = $derived(Math.round(zoom * 100));
	// Pass 5 P1 #2: Use the stable max canvas height budget in full mode so tall Run Details DAGs
	// fit cleanly both horizontally and vertically without any feedback loop with zoom-derived height!
	const fitHeightBudget = $derived(
		compact || fillHeight ? viewportHeight : MAX_FULL_CANVAS_HEIGHT
	);
	const currentFitScale = $derived(
		viewportWidth > 0
			? computeFitScale(
					contentWidth,
					contentHeight,
					viewportWidth,
					fitHeightBudget,
					compact ? 0.92 : 1
				)
			: 1
	);
	const effectiveMinZoom = $derived(Math.min(MIN_DAG_ZOOM, currentFitScale));

	const canvasHeightPx = $derived(
		compact
			? Math.min(250, Math.max(165, Math.round(contentHeight * 0.72) + 20))
			: Math.min(
					MAX_FULL_CANVAS_HEIGHT,
					Math.max(260, Math.round(contentHeight * Math.min(zoom, 1.15)) + 28)
				)
	);

	function applyFocusBounds(
		bounds: DagBoundingBox,
		width = viewportWidth,
		height = viewportHeight
	) {
		if (width <= 0) return;
		const hBudget = compact || fillHeight ? height : MAX_FULL_CANVAS_HEIGHT;
		if (hBudget <= 0) return;
		const next = computeViewportForBounds(bounds, width, hBudget, effectiveMinZoom, 1.25);
		zoom = next.scale;
		panX = next.panX;
		panY = next.panY;
	}

	function fitToViewport(width = viewportWidth, height = viewportHeight) {
		if (width <= 0) return;
		const hBudget = compact || fillHeight ? height : MAX_FULL_CANVAS_HEIGHT;
		const nextScale = computeFitScale(
			contentWidth,
			contentHeight,
			width,
			hBudget,
			compact ? 0.92 : 1
		);
		zoom = nextScale;
		const clamped = clampPanToViewport(12, 8, contentWidth, contentHeight, nextScale, width, hBudget);
		panX = clamped.panX;
		panY = clamped.panY;
	}

	function resetZoom100() {
		viewportMode = 'manual';
		zoom = 1;
		panX = 12;
		panY = 8;
	}

	function handleFitClick() {
		viewportMode = 'explicit-fit';
		fitToViewport();
	}

	function stepZoom(delta: number) {
		viewportMode = 'manual';
		const cx = viewportWidth > 0 ? viewportWidth / 2 : contentWidth / 2;
		const cy = viewportHeight > 0 ? viewportHeight / 2 : contentHeight / 2;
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
		// Trackpad pinch (ctrlKey) or Cmd/Ctrl+scroll zooms smoothly around the pointer;
		// regular scrolling passes straight through to the page!
		if (!(e.ctrlKey || e.metaKey)) return;
		e.preventDefault();
		if (!viewportEl) return;
		const rect = viewportEl.getBoundingClientRect();
		const px = e.clientX - rect.left;
		const py = e.clientY - rect.top;
		const factor = Math.exp(-e.deltaY * 0.0045);
		const next = zoomAroundPoint(zoom, zoom * factor, panX, panY, px, py, effectiveMinZoom);
		viewportMode = 'manual';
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
				viewportMode = 'manual';
				zoom = next.scale;
				panX = next.panX;
				panY = next.panY;
			}
			lastPinchDist = dist;
			return;
		}

		if (isPanning && e.pointerId === panPointerId) {
			viewportMode = 'manual';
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

	// Reset viewport mode only when `resetKey` (e.g. runId / workflowId) changes
	let lastResetKey = $state('');
	let lastAppliedFocusKey = $state('');
	let lastGeomKey = $state('');

	$effect(() => {
		const rk = resetKey;
		if (rk === lastResetKey) return;
		lastResetKey = rk;
		lastAppliedFocusKey = '';
		viewportMode = untrack(() => (focusBounds ? 'focus' : 'auto-fit'));
		untrack(() => {
			if (viewportWidth > 0 && (!fillHeight || viewportHeight > 0)) {
				if (focusBounds) {
					applyFocusBounds(focusBounds, viewportWidth, viewportHeight);
					if (focusKey) lastAppliedFocusKey = focusKey;
				} else {
					fitToViewport(viewportWidth, viewportHeight);
				}
			}
		});
	});

	// Apply smooth programmatic focus strictly on intentional `focusKey` changes (NOT object identity!)
	$effect(() => {
		const fk = focusKey;
		const vw = viewportWidth;
		const vh = viewportHeight;
		if (!fk || vw <= 0 || (fillHeight && vh <= 0)) return;
		if (fk !== lastAppliedFocusKey) {
			const fb = untrack(() => focusBounds);
			if (!fb) return;
			lastAppliedFocusKey = fk;
			viewportMode = 'focus';
			untrack(() => applyFocusBounds(fb, vw, vh));
		}
	});

	// React strictly to PRIMITIVE layout / viewport-size changes so unchanged SSE ticks NEVER
	// snap back a manually panned/zoomed viewport or undo an explicit Fit click!
	$effect(() => {
		const w = contentWidth;
		const h = contentHeight;
		const vw = viewportWidth;
		const vh = viewportHeight;
		if (vw <= 0 || (fillHeight && vh <= 0)) return;
		const geomKey = `${w}:${h}:${vw}:${vh}`;
		if (geomKey === lastGeomKey) return;
		lastGeomKey = geomKey;
		untrack(() => {
			if (viewportMode === 'manual') {
				const hBudget = compact || fillHeight ? vh : MAX_FULL_CANVAS_HEIGHT;
				const clamped = clampPanToViewport(panX, panY, w, h, zoom, vw, hBudget);
				panX = clamped.panX;
				panY = clamped.panY;
			} else if (viewportMode === 'explicit-fit' || viewportMode === 'auto-fit') {
				fitToViewport(vw, vh);
			} else if (viewportMode === 'focus') {
				if (focusBounds) {
					applyFocusBounds(focusBounds, vw, vh);
				} else {
					fitToViewport(vw, vh);
				}
			}
		});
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
</script>

<div class={fillHeight ? 'flex flex-col gap-2.5 min-w-0 h-full min-h-0' : 'space-y-2.5 min-w-0'}>
	<!-- Shared Toolbar Row -->
	<div class="flex flex-wrap items-center justify-between gap-2 text-[11px]">
		<div class="flex flex-wrap items-center gap-2 min-w-0">
			{#if toolbarLeft}
				{@render toolbarLeft()}
			{/if}
		</div>

		<div class="flex flex-wrap items-center gap-2 text-[10px]">
			{#if toolbarActions}
				{@render toolbarActions()}
			{/if}

			<!-- Unified Modern Zoom Controls -->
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

	<!-- Shared Zoom & Drag-Pan Interactive SVG Canvas -->
	<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
	<div
		bind:this={viewportEl}
		role="region"
		aria-label="Zoomable DAG canvas — pinch or Ctrl/Cmd+scroll to zoom, drag background to pan"
		onwheel={handleWheel}
		onpointerdown={handlePointerDown}
		onpointermove={handlePointerMove}
		onpointerup={handlePointerUp}
		onpointercancel={handlePointerUp}
		style={fillHeight ? undefined : `height: ${canvasHeightPx}px;`}
		class="relative overflow-hidden rounded-lg border border-ctp-surface0 bg-ctp-crust/55 touch-none select-none {fillHeight
			? 'flex-1 min-h-[260px]'
			: ''} {isPanning ? 'cursor-grabbing' : 'cursor-grab'}"
	>
		<svg
			width="100%"
			height="100%"
			role={svgRole}
			aria-label={ariaLabel}
			class="block h-full w-full"
		>
			{#if defs}
				<defs>
					{@render defs()}
				</defs>
			{/if}
			<g
				transform="translate({panX}, {panY}) scale({zoom})"
				class={isPanning ? undefined : 'dag-viewport-smooth'}
			>
				{@render children()}
			</g>
		</svg>

		<div
			class="pointer-events-none absolute bottom-1.5 right-2 rounded bg-ctp-mantle/85 border border-ctp-surface0 px-1.5 py-0.5 font-mono text-[9px] text-ctp-overlay1"
		>
			Pinch or ⌘/Ctrl+scroll to zoom · Drag to pan
		</div>
	</div>
</div>

<style>
	.dag-viewport-smooth {
		transition: transform 180ms cubic-bezier(0.2, 0.8, 0.2, 1);
	}

	@media (prefers-reduced-motion: reduce) {
		.dag-viewport-smooth {
			transition: none;
		}
	}
</style>
