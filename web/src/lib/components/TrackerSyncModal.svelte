<script lang="ts">
	import { onMount } from 'svelte';
	import { missionStore } from '$lib/store.svelte';
	import type { SyncTrackerResponse } from '$lib/generated';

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
	const trackers = $derived(
		missionStore.snapshot.plugin_profiles.filter((p) => p.kind === 'tracker' && p.enabled)
	);
	onMount(() => {
		project = projectId ?? '';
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
			result = await missionStore.syncTracker({
				project_id: project,
				plugin_id: plugin.trim(),
				config: filters,
				limit: limit ?? null,
				target_repo_ids: targets,
				preferred_workflow_id: workflow || null,
				reset_cursor: reset,
				dry_run: dryRun
			});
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
					bind:value={project}
					onchange={() => {
						targets = [];
					}}
				>
					<option value="">Select a project</option>
					{#each missionStore.snapshot.projects as p (p.id)}<option value={p.id}>{p.name}</option
						>{/each}
				</select>
			</label>
			<label>Tracker plugin ID<input required list="tracker-ids" bind:value={plugin} /></label>
			<datalist id="tracker-ids"
				>{#each trackers as tracker (tracker.id)}<option value={tracker.id}>{tracker.name}</option
					>{/each}</datalist
			>
			<label
				>Plugin filters (JSON object, no secrets)<textarea rows="3" bind:value={config}
				></textarea></label
			>
			<label>Issue limit (1–500)<input type="number" min="1" max="500" bind:value={limit} /></label>
			<label
				>Preferred workflow<select bind:value={workflow}>
					<option value="">Project default</option>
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
