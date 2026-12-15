<script lang="ts">
	import type { MemoryDoc } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';

	type HubTab = 'personas' | 'memory' | 'nodes' | 'plugins' | 'telemetry';
	let activeTab = $state<HubTab>('personas');
	let memoryQuery = $state('');
	let memoryResults = $state<MemoryDoc[] | null>(null);

	const displayedMemoryDocs = $derived(
		memoryQuery.trim() && memoryResults !== null ? memoryResults : missionStore.snapshot.memory_docs
	);

	async function handleMemorySearch(e: SubmitEvent) {
		e.preventDefault();
		memoryResults = await missionStore.searchMemory(memoryQuery);
	}
</script>

<div class="max-w-6xl mx-auto space-y-5">
	<div>
		<h1 class="text-lg font-semibold text-ctp-text">
			Factory Hub (Centralized Config & Meaningful Hints)
		</h1>
		<p class="text-xs text-ctp-subtext0">
			Live schema-backed slices of Personas, Multi-Layer Memory, Nodes, Vendor-Neutral Plugins, and Run Telemetry.
		</p>
	</div>

	<div class="flex flex-wrap gap-1.5 border-b border-ctp-surface0 pb-3 text-xs">
		{#each [
			{ id: 'personas', label: `Personas (${missionStore.snapshot.personas.length})` },
			{ id: 'memory', label: `Memory (${missionStore.snapshot.memory_docs.length})` },
			{ id: 'nodes', label: `Nodes (${missionStore.snapshot.nodes.length})` },
			{ id: 'plugins', label: `Plugins (${missionStore.snapshot.plugins.length})` },
			{ id: 'telemetry', label: `Telemetry (${missionStore.snapshot.telemetry_summaries.length})` }
		] as tab}
			<button
				type="button"
				onclick={() => (activeTab = tab.id as HubTab)}
				class="rounded-md px-3 py-1.5 font-medium transition cursor-pointer {activeTab === tab.id
					? 'bg-ctp-lavender/20 text-ctp-lavender border border-ctp-lavender/50'
					: 'text-ctp-subtext0 hover:text-ctp-text hover:bg-ctp-mantle'}"
			>
				{tab.label}
			</button>
		{/each}
	</div>

	{#if activeTab === 'personas'}
		<div class="grid md:grid-cols-2 gap-4">
			{#each missionStore.snapshot.personas as p (p.id)}
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2.5 text-xs">
					<div class="flex items-center justify-between">
						<div class="text-sm font-semibold text-ctp-text">{p.name}</div>
						<span class="font-mono text-ctp-overlay1">{p.id}</span>
					</div>
					<p class="text-ctp-subtext1">{p.role}</p>
					<div class="space-y-1">
						<div class="text-[11px] text-ctp-subtext0">Ordered Model Failover Chain:</div>
						<div class="flex flex-wrap gap-1.5">
							{#each p.models as m, i}
								<span
									class="rounded border px-2 py-0.5 font-mono text-[11px] {i === 0
										? 'border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender'
										: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}"
								>
									{i === 0 ? 'primary' : `fallback #${i}`}: {m.provider}/{m.id}:{m.thinking}
								</span>
							{/each}
						</div>
					</div>
					<div class="flex items-center justify-between text-[11px] text-ctp-subtext0 pt-1 border-t border-ctp-surface0">
						<span>Skills: {p.skills.join(', ') || 'none'}</span>
						<span>
							Budget cap: {p.stage_budget_cap_usd !== null ? `${p.stage_budget_cap_usd.toFixed(2)} USD` : 'none'}
						</span>
					</div>
				</div>
			{/each}
		</div>
	{:else if activeTab === 'memory'}
		<div class="space-y-4">
			<form onsubmit={handleMemorySearch} class="flex gap-2">
				<input
					type="search"
					bind:value={memoryQuery}
					oninput={() => {
						if (!memoryQuery.trim()) memoryResults = null;
					}}
					placeholder="Search Layers 0–2 Memory (SQLite FTS5)..."
					class="flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-xs text-ctp-text placeholder:text-ctp-overlay0"
				/>
				<button
					type="submit"
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text cursor-pointer"
				>
					Search
				</button>
			</form>

			{#if missionStore.snapshot.memory_proposals.length > 0}
				<div class="space-y-2">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-status-yellow">
						Memory Promotion Proposals ({missionStore.snapshot.memory_proposals.length})
					</h2>
					{#each missionStore.snapshot.memory_proposals as mp (mp.id)}
						<div class="rounded-xl border border-ctp-yellow/40 bg-ctp-mantle p-4 text-xs space-y-2">
							<div class="flex items-center justify-between">
								<span class="font-mono text-ctp-status-yellow">[{mp.target_layer}] {mp.target_path}</span>
								<span class="uppercase text-[10px] text-ctp-subtext0">{mp.status}</span>
							</div>
							<p class="text-ctp-subtext1">{mp.rationale}</p>
							<pre class="rounded bg-ctp-base p-2.5 font-mono text-[11px] text-ctp-status-green overflow-x-auto">{mp.diff_markdown}</pre>
							{#if mp.status === 'pending'}
								<div class="flex gap-2">
									<button
										type="button"
										onclick={() => void missionStore.acceptMemoryProposal(mp.id)}
										class="rounded bg-ctp-action-success hover:bg-ctp-action-success-hover px-3 py-1 text-xs font-semibold text-ctp-action-success-text cursor-pointer"
									>
										Accept & Promote
									</button>
									<button
										type="button"
										onclick={() => void missionStore.rejectMemoryProposal(mp.id)}
										class="rounded border border-ctp-surface1 px-3 py-1 text-xs text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
									>
										Reject
									</button>
								</div>
							{/if}
						</div>
					{/each}
				</div>
			{/if}

			<div class="grid md:grid-cols-2 gap-4">
				{#each displayedMemoryDocs as doc (doc.id)}
					<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-1.5 text-xs">
						<div class="flex items-center justify-between">
							<span class="font-semibold text-ctp-text">{doc.title}</span>
							<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] uppercase text-ctp-lavender">
								{doc.layer}
							</span>
						</div>
						<div class="font-mono text-[11px] text-ctp-overlay1">{doc.rel_path}</div>
						<p class="text-ctp-subtext1">{doc.body}</p>
					</div>
				{/each}
			</div>
		</div>
	{:else if activeTab === 'nodes'}
		<div class="grid md:grid-cols-2 gap-4">
			{#each missionStore.snapshot.nodes as node (node.id)}
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2 text-xs">
					<div class="flex items-center justify-between">
						<div class="text-sm font-semibold text-ctp-text">{node.label}</div>
						<span
							class="rounded-full px-2 py-0.5 text-[11px] font-medium {node.health.status === 'online'
								? 'bg-ctp-green/18 text-ctp-status-green'
								: 'bg-ctp-surface0 text-ctp-subtext0'}"
						>
							{node.health.status}
						</span>
					</div>
					<div class="font-mono text-ctp-subtext0">
						id={node.id} · transport={node.transport_kind} · mux={node.mux_kind}
					</div>
					{#if node.ssh_host}
						<div class="font-mono text-ctp-lavender">outbound: {node.ssh_host}</div>
					{/if}
					{#if node.health.message}
						<p class="text-ctp-subtext0">{node.health.message}</p>
					{/if}
				</div>
			{/each}
		</div>
	{:else if activeTab === 'plugins'}
		<div class="grid md:grid-cols-2 gap-4">
			{#each missionStore.snapshot.plugins as plugin (plugin.id)}
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2 text-xs">
					<div class="flex items-center justify-between">
						<div class="text-sm font-semibold text-ctp-text">{plugin.name}</div>
						<span class="font-mono text-ctp-overlay1">v{plugin.version}</span>
					</div>
					{#if plugin.message}<p class="text-ctp-subtext1">{plugin.message}</p>{/if}
					<div class="flex flex-wrap gap-1">
						{#each plugin.capabilities as cap}
							<span class="rounded bg-ctp-base border border-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
								{cap}
							</span>
						{/each}
					</div>
				</div>
			{/each}
		</div>
	{:else}
		<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-hidden">
			<table class="w-full text-left text-xs">
				<thead class="bg-ctp-base border-b border-ctp-surface0 text-ctp-subtext0">
					<tr>
						<th class="px-4 py-2.5">Run ID</th>
						<th class="px-4 py-2.5">Input Tokens</th>
						<th class="px-4 py-2.5">Output Tokens</th>
						<th class="px-4 py-2.5">Est. Cost</th>
						<th class="px-4 py-2.5">Failovers</th>
						<th class="px-4 py-2.5">Retries</th>
					</tr>
				</thead>
				<tbody class="divide-y divide-ctp-surface0 font-mono">
					{#each missionStore.snapshot.telemetry_summaries as row (row.run_id)}
						<tr>
							<td class="px-4 py-2.5">
								<a href="/runs/{row.run_id}" class="text-ctp-blue hover:underline">{row.run_id}</a>
							</td>
							<td class="px-4 py-2.5 text-ctp-text">{row.total_input_tokens.toLocaleString()}</td>
							<td class="px-4 py-2.5 text-ctp-text">{row.total_output_tokens.toLocaleString()}</td>
							<td class="px-4 py-2.5 text-ctp-green">{row.total_cost_usd.toFixed(4)} USD</td>
							<td class="px-4 py-2.5 text-ctp-yellow">{row.model_failover_count}</td>
							<td class="px-4 py-2.5 text-ctp-text">{row.retry_count}</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</div>
