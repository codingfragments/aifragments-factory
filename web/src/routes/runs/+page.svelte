<script lang="ts">
	import { classifyList } from '$lib/empty-states';
	import { formatRunStatus, statusBadgeClasses } from '$lib/board';
	import CopyPill from '$lib/components/CopyPill.svelte';
	import {
		buildRunListRows,
		countRunListStatusBuckets,
		filterAndSortRunRows,
		type RunListSortKey,
		type RunListStatusFilter
	} from '$lib/runs-list';
	import { missionStore } from '$lib/store.svelte';
	import { getWorkKindMeta } from '$lib/workflow-dag';

	let query = $state('');
	let projectId = $state('all');
	let workflowId = $state('all');
	let status = $state<RunListStatusFilter>('all');
	let sort = $state<RunListSortKey>('attention_first');

	let confirmingAbortRunId = $state<string | null>(null);
	let abortReason = $state('');
	let busyRunIds = $state<Set<string>>(new Set());

	const allRows = $derived(buildRunListRows(missionStore.snapshot));
	const workflowIds = $derived(
		[...new Set(missionStore.snapshot.runs.map((r) => r.workflow_id))].sort()
	);
	const statusCounts = $derived(
		countRunListStatusBuckets(allRows, { projectId, workflowId, query })
	);
	const visibleRows = $derived(
		filterAndSortRunRows(allRows, { query, projectId, workflowId, status, sort })
	);
	const listState = $derived(
		classifyList(missionStore.snapshot.projects.length, allRows.length, visibleRows.length)
	);

	// P1 #6: Immediately invalidate stale abort confirmation if SSE transitions that run to terminal/archived!
	$effect(() => {
		const cid = confirmingAbortRunId;
		if (!cid) return;
		const row = allRows.find((r) => r.run.id === cid);
		if (!row || row.isTerminal || row.isArchived || !missionStore.canMutate) {
			confirmingAbortRunId = null;
			abortReason = '';
		}
	});

	const STATUS_TABS: ReadonlyArray<{ id: RunListStatusFilter; label: string }> = [
		{ id: 'all', label: 'All' },
		{ id: 'active', label: 'Active' },
		{ id: 'attention', label: 'Needs Attention' },
		{ id: 'terminal', label: 'Finished' },
		{ id: 'archived', label: 'Archived' }
	];

	function toneBadgeClass(tone: 'red' | 'mauve' | 'yellow' | null): string {
		if (tone === 'red') return 'border-ctp-red/50 bg-ctp-red/15 text-ctp-status-red';
		if (tone === 'mauve') return 'border-ctp-mauve/50 bg-ctp-mauve/15 text-ctp-mauve';
		if (tone === 'yellow') return 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-status-yellow';
		return 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0';
	}

	function setBusy(runId: string, busy: boolean) {
		const next = new Set(busyRunIds);
		if (busy) next.add(runId);
		else next.delete(runId);
		busyRunIds = next;
	}

	async function handleConfirmAbort(runId: string) {
		if (busyRunIds.has(runId) || !missionStore.canMutate) return;
		const currentRow = allRows.find((r) => r.run.id === runId);
		if (!currentRow || currentRow.isTerminal || currentRow.isArchived) {
			if (confirmingAbortRunId === runId) {
				confirmingAbortRunId = null;
				abortReason = '';
			}
			return;
		}
		const reason = abortReason.trim() || undefined;
		setBusy(runId, true);
		try {
			const ok = await missionStore.abortRun(runId, reason);
			if (ok && confirmingAbortRunId === runId) {
				confirmingAbortRunId = null;
				abortReason = '';
			}
		} finally {
			setBusy(runId, false);
		}
	}

	async function handleToggleArchive(runId: string, isArchived: boolean) {
		if (busyRunIds.has(runId)) return;
		setBusy(runId, true);
		try {
			await missionStore.archiveRun(runId, isArchived);
		} finally {
			setBusy(runId, false);
		}
	}

	function formatRelativeTime(tsMs: number): string {
		const deltaSec = Math.max(0, Math.floor((Date.now() - tsMs) / 1000));
		if (deltaSec < 60) return `${deltaSec}s ago`;
		const mins = Math.floor(deltaSec / 60);
		if (mins < 60) return `${mins}m ago`;
		const hrs = Math.floor(mins / 60);
		if (hrs < 24) return `${hrs}h ago`;
		return `${Math.floor(hrs / 24)}d ago`;
	}
</script>

