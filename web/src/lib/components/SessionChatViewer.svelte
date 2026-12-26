<script lang="ts">
	import { factoryApi } from '$lib/api';
	import { classifyInteractiveSessionEntry } from '$lib/decisions';
	import type {
		SessionEntryKind,
		StageAttempt,
		StageSessionTranscriptResponse
	} from '$lib/generated';
	import {
		formatStructuredPreview,
		parseStructuredData,
		type ParsedStructuredData
	} from '$lib/structured-data';
	import MarkdownView from './MarkdownView.svelte';
	import StructuredDataPopupModal from './StructuredDataPopupModal.svelte';
	import { missionStore } from '$lib/store.svelte';
	import { formatFriendlyStageName } from '$lib/task-display';

	interface Props {
		attempt: StageAttempt | null;
		/** Item #4: Base initial Requirement prompt surfaced as a pinned collapsible card on Step 1. */
		baseInitialPrompt?: {
			title: string;
			description: string;
			isStep1: boolean;
		} | null;
		/** Pass 1 P2 #7: Keep mounted across tab switches while pausing background polling when hidden. */
		active?: boolean;
		onInspectStructured?: (title: string, subtitle: string, data: ParsedStructuredData) => void;
	}
	let {
		attempt,
		baseInitialPrompt = null,
		active = true,
		onInspectStructured
	}: Props = $props();

	let localStructuredModal = $state<{
		title: string;
		subtitle: string;
		data: ParsedStructuredData;
	} | null>(null);
	let step1PromptExpanded = $state(true);

	function openStructuredViewer(title: string, subtitle: string, data: ParsedStructuredData) {
		if (onInspectStructured) {
			onInspectStructured(title, subtitle, data);
		} else {
			localStructuredModal = { title, subtitle, data };
		}
	}

	const ALL_KINDS: Array<{ kind: SessionEntryKind; label: string; activeCls: string }> = [
		{ kind: 'output', label: 'Output', activeCls: 'border-ctp-green/60 bg-ctp-green/18 text-ctp-status-green' },
		{ kind: 'thinking', label: 'Thinking', activeCls: 'border-ctp-lavender/60 bg-ctp-lavender/18 text-ctp-lavender' },
		{ kind: 'tool', label: 'Tools', activeCls: 'border-ctp-blue/60 bg-ctp-blue/18 text-ctp-blue' },
		{ kind: 'skill', label: 'Skills', activeCls: 'border-ctp-teal/60 bg-ctp-teal/18 text-ctp-teal' },
		{ kind: 'input', label: 'Input', activeCls: 'border-ctp-sky/60 bg-ctp-sky/18 text-ctp-sky' },
		{ kind: 'steering', label: 'Steering', activeCls: 'border-ctp-mauve/60 bg-ctp-mauve/18 text-ctp-mauve' }
	];

	const attemptId = $derived(attempt?.id ?? null);
	const isLiveAttempt = $derived(
		Boolean(
			attempt &&
				(attempt.status === 'running' ||
					attempt.status === 'waiting_for_human' ||
					attempt.status === 'paused_for_takeover')
		)
	);

	let activeKinds = $state<Set<SessionEntryKind>>(
		new Set(['output', 'thinking', 'tool', 'skill', 'input', 'steering'])
	);
	let searchQuery = $state('');
	let autoRefresh = $state(true);
	let transcript = $state<StageSessionTranscriptResponse | null>(null);
	let loading = $state(false);
	let errorMsg = $state<string | null>(null);
	let reqSeq = 0;

	// Item #1: Persist explicit user expand/collapse state across 3s polls and SSE refreshes!
	// Reset ONLY when `attemptId` actually changes — NEVER on same-attempt refreshes!
	let expandedEntryIds = $state<Set<string>>(new Set());
	let collapsedErrorIds = $state<Set<string>>(new Set());
	let timelineEl: HTMLDivElement | undefined = $state();
	let lastTranscriptJson = '';

	function isEntryExpanded(entry: { id: string; is_error: boolean }): boolean {
		if (entry.is_error) {
			return !collapsedErrorIds.has(entry.id);
		}
		return expandedEntryIds.has(entry.id);
	}

	function handleEntryToggle(entry: { id: string; is_error: boolean }, open: boolean) {
		if (entry.is_error) {
			const next = new Set(collapsedErrorIds);
			if (open) next.delete(entry.id);
			else next.add(entry.id);
			collapsedErrorIds = next;
		} else {
			const next = new Set(expandedEntryIds);
			if (open) next.add(entry.id);
			else next.delete(entry.id);
			expandedEntryIds = next;
		}
	}

	let activeInFlight: { id: string; promise: Promise<void> } | null = null;
	// Non-reactive loaded attempt tracker so `loadTranscript()` NEVER creates an accidental reactive
	// dependency on `transcript` inside the polling `$effect` (prevents tight re-fetch loops — Track 1A P1 #1)!
	let loadedTranscriptAttemptId: string | null = null;

	async function loadTranscript(targetId: string, silent = false) {
		if (missionStore.staticMode) {
			transcript = {
				attempt_id: targetId,
				stage_id: attempt?.stage_id ?? 'stage',
				source: 'harness_events',
				loaded_skills: [],
				entries: [
					{
						id: 'demo-1',
						kind: 'input',
						title: 'Prompt / Input',
						body: 'Static Demo Mode — connect to a live factoryd daemon to view real Pi session transcripts.',
						is_error: false
					}
				],
				truncated: false
			};
			loadedTranscriptAttemptId = targetId;
			errorMsg = null;
			return;
		}
		if (activeInFlight && activeInFlight.id === targetId) {
			return activeInFlight.promise;
		}
		const mySeq = ++reqSeq;
		// Anti-flicker (`fb-80ecbfd3`): only show loading skeleton when switching to a brand-new attempt
		// with no loaded transcript yet — read non-reactive tracker so `$effect` never re-triggers!
		if (!silent && loadedTranscriptAttemptId !== targetId) loading = true;
		errorMsg = null;
		const promise = (async () => {
			try {
				const res = await factoryApi.getStageSessionTranscript(targetId);
				if (mySeq !== reqSeq || attemptId !== targetId) return;
				const serialized = JSON.stringify(res);
				// Item #1 & Pass 1 P1 #3: Compare full serialized transcript so equal-length
				// rolling-window content changes are NEVER missed, while identical 3s polls skip DOM churn!
				if (serialized !== lastTranscriptJson || loadedTranscriptAttemptId !== targetId) {
					const savedScrollTop = timelineEl?.scrollTop ?? null;
					transcript = res;
					lastTranscriptJson = serialized;
					loadedTranscriptAttemptId = targetId;
					if (savedScrollTop !== null && timelineEl) {
						queueMicrotask(() => {
							if (timelineEl) timelineEl.scrollTop = savedScrollTop;
						});
					}
				}
			} catch (err) {
				if (mySeq !== reqSeq || attemptId !== targetId) return;
				errorMsg = err instanceof Error ? err.message : String(err);
			} finally {
				if (mySeq === reqSeq) {
					loading = false;
					if (activeInFlight?.id === targetId) activeInFlight = null;
				}
			}
		})();
		activeInFlight = { id: targetId, promise };
		return promise;
	}

	// Track last loaded attemptId so same-ID SSE updates NEVER flash or wipe the transcript or
	// user expand/collapse state (`fb-80ecbfd3`, Item #1)!
	let prevAttemptId: string | null = null;
	$effect(() => {
		const id = attemptId;
		if (id !== prevAttemptId) {
			prevAttemptId = id;
			loadedTranscriptAttemptId = null;
			lastTranscriptJson = '';
			transcript = null;
			errorMsg = null;
			activeInFlight = null;
			expandedEntryIds = new Set();
			collapsedErrorIds = new Set();
		}
	});

	// Truly single-flight initial + sequential polling: initial fetch settles BEFORE the first poll
	// timer is scheduled, and manual refreshes coalesce onto `activeInFlight` (P1 #7).
	$effect(() => {
		const id = attemptId;
		const shouldPoll = active && isLiveAttempt && autoRefresh && !missionStore.staticMode;
		if (!id || !active) return;
		let cancelled = false;
		let timer: ReturnType<typeof setTimeout> | null = null;
		const run = async (initial: boolean) => {
			if (cancelled) return;
			await loadTranscript(id, !initial);
			if (cancelled || !shouldPoll) return;
			timer = setTimeout(() => void run(false), 3000);
		};
		void run(true);
		return () => {
			cancelled = true;
			if (timer) clearTimeout(timer);
		};
	});

	function toggleKind(kind: SessionEntryKind) {
		const next = new Set(activeKinds);
		if (next.has(kind)) next.delete(kind);
		else next.add(kind);
		activeKinds = next;
	}

	function selectAllKinds() {
		activeKinds = new Set(['output', 'thinking', 'tool', 'skill', 'input', 'steering']);
	}

	const matchedTranscript = $derived(
		transcript && transcript.attempt_id === attemptId ? transcript : null
	);

	const countsByKind = $derived.by(() => {
		const counts: Record<SessionEntryKind, number> = {
			thinking: 0,
			tool: 0,
			skill: 0,
			output: 0,
			input: 0,
			steering: 0
		};
		for (const e of matchedTranscript?.entries ?? []) {
			counts[e.kind] = (counts[e.kind] ?? 0) + 1;
		}
		return counts;
	});

	const filteredEntries = $derived.by(() => {
		const q = searchQuery.trim().toLowerCase();
		return (matchedTranscript?.entries ?? []).filter((e) => {
			if (!activeKinds.has(e.kind)) return false;
			if (!q) return true;
			return (
				e.title.toLowerCase().includes(q) ||
				e.body.toLowerCase().includes(q) ||
				(e.meta?.toLowerCase().includes(q) ?? false)
			);
		});
	});

	function formatTime(ts?: number): string {
		if (!ts) return '';
		try {
			return new Date(ts).toLocaleTimeString([], {
				hour: '2-digit',
				minute: '2-digit',
				second: '2-digit'
			});
		} catch {
			return '';
		}
	}

	function cardStyle(kind: SessionEntryKind, isError: boolean): string {
		if (isError) return 'border-ctp-red/50 bg-ctp-red/10';
		switch (kind) {
			case 'input':
				return 'border-ctp-sky/40 bg-ctp-sky/10 ml-6';
			case 'steering':
				return 'border-ctp-mauve/50 bg-ctp-mauve/12 ml-6';
			case 'output':
				return 'border-ctp-green/35 bg-ctp-base mr-4';
			case 'thinking':
				return 'border-ctp-surface1 bg-ctp-crust/70 mr-6';
			case 'tool':
				return 'border-ctp-blue/30 bg-ctp-base/80 mr-6';
			case 'skill':
				return 'border-ctp-teal/40 bg-ctp-teal/10 mr-6';
		}
	}
