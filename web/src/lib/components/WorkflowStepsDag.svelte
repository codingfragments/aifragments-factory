<script lang="ts">
	import type { WorkflowSpecV2 } from '$lib/generated';
	import {
		buildWorkflowStepsDag,
		formatTerminalTarget,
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

	const dag = $derived(buildWorkflowStepsDag(workflow));
	let showAllEdgeLabels = $state(false);
	let selectedKey = $state<string | null>(null);

	// Reset selection cleanly when switching workflows
	$effect(() => {
		const _wfId = workflow.id;
		selectedKey = null;
	});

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

	function handleKeySelect(e: KeyboardEvent, key: string) {
		if (e.key === 'Enter' || e.key === ' ') {
			e.preventDefault();
			selectKey(key);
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
		if (node.kind === 'terminal') return 'var(--ctp-mantle)';
		if (node.lane === 'recovery') return 'var(--ctp-mantle)';
		return 'var(--ctp-base)';
	}

	function nodeDash(node: WorkflowDagNode): string | undefined {
		if (node.kind === 'wait') return '5 3';
		return undefined;
	}

	function badgeColor(node: WorkflowDagNode): string {
		if (node.kind === 'terminal') return 'var(--ctp-green)';
		if (node.kind === 'human') return 'var(--ctp-yellow)';
		if (node.kind === 'wait') return 'var(--ctp-lavender)';
		if (node.lane === 'recovery') return 'var(--ctp-peach)';
		return 'var(--ctp-sky)';
	}

	function edgeStroke(edge: WorkflowDagEdge): string {
		switch (edge.kind) {
			case 'replan':
				return 'var(--ctp-peach)';
			case 'recovery':
				return 'var(--ctp-mauve)';
			case 'backtrack':
				return 'var(--ctp-overlay1)';
			default:
				return 'var(--ctp-blue)';
		}
	}

	function edgeDash(edge: WorkflowDagEdge): string | undefined {
		if (edge.kind === 'backtrack') return '4 4';
		if (edge.kind === 'replan') return '7 3';
		if (edge.kind === 'recovery') return '3 3';
		return undefined;
	}

	function truncateLabel(text: string, maxChars: number): string {
		if (text.length <= maxChars) return text;
		return `${text.slice(0, maxChars - 1)}…`;
	}

	function markerForEdge(edge: WorkflowDagEdge): string {
		const id = workflow.id.replace(/[^a-zA-Z0-9_-]/g, '_');
		if (edge.kind === 'replan') return `url(#wf-arrow-replan-${id})`;
		if (edge.kind === 'recovery') return `url(#wf-arrow-rec-${id})`;
		if (edge.kind === 'backtrack') return `url(#wf-arrow-back-${id})`;
		return `url(#wf-arrow-pri-${id})`;
	}

	const markerSuffix = $derived(workflow.id.replace(/[^a-zA-Z0-9_-]/g, '_'));
</script>

<div class="space-y-2.5">
	<!-- Toolbar / Legend -->
	<div class="flex flex-wrap items-center justify-between gap-2 text-[11px]">
		<div class="flex flex-wrap items-center gap-2 text-ctp-subtext0">
			<span class="font-semibold text-ctp-text">
				{compact ? 'Workflow Steps Preview' : 'Interactive Workflow Steps DAG'}
			</span>
			<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-teal">
				{dag.fanOutSummary}
			</span>
		</div>

		{#if !compact}
			<div class="flex flex-wrap items-center gap-3 text-[10px]">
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
				<button
					type="button"
					onclick={() => (showAllEdgeLabels = !showAllEdgeLabels)}
					class="rounded border px-2 py-0.5 font-mono text-[10px] transition cursor-pointer {showAllEdgeLabels
						? 'border-ctp-lavender/60 bg-ctp-lavender/15 text-ctp-lavender'
						: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0 hover:text-ctp-text'}"
				>
					{showAllEdgeLabels ? 'Hide transition labels' : 'Show all transition labels'}
				</button>
			</div>
		{/if}
	</div>

	<!-- Scrollable SVG Canvas -->
	<div
		class="overflow-x-auto rounded-lg border border-ctp-surface0 bg-ctp-crust/55 {compact
			? 'p-2 max-h-[240px] overflow-y-auto'
			: 'p-3'}"
	>
		<svg
			viewBox="0 0 {dag.width} {dag.height}"
			width={compact ? Math.round(dag.width * 0.72) : dag.width}
			height={compact ? Math.round(dag.height * 0.72) : dag.height}
			role="img"
			aria-label="Workflow steps DAG for {workflow.id}"
			class="block select-none"
		>
			<defs>
				<marker
					id="wf-arrow-pri-{markerSuffix}"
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
					id="wf-arrow-back-{markerSuffix}"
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
					id="wf-arrow-rec-{markerSuffix}"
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
					id="wf-arrow-replan-{markerSuffix}"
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

			<!-- Compound Fan-Out Containers (`change_loop`: layered multi-card visual!) -->
			{#each dag.containers as c (c.loopStageId)}
				{@const isSelected = selectedKey === `loop:${c.loopStageId}`}
				<g>
					<!-- Stacked card echoes behind the main box to visually communicate 1..N fan-out -->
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
					<!-- Main Fan-Out box -->
					<rect
						x={c.x}
						y={c.y}
						width={c.width}
						height={c.height}
						rx="12"
						fill="var(--ctp-mantle)"
						stroke={isSelected ? 'var(--ctp-lavender)' : 'var(--ctp-teal)'}
						stroke-opacity={isSelected ? '0.95' : '0.75'}
						stroke-width={isSelected ? '2.2' : '1.6'}
					/>
					<!-- Header banner -->
					<g
						role="button"
						tabindex={compact ? -1 : 0}
						aria-disabled={compact ? 'true' : undefined}
						class={compact ? '' : 'cursor-pointer'}
						onclick={() => selectKey(`loop:${c.loopStageId}`)}
						onkeydown={(e) => handleKeySelect(e, `loop:${c.loopStageId}`)}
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
							PER-CHANGE FAN-OUT · CHANGE (1 PR) · {truncateLabel(c.label, 34)}
						</text>
						<text
							x={c.x + 14}
							y={c.y + 31}
							fill="var(--ctp-subtext0)"
							font-size="9.5"
							font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
						>
							{c.executionLabel}{c.concurrencyBadge ? ` · ${c.concurrencyBadge}` : ''}{c.overlapGuard ? ' · overlap-guard' : ''} · {c.branchStrategyLabel}
						</text>
					</g>

					<!-- Muted separator for Recovery & Conflict Sub-Lane -->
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
						<text
							x={c.x + 18}
							y={c.recoveryLaneY + 12}
							fill="var(--ctp-overlay1)"
							font-size="9"
							font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
						>
							RECOVERY &amp; CONFLICT SUB-LANE (muted unless triggered)
						</text>
					{/if}
				</g>
			{/each}

			<!-- Directed Edges -->
			{#each dag.edges as edge (edge.id)}
				{@const showLabel =
					showAllEdgeLabels || edge.kind === 'replan'}
				<g opacity={edge.kind === 'backtrack' ? 0.65 : edge.kind === 'recovery' ? 0.78 : 0.95}>
					<path
						d={edge.path}
						fill="none"
						stroke={edgeStroke(edge)}
						stroke-width={edge.kind === 'primary' ? '1.8' : '1.3'}
						stroke-dasharray={edgeDash(edge)}
						marker-end={markerForEdge(edge)}
					/>
					{#if showLabel && edge.label}
						<text
							x={edge.labelX}
							y={edge.labelY}
							text-anchor="middle"
							fill={edge.kind === 'replan' ? 'var(--ctp-peach)' : 'var(--ctp-subtext0)'}
							font-size="8.8"
							font-family="ui-monospace, SFMono-Regular, Menlo, monospace"
						>
							{truncateLabel(edge.label, 34)}
						</text>
					{/if}
				</g>
			{/each}

			<!-- Stage & Terminal Nodes -->
			{#each dag.nodes as node (node.key)}
				{@const isSelected = selectedKey === node.key}
				{@const isInteractive = !compact && node.kind !== 'terminal'}
				<g
					role="button"
					tabindex={isInteractive ? 0 : -1}
					aria-disabled={isInteractive ? undefined : 'true'}
					class={isInteractive ? 'cursor-pointer' : ''}
					opacity={node.lane === 'recovery' && !isSelected ? 0.85 : 1}
					onclick={() => {
						if (isInteractive) selectKey(node.key);
					}}
					onkeydown={(e) => {
						if (isInteractive) handleKeySelect(e, node.key);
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
							fill="var(--ctp-green)"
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
							{truncateLabel(node.costHint, 15)}
						</text>
					{:else}
						<!-- Kind pill label -->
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
						<!-- Human-readable stage title -->
						<text
							x={node.x + 10}
							y={node.y + 35}
							fill="var(--ctp-text)"
							font-size="11"
							font-weight="600"
						>
							{truncateLabel(node.label, 20)}
						</text>
						<!-- Cost / Persona / Sensor hint -->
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
		</svg>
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
				Click any step or the Per-Change Fan-Out header in the DAG above to inspect its Persona, YAML ID, memory, and transitions.
			</p>
		{/if}
	{/if}
</div>
