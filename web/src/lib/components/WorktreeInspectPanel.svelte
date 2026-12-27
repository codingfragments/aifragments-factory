<script lang="ts">
	import { buildWorktreeInspectCommands, type WorktreeInspectCommands } from '$lib/runs-list';
	import type { RepoWorktree, Repository } from '$lib/generated';
	import TestThisModal from './TestThisModal.svelte';

	interface Props {
		worktrees: RepoWorktree[];
		repositories: Repository[];
		projectId?: string;
		projectName?: string;
		runId?: string | null;
		compact?: boolean;
	}

	let {
		worktrees,
		repositories,
		projectId = '',
		projectName = '',
		runId = null,
		compact = false
	}: Props = $props();

	let open = $state(false);
	let testModalOpen = $state(false);
	let copiedKey = $state<string | null>(null);

	const repoById = $derived(new Map(repositories.map((r) => [r.id, r])));
	const items = $derived<WorktreeInspectCommands[]>(
		worktrees
			.filter((wt) => Boolean(wt.path?.trim()) && Boolean(wt.branch?.trim()))
			.map((wt) => {
				const repo = repoById.get(wt.repo_id);
				return buildWorktreeInspectCommands({
					repoSlug: wt.slug || repo?.slug || wt.repo_id,
					branch: wt.branch,
					worktreePath: wt.path,
					gitUrl: repo?.git_url ?? null
				});
			})
	);

	async function copyText(key: string, text: string) {
		try {
			await navigator.clipboard.writeText(text);
			copiedKey = key;
			setTimeout(() => {
				if (copiedKey === key) copiedKey = null;
			}, 1800);
		} catch {
			// Clipboard API unavailable in non-secure contexts
		}
	}
</script>

{#if items.length > 0}
	<div class={compact ? 'space-y-1.5' : 'space-y-2'}>
		<div class="flex flex-wrap items-center gap-1.5">
			<button
				type="button"
				aria-expanded={open}
				onclick={() => (open = !open)}
				class="inline-flex items-center gap-1.5 rounded-md border border-ctp-teal/50 bg-ctp-teal/12 hover:bg-ctp-teal/20 px-2.5 py-1 text-xs font-medium text-ctp-teal cursor-pointer"
			>
				<span>Test Locally</span>
				<span class="text-[10px] opacity-80">{open ? '▴' : '▾'}</span>
			</button>
			{#if projectId}
				<button
					type="button"
					onclick={() => (testModalOpen = true)}
					title="Create an isolated detached scratch worktree under <work_root>/tmp/ and optionally open Rex"
					class="inline-flex items-center gap-1 rounded-md border border-ctp-lavender/50 bg-ctp-lavender/12 hover:bg-ctp-lavender/20 px-2.5 py-1 text-xs font-medium text-ctp-lavender cursor-pointer"
				>
					Scratch Worktree / Rex ↗
				</button>
			{/if}
		</div>

		{#if open}
			<div class="rounded-lg border border-ctp-surface1 bg-ctp-base p-3 space-y-3 text-xs">
				<div class="flex items-start justify-between gap-2">
					<div>
						<div class="font-semibold text-ctp-text">Manual Local Testing &amp; Inspection</div>
						<p class="text-[11px] text-ctp-subtext0">
							Use an isolated detached worktree first so running a dev build never dirties Factory's managed worktree.
						</p>
					</div>
					<button
						type="button"
						onclick={() => (open = false)}
						aria-label="Close local test helper"
						class="rounded border border-ctp-surface1 px-1.5 py-0.5 text-[10px] text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
					>
						✕
					</button>
				</div>

				{#each items as item (`${item.repoSlug}:${item.branch}:${item.worktreePath}`)}
					{@const itemKey = `${item.repoSlug}:${item.branch}:${item.worktreePath}`}
					<div class="rounded-md border border-ctp-surface0 bg-ctp-mantle p-2.5 space-y-2">
						<div class="flex flex-wrap items-center justify-between gap-1.5">
							<span class="font-mono text-[11px] font-semibold text-ctp-lavender">
								{item.repoSlug}
							</span>
							<span class="font-mono text-[10.5px] text-ctp-subtext0">{item.branch}</span>
						</div>

						<!-- Primary Recommended: Isolated Temp Checkout -->
						<div class="space-y-1">
							<div class="flex items-center justify-between gap-2">
								<span class="text-[10.5px] font-semibold text-ctp-teal">
									1. Isolated temp checkout (Recommended — safe for dev builds)
								</span>
								<button
									type="button"
									onclick={() => void copyText(`${itemKey}:iso`, item.isolatedCheckoutCmd)}
									class="rounded border border-ctp-teal/50 bg-ctp-teal/15 hover:bg-ctp-teal/25 px-2 py-0.5 text-[10px] font-medium text-ctp-teal cursor-pointer"
								>
									{copiedKey === `${itemKey}:iso` ? '✓ Copied' : 'Copy'}
								</button>
							</div>
							<pre class="overflow-x-auto rounded bg-ctp-crust/80 px-2 py-1.5 font-mono text-[10.5px] text-ctp-text">{item.isolatedCheckoutCmd}</pre>
							<div class="flex items-center justify-between gap-2 text-[10px] text-ctp-overlay1">
								<span class="truncate font-mono">Cleanup: {item.cleanupIsolatedCmd}</span>
								<button
									type="button"
									onclick={() => void copyText(`${itemKey}:clean`, item.cleanupIsolatedCmd)}
									class="shrink-0 hover:text-ctp-text cursor-pointer"
								>
									{copiedKey === `${itemKey}:clean` ? '✓' : 'Copy cleanup'}
								</button>
							</div>
						</div>

						<!-- Secondary Options: Direct Worktree Path & Remote Clone -->
						<div class="flex flex-wrap items-center gap-1.5 pt-1 border-t border-ctp-surface0/70">
							<button
								type="button"
								onclick={() => void copyText(`${itemKey}:cd`, item.directCdCmd)}
								title={item.directCdCmd}
								class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 font-mono text-[10.5px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
							>
								{copiedKey === `${itemKey}:cd` ? '✓ Copied cd' : 'Copy direct worktree cd'}
							</button>
							{#if item.remoteCloneCmd}
								<button
									type="button"
									onclick={() => void copyText(`${itemKey}:clone`, item.remoteCloneCmd!)}
									title={item.remoteCloneCmd}
									class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 font-mono text-[10.5px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
								>
									{copiedKey === `${itemKey}:clone` ? '✓ Copied clone' : 'Copy remote git clone'}
								</button>
							{/if}
						</div>
					</div>
				{/each}
			</div>
		{/if}
	</div>
{/if}

{#if projectId}
	<TestThisModal
		open={testModalOpen}
		{projectId}
		projectName={projectName || projectId}
		{runId}
		onClose={() => (testModalOpen = false)}
	/>
{/if}
