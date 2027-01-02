<script lang="ts">
	import CreateProjectModal from '$lib/components/CreateProjectModal.svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { partitionArchive } from '$lib/archive';
	import { queuedRequirements } from '$lib/intake';
	import { classifyList } from '$lib/empty-states';
	import StartOrResubmitRequirementModal from '$lib/components/StartOrResubmitRequirementModal.svelte';
	import {
		buildProjectSwimlanes,
		buildVisibleSubCardsByColumn,
		KANBAN_COLUMNS,
		shouldShowSubtasksForRun,
		type SubtaskDisplayMode
	} from '$lib/board';
	import PrSensorWarningBanner from '$lib/components/PrSensorWarningBanner.svelte';
	import ProjectReadmeModal from '$lib/components/ProjectReadmeModal.svelte';
	import TaskSideDrawer from '$lib/components/TaskSideDrawer.svelte';
	import TestThisModal from '$lib/components/TestThisModal.svelte';
	import { isLiveAttemptStatus, isRunWaitingWithoutPrSensor } from '$lib/dag';
	import { isWorkflowExecutableHarness } from '$lib/harnesses';
	import { getAttemptTerminalState } from '$lib/task-display';
	import { missionStore } from '$lib/store.svelte';
	import { buildTaskDisplaySummary } from '$lib/task-display';
	import { getWorkKindMeta } from '$lib/workflow-dag';

	const queue = $derived(queuedRequirements(missionStore.snapshot));
	const queuedByProject = $derived.by(() => {
		const counts = new Map<string, number>();
		for (const { project_id } of queue) {
			counts.set(project_id, (counts.get(project_id) ?? 0) + 1);
		}
		return counts;
	});
	const archive = $derived(partitionArchive(missionStore.snapshot));
	const board = $derived.by(() => {
		const snapshot = missionStore.snapshot;
		if (!archive.runs.length) return snapshot;
		const hidden = new Set(archive.runs.map((run) => run.id));
		return { ...snapshot, runs: snapshot.runs.filter((run) => !hidden.has(run.id)) };
	});
	const swimlanes = $derived(buildProjectSwimlanes(board));
	const noProjects = $derived(
		classifyList(board.projects.length, missionStore.snapshot.runs.length, board.runs.length) === 'no_projects'
	);

	// PR 1 + Track 1A P1 #6: Pass the URL-requested `?run=` directly to TaskSideDrawer so transient
	// snapshot frames where a run is briefly absent NEVER close the dialog or wipe user drafts!
	const requestedDrawerRunId = $derived(page.url.searchParams.get('run')?.trim() || null);
	const activeDrawerRunId = $derived(requestedDrawerRunId);

	function openTaskDrawer(runId: string) {
		const url = new URL(page.url);
		url.searchParams.set('run', runId);
		void goto(url.pathname + url.search, {
			replaceState: true,
			noScroll: true,
			keepFocus: true
		});
	}

	function closeTaskDrawer() {
		const url = new URL(page.url);
		url.searchParams.delete('run');
		void goto(url.pathname + url.search, {
			replaceState: true,
			noScroll: true,
			keepFocus: true
		});
	}

	function attentionBadgeClasses(tone: 'red' | 'yellow' | 'mauve'): string {
		if (tone === 'red') return 'border-ctp-red/50 bg-ctp-red/18 text-ctp-status-red';
		if (tone === 'mauve') return 'border-ctp-mauve/50 bg-ctp-mauve/18 text-ctp-mauve';
		return 'border-ctp-yellow/55 bg-ctp-yellow/18 text-ctp-status-yellow';
	}

	let subtaskMode = $state<SubtaskDisplayMode>('selected');
	let readmeModalProject = $state<{ id: string; name: string } | null>(null);
	let testThisModalProject = $state<{ id: string; name: string } | null>(null);
	let manuallyExpandedRunIds = $state<Set<string>>(new Set());
	let manuallyCollapsedRunIds = $state<Set<string>>(new Set());

	const SUBTASK_MODE_STORAGE_KEY = 'factory.board.subtaskMode';

	$effect(() => {
		if (typeof window === 'undefined') return;
		try {
			const saved = window.localStorage.getItem(SUBTASK_MODE_STORAGE_KEY);
			if (saved === 'selected' || saved === 'all' || saved === 'collapsed') {
				subtaskMode = saved;
			}
		} catch {
			// ignore storage errors
		}
	});

	function setSubtaskMode(nextMode: SubtaskDisplayMode) {
		subtaskMode = nextMode;
		manuallyExpandedRunIds = new Set();
		manuallyCollapsedRunIds = new Set();
		if (typeof window !== 'undefined') {
			try {
				window.localStorage.setItem(SUBTASK_MODE_STORAGE_KEY, nextMode);
			} catch {
				// ignore storage errors
			}
		}
	}

	function toggleStorySubtasks(runId: string, currentlyVisible: boolean) {
		const exp = new Set(manuallyExpandedRunIds);
		const col = new Set(manuallyCollapsedRunIds);
		if (currentlyVisible) {
			exp.delete(runId);
			col.add(runId);
		} else {
			col.delete(runId);
			exp.add(runId);
		}
		manuallyExpandedRunIds = exp;
		manuallyCollapsedRunIds = col;
	}
	let archivingRunIds = $state<Set<string>>(new Set());

	async function archiveRun(runId: string) {
		if (archivingRunIds.has(runId)) return;
		const next = new Set(archivingRunIds);
		next.add(runId);
		archivingRunIds = next;
		try {
			await missionStore.archiveRun(runId);
		} finally {
			const after = new Set(archivingRunIds);
			after.delete(runId);
			archivingRunIds = after;
		}
	}

	let launchOpen = $state(false);
	let createProjectOpen = $state(false);
	let projectName = $state('');
	let repoPath = $state('');
	let reqTitle = $state('');
	let stageId = $state('discover');
	let prompt = $state('');
	let launching = $state(false);

	let startDialog = $state<{ parentRunId?: string } | null>(null);

	function openResubmitModal(parentRunId: string) {
		startDialog = { parentRunId };
	}

	async function handleLaunch(e: SubmitEvent) {
		e.preventDefault();
		launching = true;
		try {
			const runId = await missionStore.launchStage({
				project_name: projectName.trim() || null,
				repo_path: repoPath,
				title: reqTitle,
				stage_id: stageId,
				persona_id: null,
				trust_project_pi: null,
				prompt
			});
			if (runId) {
				launchOpen = false;
				await goto(`/runs/${runId}`);
			}
		} finally {
			launching = false;
		}
	}
