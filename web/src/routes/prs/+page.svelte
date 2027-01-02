<script lang="ts">
	import { isPrConflicting } from '$lib/board';
	import { classifyList } from '$lib/empty-states';
	import { page } from '$app/state';
	import CopyPill from '$lib/components/CopyPill.svelte';
	import {
		buildPrRegistryRows,
		buildStackMergeQueues,
		countPrBuckets,
		filterPrRows,
		groupPrRowsByProject,
		isConfirmingMergeStillValid,
		isPrPluginActiveInSnapshot,
		type PinnedMergeConfirmation,
		type PrStatusBucket
	} from '$lib/prs';
	import type { ChangePrState, MergeMode } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';

	let viewMode = $state<'registry' | 'queue'>('registry');
	let projectId = $state('all');
	// Phase D2 #15: Default `/prs` filter to `open` so active work is front-and-center!
	let bucket = $state<PrStatusBucket>('open');
	let query = $state('');
	let includeSuperseded = $state(false);
	let includeHidden = $state(false);
	let togglingAutoMergeRuns = $state<Set<string>>(new Set());

	// Honor initial / deep-linked `/prs?project=<id>&view=queue` navigation from Hub → Projects
	let lastUrlProject = $state<string | null>(null);
	$effect(() => {
		const raw = page.url.searchParams.get('project')?.trim() || null;
		if (raw !== lastUrlProject) {
			lastUrlProject = raw;
			if (raw) {
				projectId = raw;
			}
		}
		if (page.url.searchParams.get('view') === 'queue') {
			viewMode = 'queue';
		}
	});

	let pollingAll = $state(false);
	let pollingPrIds = $state<Set<string>>(new Set());
	let mergingPrIds = $state<Set<string>>(new Set());
	// P1 #8: Pin the confirmation strictly to `(prId, expectedHeadSha, baseBranch)` so an SSE head
	// change NEVER silently merges a different commit than the operator inspected!
	let confirmingMerge = $state<PinnedMergeConfirmation | null>(null);
	let mergeModeOverride = $state<'' | MergeMode>('');
	let mergeCommitTitle = $state('');
	let mergeCommitMessage = $state('');
	let mergeErrorByPr = $state<Record<string, string>>({});

	const prPluginActive = $derived(
		missionStore.staticMode || isPrPluginActiveInSnapshot(missionStore.snapshot)
	);
	const allRows = $derived(buildPrRegistryRows(missionStore.snapshot));
	const hiddenCount = $derived(allRows.filter((r) => r.pr.hidden_at_ms != null).length);
	const stackQueues = $derived(buildStackMergeQueues(missionStore.snapshot, projectId));
	const bucketCounts = $derived(
		countPrBuckets(allRows, { projectId, query, includeSuperseded, includeHidden })
	);
	const visibleRows = $derived(
		filterPrRows(allRows, { projectId, bucket, query, includeSuperseded, includeHidden })
	);
	const projectGroups = $derived(groupPrRowsByProject(visibleRows));
	const listState = $derived(
		classifyList(
			missionStore.snapshot.projects.length,
			allRows.length,
			viewMode === 'queue' ? stackQueues.length : projectGroups.length
		)
	);

	async function handleToggleAutoMerge(runId: string, nextEnabled: boolean) {
		if (!missionStore.canMutate || togglingAutoMergeRuns.has(runId)) return;
		const next = new Set(togglingAutoMergeRuns);
		next.add(runId);
		togglingAutoMergeRuns = next;
		try {
			await missionStore.updateRunAutoMerge(runId, nextEnabled);
		} finally {
			const done = new Set(togglingAutoMergeRuns);
			done.delete(runId);
			togglingAutoMergeRuns = done;
		}
	}

	// P1 #8 & Phase D2 P1 #10: Single helper resetting ALL merge draft fields so custom commit
	// title/message can NEVER leak from PR A to PR B across switch/cancel/SSE invalidation!
	function resetMergeConfirmation() {
		confirmingMerge = null;
		mergeModeOverride = '';
		mergeCommitTitle = '';
		mergeCommitMessage = '';
	}

	function openMergeConfirmation(pinned: PinnedMergeConfirmation) {
		confirmingMerge = pinned;
		mergeModeOverride = '';
		mergeCommitTitle = '';
		mergeCommitMessage = '';
	}

	// SSE-safe guard: automatically invalidate an open merge confirmation if the PR becomes
	// ineligible OR its expected head / base branch changes (P1 #8)!
	$effect(() => {
		const cur = confirmingMerge;
		if (!cur) return;
		const row = allRows.find((r) => r.pr.id === cur.prId);
		if (!isConfirmingMergeStillValid(cur, row, missionStore.canMutate)) {
			resetMergeConfirmation();
		}
	});

	const BUCKETS: ReadonlyArray<{ id: PrStatusBucket; label: string }> = [
		{ id: 'all', label: 'All' },
		{ id: 'open', label: 'Open' },
		{ id: 'attention', label: 'Needs Attention' },
		{ id: 'merged', label: 'Merged' },
		{ id: 'closed', label: 'Closed' }
	];

	function prStateBadgeClass(state: ChangePrState): string {
		switch (state) {
			case 'merged':
				return 'border-ctp-mauve/50 bg-ctp-mauve/15 text-ctp-mauve';
			case 'approved':
				return 'border-ctp-green/50 bg-ctp-green/15 text-ctp-status-green';
			case 'checks_failed':
			case 'changes_requested':
				return 'border-ctp-red/50 bg-ctp-red/15 text-ctp-status-red';
			case 'closed_without_merge':
				return 'border-ctp-surface2 bg-ctp-surface0 text-ctp-subtext0';
			case 'draft':
				return 'border-ctp-surface1 bg-ctp-base text-ctp-overlay1';
			default:
				return 'border-ctp-blue/50 bg-ctp-blue/15 text-ctp-blue';
		}
	}

	function formatPrState(state: ChangePrState): string {
		return state.replace(/_/g, ' ');
	}

	function formatRelative(tsMs: number | null | undefined): string {
		if (!tsMs) return 'never polled';
		const sec = Math.max(0, Math.floor((Date.now() - tsMs) / 1000));
		if (sec < 60) return `${sec}s ago`;
		const min = Math.floor(sec / 60);
		if (min < 60) return `${min}m ago`;
		const hr = Math.floor(min / 60);
		if (hr < 24) return `${hr}h ago`;
		return `${Math.floor(hr / 24)}d ago`;
	}

	async function handlePollAll() {
		if (pollingAll || !missionStore.canMutate || !prPluginActive) return;
		pollingAll = true;
		try {
			await missionStore.pollAllPrs({
				project_id: projectId !== 'all' ? projectId : undefined
			});
		} finally {
			pollingAll = false;
		}
	}

	async function handlePollSingle(prId: string) {
		if (pollingPrIds.has(prId) || !missionStore.canMutate || !prPluginActive) return;
		const next = new Set(pollingPrIds);
		next.add(prId);
		pollingPrIds = next;
		try {
			await missionStore.pollSinglePr(prId);
		} finally {
			const done = new Set(pollingPrIds);
			done.delete(prId);
			pollingPrIds = done;
		}
	}

	async function handleConfirmMerge(pinned: PinnedMergeConfirmation) {
		const prId = pinned.prId;
		if (mergingPrIds.has(prId) || !missionStore.canMutate) return;
		const currentRow = allRows.find((r) => r.pr.id === prId);
		if (!isConfirmingMergeStillValid(pinned, currentRow, missionStore.canMutate)) {
			if (confirmingMerge?.prId === prId) {
				resetMergeConfirmation();
			}
			return;
		}
		// Submit STRICTLY the SHA captured when the operator opened confirmation!
		const targetSha = pinned.expectedHeadSha;
		const mode = mergeModeOverride || undefined;
		const title = mergeCommitTitle.trim() || undefined;
		const msg = mergeCommitMessage.trim() || undefined;
		const next = new Set(mergingPrIds);
		next.add(prId);
		mergingPrIds = next;
		mergeErrorByPr = { ...mergeErrorByPr, [prId]: '' };
		try {
			const res = await missionStore.mergePr(prId, targetSha, mode, title, msg);
			if (res.ok) {
				if (confirmingMerge?.prId === prId && confirmingMerge.expectedHeadSha === targetSha) {
					resetMergeConfirmation();
				}
			} else {
				mergeErrorByPr = { ...mergeErrorByPr, [prId]: res.error };
			}
		} finally {
			const done = new Set(mergingPrIds);
			done.delete(prId);
			mergingPrIds = done;
		}
	}
