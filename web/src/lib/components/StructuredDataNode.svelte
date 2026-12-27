<script lang="ts">
	import MarkdownView from './MarkdownView.svelte';
	import StructuredDataNode from './StructuredDataNode.svelte';
	import {
		isMarkdownStringValue,
		nodeMatchesSearch,
		parseStructuredData,
		safeStringifyStructured
	} from '$lib/structured-data';

	interface Props {
		label?: string | null;
		value: unknown;
		depth?: number;
		searchQuery?: string;
		expandSignal?: { mode: 'expand' | 'collapse'; seq: number } | null;
	}

	let {
		label = null,
		value,
		depth = 0,
		searchQuery = '',
		expandSignal = null
	}: Props = $props();

	const isArray = $derived(Array.isArray(value));
	const isObject = $derived(typeof value === 'object' && value !== null && !Array.isArray(value));
	const isContainer = $derived(isArray || isObject);
	const childEntries = $derived.by<Array<[string, unknown]>>(() => {
		if (Array.isArray(value)) return value.map((v, i) => [String(i), v]);
		if (typeof value === 'object' && value !== null) {
			return Object.entries(value as Record<string, unknown>);
		}
		return [];
	});

	let expanded = $state(false);
	let userToggled = $state(false);
	let lastSignalSeq = $state(0);

	$effect(() => {
		if (!userToggled && depth < 2) {
			expanded = true;
		}
	});

	$effect(() => {
		if (expandSignal && expandSignal.seq !== lastSignalSeq) {
			lastSignalSeq = expandSignal.seq;
			userToggled = true;
			expanded = expandSignal.mode === 'expand';
		}
	});

	const hasSearch = $derived(searchQuery.trim().length > 0);
	const effectiveExpanded = $derived(hasSearch ? true : expanded);
	const visible = $derived(!hasSearch || nodeMatchesSearch(label, value, searchQuery));

	// Per-string Markdown & nested JSON/YAML controls (Item #2 + Phase D3 #4)
	const strValue = $derived(typeof value === 'string' ? value : null);
	const autoMarkdown = $derived(
		strValue !== null ? isMarkdownStringValue(strValue, label ?? undefined) : false
	);
	const nestedStructured = $derived.by(() => {
		if (strValue === null) return null;
		const trimmed = strValue.trim();
		if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
			const asJson = parseStructuredData(strValue, 'json');
			if (asJson) return asJson;
		}
		// Detect multi-line YAML documents embedded inside JSON strings (e.g. `plan_yaml`, `workflow_yaml`)
		if (
			trimmed.includes('\n') &&
			/^[a-zA-Z0-9_.-]+\s*:/m.test(trimmed) &&
			!trimmed.startsWith('# ') &&
			!trimmed.startsWith('## ')
		) {
			const asYaml = parseStructuredData(strValue, 'yaml');
			if (asYaml && typeof asYaml.value === 'object' && asYaml.value !== null) {
				return asYaml;
			}
		}
		return null;
	});
	let mdOverride = $state<boolean | null>(null);
	let parseNested = $state(false);
	let copied = $state(false);

	const renderAsMarkdown = $derived(mdOverride !== null ? mdOverride : autoMarkdown);
	// Pass 2 P2: Expose manual MD/Raw toggle for ALL non-empty strings (including short machine
	// strings that correctly default to Raw), keeping auto-detection strictly guarded!
	const showMdToggle = $derived(strValue !== null && strValue.trim().length > 0);

	async function copyValue() {
		try {
			const text = typeof value === 'string' ? value : safeStringifyStructured(value, 24, 200_000);
			await navigator.clipboard.writeText(text);
			copied = true;
			setTimeout(() => {
				copied = false;
			}, 1400);
		} catch {
			// clipboard unavailable
		}
	}
</script>

