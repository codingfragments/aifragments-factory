<script lang="ts">
	import { formatRunStatus, formatStageKind, stageKindBadgeClasses } from '$lib/board';
	import DagViewport from '$lib/components/DagViewport.svelte';
	import MarkdownView from '$lib/components/MarkdownView.svelte';
	import {
		buildRunTaskDag,
		nextBulkLaneCollapseState,
		type DagEdge,
		type DagLane,
		type DagNode
	} from '$lib/dag';
	import type { ArchCheckReport, FactorySnapshot, RunStatus } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';
	import {
		parseStructuredData,
		type ParsedStructuredData
	} from '$lib/structured-data';
	import { getAttemptTerminalState } from '$lib/task-display';

	interface Props {
		snapshot: FactorySnapshot;
		runId: string;
		selectedAttemptId?: string | null;
		onSelectAttempt?: (attemptId: string) => void;
		onOpenTerminal?: (attemptId: string) => void;
		onInspectStructured?: (title: string, subtitle: string, data: ParsedStructuredData) => void;
	}

	let {
		snapshot,
		runId,
		selectedAttemptId = null,
		onSelectAttempt,
		onOpenTerminal,
		onInspectStructured
	}: Props = $props();

	const instanceUid = $props.id();
	let showSupersededPlans = $state(true);
	let collapsedPlanIds = $state<string[]>([]);
	let collapsedChangeIds = $state<string[]>([]);
	let selectedNodeId = $state<string | null>(null);
	let activeArtifactId = $state<string | null>(null);

	const collapsedPlansSet = $derived(new Set(collapsedPlanIds));
	const collapsedChangesSet = $derived(new Set(collapsedChangeIds));

	const dag = $derived(
		buildRunTaskDag(snapshot, runId, {
			showSupersededPlans,
			collapsedPlanIds: collapsedPlansSet,
			collapsedChangeIds: collapsedChangesSet
		})
	);

	$effect(() => {
		const _rid = runId;
		collapsedPlanIds = [];
		collapsedChangeIds = [];
		selectedNodeId = null;
	});

	const collapsibleChangeIds = $derived(
		(dag?.lanes ?? [])
			.filter((l) => l.entityKind === 'change' && l.collapsible && l.entityId)
			.map((l) => l.entityId!)
	);
	const bulkLaneAction = $derived(
		nextBulkLaneCollapseState(collapsibleChangeIds, collapsedPlanIds, collapsedChangeIds)
	);

	function toggleLaneCollapse(lane: DagLane) {
		if (!lane.collapsible || !lane.entityId || !lane.entityKind) return;
		if (lane.entityKind === 'plan') {
			if (collapsedPlansSet.has(lane.entityId)) {
				collapsedPlanIds = collapsedPlanIds.filter((id) => id !== lane.entityId);
			} else {
				collapsedPlanIds = [...collapsedPlanIds, lane.entityId];
			}
		} else {
			if (collapsedChangesSet.has(lane.entityId)) {
				collapsedChangeIds = collapsedChangeIds.filter((id) => id !== lane.entityId);
			} else {
				collapsedChangeIds = [...collapsedChangeIds, lane.entityId];
			}
		}
	}

	function toggleAllChangesCollapse() {
		const next = nextBulkLaneCollapseState(
			collapsibleChangeIds,
			collapsedPlanIds,
			collapsedChangeIds
		);
		collapsedPlanIds = next.nextCollapsedPlanIds;
		collapsedChangeIds = next.nextCollapsedChangeIds;
	}

	function handleLaneToggleKeydown(e: KeyboardEvent, lane: DagLane) {
		if (e.key === 'Enter' || e.key === ' ') {
			e.preventDefault();
			toggleLaneCollapse(lane);
		}
	}

	const selectedNode = $derived.by((): DagNode | null => {
		if (!dag || dag.nodes.length === 0) return null;
		if (selectedNodeId) {
			const found = dag.nodes.find((n) => n.id === selectedNodeId);
			if (found) return found;
		}
		// Default selection: latest active attempt node, else root node
		const attempts = dag.nodes.filter((n) => n.kind === 'attempt' && !n.superseded);
		return attempts[attempts.length - 1] ?? dag.nodes[dag.nodes.length - 1] ?? null;
	});

	$effect(() => {
		const node = selectedNode;
		if (!node || node.artifacts.length === 0) {
			activeArtifactId = null;
			return;
		}
		const firstId = node.artifacts[0].id;
		if (!activeArtifactId || !node.artifacts.some((a) => a.id === activeArtifactId)) {
			activeArtifactId = firstId;
		}
		for (const art of node.artifacts) {
			if (!missionStore.artifactContents[art.id]) {
				void missionStore.loadArtifactContent(art.id);
			}
		}
	});

	function selectNode(node: DagNode) {
		selectedNodeId = node.id;
		if (node.artifacts.length > 0) {
			activeArtifactId = node.artifacts[0].id;
		}
		// Item #6: Sync DAG attempt selection directly with Session History & Terminal!
		if (node.attempt) {
			onSelectAttempt?.(node.attempt.id);
		}
	}

	// Sync external attempt selection (e.g. from Session History dropdown) back into DAG highlight!
	// Pass 1 P2 #6: Record `lastSyncedAttemptId` ONLY AFTER finding a visible matching node so
	// expanding a collapsed lane later automatically completes the highlight sync!
	let lastSyncedAttemptId = $state<string | null>(null);
	$effect(() => {
		if (!selectedAttemptId || selectedAttemptId === lastSyncedAttemptId) return;
		const matchingNode = (dag?.nodes ?? []).find((n) => n.attempt?.id === selectedAttemptId);
		if (matchingNode) {
			lastSyncedAttemptId = selectedAttemptId;
			if (selectedNodeId !== matchingNode.id) {
				selectedNodeId = matchingNode.id;
			}
		}
	});

	function handleNodeKeydown(e: KeyboardEvent, node: DagNode) {
		if (e.key === 'Enter' || e.key === ' ') {
			e.preventDefault();
			selectNode(node);
		}
	}

	function nodeAccentStroke(node: DagNode): string {
		if (node.superseded) return 'var(--ctp-overlay0)';
		if (node.hasConflict || node.status === 'needs_intervention' || node.status === 'failed') {
			return 'var(--ctp-red)';
		}
		if (node.status === 'paused_for_takeover') return 'var(--ctp-mauve)';
		if (node.hasPendingGate || node.status === 'waiting_for_human') return 'var(--ctp-yellow)';
		if (node.hasPendingWait || node.status === 'waiting_for_external') {
			return 'var(--ctp-lavender)';
		}
		if (node.status === 'succeeded' || node.status === 'merged' || node.status === 'completed' || node.status === 'active') {
			return 'var(--ctp-green)';
		}
		if (node.status === 'running') return 'var(--ctp-blue)';
		return 'var(--ctp-surface2)';
	}

	function nodeBadgeText(node: DagNode): string {
		if (node.kind === 'requirement') return 'RUN';
		if (node.kind === 'plan') {
			switch (node.plan?.status) {
				case 'draft':
					return 'DRAFT PLAN';
				case 'superseded':
					return 'SUPERSEDED';
				case 'completed':
					return 'COMPLETED PLAN';
				default:
					return 'ACTIVE PLAN';
			}
		}
		if (node.kind === 'change') {
			return node.change?.branch_strategy === 'stacked' ? 'STACKED' : 'CHANGE';
		}
		if (node.stageKind === 'human') return 'HUMAN GATE';
		if (node.stageKind === 'wait') return 'EXTERNAL WAIT';
		return 'AI AGENT';
	}

	function edgeStroke(edge: DagEdge): string {
		switch (edge.kind) {
			case 'backtrack':
				return 'var(--ctp-peach)';
			case 'replan':
				return 'var(--ctp-lavender)';
			case 'stack_dep':
				return 'var(--ctp-teal)';
			case 'depends_on':
				return 'var(--ctp-status-blue)';
			case 'contains':
				return 'var(--ctp-overlay1)';
			default:
				return 'var(--ctp-blue)';
		}
	}

	function edgeDash(edge: DagEdge): string | undefined {
		if (edge.kind === 'backtrack') return '5 4';
		if (edge.kind === 'replan') return '7 3';
		if (edge.kind === 'stack_dep') return '3 3';
		if (edge.kind === 'depends_on') return '2 4';
		return undefined;
	}

	function tryParseArch(raw: string | undefined): ArchCheckReport | null {
		if (!raw) return null;
		try {
			const parsed = JSON.parse(raw) as Partial<ArchCheckReport>;
			if (typeof parsed.verdict === 'string' && Array.isArray(parsed.violations)) {
				return parsed as ArchCheckReport;
			}
		} catch {
			// non-arch artifact
		}
		return null;
	}

	function truncateLabel(text: string, max = 26): string {
		return text.length > max ? `${text.slice(0, max - 1)}…` : text;
	}

	function formatAnyStatus(status: string): string {
		const runStatuses: RunStatus[] = [
			'queued',
			'running',
			'waiting_for_human',
			'waiting_for_external',
			'paused_for_takeover',
			'paused',
			'needs_intervention',
			'completed',
			'failed',
			'cancelled'
		];
		if (runStatuses.includes(status as RunStatus)) {
			return formatRunStatus(status as RunStatus);
		}
		return status.replace(/_/g, ' ');
	}
