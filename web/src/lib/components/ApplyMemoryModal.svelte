<script lang="ts">
	import { untrack } from 'svelte';
	import type {
		ApplyMemoryToProjectsResponse, MemoryApplyConflictPolicy, MemoryApplyMode, MemoryDoc
	} from '$lib/generated';
	import { fileChange, linkDiff, memorySubpath, previewProject, templatePacks } from '$lib/memory-templates';
	import { isValidSafeId } from '$lib/requirement-edit';
	import { missionStore } from '$lib/store.svelte';

	let { source, onClose }: { source: MemoryDoc | null; onClose: () => void } = $props();
	let dialog: HTMLDialogElement;
	let mode = $state<MemoryApplyMode>('link');
	let policy = $state<MemoryApplyConflictPolicy>('skip');
	let wholePack = $state(true);
	let destination = $state('');
	let selected = $state<string[]>([]);
	let initialRoster = $state<string[]>([]);
	let saving = $state(false);
	let error = $state('');
	let result = $state<ApplyMemoryToProjectsResponse>();

	const projects = $derived(missionStore.snapshot.projects);
	const docs = $derived(missionStore.snapshot.memory_docs);
	const packs = $derived(templatePacks(docs));
	const template = $derived(source?.layer === 'project_template');
	const linking = $derived(mode === 'link');
	const slug = $derived(template && source ? source.scope_id : linking ? destination.trim() : '');
	const pack = $derived(packs.get(slug) ?? []);
	const roster = $derived(projects.filter((p) => p.memory_templates.includes(slug)).map((p) => p.id).sort());
	const rosterChanged = $derived(template && linking && roster.join(',') !== initialRoster.join(','));
	const stale = $derived(source && !docs.some((d) => d.id === source?.id && d.content_sha256 === source?.content_sha256));
	const promotionPath = $derived(source ? `templates/projects/${slug}/${memorySubpath(source)}` : '');
	const promotion = $derived(source && fileChange(source, pack.find((d) => d.rel_path === promotionPath)));
	const sources = $derived.by(() => {
		if (!source) return [];
		if (template) return linking || wholePack ? pack : [source];
		if (!linking) return [source];
		return [...pack.filter((d) => d.rel_path !== promotionPath), source];
	});
	const rows = $derived(projects.map((p) => previewProject(p, slug, sources, docs)));
	const files = $derived(rows.filter((r) => selected.includes(r.project.id)).flatMap((r) => r.files));
	const diff = $derived(linkDiff(projects, slug, selected, template));
	const previewOnly = $derived(missionStore.staticMode || missionStore.snapshot.demo_mode || !missionStore.connected);
	const canApply = $derived(!saving && !stale && !rosterChanged && !previewOnly
		&& (template && linking ? diff.link + diff.unlink > 0 : selected.length > 0)
		&& (!linking || isValidSafeId(slug)));

	function resetForm() {
		mode = 'link';
		policy = 'skip';
		wholePack = true;
		destination = '';
		initialRoster = [...roster];
		selected = template ? [...initialRoster] : [];
		error = '';
		result = undefined;
	}

	let wasOpen = false;
	$effect(() => {
		const open = Boolean(source);
		if (open && !wasOpen) {
			wasOpen = true;
			untrack(() => resetForm());
			dialog.showModal();
		} else if (!open && wasOpen) {
			wasOpen = false;
			dialog.close();
		}
	});

	function changeMode(next: MemoryApplyMode) {
		if (next === mode) return;
		mode = next;
		selected = template && next === 'link' ? [...initialRoster] : [];
		policy = 'skip';
		error = '';
	}

	async function apply() {
		if (!source || !canApply) return;
		saving = true;
		error = '';
		try {
			result = await missionStore.applyMemory({
				mode, conflict_policy: policy, project_ids: selected,
				source: template
					? { kind: 'project_template', template_slug: slug, doc_id: !linking && !wholePack ? source.id : undefined }
					: { kind: 'project_doc', doc_id: source.id, template_slug: linking ? slug : undefined, delete_source: false }
			});
		} catch (err) {
			error = err instanceof Error ? err.message : String(err);
		} finally {
			saving = false;
		}
	}
</script>

