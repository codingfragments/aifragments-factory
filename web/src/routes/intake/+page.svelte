<script lang="ts">
	import { page } from '$app/state';
	import { replaceState } from '$app/navigation';
	import { missionStore } from '$lib/store.svelte';
	import { classifyList } from '$lib/empty-states';
	import type { PatchRequirementRequest, Requirement, RequirementPriority } from '$lib/generated';
	import {
		filterIntake,
		queuedRequirements,
		reconcileSelection,
		resolveQueuedWorkflow,
		sourcePlugin,
		type IntakeFilters
	} from '$lib/intake';
	import EditQueuedRequirementModal from '$lib/components/EditQueuedRequirementModal.svelte';
	import StartQueuedRequirementModal from '$lib/components/StartQueuedRequirementModal.svelte';
	import TrackerSyncModal from '$lib/components/TrackerSyncModal.svelte';

	const priorities: RequirementPriority[] = ['urgent', 'high', 'normal', 'low'];
	const snapshot = $derived(missionStore.snapshot);
	const projects = $derived(new Map(snapshot.projects.map((p) => [p.id, p.name])));
	const queue = $derived(queuedRequirements(snapshot));
	const byId = $derived(new Map(queue.map((req) => [req.id, req])));
	const projectId = $derived(page.url.searchParams.get('project') ?? '');
	let query = $state('');
	let priority = $state('');
	let workKind = $state('');
	let label = $state('');
	let source = $state('');
	let sort = $state<IntakeFilters['sort']>('newest');
	const visible = $derived(
		filterIntake(
			queue,
			{ projectId, query, priority, workKind, label, source, sort },
			snapshot.projects
		)
	);
	const listState = $derived(classifyList(projects.size, queue.length, visible.length));
	const workflows = $derived(
		new Map(
			queue.map((req) => [req.id, resolveQueuedWorkflow(req, snapshot, missionStore.workflows)])
		)
	);
	const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });

	function showDrawer(dialog: HTMLDialogElement) {
		dialog.showModal();
	}

	function setProject(id: string) {
		const url = new URL(page.url);
		if (id) url.searchParams.set('project', id);
		else url.searchParams.delete('project');
		replaceState(url, page.state);
	}

	function reset() {
		setProject('');
		query = priority = workKind = label = source = '';
		sort = 'newest';
	}

	// Keep an active option visible even if its last matching row leaves via SSE.
	function options(values: string[], current: string) {
		return [...new Set([...values, current].filter(Boolean))].sort();
	}

	let selected = $state.raw(new Set<string>());
	const visibleSelected = $derived(visible.filter((req) => selected.has(req.id)).length);
	let previewId = $state('');
	const preview = $derived(byId.get(previewId));
	let edit = $state.raw<Requirement | null>(null);
	let configure = $state.raw<Requirement | null>(null);
	let syncing = $state(false);
	let busy = $state(false);
	const disabled = $derived(busy || !missionStore.canMutate);
	let runId = $state('');
	let error = $state('');
	let failures = $state<{ id: string; error?: string }[]>([]);
	let newPriority = $state<RequirementPriority | ''>('');
	let newWorkflow = $state('');

	$effect(() => {
		const remaining = reconcileSelection(selected, queue);
		if (remaining.size !== selected.size) selected = remaining;
		if (previewId && !preview) previewId = '';
	});

	function select(rows: Requirement[], checked: boolean) {
		const next = new Set(selected);
		for (const row of rows) {
			if (checked) next.add(row.id);
			else next.delete(row.id);
		}
		selected = next;
	}

	async function mutate(action: () => Promise<void>) {
		if (disabled) return;
		busy = true;
		error = runId = '';
		failures = [];
		try {
			await action();
		} catch (cause) {
			error = String(cause);
		} finally {
			busy = false;
		}
	}

	function start(req: Requirement) {
		if (
			!workflows.get(req.id)?.ready ||
			!missionStore.workflowsLoaded ||
			missionStore.workflowsError
		) {
			configure = req;
			return;
		}
		void mutate(async () => {
			runId = await missionStore.startQueuedRequirement(req.id);
		});
	}

	function patch(change: PatchRequirementRequest, ids = [...selected]) {
		if (change.archive && !confirm(`Archive ${ids.length} queued requirement(s)?`)) return;
		void mutate(async () => {
			const results = await missionStore.bulkPatchRequirements(ids, change);
			failures = results.filter((row) => row.error !== undefined);
			const next = new Set(selected);
			for (const row of results) if (row.error === undefined) next.delete(row.id);
			selected = next;
		});
	}
</script>

<svelte:head><title>Intake Queue · Factory</title></svelte:head>

