<script lang="ts">
	import { page } from '$app/state';
	import { partitionArchive, type ArchiveFilters } from '$lib/archive';
	import { activePlanPrsForRun } from '$lib/attention';
	import StartOrResubmitRequirementModal from '$lib/components/StartOrResubmitRequirementModal.svelte';
	import { classifyList } from '$lib/empty-states';
	import type { Requirement } from '$lib/generated';
	import { sourcePlugin } from '$lib/intake';
	import { missionStore } from '$lib/store.svelte';

	const snapshot = $derived(missionStore.snapshot);
	let tab = $state<'runs' | 'requirements'>('runs');
	let projectId = $derived(page.url.searchParams.get('project') ?? '');
	let query = $state('');
	let range = $state<ArchiveFilters['range']>('all');
	let previewId = $state<string>();
	let resubmit = $state<{ parentRunId?: string; requirement?: Requirement }>();
	let restoring = $state<string>();

	const archive = $derived(partitionArchive(snapshot));
	const visible = $derived(partitionArchive(snapshot, { projectId, query, range }));
	const listState = $derived(classifyList(snapshot.projects.length, archive[tab].length, visible[tab].length));
	const preview = $derived(archive.requirements.find((req) => req.id === previewId));
	const projects = $derived(new Map(snapshot.projects.map((p) => [p.id, p.name])));
	const requirements = $derived(new Map(snapshot.requirements.map((req) => [req.id, req])));
	const costs = $derived(new Map(snapshot.telemetry_summaries?.map((s) => [s.run_id, s.total_cost_usd])));
	const artifactCounts = $derived.by(() => {
		const attempts = new Map(snapshot.stage_attempts.map((a) => [a.id, a.run_id]));
		const counts = new Map<string, number>();
		for (const artifact of snapshot.artifacts) {
			const id = attempts.get(artifact.attempt_id);
			if (id) counts.set(id, (counts.get(id) ?? 0) + 1);
		}
		return counts;
	});

	function resetFilters() {
		projectId = '';
		query = '';
		range = 'all';
	}

	async function restore(id: string) {
		if (restoring) return;
		restoring = id;
		try {
			if (tab === 'runs') await missionStore.archiveRun(id, true);
			else await missionStore.unarchiveRequirement(id);
		} finally {
			restoring = undefined;
		}
	}

	function openDrawer(dialog: HTMLDialogElement) {
		dialog.showModal();
	}
</script>

<svelte:head><title>Archive · Factory</title></svelte:head>

