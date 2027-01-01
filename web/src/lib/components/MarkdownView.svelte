<script lang="ts">
	import { parseSafeMarkdownBlocks, type InlineRun } from '$lib/markdown-blocks';
	import MarkdownPopupModal from './MarkdownPopupModal.svelte';

	interface Props {
		content: string;
		title?: string;
		subtitle?: string;
		compact?: boolean;
		allowPopup?: boolean;
		forcePopup?: boolean;
		promotionDiff?: boolean;
		maxHeightClass?: string;
	}

	let {
		content,
		title = 'Markdown Document',
		subtitle = '',
		compact = false,
		allowPopup = true,
		forcePopup = false,
		promotionDiff = false,
		maxHeightClass = ''
	}: Props = $props();

	let popupOpen = $state(false);
	const blocks = $derived(promotionDiff ? [] : parseSafeMarkdownBlocks(content));
	// Phase D3 #1: Smart expand threshold so short 1–3 line blurbs aren't cluttered with `⤢ Expand`!
	const showExpandButton = $derived.by(() => {
		if (!allowPopup) return false;
		if (forcePopup) return true;
		const trimmed = content.trim();
		if (!trimmed) return false;
		if (trimmed.length > 240) return true;
		if (trimmed.split('\n').length > 5) return true;
		return blocks.some((b) => b.kind === 'code' || b.kind === 'table' || b.kind === 'heading');
	});
</script>

{#snippet renderInlines(inlines: InlineRun[])}
	{#each inlines as seg}
		{#if seg.kind === 'code'}
			<code class="rounded bg-ctp-surface0 px-1 py-0.2 font-mono text-[0.92em] text-ctp-peach">{seg.text}</code>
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

<div class="relative group/md">
	{#if showExpandButton}
		<div class="flex justify-end mb-1">
			<button
				type="button"
				onclick={() => (popupOpen = true)}
				title="Open formatted Markdown reader popup"
				class="inline-flex items-center gap-1 rounded border border-ctp-surface1 bg-ctp-base/90 hover:bg-ctp-surface0 px-2 py-0.5 text-[10px] font-medium text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
			>
				⤢ Expand
			</button>
		</div>
	{/if}

	<div
		class="space-y-1.5 text-ctp-subtext1 leading-relaxed {compact ? 'text-[11.5px]' : 'text-xs'} {maxHeightClass
			? `${maxHeightClass} overflow-y-auto pr-1`
			: ''}"
	>
		{#if promotionDiff}
			<pre class="max-h-48 overflow-auto whitespace-pre-wrap rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5 font-mono text-[11px] text-ctp-status-green">{content}</pre>
		{/if}
		{#each blocks as block}
			{#if block.kind === 'heading'}
				<div
					class="font-semibold text-ctp-lavender pt-0.5 {block.level === 1
						? 'text-sm text-ctp-text'
						: block.level === 2
							? 'text-[13px]'
							: 'text-xs'}"
				>
					{@render renderInlines(block.inlines)}
				</div>
			{:else if block.kind === 'hr'}
				<hr class="border-ctp-surface1 my-1.5" />
			{:else if block.kind === 'code'}
				<div class="rounded border border-ctp-surface0 bg-ctp-crust overflow-hidden">
					{#if block.lang}
						<div class="border-b border-ctp-surface0/70 px-2 py-0.5 font-mono text-[9.5px] uppercase text-ctp-overlay1">
							{block.lang}
						</div>
					{/if}
					<pre class="overflow-x-auto p-2 font-mono text-[11px] text-ctp-subtext1">{block.code}</pre>
				</div>
			{:else if block.kind === 'blockquote'}
				<blockquote class="border-l-2 border-ctp-lavender/55 bg-ctp-base/50 pl-2.5 pr-2 py-1 text-ctp-subtext0 italic whitespace-pre-wrap">
					{@render renderInlines(block.inlines)}
				</blockquote>
			{:else if block.kind === 'table'}
				<div class="overflow-x-auto rounded border border-ctp-surface0">
					<table class="w-full border-collapse text-[11px]">
						<thead class="bg-ctp-base text-ctp-subtext0">
							<tr>
								{#each block.headers as header}
									<th class="border-b border-ctp-surface0 px-2 py-1 text-left font-semibold">
										{@render renderInlines(header)}
									</th>
								{/each}
							</tr>
						</thead>
						<tbody class="divide-y divide-ctp-surface0/60">
							{#each block.rows as row}
								<tr>
									{#each row as cell}
										<td class="px-2 py-1 align-top">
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
					<ol class="list-decimal pl-4 space-y-0.5">
						{#each block.items as item}
							<li>{@render renderInlines(item.inlines)}</li>
						{/each}
					</ol>
				{:else}
					<ul class="space-y-0.5 {block.items.some((it) => it.checked !== null) ? 'pl-0.5' : 'list-disc pl-4'}">
						{#each block.items as item}
							<li class={item.checked !== null ? 'flex items-start gap-1.5 list-none' : ''}>
								{#if item.checked !== null}
									<span class="font-mono text-[11px] {item.checked ? 'text-ctp-green' : 'text-ctp-overlay1'}">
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
</div>

{#if allowPopup}
	<MarkdownPopupModal
		open={popupOpen}
		{title}
		{subtitle}
		{content}
		{promotionDiff}
		onClose={() => (popupOpen = false)}
	/>
{/if}
