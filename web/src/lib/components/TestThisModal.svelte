<script lang="ts">
	import { missionStore } from '$lib/store.svelte';
	import type { TestThisResponse } from '$lib/generated';
	import CopyPill from './CopyPill.svelte';

	interface Props {
		open: boolean;
		projectId: string;
		projectName: string;
		runId?: string | null;
		initialRef?: string;
		onClose: () => void;
	}

	let { open, projectId, projectName, runId = null, initialRef = '', onClose }: Props = $props();

	let dialogEl = $state<HTMLDialogElement | null>(null);
	let gitRef = $state('');
	let launchRex = $state(true);
	let launching = $state(false);
	let error = $state<string | null>(null);
	let result = $state<TestThisResponse | null>(null);
	let reqSeq = 0;

	const contextKey = $derived(`${projectId}:${runId ?? ''}:${initialRef}`);
	let lastResetKey = $state('');

	$effect(() => {
		const key = contextKey;
		if (!dialogEl) return;
		if (open) {
			if (!dialogEl.open || lastResetKey !== key) {
				reqSeq += 1;
				gitRef = initialRef;
				error = null;
				result = null;
				launching = false;
				lastResetKey = key;
			}
			if (!dialogEl.open) dialogEl.showModal();
		} else {
			lastResetKey = '';
			if (dialogEl.open) dialogEl.close();
		}
	});

	async function handleCreateScratch() {
		const seq = ++reqSeq;
		const targetProjectId = projectId;
		const targetRunId = runId;
		launching = true;
		error = null;
		result = null;
		try {
			const res = await missionStore.launchProjectTestThis(targetProjectId, {
				...(targetRunId ? { run_id: targetRunId } : {}),
				...(gitRef.trim() ? { git_ref: gitRef.trim() } : {}),
				launch_rex: launchRex
			});
			if (seq !== reqSeq || targetProjectId !== projectId || targetRunId !== runId) return;
			result = res;
		} catch (err) {
			if (seq !== reqSeq || targetProjectId !== projectId || targetRunId !== runId) return;
			result = null;
			error = err instanceof Error ? err.message : String(err);
		} finally {
			if (seq === reqSeq) launching = false;
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	onclose={onClose}
	class="m-auto w-[min(92vw,760px)] max-h-[88vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-black/65"
>
	<div class="flex flex-col max-h-[88vh]">
		<header class="flex items-center justify-between gap-2 border-b border-ctp-surface0 px-4 py-3 bg-ctp-base/80">
			<div>
				<h2 class="text-sm font-semibold text-ctp-text">
					Test This — {projectName}
				</h2>
				<p class="text-[11px] text-ctp-subtext0">
					Creates a detached scratch worktree under <code class="font-mono">&lt;work_root&gt;/tmp/</code> without ever modifying your source checkout.
				</p>
			</div>
			<button
				type="button"
				onclick={onClose}
				class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-xs text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
			>
				✕ Close
			</button>
		</header>

		<div class="flex-1 overflow-y-auto p-4 space-y-4 text-xs">
			<form
				onsubmit={(e) => {
					e.preventDefault();
					void handleCreateScratch();
				}}
				class="space-y-3"
			>
				<label class="block space-y-1">
					<span class="text-[11px] font-medium text-ctp-subtext1">
						Git ref / commit SHA (optional — defaults to {runId ? "Story's merged commit or default branch" : 'default branch'})
					</span>
					<input
						type="text"
						bind:value={gitRef}
						placeholder={runId ? 'auto (merged commit / default branch)' : 'auto (default branch)'}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text placeholder:text-ctp-overlay0"
					/>
				</label>

				<label class="inline-flex items-center gap-2 cursor-pointer select-none">
					<input type="checkbox" bind:checked={launchRex} class="accent-ctp-teal" />
					<span class="text-ctp-subtext1">Launch interactive Rex shell pane in scratch worktree</span>
				</label>

				<div class="flex items-center gap-2">
					<button
						type="submit"
						disabled={launching || (!missionStore.staticMode && !missionStore.connected)}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
					>
						{launching
							? 'Creating scratch worktree…'
							: missionStore.staticMode
								? 'Preview Scratch Worktree (Demo)'
								: 'Create Scratch Worktree'}
					</button>
				</div>
			</form>

			{#if error}
				<div class="rounded-lg border border-ctp-red/45 bg-ctp-red/12 p-3 text-ctp-status-red">
					{error}
				</div>
			{/if}

			{#if result}
				<div class="space-y-2.5">
					<div class="text-[11px] font-semibold uppercase tracking-wider text-ctp-status-green">
						Ready ({result.entries.length} scratch worktree{result.entries.length === 1 ? '' : 's'})
					</div>
					{#each result.entries as entry (`${entry.repo_id}:${entry.scratch_path}`)}
						<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2">
							<div class="flex flex-wrap items-center justify-between gap-2">
								<span class="font-mono font-semibold text-ctp-lavender">
									{entry.repo_slug}
								</span>
								<span class="font-mono text-[10.5px] text-ctp-teal">
									detached @ {entry.git_ref}
								</span>
							</div>
							{#if entry.fallback_note}
								<p class="text-[11px] text-ctp-status-yellow">{entry.fallback_note}</p>
							{/if}
							<div class="flex flex-wrap items-center gap-1.5">
								<CopyPill label="cd" value={entry.fish_cd_cmd} compact />
								{#if entry.manual_focus_command}
									<CopyPill label="rex" value={entry.manual_focus_command} compact />
								{/if}
								{#if entry.cleanup_cmd}
									<CopyPill label="cleanup" value={entry.cleanup_cmd} compact />
								{/if}
							</div>
						</div>
					{/each}
				</div>
			{/if}
		</div>
	</div>
</dialog>