{#snippet actions(id: string, requirement?: Requirement)}
	<div class="flex items-center gap-2 text-xs">
		<button class="control" disabled={!!restoring} onclick={() => restore(id)}
			title={tab === 'runs' ? 'Restore to Board DONE' : 'Restore to Intake'}>
			{restoring === id ? 'Restoring…' : 'Unarchive'}
		</button>
		<button class="control text-ctp-lavender" disabled={!requirement || restoring === id}
			onclick={() => resubmit = tab === 'runs' ? { parentRunId: id } : { requirement }}>
			Resubmit
		</button>
	</div>
{/snippet}

<div class="w-full space-y-4">
	<header>
		<h1 class="text-xl font-bold text-ctp-text">Archive</h1>
		<p class="text-sm text-ctp-subtext0">
			Unarchive runs to return them to <a href="/">Board DONE</a>, or restore requirements to <a href="/intake">Intake</a>.
		</p>
	</header>
	<div class="flex flex-wrap gap-2 text-xs" role="group" aria-label="Archive type">
		<button class="control" aria-pressed={tab === 'runs'} onclick={() => tab = 'runs'}>
			Archived Runs ({visible.runs.length})
		</button>
		<button class="control" aria-pressed={tab === 'requirements'} onclick={() => tab = 'requirements'}>
			Archived Requirements ({visible.requirements.length})
		</button>
	</div>
	<div class="flex flex-wrap gap-2 text-xs">
		<input class="control min-w-0 grow" type="search" aria-label="Search archive" placeholder="Search titles, IDs, labels…" bind:value={query} />
		<select class="control max-w-full" aria-label="Project" bind:value={projectId}>
			<option value="">All projects</option>
			{#if projectId && !projects.has(projectId)}<option value={projectId}>{projectId}</option>{/if}
			{#each snapshot.projects as project (project.id)}
				<option value={project.id}>{project.name}</option>
			{/each}
		</select>
		<select class="control" aria-label="Time range" bind:value={range}>
			<option value="all">All time</option>
			<option value="24h">Last 24 hours</option>
			<option value="7d">Last 7 days</option>
			<option value="30d">Last 30 days</option>
		</select>
		<button class="control" onclick={resetFilters}>Reset Filters</button>
	</div>
	{#if range !== 'all'}
		<p class="text-xs text-ctp-subtext0">Filtering by {tab === 'runs' ? 'archive date (last update if unavailable)' : 'creation date'}.</p>
	{/if}
	{#if listState !== 'ready'}
		<p class="rounded-lg border border-ctp-surface1 p-6 text-sm text-ctp-subtext0">
			{#if listState === 'no_projects'}
				<a href="/hub?tab=projects">Add your first project</a> to start tracking work.
			{:else if listState === 'no_items'}
				No archived {tab} yet.
			{:else}
				No archived {tab} match these filters.
			{/if}
		</p>
	{:else if tab === 'runs'}
		{#each visible.runs as run (run.id)}
			{@const req = requirements.get(run.requirement_id)}
			{@const cost = costs.get(run.id)}
			<article>
				<div class="min-w-0 flex-1 space-y-1">
					<div class="flex flex-wrap items-center gap-2">
						<span class="font-semibold uppercase text-ctp-subtext1">{run.status}</span>
						{projects.get(req?.project_id ?? '') ?? req?.project_id ?? 'Unknown project'} · {run.workflow_id}
					</div>
					<a class="block text-sm font-semibold" href="/runs/{encodeURIComponent(run.id)}">{req?.title ?? run.id}</a>
					<p>{artifactCounts.get(run.id) ?? 0} artifacts · {cost == null ? 'Cost unavailable' : `${cost.toFixed(4)} USD`}</p>
					<p>Created {new Date(run.created_at_ms).toLocaleString()} · {run.archived_at_ms == null ? 'Updated' : 'Archived'} {new Date(run.archived_at_ms ?? run.updated_at_ms).toLocaleString()}</p>
					{#each activePlanPrsForRun(snapshot, run.id) as pr (pr.id)}
						{#if pr.pr_url?.startsWith('https://')}
							<a class="mr-3" href={pr.pr_url} target="_blank" rel="noopener noreferrer">{pr.repo_slug} #{pr.pr_number} ↗</a>
						{:else if pr.pr_number}
							<span class="mr-3">{pr.repo_slug} #{pr.pr_number}</span>
						{/if}
					{/each}
				</div>
				{@render actions(run.id, req)}
			</article>
		{/each}
	{:else}
		{#each visible.requirements as req (req.id)}
			<article>
				<div class="min-w-0 flex-1 space-y-1">
					<p>{projects.get(req.project_id) ?? req.project_id} · {req.work_kind} · {req.priority} · {sourcePlugin(req)}</p>
					<button class="text-left text-sm font-semibold text-ctp-lavender hover:underline" onclick={() => previewId = req.id}>{req.title}</button>
					<p>Created {new Date(req.created_at_ms).toLocaleString()}</p>
					{#if req.labels.length}<p>Labels: {req.labels.join(', ')}</p>{/if}
				</div>
				{@render actions(req.id, req)}
			</article>
		{/each}
	{/if}
</div>

{#if preview}
	<dialog use:openDrawer onclose={() => previewId = undefined} aria-labelledby="preview-title"
		class="m-0 ml-auto h-dvh max-h-none w-lg max-w-full space-y-4 overflow-y-auto bg-ctp-base p-6 text-sm text-ctp-text backdrop:bg-black/50 [overflow-wrap:anywhere]">
		<form method="dialog" class="flex items-center justify-between gap-2">
			<span class="text-ctp-subtext0">Archived requirement</span>
			<button class="control">Close</button>
		</form>
		<h2 id="preview-title" class="text-lg font-bold">{preview.title}</h2>
		<p>{projects.get(preview.project_id) ?? preview.project_id} · {preview.work_kind} · {preview.priority}</p>
		<p>{sourcePlugin(preview)} · {preview.external_ref?.external_key ?? preview.id}</p>
		<p>Preferred workflow: {preview.preferred_workflow_id ?? 'Project default'}</p>
		<p>Target repositories: {preview.target_repo_ids.join(', ') || 'None'}</p>
		<p class="whitespace-pre-wrap">{preview.description || 'No description.'}</p>
	</dialog>
{/if}

{#if resubmit}
	<StartOrResubmitRequirementModal {...resubmit} onClose={() => resubmit = undefined} />
{/if}

<style>
	.control {
		border: 1px solid var(--ctp-surface1);
		border-radius: 0.375rem;
		background: var(--ctp-base);
		padding: 0.5rem 0.75rem;
	}
	button.control:hover {
		background: var(--ctp-surface0);
	}
	button:disabled {
		opacity: 0.5;
	}
	button[aria-pressed='true'] {
		border-color: var(--ctp-lavender);
		background: var(--ctp-surface0);
		color: var(--ctp-lavender);
	}
	article {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.75rem;
		border: 1px solid var(--ctp-surface0);
		border-radius: 0.5rem;
		background: var(--ctp-mantle);
		padding: 1rem;
		font-size: 0.75rem;
		color: var(--ctp-subtext0);
		overflow-wrap: anywhere;
	}
	@media (max-width: 640px) {
		article {
			flex-direction: column;
			align-items: stretch;
		}
	}
	a {
		color: var(--ctp-lavender);
	}
	a:hover {
		text-decoration: underline;
	}
</style>
