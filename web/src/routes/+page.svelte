<script lang="ts">
	import { goto } from '$app/navigation';
	import {
		buildProjectSwimlanes,
		formatRunStatus,
		KANBAN_COLUMNS,
		statusBadgeClasses
	} from '$lib/board';
	import { missionStore } from '$lib/store.svelte';

	const swimlanes = $derived(buildProjectSwimlanes(missionStore.snapshot));

	let launchOpen = $state(false);
	let projectName = $state('aifragments-factory');
	let repoPath = $state('');
	let reqTitle = $state('');
	let stageId = $state('discover');
	let prompt = $state('');
	let launching = $state(false);

	async function handleLaunch(e: SubmitEvent) {
		e.preventDefault();
		launching = true;
		try {
			const runId = await missionStore.launchStage({
				project_name: projectName,
				repo_path: repoPath,
				title: reqTitle,
				stage_id: stageId,
				persona_id: null,
				trust_project_pi: null,
				prompt
			});
			if (runId) {
				launchOpen = false;
				await goto(`/runs/${runId}`);
			}
		} finally {
			launching = false;
		}
	}
</script>

<div class="space-y-6">
	<div class="flex flex-wrap items-center justify-between gap-4">
		<div>
			<h1 class="text-lg font-semibold text-white">Parallel Swimlane Board</h1>
			<p class="text-xs text-zinc-400">
				{missionStore.snapshot.projects.length} projects · {missionStore.snapshot.runs.length} runs ·
				{missionStore.snapshot.nodes.length} nodes
				{#if missionStore.staticMode || missionStore.snapshot.demo_mode}
					<span class="ml-1 text-indigo-300 font-medium">(Demo Fixture Data)</span>
				{/if}
			</p>
		</div>

		<button
			type="button"
			onclick={() => (launchOpen = true)}
			class="rounded-md bg-indigo-500 hover:bg-indigo-400 px-3.5 py-2 text-xs font-semibold text-white shadow transition cursor-pointer"
		>
			+ Launch Live Pi Stage
		</button>
	</div>

	{#each swimlanes as lane (lane.project.id)}
		<section class="rounded-xl border border-zinc-800/90 bg-zinc-900/40 overflow-hidden">
			<div
				class="px-4 py-2.5 border-b border-zinc-800/80 bg-zinc-900/80 flex items-center justify-between"
			>
				<div class="flex items-center gap-3">
					<h2 class="text-sm font-semibold text-zinc-100">{lane.project.name}</h2>
					<span class="text-[11px] font-mono text-zinc-500">{lane.project.workflow_id}</span>
				</div>
				<div class="flex items-center gap-2 text-xs">
					<span class="text-zinc-400">{lane.totalRuns} runs</span>
					{#if lane.attentionCount > 0}
						<span class="rounded-full bg-amber-500/20 px-2 py-0.5 text-[11px] text-amber-300">
							{lane.attentionCount} attention
						</span>
					{/if}
				</div>
			</div>

			<div class="grid grid-cols-1 md:grid-cols-4 xl:grid-cols-7 divide-y md:divide-y-0 md:divide-x divide-zinc-800/70">
				{#each KANBAN_COLUMNS as col (col.id)}
					{@const cards = lane.byColumn[col.id] ?? []}
					<div class="p-2.5 min-h-[140px] flex flex-col gap-2">
						<div class="flex items-center justify-between px-1">
							<span class="text-[11px] font-medium uppercase tracking-wider text-zinc-400">
								{col.label}
							</span>
							{#if cards.length > 0}
								<span class="text-[10px] font-mono text-zinc-500">{cards.length}</span>
							{/if}
						</div>

						{#each cards as card (card.run.id)}
							<div
								class="rounded-lg border p-2.5 space-y-2 transition {card.needsAttention
									? 'border-amber-500/40 bg-zinc-900 shadow-sm'
									: 'border-zinc-800 bg-zinc-950/70 hover:border-zinc-700'}"
							>
								<div class="flex items-start justify-between gap-1.5">
									<a
										href="/runs/{card.run.id}"
										class="text-xs font-medium text-zinc-100 hover:text-indigo-300 leading-snug line-clamp-2"
									>
										{card.requirement?.title ?? card.run.id}
									</a>
								</div>

								<div class="flex flex-wrap items-center gap-1.5">
									<span
										class="inline-flex items-center rounded border px-1.5 py-0.5 text-[10px] font-medium {statusBadgeClasses(
											card.run.status
										)}"
									>
										{formatRunStatus(card.run.status)}
									</span>

									{#if card.run.workspace.repos.length > 1}
										<span
											class="rounded bg-zinc-800 px-1.5 py-0.5 text-[10px] font-mono text-zinc-300"
										>
											{card.run.workspace.repos.length} repos
										</span>
									{/if}

									{#each card.pendingGates as gate (gate.id)}
										<a
											href="/runs/{card.run.id}"
											class="rounded bg-amber-500/20 border border-amber-500/40 px-1.5 py-0.5 text-[10px] uppercase font-semibold text-amber-200 hover:bg-amber-500/30"
										>
											{gate.gate_type}
										</a>
									{/each}
								</div>

								<div class="flex items-center justify-between gap-1 pt-1 border-t border-zinc-800/80">
									<a
										href="/runs/{card.run.id}"
										class="text-[11px] text-indigo-300 hover:text-indigo-200 font-medium"
									>
										Inspect →
									</a>
									{#if card.latestAttempt?.mux_handle}
										<button
											type="button"
											onclick={() => void missionStore.focusRex(card.latestAttempt!.id)}
											class="rounded border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 px-1.5 py-0.5 text-[10px] font-mono text-zinc-300 cursor-pointer"
											title="Switch connected Rex client directly to this agent pane"
										>
											Switch Rex ↗
										</button>
									{/if}
								</div>
							</div>
						{/each}
					</div>
				{/each}
			</div>
		</section>
	{/each}
</div>

{#if launchOpen}
	<div class="fixed inset-0 z-50 flex items-center justify-center bg-black/70 backdrop-blur-xs p-4">
		<div class="w-full max-w-lg rounded-xl border border-zinc-800 bg-zinc-900 shadow-2xl">
			<div class="px-5 py-4 border-b border-zinc-800 flex items-center justify-between">
				<div>
					<h2 class="text-sm font-semibold text-white">Launch Live Pi Stage in Rex (M0)</h2>
					<p class="text-xs text-zinc-400">
						Spawns always-interactive <code class="font-mono">pi</code> +
						<code class="font-mono">factory-bridge.ts</code> inside a background Rex window.
					</p>
				</div>
				<button
					type="button"
					onclick={() => (launchOpen = false)}
					class="text-zinc-400 hover:text-white cursor-pointer"
				>
					✕
				</button>
			</div>

			<form onsubmit={handleLaunch} class="p-5 space-y-3 text-xs">
				<div class="grid grid-cols-2 gap-3">
					<label class="space-y-1 block">
						<span class="text-zinc-400">Project Name</span>
						<input
							type="text"
							bind:value={projectName}
							class="w-full rounded-md border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100"
						/>
					</label>
					<label class="space-y-1 block">
						<span class="text-zinc-400">Stage</span>
						<select
							bind:value={stageId}
							class="w-full rounded-md border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100"
						>
							<option value="discover">discover</option>
							<option value="plan">plan</option>
							<option value="implement">implement</option>
							<option value="review">review</option>
						</select>
					</label>
				</div>

				<label class="space-y-1 block">
					<span class="text-zinc-400">Local Repository Path</span>
					<input
						type="text"
						bind:value={repoPath}
						placeholder="/Users/.../my-repo"
						required
						class="w-full rounded-md border border-zinc-700 bg-zinc-950 px-3 py-2 font-mono text-zinc-100"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-zinc-400">Requirement Title</span>
					<input
						type="text"
						bind:value={reqTitle}
						placeholder="Inspect workspace crates and propose M1a engine plan"
						required
						class="w-full rounded-md border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-zinc-400">Initial Stage Prompt</span>
					<textarea
						bind:value={prompt}
						rows="4"
						placeholder="Explore the repo, ask any clarifying questions with factory_ask, and emit discovery.md..."
						required
						class="w-full rounded-md border border-zinc-700 bg-zinc-950 px-3 py-2 text-zinc-100"
					></textarea>
				</label>

				<div class="flex justify-end gap-2 pt-2">
					<button
						type="button"
						onclick={() => (launchOpen = false)}
						class="rounded-md border border-zinc-700 px-3 py-1.5 text-zinc-300 hover:bg-zinc-800 cursor-pointer"
					>
						Cancel
					</button>
					<button
						type="submit"
						disabled={launching}
						class="rounded-md bg-indigo-500 hover:bg-indigo-400 disabled:opacity-50 px-4 py-1.5 font-semibold text-white cursor-pointer"
					>
						{launching ? 'Launching...' : 'Launch in Rex'}
					</button>
				</div>
			</form>
		</div>
	</div>
{/if}
