<script lang="ts">
	import { onMount } from 'svelte';
	import { missionStore } from '$lib/store.svelte';
	import { isWorkflowExecutableHarness } from '$lib/harnesses';
	import type { Requirement, RequirementPriority, RequirementWorkKind } from '$lib/generated';
	import {
		buildDirtyRequirementPatch,
		createRequirementEditBaseline,
		rustTrim,
		type RequirementEditDraft
	} from '$lib/requirement-edit';
	import { REQUIREMENT_WORK_KINDS } from '$lib/workflow-dag';
	let { requirement, onClose }: { requirement: Requirement; onClose: () => void } = $props();
	onMount(() => openEditQueuedModal(requirement, document.activeElement as HTMLElement));

	// Track 1B PR 2: Native modal <dialog> for Edit Queued Requirement on Intake cards
	// Captures an immutable baseline for dirty-only PATCHes, tracks monotonic session IDs to prevent
	// stale async saves from closing a newer dialog, and restores focus to the triggering button!
	let editQueuedReq = $state<Requirement | null>(null);
	let editBaseline = $state<RequirementEditDraft | null>(null);
	let editSessionId = $state(0);
	let editDialogEl: HTMLDialogElement | undefined = $state();
	let editTriggerEl: HTMLElement | null = null;
	let editReqTitle = $state('');
	let editReqDesc = $state('');
	let editReqKind = $state<RequirementWorkKind>('feature');
	let editReqPriority = $state<RequirementPriority>('normal');
	let editReqLabels = $state<string[]>([]);
	let editReqNewLabel = $state('');
	let editReqRepoIds = $state<string[]>([]);
	let editReqWorkflowId = $state('');
	let editReqHarnessId = $state('');
	let editReqSaving = $state(false);
	let editReqError = $state<string | null>(null);
	let editReqConfirmArchive = $state(false);

	const editReqProjectRepos = $derived(
		editQueuedReq
			? missionStore.snapshot.repositories.filter((r) => r.project_id === editQueuedReq!.project_id)
			: []
	);

	const editDirtyPreview = $derived.by(() => {
		if (!editBaseline) return null;
		return buildDirtyRequirementPatch(editBaseline, {
			title: editReqTitle,
			description: editReqDesc,
			work_kind: editReqKind,
			priority: editReqPriority,
			labels: editReqLabels,
			target_repo_ids: editReqRepoIds,
			preferred_workflow_id: editReqWorkflowId,
			preferred_harness_id: editReqHarnessId
		});
	});

	$effect(() => {
		const el = editDialogEl;
		if (!el) return;
		if (editQueuedReq && !el.open) {
			el.showModal();
		} else if (!editQueuedReq && el.open) {
			el.close();
		}
	});

	function openEditQueuedModal(req: Requirement, trigger?: HTMLElement | null) {
		if (editReqSaving) return;
		editSessionId += 1;
		editTriggerEl = trigger ?? null;
		const base = createRequirementEditBaseline(req);
		editBaseline = base;
		editQueuedReq = req;
		editReqTitle = base.title;
		editReqDesc = base.description;
		editReqKind = base.work_kind;
		editReqPriority = base.priority;
		editReqLabels = [...base.labels];
		editReqNewLabel = '';
		editReqRepoIds = [...base.target_repo_ids];
		editReqWorkflowId = base.preferred_workflow_id;
		editReqHarnessId = base.preferred_harness_id;
		editReqError = null;
		editReqConfirmArchive = false;
	}

	function closeEditQueuedModal(restoreFocus = true) {
		if (editReqSaving) return;
		editQueuedReq = null;
		onClose();
		editBaseline = null;
		editReqError = null;
		editReqConfirmArchive = false;
		const target = editTriggerEl;
		editTriggerEl = null;
		if (restoreFocus && target) {
			queueMicrotask(() => target.focus());
		}
	}

	// P1 #1: Queued requirements explicitly permit 0..N target repositories (`api.rs:284-286`).
	function toggleEditQueuedRepo(repoId: string) {
		if (editReqSaving) return;
		if (editReqRepoIds.includes(repoId)) {
			editReqRepoIds = editReqRepoIds.filter((id) => id !== repoId);
		} else {
			editReqRepoIds = [...editReqRepoIds, repoId];
		}
	}

	function addEditQueuedLabel() {
		if (editReqSaving) return;
		const trimmed = rustTrim(editReqNewLabel);
		if (!trimmed) return;
		if (!editReqLabels.includes(trimmed)) {
			editReqLabels = [...editReqLabels, trimmed];
		}
		editReqNewLabel = '';
		editReqError = null;
	}

	function removeEditQueuedLabel(label: string) {
		if (editReqSaving) return;
		editReqLabels = editReqLabels.filter((l) => l !== label);
		editReqError = null;
	}

	async function handleSaveEditQueued(ev: SubmitEvent) {
		ev.preventDefault();
		if (!editQueuedReq || !editBaseline || editReqSaving) return;
		const reqId = editQueuedReq.id;
		const session = editSessionId;
		const built = buildDirtyRequirementPatch(editBaseline, {
			title: editReqTitle,
			description: editReqDesc,
			work_kind: editReqKind,
			priority: editReqPriority,
			labels: editReqLabels,
			target_repo_ids: editReqRepoIds,
			preferred_workflow_id: editReqWorkflowId,
			preferred_harness_id: editReqHarnessId
		});
		if (!built.ok) {
			editReqError = built.error;
			return;
		}
		if (!built.hasChanges) {
			closeEditQueuedModal(true);
			return;
		}
		editReqSaving = true;
		editReqError = null;
		try {
			const res = await missionStore.updateRequirement(reqId, built.patch);
			if (session !== editSessionId) return;
			if (res.ok) {
				editReqSaving = false;
				closeEditQueuedModal(true);
			} else {
				editReqError = res.error;
			}
		} finally {
			if (session === editSessionId) {
				editReqSaving = false;
			}
		}
	}

	async function handleArchiveEditQueued() {
		if (!editQueuedReq || editReqSaving) return;
		const reqId = editQueuedReq.id;
		const session = editSessionId;
		editReqSaving = true;
		editReqError = null;
		try {
			const res = await missionStore.updateRequirement(reqId, { archive: true });
			if (session !== editSessionId) return;
			if (res.ok) {
				editReqSaving = false;
				closeEditQueuedModal(true);
			} else {
				editReqError = res.error;
			}
		} finally {
			if (session === editSessionId) {
				editReqSaving = false;
			}
		}
	}
