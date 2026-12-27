<script lang="ts">
	import MarkdownView from './MarkdownView.svelte';
	import { missionStore } from '$lib/store.svelte';
	import type { ProjectReadmeResponse } from '$lib/generated';

	interface Props {
		open: boolean;
		projectId: string;
		projectName: string;
		onClose: () => void;
	}

	let { open, projectId, projectName, onClose }: Props = $props();

	let dialogEl = $state<HTMLDialogElement | null>(null);
	let loading = $state(false);
	let error = $state<string | null>(null);
	let data = $state<ProjectReadmeResponse | null>(null);
	let selectedRepoId = $state<string>('');
	let loadedForProject = $state<string>('');
	let reqSeq = 0;

	$effect(() => {
		if (!dialogEl) return;
		if (open) {
			if (!dialogEl.open) dialogEl.showModal();
			if (projectId && loadedForProject !== projectId) {
				// Clear prior project's content AND cache marker immediately so switching back after
				// an error always triggers a fresh reload instead of showing stale error/empty UI!
				data = null;
				error = null;
				selectedRepoId = '';
				loadedForProject = '';
				void loadReadme(projectId);
			}
		} else if (dialogEl.open) {
			dialogEl.close();
		}
	});

	async function loadReadme(pid: string) {
		const seq = ++reqSeq;
		loading = true;
		error = null;
		try {
			const res = await missionStore.getProjectReadme(pid);
			if (seq !== reqSeq || pid !== projectId) return;
			data = res;
			loadedForProject = pid;
			selectedRepoId = res.readmes[0]?.repo_id ?? '';
		} catch (err) {
			if (seq !== reqSeq || pid !== projectId) return;
			data = null;
			error = err instanceof Error ? err.message : String(err);
		} finally {
			if (seq === reqSeq) loading = false;
		}
	}

	const activeReadme = $derived(
		data?.readmes.find((r) => r.repo_id === selectedRepoId) ?? data?.readmes[0] ?? null
	);
</script>

<dialog
	bind:this={dialogEl}
	onclose={onClose}
	class="m-auto w-[min(92vw,960px)] max-h-[88vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-black/65"
>
	<div class="flex flex-col max-h-[88vh]">
		<header class="flex flex-wrap items-center justify-between gap-2 border-b border-ctp-surface0 px-4 py-3 bg-ctp-base/80">
			<div class="min-w-0">
				<h2 class="text-sm font-semibold text-ctp-text truncate">
					README — {projectName}
				</h2>
				{#if activeReadme}
					<p class="font-mono text-[10.5px] text-ctp-overlay1">
						{activeReadme.repo_slug}/{activeReadme.filename}
						{#if activeReadme.truncated}· truncated at 256 KiB{/if}
					</p>
				{/if}
			</div>
			<div class="flex items-center gap-2">
				{#if data && data.readmes.length > 1}
					<select
						bind:value={selectedRepoId}
						aria-label="Select repository README"
						class="rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 text-xs text-ctp-text"
					>
						{#each data.readmes as r (r.repo_id)}
							<option value={r.repo_id}>{r.repo_slug}/{r.filename}</option>
						{/each}
					</select>
				{/if}
				<button
					type="button"
					onclick={() => void loadReadme(projectId)}
					disabled={loading}
					class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-xs text-ctp-subtext1 hover:text-ctp-text cursor-pointer disabled:opacity-50"
				>
					{loading ? 'Loading…' : '↻ Reload'}
				</button>
				<button
					type="button"
					onclick={onClose}
					class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-xs text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
				>
					✕ Close
				</button>
			</div>
		</header>

		<div class="flex-1 overflow-y-auto p-5">
			{#if loading && !data}
				<p class="text-xs text-ctp-subtext0">Loading README…</p>
			{:else if error}
				<div class="rounded-lg border border-ctp-red/45 bg-ctp-red/12 p-3 text-xs text-ctp-status-red">
					{error}
				</div>
			{:else if activeReadme}
				<MarkdownView
					content={activeReadme.content}
					title={`${activeReadme.repo_slug}/${activeReadme.filename}`}
					allowPopup={false}
				/>
			{:else}
				<p class="text-xs text-ctp-overlay1 italic">
					No README.md file was found in this project's repositories.
				</p>
			{/if}
		</div>
	</div>
</dialog>
