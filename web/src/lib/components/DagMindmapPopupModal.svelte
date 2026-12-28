<script lang="ts">
	import { formatRunStatus, formatStageKind, stageKindBadgeClasses } from '$lib/board';
	import MarkdownView from '$lib/components/MarkdownView.svelte';
	import PrSensorWarningBanner from '$lib/components/PrSensorWarningBanner.svelte';
	import SessionChatViewer from '$lib/components/SessionChatViewer.svelte';
	import TaskHistoryDag from '$lib/components/TaskHistoryDag.svelte';
	import {
		buildRunTaskDag,
		computeNodeNeighborhood,
		isRunWaitingWithoutPrSensor,
		navigateDagNode,
		type DagNode,
		type DagZoomPreset
	} from '$lib/dag';
	import type { ArchCheckReport, FactorySnapshot, RunStatus } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';
	import { parseStructuredData, type ParsedStructuredData } from '$lib/structured-data';
	import { getAttemptTerminalState } from '$lib/task-display';

	interface Props {
		open: boolean;
		snapshot: FactorySnapshot;
		runId: string;
		initialFocusNodeId?: string | null;
		/** True while a parent-owned child modal (Terminal / Briefing / YAML) sits above this popup. */
		nestedModalOpen?: boolean;
		onClose: () => void;
		onSelectAttempt?: (attemptId: string) => void;
		onOpenTerminal?: (attemptId: string) => void;
		onInspectStructured?: (title: string, subtitle: string, data: ParsedStructuredData) => void;
	}

	let {
		open,
		snapshot,
		runId,
		initialFocusNodeId = null,
		nestedModalOpen = false,
		onClose,
		onSelectAttempt,
		onOpenTerminal,
		onInspectStructured
	}: Props = $props();

	const DETAIL_TABS = ['session', 'artifacts', 'gates'] as const;
	type DetailTab = (typeof DETAIL_TABS)[number];

	let dialogEl: HTMLDialogElement | undefined = $state();
	let zoomPreset = $state<DagZoomPreset>('1-step');
	let selectedNodeId = $state<string | null>(null);
	let detailTab = $state<DetailTab>('session');
	let activeArtifactId = $state<string | null>(null);

	const run = $derived(snapshot.runs.find((r) => r.id === runId) ?? null);
	const requirement = $derived(
		run ? snapshot.requirements.find((r) => r.id === run.requirement_id) ?? null : null
	);
	const dag = $derived(open ? buildRunTaskDag(snapshot, runId, { showSupersededPlans: true }) : null);
	const missingPrSensor = $derived(isRunWaitingWithoutPrSensor(snapshot, run));

	// Native `<dialog>` top-layer lifecycle: guarantees focus containment, inert background,
	// automatic focus restoration on close, and 1-layer-at-a-time Escape with nested dialogs!
	$effect(() => {
		const el = dialogEl;
		if (!el) return;
		if (open && dag && !el.open) {
			el.showModal();
		} else if ((!open || !dag) && el.open) {
			el.close();
		}
	});

	// Initialize selection once per open / runId change without clobbering user selection on SSE ticks!
	let initializedForOpenKey = $state<string | null>(null);
	$effect(() => {
		if (!open) {
			initializedForOpenKey = null;
			return;
		}
		const key = `${runId}:${initialFocusNodeId ?? ''}`;
		if (initializedForOpenKey === key || !dag) return;
		initializedForOpenKey = key;
		if (initialFocusNodeId && dag.nodes.some((n) => n.id === initialFocusNodeId)) {
			selectedNodeId = initialFocusNodeId;
		} else {
			const liveAtt = dag.nodes.find((n) => n.kind === 'attempt' && n.isActivelyExecuting);
			const latestAtt = dag.nodes
				.filter((n) => n.kind === 'attempt' && !n.superseded)
				.at(-1);
			selectedNodeId = liveAtt?.id ?? latestAtt?.id ?? dag.nodes[0]?.id ?? null;
		}
		detailTab = 'session';
	});

	const selectedNode = $derived.by((): DagNode | null => {
		if (!dag || dag.nodes.length === 0) return null;
		if (selectedNodeId) {
			const found = dag.nodes.find((n) => n.id === selectedNodeId);
			if (found) return found;
		}
		return dag.nodes[dag.nodes.length - 1] ?? null;
	});

	const activeAgentNodes = $derived(
		(dag?.nodes ?? []).filter((n) => n.kind === 'attempt' && n.isActivelyExecuting)
	);

	const neighborhood = $derived(
		dag && selectedNode ? computeNodeNeighborhood(dag, selectedNode.id, zoomPreset) : null
	);

	const focusKey = $derived(
		selectedNode ? `${runId}:${selectedNode.id}:${zoomPreset}` : `${runId}:init:${zoomPreset}`
	);

	// Load artifact contents for the selected node cleanly without resetting activeArtifactId across SSE ticks
	$effect(() => {
		if (!open || !selectedNode) return;
		if (selectedNode.artifacts.length === 0) {
			activeArtifactId = null;
			return;
		}
		if (!activeArtifactId || !selectedNode.artifacts.some((a) => a.id === activeArtifactId)) {
			activeArtifactId = selectedNode.artifacts[0].id;
		}
		for (const art of selectedNode.artifacts) {
			if (!missionStore.artifactContents[art.id]) {
				void missionStore.loadArtifactContent(art.id);
			}
		}
	});

	function selectNodeById(nextId: string) {
		selectedNodeId = nextId;
		const node = dag?.nodes.find((n) => n.id === nextId);
		if (node?.attempt) {
			onSelectAttempt?.(node.attempt.id);
		}
	}

	function handleSelectNode(node: DagNode) {
		selectedNodeId = node.id;
		if (node.attempt) {
			onSelectAttempt?.(node.attempt.id);
		}
	}

	function hasNestedOpenDialog(): boolean {
		if (nestedModalOpen) return true;
		if (typeof document === 'undefined' || !dialogEl) return false;
		// Check both descendant nested `<dialog open>` (e.g. MarkdownView's internal MarkdownPopupModal)
		// AND sibling top-layer dialogs opened after this dialog!
		const openDialogs = Array.from(document.querySelectorAll('dialog[open]'));
		return openDialogs.some((d) => d !== dialogEl);
	}

	function handleDialogCancel(e: Event) {
		e.preventDefault();
		if (hasNestedOpenDialog()) return;
		onClose();
	}

	function handleBackdropClick(e: MouseEvent) {
		if (e.target === dialogEl && !hasNestedOpenDialog()) {
			onClose();
		}
	}

	function handleTablistKeydown(e: KeyboardEvent) {
		// Never swallow browser/OS modified shortcuts (e.g. Alt+Left browser Back)!
		if (e.ctrlKey || e.metaKey || e.altKey) return;
		if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight' && e.key !== 'Home' && e.key !== 'End') {
			return;
		}
		e.preventDefault();
		e.stopPropagation();
		const idx = DETAIL_TABS.indexOf(detailTab);
		let nextIdx = idx;
		if (e.key === 'ArrowRight') nextIdx = (idx + 1) % DETAIL_TABS.length;
		else if (e.key === 'ArrowLeft') nextIdx = (idx - 1 + DETAIL_TABS.length) % DETAIL_TABS.length;
		else if (e.key === 'Home') nextIdx = 0;
		else if (e.key === 'End') nextIdx = DETAIL_TABS.length - 1;
		detailTab = DETAIL_TABS[nextIdx];
		const tablist = e.currentTarget as HTMLElement | null;
		const nextBtn = tablist?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[nextIdx];
		nextBtn?.focus();
	}

	function handleDialogKeydown(e: KeyboardEvent) {
		if (!open || !dag || !selectedNode) return;
		// Never swallow browser/OS modified shortcuts (Cmd/Ctrl+F, Alt+Left, etc.)!
		if (e.ctrlKey || e.metaKey || e.altKey) return;
		// Ignore events originating from a nested `<dialog open>` (e.g. Markdown/YAML/Terminal popup)
		const target = e.target as HTMLElement | null;
		if (target?.closest('dialog') !== dialogEl || hasNestedOpenDialog()) {
			return;
		}
		// Never intercept typing inside inputs/textareas/selects or ARIA tablists
		const tag = target?.tagName?.toLowerCase();
		if (
			tag === 'input' ||
			tag === 'textarea' ||
			tag === 'select' ||
			target?.isContentEditable ||
			target?.closest('[role="tablist"]')
		) {
			return;
		}

		if (e.key === 'ArrowLeft') {
			e.preventDefault();
			const next = navigateDagNode(dag, selectedNode.id, 'left');
			if (next) selectNodeById(next);
		} else if (e.key === 'ArrowRight') {
			e.preventDefault();
			const next = navigateDagNode(dag, selectedNode.id, 'right');
			if (next) selectNodeById(next);
		} else if (e.key === 'ArrowUp') {
			e.preventDefault();
			const next = navigateDagNode(dag, selectedNode.id, 'up');
			if (next) selectNodeById(next);
		} else if (e.key === 'ArrowDown') {
			e.preventDefault();
			const next = navigateDagNode(dag, selectedNode.id, 'down');
			if (next) selectNodeById(next);
		} else if (e.key === '1') {
			e.preventDefault();
			zoomPreset = '1-step';
		} else if (e.key === '2') {
			e.preventDefault();
			zoomPreset = '2-step';
		} else if (e.key === 'f' || e.key === 'F') {
			e.preventDefault();
			zoomPreset = 'full';
		}
	}

	function tryParseArch(raw: string | undefined): ArchCheckReport | null {
		if (!raw) return null;
		try {
			const parsed = JSON.parse(raw) as Partial<ArchCheckReport>;
			if (typeof parsed.verdict === 'string' && Array.isArray(parsed.violations)) {
				return parsed as ArchCheckReport;
			}
		} catch {
			// not an arch check JSON
		}
		return null;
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

	const firstAttemptIdForRun = $derived(
		snapshot.stage_attempts
			.filter((a) => a.run_id === runId)
			.sort((a, b) => a.started_at_ms - b.started_at_ms)[0]?.id ?? null
	);
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog
	bind:this={dialogEl}
	aria-label="40/60 Auto-Zooming DAG Mindmap for {requirement?.title ?? runId}"
	oncancel={handleDialogCancel}
	onclick={handleBackdropClick}
	onkeydown={handleDialogKeydown}
	class="m-auto w-[96vw] max-w-[1620px] h-[90vh] rounded-xl border border-ctp-surface1 bg-ctp-base text-ctp-text p-0 shadow-2xl backdrop:bg-ctp-crust/82 backdrop:backdrop-blur-xs overflow-hidden"
>
	{#if open && dag}
		<div class="flex flex-col w-full h-full overflow-hidden">
			<!-- Modal Header: Title, Active Agent Jump Chips, Zoom Presets (1-step / 2-step / Full), Close -->
			<header
				class="shrink-0 px-4 py-3 border-b border-ctp-surface0 bg-ctp-mantle flex flex-wrap items-center justify-between gap-3"
			>
				<div class="min-w-0 space-y-0.5">
					<div class="flex flex-wrap items-center gap-2">
						<span
							class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 px-1.5 py-0.5 font-mono text-[10px] font-semibold uppercase text-ctp-lavender"
						>
							DAG Mindmap · 40/60
						</span>
						<h2 class="text-sm font-semibold text-ctp-text truncate">
							{requirement?.title ?? runId}
						</h2>
						{#if activeAgentNodes.length > 0}
							<span
								class="inline-flex items-center gap-1.5 rounded border border-ctp-blue/45 bg-ctp-blue/15 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-ctp-blue"
							>
								<span class="h-1.5 w-1.5 rounded-full bg-ctp-blue motion-safe:animate-pulse"></span>
								{activeAgentNodes.length} live
							</span>
						{/if}
					</div>
					<div class="flex flex-wrap items-center gap-2 text-[10.5px] font-mono text-ctp-subtext0">
						<span>←/→ parent/child · ↑/↓ lane · 1 / 2 / F zoom preset · Esc close</span>
					</div>
				</div>

				<div class="flex flex-wrap items-center gap-2.5">
					<!-- Quick Jump Pills for Live Concurrent Agents / Controller -->
					{#if activeAgentNodes.length > 0}
						<div class="flex flex-wrap items-center gap-1.5">
							{#each activeAgentNodes as liveNode (liveNode.id)}
								<button
									type="button"
									onclick={() => selectNodeById(liveNode.id)}
									class="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 font-mono text-[10px] transition cursor-pointer {selectedNode?.id ===
									liveNode.id
										? 'border-ctp-blue bg-ctp-blue/25 text-ctp-text font-semibold'
										: 'border-ctp-blue/40 bg-ctp-blue/10 text-ctp-blue hover:bg-ctp-blue/18'}"
									title="Focus active {liveNode.activePersonaId ?? 'agent'} ({liveNode.activeHarnessId ?? ''})"
								>
									<span class="h-1.5 w-1.5 rounded-full bg-ctp-blue motion-safe:animate-pulse"></span>
									<span>{liveNode.label}</span>
									{#if liveNode.change}
										<span class="text-ctp-subtext0">({liveNode.change.slug})</span>
									{/if}
								</button>
							{/each}
						</div>
					{/if}

					<!-- Auto-Zoom Depth Preset Control -->
					<div
						class="inline-flex rounded-lg border border-ctp-surface1 bg-ctp-base p-0.5 font-mono text-[10.5px]"
						role="group"
						aria-label="DAG auto-zoom neighborhood preset"
					>
						{#each [
							{ id: '1-step' as const, label: '1-Step (1)' },
							{ id: '2-step' as const, label: '2-Step (2)' },
							{ id: 'full' as const, label: 'Full (F)' }
						] as preset (preset.id)}
							<button
								type="button"
								onclick={() => (zoomPreset = preset.id)}
								aria-pressed={zoomPreset === preset.id}
								class="rounded-md px-2 py-1 transition cursor-pointer {zoomPreset === preset.id
									? 'bg-ctp-lavender/22 text-ctp-lavender font-semibold'
									: 'text-ctp-subtext1 hover:text-ctp-text'}"
							>
								{preset.label}
							</button>
						{/each}
					</div>

					<button
						type="button"
						onclick={onClose}
						class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-xs font-medium text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
					>
						Close ✕
					</button>
				</div>
			</header>

			<!-- Exact 40% / 60% Split Body -->
			<div
				class="flex-1 min-h-0 grid grid-cols-1 lg:grid-cols-[2fr_3fr] divide-y lg:divide-y-0 lg:divide-x divide-ctp-surface0"
			>
				<!-- Left 40%: Auto-Zooming Interactive DAG -->
				<div class="min-h-0 flex flex-col p-3 bg-ctp-mantle/65 overflow-hidden">
					<TaskHistoryDag
						{snapshot}
						{runId}
						canvasOnly
						fillHeight
						externalSelectedNodeId={selectedNode?.id ?? null}
						highlightedNodeIds={zoomPreset === 'full' ? null : (neighborhood?.nodeIds ?? null)}
						highlightedEdgeIds={zoomPreset === 'full' ? null : (neighborhood?.edgeIds ?? null)}
						focusBounds={neighborhood?.bounds ?? null}
						{focusKey}
						onSelectNode={handleSelectNode}
					/>
				</div>

				<!-- Right 60%: Synchronized Step Detail Inspector -->
				<div class="min-h-0 overflow-y-auto p-4 space-y-4 bg-ctp-base">
					{#if missingPrSensor}
						<PrSensorWarningBanner />
					{/if}

					{#if selectedNode}
						<!-- Selected Node Header + Actions -->
						<div class="flex flex-wrap items-start justify-between gap-3 pb-3 border-b border-ctp-surface0">
							<div class="space-y-1 min-w-0">
								<div class="flex flex-wrap items-center gap-2">
									<span
										class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[10px] uppercase text-ctp-lavender font-semibold"
									>
										{selectedNode.isController ? 'controller' : selectedNode.kind}
									</span>
									<h3 class="text-base font-semibold text-ctp-text">{selectedNode.label}</h3>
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
								</div>
								<div class="flex flex-wrap items-center gap-2 text-xs font-mono text-ctp-subtext0">
									<span>{selectedNode.sublabel}</span>
									{#if selectedNode.activeHarnessId}
										<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-[10px] text-ctp-text">
											⚙ {selectedNode.activeHarnessId}
										</span>
									{/if}
									{#if selectedNode.change}
										<span class="rounded bg-ctp-teal/15 px-1.5 py-0.5 text-[10px] text-ctp-teal">
											change: {selectedNode.change.slug}
										</span>
									{/if}
								</div>
							</div>

							<div class="flex flex-wrap items-center gap-2">
								{#if selectedNode.attempt && onOpenTerminal}
									{@const termState = getAttemptTerminalState(selectedNode.attempt)}
									{#if termState !== 'hidden'}
										<button
											type="button"
											onclick={() => onOpenTerminal(selectedNode.attempt!.id)}
											class="rounded-md border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2.5 py-1 text-xs font-medium text-ctp-text cursor-pointer"
										>
											<span class="font-mono text-ctp-green">&gt;_</span>
											{termState === 'live' ? 'Live Terminal ⤢' : 'Terminal Output ⤢'}
										</button>
									{/if}
								{/if}
								{#if selectedNode.isLive && selectedNode.attempt?.mux_handle && missionStore.canFocusRex}
									<button
										type="button"
										onclick={() => void missionStore.focusRex(selectedNode.attempt!.id)}
										class="rounded-md border border-ctp-lavender/60 bg-ctp-lavender/18 hover:bg-ctp-lavender/28 px-2.5 py-1 text-xs font-semibold text-ctp-lavender cursor-pointer"
									>
										Rex ↗
									</button>
								{/if}
								<a
									href="/runs/{runId}"
									onclick={onClose}
									class="rounded-md border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2.5 py-1 text-xs font-medium text-ctp-subtext1 hover:text-ctp-text"
								>
									Run Page →
								</a>
							</div>
						</div>

						<!-- Node Kind Specific Inspectors -->
						{#if selectedNode.kind === 'attempt' && selectedNode.attempt}
							<!-- Sub-tabs: Session Chat / Artifacts / Gates & Waits (with full ARIA tablist keyboard nav) -->
							<div
								class="inline-flex rounded-lg border border-ctp-surface1 bg-ctp-mantle p-0.5 text-xs"
								role="tablist"
								aria-label="Step inspector detail tabs"
								tabindex="-1"
								onkeydown={handleTablistKeydown}
							>
								<button
									type="button"
									role="tab"
									aria-selected={detailTab === 'session'}
									tabindex={detailTab === 'session' ? 0 : -1}
									onclick={() => (detailTab = 'session')}
									class="rounded-md px-3 py-1 font-medium transition cursor-pointer {detailTab === 'session'
										? 'bg-ctp-lavender/20 text-ctp-lavender'
										: 'text-ctp-subtext1 hover:text-ctp-text'}"
								>
									Chat Session
								</button>
								<button
									type="button"
									role="tab"
									aria-selected={detailTab === 'artifacts'}
									tabindex={detailTab === 'artifacts' ? 0 : -1}
									onclick={() => (detailTab = 'artifacts')}
									class="rounded-md px-3 py-1 font-medium transition cursor-pointer {detailTab === 'artifacts'
										? 'bg-ctp-lavender/20 text-ctp-lavender'
										: 'text-ctp-subtext1 hover:text-ctp-text'}"
								>
									Artifacts ({selectedNode.artifacts.length})
								</button>
								<button
									type="button"
									role="tab"
									aria-selected={detailTab === 'gates'}
									tabindex={detailTab === 'gates' ? 0 : -1}
									onclick={() => (detailTab = 'gates')}
									class="rounded-md px-3 py-1 font-medium transition cursor-pointer {detailTab === 'gates'
										? 'bg-ctp-lavender/20 text-ctp-lavender'
										: 'text-ctp-subtext1 hover:text-ctp-text'}"
								>
									Gates & Waits ({selectedNode.gates.length + selectedNode.waits.length})
								</button>
							</div>

							{#if detailTab === 'session'}
								<SessionChatViewer
									attempt={selectedNode.attempt}
									active={open && detailTab === 'session'}
									baseInitialPrompt={requirement
										? {
												title: requirement.title,
												description: requirement.description,
												isStep1: selectedNode.attempt.id === firstAttemptIdForRun
											}
										: null}
									{onInspectStructured}
								/>
							{:else if detailTab === 'artifacts'}
								{#if selectedNode.artifacts.length === 0}
									<p class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-4 text-xs text-ctp-subtext0">
										No verified artifacts emitted by this stage attempt yet.
									</p>
								{:else}
									<div class="space-y-3">
										<div class="flex flex-wrap gap-1.5">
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
														<div class="rounded bg-ctp-base p-3">
															<MarkdownView
																content={loaded.content}
																title={art.name}
																subtitle={art.rel_path}
																allowPopup
															/>
														</div>
													{:else}
														<pre
															class="max-h-[420px] overflow-auto rounded bg-ctp-base p-3 font-mono text-[11px] text-ctp-subtext1 whitespace-pre-wrap">{loaded.content}</pre>
													{/if}
												{:else}
													<div class="text-xs text-ctp-overlay1">Loading artifact content…</div>
												{/if}
											</div>
										{/each}
									</div>
								{/if}
							{:else}
								<div class="space-y-3">
									{#if selectedNode.gates.length === 0 && selectedNode.waits.length === 0}
										<p class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-4 text-xs text-ctp-subtext0">
											No interactive gates or external waits attached to this stage attempt.
										</p>
									{/if}
									{#each selectedNode.gates as g (g.id)}
										<div class="rounded-lg border border-ctp-surface1 bg-ctp-mantle p-3 space-y-1.5 text-xs">
											<div class="flex flex-wrap items-center justify-between gap-2">
												<span class="font-mono font-semibold text-ctp-yellow">
													Gate · {g.gate_type}
												</span>
												<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
													{g.status}
												</span>
											</div>
											{#if g.response}
												<pre
													class="max-h-40 overflow-auto rounded bg-ctp-base p-2 font-mono text-[10.5px] text-ctp-subtext1 whitespace-pre-wrap">{JSON.stringify(g.response, null, 2)}</pre>
											{:else}
												<p class="text-[11px] text-ctp-subtext0">
													Pending human response — open <a href="/runs/{runId}" onclick={onClose} class="text-ctp-lavender underline">Run Page</a> to respond.
												</p>
											{/if}
										</div>
									{/each}
									{#each selectedNode.waits as w (w.id)}
										<div class="rounded-lg border border-ctp-surface1 bg-ctp-mantle p-3 space-y-1 text-xs">
											<div class="flex flex-wrap items-center justify-between gap-2">
												<span class="font-mono font-semibold text-ctp-lavender">
													External Wait · {w.plugin_id}
												</span>
												<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
													{w.status}
												</span>
											</div>
											{#if w.resolved_at_ms}
												<div class="font-mono text-[10.5px] text-ctp-green">
													Resolved at {new Date(w.resolved_at_ms).toLocaleTimeString()}
												</div>
											{/if}
										</div>
									{/each}
								</div>
							{/if}
						{:else if selectedNode.kind === 'plan' && selectedNode.plan}
							{@const parsedPlanYaml = parseStructuredData(selectedNode.plan.plan_yaml, 'yaml')}
							<div class="space-y-2">
								<div class="flex flex-wrap items-center justify-between gap-2">
									<div class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext0">
										Plan v{selectedNode.plan.version} (`plan.yaml`)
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
									class="max-h-[520px] overflow-auto rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3 font-mono text-[11px] text-ctp-subtext1 whitespace-pre-wrap">{selectedNode.plan.plan_yaml}</pre>
							</div>
						{:else if selectedNode.kind === 'change' && selectedNode.change}
							<div class="space-y-3">
								<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3 space-y-2 text-xs">
									<div class="font-semibold text-ctp-text">{selectedNode.change.title}</div>
									<div class="font-mono text-[11px] text-ctp-subtext0">
										Branch strategy: {selectedNode.change.branch_strategy} · Review cycles: {selectedNode.change.review_cycle_count}
									</div>
									{#if selectedNode.change.acceptance_criteria.length > 0}
										<div class="space-y-1 pt-1">
											<div class="text-[10.5px] font-semibold uppercase tracking-wider text-ctp-subtext0">
												Acceptance Criteria
											</div>
											<ul class="list-disc pl-4 space-y-0.5 text-ctp-subtext1">
												{#each selectedNode.change.acceptance_criteria as ac}
													<li>{ac}</li>
												{/each}
											</ul>
										</div>
									{/if}
								</div>
								{#if selectedNode.prs.length > 0}
									<div class="space-y-1.5">
										<div class="text-[10.5px] font-semibold uppercase tracking-wider text-ctp-subtext0">
											Linked PRs ({selectedNode.prs.length})
										</div>
										{#each selectedNode.prs as pr (pr.id)}
											<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-2.5 flex flex-wrap items-center justify-between gap-2 text-xs font-mono">
												<span>{pr.repo_slug} · {pr.branch} → {pr.base_branch}</span>
												<div class="flex items-center gap-2">
													<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-[10px] text-ctp-subtext1">
														{pr.state}
													</span>
													{#if pr.pr_url}
														<a
															href={pr.pr_url}
															target="_blank"
															rel="noopener noreferrer"
															class="text-ctp-lavender hover:underline"
														>
															PR #{pr.pr_number} ↗
														</a>
													{/if}
												</div>
											</div>
										{/each}
									</div>
								{/if}
							</div>
						{:else if selectedNode.kind === 'requirement' && selectedNode.requirement}
							<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-4">
								<MarkdownView
									content={selectedNode.requirement.description}
									title={selectedNode.requirement.title}
									allowPopup
								/>
							</div>
						{/if}
					{/if}
				</div>
			</div>
		</div>
	{/if}
</dialog>