</script>

<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle flex flex-col min-h-[420px] max-h-[680px]">
	<!-- Header & Filters -->
	<div class="shrink-0 border-b border-ctp-surface0 p-3 space-y-2.5">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<div class="flex items-center gap-2">
				<h3 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
					Session History
				</h3>
				{#if attempt}
					<span class="font-mono text-[10px] text-ctp-subtext0">
						{formatFriendlyStageName(attempt.stage_id, attempt.stage_label)} #{attempt.attempt_no}
					</span>
				{/if}
				{#if matchedTranscript}
					<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono text-[9.5px] text-ctp-overlay1">
						{matchedTranscript.source === 'pi_session_jsonl' ? 'Pi JSONL' : 'Events'}
					</span>
				{/if}
			</div>

			<div class="flex items-center gap-2 text-[11px]">
				{#if isLiveAttempt}
					<label class="flex items-center gap-1 text-ctp-subtext0 cursor-pointer">
						<input type="checkbox" bind:checked={autoRefresh} class="accent-ctp-lavender" />
						Live
					</label>
				{/if}
				<button
					type="button"
					disabled={!attemptId || loading}
					onclick={() => attemptId && void loadTranscript(attemptId, false)}
					class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-ctp-subtext1 cursor-pointer disabled:opacity-45"
				>
					{loading ? 'Loading…' : 'Refresh'}
				</button>
			</div>
		</div>

		<!-- 6 Category Filter Pills -->
		<div class="flex flex-wrap items-center gap-1.5">
			{#each ALL_KINDS as item (item.kind)}
				{@const on = activeKinds.has(item.kind)}
				<button
					type="button"
					aria-pressed={on}
					onclick={() => toggleKind(item.kind)}
					class="rounded-full border px-2.5 py-0.5 text-[10.5px] font-medium transition cursor-pointer {on
						? item.activeCls
						: 'border-ctp-surface1 bg-ctp-base text-ctp-overlay1 hover:text-ctp-subtext1'}"
				>
					{item.label}
					<span class="ml-1 font-mono text-[9.5px] opacity-80">{countsByKind[item.kind]}</span>
				</button>
			{/each}
			{#if activeKinds.size < ALL_KINDS.length}
				<button
					type="button"
					onclick={selectAllKinds}
					class="text-[10px] text-ctp-lavender hover:underline cursor-pointer ml-1"
				>
					Show all
				</button>
			{/if}
		</div>

		<!-- Search & Loaded Skills Strip -->
		<div class="flex flex-wrap items-center gap-2">
			<input
				type="search"
				aria-label="Filter session messages"
				bind:value={searchQuery}
				placeholder="Filter transcript text, tool names, skills…"
				class="flex-1 min-w-[180px] rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1 text-xs text-ctp-text placeholder:text-ctp-overlay0"
			/>
			{#if (matchedTranscript?.loaded_skills?.length ?? 0) > 0}
				<div class="flex flex-wrap items-center gap-1 text-[10px]">
					<span class="text-ctp-overlay1">Skills:</span>
					{#each matchedTranscript!.loaded_skills as sk (sk)}
						<span class="rounded border border-ctp-teal/40 bg-ctp-teal/12 px-1.5 py-0.2 font-mono text-ctp-teal">
							{sk}
						</span>
					{/each}
				</div>
			{/if}
		</div>
	</div>

	<!-- Chat Timeline -->
	<div bind:this={timelineEl} class="flex-1 overflow-y-auto p-3 space-y-2.5 text-xs">
		{#if baseInitialPrompt?.isStep1}
			<!-- Item #4: Always-accessible Base Initial Prompt pinned at the top of Step 1 -->
			<details
				open={step1PromptExpanded}
				ontoggle={(e) => {
					step1PromptExpanded = (e.currentTarget as HTMLDetailsElement).open;
				}}
				class="rounded-lg border border-ctp-sky/45 bg-ctp-sky/10 p-2.5 space-y-1.5"
			>
				<summary class="cursor-pointer select-none flex items-center justify-between gap-2 text-[11px] font-semibold text-ctp-sky">
					<span>Base Initial Prompt (Step 1) — {baseInitialPrompt.title}</span>
					<span class="font-mono text-[10px] opacity-80">requirement input</span>
				</summary>
				{#if baseInitialPrompt.description}
					<div class="rounded border border-ctp-surface0 bg-ctp-base/80 p-2.5">
						<MarkdownView content={baseInitialPrompt.description} compact allowPopup />
					</div>
				{:else}
					<p class="text-[11px] italic text-ctp-subtext0">No extended requirement description.</p>
				{/if}
			</details>
		{/if}
		{#if !attempt}
			<p class="text-ctp-overlay1 italic">Select a stage attempt to inspect its session history.</p>
		{:else if errorMsg}
			<div class="rounded border border-ctp-red/45 bg-ctp-red/12 p-2.5 text-ctp-status-red">
				Failed loading session transcript: {errorMsg}
			</div>
		{:else if filteredEntries.length === 0}
			<p class="text-ctp-overlay1 italic">
				{loading
					? 'Loading session transcript…'
					: 'No session messages match the current filters.'}
			</p>
		{:else}
			{#if matchedTranscript?.truncated}
				<div class="rounded border border-ctp-yellow/40 bg-ctp-yellow/10 px-2.5 py-1.5 text-[11px] text-ctp-status-yellow">
					Showing the most recent session activity window (earlier history truncated).
				</div>
			{/if}
			{#each filteredEntries as entry (entry.id)}
				{@const interactiveBadge = classifyInteractiveSessionEntry(entry)}
				{@const structuredData =
					entry.kind === 'tool' || entry.kind === 'input'
						? parseStructuredData(entry.body)
						: null}
				<article class="rounded-lg border p-2.5 space-y-1.5 {cardStyle(entry.kind, entry.is_error)}">
					<div class="flex items-center justify-between gap-2 text-[10.5px]">
						<div class="flex flex-wrap items-center gap-1.5 min-w-0">
							<span class="font-semibold text-ctp-text truncate">{entry.title}</span>
							{#if interactiveBadge}
								<span
									class="rounded border px-1.5 py-0.2 font-mono text-[9.5px] font-semibold {interactiveBadge.badgeClass}"
								>
									{interactiveBadge.label}
								</span>
							{/if}
							{#if entry.meta}
								<span class="font-mono text-[9.5px] text-ctp-overlay1 truncate">{entry.meta}</span>
							{/if}
							{#if entry.is_error}
								<span class="rounded bg-ctp-red/20 px-1 py-0.2 font-mono text-[9px] uppercase text-ctp-status-red">
									error
								</span>
							{/if}
						</div>
						<div class="shrink-0 flex items-center gap-1.5">
							{#if structuredData}
								<button
									type="button"
									onclick={() =>
										openStructuredViewer(entry.title, entry.meta ?? '', structuredData)}
									class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-1.5 py-0.2 font-mono text-[9.5px] font-medium text-ctp-lavender cursor-pointer"
								>
									Inspect {structuredData.format.toUpperCase()} ⤢
								</button>
							{/if}
							{#if entry.ts_ms}
								<span class="font-mono text-[9.5px] text-ctp-overlay1">
									{formatTime(entry.ts_ms)}
								</span>
							{/if}
						</div>
					</div>

					{#if interactiveBadge && (interactiveBadge.summary || interactiveBadge.questions.length > 0)}
						<div class="rounded border border-ctp-surface0 bg-ctp-mantle/80 px-2.5 py-1.5 space-y-1 text-[11px]">
							{#if interactiveBadge.summary}
								<div class="text-ctp-text whitespace-pre-wrap">{interactiveBadge.summary}</div>
							{/if}
							{#if interactiveBadge.questions.length > 0}
								<ul class="space-y-1 pl-3 list-disc text-ctp-subtext1">
									{#each interactiveBadge.questions as q, qIdx (qIdx)}
										<li>
											<span class="text-ctp-text font-medium">{q.question}</span>
											{#if q.options.length > 0}
												<span class="ml-1 font-mono text-[10px] text-ctp-overlay1">
													[{q.options.join(' / ')}]
												</span>
											{/if}
										</li>
									{/each}
								</ul>
							{/if}
						</div>
					{/if}

					{#if entry.kind === 'thinking' || entry.kind === 'tool'}
						<details
							open={isEntryExpanded(entry)}
							ontoggle={(e) =>
								handleEntryToggle(entry, (e.currentTarget as HTMLDetailsElement).open)}
						>
							<summary class="cursor-pointer text-[11px] text-ctp-subtext0 select-none line-clamp-1">
								{#if structuredData}
									<span class="font-mono text-ctp-lavender/90">{formatStructuredPreview(structuredData)}</span>
								{:else}
									{entry.body.split('\n')[0].slice(0, 140)}
								{/if}
							</summary>
							<pre class="mt-1.5 overflow-x-auto whitespace-pre-wrap break-words rounded bg-ctp-crust/80 p-2 font-mono text-[11px] text-ctp-subtext1 max-h-72 overflow-y-auto">{entry.body}</pre>
						</details>
					{:else if entry.kind === 'output'}
						<MarkdownView
							content={entry.body}
							title={entry.title}
							subtitle={entry.meta ?? ''}
							compact
							allowPopup
						/>
					{:else}
						<div class="whitespace-pre-wrap break-words text-ctp-text leading-relaxed">
							{entry.body}
						</div>
					{/if}
				</article>
			{/each}
		{/if}
	</div>
</div>

{#if localStructuredModal}
	<StructuredDataPopupModal
		open={true}
		title={localStructuredModal.title}
		subtitle={localStructuredModal.subtitle}
		data={localStructuredModal.data}
		onClose={() => (localStructuredModal = null)}
	/>
{/if}
