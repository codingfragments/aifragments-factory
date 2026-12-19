<script lang="ts">
	import { goto } from '$app/navigation';
	import { factoryApi } from '$lib/api';
	import {
		buildProjectSwimlanes,
		formatRunStatus,
		formatStageKind,
		KANBAN_COLUMNS,
		stageKindBadgeClasses,
		statusBadgeClasses
	} from '$lib/board';
	import {
		getWorkflowDisplayMeta,
		LEGACY_V1_WORKFLOW_META,
		summarizeWorkflowStages
	} from '$lib/hub';
	import { missionStore } from '$lib/store.svelte';

	const swimlanes = $derived(buildProjectSwimlanes(missionStore.snapshot));

	let launchOpen = $state(false);
	let projectName = $state('aifragments-factory');
	let repoPath = $state('');
	let reqTitle = $state('');
	let stageId = $state('discover');
	let prompt = $state('');
	let launching = $state(false);

	// M1a/v2: Full Requirement launcher with Workflow v2 playbook selector
	let newReqOpen = $state(false);
	let selectedProjectId = $state('');
	let selectedRepoIds = $state<string[]>([]);
	let selectedWorkflowId = $state('feature-sdlc-v2');
	let newReqTitle = $state('');
	let newReqDescription = $state('');
	let newReqError = $state<string | null>(null);
	let startingReq = $state(false);
	let queueingReq = $state(false);
	let startingBacklogId = $state<string | null>(null);
	let backlogErrors = $state<Record<string, string>>({});

	function queuedBacklogForProject(projectId: string) {
		const startedReqIds = new Set(missionStore.snapshot.runs.map((r) => r.requirement_id));
		return missionStore.snapshot.requirements.filter(
			(r) => r.project_id === projectId && r.status === 'queued' && !startedReqIds.has(r.id)
		);
	}

	async function handleQueueRequirement() {
		newReqError = null;
		if (!selectedProjectId) {
			newReqError = 'Select a project before queueing a requirement.';
			return;
		}
		if (!newReqTitle.trim()) {
			newReqError = 'Enter a requirement title first.';
			return;
		}
		if (selectedWorkflowId === 'default-sdlc-v1') {
			newReqError =
				'Queue to Backlog requires a Workflow v2 playbook. Select a v2 workflow above, or use Start Pipeline for legacy v1.';
			return;
		}
		queueingReq = true;
		try {
			await factoryApi.createRequirement({
				project_id: selectedProjectId,
				title: newReqTitle.trim(),
				description: newReqDescription.trim(),
				target_repo_ids: selectedRepoIds,
				priority: 'normal',
				labels: [],
				preferred_workflow_id: selectedWorkflowId,
				external_ref: null,
				external_metadata_json: null
			});
			newReqOpen = false;
			newReqTitle = '';
			newReqDescription = '';
			await missionStore.refreshState();
		} catch (err) {
			newReqError = err instanceof Error ? err.message : 'Failed to queue requirement.';
		} finally {
			queueingReq = false;
		}
	}

	async function handleStartQueuedRequirement(requirementId: string) {
		startingBacklogId = requirementId;
		const nextErrors = { ...backlogErrors };
		delete nextErrors[requirementId];
		backlogErrors = nextErrors;
		try {
			const resp = await factoryApi.startQueuedRequirement(requirementId);
			await missionStore.refreshState();
			await goto(`/runs/${resp.run_id}`);
		} catch (err) {
			backlogErrors = {
				...backlogErrors,
				[requirementId]:
					err instanceof Error ? err.message : 'Failed to start queued requirement.'
			};
		} finally {
			startingBacklogId = null;
		}
	}

	const projectRepos = $derived(
		missionStore.snapshot.repositories.filter((r) => r.project_id === selectedProjectId)
	);
	const selectedWorkflowSpec = $derived(
		missionStore.workflows.find((w) => w.id === selectedWorkflowId)
	);
	const selectedWorkflowMeta = $derived(
		selectedWorkflowId === 'default-sdlc-v1'
			? LEGACY_V1_WORKFLOW_META
			: selectedWorkflowSpec
				? getWorkflowDisplayMeta(selectedWorkflowSpec)
				: null
	);
	const selectedWorkflowStages = $derived(
		selectedWorkflowSpec ? summarizeWorkflowStages(selectedWorkflowSpec) : null
	);
	// P1 #1: Require connected live session + fresh, error-free catalog load before submitting
	// any v2 playbook so disconnect/reconnect races can never send a stale specification!
	const selectedWorkflowReady = $derived(
		selectedWorkflowId === 'default-sdlc-v1' ||
			missionStore.staticMode ||
			(missionStore.connected &&
				missionStore.workflowsLoaded &&
				!missionStore.workflowsError &&
				Boolean(selectedWorkflowSpec && selectedWorkflowSpec.stages.length > 0))
	);

	function openNewRequirementModal() {
		const firstProj = missionStore.snapshot.projects[0];
		selectedProjectId = firstProj?.id ?? '';
		selectedRepoIds = missionStore.snapshot.repositories
			.filter((r) => r.project_id === selectedProjectId)
			.map((r) => r.id);
		newReqError = null;
		newReqOpen = true;
	}

	function selectProjectForReq(projectId: string) {
		selectedProjectId = projectId;
		selectedRepoIds = missionStore.snapshot.repositories
			.filter((r) => r.project_id === projectId)
			.map((r) => r.id);
	}

	function toggleRepoSelection(repoId: string) {
		selectedRepoIds = selectedRepoIds.includes(repoId)
			? selectedRepoIds.filter((id) => id !== repoId)
			: [...selectedRepoIds, repoId];
	}

	async function handleStartRequirement(e: SubmitEvent) {
		e.preventDefault();
		if (!selectedProjectId || selectedRepoIds.length === 0) return;
		if (!selectedWorkflowReady) {
			newReqError =
				missionStore.workflowsError ??
				`Workflow specification for "${selectedWorkflowId}" has not finished loading yet.`;
			return;
		}
		startingReq = true;
		newReqError = null;
		try {
			// Reserve `workflow_yaml: null` strictly for explicit `default-sdlc-v1` (or Static Demo Mode)!
			const workflowYaml =
				selectedWorkflowId === 'default-sdlc-v1'
					? null
					: selectedWorkflowSpec && selectedWorkflowSpec.stages.length > 0
						? JSON.stringify(selectedWorkflowSpec)
						: null;
			const runId = await missionStore.startRequirement({
				project_id: selectedProjectId,
				title: newReqTitle,
				description: newReqDescription,
				target_repo_ids: selectedRepoIds,
				workflow_yaml: workflowYaml
			});
			if (runId) {
				newReqOpen = false;
				newReqTitle = '';
				newReqDescription = '';
				await goto(`/runs/${runId}`);
			} else {
				newReqError =
					missionStore.notice?.detail ??
					missionStore.notice?.title ??
					'Failed to start 6-stage requirement pipeline.';
			}
		} finally {
			startingReq = false;
		}
	}

	async function handleLaunch(e: SubmitEvent) {
		e.preventDefault();
		launching = true;
		try {
			const runId = await missionStore.launchStage({
				project_name: projectName,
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

<div class="space-y-6">
	<div class="flex flex-wrap items-center justify-between gap-4">
		<div>
			<h1 class="text-lg font-semibold text-ctp-text">Parallel Swimlane Board</h1>
			<p class="text-xs text-ctp-subtext0">
				{missionStore.snapshot.projects.length} projects · {missionStore.snapshot.runs.length} runs ·
				{missionStore.snapshot.nodes.length} nodes
				{#if missionStore.staticMode || missionStore.snapshot.demo_mode}
					<span class="ml-1 text-ctp-lavender font-medium">(Demo Fixture Data)</span>
				{/if}
			</p>
		</div>

		<div class="flex items-center gap-2">
			<button
				type="button"
				onclick={() => (launchOpen = true)}
				class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-2 text-xs font-medium text-ctp-text transition cursor-pointer"
			>
				Quick Single Stage
			</button>
			<button
				type="button"
				onclick={openNewRequirementModal}
				class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text shadow transition cursor-pointer"
			>
				+ New Requirement (6-Stage DAG)
			</button>
		</div>
	</div>

	{#each swimlanes as lane (lane.project.id)}
		<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-hidden">
			<div
				class="px-4 py-2.5 border-b border-ctp-surface0 bg-ctp-base/70 flex items-center justify-between"
			>
				<div class="flex items-center gap-3">
					<h2 class="text-sm font-semibold text-ctp-text">{lane.project.name}</h2>
					<span class="text-[11px] font-mono text-ctp-overlay1">{lane.project.workflow_id}</span>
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
				class="grid grid-cols-1 md:grid-cols-4 xl:grid-cols-7 divide-y md:divide-y-0 md:divide-x divide-ctp-surface0"
			>
				{#each KANBAN_COLUMNS as col (col.id)}
					{@const cards = lane.byColumn[col.id] ?? []}
					{@const backlogItems = col.id === 'intake' ? queuedBacklogForProject(lane.project.id) : []}
					<div class="p-2.5 min-h-[140px] flex flex-col gap-2">
						<div class="flex items-center justify-between px-1">
							<span class="text-[11px] font-medium uppercase tracking-wider text-ctp-subtext0">
								{col.label}
							</span>
							{#if cards.length + backlogItems.length > 0}
								<span class="text-[10px] font-mono text-ctp-overlay1">
									{cards.length + backlogItems.length}
								</span>
							{/if}
						</div>

						{#each backlogItems as queued (queued.id)}
							<div
								class="rounded-lg border border-ctp-lavender/40 bg-ctp-base/80 p-2.5 space-y-2 transition"
							>
								<div class="text-xs font-medium text-ctp-text leading-snug line-clamp-2">
									{queued.title}
								</div>
								<div class="flex flex-wrap items-center gap-1 text-[10px]">
									<span
										class="rounded border border-ctp-lavender/40 bg-ctp-lavender/15 px-1.5 py-0.5 font-mono text-[9px] uppercase text-ctp-lavender"
									>
										queued
									</span>
									{#if queued.external_ref?.external_key}
										{#if queued.external_ref.external_url?.startsWith('https://')}
											<a
												href={queued.external_ref.external_url}
												target="_blank"
												rel="noopener noreferrer"
												class="font-mono text-ctp-blue hover:underline"
											>
												{queued.external_ref.external_key}
											</a>
										{:else}
											<span class="font-mono text-ctp-subtext0">
												{queued.external_ref.external_key}
											</span>
										{/if}
									{/if}
								</div>
								{#if backlogErrors[queued.id]}
									<div
										class="rounded border border-ctp-red/50 bg-ctp-red/15 px-2 py-1 text-[10px] text-ctp-status-red"
									>
										{backlogErrors[queued.id]}
									</div>
								{/if}
								{#if !missionStore.staticMode}
									<button
										type="button"
										disabled={startingBacklogId === queued.id}
										onclick={() => void handleStartQueuedRequirement(queued.id)}
										class="w-full rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-40 px-2 py-1 text-[11px] font-semibold text-ctp-action-primary-text cursor-pointer"
									>
										{startingBacklogId === queued.id ? 'Starting…' : 'Start Run'}
									</button>
								{/if}
							</div>
						{/each}

						{#each cards as card (card.run.id)}
							<div
								class="rounded-lg border p-2.5 space-y-2 transition {card.needsAttention
									? 'border-ctp-yellow/60 bg-ctp-base shadow-sm'
									: 'border-ctp-surface0 bg-ctp-base/70 hover:border-ctp-surface1'}"
							>
								<div class="flex items-start justify-between gap-1.5">
									<a
										href="/runs/{card.run.id}"
										class="text-xs font-medium text-ctp-text hover:text-ctp-lavender leading-snug line-clamp-2"
									>
										{card.requirement?.title ?? card.run.id}
									</a>
								</div>

								<!-- RFC-004 §3.2: Private per-card stage label + semantic column badge + semantic kind -->
								<div class="flex flex-wrap items-center gap-1 text-[10px]">
									<span class="font-mono text-ctp-subtext1 font-medium truncate max-w-[130px]">
										{card.stageLabel}
									</span>
									<span
										class="rounded border border-ctp-surface1 bg-ctp-mantle px-1 py-0.2 font-mono text-[9px] uppercase text-ctp-overlay1"
									>
										{card.columnId}
									</span>
									{#if card.stageKind && card.stageKind !== 'harness'}
										<span
											class="rounded border px-1 py-0.2 font-medium {stageKindBadgeClasses(
												card.stageKind
											)}"
										>
											{formatStageKind(card.stageKind)}
										</span>
									{/if}
								</div>

								<div class="flex flex-wrap items-center gap-1.5">
									<span
										class="inline-flex items-center rounded border px-1.5 py-0.5 text-[10px] font-medium {statusBadgeClasses(
											card.run.status
										)}"
									>
										{formatRunStatus(card.run.status)}
									</span>

									{#if card.activePlan && card.changes.length > 0}
										<span
											class="rounded bg-ctp-teal/15 border border-ctp-teal/40 px-1.5 py-0.5 text-[10px] font-mono text-ctp-teal"
										>
											Plan v{card.activePlan.version} · {card.mergedChangeCount}/{card.changes.length}
										</span>
									{:else if card.run.workspace.repos.length > 1}
										<span
											class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-[10px] font-mono text-ctp-subtext1"
										>
											{card.run.workspace.repos.length} repos
										</span>
									{/if}

									{#if card.hasConflict}
										<span
											class="rounded bg-ctp-red/18 border border-ctp-red/50 px-1.5 py-0.5 text-[10px] font-semibold text-ctp-status-red"
										>
											CONFLICT
										</span>
									{/if}

									{#each card.pendingGates as gate (gate.id)}
										<a
											href="/runs/{card.run.id}"
											class="rounded bg-ctp-yellow/18 border border-ctp-yellow/50 px-1.5 py-0.5 text-[10px] uppercase font-semibold text-ctp-status-yellow hover:bg-ctp-yellow/28"
										>
											{gate.gate_type === 'human_stage_decision' ? 'signoff' : gate.gate_type}
										</a>
									{/each}
								</div>

								<div class="flex items-center justify-between gap-1 pt-1 border-t border-ctp-surface0">
									<a
										href="/runs/{card.run.id}"
										class="text-[11px] text-ctp-blue hover:underline font-medium"
									>
										Inspect →
									</a>
									{#if card.latestAttempt?.mux_handle}
										<button
											type="button"
											onclick={() => void missionStore.focusRex(card.latestAttempt!.id)}
											class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-1.5 py-0.5 text-[10px] font-mono text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
											title="Switch connected Rex client directly to this agent pane"
										>
											Switch Rex ↗
										</button>
									{/if}
								</div>
							</div>
						{/each}
					</div>
				{/each}
			</div>
		</section>
	{/each}
</div>

{#if newReqOpen}
	<div class="fixed inset-0 z-50 flex items-center justify-center bg-ctp-crust/80 backdrop-blur-xs p-4">
		<div class="w-full max-w-xl max-h-[90vh] overflow-y-auto rounded-xl border border-ctp-surface1 bg-ctp-mantle shadow-2xl">
			<div class="px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between">
				<div>
					<h2 class="text-sm font-semibold text-ctp-text">Start New Requirement</h2>
					<p class="text-xs text-ctp-subtext0">
						Creates isolated git worktrees (<code class="font-mono">factory/&lt;slug&gt;</code>) and runs
						the selected Workflow v2 playbook across your target repositories.
					</p>
				</div>
				<button
					type="button"
					onclick={() => (newReqOpen = false)}
					class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			<form onsubmit={handleStartRequirement} class="p-5 space-y-3 text-xs">
				{#if newReqError}
					<div
						class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red"
					>
						{newReqError}
					</div>
				{/if}
				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Project</span>
					<select
						value={selectedProjectId}
						onchange={(e) => selectProjectForReq((e.currentTarget as HTMLSelectElement).value)}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					>
						{#each missionStore.snapshot.projects as proj (proj.id)}
							<option value={proj.id}>{proj.name} ({proj.slug})</option>
						{/each}
					</select>
				</label>

				<div class="space-y-2">
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Workflow Playbook</span>
						<select
							bind:value={selectedWorkflowId}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						>
							{#each missionStore.workflows as wf (wf.id)}
								{@const meta = getWorkflowDisplayMeta(wf)}
								<option value={wf.id}>
									{wf.id} ({wf.delivery.branch_strategy}) — {meta.summary}
								</option>
							{/each}
							<option value="default-sdlc-v1">
								default-sdlc-v1 — {LEGACY_V1_WORKFLOW_META.summary}
							</option>
						</select>
					</label>

					{#if selectedWorkflowMeta}
						<div class="rounded-lg border border-ctp-surface1 bg-ctp-base/90 p-3 space-y-2">
							<div class="flex flex-wrap items-center justify-between gap-2">
								<span class="font-mono text-[11px] font-semibold text-ctp-lavender">
									{selectedWorkflowId}
								</span>
								{#if selectedWorkflowSpec && selectedWorkflowStages}
									<div class="flex flex-wrap items-center gap-1.5 text-[10px] font-mono text-ctp-subtext0">
										<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5">
											{selectedWorkflowSpec.delivery.branch_strategy}
										</span>
										{#if selectedWorkflowStages.changeExecutionMode}
											<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5">
												{selectedWorkflowStages.changeExecutionMode}
											</span>
										{/if}
										<span>
											{selectedWorkflowStages.outerCount} outer · {selectedWorkflowStages.humanGateCount} gate{selectedWorkflowStages.humanGateCount === 1 ? '' : 's'}
										</span>
									</div>
								{/if}
							</div>
							<p class="text-[11px] text-ctp-text leading-snug">
								<span class="font-semibold text-ctp-subtext0">Summary:</span>
								{selectedWorkflowMeta.summary}
							</p>
							{#if selectedWorkflowMeta.bestUse}
								<p class="rounded-md border border-ctp-teal/35 bg-ctp-teal/10 px-2.5 py-1.5 text-[11px] text-ctp-text leading-snug">
									<span class="font-semibold text-ctp-teal">Best use:</span>
									{selectedWorkflowMeta.bestUse}
								</p>
							{/if}
						</div>
					{/if}
				</div>

				<div class="space-y-1.5">
					<span class="text-ctp-subtext0 block">Target Repositories (1..N isolated worktrees)</span>
					<div class="grid sm:grid-cols-2 gap-1.5">
						{#each projectRepos as repo (repo.id)}
							{@const checked = selectedRepoIds.includes(repo.id)}
							<button
								type="button"
								onclick={() => toggleRepoSelection(repo.id)}
								class="text-left rounded-md border px-2.5 py-2 transition cursor-pointer {checked
									? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
									: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
							>
								<div class="font-mono font-medium">{checked ? '☑' : '☐'} {repo.slug}</div>
								<div class="text-[10px] text-ctp-overlay1 truncate">{repo.local_path}</div>
							</button>
						{/each}
					</div>
				</div>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Requirement Title</span>
					<input
						type="text"
						bind:value={newReqTitle}
						placeholder="Add idempotency keys across API, SDK, and Web"
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Requirement Description</span>
					<textarea
						bind:value={newReqDescription}
						rows="4"
						placeholder="Describe scope, acceptance criteria, and any architectural constraints..."
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					></textarea>
				</label>

				{#if !selectedWorkflowReady}
					<div
						class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow flex items-center justify-between gap-2"
					>
						<span>
							{#if missionStore.workflowsError}
								Failed to load live Workflow v2 catalog: {missionStore.workflowsError}
							{:else}
								Loading live Workflow v2 specification for <code>{selectedWorkflowId}</code>…
							{/if}
						</span>
						<button
							type="button"
							onclick={() => void missionStore.loadWorkflowCatalog()}
							class="rounded border border-ctp-yellow/50 px-2 py-0.5 text-[11px] font-semibold hover:bg-ctp-yellow/20 cursor-pointer"
						>
							Retry
						</button>
					</div>
				{/if}

				{#if selectedWorkflowId === 'default-sdlc-v1'}
					<p class="text-[11px] text-ctp-subtext0">
						Queue to Backlog requires a Workflow v2 playbook (select a v2 workflow above, or click
						<strong>Start Pipeline</strong> for legacy <code>default-sdlc-v1</code>).
					</p>
				{/if}

				<div class="flex justify-end gap-2 pt-2">
					<button
						type="button"
						onclick={() => (newReqOpen = false)}
						class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
					>
						Cancel
					</button>
					<button
						type="button"
						disabled={queueingReq || startingReq || !newReqTitle.trim() || selectedWorkflowId === 'default-sdlc-v1'}
						onclick={() => void handleQueueRequirement()}
						class="rounded-md border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 disabled:opacity-40 px-3 py-1.5 font-medium text-ctp-lavender cursor-pointer"
					>
						{queueingReq ? 'Queueing...' : 'Queue to Backlog'}
					</button>
					<button
						type="submit"
						disabled={startingReq || queueingReq || selectedRepoIds.length === 0 || !selectedWorkflowReady}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-40 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						{startingReq ? 'Preparing Worktrees...' : 'Start Pipeline'}
					</button>
				</div>
			</form>
		</div>
	</div>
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
						<span class="text-ctp-subtext0">Project Name</span>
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
						placeholder="/Users/.../my-repo"
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 font-mono text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Requirement Title</span>
					<input
						type="text"
						bind:value={reqTitle}
						placeholder="Inspect workspace crates and propose M1a engine plan"
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Initial Stage Prompt</span>
					<textarea
						bind:value={prompt}
						rows="4"
						placeholder="Explore the repo, ask any clarifying questions with factory_ask, and emit discovery.md..."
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
