<script lang="ts">
	import { onMount } from 'svelte';
	import { missionStore } from '$lib/store.svelte';
	import type { SyncTrackerRequest, SyncTrackerResponse } from '$lib/generated';

	let { projectId, onClose }: { projectId?: string; onClose: () => void } = $props();
	let dialog: HTMLDialogElement;
	let project = $state('');
	let plugin = $state('');
	let config = $state('');
	let limit = $state<number>();
	let targets = $state<string[]>([]);
	let workflow = $state('');
	let reset = $state(false);
	let busy = $state(false);
	let error = $state('');
	let result = $state<SyncTrackerResponse>();
	const trackers = $derived.by(() => {
		const { plugin_profiles, plugins } = missionStore.snapshot;
		const profiles = plugin_profiles.filter((p) => p.kind === 'tracker' && p.enabled);
		return profiles.length
			? profiles
			: plugins.filter(
					(p) =>
						p.status !== 'disabled' &&
						p.capabilities.includes('tracker.poll_issues') &&
						!plugin_profiles.some((profile) => profile.id === p.id && !profile.enabled)
				);
	});

	function storageKey(id: string) {
		return `factory.tracker-sync.${missionStore.staticMode ? 'demo' : 'live'}.${id}`;
	}

	function selectProject(id: string) {
		project = id;
		plugin = config = workflow = '';
		limit = undefined;
		targets = [];
		reset = false;
		if (!id) return;
		try {
			const saved: Partial<SyncTrackerRequest> = JSON.parse(
				localStorage.getItem(storageKey(id)) || '{}'
			);
			if (typeof saved.plugin_id === 'string') plugin = saved.plugin_id;
			if (saved.config && typeof saved.config === 'object') config = JSON.stringify(saved.config);
			if (typeof saved.limit === 'number') limit = saved.limit;
			if (typeof saved.preferred_workflow_id === 'string') workflow = saved.preferred_workflow_id;
			if (Array.isArray(saved.target_repo_ids)) {
				const repos = missionStore.snapshot.repositories.filter((r) => r.project_id === id);
				targets = saved.target_repo_ids.filter((target) => repos.some((r) => r.id === target));
			}
		} catch {
			// Storage may be blocked or contain invalid JSON. Sync still works without it.
		}
	}

	onMount(() => {
		selectProject(projectId ?? '');
		dialog.showModal();
	});

	async function sync(dryRun: boolean) {
		if (busy) return;
		busy = true;
		error = '';
		result = undefined;
		try {
			const filters = JSON.parse(config.trim() || '{}');
			if (!filters || typeof filters !== 'object' || Array.isArray(filters))
				throw new Error('Filters must be a JSON object.');
			const preferences = {
				plugin_id: plugin.trim(),
				config: filters,
				limit: limit ?? null,
				target_repo_ids: targets,
				preferred_workflow_id: workflow || null
			};
			result = await missionStore.syncTracker({
				...preferences,
				project_id: project,
				reset_cursor: reset,
				dry_run: dryRun
			});
			try {
				localStorage.setItem(storageKey(project), JSON.stringify(preferences));
			} catch {
				// A storage failure must not turn a successful sync into a retry.
			}
		} catch (err) {
			error = String(err);
		} finally {
			busy = false;
		}
	}
</script>

<dialog
	bind:this={dialog}
	aria-label="Sync tracker"
	oncancel={(e) => {
		e.preventDefault();
		if (!busy) onClose();
	}}
	class="m-auto max-h-[90vh] w-[min(94vw,32rem)] overflow-auto rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-ctp-crust/80"
>
	<h2 class="mb-4 text-sm font-semibold">
		Sync tracker{missionStore.staticMode ? ' (simulated)' : ''}
	</h2>
	<form
		onsubmit={(event) => {
			event.preventDefault();
			void sync(event.submitter?.getAttribute('value') !== 'sync');
		}}
	>
		<fieldset
			disabled={busy}
			class="space-y-3"
			oninput={() => {
				result = undefined;
				error = '';
			}}
		>
			<label
				>Project
				<select
					required
					value={project}
					onchange={(event) => selectProject(event.currentTarget.value)}
				>
					<option value="">Select a project</option>
					{#each missionStore.snapshot.projects as p (p.id)}<option value={p.id}>{p.name}</option
						>{/each}
				</select>
			</label>
			{#if !trackers.length}
				<p class="text-ctp-subtext0">
					No enabled tracker plugins. <a class="text-ctp-blue underline" href="/hub?tab=nodes"
						>Configure a tracker in Hub</a
					>.
				</p>
			{/if}
			<label>Tracker plugin ID<input required list="tracker-ids" bind:value={plugin} /></label>
			<datalist id="tracker-ids"
				>{#each trackers as tracker (tracker.id)}<option value={tracker.id}>{tracker.name}</option
					>{/each}</datalist
			>
			<label
				>Plugin filters (JSON object, saved locally — no secrets)<textarea
					rows="3"
					bind:value={config}
				></textarea></label
			>
			<label>Issue limit (1–500)<input type="number" min="1" max="500" bind:value={limit} /></label>
			<label
				>Preferred workflow<select bind:value={workflow}>
					<option value="">Project default</option>
					{#if workflow && !missionStore.workflows.some((w) => w.id === workflow)}
						<option value={workflow}>{workflow} (not in catalog)</option>
					{/if}
					{#each missionStore.workflows as w (w.id)}<option value={w.id}>{w.id}</option>{/each}
				</select></label
			>
			{#each missionStore.snapshot.repositories.filter((r) => r.project_id === project) as repo (repo.id)}
				<label
					><input type="checkbox" bind:group={targets} value={repo.id} /> Target {repo.slug}</label
				>
			{/each}
			<label><input type="checkbox" bind:checked={reset} /> Ignore saved cursor</label>
			{#if error}<p role="alert" class="text-ctp-red">{error}</p>{/if}
			{#if result}<p role="status">
					{result.dry_run ? 'Preview' : 'Synced'}: {result.fetched} fetched · {result.created} created
					· {result.updated} updated · {result.skipped} skipped
				</p>{/if}
			<div class="flex items-center justify-end gap-4">
				<button type="button" onclick={onClose}>Close</button>
				<button type="submit" value="preview" disabled={!plugin.trim()}>Preview</button>
				<button
					type="submit"
					value="sync"
					disabled={!plugin.trim()}
					class="rounded bg-ctp-action-primary px-3 py-2 font-semibold text-ctp-action-primary-text disabled:opacity-50"
					>{busy ? 'Syncing…' : 'Sync Now'}</button
				>
			</div>
		</fieldset>
	</form>
</dialog>

<style>
	button:not(:disabled) {
		cursor: pointer;
	}
	button:not([value='sync']) {
		border: 1px solid var(--color-ctp-surface1);
		border-radius: 0.375rem;
		padding: 0.5rem 0.75rem;
	}
	button:not([value='sync']):enabled:hover {
		background: var(--color-ctp-surface0);
	}
	button:disabled {
		opacity: 0.5;
	}
	label {
		display: block;
	}
	input:not([type='checkbox']),
	textarea,
	select {
		display: block;
		width: 100%;
		padding: 0.5rem;
		margin-top: 0.25rem;
		border-radius: 0.375rem;
		background: var(--color-ctp-surface0);
	}
</style>