<dialog bind:this={dialog} aria-label="Apply to Projects" oncancel={(ev) => { ev.preventDefault(); if (!saving) onClose(); }}
	class="m-auto w-[95vw] max-w-2xl max-h-[90vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle text-xs text-ctp-text shadow-2xl backdrop:bg-ctp-crust/80">
	{#if source}
		<header class="border-b border-ctp-surface0 bg-ctp-base px-5 py-4">
			<h3 class="text-sm font-semibold">Apply to Projects</h3>
			<p class="font-mono text-ctp-subtext0 break-all">{source.rel_path}</p>
		</header>
		{#if result}
			<section class="p-5 space-y-2 break-words" role="status">
				<h4 class="font-semibold">{result.ok ? 'Application complete' : 'Not applied'}</h4>
				{#each result.warnings as warning}<p class="text-ctp-yellow">{warning}</p>{/each}
				{#each result.outcomes as outcome}
					<p>{outcome.project_slug}: {outcome.link_change ?? `${outcome.copied_paths.length} created · ${outcome.overwritten_paths.length} overwritten · ${outcome.skipped_in_sync_paths.length} in sync`}</p>
					{#each outcome.skipped_conflict_paths as path}<p class="text-ctp-yellow">Skipped conflict: {path}</p>{/each}
					{#each outcome.warnings as warning}<p class="text-ctp-yellow">{warning}</p>{/each}
				{/each}
			</section>
		{:else}
			<fieldset disabled={saving} class="p-5 space-y-4">
				<div class="flex flex-wrap gap-4 font-medium">
					<label><input type="radio" name="apply-mode" checked={linking} onchange={() => changeMode('link')} /> Link / Subscribe</label>
					<label><input type="radio" name="apply-mode" checked={!linking} onchange={() => changeMode('copy')} /> Copy / Fork</label>
				</div>
				{#if linking && template}
					<p>Sync the full roster for <strong>{slug}</strong> ({pack.length} {pack.length === 1 ? 'file' : 'files'}). Unchecking a subscriber unlinks the entire pack. Future edits reach all checked projects.</p>
				{:else if linking}
					<label class="block">Promote to Template &amp; Link — template slug
						<input list="promotion-slugs" bind:value={destination} placeholder="Choose or type a slug"
							class="block w-full mt-1 rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono" />
					</label>
					<datalist id="promotion-slugs">
						{#each packs.keys() as key}<option value={key}></option>{/each}
					</datalist>
					<p>Keep the original note and add selected projects to the entire pack. Existing subscriptions stay linked.</p>
					{#if isValidSafeId(slug)}
						<p class="break-all font-mono">{promotionPath} · {promotion?.replaceAll('_', ' ')}</p>
						<p>Pack files: {sources.length} · Current subscribers affected: {roster.length}.</p>
					{:else}
						<p>Use 1–128 letters, digits, hyphens or underscores.</p>
					{/if}
				{:else}
					<p>Create editable project files. Subscriptions won’t change.</p>
					{#if template}
						<label><input type="checkbox" bind:checked={wholePack} /> Copy whole pack ({pack.length} {pack.length === 1 ? 'file' : 'files'}) instead of this file only</label>
					{/if}
				{/if}
				{#if !template || !linking}
					<label class="block">On conflict
						<select bind:value={policy} class="ml-2 rounded border border-ctp-surface1 bg-ctp-base p-1">
							<option value="skip">Skip — keep existing files</option>
							<option value="overwrite">Overwrite — replace differing files</option>
						</select>
					</label>
				{/if}
				<div class="rounded-lg border border-ctp-surface1 divide-y divide-ctp-surface0 bg-ctp-base max-h-60 overflow-auto">
					{#each rows as row (row.project.id)}
						{@const checked = selected.includes(row.project.id)}
						<div class="p-3 space-y-1 break-words">
							<label class="flex gap-2 items-center cursor-pointer">
								<input type="checkbox" value={row.project.id} bind:group={selected} />
								<span class="flex-1">{row.project.name} ({row.project.slug})</span>
								<span class="text-ctp-subtext0">{row.status.replaceAll('_', ' ')}</span>
							</label>
							{#if checked && !linking}
								{#each row.files as file}
									<p class="font-mono break-all" class:text-ctp-yellow={file.change === 'conflict'}>{file.path} · {file.change.replaceAll('_', ' ')}</p>
								{/each}
								{#if row.status === 'linked'}<p class="text-ctp-yellow">Local copies may duplicate linked rules.</p>{/if}
							{:else if linking && (checked || (!template && row.status === 'linked')) && row.duplicates.length}
								<p class="text-ctp-yellow">Possible duplicate rules: {row.duplicates.join(', ')}</p>
							{/if}
						</div>
					{:else}
						<p class="p-3">Register a project first.</p>
					{/each}
				</div>
				<section aria-live="polite" class="rounded-lg bg-ctp-surface0 p-3 space-y-1">
					<strong>Preview · {selected.length} selected</strong>
					{#if linking && !template && promotion === 'conflict' && policy === 'skip'}
						<p class="text-ctp-yellow">Promotion will be skipped. No subscriptions will change.</p>
					{:else if linking}
						<p>+{diff.link} link · −{diff.unlink} unlink · {diff.unchanged} unchanged</p>
					{:else}
						<p>{files.filter((f) => f.change === 'create').length} create · {files.filter((f) => f.change === 'in_sync').length} in sync · Conflicts: {files.filter((f) => f.change === 'conflict').length} ({policy})</p>
					{/if}
					<p class="text-ctp-subtext1">The daemon rechecks disk at apply time.{policy === 'overwrite' ? ' Differing files will be replaced, including unindexed edits.' : ''}</p>
				</section>
				{#if stale || rosterChanged}<p role="alert">Source or roster changed. Reopen to review.</p>{/if}
				{#if previewOnly}<p>Preview only. Connect to a live daemon to apply.</p>{/if}
				{#if error}<p role="alert" class="text-ctp-status-red">{error}</p>{/if}
			</fieldset>
		{/if}
		<footer class="flex justify-end gap-2 px-5 py-3 border-t border-ctp-surface0">
			<button class="rounded border border-ctp-surface1 px-3 py-2 cursor-pointer" disabled={saving} onclick={onClose}>{result ? 'Close' : 'Cancel'}</button>
			{#if !result}
				<button class="rounded bg-ctp-blue text-ctp-base font-semibold px-3 py-2 cursor-pointer disabled:opacity-45" disabled={!canApply} onclick={apply}>{saving ? 'Applying…' : 'Apply'}</button>
			{/if}
		</footer>
	{/if}
</dialog>