<section class="space-y-4 text-sm">
	<header class="flex flex-wrap items-center gap-3">
		<h1 class="text-xl font-semibold">Intake Queue</h1>
		<span class="text-ctp-subtext0">{visible.length} of {queue.length} queued</span>
		<button
			class="primary ml-auto"
			disabled={disabled || !projects.size}
			onclick={() => (syncing = true)}
		>
			Sync Now
		</button>
	</header>

	<div class="flex flex-wrap items-end gap-2">
		<label class="grow">
			Search<input type="search" placeholder="Title, key, description…" bind:value={query} />
		</label>
		<label>
			Project<select value={projectId} onchange={(e) => setProject(e.currentTarget.value)}>
				<option value="">All projects</option>
				{#if projectId && !projects.has(projectId)}<option value={projectId}>
						{projectId}
					</option>{/if}
				{#each projects as [id, name]}<option value={id}>{name}</option>{/each}
			</select>
		</label>
		<label>
			Priority<select bind:value={priority}>
				<option value="">All priorities</option>
				{#each priorities as p}<option>{p}</option>{/each}
			</select>
		</label>
		<label>
			Work kind<select bind:value={workKind}>
				<option value="">All kinds</option>
				{#each options( queue.map((r) => r.work_kind), workKind ) as kind}<option>
						{kind}
					</option>{/each}
			</select>
		</label>
		<label>
			Label<select bind:value={label}>
				<option value="">All labels</option>
				{#each options( queue.flatMap((r) => r.labels), label ) as item}<option>
						{item}
					</option>{/each}
			</select>
		</label>
		<label>
			Source plugin<select bind:value={source}>
				<option value="">All sources</option>
				{#each options(queue.map(sourcePlugin), source) as plugin}<option>{plugin}</option>{/each}
			</select>
		</label>
		<label>
			Sort<select bind:value={sort}>
				<option value="newest">Newest</option><option value="oldest">Oldest</option>
				<option value="priority">Priority</option><option value="title">Title</option>
			</select>
		</label>
		<button onclick={reset}>Reset Filters</button>
	</div>

	{#if selected.size}
		<div class="flex flex-wrap items-center gap-2 rounded-lg bg-ctp-mantle p-2">
			<strong>{selected.size} selected</strong>
			{#if selected.size > visibleSelected}<span>
					({selected.size - visibleSelected} hidden)
				</span>{/if}
			<select aria-label="New priority" bind:value={newPriority}>
				<option value="">Choose priority</option>
				{#each priorities as p}<option>{p}</option>{/each}
			</select>
			<button
				disabled={disabled || !newPriority}
				onclick={() => newPriority && patch({ priority: newPriority })}
			>
				Set Priority
			</button>
			<select aria-label="Preferred workflow" bind:value={newWorkflow}>
				<option value="">Choose workflow</option>
				{#each missionStore.workflows as spec}<option value={spec.id}>{spec.id}</option>{/each}
			</select>
			<button
				disabled={disabled || !missionStore.workflows.some((w) => w.id === newWorkflow)}
				onclick={() => patch({ preferred_workflow_id: newWorkflow })}
			>
				Set Preferred Workflow
			</button>
			<button {disabled} onclick={() => patch({ archive: true })}>Bulk Archive</button>
			<button disabled={busy} onclick={() => (selected = new Set())}>Clear selection</button>
		</div>
	{/if}
	{#if runId}
		<p role="status">Run started. <a href="/runs/{encodeURIComponent(runId)}">View run →</a></p>
	{/if}
	{#if error || failures.length}
		<div role="alert" class="max-h-40 overflow-auto text-ctp-red">
			{error}
			{#each failures as failure}<p>
					{byId.get(failure.id)?.title} ({failure.id}): {failure.error}
				</p>{/each}
		</div>
	{/if}

	{#if listState === 'no_projects'}
		<p><a href="/hub?tab=projects">Add your first project</a> to start queuing requirements.</p>
	{:else if listState === 'no_items'}
		<p>No queued requirements. Sync a tracker or <a href="/">queue work from the board</a>.</p>
	{:else if listState === 'filter_mismatch'}
		<p>
			No queued requirements match these filters. <button onclick={reset}>Reset Filters</button>
		</p>
	{:else}
		<div class="max-h-[70vh] overflow-auto rounded-lg border border-ctp-surface0">
			<table class="w-full text-left text-xs">
				<thead class="sticky top-0 bg-ctp-mantle text-ctp-subtext0">
					<tr>
						<th>
							<input
								type="checkbox"
								aria-label="Select all visible"
								disabled={busy}
								checked={visibleSelected === visible.length}
								indeterminate={visibleSelected > 0 && visibleSelected < visible.length}
								onchange={(e) => select(visible, e.currentTarget.checked)}
							/>
						</th>
						<th>Requirement</th><th>Project / kind</th><th>Priority</th><th>Workflow</th><th>
							Source / created
						</th><th>Actions</th>
					</tr>
				</thead>
				<tbody>
					{#each visible as req (req.id)}
						{@const ref = req.external_ref}
						{@const workflow = workflows.get(req.id)}
						<tr
							class="border-t border-ctp-surface0 hover:bg-ctp-mantle"
							class:bg-ctp-mantle={selected.has(req.id)}
						>
							<td>
								<input
									type="checkbox"
									aria-label="Select {req.title}"
									disabled={busy}
									checked={selected.has(req.id)}
									onchange={(e) => select([req], e.currentTarget.checked)}
								/>
							</td>
							<td class="min-w-60 max-w-96">
								{#if ref?.external_key}
									{#if ref.external_url?.startsWith('https://')}
										<a href={ref.external_url} target="_blank" rel="noopener noreferrer">
											{ref.external_key}
										</a>
									{:else}{ref.external_key}{/if}
								{/if}
								<button
									class="title line-clamp-2"
									title={req.title}
									onclick={() => (previewId = req.id)}
								>
									{req.title}
								</button>
								<div class="truncate text-ctp-subtext0">{req.labels.join(' · ')}</div>
							</td>
							<td>
								{projects.get(req.project_id) ?? req.project_id}<small>{req.work_kind}</small>
							</td>
							<td class:text-ctp-red={req.priority === 'urgent'}>{req.priority}</td>
							<td class="max-w-60">
								{workflow?.id}<small>
									{workflow?.source === 'explicit' ? 'Explicit' : 'Project default'}
								</small>
								{#if workflow?.warning}<span
										class="line-clamp-2 text-ctp-yellow"
										title={workflow.warning}
									>
										⚠ {workflow.warning}
									</span>{/if}
							</td>
							<td>{sourcePlugin(req)}<small>{date.format(req.created_at_ms)}</small></td>
							<td>
								<div class="grid min-w-48 grid-cols-2 gap-1">
									<button class="primary" {disabled} onclick={() => start(req)}>Start Run</button>
									<button {disabled} onclick={() => (configure = req)}>Configure…</button>
									<button {disabled} onclick={() => (edit = req)}>Edit</button>
									<button {disabled} onclick={() => patch({ archive: true }, [req.id])}>
										Archive
									</button>
								</div>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</section>

{#if preview}
	<dialog
		use:showDrawer
		onclose={() => (previewId = '')}
		aria-labelledby="preview-title"
		class="ml-auto h-dvh max-h-none w-lg space-y-4 overflow-auto bg-ctp-base p-6 text-ctp-text backdrop:bg-black/40"
	>
		<button onclick={() => (previewId = '')}>Close</button>
		<h2 id="preview-title" class="text-lg font-semibold">{preview.title}</h2>
		<p>
			{projects.get(preview.project_id)} · {preview.work_kind} · {preview.priority} · {sourcePlugin(
				preview
			)}
		</p>
		<p>{preview.labels.join(' · ')}</p>
		<p>Workflow: {workflows.get(preview.id)?.id}</p>
		{#if workflows.get(preview.id)?.warning}<p class="text-ctp-yellow">
				{workflows.get(preview.id)?.warning}
			</p>{/if}
		<p>Targets: {preview.target_repo_ids.join(', ') || 'None selected'}</p>
		<p class="whitespace-pre-wrap">{preview.description || 'No description'}</p>
	</dialog>
{/if}
{#if edit}<EditQueuedRequirementModal requirement={edit} onClose={() => (edit = null)} />{/if}
{#if configure}
	<StartQueuedRequirementModal
		requirement={configure}
		onStarted={(id) => (runId = id)}
		onClose={() => (configure = null)}
	/>
{/if}
{#if syncing}<TrackerSyncModal
		projectId={projectId || undefined}
		onClose={() => (syncing = false)}
	/>{/if}

<style>
	button,
	select,
	input[type='search'] {
		border: 1px solid var(--ctp-surface1);
		border-radius: 0.4rem;
		padding: 0.35rem 0.55rem;
		background: var(--ctp-base);
		color: var(--ctp-text);
	}
	label,
	small {
		display: block;
		color: var(--ctp-subtext0);
		font-size: 0.75rem;
	}
	select,
	input[type='search'] {
		display: block;
		margin-top: 0.2rem;
		font-size: 0.875rem;
	}
	select {
		max-width: 14rem;
	}
	input[type='search'] {
		width: 100%;
	}
	button:enabled {
		cursor: pointer;
	}
	button:enabled:hover {
		border-color: var(--ctp-lavender);
	}
	button:disabled {
		opacity: 0.5;
	}
	button.primary {
		background: var(--ctp-lavender);
		color: var(--ctp-crust);
		font-weight: 600;
	}
	button.title {
		background: transparent;
		border: none;
		padding: 0;
		font-weight: 600;
		text-align: left;
	}
	button.title:hover,
	a {
		text-decoration: underline;
		color: var(--ctp-lavender);
	}
	th,
	td {
		padding: 0.5rem;
	}
	td,
	dialog {
		overflow-wrap: anywhere;
	}
	td button:not(.title) {
		padding: 0.2rem;
	}
</style>
