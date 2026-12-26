<script lang="ts">
	import StructuredDataNode from './StructuredDataNode.svelte';
	import { formatStructuredPreview, type ParsedStructuredData } from '$lib/structured-data';

	interface Props {
		open: boolean;
		title: string;
		subtitle?: string;
		data: ParsedStructuredData | null;
		onClose: () => void;
	}

	let { open, title, subtitle = '', data, onClose }: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();
	let mode = $state<'tree' | 'raw'>('tree');
	let searchQuery = $state('');
	let expandSignal = $state<{ mode: 'expand' | 'collapse'; seq: number } | null>(null);
	let copiedRaw = $state(false);

	$effect(() => {
		const el = dialogEl;
		if (!el) return;
		if (open && data && !el.open) {
			mode = 'tree';
			searchQuery = '';
			expandSignal = null;
			el.showModal();
		} else if ((!open || !data) && el.open) {
			el.close();
		}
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

	async function copyRaw() {
		if (!data) return;
		try {
			await navigator.clipboard.writeText(data.raw);
			copiedRaw = true;
			setTimeout(() => {
				copiedRaw = false;
			}, 1600);
		} catch {
			// clipboard unavailable
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	oncancel={handleCancel}
	onclick={handleBackdropClick}
	aria-label="Structured data viewer"
	class="m-auto w-[min(96vw,1080px)] h-[86vh] max-h-[86vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-ctp-crust/75 backdrop:backdrop-blur-[1px] open:flex open:flex-col overflow-hidden"
>
	<header class="shrink-0 border-b border-ctp-surface0 px-4 py-3 space-y-2.5">
		<div class="flex flex-wrap items-start justify-between gap-3">
			<div class="min-w-0 space-y-0.5">
				<div class="flex flex-wrap items-center gap-2">
					<h2 class="text-sm font-semibold text-ctp-text truncate">{title}</h2>
					{#if data}
						<span class="rounded border border-ctp-lavender/40 bg-ctp-lavender/15 px-1.5 py-0.2 font-mono text-[10px] font-semibold uppercase text-ctp-lavender">
							{data.format}
						</span>
						<span class="font-mono text-[10.5px] text-ctp-subtext0">
							{formatStructuredPreview(data)}
						</span>
					{/if}
				</div>
				{#if subtitle}
					<p class="text-[11px] font-mono text-ctp-overlay1 truncate">{subtitle}</p>
				{/if}
			</div>

			<div class="flex flex-wrap items-center gap-1.5 text-xs">
				<div class="inline-flex rounded-md border border-ctp-surface1 bg-ctp-base p-0.5 text-[11px]">
					<button
						type="button"
						onclick={() => (mode = 'tree')}
						class="rounded px-2 py-0.5 cursor-pointer {mode === 'tree'
							? 'bg-ctp-lavender/20 text-ctp-lavender font-semibold'
							: 'text-ctp-subtext1 hover:text-ctp-text'}"
					>
						Structured
					</button>
					<button
						type="button"
						onclick={() => (mode = 'raw')}
						class="rounded px-2 py-0.5 cursor-pointer {mode === 'raw'
							? 'bg-ctp-lavender/20 text-ctp-lavender font-semibold'
							: 'text-ctp-subtext1 hover:text-ctp-text'}"
					>
						Raw
					</button>
				</div>

				<button
					type="button"
					onclick={() => void copyRaw()}
					class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
				>
					{copiedRaw ? '✓ Copied' : 'Copy Raw'}
				</button>

				<button
					type="button"
					onclick={onClose}
					aria-label="Close structured data viewer"
					class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-xs text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>
		</div>

		{#if mode === 'tree'}
			<div class="flex flex-wrap items-center gap-2 text-xs">
				<input
					type="search"
					aria-label="Search keys and values"
					bind:value={searchQuery}
					placeholder="Filter keys or values…"
					class="flex-1 min-w-[180px] rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1 text-xs text-ctp-text placeholder:text-ctp-overlay0"
				/>
				<button
					type="button"
					onclick={() =>
						(expandSignal = { mode: 'expand', seq: (expandSignal?.seq ?? 0) + 1 })}
					class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
				>
					Expand All
				</button>
				<button
					type="button"
					onclick={() =>
						(expandSignal = { mode: 'collapse', seq: (expandSignal?.seq ?? 0) + 1 })}
					class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
				>
					Collapse All
				</button>
			</div>
		{/if}
	</header>

	<div class="min-h-0 flex-1 overflow-y-auto p-4">
		{#if open && data}
			{#if mode === 'tree'}
				<StructuredDataNode value={data.value} {searchQuery} {expandSignal} />
			{:else}
				<pre class="overflow-x-auto whitespace-pre-wrap break-words rounded-lg border border-ctp-surface0 bg-ctp-crust/80 p-3 font-mono text-xs text-ctp-subtext1">{data.raw}</pre>
			{/if}
		{/if}
	</div>
</dialog>
