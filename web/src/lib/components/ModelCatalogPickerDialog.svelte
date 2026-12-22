<script lang="ts">
	import type {
		HarnessCatalogSnapshot,
		HarnessModelInfo,
		HarnessModelSource
	} from '$lib/generated';
	import { filterHarnessModels, formatContextWindow, formatModelCost } from '$lib/harnesses';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		open: boolean;
		harnessId: string;
		title?: string;
		selectedQualifiedId?: string | null;
		readOnly?: boolean;
		onSelect?: (model: HarnessModelInfo) => void;
		onClose: () => void;
	}

	let {
		open,
		harnessId,
		title = 'Pick Model from Harness Catalog',
		selectedQualifiedId = null,
		readOnly = false,
		onSelect,
		onClose
	}: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();
	let query = $state('');
	let source = $state<'all' | HarnessModelSource>('all');
	let reasoningOnly = $state(false);
	let curatedOnly = $state(false);

	const catalog = $derived<HarnessCatalogSnapshot | undefined>(
		missionStore.harnessCatalogs[harnessId]
	);

	const filtered = $derived(
		filterHarnessModels(catalog?.models ?? [], {
			query,
			source,
			reasoningOnly,
			curatedOnly
		})
	);

	$effect(() => {
		if (open) {
			if (harnessId && !missionStore.harnessCatalogs[harnessId]) {
				void missionStore.loadHarnessModels(harnessId);
			}
			if (dialogEl && !dialogEl.open) {
				dialogEl.showModal();
			}
		} else if (dialogEl?.open) {
			dialogEl.close();
		}
	});

	function handlePick(model: HarnessModelInfo) {
		if (readOnly) return;
		onSelect?.(model);
		onClose();
	}
</script>

<dialog
	bind:this={dialogEl}
	oncancel={(ev) => {
		ev.preventDefault();
		onClose();
	}}
	class="m-auto w-full max-w-3xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-ctp-text backdrop:bg-black/60"
