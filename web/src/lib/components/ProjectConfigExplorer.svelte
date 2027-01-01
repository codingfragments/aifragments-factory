<script lang="ts">
	import { buildProjectConfigExplorerModel } from '$lib/project-config-explorer';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		projectId: string;
	}
	let { projectId }: Props = $props();

	let copiedJson = $state(false);

	const model = $derived(
		buildProjectConfigExplorerModel(missionStore.snapshot, missionStore.workflows, projectId, {
			workflowsLoaded: missionStore.workflowsLoaded,
			workflowsError: missionStore.workflowsError
		})
	);

	async function copyEffectiveJson() {
		if (!model) return;
		try {
			await navigator.clipboard.writeText(JSON.stringify(model, null, 2));
			copiedJson = true;
			setTimeout(() => {
				copiedJson = false;
			}, 1600);
		} catch {
			// clipboard unavailable
		}
	}

	function pluginStatusClass(status: string): string {
		if (status === 'active') return 'text-ctp-status-green';
		if (status === 'degraded') return 'text-ctp-status-yellow';
		return 'text-ctp-overlay1';
	}
</script>

{#if !model}
	<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-5 text-xs text-ctp-subtext0">
		Select a project to inspect its resolved effective configuration.
	</div>
{:else}
	<div class="space-y-4 text-xs">
		<!-- Header Banner -->
		<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 flex flex-wrap items-center justify-between gap-3">
			<div>
				<div class="flex items-center gap-2">
					<h3 class="text-sm font-semibold text-ctp-text">
						Effective Project Configuration — {model.project.name}
					</h3>
					<span class="rounded border border-ctp-sky/45 bg-ctp-sky/12 px-1.5 py-0.2 font-mono text-[10px] uppercase text-ctp-sky">
						Read-Only Explorer (#33)
					</span>
				</div>
				<p class="text-[11px] text-ctp-subtext0 mt-0.5">
					Resolved live from coordinator state (workflow, harness/node eligibility, persona models, merged 3-layer MCP allowlists, project-applicable memory counts, and coordinator plugins).
				</p>
			</div>
			<button
				type="button"
				onclick={() => void copyEffectiveJson()}
				class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
			>
				{copiedJson ? 'Copied JSON!' : 'Copy JSON'}
			</button>
		</div>

		<!-- Row 1: Effective Workflow + Effective Harness & Compute -->
		<div class="grid gap-4 xl:grid-cols-2">
			<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2.5">
				<div class="flex items-center justify-between gap-2">
					<h4 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
						Effective Workflow
					</h4>
					<span class="font-mono text-[11px] text-ctp-lavender">{model.workflow.id}</span>
				</div>
				{#if model.workflow.catalogError}
					<div class="rounded border border-ctp-red/45 bg-ctp-red/12 px-2.5 py-1.5 text-[11px] text-ctp-status-red">
						Workflow catalog unavailable ({model.workflow.catalogError}).
					</div>
				{:else if model.workflow.catalogLoading}
					<div class="rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-[11px] text-ctp-subtext0">
						Loading workflow catalog…
					</div>
				{:else if model.workflow.missingInCatalog}
					<div class="rounded border border-ctp-yellow/50 bg-ctp-yellow/15 px-2.5 py-1.5 text-[11px] text-ctp-status-yellow">
						Workflow <code class="font-mono">{model.workflow.id}</code> is not in the loaded catalog. Choose a replacement in Project Settings before starting new runs.
					</div>
				{:else if model.workflow.isLegacyV1}
					<p class="text-[11px] text-ctp-subtext1">
						Legacy 6-stage built-in SDLC pipeline (<code class="font-mono">discover → plan → implement → test → review → pr_deploy</code>).
					</p>
				{:else if model.workflow.spec}
					<p class="text-[11px] text-ctp-subtext1">{model.workflow.spec.summary}</p>
					<div class="flex flex-wrap gap-1.5 font-mono text-[10px]">
						<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-ctp-subtext1">
							family: {model.workflow.spec.workflow_family}
						</span>
						<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-ctp-subtext1">
							branch: {model.workflow.spec.delivery.branch_strategy}
						</span>
						<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-ctp-subtext1">
							merge: {model.workflow.spec.delivery.merge_mode}
						</span>
					</div>
					<div class="space-y-1 pt-1">
						{#each model.workflow.stages as st (st.id)}
							<div class="flex flex-wrap items-center justify-between gap-2 rounded border border-ctp-surface0 bg-ctp-base px-2.5 py-1 text-[11px]">
								<span class="font-mono text-ctp-text">{st.id}</span>
								<div class="flex flex-wrap items-center gap-1.5 text-[10px] font-mono text-ctp-subtext0">
									<span class="rounded bg-ctp-surface0 px-1.5 py-0.2">{st.kind}</span>
									{#if st.persona}
										<span class="text-ctp-lavender">{st.persona}</span>
									{/if}
									{#if st.harnessOverride}
										<span class="rounded border border-ctp-sky/40 bg-ctp-sky/12 px-1.5 py-0.2 text-ctp-sky">
											harness={st.harnessOverride}
										</span>
									{/if}
									{#if st.outputs.length > 0}
										<span class="text-ctp-overlay1">→ {st.outputs.join(', ')}</span>
									{/if}
								</div>
							</div>
						{/each}
					</div>
				{/if}
			</section>

			<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2.5">
				<div class="flex items-center justify-between gap-2">
					<h4 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
						Effective Harness, Nodes &amp; Applicable Fallback Rules
					</h4>
					<span class="rounded border border-ctp-lavender/40 bg-ctp-lavender/12 px-2 py-0.5 font-mono text-[10.5px] text-ctp-lavender">
						{model.harness.effectiveId}
					</span>
				</div>
				<div class="text-[11px] text-ctp-subtext0">
					Source:
					<strong class="text-ctp-text">
						{model.harness.source === 'project_override'
							? 'Project Override'
							: 'Global Factory Default'}
					</strong>
					{#if model.harness.profile}
						· kind=<code class="font-mono">{model.harness.profile.kind}</code>
					{/if}
				</div>

				<div class="space-y-1">
					<div class="text-[10.5px] font-semibold text-ctp-subtext0">
						Online Compatible Worker Nodes ({model.harness.onlineEligibleNodes.length})
					</div>
					<div class="flex flex-wrap gap-1.5">
						{#each model.harness.onlineEligibleNodes as node (node.id)}
							<span class="rounded border border-ctp-green/40 bg-ctp-green/12 px-2 py-0.5 font-mono text-[10.5px] text-ctp-status-green">
								● {node.label}
							</span>
						{:else}
							<span class="text-ctp-status-yellow text-[11px]">
								No online nodes currently advertise harness <code>{model.harness.effectiveId}</code>.
							</span>
						{/each}
					</div>
					{#if model.harness.offlineCompatibleNodes.length > 0}
						<div class="text-[10px] text-ctp-overlay1">
							Offline / degraded compatible: {model.harness.offlineCompatibleNodes
								.map((n) => `${n.label} (${n.health.status})`)
								.join(', ')}
						</div>
					{/if}
				</div>

				{#if model.harness.qualifyingNodeGroups.length > 0}
					<div class="space-y-1">
						<div class="text-[10.5px] font-semibold text-ctp-subtext0">
							Qualifying NodeGroups ({model.harness.qualifyingNodeGroups.length})
						</div>
						<div class="flex flex-wrap gap-1.5">
							{#each model.harness.qualifyingNodeGroups as grp (grp.id)}
								<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 font-mono text-[10.5px] text-ctp-subtext1">
									{grp.name} ({grp.node_ids.length} members)
								</span>
							{/each}
						</div>
					</div>
				{/if}

				{#if model.harness.applicableFallbackRules.length > 0}
					<div class="space-y-1">
						<div class="text-[10.5px] font-semibold text-ctp-subtext0">
							Applicable Fallback Rules from <code class="font-mono">{model.harness.effectiveId}</code> ({model.harness.applicableFallbackRules.length})
						</div>
						<div class="space-y-1">
							{#each model.harness.applicableFallbackRules as rule (rule.id)}
								<div class="rounded border border-ctp-surface0 bg-ctp-base px-2 py-1 font-mono text-[10.5px] text-ctp-subtext1">
									#{rule.priority} [{rule.id}] {rule.persona_id ?? '*'} → {rule.target_harness_ids.join(', ')}
								</div>
							{/each}
						</div>
					</div>
				{/if}
			</section>
		</div>

		<!-- Row 2: Effective Personas, Models & Merged MCP Servers -->
		<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2.5">
			<h4 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
				Resolved Personas, Model Chains &amp; Effective MCP Servers on <code class="font-mono text-ctp-lavender">{model.harness.effectiveId}</code> ({model.personas.length})
			</h4>
			<div class="overflow-x-auto rounded-lg border border-ctp-surface0">
				<table class="w-full border-collapse text-[11px]">
					<thead class="bg-ctp-base text-ctp-subtext0">
						<tr>
							<th class="border-b border-ctp-surface0 px-3 py-1.5 text-left font-semibold">Persona</th>
							<th class="border-b border-ctp-surface0 px-3 py-1.5 text-left font-semibold">Eligibility</th>
							<th class="border-b border-ctp-surface0 px-3 py-1.5 text-left font-semibold">Resolved Model Chain</th>
							<th class="border-b border-ctp-surface0 px-3 py-1.5 text-left font-semibold">Effective MCP Allowlist</th>
						</tr>
					</thead>
					<tbody class="divide-y divide-ctp-surface0/60">
						{#each model.personas as p (p.personaId)}
							<tr>
								<td class="px-3 py-1.5 font-mono text-ctp-text whitespace-nowrap">{p.personaId}</td>
								<td class="px-3 py-1.5 whitespace-nowrap">
									{#if p.eligibilityStatus === 'declined'}
										<span class="rounded border border-ctp-yellow/50 bg-ctp-yellow/15 px-1.5 py-0.2 text-[10px] text-ctp-status-yellow">
											declined{p.fallbackTargets.length > 0 ? ` (candidate: ${p.fallbackTargets[0]})` : ' (gate)'}
										</span>
									{:else if p.eligibilityStatus === 'missing_models'}
										<span class="rounded border border-ctp-red/45 bg-ctp-red/12 px-1.5 py-0.2 text-[10px] text-ctp-status-red">
											no models{p.fallbackTargets.length > 0 ? ` (candidate: ${p.fallbackTargets[0]})` : ' (gate)'}
										</span>
									{:else}
										<span class="rounded border border-ctp-green/40 bg-ctp-green/12 px-1.5 py-0.2 text-[10px] text-ctp-status-green">
											eligible
										</span>
									{/if}
								</td>
								<td class="px-3 py-1.5 font-mono text-[10.5px] text-ctp-subtext1">
									{#if p.resolvedModels.length > 0}
										{p.resolvedModels.join(' → ')}
									{:else}
										<span class="italic text-ctp-status-yellow">
											unassigned{p.fallbackTargets.length > 0 ? ` (fallback: ${p.fallbackTargets.join(', ')})` : ' (HarnessSelection gate)'}
										</span>
									{/if}
								</td>
								<td class="px-3 py-1.5 font-mono text-[10.5px] text-ctp-subtext0">
									{#if p.effectiveMcpServers.length > 0}
										{p.effectiveMcpServers.map((s) => `${s.name} (${s.origin})`).join(', ')}
									{:else}
										<span class="text-ctp-overlay1">--no-mcp</span>
									{/if}
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		</section>

		<!-- Row 3: Memory Topology, Security Policy, Base MCP Layer & Coordinator Plugins -->
		<div class="grid gap-4 xl:grid-cols-2">
			<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2.5">
				<h4 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
					Project-Applicable Memory Topology ({model.memory.totalApplicableDocs} docs)
				</h4>
				<div class="font-mono text-[11px] text-ctp-subtext1 break-all">
					memory_root: <span class="text-ctp-text">{model.memory.memoryRoot}</span>
				</div>
				<div class="flex flex-wrap gap-1.5 text-[10.5px] font-mono">
					<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5">
						trust_project_pi: {String(model.memory.trustProjectPi)}
					</span>
					<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5">
						trust_project_workflows: {String(model.memory.trustProjectWorkflows)}
					</span>
					<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5">
						strict_arch_blocking: {String(model.memory.strictArchBlocking)}
					</span>
				</div>
				<div class="space-y-1 text-xs" data-testid="linked-memory-templates">
					<h4 class="font-medium">Linked Project Memory Templates</h4>
					{#each model.memory.templates as pack (pack.slug)}
						<p class="break-words text-ctp-subtext1">
							<code>{pack.slug}</code> · {pack.docCount} {pack.docCount === 1 ? 'doc' : 'docs'}
							(including {pack.skillCount} {pack.skillCount === 1 ? 'skill' : 'skills'})
							{#if !pack.docCount}
								<span class="text-ctp-yellow">Missing template: no indexed documents</span>
							{/if}
						</p>
					{:else}
						<p class="text-ctp-subtext0">No subscriptions</p>
					{/each}
				</div>
				<div class="flex flex-wrap gap-1.5 font-mono text-[10px]">
					{#each Object.entries(model.memory.countsByLayer) as [layer, count]}
						<span class="rounded bg-ctp-base border border-ctp-surface0 px-2 py-0.5 text-ctp-subtext1">
							{layer}: {count}
						</span>
					{/each}
				</div>
				<div class="space-y-1.5 pt-1">
					{#each model.memory.repos as entry (entry.repo.id)}
						<div class="rounded border border-ctp-surface0 bg-ctp-base p-2.5 space-y-0.5">
							<div class="flex items-center justify-between gap-2 font-mono text-[11px]">
								<span class="text-ctp-text font-semibold">{entry.repo.slug}</span>
								<span class="text-ctp-overlay1">
									branch={entry.repo.default_branch} · role={entry.repo.arch_role} · docs={entry.docCount}
								</span>
							</div>
							<div class="font-mono text-[10px] text-ctp-overlay1 truncate">
								{entry.repo.local_path}
							</div>
							<div class="font-mono text-[10px] text-ctp-subtext1">
								in_repo_memory_paths:
								{(entry.repo.in_repo_memory_paths ?? []).length > 0
									? entry.repo.in_repo_memory_paths.join(', ')
									: '(none)'}
							</div>
						</div>
					{/each}
				</div>
			</section>

			<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-3">
				<div class="space-y-1.5">
					<h4 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
						Base Harness MCP Servers ({model.harness.baseMcpServers.length})
					</h4>
					<p class="text-[11px] text-ctp-subtext0">{model.mcpPolicy.note}</p>
					{#if model.harness.baseMcpServers.length > 0}
						<div class="space-y-1">
							{#each model.harness.baseMcpServers as srv (srv.name)}
								<div class="rounded border border-ctp-surface0 bg-ctp-base px-2.5 py-1.5 font-mono text-[10.5px] space-y-0.5">
									<div class="flex items-center justify-between gap-2 text-ctp-text">
										<span>{srv.name}</span>
										<span class="text-[10px] text-ctp-lavender">{srv.origin}</span>
									</div>
									<div class="text-[10px] text-ctp-overlay1 truncate">{srv.transport}</div>
									{#if srv.envPassthrough.length > 0}
										<div class="text-[10px] text-ctp-subtext0">
											env_passthrough: {srv.envPassthrough.join(', ')}
										</div>
									{/if}
								</div>
							{/each}
						</div>
					{:else}
						<div class="rounded border border-ctp-surface0 bg-ctp-base px-2.5 py-1.5 font-mono text-[10.5px] text-ctp-overlay1">
							No base harness MCP servers configured (personas without explicit servers launch with --no-mcp).
						</div>
					{/if}
				</div>

				<div class="space-y-1.5 pt-2 border-t border-ctp-surface0">
					<h4 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
						Coordinator Plugins ({model.plugins.length})
					</h4>
					<div class="space-y-1">
						{#each model.plugins as plugin (plugin.id)}
							<div class="flex flex-wrap items-center justify-between gap-2 rounded border border-ctp-surface0 bg-ctp-base px-2.5 py-1.5 text-[11px]">
								<span class="font-medium text-ctp-text">{plugin.name}</span>
								<div class="flex items-center gap-1.5 font-mono text-[10px]">
									<span class="rounded bg-ctp-surface0 px-1.5 py-0.2 text-ctp-subtext1">
										{plugin.builtin ? 'core' : 'stdio-rpc'}
									</span>
									<span class={pluginStatusClass(plugin.status)}>{plugin.status}</span>
								</div>
							</div>
						{/each}
					</div>
				</div>
			</section>
		</div>
	</div>
{/if}