</script>

{#if dag}
	<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-hidden">
		<!-- Toolbar & Legend -->
		<div
			class="px-4 py-3 border-b border-ctp-surface0 bg-ctp-base/70 flex flex-wrap items-center justify-between gap-3"
		>
			<div class="space-y-0.5">
				<div class="flex flex-wrap items-center gap-2">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
						Task-History DAG Graph
					</h2>
					<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
						{dag.stats.attemptCount} attempts
					</span>
					{#if dag.stats.planCount > 0}
						<span class="rounded bg-ctp-lavender/18 px-1.5 py-0.5 font-mono text-[10px] text-ctp-lavender">
							{dag.stats.planCount} plan{dag.stats.planCount === 1 ? '' : 's'}
						</span>
					{/if}
					{#if dag.stats.changeCount > 0}
						<span class="rounded bg-ctp-teal/18 px-1.5 py-0.5 font-mono text-[10px] text-ctp-teal">
							{dag.stats.changeCount} change{dag.stats.changeCount === 1 ? '' : 's'}
						</span>
					{/if}
					{#if dag.stats.backtrackCount > 0}
						<span class="rounded bg-ctp-peach/18 px-1.5 py-0.5 font-mono text-[10px] text-ctp-peach">
							{dag.stats.backtrackCount} backtrack / retry
						</span>
					{/if}
					{#if dag.stats.prCount > 0}
						<span class="rounded bg-ctp-blue/18 px-1.5 py-0.5 font-mono text-[10px] text-ctp-status-blue">
							{dag.stats.prCount} PR{dag.stats.prCount === 1 ? '' : 's'}
						</span>
					{/if}
				</div>
				<div class="flex flex-wrap items-center gap-3 text-[10px] text-ctp-subtext0">
					<span class="inline-flex items-center gap-1">
						<span class="h-2 w-2 rounded-full bg-ctp-blue"></span> Forward
					</span>
					<span class="inline-flex items-center gap-1">
						<span class="h-2 w-2 rounded-full bg-ctp-peach"></span> Backtrack / Conflict
					</span>
					<span class="inline-flex items-center gap-1">
						<span class="h-2 w-2 rounded-full bg-ctp-teal"></span> Stacked PR (Git)
					</span>
					<span class="inline-flex items-center gap-1">
						<span class="h-2 w-2 rounded-full bg-ctp-status-blue"></span> Logical Depends On
					</span>
					<span class="inline-flex items-center gap-1">
						<span class="h-2 w-2 rounded-full bg-ctp-yellow"></span> Human Gate
					</span>
					<span class="inline-flex items-center gap-1">
						<span class="h-2 w-2 rounded-full bg-ctp-lavender"></span> External Wait / Replan
					</span>
				</div>
			</div>

			<div class="flex flex-wrap items-center gap-3">
				{#if collapsibleChangeIds.length > 0 || collapsedPlanIds.length > 0}
					<button
						type="button"
						onclick={toggleAllChangesCollapse}
						class="rounded border border-ctp-teal/45 bg-ctp-teal/10 hover:bg-ctp-teal/18 px-2 py-0.5 font-mono text-[10px] text-ctp-teal transition cursor-pointer"
					>
						{bulkLaneAction.shouldExpandAll
							? '▸ Expand all lanes'
							: '▾ Collapse change attempts'}
					</button>
				{/if}

				{#if dag.stats.supersededPlanCount > 0}
					<label class="inline-flex items-center gap-2 text-xs text-ctp-subtext1 cursor-pointer select-none">
						<input
							type="checkbox"
							bind:checked={showSupersededPlans}
							class="accent-ctp-lavender cursor-pointer"
						/>
						Show superseded plans ({dag.stats.supersededPlanCount})
					</label>
				{/if}
			</div>
		</div>

		<!-- Unified Zoomable, Drag-Pannable SVG Canvas (shared with WorkflowStepsDag) -->
		<div class="p-3">
			<DagViewport
				resetKey={runId}
				contentWidth={dag.width}
				contentHeight={dag.height}
				svgRole="group"
				ariaLabel="Interactive Task-History DAG for run {runId}"
			>
				{#snippet toolbarLeft()}
					<span class="font-mono text-[10px] text-ctp-subtext0">
						Click any node to inspect · Collapse Plan/Change swimlanes to focus
					</span>
				{/snippet}

				{#snippet defs()}
					<marker
						id="dag-arrow-forward-{instanceUid}"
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
						id="dag-arrow-backtrack-{instanceUid}"
						viewBox="0 0 10 10"
						refX="9"
						refY="5"
						markerWidth="6"
						markerHeight="6"
						orient="auto-start-reverse"
					>
						<path d="M 0 1 L 10 5 L 0 9 z" fill="var(--ctp-peach)" />
					</marker>
					<marker
						id="dag-arrow-replan-{instanceUid}"
						viewBox="0 0 10 10"
						refX="9"
						refY="5"
						markerWidth="6"
						markerHeight="6"
						orient="auto-start-reverse"
					>
						<path d="M 0 1 L 10 5 L 0 9 z" fill="var(--ctp-lavender)" />
					</marker>
					<marker
						id="dag-arrow-stack_dep-{instanceUid}"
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
						id="dag-arrow-depends_on-{instanceUid}"
						viewBox="0 0 10 10"
						refX="9"
						refY="5"
						markerWidth="6"
						markerHeight="6"
						orient="auto-start-reverse"
					>
						<path d="M 0 1 L 10 5 L 0 9 z" fill="var(--ctp-status-blue)" />
					</marker>
					<marker
						id="dag-arrow-contains-{instanceUid}"
						viewBox="0 0 10 10"
						refX="9"
						refY="5"
						markerWidth="5"
						markerHeight="5"
						orient="auto-start-reverse"
					>
						<path d="M 0 1 L 10 5 L 0 9 z" fill="var(--ctp-overlay1)" />
					</marker>
				{/snippet}

				<!-- Swimlane bands with inline Collapse/Expand controls & clipped header text (Phase D3 #5) -->
				{#each dag.lanes as lane, laneIdx (lane.id)}
					{@const titleX = lane.collapsible ? (lane.collapsed ? 160 : 108) : 22}
					{@const hasSubtitle = Boolean(lane.subtitle?.trim())}
					{@const subtitleReserve = hasSubtitle ? Math.min(240, Math.max(120, dag.width * 0.32)) : 0}
					{@const titleMaxW = Math.max(80, dag.width - titleX - subtitleReserve - 32)}
					{@const titleClipId = `dag-lane-title-${instanceUid}-${laneIdx}`}
					{@const subClipId = `dag-lane-sub-${instanceUid}-${laneIdx}`}
					<g opacity={lane.superseded ? 0.62 : 1}>
						<defs>
							<clipPath id={titleClipId}>
								<rect x={titleX} y={lane.y + 2} width={titleMaxW} height="20" />
							</clipPath>
							{#if hasSubtitle}
								<clipPath id={subClipId}>
									<rect
										x={dag.width - 22 - subtitleReserve}
										y={lane.y + 2}
										width={subtitleReserve}
										height="20"
									/>
								</clipPath>
							{/if}
						</defs>
						<rect
							x="8"
							y={lane.y}
							width={dag.width - 16}
							height={lane.height}
							rx="10"
							fill="var(--ctp-mantle)"
							stroke="var(--ctp-surface0)"
							stroke-width="1"
						/>
						{#if lane.collapsible}
							{@const noun = lane.entityKind === 'plan' ? 'changes' : 'attempts'}
							{@const toggleLabel = lane.collapsed
								? `▸ Expand ${lane.childCount ?? ''} ${noun}`
								: `▾ Collapse`}
							<g
								data-dag-interactive
								role="button"
								tabindex="0"
								aria-expanded={!lane.collapsed}
								aria-label="{lane.collapsed ? 'Expand' : 'Collapse'} {lane.title}"
								class="cursor-pointer"
								onclick={(e) => {
									e.stopPropagation();
									toggleLaneCollapse(lane);
								}}
								onkeydown={(e) => handleLaneToggleKeydown(e, lane)}
							>
								<rect
									x="18"
									y={lane.y + 4}
									width={lane.collapsed ? 132 : 80}
									height="17"
									rx="4"
									fill="var(--ctp-base)"
									stroke="var(--ctp-teal)"
									stroke-opacity="0.7"
									stroke-width="0.9"
								/>
								<text
									x={lane.collapsed ? 84 : 58}
									y={lane.y + 15.5}
									text-anchor="middle"
									fill="var(--ctp-teal)"
									font-size="8.8"
									font-weight="700"
									font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
								>
									{toggleLabel}
								</text>
							</g>
						{/if}
						<text
							x={titleX}
							y={lane.y + 16.5}
							clip-path={`url(#${titleClipId})`}
							fill="var(--ctp-subtext0)"
							font-size="10.5"
							font-weight="600"
							font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
						>
							<title>{lane.title}</title>
							{truncateLabel(lane.title, Math.max(14, Math.floor(titleMaxW / 6.5)))}
						</text>
						{#if hasSubtitle}
							<text
								x={dag.width - 22}
								y={lane.y + 16.5}
								text-anchor="end"
								clip-path={`url(#${subClipId})`}
								fill="var(--ctp-overlay1)"
								font-size="10"
								font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
							>
								<title>{lane.subtitle}</title>
								{truncateLabel(lane.subtitle, Math.max(14, Math.floor(subtitleReserve / 6.2)))}
							</text>
						{/if}
					</g>
				{/each}

				<!-- Edges with subtle readable label pills (Phase D3 #5) -->
				{#each dag.edges as edge (edge.id)}
					<g>
						<path
							d={edge.path}
							fill="none"
							stroke={edgeStroke(edge)}
							stroke-width={edge.kind === 'backtrack' || edge.kind === 'replan' ? 2 : 1.5}
							stroke-dasharray={edgeDash(edge)}
							marker-end="url(#dag-arrow-{edge.kind}-{instanceUid})"
							opacity={edge.kind === 'contains' ? 0.7 : 0.92}
						/>
						{#if edge.label}
							{@const shortEdgeLabel = truncateLabel(edge.label, 22)}
							{@const pillW = Math.max(36, shortEdgeLabel.length * 6 + 12)}
							{@const pillX =
								edge.labelAnchor === 'middle'
									? edge.labelX - pillW / 2
									: edge.labelAnchor === 'end'
										? edge.labelX - pillW + 4
										: edge.labelX - 4}
							<rect
								x={pillX}
								y={edge.labelY - 10.5}
								width={pillW}
								height="14"
								rx="7"
								fill="var(--ctp-crust)"
								fill-opacity="0.92"
								stroke={edgeStroke(edge)}
								stroke-opacity="0.45"
								stroke-width="0.8"
							/>
							<text
								x={edge.labelX}
								y={edge.labelY}
								text-anchor={edge.labelAnchor}
								fill={edgeStroke(edge)}
								font-size="9.5"
								font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
							>
								<title>{edge.label}</title>
								{shortEdgeLabel}
							</text>
						{/if}
					</g>
				{/each}

				<!-- Interactive Nodes -->
				{#each dag.nodes as node (node.id)}
					{@const isSelected = selectedNode?.id === node.id}
					{@const stroke = nodeAccentStroke(node)}
					<g
						data-dag-interactive
						role="button"
						tabindex="0"
						aria-label="{node.kind}: {node.label} ({node.status})"
						aria-pressed={isSelected}
						onclick={() => selectNode(node)}
						onkeydown={(e) => handleNodeKeydown(e, node)}
						opacity={node.superseded ? 0.65 : 1}
						class="cursor-pointer focus-visible:outline-2 focus-visible:outline-ctp-lavender focus-visible:outline-offset-2"
					>
						{#if isSelected}
							<rect
								x={node.x - 3}
								y={node.y - 3}
								width={node.width + 6}
								height={node.height + 6}
								rx="11"
								fill="none"
								stroke="var(--ctp-lavender)"
								stroke-width="2"
							/>
						{/if}
						<rect
							x={node.x}
							y={node.y}
							width={node.width}
							height={node.height}
							rx="8"
							fill="var(--ctp-base)"
							stroke={stroke}
							stroke-width={isSelected ? 2 : 1.4}
						/>
						<!-- Left status bar -->
						<rect
							x={node.x}
							y={node.y}
							width="5"
							height={node.height}
							rx="2"
							fill={stroke}
						/>
						<!-- Kind pill + artifact/gate counter -->
						<text
							x={node.x + 12}
							y={node.y + 16}
							fill={stroke}
							font-size="9"
							font-weight="700"
							font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
						>
							{nodeBadgeText(node)}
						</text>
						<text
							x={node.x + node.width - 10}
							y={node.y + 16}
							text-anchor="end"
							fill="var(--ctp-overlay1)"
							font-size="9"
							font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
						>
							{#if node.hasPendingGate}
								GATE
							{:else if node.hasPendingWait}
								WAIT
							{:else if node.artifactCount > 0}
								{node.artifactCount} art
							{:else if node.prs.length > 0 && node.kind === 'change'}
								{node.prs.length} PR
							{:else}
								{truncateLabel(node.status, 12)}
							{/if}
						</text>
						<!-- Primary label -->
						<text
							x={node.x + 12}
							y={node.y + 36}
							fill="var(--ctp-text)"
							font-size="11.5"
							font-weight="600"
						>
							{truncateLabel(node.label, 24)}
						</text>
						<!-- Sublabel -->
						<text
							x={node.x + 12}
							y={node.y + 54}
							fill="var(--ctp-subtext0)"
							font-size="9.5"
							font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
						>
							{truncateLabel(node.sublabel, 27)}
						</text>
					</g>
				{/each}
			</DagViewport>
		</div>

		<!-- Synchronized Node Inspector & Inline Artifact Viewer -->
		{#if selectedNode}
			<div class="border-t border-ctp-surface0 bg-ctp-base/60 p-4 space-y-3">
				<div class="flex flex-wrap items-start justify-between gap-3">
					<div class="space-y-1">
						<div class="flex flex-wrap items-center gap-2">
							<span
								class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[10px] uppercase text-ctp-lavender font-semibold"
							>
								{selectedNode.kind}
							</span>
							<h3 class="text-sm font-semibold text-ctp-text">{selectedNode.label}</h3>
							<span
								class="rounded border border-ctp-surface1 bg-ctp-surface0 px-2 py-0.5 font-mono text-[10px] text-ctp-subtext1"
							>
								{formatAnyStatus(selectedNode.status)}
							</span>
							{#if selectedNode.stageKind}
								<span
									class="rounded border px-1.5 py-0.5 text-[10px] font-medium {stageKindBadgeClasses(
										selectedNode.stageKind
									)}"
								>
									{formatStageKind(selectedNode.stageKind)}
								</span>
							{/if}
							{#if selectedNode.boardColumn}
								<span class="font-mono text-[10px] text-ctp-overlay1">
									column: {selectedNode.boardColumn}
								</span>
							{/if}
						</div>
						<p class="text-xs text-ctp-subtext0 font-mono">{selectedNode.sublabel}</p>
					</div>

					<div class="flex flex-wrap items-center gap-1.5">
						{#if selectedNode.attempt}
							{@const dagTermState = getAttemptTerminalState(selectedNode.attempt)}
							{#if dagTermState !== 'hidden' && onOpenTerminal}
								<button
									type="button"
									onclick={() => onOpenTerminal(selectedNode.attempt!.id)}
									class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-xs font-medium text-ctp-text cursor-pointer"
								>
									<span class="font-mono text-ctp-green">&gt;_</span>
									{dagTermState === 'live' ? 'Open Live Terminal ⤢' : 'View Terminal Output ⤢'}
								</button>
							{/if}
						{/if}
						{#if selectedNode.attempt?.mux_handle}
							<button
								type="button"
								onclick={() => void missionStore.focusRex(selectedNode.attempt!.id)}
								class="rounded-md border border-ctp-lavender/60 bg-ctp-lavender/18 hover:bg-ctp-lavender/28 px-2.5 py-1 text-xs font-semibold text-ctp-lavender cursor-pointer"
							>
								Switch Rex to Attempt ↗
							</button>
						{/if}
					</div>
				</div>

				<!-- Plan Inspector -->
				{#if selectedNode.kind === 'plan' && selectedNode.plan}
					{@const parsedPlanYaml = parseStructuredData(selectedNode.plan.plan_yaml, 'yaml')}
					<div class="space-y-1.5">
						<div class="flex flex-wrap items-center justify-between gap-2">
							<div class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
								Plan v{selectedNode.plan.version} Specification (`plan.yaml`)
							</div>
							{#if parsedPlanYaml && onInspectStructured}
								<button
									type="button"
									onclick={() =>
										onInspectStructured(
											`Plan v${selectedNode.plan!.version} (plan.yaml)`,
											selectedNode.plan!.id,
											parsedPlanYaml
										)}
									class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2 py-0.5 font-mono text-[10.5px] font-medium text-ctp-lavender cursor-pointer"
								>
									Inspect YAML ⤢
								</button>
							{/if}
						</div>
						<pre
							class="max-h-60 overflow-auto rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3 font-mono text-[11px] text-ctp-subtext1 whitespace-pre-wrap">{selectedNode.plan.plan_yaml}</pre>
					</div>
				{/if}

				<!-- Change Inspector -->
				{#if selectedNode.kind === 'change' && selectedNode.change}
					{@const ch = selectedNode.change}
					<div class="grid md:grid-cols-2 gap-3 text-xs">
						<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3 space-y-1.5">
							<div class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
								Change Metadata
							</div>
							<div class="font-mono text-[11px] text-ctp-subtext1">
								strategy: <span class="text-ctp-teal">{ch.branch_strategy}</span> · depends_on:
								<span>{ch.depends_on.length > 0 ? ch.depends_on.join(', ') : 'none (root)'}</span>
							</div>
							{#if ch.acceptance_criteria.length > 0}
								<ul class="list-disc pl-4 space-y-0.5 text-ctp-subtext1 text-[11px]">
									{#each ch.acceptance_criteria as ac}
										<li>{ac}</li>
									{/each}
								</ul>
							{/if}
						</div>

						<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3 space-y-1.5">
							<div class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
								Per-Repo PRs ({selectedNode.prs.length})
							</div>
							{#if selectedNode.prs.length === 0}
								<div class="text-[11px] text-ctp-overlay1">No PR published yet.</div>
							{:else}
								<div class="space-y-1.5">
									{#each selectedNode.prs as pr (pr.id)}
										<div
											class="rounded border border-ctp-surface0 bg-ctp-base px-2.5 py-1.5 font-mono text-[11px] flex flex-wrap items-center justify-between gap-2"
										>
											<div>
												<span class="text-ctp-text font-semibold">
													{pr.repo_slug}{pr.pr_number ? `#${pr.pr_number}` : ''}
												</span>
												<span class="text-ctp-subtext0 ml-1.5">
													{pr.branch} → {pr.base_branch}
												</span>
											</div>
											<div class="flex items-center gap-1.5">
												<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-[10px] text-ctp-subtext1">
													{pr.state}
												</span>
												{#if pr.restack_state !== 'idle'}
													<span class="rounded bg-ctp-peach/20 px-1.5 py-0.5 text-[10px] text-ctp-peach">
														restack: {pr.restack_state}
													</span>
												{/if}
											</div>
										</div>
									{/each}
								</div>
							{/if}
						</div>
					</div>
				{/if}

				<!-- StageAttempt Details + Inline Artifact Viewer -->
				{#if selectedNode.kind === 'attempt' && selectedNode.attempt}
					{@const att = selectedNode.attempt}
					<div class="grid sm:grid-cols-4 gap-2 text-[11px] font-mono">
						<div class="rounded border border-ctp-surface0 bg-ctp-mantle px-2.5 py-1.5">
							<span class="text-ctp-subtext0">node:</span>
							<span class="text-ctp-text ml-1">{att.node_id ?? 'coordinator'}</span>
						</div>
						<div class="rounded border border-ctp-surface0 bg-ctp-mantle px-2.5 py-1.5">
							<span class="text-ctp-subtext0">verdict:</span>
							<span class="text-ctp-text ml-1">{att.verdict ?? '—'}</span>
						</div>
						<div class="rounded border border-ctp-surface0 bg-ctp-mantle px-2.5 py-1.5">
							<span class="text-ctp-subtext0">transition:</span>
							<span class="text-ctp-peach ml-1">
								{att.outcome_transition ?? att.transition_reason ?? '—'}
							</span>
						</div>
						<div class="rounded border border-ctp-surface0 bg-ctp-mantle px-2.5 py-1.5">
							<span class="text-ctp-subtext0">attempt:</span>
							<span class="text-ctp-text ml-1">#{att.attempt_no}</span>
						</div>
					</div>

					{#if selectedNode.waits.length > 0}
						<div class="space-y-1">
							{#each selectedNode.waits as w (w.id)}
								<div
									class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 px-3 py-1.5 text-xs flex flex-wrap items-center justify-between gap-2"
								>
									<span class="font-mono text-ctp-lavender font-semibold">
										ExternalWait ({w.plugin_id}) · {w.status}
									</span>
									<span class="font-mono text-[11px] text-ctp-subtext1">
										config: {w.sensor_config_json}
									</span>
								</div>
							{/each}
						</div>
					{/if}

					{#if selectedNode.artifacts.length > 0}
						<div class="space-y-2">
							<div class="flex flex-wrap items-center gap-1.5">
								<span class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0 mr-1">
									Inline Artifacts ({selectedNode.artifacts.length}):
								</span>
								{#each selectedNode.artifacts as art (art.id)}
									<button
										type="button"
										onclick={() => {
											activeArtifactId = art.id;
											void missionStore.loadArtifactContent(art.id);
										}}
										class="rounded-md border px-2 py-1 font-mono text-[11px] transition cursor-pointer {activeArtifactId ===
										art.id
											? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender font-semibold'
											: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1 hover:text-ctp-text'}"
									>
										{art.name}
									</button>
								{/each}
							</div>

							{#each selectedNode.artifacts.filter((a) => a.id === activeArtifactId) as art (art.id)}
								{@const loaded = missionStore.artifactContents[art.id]}
								{@const arch = tryParseArch(loaded?.content)}
								{@const artHint = art.name.endsWith('.json')
									? 'json'
									: art.name.endsWith('.yaml') || art.name.endsWith('.yml')
										? 'yaml'
										: 'auto'}
								{@const parsedArt = loaded?.content
									? parseStructuredData(loaded.content, artHint)
									: null}
								<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3 space-y-2">
									<div class="flex flex-wrap items-center justify-between gap-2 text-[11px] font-mono">
										<span class="text-ctp-lavender font-semibold">{art.rel_path}</span>
										<div class="flex items-center gap-2">
											{#if parsedArt && onInspectStructured}
												<button
													type="button"
													onclick={() =>
														onInspectStructured(art.name, art.rel_path, parsedArt)}
													class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2 py-0.5 text-[10px] font-medium text-ctp-lavender cursor-pointer"
												>
													Inspect {parsedArt.format.toUpperCase()} ⤢
												</button>
											{/if}
											<span class="text-ctp-overlay1">sha256:{art.sha256.slice(0, 14)}…</span>
										</div>
									</div>
									{#if arch}
										<div class="space-y-1.5">
											<div class="text-xs font-medium text-ctp-text">
												Cross-Architecture Verdict:
												<span
													class="ml-1 uppercase font-mono {arch.verdict === 'fail'
														? 'text-ctp-status-red'
														: arch.verdict === 'warn'
															? 'text-ctp-status-yellow'
															: 'text-ctp-status-green'}"
												>
													{arch.verdict}
												</span>
											</div>
											{#each arch.violations as v}
												<div class="rounded border border-ctp-surface1 bg-ctp-base p-2 text-xs space-y-0.5">
													<div class="font-mono text-[10px] text-ctp-status-yellow">
														{v.severity} · {v.origin} · {v.repo}:{v.file}
													</div>
													<div class="text-ctp-text">{v.summary}</div>
												</div>
											{/each}
										</div>
									{:else if loaded}
										{#if art.name.endsWith('.md')}
											<div class="rounded bg-ctp-base p-2.5">
												<MarkdownView
													content={loaded.content}
													title={art.name}
													subtitle={art.rel_path}
													compact
													allowPopup
													maxHeightClass="max-h-64"
												/>
											</div>
										{:else}
											<pre
												class="max-h-64 overflow-auto rounded bg-ctp-base p-2.5 font-mono text-[11px] text-ctp-subtext1 whitespace-pre-wrap">{loaded.content}</pre>
										{/if}
									{:else}
										<div class="text-xs text-ctp-overlay1">Loading artifact content…</div>
									{/if}
								</div>
							{/each}
						</div>
					{/if}
				{/if}
			</div>
		{/if}
	</section>
{/if}
