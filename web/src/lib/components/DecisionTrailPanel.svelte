<script lang="ts">
	import { buildDecisionTrail, type DecisionTrailItem } from '$lib/decisions';
	import type { FactorySnapshot } from '$lib/generated';
	import MarkdownView from './MarkdownView.svelte';

	interface Props {
		snapshot: FactorySnapshot;
		runId: string;
		selectedAttemptId: string | null;
		onSelectAttempt?: (attemptId: string) => void;
	}

	let { snapshot, runId, selectedAttemptId, onSelectAttempt }: Props = $props();

	let includeParents = $state(true);
	let actorFilter = $state<'all' | 'human' | 'ai'>('all');

	const stageOnlyItems = $derived(
		buildDecisionTrail({
			snapshot,
			runId,
			selectedAttemptId,
			includeParents: false
		})
	);
	const ancestryItems = $derived(
		buildDecisionTrail({
			snapshot,
			runId,
			selectedAttemptId,
			includeParents: true
		})
	);

	const scopedItems = $derived(includeParents ? ancestryItems : stageOnlyItems);
	const visibleItems = $derived(
		scopedItems.filter((item) => actorFilter === 'all' || item.actor === actorFilter)
	);

	function kindBadgeClass(item: DecisionTrailItem): string {
		if (item.actor === 'ai') {
			return 'border-ctp-green/45 bg-ctp-green/12 text-ctp-status-green';
		}
		switch (item.kind) {
			case 'ask':
			case 'grill':
				return 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-status-yellow';
			case 'brief':
				return 'border-ctp-sapphire/50 bg-ctp-sapphire/15 text-ctp-sapphire';
			case 'harness_selection':
				return 'border-ctp-mauve/50 bg-ctp-mauve/15 text-ctp-mauve';
			case 'pr_feedback':
				return 'border-ctp-blue/45 bg-ctp-blue/15 text-ctp-blue';
			case 'operator_steer':
				return 'border-ctp-peach/45 bg-ctp-peach/15 text-ctp-peach';
			case 'operator_audit':
			case 'operator_handback':
				return 'border-ctp-teal/45 bg-ctp-teal/15 text-ctp-teal';
			case 'operator_comment':
				return 'border-ctp-surface2 bg-ctp-surface0 text-ctp-subtext1';
			default:
				return 'border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender';
		}
	}

	function formatTime(tsMs: number): string {
		try {
			return new Date(tsMs).toLocaleTimeString([], {
				hour: '2-digit',
				minute: '2-digit',
				second: '2-digit'
			});
		} catch {
			return '';
		}
	}
</script>

