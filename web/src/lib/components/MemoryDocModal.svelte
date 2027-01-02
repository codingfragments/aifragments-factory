<script lang="ts">
	import { untrack } from 'svelte';
	import type { MemoryDoc } from '$lib/generated';
	import {
		MAX_MEMORY_DOC_BYTES,
		buildMemorySkillTemplate,
		buildUpsertMemoryDocRequest,
		previewCanonicalMemoryPath,
		type DurableMemoryLayer
	} from '$lib/memory-docs';
	import { templatePacks } from '$lib/memory-templates';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		open: boolean;
		editing: MemoryDoc | null;
		defaultLayer?: DurableMemoryLayer;
		onClose: () => void;
		onSaved?: (doc: MemoryDoc) => void;
	}

	let { open, editing, defaultLayer = 'project', onClose, onSaved }: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();
	let layerDraft = $state<DurableMemoryLayer>('project');
	let scopeIdDraft = $state('');
	let relPathDraft = $state('invariants.md');
	let contentDraft = $state('');
	let saving = $state(false);
	let formError = $state<string | null>(null);

	const projects = $derived(missionStore.snapshot.projects ?? []);
	const repositories = $derived(missionStore.snapshot.repositories ?? []);
	const personas = $derived(missionStore.snapshot.personas ?? []);
	const workflowFamilies = $derived.by(() => {
		const set = new Set<string>();
		for (const wf of missionStore.workflows ?? []) {
			if (wf.workflow_family) set.add(wf.workflow_family);
		}
		if (set.size === 0) {
			set.add('feature-sdlc');
			set.add('bugfix-fast');
			set.add('refactor-stacked');
		}
		return [...set].sort();
	});

	function defaultScopeForLayer(layer: DurableMemoryLayer): string {
		switch (layer) {
			case 'global':
				return 'global';
			case 'project_template':
				return '';
			case 'project':
				return projects[0]?.id ?? '';
			case 'repository':
				return repositories[0]?.id ?? '';
			case 'workflow_type':
				return workflowFamilies[0] ?? 'feature-sdlc';
			case 'persona':
				return personas[0]?.id ?? 'careful-implementer';
		}
	}

	function scopeSlugForPrefix(layer: DurableMemoryLayer, scopeId: string): string {
		switch (layer) {
			case 'global':
				return 'global';
			case 'project': {
				const p = projects.find((x) => x.id === scopeId || x.slug === scopeId);
				return p?.slug ?? scopeId;
			}
			case 'repository': {
				const r = repositories.find((x) => x.id === scopeId || x.slug === scopeId);
				const p = r ? projects.find((x) => x.id === r.project_id) : undefined;
				if (p && r) return `${p.slug}/${r.slug}`;
				return r?.slug ?? scopeId;
			}
			case 'project_template':
				return scopeId.trim();
			case 'workflow_type':
			case 'persona':
				return scopeId;
		}
	}

	const previewPath = $derived(
		editing
			? editing.rel_path
			: previewCanonicalMemoryPath(
					layerDraft,
					scopeSlugForPrefix(layerDraft, scopeIdDraft),
					relPathDraft
				)
	);

	const contentBytes = $derived(new TextEncoder().encode(contentDraft).length);

	function resetForm() {
		formError = null;
		saving = false;
		if (editing && editing.layer !== 'task') {
			layerDraft = editing.layer;
			scopeIdDraft = editing.scope_id;
			relPathDraft = editing.rel_path;
			contentDraft = editing.body;
		} else {
			const preferredLayer: DurableMemoryLayer =
				defaultLayer === 'project' && projects.length === 0
					? 'global'
					: defaultLayer === 'repository' && repositories.length === 0
						? projects.length > 0
							? 'project'
							: 'global'
						: defaultLayer;
			layerDraft = preferredLayer;
			scopeIdDraft = defaultScopeForLayer(preferredLayer);
			relPathDraft = preferredLayer === 'project' ? 'invariants.md' : 'notes.md';
			contentDraft = '';
		}
	}

	let wasOpen = false;
	$effect(() => {
		const isOpen = open;
		if (isOpen && !wasOpen) {
			wasOpen = true;
			untrack(() => resetForm());
			if (dialogEl && !dialogEl.open) {
				dialogEl.showModal();
			}
		} else if (!isOpen && wasOpen) {
			wasOpen = false;
			if (dialogEl?.open) {
				dialogEl.close();
			}
		}
	});

	function handleLayerChange(nextLayer: DurableMemoryLayer) {
		layerDraft = nextLayer;
		scopeIdDraft = defaultScopeForLayer(nextLayer);
		formError = null;
	}

	function insertSkillTemplate() {
		const tpl = buildMemorySkillTemplate('custom-playbook');
		relPathDraft = tpl.relPath;
		contentDraft = tpl.content;
		formError = null;
	}

	async function handleSubmit(ev: SubmitEvent) {
		ev.preventDefault();
		if (saving) return;
		formError = null;

		const built = buildUpsertMemoryDocRequest({
			docId: editing?.id ?? null,
			layer: layerDraft,
			scopeId: scopeIdDraft,
			scopeSlugForPrefix: scopeSlugForPrefix(layerDraft, scopeIdDraft),
			relPath: relPathDraft,
			content: contentDraft,
			overwrite: Boolean(editing)
		});
		if (!built.ok) {
			formError = built.error;
			return;
		}

		saving = true;
		try {
			const res = await missionStore.saveMemoryDoc(built.payload);
			if (!res.ok || !res.doc) {
				formError = res.error ?? 'Failed to save memory note.';
				return;
			}
			onSaved?.(res.doc);
			onClose();
		} finally {
			saving = false;
		}
	}

	function handleCancel(ev: Event) {
		ev.preventDefault();
		if (!saving) onClose();
	}

	function handleBackdropClick(ev: MouseEvent) {
		if (ev.target === dialogEl && !saving) onClose();
	}
