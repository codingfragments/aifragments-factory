<script lang="ts">
	import { factoryApi } from '$lib/api';
	import type { Repository, Requirement, Run, StageAttempt } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';
	import { parseStructuredData, type ParsedStructuredData } from '$lib/structured-data';
	import MarkdownView from './MarkdownView.svelte';

	interface Props {
		open: boolean;
		run: Run;
		requirement: Requirement | undefined;
		repositories: Repository[];
		firstAttempt: StageAttempt | undefined;
		onInspectStructured?: (title: string, data: ParsedStructuredData) => void;
		onClose: () => void;
	}

	let {
		open,
		run,
		requirement,
		repositories,
		firstAttempt,
		onInspectStructured,
		onClose
	}: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();
	let copiedPrompt = $state(false);
	let step1PromptText = $state<string | null>(null);
	let loadingStep1 = $state(false);
	let loadedStep1AttemptId = $state<string | null>(null);
	let reqSeq = 0;

	const repoById = $derived(new Map(repositories.map((r) => [r.id, r])));
	const targetRepoIds = $derived(
		requirement?.target_repo_ids?.length
			? requirement.target_repo_ids
			: (run.workspace.repos ?? []).map((r) => r.repo_id)
	);
	const paramEntries = $derived(Object.entries(run.workflow_params ?? {}));
	const pinnedDeliveryEntries = $derived(Object.entries(run.pinned_delivery_modes ?? {}));

	$effect(() => {
		const el = dialogEl;
		if (!el) return;
		if (open && !el.open) {
			el.showModal();
		} else if (!open && el.open) {
			el.close();
		}
	});

	$effect(() => {
		const targetId = firstAttempt?.id ?? null;
		if (targetId !== loadedStep1AttemptId) {
			step1PromptText = null;
			loadedStep1AttemptId = null;
		}
	});

	// Load Step 1's actual rendered stage prompt from its transcript `input` entry on demand
	$effect(() => {
		if (!open || !firstAttempt || missionStore.staticMode) return;
		const targetId = firstAttempt.id;
		if (loadedStep1AttemptId === targetId) return;
		const mySeq = ++reqSeq;
		loadingStep1 = true;
		void factoryApi
			.getStageSessionTranscript(targetId)
			.then((res) => {
				if (mySeq !== reqSeq || firstAttempt?.id !== targetId) return;
				const firstInput = res.entries.find((e) => e.kind === 'input');
				step1PromptText = firstInput?.body ?? null;
				loadedStep1AttemptId = targetId;
			})
			.catch(() => {
				if (mySeq !== reqSeq) return;
				step1PromptText = null;
			})
			.finally(() => {
				if (mySeq === reqSeq) loadingStep1 = false;
			});
	});

	function handleCancel(ev: Event) {
		ev.preventDefault();
		onClose();
	}

	function handleBackdropClick(ev: MouseEvent) {
		if (ev.target === dialogEl) {
			onClose();
		}
	}

	async function copyBasePrompt() {
		const text = requirement
			? `${requirement.title}\n\n${requirement.description}`
			: run.id;
		try {
			await navigator.clipboard.writeText(text);
			copiedPrompt = true;
			setTimeout(() => {
				copiedPrompt = false;
			}, 1600);
		} catch {
			// clipboard unavailable
		}
	}

	function inspectWorkflowYaml() {
		const parsed = parseStructuredData(run.workflow_yaml, 'yaml');
		if (parsed && onInspectStructured) {
			onInspectStructured(`Workflow · ${run.workflow_id}`, parsed);
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	oncancel={handleCancel}
	onclick={handleBackdropClick}
	aria-label="Initial prompt and run context"
	class="m-auto w-[min(96vw,960px)] max-h-[86vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-ctp-crust/75 backdrop:backdrop-blur-[1px] open:flex open:flex-col overflow-hidden"
>
	<header class="shrink-0 flex items-center justify-between gap-3 border-b border-ctp-surface0 px-4 py-3">
		<div class="min-w-0">
			<h2 class="text-sm font-semibold text-ctp-text truncate">
				Initial Prompt &amp; Step 1 Context
			</h2>
			<p class="text-[11px] font-mono text-ctp-subtext0 truncate">
				{run.id} · workflow: {run.workflow_id} · harness: {run.harness_id}
			</p>
		</div>
		<div class="flex items-center gap-1.5">
			{#if onInspectStructured}
				<button
					type="button"
					onclick={inspectWorkflowYaml}
					class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-lavender cursor-pointer"
				>
					Inspect workflow.yaml ⤢
				</button>
			{/if}
			<button
				type="button"
				onclick={onClose}
				aria-label="Close initial prompt modal"
				class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-xs text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
			>
				✕
			</button>
		</div>
	</header>

	<div class="min-h-0 flex-1 overflow-y-auto p-4 space-y-4 text-xs">
		<!-- 1. Base Initial Requirement Prompt -->
		<section class="rounded-lg border border-ctp-sky/40 bg-ctp-base p-3.5 space-y-2">
			<div class="flex items-center justify-between gap-2">
				<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-sky">
					Base Initial Prompt (Requirement)
				</h3>
				<button
					type="button"
					onclick={() => void copyBasePrompt()}
					class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2 py-0.5 text-[10.5px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
				>
					{copiedPrompt ? '✓ Copied' : 'Copy prompt'}
				</button>
			</div>
			{#if requirement}
				<div class="text-sm font-semibold text-ctp-text">{requirement.title}</div>
				{#if requirement.description}
					<div class="rounded-md border border-ctp-surface0 bg-ctp-mantle/80 p-3">
						<MarkdownView content={requirement.description} compact allowPopup={false} />
					</div>
				{:else}
					<p class="italic text-ctp-overlay1">No extended description provided.</p>
				{/if}
			{:else}
				<p class="italic text-ctp-overlay1">Requirement metadata unavailable.</p>
			{/if}
		</section>

		<!-- 2. Pinned Workflow Parameters & Target Repositories -->
		<section class="grid sm:grid-cols-2 gap-3">
			<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2">
				<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
					Target Repositories &amp; Pinned Delivery
				</h3>
				{#if targetRepoIds.length === 0}
					<p class="text-[11px] italic text-ctp-overlay1">No target repositories pinned.</p>
				{:else}
					<ul class="space-y-1">
						{#each targetRepoIds as rid (rid)}
							{@const repo = repoById.get(rid)}
							{@const mode = pinnedDeliveryEntries.find(([k]) => k === rid)?.[1]}
							<li class="flex items-center justify-between gap-2 font-mono text-[11px]">
								<span class="text-ctp-text truncate">{repo?.slug ?? rid}</span>
								{#if mode}
									<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.2 text-[10px] text-ctp-teal">
										{mode}
									</span>
								{/if}
							</li>
						{/each}
					</ul>
				{/if}
			</div>

			<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2">
				<div class="flex items-center justify-between gap-2">
					<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
						Pinned Workflow Parameters
					</h3>
					{#if paramEntries.length > 0 && onInspectStructured}
						<button
							type="button"
							onclick={() => {
								const parsed = parseStructuredData(
									JSON.stringify(run.workflow_params, null, 2),
									'json'
								);
								if (parsed) {
									onInspectStructured('Pinned Workflow Parameters', parsed);
								}
							}}
							class="rounded border border-ctp-lavender/40 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-1.5 py-0.2 font-mono text-[10px] text-ctp-lavender cursor-pointer"
						>
							Inspect JSON ⤢
						</button>
					{/if}
				</div>
				{#if paramEntries.length === 0}
					<p class="text-[11px] italic text-ctp-overlay1">Using workflow defaults.</p>
				{:else}
					<dl class="space-y-1 font-mono text-[11px]">
						{#each paramEntries as [k, v] (k)}
							<div class="flex items-center justify-between gap-2">
								<dt class="text-ctp-subtext0 truncate">{k}</dt>
								<dd class="text-ctp-lavender">{String(v)}</dd>
							</div>
						{/each}
					</dl>
				{/if}
			</div>
		</section>

		<!-- 3. Step 1 Actual Dispatched Stage Prompt (when available) -->
		{#if firstAttempt}
			<section class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3.5 space-y-2">
				<div class="flex items-center justify-between gap-2">
					<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
						Step 1 Starting Prompt ({firstAttempt.stage_label ?? firstAttempt.stage_id} #{firstAttempt.attempt_no})
					</h3>
					{#if loadingStep1}
						<span class="text-[10.5px] text-ctp-overlay1">Loading…</span>
					{/if}
				</div>
				{#if step1PromptText}
					<div class="max-h-72 overflow-y-auto rounded-md border border-ctp-surface0 bg-ctp-mantle/80 p-3">
						<MarkdownView content={step1PromptText} compact allowPopup={false} />
					</div>
				{:else if !loadingStep1}
					<p class="text-[11px] italic text-ctp-overlay1">
						Step 1 transcript input not yet recorded (the base Requirement prompt above is the starting input).
					</p>
				{/if}
			</section>
		{/if}
	</div>
</dialog>
