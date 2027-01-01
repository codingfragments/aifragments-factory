<script lang="ts">
	import { parseSafeMarkdownBlocks, promotionMarkdown, type InlineRun } from '$lib/markdown-blocks';

	interface Props {
		open: boolean;
		title: string;
		subtitle?: string;
		content: string;
		promotionDiff?: boolean;
		onClose: () => void;
	}

	let { open, title, subtitle = '', content, promotionDiff = false, onClose }: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();
	let viewMode = $state<'rendered' | 'raw'>('rendered');
	let copied = $state(false);

	const blocks = $derived(
		open ? parseSafeMarkdownBlocks(promotionDiff ? promotionMarkdown(content) : content) : []
	);

	$effect(() => {
		const el = dialogEl;
		if (!el) return;
		if (open && !el.open) {
			viewMode = 'rendered';
			el.showModal();
		} else if (!open && el.open) {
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
		try {
			await navigator.clipboard.writeText(content);
			copied = true;
			setTimeout(() => {
				copied = false;
			}, 1600);
		} catch {
			// clipboard unavailable
		}
	}
</script>

{#snippet renderInlines(inlines: InlineRun[])}
	{#each inlines as seg}
		{#if seg.kind === 'code'}
			<code class="rounded bg-ctp-surface0 px-1 py-0.5 font-mono text-[0.9em] text-ctp-peach">{seg.text}</code>
		{:else if seg.kind === 'bold'}
			<strong class="font-semibold text-ctp-text">{seg.text}</strong>
		{:else if seg.kind === 'italic'}
			<em class="italic">{seg.text}</em>
		{:else if seg.kind === 'link'}
			<a
				href={seg.href}
				target={seg.href.startsWith('http') ? '_blank' : undefined}
				rel={seg.href.startsWith('http') ? 'noopener noreferrer' : undefined}
				class="text-ctp-blue underline decoration-ctp-blue/50 hover:decoration-ctp-blue"
			>
				{seg.label}
			</a>
		{:else}
			{seg.text}
		{/if}
	{/each}
{/snippet}

<dialog
	bind:this={dialogEl}
	oncancel={handleCancel}
	onclick={handleBackdropClick}
	aria-label={title}
	class="m-auto w-[min(94vw,960px)] max-h-[88vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-ctp-crust/75 backdrop:backdrop-blur-[1px] open:flex open:flex-col"
>
	<header class="shrink-0 flex flex-wrap items-center justify-between gap-2 border-b border-ctp-surface0 px-5 py-3.5">
		<div class="min-w-0">
			<h2 class="text-sm font-semibold text-ctp-text truncate">{title}</h2>
			{#if subtitle}
				<p class="text-[11px] font-mono text-ctp-overlay1 truncate">{subtitle}</p>
			{/if}
		</div>
		<div class="flex items-center gap-2 text-xs">
			<div class="inline-flex rounded-md border border-ctp-surface1 bg-ctp-base p-0.5 text-[11px]">
				<button
					type="button"
					onclick={() => (viewMode = 'rendered')}
					class="rounded px-2 py-0.5 cursor-pointer {viewMode === 'rendered'
						? 'bg-ctp-lavender/20 text-ctp-lavender font-medium'
						: 'text-ctp-subtext0 hover:text-ctp-text'}"
				>
					Rendered
				</button>
				<button
					type="button"
					onclick={() => (viewMode = 'raw')}
					class="rounded px-2 py-0.5 cursor-pointer {viewMode === 'raw'
						? 'bg-ctp-lavender/20 text-ctp-lavender font-medium'
						: 'text-ctp-subtext0 hover:text-ctp-text'}"
				>
					Raw
				</button>
			</div>
			<button
				type="button"
				onclick={() => void copyRaw()}
				class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
			>
				{copied ? 'Copied!' : 'Copy'}
			</button>
			<button
				type="button"
				onclick={onClose}
				aria-label="Close markdown popup"
				class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-xs text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
			>
				✕
			</button>
		</div>
	</header>

	<div class="flex-1 overflow-y-auto px-6 py-5">
		{#if viewMode === 'raw'}
			<pre class="whitespace-pre-wrap break-words font-mono text-xs leading-relaxed text-ctp-subtext1 bg-ctp-base rounded-lg border border-ctp-surface0 p-4">{content}</pre>
		{:else}
			<div class="space-y-3 text-sm leading-relaxed text-ctp-subtext1">
				{#each blocks as block}
					{#if block.kind === 'heading'}
						<div
							class="font-semibold text-ctp-text pt-1 {block.level === 1
								? 'text-lg border-b border-ctp-surface0 pb-1'
								: block.level === 2
									? 'text-base text-ctp-lavender'
									: 'text-sm text-ctp-lavender'}"
						>
							{@render renderInlines(block.inlines)}
						</div>
					{:else if block.kind === 'hr'}
						<hr class="border-ctp-surface1 my-2" />
					{:else if block.kind === 'code'}
						<div class="rounded-lg border border-ctp-surface0 bg-ctp-crust overflow-hidden">
							{#if block.lang}
								<div class="border-b border-ctp-surface0/70 px-3 py-1 font-mono text-[10px] uppercase tracking-wider text-ctp-overlay1">
									{block.lang}
								</div>
							{/if}
							<pre class="overflow-x-auto p-3 font-mono text-xs text-ctp-subtext1">{block.code}</pre>
						</div>
					{:else if block.kind === 'blockquote'}
						<blockquote class="border-l-2 border-ctp-lavender/60 bg-ctp-base/60 pl-3 pr-2 py-1.5 text-ctp-subtext0 italic whitespace-pre-wrap">
							{@render renderInlines(block.inlines)}
						</blockquote>
					{:else if block.kind === 'table'}
						<div class="overflow-x-auto rounded-lg border border-ctp-surface0">
							<table class="w-full border-collapse text-xs">
								<thead class="bg-ctp-base text-ctp-subtext0">
									<tr>
										{#each block.headers as header}
											<th class="border-b border-ctp-surface0 px-3 py-1.5 text-left font-semibold">
												{@render renderInlines(header)}
											</th>
										{/each}
									</tr>
								</thead>
								<tbody class="divide-y divide-ctp-surface0/60">
									{#each block.rows as row}
										<tr>
											{#each row as cell}
												<td class="px-3 py-1.5 align-top">
													{@render renderInlines(cell)}
												</td>
											{/each}
										</tr>
									{/each}
								</tbody>
							</table>
						</div>
					{:else if block.kind === 'list'}
						{#if block.ordered}
							<ol class="list-decimal pl-5 space-y-1">
								{#each block.items as item}
									<li>{@render renderInlines(item.inlines)}</li>
								{/each}
							</ol>
						{:else}
							<ul class="space-y-1 {block.items.some((it) => it.checked !== null) ? 'pl-1' : 'list-disc pl-5'}">
								{#each block.items as item}
									<li class={item.checked !== null ? 'flex items-start gap-2 list-none' : ''}>
										{#if item.checked !== null}
											<span class="mt-0.5 font-mono text-xs {item.checked ? 'text-ctp-green' : 'text-ctp-overlay1'}">
												{item.checked ? '☑' : '☐'}
											</span>
										{/if}
										<span>{@render renderInlines(item.inlines)}</span>
									</li>
								{/each}
							</ul>
						{/if}
					{:else}
						<p class="whitespace-pre-wrap break-words">{@render renderInlines(block.inlines)}</p>
					{/if}
				{/each}
			</div>
		{/if}
	</div>
</dialog>