</script>

{#snippet conflictBadge()}
	<span class="rounded border border-ctp-red/50 bg-ctp-red/15 px-1.5 py-0.5 text-[10px] font-semibold text-ctp-status-red">
		Merge Conflict
	</span>
{/snippet}

<div class="space-y-4 w-full">
	<header class="flex flex-wrap items-end justify-between gap-3">
		<div>
			<h1 class="text-lg font-semibold text-ctp-text">PR Registry</h1>
			<p class="text-xs text-ctp-subtext0">
				All factory-created pull requests grouped by project, with stacked lineage, on-demand Scan / Poll Now, and head-SHA-pinned Active Merge.
			</p>
		</div>
		<div class="flex flex-wrap items-center gap-2 text-xs">
			<button
				type="button"
				disabled={pollingAll || !missionStore.canMutate || !prPluginActive}
				onclick={() => void handlePollAll()}
				title={prPluginActive
					? 'Immediately poll all open active-plan PRs (bypasses 90s watcher backoff)'
					: 'Configure a PR plugin profile in Factory Hub to enable live PR polling'}
				class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed"
			>
				{pollingAll ? 'Polling…' : '↻ Poll All Open PRs'}
			</button>
			<a
				href="/"
				class="rounded-md border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-3 py-1.5 text-ctp-subtext1 hover:text-ctp-text"
			>
				← Swimlane Board
			</a>
		</div>
	</header>

	{#if !prPluginActive}
		<div class="rounded-xl border border-ctp-yellow/50 bg-ctp-yellow/12 px-4 py-3 text-xs text-ctp-status-yellow">
			<strong>No external PR sensor plugin is active.</strong> Configure a declarative PR plugin profile in
			<a class="underline" href="/hub?tab=nodes">Factory Hub → Nodes</a> to enable live
			<strong>Poll Now</strong> and <strong>Active Merge</strong>. Stored PR records and links remain browsable below.
		</div>
	{/if}

	<!-- View Mode Switcher (Track 2C: All PRs vs Ordered Stack Merge Queue) -->
	<div class="flex flex-wrap items-center justify-between gap-2">
		<div class="inline-flex rounded-lg border border-ctp-surface1 bg-ctp-mantle p-0.5 text-xs" role="tablist" aria-label="PR Registry view">
			<button
				type="button"
				role="tab"
				aria-selected={viewMode === 'registry'}
				onclick={() => (viewMode = 'registry')}
				class="rounded-md px-3 py-1 font-medium transition cursor-pointer {viewMode === 'registry'
					? 'bg-ctp-lavender/20 text-ctp-lavender'
					: 'text-ctp-subtext1 hover:text-ctp-text'}"
			>
				All PRs
				<span class="ml-1 font-mono text-[10px] opacity-80">{allRows.length}</span>
			</button>
			<button
				type="button"
				role="tab"
				aria-selected={viewMode === 'queue'}
				onclick={() => (viewMode = 'queue')}
				class="rounded-md px-3 py-1 font-medium transition cursor-pointer {viewMode === 'queue'
					? 'bg-ctp-lavender/20 text-ctp-lavender'
					: 'text-ctp-subtext1 hover:text-ctp-text'}"
			>
				Stack Merge Queue
				<span class="ml-1 font-mono text-[10px] opacity-80">{stackQueues.length}</span>
			</button>
		</div>
	</div>

	{#if listState === 'no_projects'}
		<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-8 text-center space-y-2 text-xs text-ctp-subtext1">
			<h2 class="text-sm font-semibold text-ctp-text">Track pull requests for your repositories</h2>
			<p>
				<a class="text-ctp-lavender hover:underline" href="/hub?tab=projects">Add your first project</a>
				and <a class="text-ctp-lavender hover:underline" href="/hub?tab=nodes">configure a PR plugin profile</a> for live updates.
			</p>
		</section>
	{:else if listState === 'no_items'}
		<p class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-8 text-center text-xs text-ctp-subtext1">
			No pull requests opened yet. <a class="text-ctp-lavender hover:underline" href="/">Start a requirement on the board</a> with pull request delivery.
		</p>
	{:else if viewMode === 'queue'}
		<!-- Track 2C: Ordered Parent→Child Stack Merge Queue / Inbox -->
		{#if listState === 'filter_mismatch'}
			<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-8 text-center space-y-2 text-xs text-ctp-subtext0">
				<div class="font-medium text-ctp-text">No active open remote PR stacks match this view.</div>
				{#if projectId !== 'all'}
					<button type="button" class="text-ctp-lavender hover:underline cursor-pointer" onclick={() => (projectId = 'all')}>Show all projects</button>
				{/if}
				<p class="text-[11px] text-ctp-overlay1">
					Open pull requests from active Plans appear here in strict parent → child merge order with 1-click Merge Next and opt-in Auto-Merge Stack.
				</p>
			</div>
		{:else}
			<div class="space-y-4">
				{#each stackQueues as q (q.runId)}
					{@const togglingAuto = togglingAutoMergeRuns.has(q.runId)}
					{@const nextRow = q.nextMergeableRow}
					<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-hidden">
						<header class="flex flex-wrap items-center justify-between gap-3 border-b border-ctp-surface0 bg-ctp-base/60 px-4 py-3">
							<div class="min-w-0 space-y-0.5">
								<div class="flex flex-wrap items-center gap-2">
									<span class="font-mono text-[10px] uppercase tracking-wider text-ctp-overlay1">
										{q.projectName}
									</span>
									<a
										href="/runs/{q.runId}"
										class="text-sm font-semibold text-ctp-text hover:text-ctp-lavender truncate"
									>
										{q.runTitle}
									</a>
									<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.2 font-mono text-[10px] text-ctp-subtext1">
										plan v{q.planVersion} · {q.mergedCount}/{q.totalCount} merged
									</span>
									{#if q.isStacked}
										<span class="rounded border border-ctp-teal/40 bg-ctp-teal/15 px-1.5 py-0.2 font-mono text-[10px] text-ctp-teal">
											stacked
										</span>
									{/if}
								</div>
								{#if q.pauseReason}
									<p class="text-[11px] text-ctp-status-yellow">
										{q.autoMergeEnabled ? 'Auto-Merge paused: ' : ''}{q.pauseReason}
									</p>
								{/if}
							</div>

							<div class="flex flex-wrap items-center gap-2 text-xs">
								<label
									class="inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-[11px] cursor-pointer select-none {q.autoMergeEnabled
										? 'border-ctp-green/50 bg-ctp-green/12 text-ctp-status-green font-semibold'
										: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}"
									title="Opt-in parent→child auto-merge when CI & approval policy pass. Pauses immediately on conflict, review comment, CI failure, or Human Takeover."
								>
									<input
										type="checkbox"
										checked={q.autoMergeEnabled}
										disabled={!missionStore.canMutate || !prPluginActive || togglingAuto}
										onchange={() => void handleToggleAutoMerge(q.runId, !q.autoMergeEnabled)}
										class="accent-ctp-green"
									/>
									<span>{q.autoMergeEnabled ? 'Auto-Merge ON' : 'Auto-Merge Stack'}</span>
								</label>

								{#if nextRow && nextRow.mergeHeadSha}
									<button
										type="button"
										disabled={!missionStore.canMutate || !prPluginActive || mergingPrIds.has(nextRow.pr.id)}
										onclick={() => {
											openMergeConfirmation({
												prId: nextRow.pr.id,
												expectedHeadSha: nextRow.mergeHeadSha!,
												baseBranch: nextRow.pr.base_branch
											});
										}}
										class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
									>
										{mergingPrIds.has(nextRow.pr.id)
											? 'Merging…'
											: `Merge Next (#${nextRow.pr.pr_number ?? '?'})`}
									</button>
								{/if}
							</div>
						</header>

						{#if nextRow && confirmingMerge?.prId === nextRow.pr.id}
							<div class="border-b border-ctp-lavender/40 bg-ctp-lavender/10 px-4 py-3 space-y-2 text-xs">
								<div class="flex flex-wrap items-center justify-between gap-2">
									<div>
										<strong class="text-ctp-text">
											Confirm Merge Next: PR #{nextRow.pr.pr_number} ({nextRow.pr.repo_slug})
										</strong>
										<span class="ml-2 font-mono text-[11px] text-ctp-subtext1">
											{nextRow.pr.branch} → {nextRow.pr.base_branch} @ {confirmingMerge.expectedHeadSha.slice(0, 8)}
										</span>
									</div>
									<div class="flex items-center gap-2">
										<select
											bind:value={mergeModeOverride}
											aria-label="Merge strategy override"
											class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-text"
										>
											<option value="">Workflow default</option>
											<option value="squash">Squash</option>
											<option value="merge">Merge commit</option>
											<option value="rebase">Rebase</option>
										</select>
										<button
											type="button"
											disabled={mergingPrIds.has(nextRow.pr.id)}
											onclick={() => confirmingMerge && void handleConfirmMerge(confirmingMerge)}
											class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
										>
											Confirm Merge
										</button>
										<button
											type="button"
											onclick={resetMergeConfirmation}
											class="rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1 text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
										>
											Cancel
										</button>
									</div>
								</div>
								<div class="grid gap-1.5 sm:grid-cols-2">
									<input
										type="text"
										bind:value={mergeCommitTitle}
										placeholder="Optional merge commit subject…"
										class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-text placeholder:text-ctp-overlay0"
									/>
									<input
										type="text"
										bind:value={mergeCommitMessage}
										placeholder="Optional merge commit message body…"
										class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-text placeholder:text-ctp-overlay0"
									/>
								</div>
								{#if mergeErrorByPr[nextRow.pr.id]}
									<p class="text-[11px] text-ctp-status-red">{mergeErrorByPr[nextRow.pr.id]}</p>
								{/if}
							</div>
						{/if}

						<ol class="divide-y divide-ctp-surface0/70">
							{#each q.rows as row, idx (row.pr.id)}
								{@const isNext = nextRow?.pr.id === row.pr.id}
								{@const safeExternalUrl =
									row.pr.pr_url && row.pr.pr_url.startsWith('https://') ? row.pr.pr_url : null}
								<li
									class="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 text-xs {isNext
										? 'bg-ctp-green/5'
										: ''}"
									style={row.stackDepth > 0
										? `padding-left: ${16 + Math.min(row.stackDepth, 4) * 20}px`
										: undefined}
								>
									<div class="flex flex-wrap items-center gap-2 min-w-0">
										<span class="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded-full border border-ctp-surface1 bg-ctp-base font-mono text-[10px] text-ctp-subtext1">
											{idx + 1}
										</span>
										<span class="font-mono text-[11px] text-ctp-lavender font-semibold">
											{row.pr.repo_slug}#{row.pr.pr_number ?? '?'}
										</span>
										{#if safeExternalUrl}
											<a
												href={safeExternalUrl}
												target="_blank"
												rel="noopener noreferrer"
												class="font-medium text-ctp-text hover:text-ctp-lavender truncate max-w-[340px]"
											>
												{row.pr.pr_title || row.changeTitle} ↗
											</a>
										{:else}
											<span class="font-medium text-ctp-text truncate max-w-[340px]">
												{row.pr.pr_title || row.changeTitle}
											</span>
										{/if}
										<span class="font-mono text-[10px] text-ctp-overlay1">
											{row.pr.branch} → {row.pr.base_branch}
										</span>
									</div>
									<div class="flex flex-wrap items-center gap-1.5">
										{#if isNext}
											<span class="rounded border border-ctp-green/50 bg-ctp-green/15 px-1.5 py-0.2 font-mono text-[10px] text-ctp-status-green font-semibold">
												head · ready
											</span>
										{/if}
										<span
											class="rounded border px-1.5 py-0.2 font-mono text-[10px] {prStateBadgeClass(row.pr.state)}"
										>
											{formatPrState(row.pr.state)}
										</span>
										{#if row.isActivePlan && isPrConflicting(row.pr)}
											{@render conflictBadge()}
										{:else if row.pr.restack_state !== 'idle' && row.pr.restack_state !== 'conflict'}
											<span class="rounded border border-ctp-yellow/50 bg-ctp-yellow/15 px-1.5 py-0.2 font-mono text-[10px] text-ctp-status-yellow">
												restack: {row.pr.restack_state}
											</span>
										{/if}
									</div>
								</li>
							{/each}
						</ol>
					</section>
				{/each}
			</div>
		{/if}
	{:else}
	<!-- Filter Bar -->
	<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5 space-y-3">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<div class="flex flex-wrap items-center gap-1.5" role="group" aria-label="Filter PRs by status">
				{#each BUCKETS as b (b.id)}
					{@const active = bucket === b.id}
					<button
						type="button"
						aria-pressed={active}
						onclick={() => (bucket = b.id)}
						class="inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs transition cursor-pointer {active
							? 'border-ctp-lavender/50 bg-ctp-lavender/18 text-ctp-lavender font-semibold'
							: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1 hover:text-ctp-text hover:bg-ctp-surface0'}"
					>
						<span>{b.label}</span>
						<span class="rounded bg-ctp-mantle/80 px-1.5 py-0.2 font-mono text-[10px]">
							{bucketCounts[b.id]}
						</span>
					</button>
				{/each}
			</div>

			<div class="flex flex-wrap items-center gap-3">
				<label class="inline-flex items-center gap-1.5 text-[11px] text-ctp-subtext1 cursor-pointer select-none">
					<input type="checkbox" bind:checked={includeSuperseded} class="accent-ctp-lavender" />
					<span>Include superseded plans</span>
				</label>
				{#if hiddenCount > 0 || includeHidden}
					<label class="inline-flex items-center gap-1.5 text-[11px] text-ctp-subtext1 cursor-pointer select-none">
						<input type="checkbox" bind:checked={includeHidden} class="accent-ctp-lavender" />
						<span>Show hidden ({hiddenCount})</span>
					</label>
				{/if}
			</div>
		</div>

		<div class="grid gap-2 sm:grid-cols-2 lg:grid-cols-3 text-xs">
			<label class="block">
				<span class="sr-only">Search pull requests</span>
				<input
					type="search"
					bind:value={query}
					placeholder="Search PR title, #number, repo, branch, task…"
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text placeholder:text-ctp-overlay0"
				/>
			</label>

			<label class="block">
				<span class="sr-only">Filter by project</span>
				<select
					bind:value={projectId}
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text"
				>
					<option value="all">All projects ({missionStore.snapshot.projects.length})</option>
					{#each missionStore.snapshot.projects as p (p.id)}
						<option value={p.id}>{p.name}</option>
					{/each}
				</select>
			</label>
		</div>
	</section>

	{#if listState === 'filter_mismatch'}
		<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-8 text-center space-y-2 text-xs text-ctp-subtext0">
			<div class="font-medium text-ctp-text">No factory pull requests match the current filters.</div>
			{#if query || projectId !== 'all' || bucket !== 'all' || !includeSuperseded || !includeHidden}
				<button
					type="button"
					onclick={() => {
						query = '';
						projectId = 'all';
						bucket = 'all';
						includeSuperseded = true;
						includeHidden = true;
					}}
					class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1 text-ctp-text cursor-pointer"
				>
					Show all PRs
				</button>
			{/if}
		</div>
	{:else}
		<div class="space-y-4">
			{#each projectGroups as group (group.projectId)}
				<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-hidden">
					<header class="flex flex-wrap items-center justify-between gap-2 border-b border-ctp-surface0 bg-ctp-base/60 px-4 py-2.5">
						<div class="flex items-center gap-2">
							<h2 class="text-sm font-semibold text-ctp-text">{group.projectName}</h2>
							<span class="font-mono text-[10px] text-ctp-overlay1">
								{group.openCount} open · {group.mergedCount} merged · {group.rows.length} shown
							</span>
						</div>
						<a
							href="/hub?tab=projects"
							class="text-[11px] text-ctp-subtext0 hover:text-ctp-lavender"
						>
							Project Settings →
						</a>
					</header>

					<div class="divide-y divide-ctp-surface0/70">
						{#each group.rows as row (row.pr.id)}
							{@const isPolling = pollingPrIds.has(row.pr.id)}
							{@const isMerging = mergingPrIds.has(row.pr.id)}
							{@const safeExternalUrl =
								row.pr.pr_url && row.pr.pr_url.startsWith('https://') ? row.pr.pr_url : null}
							<article
								class="p-3.5 space-y-2 transition hover:bg-ctp-base/40"
								style={row.stackDepth > 0 ? `padding-left: ${14 + Math.min(row.stackDepth, 4) * 20}px` : undefined}
							>
								<div class="flex flex-wrap items-start justify-between gap-3">
									<div class="min-w-0 flex-1 space-y-1">
										<div class="flex flex-wrap items-center gap-1.5 text-[10px]">
											{#if row.stackDepth > 0}
												<span class="font-mono text-ctp-lavender" title="Stacked child PR">
													↳ stacked on {row.parentPrNumber ? `#${row.parentPrNumber}` : 'parent'}
												</span>
											{/if}
											<span class="rounded border px-1.5 py-0.2 font-mono uppercase {prStateBadgeClass(row.pr.state)}">
												{formatPrState(row.pr.state)}
											</span>
											<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.2 font-mono text-ctp-subtext1">
												{row.pr.repo_slug}
											</span>
											{#if row.pr.delivery_mode === 'local_merge'}
												<span class="rounded border border-ctp-teal/50 bg-ctp-teal/15 px-1.5 py-0.2 font-mono text-ctp-teal">
													local merge
												</span>
											{:else if row.pr.delivery_mode === 'local_branch'}
												<span class="rounded border border-ctp-sky/50 bg-ctp-sky/15 px-1.5 py-0.2 font-mono text-ctp-sky">
													local branch
												</span>
											{/if}
											{#if row.pr.pr_number != null}
												{#if safeExternalUrl}
													<a
														href={safeExternalUrl}
														target="_blank"
														rel="noopener noreferrer"
														class="font-mono font-semibold text-ctp-blue hover:underline"
													>
														PR #{row.pr.pr_number} ↗
													</a>
												{:else}
													<span class="font-mono font-semibold text-ctp-text">
														PR #{row.pr.pr_number}
													</span>
												{/if}
											{/if}
											{#if !row.isActivePlan}
												<span class="rounded border border-ctp-surface2 bg-ctp-surface0 px-1.5 py-0.2 text-ctp-overlay1">
													Superseded Plan v{row.planVersion}
												</span>
											{/if}
											{#if row.isActivePlan && isPrConflicting(row.pr)}
												{@render conflictBadge()}
											{:else if row.pr.restack_state !== 'idle' && row.pr.restack_state !== 'conflict'}
												<span class="rounded border border-ctp-yellow/50 bg-ctp-yellow/15 px-1.5 py-0.2 font-mono text-ctp-status-yellow">
													restack: {row.pr.restack_state}
												</span>
											{/if}
											{#if row.pr.checks_summary && row.pr.checks_summary.total > 0}
												{@const cs = row.pr.checks_summary}
												<span
													class="rounded border px-1.5 py-0.2 font-mono {cs.failed > 0
														? 'border-ctp-red/45 bg-ctp-red/12 text-ctp-status-red'
														: cs.pending > 0
															? 'border-ctp-yellow/45 bg-ctp-yellow/12 text-ctp-status-yellow'
															: 'border-ctp-green/45 bg-ctp-green/12 text-ctp-status-green'}"
												>
													CI: {cs.passed}/{cs.total} passed{cs.failed > 0
														? ` · ${cs.failed} failed`
														: cs.pending > 0
															? ` · ${cs.pending} pending`
															: ''}
												</span>
											{/if}
										</div>

										<div class="text-xs font-semibold text-ctp-text">
											{row.pr.pr_title ?? row.changeTitle}
										</div>

										<div class="flex flex-wrap items-center gap-2 text-[11px] text-ctp-subtext0">
											<span>
												Task:
												<a
													href="/runs/{encodeURIComponent(row.pr.run_id)}"
													class="text-ctp-subtext1 hover:text-ctp-lavender hover:underline"
												>
													{row.runTitle}
												</a>
											</span>
											<span>·</span>
											<span class="font-mono text-[10.5px]">
												{row.pr.branch} → {row.pr.base_branch}
											</span>
											<span>·</span>
											<span class="font-mono text-[10px] text-ctp-overlay1">
												polled {formatRelative(row.pr.last_polled_at_ms)}
											</span>
										</div>

										{#if row.pr.last_poll_error}
											<div class="rounded border border-ctp-red/40 bg-ctp-red/10 px-2 py-1 text-[10.5px] text-ctp-status-red">
												Last poll error: {row.pr.last_poll_error}
											</div>
										{/if}
									</div>

									<div class="shrink-0 flex flex-wrap items-center gap-1.5 text-[11px]">
										{#if safeExternalUrl}
											<a
												href={safeExternalUrl}
												target="_blank"
												rel="noopener noreferrer"
												class="rounded-md border border-ctp-blue/45 bg-ctp-blue/10 hover:bg-ctp-blue/20 px-2.5 py-1 text-ctp-blue font-medium"
											>
												Open External ↗
											</a>
										{/if}
										<a
											href="/?run={encodeURIComponent(row.pr.run_id)}"
											class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-ctp-subtext1 hover:text-ctp-text"
										>
											Drawer
										</a>
										{#if row.pr.pr_number != null}
											<button
												type="button"
												aria-label={`Poll PR #${row.pr.pr_number} in ${row.pr.repo_slug}`}
												disabled={isPolling || !missionStore.canMutate || !prPluginActive}
												onclick={() => void handlePollSingle(row.pr.id)}
												class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-ctp-text cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed"
											>
												{isPolling ? 'Polling…' : '↻ Poll'}
											</button>
										{/if}
										<button
											type="button"
											disabled={!missionStore.canMutate}
											onclick={() => void missionStore.hidePr(row.pr.id, row.pr.hidden_at_ms == null)}
											title={row.pr.hidden_at_ms != null
												? 'Restore PR to default list'
												: 'Hide PR from default list'}
											class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-ctp-subtext0 hover:text-ctp-text cursor-pointer disabled:opacity-45"
										>
											{row.pr.hidden_at_ms != null ? 'Unhide' : 'Hide'}
										</button>
										{#if row.pr.state !== 'merged' && row.pr.state !== 'closed_without_merge'}
											{@const isConfirmingThis = confirmingMerge?.prId === row.pr.id}
											<button
												type="button"
												aria-label={`Merge ${row.pr.pr_number != null ? `PR #${row.pr.pr_number}` : row.pr.id} in ${row.pr.repo_slug}`}
												aria-expanded={isConfirmingThis}
												disabled={!row.canActiveMerge || isMerging || !missionStore.canMutate}
												title={row.activeMergeBlockedReason ??
													`Head-SHA-pinned Active Merge (${row.mergeHeadSha?.slice(0, 8)})`}
												onclick={() => {
													if (isConfirmingThis) {
														resetMergeConfirmation();
													} else if (row.mergeHeadSha) {
														openMergeConfirmation({
															prId: row.pr.id,
															expectedHeadSha: row.mergeHeadSha,
															baseBranch: row.pr.base_branch
														});
													}
												}}
												class="rounded-md px-2.5 py-1 font-semibold cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed {row.canActiveMerge
													? 'bg-ctp-green/85 hover:bg-ctp-green text-ctp-crust'
													: 'border border-ctp-surface1 bg-ctp-base text-ctp-overlay1'}"
											>
												{isMerging ? 'Merging…' : 'Merge'}
											</button>
										{/if}
									</div>
								</div>

								<div class="flex flex-wrap items-center gap-1.5 pt-1">
									<CopyPill label="branch" value={row.pr.branch} compact />
									{#if row.mergeHeadSha}
										<CopyPill
											label="head"
											value={row.mergeHeadSha}
											displayValue={row.mergeHeadSha.slice(0, 10)}
											compact
										/>
									{/if}
									{#if row.activeMergeBlockedReason && row.pr.state !== 'merged' && row.pr.state !== 'closed_without_merge'}
										<span class="text-[10.5px] text-ctp-overlay1">
											Merge gate: {row.activeMergeBlockedReason}
										</span>
									{/if}
								</div>

								{#if mergeErrorByPr[row.pr.id]}
									<div
										role="alert"
										class="rounded border border-ctp-red/45 bg-ctp-red/12 px-2.5 py-1.5 text-[11px] text-ctp-status-red"
									>
										{mergeErrorByPr[row.pr.id]}
									</div>
								{/if}

								{#if confirmingMerge && confirmingMerge.prId === row.pr.id && isConfirmingMergeStillValid(confirmingMerge, row, missionStore.canMutate)}
									{@const pinned = confirmingMerge}
									<div class="rounded-lg border border-ctp-green/45 bg-ctp-green/10 p-2.5 space-y-2 text-xs">
										<div class="flex flex-wrap items-center gap-2">
											<span class="font-medium text-ctp-status-green">
												Merge PR #{row.pr.pr_number} @
												<code class="font-mono">{pinned.expectedHeadSha.slice(0, 10)}</code> →
												<code class="font-mono">{pinned.baseBranch}</code>
											</span>
											<select
												aria-label={`Merge mode for PR #${row.pr.pr_number} in ${row.pr.repo_slug}`}
												bind:value={mergeModeOverride}
												class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-text"
											>
												<option value="">Workflow default</option>
												<option value="squash">Squash</option>
												<option value="merge">Merge commit</option>
												<option value="rebase">Rebase</option>
											</select>
											<button
												type="button"
												aria-label={`Confirm merge of PR #${row.pr.pr_number} in ${row.pr.repo_slug}`}
												disabled={isMerging}
												onclick={() => void handleConfirmMerge(pinned)}
												class="rounded bg-ctp-green/90 hover:bg-ctp-green px-3 py-1 text-[11px] font-semibold text-ctp-crust cursor-pointer disabled:opacity-50"
											>
												{isMerging ? 'Merging…' : 'Confirm Merge'}
											</button>
											<button
												type="button"
												onclick={resetMergeConfirmation}
												class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
											>
												Cancel
											</button>
										</div>
										<div class="grid gap-1.5 sm:grid-cols-2">
											<input
												type="text"
												bind:value={mergeCommitTitle}
												placeholder="Optional merge commit subject…"
												class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-text placeholder:text-ctp-overlay0"
											/>
											<input
												type="text"
												bind:value={mergeCommitMessage}
												placeholder="Optional merge commit message body…"
												class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-text placeholder:text-ctp-overlay0"
											/>
										</div>
									</div>
								{/if}
							</article>
						{/each}
					</div>
				</section>
			{/each}
		</div>
	{/if}
	{/if}
</div>
