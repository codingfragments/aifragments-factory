<script lang="ts">
	import { onMount } from 'svelte';
	import { queuedWorkflowId } from '$lib/intake';
	import { missionStore } from '$lib/store.svelte';
	import { factoryApi } from '$lib/api';
	import WorkflowParamsPicker from '$lib/components/WorkflowParamsPicker.svelte';
	import WorkflowStepsDag from '$lib/components/WorkflowStepsDag.svelte';
	import { isWorkflowExecutableHarness, resolveQueuedStartHarnessId } from '$lib/harnesses';
	import type {
		EffectiveRepoDeliveryInfo,
		RepositoryDeliveryMode,
		Requirement,
		WorkflowParamValue
	} from '$lib/generated';
	import { getWorkflowDisplayMeta } from '$lib/hub';
	import { isPrPluginActiveInSnapshot } from '$lib/prs';
	import {
		previewCompiledWorkflow,
		resolveEffectiveRepoDeliveryFallback,
		resolveWorkflowParams
	} from '$lib/workflow-params';
	import { getWorkKindMeta, resolveWorkflowSelection } from '$lib/workflow-dag';
	function showModal(dialog: HTMLDialogElement) {
		dialog.showModal();
	}
	let {
		requirement,
		onClose,
		onStarted
	}: {
		requirement: Requirement;
		onClose: () => void;
		onStarted?: (id: string) => void;
	} = $props();
	onMount(() => openStartQueuedModal(requirement));
	let queuedHarnessOverrideId = $state<string>('');
	const queuedProjectDefaultHarness = $derived(
		missionStore.snapshot.projects.find((p) => p.id === startQueuedReq?.project_id)
			?.default_harness_id ?? null
	);
	const queuedEffectiveDefaultHarness = $derived(
		queuedProjectDefaultHarness || missionStore.snapshot.default_harness_id || 'pi-plain'
	);
	// Start Queued Requirement modal (Pass 1 P1 #3 & #4: preserves unresolved preferred_workflow_id & reactive catalog loading!)
	let startQueuedReq = $state<Requirement | null>(null);
	let queuedRepoIds = $state<string[]>([]);
	let queuedWorkflowOverrideId = $state<string | null>(null);
	let queuedWorkflowPresetId = $state<string | null>(null);
	let queuedWorkflowParamOverrides = $state<Record<string, WorkflowParamValue>>({});
	let startingQueuedModal = $state(false);
	let startQueuedError = $state<string | null>(null);
	let liveEffectiveDeliveryByRepo = $state<Record<string, EffectiveRepoDeliveryInfo>>({});
	const prPluginActive = $derived(isPrPluginActiveInSnapshot(missionStore.snapshot));

	const catalogReady = $derived(
		missionStore.staticMode ||
			(missionStore.connected && missionStore.workflowsLoaded && !missionStore.workflowsError)
	);
	const queuedProject = $derived(
		startQueuedReq
			? (missionStore.snapshot.projects.find((p) => p.id === startQueuedReq!.project_id) ?? null)
			: null
	);
	const queuedProjectRepos = $derived(
		startQueuedReq
			? missionStore.snapshot.repositories.filter(
					(r) => r.project_id === startQueuedReq!.project_id
				)
			: []
	);
	// Start with the same project default as one-click Start, not the work-kind suggestion.
	const inheritedId = $derived.by(() => {
		if (!catalogReady || !startQueuedReq || startQueuedReq.preferred_workflow_id?.trim())
			return null;
		const candidate = queuedWorkflowId(startQueuedReq, queuedProject?.workflow_id);
		return missionStore.workflows.some((w) => w.id === candidate) ? candidate : null;
	});
	const queuedSelection = $derived(
		startQueuedReq
			? resolveWorkflowSelection({
					explicitOverrideId: queuedWorkflowOverrideId ?? inheritedId,
					workKind: startQueuedReq.work_kind,
					storedPreferredId: startQueuedReq.preferred_workflow_id,
					projectDefaultId: queuedProject?.workflow_id ?? null,
					availableWorkflows: missionStore.workflows,
					catalogReady,
					allowLegacyV1: false
				})
			: null
	);
	const queuedWorkflowSpec = $derived(queuedSelection?.effectiveSpec ?? null);
	const queuedResolvedParams = $derived(
		queuedWorkflowSpec
			? resolveWorkflowParams(
					queuedWorkflowSpec,
					queuedProject?.workflow_param_defaults ?? {},
					startQueuedReq?.preferred_workflow_params ?? {},
					queuedWorkflowPresetId,
					queuedWorkflowParamOverrides
				)
			: {}
	);
	const queuedCompiledPreview = $derived(
		queuedWorkflowSpec ? previewCompiledWorkflow(queuedWorkflowSpec, queuedResolvedParams) : null
	);
	function openStartQueuedModal(req: Requirement) {
		startQueuedReq = req;
		const projRepos = missionStore.snapshot.repositories
			.filter((r) => r.project_id === req.project_id)
			.map((r) => r.id);
		queuedRepoIds = req.target_repo_ids.filter((id) => projRepos.includes(id));
		queuedWorkflowOverrideId = null;
		queuedWorkflowPresetId = null;
		queuedWorkflowParamOverrides = {};
		queuedHarnessOverrideId = req.preferred_harness_id ?? '';
		startQueuedError = null;
	}

	function toggleQueuedRepo(repoId: string) {
		queuedRepoIds = queuedRepoIds.includes(repoId)
			? queuedRepoIds.filter((id) => id !== repoId)
			: [...queuedRepoIds, repoId];
	}

	async function handleConfirmStartQueued(e: SubmitEvent) {
		e.preventDefault();
		if (startingQueuedModal || !startQueuedReq || !queuedSelection) return;
		if (!catalogReady) {
			startQueuedError =
				missionStore.workflowsError ?? 'Workflow catalog is still loading; please wait or retry.';
			return;
		}
		if (queuedSelection.unresolvedPreferredId && !queuedWorkflowOverrideId) {
			startQueuedError = `Preferred workflow "${queuedSelection.unresolvedPreferredId}" is not in the catalog. Select an explicit replacement workflow before starting.`;
			return;
		}
		if (queuedSelection.unresolvedProjectDefaultId && !queuedWorkflowOverrideId) {
			startQueuedError = `Project default workflow "${queuedSelection.unresolvedProjectDefaultId}" is not in the catalog. Select an explicit replacement workflow before starting.`;
			return;
		}
		if (queuedRepoIds.length === 0) {
			startQueuedError = 'Select at least one target repository before starting.';
			return;
		}
		if (!queuedSelection.effectiveId || !queuedWorkflowSpec) {
			startQueuedError = 'Select a valid workflow before starting.';
			return;
		}
		startingQueuedModal = true;
		startQueuedError = null;
		try {
			// Pass 1 P1 #3: When using the stored preference without override, pass `workflow_id: null` /
			// `workflow_yaml: null` so the daemon resolves the stored preferred workflow authoritatively.
			const useDaemonStoredPref = queuedSelection.usingStoredPreferredWithoutOverride;
			const runId = await missionStore.startQueuedRequirement(startQueuedReq.id, {
				target_repo_ids: queuedRepoIds,
				workflow_id: useDaemonStoredPref ? null : queuedSelection.effectiveId,
				workflow_yaml: useDaemonStoredPref ? null : JSON.stringify(queuedWorkflowSpec),
				workflow_preset: queuedWorkflowPresetId ?? undefined,
				workflow_params:
					Object.keys(queuedWorkflowParamOverrides).length > 0
						? queuedWorkflowParamOverrides
						: undefined,
				delivery_override: null,
				skip_enqueue: false,
				harness_id: resolveQueuedStartHarnessId(
					queuedHarnessOverrideId,
					startQueuedReq.preferred_harness_id,
					queuedEffectiveDefaultHarness
				)
			});
			onStarted?.(runId);
			onClose();
		} catch (err) {
			startQueuedError = err instanceof Error ? err.message : 'Failed to start queued requirement.';
		} finally {
			startingQueuedModal = false;
		}
	}

	let lastQueuedWfId = $state<string>('');
	$effect(() => {
		const id = queuedSelection?.effectiveId ?? '';
		if (id !== lastQueuedWfId) {
			lastQueuedWfId = id;
			queuedWorkflowPresetId = null;
			queuedWorkflowParamOverrides = {};
		}
	});
	$effect(() => {
		const pid = startQueuedReq?.project_id;
		const wfDelRaw = queuedCompiledPreview?.spec.delivery.delivery_mode;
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
</script>

{#if startQueuedReq && queuedSelection}
	{@const qKindMeta = getWorkKindMeta(startQueuedReq.work_kind)}
	{@const queuedCanSubmit =
		!startingQueuedModal &&
		catalogReady &&
		queuedRepoIds.length > 0 &&
		queuedRepoIds.every((id) => queuedProjectRepos.some((repo) => repo.id === id)) &&
		Boolean(queuedWorkflowSpec) &&
		!queuedCompiledPreview?.previewError &&
		!(queuedSelection.unresolvedPreferredId && !queuedWorkflowOverrideId) &&
		!(queuedSelection.unresolvedProjectDefaultId && !queuedWorkflowOverrideId)}
	<dialog
		use:showModal
		aria-label="Start queued requirement"
		oncancel={(e) => {
			e.preventDefault();
			if (!startingQueuedModal) onClose();
		}}
		class="m-auto w-full max-w-2xl bg-transparent text-ctp-text backdrop:bg-ctp-crust/80"
	>
		<div
			class="w-full max-w-2xl max-h-[92vh] overflow-y-auto rounded-xl border border-ctp-surface1 bg-ctp-mantle shadow-2xl"
		>
			<div class="px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between">
				<div class="space-y-1">
					<div class="flex flex-wrap items-center gap-2">
						<h2 class="text-sm font-semibold text-ctp-text">Start Queued Requirement</h2>
						<span
							class="rounded border px-1.5 py-0.5 font-mono text-[10px] uppercase {qKindMeta.badgeClass}"
						>
							{qKindMeta.label}
						</span>
					</div>
					<p class="text-xs text-ctp-subtext0 line-clamp-1">{startQueuedReq.title}</p>
				</div>
				<button
					type="button"
					disabled={startingQueuedModal}
					onclick={onClose}
					class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			<form onsubmit={handleConfirmStartQueued} class="p-5 space-y-3 text-xs">
				{#if startQueuedError}
					<div
						class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red"
					>
						{startQueuedError}
					</div>
				{/if}

				{#if !catalogReady}
					<div
						class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow flex items-center justify-between gap-2"
					>
						<span>
							{#if missionStore.workflowsError}
								Failed to load live Workflow v2 catalog: {missionStore.workflowsError}
							{:else}
								Loading live Workflow v2 catalog…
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

				{#if queuedSelection.unresolvedPreferredId && !queuedWorkflowOverrideId}
					<div
						class="rounded-md border border-ctp-yellow/55 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow"
					>
						Stored preferred workflow <code class="font-mono font-semibold"
							>{queuedSelection.unresolvedPreferredId}</code
						>
						is no longer available in the loaded catalog. Choose an explicit replacement workflow below
						before starting.
					</div>
				{:else if queuedSelection.unresolvedProjectDefaultId && !queuedWorkflowOverrideId}
					<div
						class="rounded-md border border-ctp-yellow/55 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow"
					>
						Project default workflow <code class="font-mono font-semibold"
							>{queuedSelection.unresolvedProjectDefaultId}</code
						>
						is no longer available in the loaded catalog. Choose an explicit replacement workflow below
						before starting.
					</div>
				{/if}

				{#if startQueuedReq.description}
					<p
						class="rounded-md border border-ctp-surface0 bg-ctp-base/70 px-3 py-2 text-[11px] text-ctp-subtext1 whitespace-pre-wrap max-h-28 overflow-y-auto"
					>
						{startQueuedReq.description}
					</p>
				{/if}

				<div class="space-y-2">
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Workflow</span>
						<select
							value={queuedSelection.effectiveId}
							onchange={(e) => {
								const val = (e.currentTarget as HTMLSelectElement).value;
								queuedWorkflowOverrideId = val || null;
							}}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						>
							{#if queuedSelection.unresolvedPreferredId && !queuedWorkflowOverrideId}
								<option value="">
									— Select replacement for unavailable "{queuedSelection.unresolvedPreferredId}" —
								</option>
							{:else if queuedSelection.unresolvedProjectDefaultId && !queuedWorkflowOverrideId}
								<option value="">
									— Select replacement for unavailable project default "{queuedSelection.unresolvedProjectDefaultId}"
									—
								</option>
							{/if}
							{#if queuedSelection.recommendedSpec}
								{@const recMeta = getWorkflowDisplayMeta(queuedSelection.recommendedSpec)}
								<optgroup
									label={queuedSelection.usingStoredPreferredWithoutOverride
										? 'Stored Preferred Workflow'
										: `Recommended for this ${qKindMeta.label}`}
								>
									<option value={queuedSelection.recommendedSpec.id}>
										★ {queuedSelection.recommendedSpec.id} — {recMeta.summary}
									</option>
								</optgroup>
							{/if}
							{#each queuedSelection.groupedWithoutRecommended as sec (sec.group)}
								<optgroup label={sec.title}>
									{#each sec.workflows as wf (wf.id)}
										{@const meta = getWorkflowDisplayMeta(wf)}
										<option value={wf.id}>
											{wf.id} ({wf.delivery.branch_strategy}) — {meta.summary}
										</option>
									{/each}
								</optgroup>
							{/each}
						</select>
					</label>

					{#if queuedWorkflowSpec && queuedCompiledPreview}
						<WorkflowParamsPicker
							workflow={queuedWorkflowSpec}
							values={queuedResolvedParams}
							activePresetId={queuedWorkflowPresetId}
							skippedStageIds={queuedCompiledPreview.skippedStageIds}
							onSelectPreset={(pid) => {
								queuedWorkflowPresetId = queuedWorkflowPresetId === pid ? null : pid;
								queuedWorkflowParamOverrides = {};
							}}
							onChangeParam={(k, v) => {
								queuedWorkflowParamOverrides = { ...queuedWorkflowParamOverrides, [k]: v };
							}}
						/>
						{#if queuedCompiledPreview.previewError}
							<div
								role="alert"
								class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red"
							>
								Invalid workflow parameter configuration: {queuedCompiledPreview.previewError}
							</div>
						{:else}
							<div class="rounded-lg border border-ctp-surface1 bg-ctp-base/90 p-3">
								<WorkflowStepsDag workflow={queuedCompiledPreview.spec} compact={true} />
							</div>
						{/if}
					{/if}
				</div>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0"
						>Target Harness (pins this Run; defaults to Project / Factory Default)</span
					>
					<select
						bind:value={queuedHarnessOverrideId}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
					>
						<option value="">
							Default ({queuedEffectiveDefaultHarness}{queuedProjectDefaultHarness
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

				<div class="space-y-1.5">
					<span class="text-ctp-subtext0 block">Target Repositories (1..N isolated worktrees)</span>
					<div class="grid sm:grid-cols-2 gap-1.5">
						{#each queuedProjectRepos as repo (repo.id)}
							{@const checked = queuedRepoIds.includes(repo.id)}
							{@const delLabel = effectiveDeliveryLabelForRepo(
								repo,
								queuedCompiledPreview?.spec.delivery.delivery_mode
							)}
							<button
								type="button"
								onclick={() => toggleQueuedRepo(repo.id)}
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

				<div class="flex justify-end gap-2 pt-2">
					<button
						type="button"
						disabled={startingQueuedModal}
						onclick={onClose}
						class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
					>
						Cancel
					</button>
					<button
						type="submit"
						disabled={!queuedCanSubmit}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-40 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						{startingQueuedModal ? 'Starting Pipeline…' : 'Start Pipeline'}
					</button>
				</div>
			</form>
		</div>
	</dialog>
{/if}