</script>

<div class="flex items-start gap-4">
<div class="min-w-0 flex-1 space-y-6">
	<div class="flex flex-wrap items-center justify-between gap-4">
		<div>
			<h1 class="text-lg font-semibold text-ctp-text">Parallel Swimlane Board</h1>
			<p class="text-xs text-ctp-subtext0">
				{missionStore.snapshot.projects.length} projects · {board.runs.length} runs ·
				{missionStore.snapshot.nodes.length} nodes
				{#if missionStore.staticMode || missionStore.snapshot.demo_mode}
					<span class="ml-1 text-ctp-lavender font-medium">(Demo Fixture Data)</span>
				{/if}
			</p>
		</div>

		<div class="flex flex-wrap items-center gap-2">
			<a href="/intake" class="rounded-md bg-ctp-lavender/10 px-2.5 py-2 text-xs text-ctp-lavender hover:underline">
				Intake Queue ({queue.length})
			</a>
			<a href="/archive" class="rounded-md bg-ctp-surface0 px-2.5 py-2 text-xs text-ctp-subtext1 hover:underline">
				Archive ({archive.total})
			</a>
			<div
				hidden={noProjects}
				class="inline-flex items-center rounded-md border border-ctp-surface1 bg-ctp-base p-0.5 text-[11px]"
				role="group"
				aria-label="Subtask card visibility"
			>
				<span class="px-2 text-[10px] uppercase tracking-wider text-ctp-overlay1">Subtasks:</span>
				{#each [
					{ id: 'selected', label: 'Selected Story' },
					{ id: 'all', label: 'All' },
					{ id: 'collapsed', label: 'Stories Only' }
				] as opt (opt.id)}
					<button
						type="button"
						aria-pressed={subtaskMode === opt.id}
						onclick={() => setSubtaskMode(opt.id as SubtaskDisplayMode)}
						class="rounded px-2 py-1 transition cursor-pointer {subtaskMode === opt.id
							? 'bg-ctp-teal/20 text-ctp-teal font-semibold'
							: 'text-ctp-subtext1 hover:text-ctp-text'}"
					>
						{opt.label}
					</button>
				{/each}
			</div>
			<button
				type="button"
				onclick={() => (launchOpen = true)}
				class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-2 text-xs font-medium text-ctp-text transition cursor-pointer"
			>
				Quick Single Stage
			</button>
			<button
				type="button"
				onclick={() => (startDialog = {})}
				disabled={noProjects}
				class="rounded-md disabled:opacity-45 disabled:cursor-not-allowed bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text shadow transition cursor-pointer"
			>
				+ New Requirement (6-Stage DAG)
			</button>
		</div>
	</div>

	{#if noProjects}
		<section class="rounded-xl border border-ctp-surface1 bg-ctp-mantle p-6 space-y-4 text-xs text-ctp-subtext1">
			<h2 class="text-base font-semibold text-ctp-text">Start with a Git repository</h2>
			<p>Add a local checkout or remote Git URL to create your first project. Then start a requirement and follow its progress here.</p>
			<div class="flex flex-wrap items-center gap-4">
				<button
					type="button"
					disabled={!missionStore.connected}
					onclick={() => (createProjectOpen = true)}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-2 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed"
				>
					+ Add Your First Project
				</button>
				<a class="text-ctp-lavender hover:underline" href="/hub?tab=projects">Project settings</a>
			</div>
			<p>From your checkout: <code class="rounded bg-ctp-base px-2 py-1">factory project add .</code></p>
			<button type="button" class="text-ctp-lavender hover:underline cursor-pointer" onclick={() => missionStore.enableStaticDemoMode()}>
				Preview in Static Demo Mode
			</button>
		</section>
	{/if}
	<CreateProjectModal open={createProjectOpen} onClose={() => (createProjectOpen = false)} />

	{#each swimlanes as lane (lane.project.id)}
		{@const visibleSubCardsByCol = buildVisibleSubCardsByColumn({
			lane,
			mode: subtaskMode,
			selectedRunId: activeDrawerRunId,
			manuallyExpandedRunIds,
			manuallyCollapsedRunIds
		})}
		<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-hidden">
			<div
				class="px-4 py-2.5 border-b border-ctp-surface0 bg-ctp-base/70 flex items-center justify-between"
			>
				<div class="flex flex-wrap items-center gap-3">
					<h2 class="text-sm font-semibold text-ctp-text">{lane.project.name}</h2>
					<a
						href={`/intake?project=${encodeURIComponent(lane.project.id)}`}
						class="rounded-full bg-ctp-lavender/10 px-2 py-0.5 text-[11px] text-ctp-lavender hover:underline"
					>
						Intake ({queuedByProject.get(lane.project.id) ?? 0})
					</a>
					<span class="text-[11px] font-mono text-ctp-overlay1">{lane.project.workflow_id}</span>
					<label class="inline-flex items-center gap-1.5 text-[11px] text-ctp-subtext0">
						<span>Harness:</span>
						<select
							aria-label={`Default harness for ${lane.project.name}`}
							disabled={!missionStore.canMutate}
							value={lane.project.default_harness_id ?? ''}
							onchange={(ev) => {
								const val = (ev.currentTarget as HTMLSelectElement).value;
								void missionStore.updateProjectHarness(lane.project.id, val || null);
							}}
							class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 font-mono text-[11px] text-ctp-text disabled:opacity-50"
						>
							<option value="">
								Inherit ({missionStore.snapshot.default_harness_id || 'pi-plain'})
							</option>
							{#each missionStore.snapshot.harness_profiles ?? [] as hp (hp.id)}
								<option value={hp.id} disabled={!isWorkflowExecutableHarness(hp)}>
									{hp.id}{isWorkflowExecutableHarness(hp) ? '' : ' (Rex test only)'}
								</option>
							{/each}
						</select>
					</label>
					<button
						type="button"
						onclick={() => (readmeModalProject = { id: lane.project.id, name: lane.project.name })}
						class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
					>
						README
					</button>
					<button
						type="button"
						onclick={() =>
							(testThisModalProject = { id: lane.project.id, name: lane.project.name })}
						class="rounded border border-ctp-teal/50 bg-ctp-teal/12 hover:bg-ctp-teal/22 px-2 py-0.5 text-[11px] font-medium text-ctp-teal cursor-pointer"
					>
						Test This ↗
					</button>
					<a
						href={`/hub?tab=projects&project=${encodeURIComponent(lane.project.id)}`}
						class="text-[11px] text-ctp-lavender hover:underline"
					>
						Settings →
					</a>
				</div>
				<div class="flex items-center gap-2 text-xs">
					<span class="text-ctp-subtext0">{lane.totalRuns} runs</span>
					{#if lane.attentionCount > 0}
						<span
							class="rounded-full border border-ctp-yellow/50 bg-ctp-yellow/18 px-2 py-0.5 text-[11px] font-medium text-ctp-status-yellow"
						>
							{lane.attentionCount} attention
						</span>
					{/if}
				</div>
			</div>

			<div
				class="grid {activeDrawerRunId
					? 'grid-cols-1 md:grid-cols-3 xl:grid-cols-4 2xl:grid-cols-7'
					: 'grid-cols-1 md:grid-cols-4 xl:grid-cols-7'} divide-y md:divide-y-0 md:divide-x divide-ctp-surface0"
			>
				{#each KANBAN_COLUMNS as col (col.id)}
					{@const cards = lane.byColumn[col.id] ?? []}
					{@const subCards = visibleSubCardsByCol[col.id] ?? []}
					<div class="p-2.5 min-h-[140px] flex flex-col gap-2">
						<div class="flex items-center justify-between px-1">
							<span class="text-[11px] font-medium uppercase tracking-wider text-ctp-subtext0">
								{col.label}
							</span>
							{#if cards.length + subCards.length > 0}
								<span class="text-[10px] font-mono text-ctp-overlay1">
									{cards.length}{#if subCards.length > 0}
										<span class="text-ctp-teal">+{subCards.length}</span>
									{/if}
								</span>
							{/if}
						</div>

						{#each cards as card (card.run.id)}
							{@const cKind = card.requirement ? getWorkKindMeta(card.requirement.work_kind) : null}
							{@const runAttempts = missionStore.snapshot.stage_attempts
								.filter((a) => a.run_id === card.run.id)
								.sort((a, b) => a.started_at_ms - b.started_at_ms)}
							{@const summary = buildTaskDisplaySummary({
								run: card.run,
								requirement: card.requirement,
								activePlan: card.activePlan,
								changes: card.changes,
								attempts: runAttempts,
								pendingGates: card.pendingGates,
								personas: missionStore.snapshot.personas,
								hasConflict: card.hasConflict
							})}
							{@const isSelected = activeDrawerRunId === card.run.id}
							{@const cardChildren = missionStore.snapshot.runs.filter(
								(r) => r.parent_run_id === card.run.id
							)}
							<div
								class="rounded-lg border p-2.5 space-y-2 transition {isSelected
									? 'border-ctp-lavender bg-ctp-base ring-1 ring-ctp-lavender/40 shadow-sm'
									: card.needsAttention
										? 'border-ctp-yellow/60 bg-ctp-base shadow-sm'
										: 'border-ctp-surface0 bg-ctp-base/75 hover:border-ctp-surface1'}"
							>
								<button
									type="button"
									onclick={() => openTaskDrawer(card.run.id)}
									class="w-full text-left space-y-2 cursor-pointer"
								>
									<div class="flex items-start justify-between gap-1.5">
										<span class="text-xs font-semibold text-ctp-text leading-snug line-clamp-2">
											{card.requirement?.title ?? card.run.id}
										</span>
										{#if cKind}
											<span
												class="shrink-0 rounded border px-1.5 py-0.2 font-mono text-[9px] uppercase {cKind.badgeClass}"
											>
												{cKind.label}
											</span>
										{/if}
									</div>

									<!-- Human-first plain-English status line -->
									<p class="text-[11px] text-ctp-subtext1 leading-snug line-clamp-2">
										{summary.headline}
									</p>

									<!-- Compact progress bar + friendly stage label -->
									<div class="space-y-1">
										<div class="flex items-center justify-between gap-1 text-[10px]">
											<span class="text-ctp-subtext0 truncate">{summary.stageDisplay}</span>
											<span class="shrink-0 text-[9.5px] text-ctp-overlay1">
												{summary.progress.percent}%
											</span>
										</div>
										<div class="h-1 w-full overflow-hidden rounded-full bg-ctp-surface0">
											<div
												class="h-full rounded-full transition-all {card.run.status ===
													'needs_intervention' || card.run.status === 'failed'
													? 'bg-ctp-red'
													: card.run.status === 'completed'
														? 'bg-ctp-green'
														: 'bg-ctp-lavender'}"
												style="width: {summary.progress.percent}%"
											></div>
										</div>
									</div>

									{#if card.hasConflict || summary.attentionBadge || card.run.parent_run_id}
										<div class="flex flex-wrap items-center gap-1">
											{#if card.hasConflict && summary.attentionBadge?.label !== 'Merge Conflict'}
												<span class="rounded border px-1.5 py-0.5 text-[10px] font-semibold {attentionBadgeClasses('red')}">Merge Conflict</span>
											{/if}
											{#if summary.attentionBadge}
												<span
													class="inline-flex items-center rounded border px-1.5 py-0.5 text-[10px] font-semibold {attentionBadgeClasses(
														summary.attentionBadge.tone
													)}"
												>
													{summary.attentionBadge.label}
												</span>
											{/if}
										</div>
									{/if}
								</button>

								{#if isRunWaitingWithoutPrSensor(missionStore.snapshot, card.run)}
									<div class="pt-0.5">
										<PrSensorWarningBanner compact />
									</div>
								{/if}

								{#if card.run.parent_run_id || cardChildren.length > 0}
									<div class="flex flex-wrap items-center gap-1 pt-0.5">
										{#if card.run.parent_run_id}
											<button
												type="button"
												onclick={() => openTaskDrawer(card.run.parent_run_id!)}
												class="inline-flex items-center rounded border border-ctp-lavender/40 bg-ctp-lavender/12 hover:bg-ctp-lavender/20 px-1.5 py-0.5 text-[9.5px] font-medium text-ctp-lavender cursor-pointer"
												title={`Inspect predecessor run ${card.run.parent_run_id}`}
											>
												← Predecessor
											</button>
										{/if}
										{#if cardChildren.length > 0}
											<button
												type="button"
												onclick={() => openTaskDrawer(cardChildren[0].id)}
												class="inline-flex items-center rounded border border-ctp-sapphire/40 bg-ctp-sapphire/12 hover:bg-ctp-sapphire/20 px-1.5 py-0.5 text-[9.5px] font-medium text-ctp-sapphire cursor-pointer"
												title={`Inspect follow-up run ${cardChildren[0].id}`}
											>
												→ {cardChildren.length} follow-up{cardChildren.length === 1 ? '' : 's'}
											</button>
										{/if}
									</div>
								{/if}

								{#if card.subCards.length > 1}
									{@const cardIsTerminal =
										card.run.status === 'completed' ||
										card.run.status === 'failed' ||
										card.run.status === 'cancelled'}
									{@const subtasksVisible = shouldShowSubtasksForRun({
										runId: card.run.id,
										subCardCount: card.subCards.length,
										mode: subtaskMode,
										selectedRunId: activeDrawerRunId,
										manuallyExpandedRunIds,
										manuallyCollapsedRunIds,
										isTerminalRun: cardIsTerminal
									})}
									<div class="flex items-center justify-between gap-1 pt-0.5">
										<button
											type="button"
											onclick={() => toggleStorySubtasks(card.run.id, subtasksVisible)}
											aria-expanded={subtasksVisible}
											class="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-[9.5px] transition cursor-pointer {subtasksVisible
												? 'border-ctp-teal/60 bg-ctp-teal/15 text-ctp-teal font-semibold'
												: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1 hover:text-ctp-text'}"
											title="Show or hide this Story's Change sub-cards across their individual columns"
										>
											<span>
												{card.mergedChangeCount}/{card.subCards.length} subtasks
											</span>
											<span>{subtasksVisible ? '▴' : '▾'}</span>
										</button>
									</div>
								{/if}

								<div class="flex flex-wrap items-center justify-between gap-1 pt-1 border-t border-ctp-surface0">
									<button
										type="button"
										onclick={() => openTaskDrawer(card.run.id)}
										class="text-[11px] text-ctp-lavender hover:underline font-medium cursor-pointer"
									>
										Details →
									</button>
									<div class="flex flex-wrap items-center gap-1.5">
										{#if (card.run.status === 'completed' || card.run.status === 'failed' || card.run.status === 'cancelled') && missionStore.canMutate}
											<button
												type="button"
												disabled={archivingRunIds.has(card.run.id)}
												onclick={() => void archiveRun(card.run.id)}
												class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-1.5 py-0.5 text-[10px] text-ctp-subtext1 hover:text-ctp-text disabled:opacity-40 cursor-pointer"
												title="Archive this finished run from the Board"
											>
												Archive
											</button>
											<button
												type="button"
												onclick={() => openResubmitModal(card.run.id)}
												class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/20 px-1.5 py-0.5 text-[10px] font-medium text-ctp-lavender cursor-pointer"
												title="Resubmit as a new linked follow-up run"
											>
												Resubmit
											</button>
										{/if}
										<a
											href="/runs/{card.run.id}"
											class="text-[10px] text-ctp-subtext0 hover:text-ctp-text hover:underline"
											title="Open full task view"
										>
											Full →
										</a>
										{#if card.latestAttempt?.mux_handle && isLiveAttemptStatus(card.latestAttempt.status) && missionStore.canFocusRex}
											<button
												type="button"
												onclick={() => void missionStore.focusRex(card.latestAttempt!.id)}
												class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-1.5 py-0.5 text-[10px] font-mono text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
												title="Switch connected Rex client directly to this agent pane"
											>
												Rex ↗
											</button>
										{/if}
									</div>
								</div>
							</div>
						{/each}

						<!-- Phase C2 (Item #7 / fb-59f4c4b2) + Phase D3 (#17): Slanted / chamfered Change sub-cards with subtask-level Rex ↗ -->
						{#each subCards as sub (sub.change.id)}
							{@const isParentSelected = activeDrawerRunId === sub.parentRunId}
							{@const liveSubAttempt =
								sub.latestAttempt && getAttemptTerminalState(sub.latestAttempt) === 'live'
									? sub.latestAttempt
									: null}
							<div
								style="clip-path: polygon(10px 0, 100% 0, 100% calc(100% - 10px), calc(100% - 10px) 100%, 0 100%, 0 10px);"
								class="w-full text-left border-l-[3px] border border-ctp-surface1/90 px-2.5 py-2 space-y-1 transition {sub.hasConflict || sub.change.status === 'needs_intervention'
									? 'border-l-ctp-red bg-ctp-red/8 hover:bg-ctp-red/14'
									: sub.change.status === 'merged'
										? 'border-l-ctp-green bg-ctp-green/8 hover:bg-ctp-green/14'
										: sub.isQueued
											? 'border-l-ctp-overlay1 bg-ctp-base/60 hover:bg-ctp-base/90 opacity-85'
											: isParentSelected
												? 'border-l-ctp-teal bg-ctp-teal/12 hover:bg-ctp-teal/18'
												: 'border-l-ctp-teal/70 bg-ctp-base/80 hover:bg-ctp-base'}"
							>
								<button
									type="button"
									onclick={() => openTaskDrawer(sub.parentRunId)}
									class="w-full text-left space-y-1 cursor-pointer"
								>
									<div class="flex items-center justify-between gap-1 text-[9.5px] font-mono text-ctp-overlay1">
										<span class="truncate">↳ {sub.parentRunTitle}</span>
										<span class="shrink-0 text-ctp-teal font-semibold">
											{sub.index}/{sub.totalChanges}
										</span>
									</div>
									<div class="text-[11px] font-semibold text-ctp-text leading-snug line-clamp-2">
										{sub.change.title}
									</div>
								</button>
								<div class="flex flex-wrap items-center justify-between gap-1 text-[10px]">
									<span class="font-mono text-ctp-subtext0 truncate">{sub.stageLabel}</span>
									<div class="flex items-center gap-1 shrink-0">
										{#if liveSubAttempt && missionStore.canFocusRex}
											<button
												type="button"
												onclick={(e) => {
													e.stopPropagation();
													void missionStore.focusRex(liveSubAttempt.id);
												}}
												title={`Focus Rex pane for ${sub.change.slug} (${liveSubAttempt.stage_id})`}
												class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/28 px-1.5 py-0.2 font-mono text-[9.5px] font-semibold text-ctp-lavender cursor-pointer"
											>
												Rex ↗
											</button>
										{/if}
										{#if sub.isQueued}
											<span class="rounded border border-ctp-surface2 bg-ctp-surface0 px-1 py-0.2 font-mono text-[9px] uppercase text-ctp-subtext0">
												queued
											</span>
										{/if}
										{#if sub.hasConflict}
											<span class="rounded border border-ctp-red/50 bg-ctp-red/15 px-1 py-0.2 font-mono text-[9px] uppercase text-ctp-status-red">
												Merge Conflict
											</span>
										{:else if sub.change.status === 'merged'}
											<span class="rounded border border-ctp-green/50 bg-ctp-green/15 px-1 py-0.2 font-mono text-[9px] uppercase text-ctp-status-green">
												merged
											</span>
										{/if}
										{#each sub.prs.filter((p) => p.pr_number !== null) as pr (pr.id)}
											<span class="font-mono text-[9.5px] text-ctp-blue">
												#{pr.pr_number}
											</span>
										{/each}
									</div>
								</div>
							</div>
						{/each}
					</div>
				{/each}
			</div>
		</section>
	{/each}
</div>

{#if activeDrawerRunId}
	<TaskSideDrawer
		runId={activeDrawerRunId}
		onClose={closeTaskDrawer}
		onSelectRun={openTaskDrawer}
		onResubmit={openResubmitModal}
	/>
{/if}

{#if readmeModalProject}
	<ProjectReadmeModal
		open={true}
		projectId={readmeModalProject.id}
		projectName={readmeModalProject.name}
		onClose={() => (readmeModalProject = null)}
	/>
{/if}

{#if testThisModalProject}
	<TestThisModal
		open={true}
		projectId={testThisModalProject.id}
		projectName={testThisModalProject.name}
		onClose={() => (testThisModalProject = null)}
	/>
{/if}
</div>

{#if startDialog}
	<StartOrResubmitRequirementModal
		parentRunId={startDialog.parentRunId}
		onClose={() => (startDialog = null)}
	/>
{/if}

{#if launchOpen}
	<div class="fixed inset-0 z-50 flex items-center justify-center bg-ctp-crust/80 backdrop-blur-xs p-4">
		<div class="w-full max-w-lg rounded-xl border border-ctp-surface1 bg-ctp-mantle shadow-2xl">
			<div class="px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between">
				<div>
					<h2 class="text-sm font-semibold text-ctp-text">Launch Live Pi Stage in Rex (M0)</h2>
					<p class="text-xs text-ctp-subtext0">
						Spawns always-interactive <code class="font-mono">pi</code> +
						<code class="font-mono">factory-bridge.ts</code> inside a background Rex window.
					</p>
				</div>
				<button
					type="button"
					onclick={() => (launchOpen = false)}
					class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			<form onsubmit={handleLaunch} class="p-5 space-y-3 text-xs">
				<div class="grid grid-cols-2 gap-3">
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Project Name (optional)</span>
						<input
							type="text"
							bind:value={projectName}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						/>
					</label>
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Stage</span>
						<select
							bind:value={stageId}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						>
							<option value="discover">discover</option>
							<option value="plan">plan</option>
							<option value="implement">implement</option>
							<option value="test">test</option>
							<option value="review">review</option>
							<option value="pr_deploy">pr_deploy</option>
						</select>
					</label>
				</div>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Local Repository Path (absolute)</span>
					<input
						type="text"
						bind:value={repoPath}
						placeholder="/path/to/repository"
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 font-mono text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Requirement Title</span>
					<input
						type="text"
						bind:value={reqTitle}
						placeholder="Review the repository structure"
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Initial Stage Prompt</span>
					<textarea
						bind:value={prompt}
						rows="4"
						placeholder="Describe the task and expected output..."
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					></textarea>
				</label>

				<div class="flex justify-end gap-2 pt-2">
					<button
						type="button"
						onclick={() => (launchOpen = false)}
						class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
					>
						Cancel
					</button>
					<button
						type="submit"
						disabled={launching}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-50 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						{launching ? 'Launching...' : 'Launch in Rex'}
					</button>
				</div>
			</form>
		</div>
	</div>
{/if}