{#if visible}
	{#if isContainer}
		<div class="space-y-1 {depth > 0 ? 'pl-3.5 border-l border-ctp-surface0' : ''}">
			<div class="group flex flex-wrap items-center gap-1.5 text-xs">
				<button
					type="button"
					onclick={() => {
						userToggled = true;
						expanded = !effectiveExpanded;
					}}
					aria-expanded={effectiveExpanded}
					class="inline-flex items-center gap-1 rounded px-1 py-0.5 hover:bg-ctp-surface0 text-ctp-text cursor-pointer"
				>
					<span class="font-mono text-[10px] text-ctp-overlay1">
						{effectiveExpanded ? '▾' : '▸'}
					</span>
					{#if label !== null}
						<span class="font-mono font-semibold text-ctp-lavender">{label}</span>
						<span class="text-ctp-overlay0">:</span>
					{/if}
					<span class="rounded bg-ctp-surface0 px-1.5 py-0.2 font-mono text-[10px] text-ctp-subtext0">
						{isArray ? `array[${childEntries.length}]` : `object{${childEntries.length}}`}
					</span>
				</button>
				<button
					type="button"
					onclick={() => void copyValue()}
					class="opacity-0 group-hover:opacity-100 focus:opacity-100 rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.2 text-[10px] text-ctp-subtext0 hover:text-ctp-text cursor-pointer transition"
				>
					{copied ? '✓' : 'Copy'}
				</button>
			</div>

			{#if effectiveExpanded}
				{#if depth >= 16}
					<pre class="pl-4 overflow-x-auto rounded bg-ctp-crust/80 p-2 font-mono text-[11px] text-ctp-subtext1">{safeStringifyStructured(value, 6, 8000)}</pre>
				{:else if childEntries.length === 0}
					<div class="pl-4 font-mono text-[11px] text-ctp-overlay0 italic">
						{isArray ? '[] (empty)' : '{} (empty)'}
					</div>
				{:else}
					<div class="space-y-1.5 pt-0.5">
						{#each childEntries as [childKey, childVal] (childKey)}
							<StructuredDataNode
								label={childKey}
								value={childVal}
								depth={depth + 1}
								{searchQuery}
								{expandSignal}
							/>
						{/each}
					</div>
				{/if}
			{/if}
		</div>
	{:else}
		<div class="group rounded-md px-1.5 py-1 hover:bg-ctp-base/60 {depth > 0 ? 'ml-3.5 border-l border-ctp-surface0 pl-3' : ''}">
			<div class="flex flex-wrap items-start justify-between gap-2 text-xs">
				<div class="min-w-0 flex-1 flex flex-wrap items-baseline gap-1.5">
					{#if label !== null}
						<span class="font-mono font-semibold text-ctp-lavender">{label}:</span>
					{/if}

					{#if strValue !== null}
						{#if parseNested && nestedStructured}
							<span class="rounded border border-ctp-sapphire/40 bg-ctp-sapphire/12 px-1.5 py-0.2 font-mono text-[9.5px] text-ctp-sapphire">
								parsed {nestedStructured.format.toUpperCase()}
							</span>
						{:else if !renderAsMarkdown}
							{#if strValue.includes('\n')}
								<pre class="w-full mt-1 overflow-x-auto whitespace-pre-wrap break-words rounded bg-ctp-crust/80 p-2 font-mono text-[11px] text-ctp-green max-h-64 overflow-y-auto">{strValue}</pre>
							{:else}
								<span class="font-mono text-[11.5px] text-ctp-green break-all">"{strValue}"</span>
							{/if}
						{:else}
							<span class="rounded border border-ctp-teal/40 bg-ctp-teal/12 px-1.5 py-0.2 font-mono text-[9.5px] text-ctp-teal">
								Markdown
							</span>
						{/if}
					{:else if typeof value === 'number'}
						<span class="font-mono text-[11.5px] text-ctp-peach">{value}</span>
					{:else if typeof value === 'boolean'}
						<span class="font-mono text-[11.5px] text-ctp-mauve">{String(value)}</span>
					{:else if value === null || value === undefined}
						<span class="font-mono text-[11.5px] text-ctp-overlay0 italic">null</span>
					{:else}
						<span class="font-mono text-[11.5px] text-ctp-subtext1">{String(value)}</span>
					{/if}
				</div>

				<div class="shrink-0 flex items-center gap-1 text-[10px]">
					{#if nestedStructured}
						<button
							type="button"
							onclick={() => (parseNested = !parseNested)}
							class="rounded border border-ctp-sapphire/40 bg-ctp-sapphire/12 hover:bg-ctp-sapphire/22 px-1.5 py-0.2 font-mono text-ctp-sapphire cursor-pointer"
						>
							{parseNested ? 'String' : `Parse ${nestedStructured.format.toUpperCase()}`}
						</button>
					{/if}
					{#if showMdToggle && !parseNested}
						<button
							type="button"
							onclick={() => (mdOverride = !renderAsMarkdown)}
							class="rounded border border-ctp-teal/40 bg-ctp-teal/12 hover:bg-ctp-teal/22 px-1.5 py-0.2 font-mono text-ctp-teal cursor-pointer"
						>
							{renderAsMarkdown ? 'Raw' : 'MD'}
						</button>
					{/if}
					<button
						type="button"
						onclick={() => void copyValue()}
						class="opacity-0 group-hover:opacity-100 focus:opacity-100 rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.2 text-ctp-subtext0 hover:text-ctp-text cursor-pointer transition"
					>
						{copied ? '✓' : 'Copy'}
					</button>
				</div>
			</div>

			{#if parseNested && nestedStructured}
				<div class="mt-1.5 rounded-lg border border-ctp-sapphire/30 bg-ctp-base/70 p-2">
					<StructuredDataNode
						value={nestedStructured.value}
						depth={depth + 1}
						{searchQuery}
						{expandSignal}
					/>
				</div>
			{:else if strValue !== null && renderAsMarkdown}
				<div class="mt-1.5 rounded-lg border border-ctp-teal/25 bg-ctp-base/80 p-2.5">
					<MarkdownView content={strValue} compact allowPopup={false} />
				</div>
			{/if}
		</div>
	{/if}
{/if}