</script>

<dialog
	bind:this={dialogEl}
	oncancel={handleCancel}
	onclose={() => {
		if (open) onClose();
	}}
	onclick={handleBackdropClick}
	aria-label={editing ? `Edit Memory Note ${editing.rel_path}` : 'New Factory Memory Note'}
	class="m-auto w-[95vw] max-w-2xl max-h-[90vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-xs text-ctp-text shadow-2xl backdrop:bg-ctp-crust/80 backdrop:backdrop-blur-xs overflow-hidden"
>
	{#if open}
		<form onsubmit={(ev) => void handleSubmit(ev)} class="flex flex-col max-h-[90vh]">
			<header
				class="shrink-0 px-5 py-3.5 border-b border-ctp-surface0 bg-ctp-base/75 flex items-center justify-between gap-2"
			>
				<div>
					<h3 class="text-sm font-semibold text-ctp-text">
						{editing ? `Edit Memory Note — ${editing.title}` : 'New Factory Memory Note'}
					</h3>
					<p class="text-[11px] font-mono text-ctp-subtext0">
						{previewPath}
					</p>
				</div>
				<button
					type="button"
					disabled={saving}
					onclick={onClose}
					class="rounded border border-ctp-surface1 px-2 py-1 text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</header>

			<div class="flex-1 overflow-y-auto p-5 space-y-4">
				{#if formError}
					<div class="rounded-lg border border-ctp-red/50 bg-ctp-red/12 px-3 py-2 text-xs text-ctp-status-red">
						{formError}
					</div>
				{/if}

				<fieldset disabled={saving} class="space-y-4 disabled:opacity-70">
					<div class="grid sm:grid-cols-2 gap-3">
						<label class="space-y-1 block">
							<span class="font-medium text-ctp-subtext1">Memory Dimension *</span>
							<select
								disabled={Boolean(editing)}
								value={layerDraft}
								onchange={(e) => handleLayerChange(e.currentTarget.value as DurableMemoryLayer)}
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text disabled:opacity-60"
							>
								<option value="project">project (Project Memory)</option>
								<option value="project_template">project_template (Project Template)</option>
								<option value="repository">repository (Repository Memory)</option>
								<option value="global">global (Global Factory Memory)</option>
								<option value="workflow_type">workflow_type (Workflow Memory)</option>
								<option value="persona">persona (Persona Memory)</option>
							</select>
						</label>

						<label class="space-y-1 block">
							<span class="font-medium text-ctp-subtext1">Target Scope *</span>
							{#if layerDraft === 'global'}
								<input
									type="text"
									readonly
									value="global"
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base/60 px-2.5 py-1.5 font-mono text-xs text-ctp-subtext0"
								/>
							{:else if layerDraft === 'project_template'}
								<input list="memory-template-slugs" placeholder="Choose or type a template slug"
									readonly={Boolean(editing)} bind:value={scopeIdDraft}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono" />
								<datalist id="memory-template-slugs">
									{#each templatePacks(missionStore.snapshot.memory_docs).keys() as slug}
										<option value={slug}></option>
									{/each}
								</datalist>
							{:else if layerDraft === 'project'}
								<select
									disabled={Boolean(editing)}
									bind:value={scopeIdDraft}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text disabled:opacity-60"
								>
									{#if projects.length === 0}
										<option value="">No projects registered yet</option>
									{:else}
										{#each projects as p (p.id)}
											<option value={p.id}>{p.name} ({p.slug})</option>
										{/each}
									{/if}
								</select>
							{:else if layerDraft === 'repository'}
								<select
									disabled={Boolean(editing)}
									bind:value={scopeIdDraft}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text disabled:opacity-60"
								>
									{#if repositories.length === 0}
										<option value="">No repositories registered yet</option>
									{:else}
										{#each repositories as r (r.id)}
											{@const proj = projects.find((p) => p.id === r.project_id)}
											<option value={r.id}>
												{proj ? `${proj.slug} / ${r.slug}` : r.slug}
											</option>
										{/each}
									{/if}
								</select>
							{:else if layerDraft === 'workflow_type'}
								<select
									disabled={Boolean(editing)}
									bind:value={scopeIdDraft}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text disabled:opacity-60"
								>
									{#each workflowFamilies as fam (fam)}
										<option value={fam}>{fam}</option>
									{/each}
								</select>
							{:else}
								<select
									disabled={Boolean(editing)}
									bind:value={scopeIdDraft}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text disabled:opacity-60"
								>
									{#each personas as p (p.id)}
										<option value={p.id}>{p.name} ({p.id})</option>
									{/each}
								</select>
							{/if}
						</label>
					</div>

					<div class="space-y-1">
						<div class="flex items-center justify-between gap-2">
							<label for="memory-doc-filename" class="font-medium text-ctp-subtext1">
								Filename / Relative Path *
							</label>
							{#if !editing}
								<button
									type="button"
									onclick={insertSkillTemplate}
									class="rounded border border-ctp-teal/45 bg-ctp-teal/12 hover:bg-ctp-teal/20 px-2 py-0.5 text-[10.5px] font-medium text-ctp-teal cursor-pointer"
								>
									Insert Skill Template (`SKILL.md`)
								</button>
							{/if}
						</div>
						<input
							id="memory-doc-filename"
							type="text"
							required
							disabled={Boolean(editing)}
							bind:value={relPathDraft}
							placeholder="invariants.md or skills/api-rules/SKILL.md"
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text disabled:opacity-60"
						/>
						<p class="text-[10.5px] text-ctp-overlay1">
							Writes atomically to <code class="font-mono">{previewPath}</code> and indexes into SQLite FTS5 immediately.
						</p>
					</div>

					<div class="space-y-1">
						<div class="flex items-center justify-between gap-2">
							<label for="memory-doc-body" class="font-medium text-ctp-subtext1">
								Markdown Content *
							</label>
							<span class="font-mono text-[10px] text-ctp-overlay1">
								{contentBytes.toLocaleString()} / {MAX_MEMORY_DOC_BYTES.toLocaleString()} bytes
							</span>
						</div>
						<textarea
							id="memory-doc-body"
							rows="12"
							required
							bind:value={contentDraft}
							placeholder={"# Project Invariants\n\n- Every API response MUST include ..."}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base p-3 font-mono text-xs text-ctp-text resize-y"
						></textarea>
					</div>
				</fieldset>
			</div>

			<footer
				class="shrink-0 px-5 py-3 border-t border-ctp-surface0 bg-ctp-base/75 flex items-center justify-end gap-2"
			>
				<button
					type="button"
					disabled={saving}
					onclick={onClose}
					class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1.5 text-xs text-ctp-subtext1 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={saving}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-4 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					{saving ? 'Saving…' : editing ? 'Save Changes' : 'Save Memory Note'}
				</button>
			</footer>
		</form>
	{/if}
</dialog>