<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle flex flex-col min-h-[420px] max-h-[680px]">
	<div class="shrink-0 border-b border-ctp-surface0 p-3 space-y-2.5">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<div class="flex flex-wrap items-center gap-2">
				<h3 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
					Decisions &amp; Q&amp;A Trail
				</h3>
				<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0">
					{visibleItems.length} shown
				</span>
			</div>

			<!-- Scope Toggle: Selected stage only vs full parent DAG ancestry -->
			<div class="inline-flex rounded-md border border-ctp-surface1 bg-ctp-base p-0.5 text-[11px]">
				<button
					type="button"
					onclick={() => (includeParents = false)}
					class="rounded px-2.5 py-0.5 cursor-pointer {!includeParents
						? 'bg-ctp-lavender/20 text-ctp-lavender font-semibold'
						: 'text-ctp-subtext1 hover:text-ctp-text'}"
				>
					This stage ({stageOnlyItems.length})
				</button>
				<button
					type="button"
					onclick={() => (includeParents = true)}
					class="rounded px-2.5 py-0.5 cursor-pointer {includeParents
						? 'bg-ctp-lavender/20 text-ctp-lavender font-semibold'
						: 'text-ctp-subtext1 hover:text-ctp-text'}"
				>
					Include parent stages ({ancestryItems.length})
				</button>
			</div>
		</div>

		<div class="flex flex-wrap items-center gap-1.5 text-[11px]">
			{#each [
				{ id: 'all', label: 'All Decisions' },
				{ id: 'human', label: 'Human Q&A / Sign-Offs' },
				{ id: 'ai', label: 'AI Stage Verdicts' }
			] as tab (tab.id)}
				<button
					type="button"
					aria-pressed={actorFilter === tab.id}
					onclick={() => (actorFilter = tab.id as 'all' | 'human' | 'ai')}
					class="rounded-full border px-2.5 py-0.5 transition cursor-pointer {actorFilter === tab.id
						? 'border-ctp-lavender/55 bg-ctp-lavender/18 text-ctp-lavender font-semibold'
						: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1 hover:text-ctp-text'}"
				>
					{tab.label}
				</button>
			{/each}
		</div>
	</div>

	<div class="flex-1 overflow-y-auto p-3 space-y-2.5 text-xs">
		{#if visibleItems.length === 0}
			<p class="text-ctp-overlay1 italic">
				No recorded human or AI decisions match the current scope and filter.
			</p>
		{:else}
			{#each visibleItems as item (item.id)}
				<article
					class="rounded-lg border p-3 space-y-2 {item.actor === 'human'
						? 'border-ctp-yellow/35 bg-ctp-base'
						: 'border-ctp-surface1 bg-ctp-base/70'}"
				>
					<div class="flex flex-wrap items-center justify-between gap-2">
						<div class="flex flex-wrap items-center gap-1.5 min-w-0">
							<span
								class="rounded border px-1.5 py-0.2 font-mono text-[10px] font-semibold {kindBadgeClass(item)}"
							>
								{item.kindLabel}
							</span>
							<span class="font-semibold text-ctp-text">
								{item.stageName}{item.attemptId ? ` #${item.attemptNo}` : ''}
							</span>
							{#if item.changeSlug}
								<span class="rounded bg-ctp-surface0 px-1.5 py-0.2 font-mono text-[10px] text-ctp-teal">
									{item.changeSlug}
								</span>
							{/if}
							{#if item.isFromParentStage}
								<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.2 font-mono text-[9.5px] text-ctp-overlay1">
									ancestor
								</span>
							{/if}
							{#if item.status === 'pending'}
								<span class="rounded bg-ctp-yellow/20 px-1.5 py-0.2 font-mono text-[9.5px] text-ctp-status-yellow">
									pending
								</span>
							{:else if item.status === 'cancelled'}
								<span class="rounded bg-ctp-surface1 px-1.5 py-0.2 font-mono text-[9.5px] text-ctp-subtext0">
									cancelled
								</span>
							{/if}
						</div>

						<div class="flex items-center gap-2 shrink-0">
							{#if item.externalUrl && item.externalUrl.startsWith('https://')}
								<a
									href={item.externalUrl}
									target="_blank"
									rel="noopener noreferrer"
									class="rounded border border-ctp-blue/45 bg-ctp-blue/12 hover:bg-ctp-blue/22 px-1.5 py-0.5 font-mono text-[10px] text-ctp-blue font-semibold"
								>
									Open Comment ↗
								</a>
							{/if}
							<span class="font-mono text-[10px] text-ctp-overlay1">
								{formatTime(item.tsMs)}
							</span>
							{#if onSelectAttempt && item.attemptId && item.attemptId !== selectedAttemptId}
								<button
									type="button"
									onclick={() => onSelectAttempt(item.attemptId)}
									class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2 py-0.5 text-[10.5px] text-ctp-lavender cursor-pointer"
								>
									Inspect stage →
								</button>
							{/if}
						</div>
					</div>

					<div class="text-xs font-medium text-ctp-text break-words">{item.headline}</div>

					{#if item.detail}
						<div class="rounded border border-ctp-surface0 bg-ctp-mantle/80 p-2 text-[11px] text-ctp-subtext1">
							{#if item.kind === 'operator_audit'}
								<p class="whitespace-pre-wrap break-words">{item.detail}</p>
							{:else}
								<MarkdownView content={item.detail} compact allowPopup={false} />
							{/if}
						</div>
					{/if}

					{#if item.qaPairs.length > 0}
						<div class="space-y-1.5 pt-1">
							{#each item.qaPairs as qa, idx (idx)}
								<div class="rounded border border-ctp-surface0 bg-ctp-mantle/70 p-2 space-y-1">
									<div class="flex flex-wrap items-center gap-1.5 text-[11px]">
										{#if qa.header}
											<span class="rounded bg-ctp-surface0 px-1.5 py-0.2 font-mono text-[9.5px] text-ctp-lavender">
												{qa.header}
											</span>
										{/if}
										<span class="font-medium text-ctp-text">{qa.question}</span>
									</div>
									<div class="text-[11px]">
										<span class="text-ctp-overlay1">Decision: </span>
										{#if qa.answer}
											<span class="font-semibold text-ctp-status-green">{qa.answer}</span>
										{:else if item.status === 'cancelled'}
											<span class="italic text-ctp-overlay1">cancelled (not answered)</span>
										{:else if item.status === 'resolved'}
											<span class="italic text-ctp-overlay1">skipped / no answer selected</span>
										{:else}
											<span class="italic text-ctp-overlay1">pending operator answer</span>
										{/if}
									</div>
								</div>
							{/each}
						</div>
					{/if}

					{#if item.note}
						<div class="rounded border border-ctp-lavender/30 bg-ctp-lavender/8 px-2.5 py-1.5 text-[11px] text-ctp-text">
							<span class="font-semibold text-ctp-lavender">Operator note: </span>
							<span class="whitespace-pre-wrap">{item.note}</span>
						</div>
					{/if}
				</article>
			{/each}
		{/if}
	</div>
</div>
