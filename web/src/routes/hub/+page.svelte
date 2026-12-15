<script lang="ts">
	import { missionStore } from '$lib/store.svelte';

	type HubTab = 'personas' | 'memory' | 'nodes' | 'plugins' | 'telemetry';
	let activeTab = $state<HubTab>('personas');
</script>

<div class="max-w-6xl mx-auto space-y-5">
	<div>
		<h1 class="text-lg font-semibold text-white">Factory Hub (Centralized Config & Meaningful Hints)</h1>
		<p class="text-xs text-zinc-400">
			Live schema-backed slices of Personas, Multi-Layer Memory, Nodes, Vendor-Neutral Plugins, and Run Telemetry.
		</p>
	</div>

	<div class="flex flex-wrap gap-1.5 border-b border-zinc-800 pb-3 text-xs">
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
					? 'bg-indigo-500/20 text-indigo-200 border border-indigo-400/40'
					: 'text-zinc-400 hover:text-zinc-200 hover:bg-zinc-900'}"
			>
				{tab.label}
			</button>
		{/each}
	</div>

	{#if activeTab === 'personas'}
		<div class="grid md:grid-cols-2 gap-4">
			{#each missionStore.snapshot.personas as p (p.id)}
				<div class="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-2.5 text-xs">
					<div class="flex items-center justify-between">
						<div class="text-sm font-semibold text-white">{p.name}</div>
						<span class="font-mono text-zinc-500">{p.id}</span>
					</div>
					<p class="text-zinc-300">{p.role}</p>
					<div class="space-y-1">
						<div class="text-[11px] text-zinc-400">Ordered Model Failover Chain:</div>
						<div class="flex flex-wrap gap-1.5">
							{#each p.models as m, i}
								<span
									class="rounded border px-2 py-0.5 font-mono text-[11px] {i === 0
										? 'border-indigo-400/40 bg-indigo-500/15 text-indigo-200'
										: 'border-zinc-700 bg-zinc-950 text-zinc-300'}"
								>
									{i === 0 ? 'primary' : `fallback #${i}`}: {m.provider}/{m.id}:{m.thinking}
								</span>
							{/each}
						</div>
					</div>
					<div class="flex items-center justify-between text-[11px] text-zinc-400 pt-1 border-t border-zinc-800">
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
			{#if missionStore.snapshot.memory_proposals.length > 0}
				<div class="space-y-2">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-amber-300">
						Pending Memory Promotions ({missionStore.snapshot.memory_proposals.length})
					</h2>
					{#each missionStore.snapshot.memory_proposals as mp (mp.id)}
						<div class="rounded-xl border border-amber-500/30 bg-zinc-900/60 p-4 text-xs space-y-1.5">
							<div class="flex items-center justify-between">
								<span class="font-mono text-amber-200">[{mp.target_layer}] {mp.target_path}</span>
								<span class="uppercase text-[10px] text-zinc-400">{mp.status}</span>
							</div>
							<p class="text-zinc-300">{mp.rationale}</p>
							<pre class="rounded bg-zinc-950 p-2.5 font-mono text-[11px] text-emerald-300 overflow-x-auto">{mp.diff_markdown}</pre>
						</div>
					{/each}
				</div>
			{/if}

			<div class="grid md:grid-cols-2 gap-4">
				{#each missionStore.snapshot.memory_docs as doc (doc.id)}
					<div class="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-1.5 text-xs">
						<div class="flex items-center justify-between">
							<span class="font-semibold text-white">{doc.title}</span>
							<span class="rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] uppercase text-indigo-300">
								{doc.layer}
							</span>
						</div>
						<div class="font-mono text-[11px] text-zinc-500">{doc.rel_path}</div>
						<p class="text-zinc-300">{doc.body}</p>
					</div>
				{/each}
			</div>
		</div>
	{:else if activeTab === 'nodes'}
		<div class="grid md:grid-cols-2 gap-4">
			{#each missionStore.snapshot.nodes as node (node.id)}
				<div class="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-2 text-xs">
					<div class="flex items-center justify-between">
						<div class="text-sm font-semibold text-white">{node.label}</div>
						<span
							class="rounded-full px-2 py-0.5 text-[11px] {node.health.status === 'online'
								? 'bg-emerald-500/20 text-emerald-300'
								: 'bg-zinc-800 text-zinc-400'}"
						>
							{node.health.status}
						</span>
					</div>
					<div class="font-mono text-zinc-400">
						id={node.id} · transport={node.transport_kind} · mux={node.mux_kind}
					</div>
					{#if node.ssh_host}
						<div class="font-mono text-indigo-300">outbound: {node.ssh_host}</div>
					{/if}
					{#if node.health.message}
						<p class="text-zinc-400">{node.health.message}</p>
					{/if}
				</div>
			{/each}
		</div>
	{:else if activeTab === 'plugins'}
		<div class="grid md:grid-cols-2 gap-4">
			{#each missionStore.snapshot.plugins as plugin (plugin.id)}
				<div class="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4 space-y-2 text-xs">
					<div class="flex items-center justify-between">
						<div class="text-sm font-semibold text-white">{plugin.name}</div>
						<span class="font-mono text-zinc-500">v{plugin.version}</span>
					</div>
					{#if plugin.message}<p class="text-zinc-300">{plugin.message}</p>{/if}
					<div class="flex flex-wrap gap-1">
						{#each plugin.capabilities as cap}
							<span class="rounded bg-zinc-950 border border-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-300">
								{cap}
							</span>
						{/each}
					</div>
				</div>
			{/each}
		</div>
	{:else}
		<div class="rounded-xl border border-zinc-800 bg-zinc-900/50 overflow-hidden">
			<table class="w-full text-left text-xs">
				<thead class="bg-zinc-900 border-b border-zinc-800 text-zinc-400">
					<tr>
						<th class="px-4 py-2.5">Run ID</th>
						<th class="px-4 py-2.5">Input Tokens</th>
						<th class="px-4 py-2.5">Output Tokens</th>
						<th class="px-4 py-2.5">Est. Cost</th>
						<th class="px-4 py-2.5">Failovers</th>
						<th class="px-4 py-2.5">Retries</th>
					</tr>
				</thead>
				<tbody class="divide-y divide-zinc-800/70 font-mono">
					{#each missionStore.snapshot.telemetry_summaries as row (row.run_id)}
						<tr>
							<td class="px-4 py-2.5">
								<a href="/runs/{row.run_id}" class="text-indigo-300 hover:underline">{row.run_id}</a>
							</td>
							<td class="px-4 py-2.5">{row.total_input_tokens.toLocaleString()}</td>
							<td class="px-4 py-2.5">{row.total_output_tokens.toLocaleString()}</td>
							<td class="px-4 py-2.5 text-emerald-300">{row.total_cost_usd.toFixed(4)} USD</td>
							<td class="px-4 py-2.5 text-amber-300">{row.model_failover_count}</td>
							<td class="px-4 py-2.5">{row.retry_count}</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</div>