</script>

<!-- Native Modal Dialog: Edit Queued Requirement (focus trap, Escape, focus restoration, dirty-only PATCH) -->
<dialog
	bind:this={editDialogEl}
	oncancel={(ev) => {
		ev.preventDefault();
		if (!editReqSaving) closeEditQueuedModal(true);
	}}
	onclick={(ev) => {
		if (ev.target === editDialogEl && !editReqSaving) closeEditQueuedModal(true);
	}}
	aria-label="Edit Queued Requirement"
	class="m-auto w-[min(94vw,672px)] max-h-[92vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-ctp-crust/80 backdrop:backdrop-blur-xs open:flex open:flex-col"
>
	{#if editQueuedReq}
		<div
			class="shrink-0 px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between gap-2"
		>
			<div>
				<h2 class="text-sm font-semibold text-ctp-text">Edit Queued Requirement</h2>
				<p class="font-mono text-[10px] text-ctp-overlay1">{editQueuedReq.id}</p>
			</div>
			<button
				type="button"
				disabled={editReqSaving}
				onclick={() => closeEditQueuedModal(true)}
				aria-label="Close edit queued requirement modal"
				class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer disabled:opacity-40"
			>
				✕
			</button>
		</div>

		<form onsubmit={handleSaveEditQueued} class="flex-1 overflow-y-auto p-5 space-y-3 text-xs">
			{#if editReqError}
				<div
					role="alert"
					class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red"
				>
					{editReqError}
				</div>
			{/if}

			<fieldset disabled={editReqSaving} class="space-y-3 disabled:opacity-70">
				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Title</span>
					<input
						type="text"
						bind:value={editReqTitle}
						required
						maxlength="300"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Description (Markdown)</span>
					<textarea
						bind:value={editReqDesc}
						rows="4"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					></textarea>
				</label>

				<div class="grid sm:grid-cols-2 gap-3">
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Work Kind</span>
						<select
							bind:value={editReqKind}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 text-ctp-text"
						>
							{#each REQUIREMENT_WORK_KINDS as wk (wk.kind)}
								<option value={wk.kind}>{wk.label}</option>
							{/each}
						</select>
					</label>

					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Priority</span>
						<select
							bind:value={editReqPriority}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 text-ctp-text"
						>
							<option value="urgent">Urgent</option>
							<option value="high">High</option>
							<option value="normal">Normal</option>
							<option value="low">Low</option>
						</select>
					</label>
				</div>

				<!-- Lossless Chip Label Editor (preserves comma-containing labels verbatim!) -->
				<div class="space-y-1.5">
					<span class="text-ctp-subtext0 block">Labels ({editReqLabels.length}/32)</span>
					{#if editReqLabels.length > 0}
						<div class="flex flex-wrap gap-1.5">
							{#each editReqLabels as lbl (lbl)}
								<span
									class="inline-flex items-center gap-1 rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-[11px] text-ctp-text"
								>
									<span>{lbl}</span>
									<button
										type="button"
										onclick={() => removeEditQueuedLabel(lbl)}
										aria-label={`Remove label ${lbl}`}
										class="text-ctp-overlay1 hover:text-ctp-red cursor-pointer"
									>
										×
									</button>
								</span>
							{/each}
						</div>
					{/if}
					<div class="flex gap-1.5">
						<input
							type="text"
							bind:value={editReqNewLabel}
							maxlength="64"
							placeholder="Add a label (commas allowed)…"
							onkeydown={(ev) => {
								if (ev.key === 'Enter') {
									ev.preventDefault();
									addEditQueuedLabel();
								}
							}}
							class="flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text placeholder:text-ctp-overlay0"
						/>
						<button
							type="button"
							disabled={!rustTrim(editReqNewLabel) || editReqLabels.length >= 32}
							onclick={addEditQueuedLabel}
							class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1.5 text-ctp-text cursor-pointer disabled:opacity-45"
						>
							+ Add
						</button>
					</div>
				</div>

				<div class="grid sm:grid-cols-2 gap-3">
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Preferred Workflow (optional)</span>
						<select
							bind:value={editReqWorkflowId}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 font-mono text-xs text-ctp-text"
						>
							<option value="">(Project / work-kind default)</option>
							{#each missionStore.workflows as wf (wf.id)}
								<option value={wf.id}>{wf.id}</option>
							{/each}
						</select>
					</label>

					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Preferred Harness (optional)</span>
						<select
							bind:value={editReqHarnessId}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 font-mono text-xs text-ctp-text"
						>
							<option value="">(Project / Factory default)</option>
							{#each missionStore.snapshot.harness_profiles ?? [] as hp (hp.id)}
								<option value={hp.id} disabled={!isWorkflowExecutableHarness(hp)}>
									{hp.name} ({hp.id})
								</option>
							{/each}
						</select>
					</label>
				</div>

				{#if editReqProjectRepos.length > 0}
					<div class="space-y-1.5">
						<div class="flex items-center justify-between gap-2">
							<span class="text-ctp-subtext0">
								Target Repositories (0..N while queued; required at pipeline start)
							</span>
							{#if editReqRepoIds.length > 0}
								<button
									type="button"
									onclick={() => (editReqRepoIds = [])}
									class="text-[10.5px] text-ctp-subtext0 hover:text-ctp-text underline cursor-pointer"
								>
									Clear all
								</button>
							{/if}
						</div>
						<div class="grid sm:grid-cols-2 gap-1.5">
							{#each editReqProjectRepos as repo (repo.id)}
								{@const checked = editReqRepoIds.includes(repo.id)}
								<button
									type="button"
									aria-pressed={checked}
									onclick={() => toggleEditQueuedRepo(repo.id)}
									class="text-left rounded-md border px-2.5 py-1.5 transition cursor-pointer {checked
										? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
										: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
								>
									<div class="font-mono font-medium">{checked ? '☑' : '☐'} {repo.slug}</div>
									<div class="text-[10px] text-ctp-overlay1 truncate">{repo.local_path}</div>
								</button>
							{/each}
						</div>
					</div>
				{/if}
			</fieldset>

			<div
				class="flex flex-wrap items-center justify-between gap-2 pt-3 border-t border-ctp-surface0"
			>
				<div>
					{#if editReqConfirmArchive}
						<div class="flex items-center gap-1.5">
							<button
								type="button"
								disabled={editReqSaving}
								onclick={() => void handleArchiveEditQueued()}
								class="rounded bg-ctp-red/85 hover:bg-ctp-red px-2.5 py-1 text-[11px] font-semibold text-ctp-crust cursor-pointer disabled:opacity-50"
							>
								{editReqSaving ? 'Archiving…' : 'Confirm Archive'}
							</button>
							<button
								type="button"
								disabled={editReqSaving}
								onclick={() => (editReqConfirmArchive = false)}
								class="rounded border border-ctp-surface1 px-2 py-1 text-[11px] text-ctp-subtext1 cursor-pointer disabled:opacity-45"
							>
								Cancel
							</button>
						</div>
					{:else}
						<button
							type="button"
							disabled={editReqSaving}
							onclick={() => (editReqConfirmArchive = true)}
							class="rounded border border-ctp-red/45 bg-ctp-red/10 hover:bg-ctp-red/20 px-2.5 py-1 text-[11px] text-ctp-status-red cursor-pointer disabled:opacity-45"
						>
							Archive Queued
						</button>
					{/if}
				</div>
				<div class="flex items-center gap-2">
					<button
						type="button"
						disabled={editReqSaving}
						onclick={() => closeEditQueuedModal(true)}
						class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer disabled:opacity-45"
					>
						Cancel
					</button>
					<button
						type="submit"
						disabled={editReqSaving ||
							Boolean(editDirtyPreview?.ok && !editDirtyPreview.hasChanges)}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-45 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						{editReqSaving ? 'Saving…' : 'Save Changes'}
					</button>
				</div>
			</div>
		</form>
	{/if}
</dialog>