<div class="space-y-4 w-full">
	<header class="flex flex-wrap items-end justify-between gap-3">
		<div>
			<h1 class="text-lg font-semibold text-ctp-text">All Runs</h1>
			<p class="text-xs text-ctp-subtext0">
				Filter, search, inspect, and act on active, finished, and archived Factory runs across all projects.
			</p>
		</div>
		<a
			href="/"
			class="rounded-md border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-3 py-1.5 text-xs text-ctp-subtext1 hover:text-ctp-text"
		>
			← Swimlane Board
		</a>
	</header>

	<!-- Filter & Search Bar -->
	<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5 space-y-3">
		<div class="flex flex-wrap items-center gap-1.5" role="group" aria-label="Filter runs by status">
			{#each STATUS_TABS as tab (tab.id)}
				{@const active = status === tab.id}
				{@const count = statusCounts[tab.id]}
				<button
					type="button"
					aria-pressed={active}
					onclick={() => (status = tab.id)}
					class="inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs transition cursor-pointer {active
						? 'border-ctp-lavender/50 bg-ctp-lavender/18 text-ctp-lavender font-semibold'
						: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1 hover:text-ctp-text hover:bg-ctp-surface0'}"
				>
					<span>{tab.label}</span>
					<span class="rounded bg-ctp-mantle/80 px-1.5 py-0.2 font-mono text-[10px]">
						{count}
					</span>
				</button>
			{/each}
		</div>

		<div class="grid gap-2 sm:grid-cols-2 lg:grid-cols-4 text-xs">
			<label class="block">
				<span class="sr-only">Search runs</span>
				<input
					type="search"
					bind:value={query}
					placeholder="Search title, run ID, branch, PR #…"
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

			<label class="block">
				<span class="sr-only">Filter by workflow</span>
				<select
					bind:value={workflowId}
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text"
				>
					<option value="all">All workflows</option>
					{#each workflowIds as wf (wf)}
						<option value={wf}>{wf}</option>
					{/each}
				</select>
			</label>

			<label class="block">
				<span class="sr-only">Sort runs</span>
				<select
					bind:value={sort}
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text"
				>
					<option value="attention_first">Sort: Attention first</option>
					<option value="updated_desc">Sort: Recently updated</option>
					<option value="created_desc">Sort: Newest created</option>
					<option value="cost_desc">Sort: Highest est. cost</option>
				</select>
			</label>
		</div>
	</section>

	<!-- Runs List -->
	{#if listState === 'no_projects'}
		<p class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-8 text-center text-xs text-ctp-subtext1">
			<a class="text-ctp-lavender hover:underline" href="/hub?tab=projects">Add your first project</a> to start tracking runs.
		</p>
	{:else if listState === 'no_items'}
		<p class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-8 text-center text-xs text-ctp-subtext1">
			No runs yet. <a class="text-ctp-lavender hover:underline" href="/">Start a requirement on the board</a> to see it here.
		</p>
	{:else if listState === 'filter_mismatch'}
		<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-8 text-center space-y-2 text-xs text-ctp-subtext0">
			<div class="font-medium text-ctp-text">No runs match the current filters.</div>
			{#if query || projectId !== 'all' || workflowId !== 'all' || status !== 'all'}
				<button
					type="button"
					onclick={() => {
						query = '';
						projectId = 'all';
						workflowId = 'all';
						status = 'all';
					}}
					class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1 text-ctp-text cursor-pointer"
				>
					Reset filters
				</button>
			{/if}
		</div>
	{:else}
		<div class="space-y-2.5">
			{#each visibleRows as row (row.run.id)}
				{@const workKind = row.requirement ? getWorkKindMeta(row.requirement.work_kind) : null}
				{@const isBusy = busyRunIds.has(row.run.id)}
				<article
					class="rounded-xl border bg-ctp-mantle p-3.5 space-y-2.5 transition {row.needsAttention
						? 'border-ctp-yellow/55'
						: 'border-ctp-surface0 hover:border-ctp-surface1'}"
				>
					<div class="flex flex-wrap items-start justify-between gap-3">
						<div class="min-w-0 flex-1 space-y-1">
							<div class="flex flex-wrap items-center gap-1.5 text-[10px]">
								<span class="font-mono uppercase tracking-wider text-ctp-overlay1">
									{row.projectName}
								</span>
								{#if workKind}
									<span class="rounded border px-1.5 py-0.2 font-mono uppercase {workKind.badgeClass}">
										{workKind.label}
									</span>
								{/if}
								<span class="rounded border px-1.5 py-0.2 font-medium {statusBadgeClasses(row.run.status)}">
									{formatRunStatus(row.run.status)}
								</span>
								{#if row.isArchived}
									<span class="rounded border border-ctp-surface2 bg-ctp-surface0 px-1.5 py-0.2 text-ctp-subtext0">
										Archived
									</span>
								{/if}
								{#if row.attentionLabel}
									<span class="rounded border px-1.5 py-0.2 font-medium {toneBadgeClass(row.attentionTone)}">
										{row.attentionLabel}
									</span>
								{/if}
							</div>

							<div class="flex flex-wrap items-baseline gap-2">
								<a
									href="/runs/{encodeURIComponent(row.run.id)}"
									class="text-sm font-semibold text-ctp-text hover:text-ctp-lavender transition truncate"
								>
									{row.title}
								</a>
								<span class="font-mono text-[10px] text-ctp-overlay1">
									updated {formatRelativeTime(row.run.updated_at_ms)}
								</span>
							</div>

							<div class="flex flex-wrap items-center gap-2 text-[11px] text-ctp-subtext0">
								<span>
									Stage: <strong class="text-ctp-text">{row.display.stageDisplay}</strong>
								</span>
								<span>·</span>
								<span class="font-mono">{row.run.workflow_id}</span>
								<span>·</span>
								<span class="font-mono">{row.run.harness_id} @ {row.run.node_id}</span>
								<span>·</span>
								<span class="font-mono">{row.attemptCount} attempts</span>
								{#if row.commentCount > 0}
									<span>·</span>
									<span class="font-mono">{row.commentCount} comments</span>
								{/if}
								{#if row.costUsd > 0}
									<span>·</span>
									<span class="font-mono text-ctp-green">{row.costUsd.toFixed(4)} USD</span>
								{/if}
							</div>
						</div>

						<div class="shrink-0 flex flex-wrap items-center gap-1.5 text-[11px]">
							<a
								href="/?run={encodeURIComponent(row.run.id)}"
								class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-ctp-subtext1 hover:text-ctp-text"
							>
								Board Drawer
							</a>
							<a
								href="/runs/{encodeURIComponent(row.run.id)}"
								class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1 font-semibold text-ctp-action-primary-text"
							>
								Full View →
							</a>
							{#if row.isTerminal && missionStore.canMutate}
								<button
									type="button"
									disabled={isBusy}
									onclick={() => void handleToggleArchive(row.run.id, row.isArchived)}
									class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-ctp-subtext1 hover:text-ctp-text cursor-pointer disabled:opacity-50"
								>
									{row.isArchived ? 'Restore' : 'Archive'}
								</button>
							{:else if !row.isTerminal && !row.isArchived && missionStore.canMutate}
								<button
									type="button"
									disabled={isBusy}
									onclick={() => {
										confirmingAbortRunId =
											confirmingAbortRunId === row.run.id ? null : row.run.id;
										abortReason = '';
									}}
									class="rounded-md border border-ctp-red/50 bg-ctp-red/12 hover:bg-ctp-red/22 px-2.5 py-1 text-ctp-status-red cursor-pointer disabled:opacity-50"
								>
									Abort
								</button>
							{/if}
						</div>
					</div>

					<!-- 1-click Copy pills & Active-Plan PR links -->
					<div class="flex flex-wrap items-center gap-1.5 pt-1 border-t border-ctp-surface0/70">
						<CopyPill label="run" value={row.copyTargets.runId} compact />
						{#if row.copyTargets.branch}
							<CopyPill label="branch" value={row.copyTargets.branch} compact />
						{/if}
						{#if row.copyTargets.worktree}
							<CopyPill label="cwd" value={row.copyTargets.worktree} compact />
						{/if}
						{#each row.activePlanPrs as pr (pr.id)}
							{#if pr.pr_url && pr.pr_url.startsWith('https://')}
								<a
									href={pr.pr_url}
									target="_blank"
									rel="noopener noreferrer"
									class="rounded border border-ctp-blue/40 bg-ctp-blue/10 px-1.5 py-0.5 font-mono text-[10px] text-ctp-blue hover:underline"
								>
									{pr.repo_slug} #{pr.pr_number} ↗
								</a>
							{:else if pr.pr_number}
								<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0">
									{pr.repo_slug} #{pr.pr_number}
								</span>
							{/if}
						{/each}
					</div>

					{#if confirmingAbortRunId === row.run.id && !row.isTerminal && !row.isArchived && missionStore.canMutate}
						<div class="rounded-lg border border-ctp-red/45 bg-ctp-red/10 p-2.5 flex flex-wrap items-center gap-2 text-xs">
							<span class="font-medium text-ctp-status-red">Confirm abort &amp; archive:</span>
							<input
								type="text"
								bind:value={abortReason}
								placeholder="Optional reason…"
								class="flex-1 min-w-[160px] rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-xs text-ctp-text placeholder:text-ctp-overlay0"
							/>
							<button
								type="button"
								disabled={isBusy}
								onclick={() => void handleConfirmAbort(row.run.id)}
								class="rounded bg-ctp-red/85 hover:bg-ctp-red px-2.5 py-1 text-[11px] font-semibold text-ctp-crust cursor-pointer disabled:opacity-50"
							>
								{isBusy ? 'Aborting…' : 'Confirm Abort'}
							</button>
							<button
								type="button"
								onclick={() => {
									confirmingAbortRunId = null;
									abortReason = '';
								}}
								class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
							>
								Cancel
							</button>
						</div>
					{/if}
				</article>
			{/each}
		</div>
	{/if}
</div>
