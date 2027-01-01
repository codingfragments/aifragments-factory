<script lang="ts">
	import { onMount } from 'svelte';
	import { missionStore } from '$lib/store.svelte';
	import { goto } from '$app/navigation';
	import { factoryApi } from '$lib/api';
	import WorkflowParamsPicker from '$lib/components/WorkflowParamsPicker.svelte';
	import WorkflowStepsDag from '$lib/components/WorkflowStepsDag.svelte';
	import { isWorkflowExecutableHarness } from '$lib/harnesses';
	import type {
		EffectiveRepoDeliveryInfo,
		RepositoryDeliveryMode,
		Requirement,
		RequirementWorkKind,
		WorkflowParamValue
	} from '$lib/generated';
	import {
		getWorkflowDisplayMeta,
		LEGACY_V1_WORKFLOW_META,
		summarizeWorkflowStages
	} from '$lib/hub';
	import { isPrPluginActiveInSnapshot } from '$lib/prs';
	import {
		previewCompiledWorkflow,
		resolveEffectiveRepoDeliveryFallback,
		resolveWorkflowParams
	} from '$lib/workflow-params';
	import {
		getWorkKindMeta,
		REQUIREMENT_WORK_KINDS,
		resolveWorkflowSelection
	} from '$lib/workflow-dag';
	let {
		parentRunId,
		requirement,
		onClose,
		onStarted
	}: {
		parentRunId?: string | null;
		requirement?: Requirement | null;
		onClose: () => void;
		onStarted?: (id: string) => void;
	} = $props();
	onMount(() => {
		if (parentRunId) return openResubmitModal(parentRunId);
		newReqOpen = true;
		if (!requirement) return;
		selectedProjectId = requirement.project_id;
		selectedWorkKind = requirement.work_kind;
		newReqTitle = requirement.title;
		newReqDescription = requirement.description;
		selectedHarnessOverrideId = requirement.preferred_harness_id ?? '';
		const valid = new Set(projectRepos.map((r) => r.id));
		selectedRepoIds = requirement.target_repo_ids.filter((id) => valid.has(id));
		resubmitMissingRepos = requirement.target_repo_ids.filter((id) => !valid.has(id));
		predecessorWorkflowId = requirement.preferred_workflow_id?.trim() || null;
	});
	function showModal(dialog: HTMLDialogElement) {
		dialog.showModal();
	}
	let newReqOpen = $state(false);
	let selectedProjectId = $state('');
	let selectedRepoIds = $state<string[]>([]);
	let selectedWorkKind = $state<RequirementWorkKind>('story');
	let chosenWorkflowId = $state<string | null>(null);
	let selectedHarnessOverrideId = $state<string>('');
	let selectedTargetNodeRef = $state<string>('');
	let newReqTitle = $state('');
	let resubmitParentRunId = $state<string | null>(null);
	let resubmitParentTitle = $state<string | null>(null);
	let resubmitNotes = $state('');
	let resubmitMissingRepos = $state<string[]>([]);
	const catalogReady = $derived(
		missionStore.staticMode ||
			(missionStore.connected && missionStore.workflowsLoaded && !missionStore.workflowsError)
	);
	let predecessorWorkflowId = $state<string | null>(null);
	const resubmitUnavailableWorkflowId = $derived(
		catalogReady &&
			predecessorWorkflowId &&
			predecessorWorkflowId !== 'default-sdlc-v1' &&
			!missionStore.workflows.some((w) => w.id === predecessorWorkflowId)
			? predecessorWorkflowId
			: null
	);
	const newWorkflowOverrideId = $derived(
		chosenWorkflowId ??
			(catalogReady && !resubmitUnavailableWorkflowId ? predecessorWorkflowId : null)
	);
	const resubmitNeedsWorkflowReplacement = $derived(
		resubmitUnavailableWorkflowId != null && !newWorkflowOverrideId
	);

	const newReqProjectDefaultHarness = $derived(
		missionStore.snapshot.projects.find((p) => p.id === selectedProjectId)?.default_harness_id ??
			null
	);
	const newReqEffectiveDefaultHarness = $derived(
		newReqProjectDefaultHarness || missionStore.snapshot.default_harness_id || 'pi-plain'
	);
	let newReqDescription = $state('');
	let newReqError = $state<string | null>(null);
	let startingReq = $state(false);
	let queueingReq = $state(false);
	let newWorkflowPresetId = $state<string | null>(null);
	let newWorkflowParamOverrides = $state<Record<string, WorkflowParamValue>>({});
	let liveEffectiveDeliveryByRepo = $state<Record<string, EffectiveRepoDeliveryInfo>>({});
	const prPluginActive = $derived(isPrPluginActiveInSnapshot(missionStore.snapshot));

	const selectedProject = $derived(
		missionStore.snapshot.projects.find((p) => p.id === selectedProjectId) ?? null
	);
	const newSelection = $derived(
		resolveWorkflowSelection({
			explicitOverrideId: newWorkflowOverrideId,
			workKind: selectedWorkKind,
			storedPreferredId: null,
			projectDefaultId: selectedProject?.workflow_id ?? null,
			availableWorkflows: missionStore.workflows,
			catalogReady,
			allowLegacyV1: true
		})
	);
	const selectedWorkflowId = $derived(newSelection.effectiveId);
	function selectWorkKind(kind: RequirementWorkKind) {
		selectedWorkKind = kind;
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
		if (!catalogReady || !selectedWorkflowSpec || selectedWorkflowSpec.stages.length === 0) {
			newReqError =
				missionStore.workflowsError ??
				'Workflow v2 catalog is still loading; wait for it to finish before queueing.';
			return;
		}
		queueingReq = true;
		try {
			await factoryApi.createRequirement({
				project_id: selectedProjectId,
				title: newReqTitle.trim(),
				description: newReqDescription.trim(),
				target_repo_ids: selectedRepoIds,
				work_kind: selectedWorkKind,
				priority: 'normal',
				labels: [],
				preferred_workflow_id: selectedWorkflowId,
				preferred_workflow_params:
					Object.keys(newResolvedParams).length > 0 ? newResolvedParams : undefined,
				preferred_harness_id: selectedHarnessOverrideId || undefined,
				external_ref: null,
				external_metadata_json: null
			});
			closeNewRequirementModal();
			newReqTitle = '';
			newReqDescription = '';
			newWorkflowPresetId = null;
			newWorkflowParamOverrides = {};
			await missionStore.refreshState();
		} catch (err) {
			newReqError = err instanceof Error ? err.message : 'Failed to queue requirement.';
		} finally {
			queueingReq = false;
		}
	}

	const projectRepos = $derived(
		missionStore.snapshot.repositories.filter((r) => r.project_id === selectedProjectId)
	);
	const selectedWorkflowSpec = $derived(newSelection.effectiveSpec);
	const newResolvedParams = $derived(
		selectedWorkflowSpec
			? resolveWorkflowParams(
					selectedWorkflowSpec,
					selectedProject?.workflow_param_defaults ?? {},
					requirement?.preferred_workflow_params ?? {},
					newWorkflowPresetId,
					newWorkflowParamOverrides
				)
			: {}
	);
	const newCompiledPreview = $derived(
		selectedWorkflowSpec ? previewCompiledWorkflow(selectedWorkflowSpec, newResolvedParams) : null
	);

	// P1 #15: Reset parameter overrides cleanly whenever the active workflow ID changes in EITHER modal!
	let lastNewWfId = $state<string>('');
	$effect(() => {
		const id = selectedWorkflowId;
		if (id !== lastNewWfId) {
			lastNewWfId = id;
			newWorkflowPresetId = null;
			newWorkflowParamOverrides = {};
		}
	});
	$effect(() => {
		const pid = selectedProjectId;
		const wfDelRaw = newCompiledPreview?.spec.delivery.delivery_mode;
		const wfDel = (wfDelRaw ?? 'auto') as RepositoryDeliveryMode;
		liveEffectiveDeliveryByRepo = {};
		if (!pid || missionStore.staticMode || !missionStore.connected) return;
		const ac = new AbortController();
		void factoryApi
			.getProjectEffectiveDelivery(pid, wfDel, undefined, ac.signal)
			.then((resp) => {
				if (ac.signal.aborted) return;
				const map: Record<string, EffectiveRepoDeliveryInfo> = {};
				for (const item of resp.repositories) map[item.repo_id] = item;
				liveEffectiveDeliveryByRepo = map;
			})
			.catch(() => {
				if (!ac.signal.aborted) {
					liveEffectiveDeliveryByRepo = {};
				}
			});
		return () => ac.abort();
	});

	function effectiveDeliveryLabelForRepo(
		repo: (typeof missionStore.snapshot.repositories)[number],
		wfDeliveryMode: RepositoryDeliveryMode | null | undefined
	): string {
		const live = liveEffectiveDeliveryByRepo[repo.id];
		const mode =
			live?.resolved_mode ??
			resolveEffectiveRepoDeliveryFallback(repo, wfDeliveryMode, prPluginActive);
		if (mode === 'local_merge') return 'local merge';
		if (mode === 'local_branch') return 'local branch';
		return 'remote PR';
	}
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
	const selectedWorkflowReady = $derived(
		newWorkflowOverrideId === 'default-sdlc-v1' ||
			(catalogReady &&
				Boolean(selectedWorkflowSpec && selectedWorkflowSpec.stages.length > 0) &&
				!newCompiledPreview?.previewError)
	);
	const canQueueRequirement = $derived(
		!queueingReq &&
			!!selectedProject &&
			!startingReq &&
			Boolean(newReqTitle.trim()) &&
			selectedWorkflowId !== 'default-sdlc-v1' &&
			catalogReady &&
			Boolean(selectedWorkflowSpec && selectedWorkflowSpec.stages.length > 0) &&
			!newCompiledPreview?.previewError
	);

	function closeNewRequirementModal() {
		onClose();
		newReqOpen = false;
		newWorkflowPresetId = null;
		newWorkflowParamOverrides = {};
		if (resubmitParentRunId) {
			newReqTitle = '';
			newReqDescription = '';
			resubmitParentRunId = null;
			resubmitParentTitle = null;
			resubmitNotes = '';
			resubmitMissingRepos = [];
			predecessorWorkflowId = null;
		}
		newReqError = null;
	}

	function openResubmitModal(parentRunId: string) {
		const parentRun = missionStore.snapshot.runs.find((r) => r.id === parentRunId);
		if (!parentRun) return onClose();
		const parentReq = missionStore.snapshot.requirements.find(
			(r) => r.id === parentRun.requirement_id
		);
		if (!parentReq) return onClose();
		const projId = parentReq.project_id;
		const projRepoIds = missionStore.snapshot.repositories
			.filter((r) => r.project_id === projId)
			.map((r) => r.id);
		const originalRepos =
			parentReq && parentReq.target_repo_ids.length > 0
				? parentReq.target_repo_ids
				: parentRun.workspace.repos.map((w) => w.repo_id);
		const preferredRepos = originalRepos.filter((id) => projRepoIds.includes(id));
		const missingRepos = originalRepos.filter((id) => !projRepoIds.includes(id));

		selectedProjectId = projId;
		// PR 3 P1 #5: NEVER silently broaden scope to all project repos if original targets are missing!
		selectedRepoIds = preferredRepos;
		resubmitMissingRepos = missingRepos;
		selectedWorkKind = parentReq?.work_kind ?? 'story';
		// PR 3 P1 #6: Surface unavailable custom/file-based predecessor workflows explicitly!
		predecessorWorkflowId = parentRun.workflow_id;
		selectedHarnessOverrideId = parentRun.harness_id || '';
		selectedTargetNodeRef = '';
		newReqTitle = parentReq?.title ?? parentRun.id;
		newReqDescription = parentReq?.description ?? '';
		resubmitParentRunId = parentRun.id;
		resubmitParentTitle = parentReq?.title ?? parentRun.id;
		resubmitNotes = '';
		newReqError = null;

		newReqOpen = true;
	}

	function selectProjectForReq(projectId: string) {
		selectedProjectId = projectId;
		newWorkflowPresetId = null;
		newWorkflowParamOverrides = {};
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
		if (startingReq || queueingReq || !selectedProjectId || selectedRepoIds.length === 0) return;
		if (resubmitUnavailableWorkflowId && !newWorkflowOverrideId) {
			newReqError = `Predecessor workflow "${resubmitUnavailableWorkflowId}" is not in the active workflow catalog. Select a replacement workflow above before resubmitting.`;
			return;
		}
		if (newSelection.unresolvedProjectDefaultId && !newWorkflowOverrideId) {
			newReqError = `Project default workflow "${newSelection.unresolvedProjectDefaultId}" is not in the catalog. Select an explicit replacement workflow before starting.`;
			return;
		}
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
			const chosenNodeId = selectedTargetNodeRef.startsWith('node:')
				? selectedTargetNodeRef.slice(5)
				: undefined;
			const chosenNodeGroupId = selectedTargetNodeRef.startsWith('group:')
				? selectedTargetNodeRef.slice(6)
				: undefined;
			const finalDescription =
				resubmitParentRunId && resubmitNotes.trim()
					? `${newReqDescription.trimEnd()}\n\n## Follow-up Notes (from ${resubmitParentRunId})\n${resubmitNotes.trim()}`
					: newReqDescription;
			const runId = await missionStore.startRequirement({
				project_id: selectedProjectId,
				title: newReqTitle,
				description: finalDescription,
				target_repo_ids: selectedRepoIds,
				work_kind: selectedWorkKind,
				workflow_yaml: workflowYaml,
				workflow_id: selectedWorkflowId,
				workflow_preset: newWorkflowPresetId ?? undefined,
				workflow_params:
					Object.keys(newWorkflowParamOverrides).length > 0 ? newWorkflowParamOverrides : undefined,
				harness_id: selectedHarnessOverrideId || undefined,
				node_id: chosenNodeId,
				node_group_id: chosenNodeGroupId,
				parent_run_id: resubmitParentRunId ?? undefined
			});
			if (runId) {
				closeNewRequirementModal();
				if (onStarted) onStarted(runId);
				else await goto(`/runs/${runId}`);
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
</script>

{#if newReqOpen}
	<dialog
		use:showModal
		aria-label="Start or resubmit requirement"
		oncancel={(e) => {
			e.preventDefault();
			if (!startingReq && !queueingReq) onClose();
		}}
		class="m-auto w-full max-w-2xl bg-transparent text-ctp-text backdrop:bg-ctp-crust/80"
	>
		<div
			class="w-full max-w-2xl max-h-[92vh] overflow-y-auto rounded-xl border border-ctp-surface1 bg-ctp-mantle shadow-2xl"
		>
			<div class="px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between">
				<div>
					<h2 class="text-sm font-semibold text-ctp-text">
						{resubmitParentRunId
							? 'Resubmit Task as Linked Follow-up'
							: requirement
								? 'Resubmit Requirement'
								: 'Start New Requirement'}
					</h2>
					<p class="text-xs text-ctp-subtext0">
						{#if resubmitParentRunId}
							Creates a new immutable Requirement + Run linked to predecessor
							<code class="font-mono text-ctp-lavender"
								>{resubmitParentTitle ?? resubmitParentRunId}</code
							>.
						{:else}
							Creates isolated git worktrees (<code class="font-mono">factory/&lt;slug&gt;</code>)
							and runs the selected Workflow v2 playbook across your target repositories.
						{/if}
					</p>
				</div>
				<button
					type="button"
					disabled={startingReq || queueingReq}
					onclick={closeNewRequirementModal}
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
				{#if resubmitUnavailableWorkflowId && !newWorkflowOverrideId}
					<div
						class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow"
					>
						Predecessor workflow <code class="font-mono">{resubmitUnavailableWorkflowId}</code> is not
						in the active workflow catalog. Select an explicit replacement workflow below before resubmitting.
					</div>
				{/if}
				{#if resubmitMissingRepos.length > 0}
					<div
						class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow"
					>
						Original repository target{resubmitMissingRepos.length === 1 ? '' : 's'} no longer registered
						in this project (<code class="font-mono">{resubmitMissingRepos.join(', ')}</code>).
						Confirm or select your replacement target repositories below.
					</div>
				{/if}
				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Project</span>
					<select
						value={selectedProjectId}
						disabled={resubmitParentRunId != null || !!requirement}
						onchange={(e) => selectProjectForReq((e.currentTarget as HTMLSelectElement).value)}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text disabled:opacity-60"
					>
						<option value="">Select a project</option>
						{#each missionStore.snapshot.projects as proj (proj.id)}
							<option value={proj.id}>{proj.name} ({proj.slug})</option>
						{/each}
					</select>
				</label>

				<div class="space-y-1.5">
					<span class="text-ctp-subtext0 block">Work Type</span>
					<div class="grid grid-cols-2 sm:grid-cols-4 gap-1.5">
						{#each REQUIREMENT_WORK_KINDS as wk (wk.kind)}
							{@const active = selectedWorkKind === wk.kind}
							<button
								type="button"
								aria-pressed={active}
								onclick={() => selectWorkKind(wk.kind)}
								class="text-left rounded-md border px-2.5 py-1.5 transition cursor-pointer {active
									? wk.badgeClass
									: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0 hover:border-ctp-surface2'}"
							>
								<div class="font-semibold text-[11px]">{wk.label}</div>
								<div class="text-[9.5px] opacity-85 truncate">{wk.shortHint}</div>
							</button>
						{/each}
					</div>
				</div>

				<div class="space-y-2">
					{#if newSelection.unresolvedProjectDefaultId && !newWorkflowOverrideId}
						<div
							class="rounded-md border border-ctp-yellow/55 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow"
						>
							Project default workflow <code class="font-mono font-semibold"
								>{newSelection.unresolvedProjectDefaultId}</code
							>
							is no longer available in the loaded catalog. Choose an explicit replacement workflow below
							before starting.
						</div>
					{/if}
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Workflow</span>
						<select
							value={resubmitNeedsWorkflowReplacement ? '' : selectedWorkflowId}
							onchange={(e) => {
								const val = (e.currentTarget as HTMLSelectElement).value;
								chosenWorkflowId = val || null;
							}}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						>
							{#if resubmitNeedsWorkflowReplacement || !selectedWorkflowId}
								<option value="">
									{#if resubmitNeedsWorkflowReplacement}
										— Select replacement for unavailable predecessor workflow "{resubmitUnavailableWorkflowId}"
										—
									{:else if newSelection.unresolvedProjectDefaultId && !newWorkflowOverrideId}
										— Select replacement for unavailable project default "{newSelection.unresolvedProjectDefaultId}"
										—
									{:else if missionStore.workflowsError}
										— Workflow catalog unavailable (retry below) —
									{:else}
										— Loading workflows… —
									{/if}
								</option>
							{/if}
							{#if newSelection.recommendedSpec}
								{@const recMeta = getWorkflowDisplayMeta(newSelection.recommendedSpec)}
								<optgroup label="Recommended for {getWorkKindMeta(selectedWorkKind).label}">
									<option value={newSelection.recommendedSpec.id}>
										★ {newSelection.recommendedSpec.id} — {recMeta.summary}
									</option>
								</optgroup>
							{/if}
							{#each newSelection.groupedWithoutRecommended as sec (sec.group)}
								<optgroup label={sec.title}>
									{#each sec.workflows as wf (wf.id)}
										{@const meta = getWorkflowDisplayMeta(wf)}
										<option value={wf.id}>
											{wf.id} ({wf.delivery.branch_strategy}) — {meta.summary}
										</option>
									{/each}
								</optgroup>
							{/each}
							<optgroup label="Legacy">
								<option value="default-sdlc-v1">
									default-sdlc-v1 — {LEGACY_V1_WORKFLOW_META.summary}
								</option>
							</optgroup>
						</select>
					</label>

					{#if selectedWorkflowMeta}
						<div class="rounded-lg border border-ctp-surface1 bg-ctp-base/90 p-3 space-y-2.5">
							<div class="flex flex-wrap items-center justify-between gap-2">
								<span class="font-mono text-[11px] font-semibold text-ctp-lavender">
									{selectedWorkflowId}
								</span>
								{#if selectedWorkflowSpec && selectedWorkflowStages}
									<div
										class="flex flex-wrap items-center gap-1.5 text-[10px] font-mono text-ctp-subtext0"
									>
										<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5">
											{selectedWorkflowSpec.delivery.branch_strategy === 'stacked'
												? 'stacked PRs'
												: 'rebase on main'}
										</span>
										{#if selectedWorkflowStages.changeExecutionMode}
											<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5">
												{selectedWorkflowStages.changeExecutionMode === 'dependency_dag'
													? 'parallel DAG'
													: 'sequential'}
											</span>
										{/if}
										<span>
											{selectedWorkflowStages.outerCount} outer · {selectedWorkflowStages.humanGateCount}
											gate{selectedWorkflowStages.humanGateCount === 1 ? '' : 's'}
										</span>
									</div>
								{/if}
							</div>
							<p class="text-[11px] text-ctp-text leading-snug">
								<span class="font-semibold text-ctp-subtext0">Summary:</span>
								{selectedWorkflowMeta.summary}
							</p>
							{#if selectedWorkflowMeta.bestUse}
								<p
									class="rounded-md border border-ctp-teal/35 bg-ctp-teal/10 px-2.5 py-1.5 text-[11px] text-ctp-text leading-snug"
								>
									<span class="font-semibold text-ctp-teal">Best use:</span>
									{selectedWorkflowMeta.bestUse}
								</p>
							{/if}
							{#if selectedWorkflowSpec && newCompiledPreview}
								<WorkflowParamsPicker
									workflow={selectedWorkflowSpec}
									values={newResolvedParams}
									activePresetId={newWorkflowPresetId}
									skippedStageIds={newCompiledPreview.skippedStageIds}
									onSelectPreset={(pid) => {
										newWorkflowPresetId = newWorkflowPresetId === pid ? null : pid;
										newWorkflowParamOverrides = {};
									}}
									onChangeParam={(k, v) => {
										newWorkflowParamOverrides = { ...newWorkflowParamOverrides, [k]: v };
									}}
								/>
								{#if newCompiledPreview.previewError}
									<div
										role="alert"
										class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red"
									>
										Invalid workflow parameter configuration: {newCompiledPreview.previewError}
									</div>
								{:else}
									<WorkflowStepsDag workflow={newCompiledPreview.spec} compact={true} />
								{/if}
							{/if}
						</div>
					{/if}
				</div>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0"
						>Target Harness (pins this Run; defaults to Project / Factory Default)</span
					>
					<select
						bind:value={selectedHarnessOverrideId}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
					>
						<option value="">
							Default ({newReqEffectiveDefaultHarness}{newReqProjectDefaultHarness
								? ' — project default'
								: ' — factory default'})
						</option>
						{#each missionStore.snapshot.harness_profiles ?? [] as hp (hp.id)}
							<option value={hp.id} disabled={!isWorkflowExecutableHarness(hp)}>
								{hp.name} ({hp.id} · {hp.kind}){isWorkflowExecutableHarness(hp)
									? ''
									: ' — Rex test only'}
							</option>
						{/each}
					</select>
				</label>

				{#if (missionStore.snapshot.node_groups ?? []).length > 0 || missionStore.snapshot.nodes.length > 1}
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0"
							>Target Node / Node Group (pins Run to one Node for its lifetime)</span
						>
						<select
							bind:value={selectedTargetNodeRef}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
						>
							<option value="">Default (active local node)</option>
							{#each missionStore.snapshot.node_groups ?? [] as ng (ng.id)}
								<option value={`group:${ng.id}`}>
									Group: {ng.name} ({ng.id} · {ng.node_ids.length} node(s))
								</option>
							{/each}
							{#each missionStore.snapshot.nodes as n (n.id)}
								<option value={`node:${n.id}`}>
									Node: {n.label} ({n.id} · {n.transport_kind})
								</option>
							{/each}
						</select>
					</label>
				{/if}

				<div class="space-y-1.5">
					<span class="text-ctp-subtext0 block">Target Repositories (1..N isolated worktrees)</span>
					<div class="grid sm:grid-cols-2 gap-1.5">
						{#each projectRepos as repo (repo.id)}
							{@const checked = selectedRepoIds.includes(repo.id)}
							{@const delLabel = effectiveDeliveryLabelForRepo(
								repo,
								newCompiledPreview?.spec.delivery.delivery_mode
							)}
							<button
								type="button"
								onclick={() => toggleRepoSelection(repo.id)}
								class="text-left rounded-md border px-2.5 py-2 transition cursor-pointer {checked
									? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
									: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
							>
								<div class="flex items-center justify-between gap-1 font-mono font-medium">
									<span>{checked ? '☑' : '☐'} {repo.slug}</span>
									<span class="rounded bg-ctp-mantle/80 px-1.5 py-0.2 text-[9px] text-ctp-sky">
										{delLabel}
									</span>
								</div>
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

				{#if resubmitParentRunId}
					<label class="space-y-1 block">
						<span class="text-ctp-lavender font-medium">
							Follow-up Notes (optional — appended to description)
						</span>
						<textarea
							bind:value={resubmitNotes}
							rows="2"
							placeholder="What should change or build on top of the previous run?"
							class="w-full rounded-md border border-ctp-lavender/40 bg-ctp-base px-3 py-2 text-ctp-text"
						></textarea>
					</label>
				{/if}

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
						disabled={startingReq || queueingReq}
						onclick={closeNewRequirementModal}
						class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
					>
						Cancel
					</button>
					{#if !resubmitParentRunId && !requirement && !missionStore.staticMode}
						<button
							type="button"
							disabled={!canQueueRequirement}
							onclick={() => void handleQueueRequirement()}
							class="rounded-md border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 disabled:opacity-40 px-3 py-1.5 font-medium text-ctp-lavender cursor-pointer"
						>
							{queueingReq ? 'Queueing...' : 'Queue to Backlog'}
						</button>
					{/if}
					<button
						type="submit"
						disabled={startingReq ||
							queueingReq ||
							selectedRepoIds.length === 0 ||
							!selectedWorkflowReady ||
							resubmitNeedsWorkflowReplacement}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-40 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						{startingReq
							? 'Preparing Worktrees...'
							: resubmitParentRunId
								? 'Resubmit & Start Pipeline'
								: 'Start Pipeline'}
					</button>
				</div>
			</form>
		</div>
	</dialog>
{/if}