>
	<div class="space-y-4">
		<div class="flex items-start justify-between gap-3">
			<div>
				<h3 class="text-sm font-semibold">{title}</h3>
				<p class="font-mono text-[11px] text-ctp-overlay1">
					harness: {harnessId}
					{#if catalog}
						· {catalog.models.length} discovered · {catalog.agent_dir}
					{/if}
				</p>
			</div>
			<div class="flex items-center gap-2">
				<button
					type="button"
					onclick={() => void missionStore.loadHarnessModels(harnessId)}
					class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-subtext1 cursor-pointer"
				>
					Reload
				</button>
				<button
					type="button"
					onclick={onClose}
					class="text-xs text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>
		</div>

		{#if catalog?.warnings && catalog.warnings.length > 0}
			<div class="rounded-lg border border-ctp-yellow/50 bg-ctp-yellow/10 p-2.5 text-xs text-ctp-yellow space-y-1">
				{#each catalog.warnings as w, i (i)}
					<div>{w}</div>
				{/each}
			</div>
		{/if}

		<!-- Search & Filter bar -->
		<div class="flex flex-wrap items-center gap-2">
			<input
				type="search"
				bind:value={query}
				placeholder="Search by provider, model id, name, or gateway host…"
				class="min-w-[220px] flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text placeholder:text-ctp-overlay1"
			/>
			<select
				bind:value={source}
				class="rounded-md border border-ctp-surface1 bg-ctp-base px-2 py-1.5 text-xs text-ctp-text"
			>
				<option value="all">All sources</option>
				<option value="custom">Custom / Gateway</option>
				<option value="builtin">Builtin Direct</option>
			</select>
			<label class="flex items-center gap-1.5 text-xs text-ctp-subtext1 cursor-pointer">
				<input type="checkbox" bind:checked={reasoningOnly} class="accent-ctp-lavender" />
				Reasoning
			</label>
			<label class="flex items-center gap-1.5 text-xs text-ctp-subtext1 cursor-pointer">
				<input type="checkbox" bind:checked={curatedOnly} class="accent-ctp-lavender" />
				Curated
			</label>
		</div>

		{#if !catalog}
			<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-8 text-center text-xs text-ctp-overlay1">
				Loading model catalog for <code>{harnessId}</code>…
			</div>
		{:else if filtered.length === 0}
			<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-8 text-center text-xs text-ctp-overlay1">
				No models match the current search and filters.
			</div>
		{:else}
			<div class="max-h-[420px] overflow-y-auto rounded-lg border border-ctp-surface0 bg-ctp-base">
				<table class="w-full text-left text-xs">
					<thead class="sticky top-0 bg-ctp-mantle border-b border-ctp-surface0 text-[10px] uppercase tracking-wider text-ctp-overlay1">
						<tr>
							<th class="py-2 px-3">Model</th>
							<th class="py-2 px-2">Source</th>
							<th class="py-2 px-2">Context / Max</th>
							<th class="py-2 px-2">Cost</th>
							{#if !readOnly}
								<th class="py-2 px-3 text-right">Pick</th>
							{/if}
						</tr>
					</thead>
					<tbody class="divide-y divide-ctp-surface0">
						{#each filtered as model (model.qualified_id)}
							{@const isSelected = selectedQualifiedId === model.qualified_id}
							<tr
								class="{isSelected ? 'bg-ctp-lavender/12' : 'hover:bg-ctp-mantle/70'} {!readOnly
									? 'cursor-pointer'
									: ''}"
								onclick={() => handlePick(model)}
							>
								<td class="py-2 px-3">
									<div class="font-mono text-[11px] text-ctp-text">{model.qualified_id}</div>
									<div class="text-[10px] text-ctp-subtext0">
										{model.name}
										{#if model.reasoning}
											<span class="ml-1 rounded bg-ctp-mauve/15 px-1 text-ctp-mauve">reasoning</span>
										{/if}
									</div>
								</td>
								<td class="py-2 px-2">
									<span
										class="rounded border px-1.5 py-0.5 text-[10px] font-medium {model.source === 'custom'
											? 'border-ctp-teal/40 bg-ctp-teal/15 text-ctp-teal'
											: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext0'}"
									>
										{model.source === 'custom' ? 'Gateway / Custom' : 'Builtin'}
									</span>
									{#if model.base_url_host}
										<div class="mt-0.5 font-mono text-[10px] text-ctp-overlay1">
											{model.base_url_host}
										</div>
									{/if}
								</td>
								<td class="py-2 px-2 font-mono text-[11px] text-ctp-subtext1">
									{formatContextWindow(model.context_window)} / {formatContextWindow(model.max_tokens)}
								</td>
								<td class="py-2 px-2 font-mono text-[11px] text-ctp-subtext1">
									{formatModelCost(model.cost_input_per_m, model.cost_output_per_m)}
								</td>
								{#if !readOnly}
									<td class="py-2 px-3 text-right">
										<button
											type="button"
											onclick={(ev) => {
												ev.stopPropagation();
												handlePick(model);
											}}
											class="rounded px-2.5 py-1 text-[11px] font-medium cursor-pointer {isSelected
												? 'bg-ctp-lavender text-ctp-crust'
												: 'border border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender hover:bg-ctp-lavender/25'}"
										>
											{isSelected ? 'Selected' : 'Select'}
										</button>
									</td>
								{/if}
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}

		<div class="flex items-center justify-between pt-1">
			<span class="text-[11px] text-ctp-overlay1">
				Showing {filtered.length} of {catalog?.models.length ?? 0} model(s)
			</span>
			<button
				type="button"
				onclick={onClose}
				class="rounded border border-ctp-surface1 bg-ctp-base px-3 py-1.5 text-xs text-ctp-subtext1 cursor-pointer"
			>
				Close
			</button>
		</div>
	</div>
</dialog>
