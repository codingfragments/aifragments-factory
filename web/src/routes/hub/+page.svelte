<script lang="ts">
	import { page } from '$app/state';
	import type {
		MemoryAwarenessEvent,
		MemoryDoc,
		MemoryLayer,
		MemorySourceKind,
		ResolvedPersona,
		WorkflowStageSpecV2
	} from '$lib/generated';
	import {
		awarenessAttentionCount,
		buildSkillsExtensionsCatalog,
		computeTelemetryRollup,
		dimensionMetaFor,
		emptyPersonaFormDraft,
		filterMemoryDocs,
		isAwarenessUnacknowledged,
		MEMORY_DIMENSIONS,
		parsePersonaFormDraft,
		personaToFormDraft,
		summarizeWorkflowStages,
		type PersonaFormDraft
	} from '$lib/hub';
	import { missionStore } from '$lib/store.svelte';

	type HubTab = 'personas' | 'workflows' | 'skills' | 'memory' | 'nodes' | 'telemetry';
	const VALID_TABS: readonly HubTab[] = [
		'personas',
		'workflows',
		'skills',
		'memory',
		'nodes',
		'telemetry'
	];

	function initialTabFromUrl(): HubTab {
		const raw = page.url.searchParams.get('tab');
		if (raw && (VALID_TABS as readonly string[]).includes(raw)) {
			return raw as HubTab;
		}
		return 'personas';
	}

	let activeTab = $state<HubTab>(initialTabFromUrl());

	// ---- Persona CRUD state ----
	let personaModalMode = $state<'create' | 'edit' | null>(null);
	let personaDraft = $state<PersonaFormDraft>(emptyPersonaFormDraft());
	let personaFormError = $state<string | null>(null);
	let personaSaving = $state(false);
	let deletingPersonaId = $state<string | null>(null);

	// ---- Memory & Awareness state ----
	let memoryQuery = $state('');
	let memoryResults = $state<MemoryDoc[] | null>(null);
	let activeMemoryLayer = $state<MemoryLayer | 'all'>('all');
	let activeSourceKind = $state<MemorySourceKind | 'all'>('all');
	let busyAwarenessId = $state<string | null>(null);

	// ---- Workflow Catalog state ----
	let selectedWorkflowId = $state<string | null>(null);

	const effectiveWorkflows = $derived(missionStore.workflows);
	const selectedWorkflow = $derived(
		effectiveWorkflows.find((w) => w.id === selectedWorkflowId) ?? effectiveWorkflows[0] ?? null
	);

	const skillsCatalog = $derived(buildSkillsExtensionsCatalog(missionStore.snapshot.personas));
	const unackedAwarenessCount = $derived(
		awarenessAttentionCount(missionStore.snapshot.memory_awareness_events)
	);
	const pendingProposalsCount = $derived(
		missionStore.snapshot.memory_proposals.filter((p) => p.status === 'pending').length
	);
	const telemetryRollup = $derived(
		computeTelemetryRollup(missionStore.snapshot.telemetry_summaries)
	);

	const baseMemoryDocs = $derived(
		memoryQuery.trim() && memoryResults !== null ? memoryResults : missionStore.snapshot.memory_docs
	);
	const displayedMemoryDocs = $derived(
		filterMemoryDocs(baseMemoryDocs, activeMemoryLayer, activeSourceKind)
	);

	const demoSuffix = $derived(missionStore.staticMode ? '?demo=1' : '');

	const runTitleMap = $derived.by(() => {
		const reqById = new Map(missionStore.snapshot.requirements.map((r) => [r.id, r]));
		const out = new Map<string, string>();
		for (const run of missionStore.snapshot.runs) {
			out.set(run.id, reqById.get(run.requirement_id)?.title ?? run.id);
		}
		return out;
	});

	function openCreatePersona() {
		personaDraft = emptyPersonaFormDraft();
		personaFormError = null;
		personaModalMode = 'create';
	}

	function openEditPersona(persona: ResolvedPersona) {
		personaDraft = personaToFormDraft(persona);
		personaFormError = null;
		personaModalMode = 'edit';
	}

	function closePersonaModal() {
		personaModalMode = null;
		personaFormError = null;
	}

	async function handleSavePersona(e: SubmitEvent) {
		e.preventDefault();
		const parsed = parsePersonaFormDraft(personaDraft);
		if (!parsed.ok) {
			personaFormError = parsed.error;
			return;
		}
		personaSaving = true;
		personaFormError = null;
		try {
			const res =
				personaModalMode === 'edit'
					? await missionStore.updatePersona(parsed.persona.id, parsed.persona)
					: await missionStore.createPersona(parsed.persona);
			if (res.ok) {
				personaModalMode = null;
			} else if (res.error) {
				personaFormError = res.error;
			}
		} finally {
			personaSaving = false;
		}
	}

	async function handleDeletePersona(id: string) {
		deletingPersonaId = id;
		try {
			await missionStore.deletePersona(id);
		} finally {
			deletingPersonaId = null;
		}
	}

	async function handleMemorySearch(e: SubmitEvent) {
		e.preventDefault();
		memoryResults = await missionStore.searchMemory(memoryQuery);
	}

	async function handleAcknowledgeAwareness(ev: MemoryAwarenessEvent) {
		busyAwarenessId = ev.id;
		try {
			await missionStore.acknowledgeMemoryAwareness(ev.id);
		} finally {
			busyAwarenessId = null;
		}
	}

	async function handleRevertAwareness(ev: MemoryAwarenessEvent) {
		busyAwarenessId = ev.id;
		try {
			await missionStore.revertMemoryAwareness(ev.id);
		} finally {
			busyAwarenessId = null;
		}
	}

	function governanceBadgeClass(tier: 'strict_pr' | 'approval_gate' | 'auto_with_awareness'): string {
		if (tier === 'strict_pr') return 'border-ctp-red/40 bg-ctp-red/15 text-ctp-status-red';
		if (tier === 'approval_gate') return 'border-ctp-yellow/40 bg-ctp-yellow/15 text-ctp-status-yellow';
		return 'border-ctp-teal/40 bg-ctp-teal/15 text-ctp-teal';
	}

	function stageKindBadgeClass(kind: WorkflowStageSpecV2['kind']): string {
		if (kind === 'human') return 'border-ctp-yellow/45 bg-ctp-yellow/15 text-ctp-status-yellow';
		if (kind === 'wait') return 'border-ctp-lavender/45 bg-ctp-lavender/15 text-ctp-lavender';
		if (kind === 'change_loop') return 'border-ctp-teal/45 bg-ctp-teal/15 text-ctp-teal';
		return 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1';
	}

	function awarenessStatusPill(ev: MemoryAwarenessEvent): { label: string; cls: string } {
		if (ev.status === 'reverted') {
			return { label: 'Reverted', cls: 'border-ctp-surface1 bg-ctp-surface0 text-ctp-subtext0' };
		}
		if (ev.status === 'revert_conflict' || ev.status === 'failed') {
			return {
				label: ev.status === 'revert_conflict' ? 'Revert Conflict' : 'Failed',
				cls: 'border-ctp-red/45 bg-ctp-red/15 text-ctp-status-red'
			};
		}
		if (ev.status === 'pending_write' || ev.status === 'reverting') {
			return {
				label: ev.status === 'pending_write' ? 'Pending Write' : 'Reverting…',
				cls: 'border-ctp-lavender/45 bg-ctp-lavender/15 text-ctp-lavender'
			};
		}
		if (ev.acknowledged_at_ms !== null) {
			return {
				label: 'Acknowledged',
				cls: 'border-ctp-green/40 bg-ctp-green/15 text-ctp-status-green'
			};
		}
		return {
			label: 'Needs Review',
			cls: 'border-ctp-yellow/50 bg-ctp-yellow/18 text-ctp-status-yellow'
		};
	}

	function formatTransitions(transitions: Record<string, string | undefined>): Array<[string, string]> {
		return Object.entries(transitions).filter((entry): entry is [string, string] => Boolean(entry[1]));
	}
</script>

<div class="max-w-6xl mx-auto space-y-5">
	<div class="flex flex-wrap items-start justify-between gap-3">
		<div>
			<h1 class="text-lg font-semibold text-ctp-text">
				Factory Hub — 6-Pillar Control Plane
			</h1>
			<p class="text-xs text-ctp-subtext0">
				Personas, Workflow v2 Playbooks, Skills &amp; MCP Allowlists, 6-Dimension Memory &amp; Awareness Feed, Worker Nodes &amp; Plugins, and Run Telemetry.
			</p>
		</div>
		{#if activeTab === 'personas'}
			<button
				type="button"
				onclick={openCreatePersona}
				class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text transition cursor-pointer"
			>
				+ New Persona
			</button>
		{/if}
	</div>

	<!-- 6-Pillar Navigation Tabs -->
	<div class="flex flex-wrap gap-1.5 border-b border-ctp-surface0 pb-3 text-xs" role="tablist">
		{#each [
			{ id: 'personas', label: `Personas (${missionStore.snapshot.personas.length})`, badge: 0 },
			{ id: 'workflows', label: `Workflows (${effectiveWorkflows.length})`, badge: 0 },
			{
				id: 'skills',
				label: `Skills & MCP (${skillsCatalog.skills.length + skillsCatalog.extensions.length})`,
				badge: 0
			},
			{
				id: 'memory',
				label: `Memory & Awareness (${missionStore.snapshot.memory_docs.length})`,
				badge: unackedAwarenessCount + pendingProposalsCount
			},
			{
				id: 'nodes',
				label: `Nodes & Plugins (${missionStore.snapshot.nodes.length + missionStore.snapshot.plugins.length})`,
				badge: 0
			},
			{
				id: 'telemetry',
				label: `Telemetry (${missionStore.snapshot.telemetry_summaries.length})`,
				badge: 0
			}
		] as tab}
			<button
				type="button"
				role="tab"
				aria-selected={activeTab === tab.id}
				onclick={() => (activeTab = tab.id as HubTab)}
				class="flex items-center gap-1.5 rounded-md px-3 py-1.5 font-medium transition cursor-pointer {activeTab === tab.id
					? 'bg-ctp-lavender/20 text-ctp-lavender border border-ctp-lavender/50'
					: 'text-ctp-subtext0 hover:text-ctp-text hover:bg-ctp-mantle border border-transparent'}"
			>
				<span>{tab.label}</span>
				{#if tab.badge > 0}
					<span class="rounded-full bg-ctp-yellow/20 border border-ctp-yellow/45 px-1.5 py-0.2 text-[10px] font-semibold text-ctp-status-yellow">
						{tab.badge}
					</span>
				{/if}
			</button>
		{/each}
	</div>

	<!-- PILLAR 1: PERSONAS (FULL CRUD) -->
	{#if activeTab === 'personas'}
		<div class="grid md:grid-cols-2 gap-4">
			{#each missionStore.snapshot.personas as p (p.id)}
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-3 text-xs flex flex-col justify-between">
					<div class="space-y-2.5">
						<div class="flex items-start justify-between gap-2">
							<div>
								<div class="text-sm font-semibold text-ctp-text">{p.name}</div>
								<div class="font-mono text-[11px] text-ctp-overlay1">{p.id}</div>
							</div>
							<div class="flex items-center gap-1.5">
								<button
									type="button"
									onclick={() => openEditPersona(p)}
									class="rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1 text-[11px] font-medium text-ctp-subtext1 hover:text-ctp-text hover:border-ctp-lavender/50 cursor-pointer"
								>
									Edit
								</button>
								<button
									type="button"
									disabled={deletingPersonaId === p.id}
									onclick={() => void handleDeletePersona(p.id)}
									class="rounded border border-ctp-red/35 bg-ctp-red/10 px-2.5 py-1 text-[11px] font-medium text-ctp-status-red hover:bg-ctp-red/20 disabled:opacity-50 cursor-pointer"
								>
									{deletingPersonaId === p.id ? 'Deleting…' : 'Delete'}
								</button>
							</div>
						</div>

						<p class="text-ctp-subtext1">{p.role}</p>

						<div class="space-y-1">
							<div class="text-[11px] text-ctp-subtext0">
								Ordered Model Failover Chain (threshold: {p.max_transient_errors_before_failover} transient errors):
							</div>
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

						<div class="flex flex-wrap gap-1.5 pt-0.5">
							{#each p.skills as skill}
								<span class="rounded border border-ctp-teal/35 bg-ctp-teal/10 px-1.5 py-0.5 font-mono text-[10px] text-ctp-teal">
									skill:{skill}
								</span>
							{/each}
							{#each p.extensions as ext}
								<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
									ext:{ext}
								</span>
							{/each}
							{#if p.mcp_allowlist.servers.length === 0}
								<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-overlay1">
									--no-mcp
								</span>
							{:else}
								{#each p.mcp_allowlist.servers as srv}
									<span class="rounded border border-ctp-yellow/40 bg-ctp-yellow/12 px-1.5 py-0.5 font-mono text-[10px] text-ctp-status-yellow">
										mcp:{srv.name}
									</span>
								{/each}
							{/if}
						</div>
					</div>

					<div class="flex items-center justify-between text-[11px] text-ctp-subtext0 pt-2 border-t border-ctp-surface0">
						<span>
							{p.skills.length} skill{p.skills.length === 1 ? '' : 's'} · {p.extensions.length} ext
						</span>
						<span class="font-mono">
							Budget cap: {p.stage_budget_cap_usd !== null ? `${p.stage_budget_cap_usd.toFixed(2)} USD` : 'unlimited'}
						</span>
					</div>
				</div>
			{/each}
		</div>

	<!-- PILLAR 2: WORKFLOW v2 PLAYBOOK CATALOG -->
	{:else if activeTab === 'workflows'}
		<div class="space-y-4">
			{#if !missionStore.staticMode && missionStore.workflowsError}
				<div class="rounded-xl border border-ctp-red/40 bg-ctp-red/10 p-4 text-xs flex items-center justify-between gap-3">
					<div class="text-ctp-status-red">
						Could not load live workflow catalog: {missionStore.workflowsError}
					</div>
					<button
						type="button"
						onclick={() => void missionStore.loadWorkflowCatalog()}
						class="rounded border border-ctp-red/45 px-3 py-1 font-medium text-ctp-status-red hover:bg-ctp-red/15 cursor-pointer"
					>
						Retry
					</button>
				</div>
			{/if}

			<div class="grid lg:grid-cols-[290px_1fr] gap-4 items-start">
				<!-- Playbook selector list -->
				<div class="space-y-2">
					{#each effectiveWorkflows as wf (wf.id)}
						{@const summary = summarizeWorkflowStages(wf)}
						{@const isSelected = selectedWorkflow?.id === wf.id}
						<button
							type="button"
							onclick={() => (selectedWorkflowId = wf.id)}
							class="w-full text-left rounded-xl border p-3.5 transition cursor-pointer space-y-1.5 {isSelected
								? 'border-ctp-lavender/60 bg-ctp-lavender/12'
								: 'border-ctp-surface0 bg-ctp-mantle hover:border-ctp-surface1'}"
						>
							<div class="flex items-center justify-between gap-2">
								<span class="font-mono text-xs font-semibold text-ctp-text">{wf.id}</span>
								<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0">
									{wf.delivery.branch_strategy}
								</span>
							</div>
							{#if wf.description}
								<p class="text-[11px] text-ctp-subtext1 leading-snug">{wf.description}</p>
							{/if}
							<div class="flex flex-wrap gap-1.5 pt-1 text-[10px] font-mono text-ctp-subtext0">
								<span>{summary.outerCount} outer</span>
								{#if summary.changeLoopCount > 0}
									<span>· {summary.changeLoopCount} change-loop</span>
								{/if}
								<span>· {summary.humanGateCount} gate{summary.humanGateCount === 1 ? '' : 's'}</span>
								{#if summary.waitSensorCount > 0}
									<span>· {summary.waitSensorCount} sensor</span>
								{/if}
							</div>
						</button>
					{/each}
				</div>

				<!-- Selected Playbook Detail & Stage Pipeline -->
				{#if selectedWorkflow}
					<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-5 space-y-4 text-xs">
						<div class="flex flex-wrap items-start justify-between gap-3 border-b border-ctp-surface0 pb-3">
							<div class="space-y-1">
								<div class="flex items-center gap-2">
									<h2 class="text-base font-semibold text-ctp-text font-mono">
										{selectedWorkflow.id}
									</h2>
									<span class="rounded bg-ctp-lavender/15 border border-ctp-lavender/40 px-2 py-0.5 font-mono text-[10px] text-ctp-lavender">
										v{selectedWorkflow.version} · {selectedWorkflow.workflow_family}
									</span>
								</div>
								{#if selectedWorkflow.description}
									<p class="text-ctp-subtext1">{selectedWorkflow.description}</p>
								{/if}
							</div>
						</div>

						<!-- Delivery & Memory Governance Policy Strip -->
						<div class="grid sm:grid-cols-2 xl:grid-cols-4 gap-2.5">
							<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5">
								<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Branch Strategy</div>
								<div class="font-mono text-ctp-text font-semibold mt-0.5">
									{selectedWorkflow.delivery.branch_strategy}
								</div>
								<div class="text-[10px] text-ctp-subtext0 mt-0.5">
									merge: {selectedWorkflow.delivery.merge_mode}
								</div>
							</div>
							<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5">
								<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Plan Invalidation</div>
								<div class="font-mono text-ctp-text font-semibold mt-0.5">
									{selectedWorkflow.delivery.on_plan_invalidated}
								</div>
								<div class="text-[10px] text-ctp-subtext0 mt-0.5">
									max revisions: {selectedWorkflow.delivery.max_plan_revisions}
								</div>
							</div>
							<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5">
								<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Conflict Policy</div>
								<div class="font-mono text-ctp-text font-semibold mt-0.5">
									{selectedWorkflow.delivery.conflict_policy.mode}
								</div>
								<div class="text-[10px] text-ctp-subtext0 mt-0.5">
									{selectedWorkflow.delivery.conflict_policy.resolver_persona} → {selectedWorkflow.delivery.conflict_policy.verifier_persona}
								</div>
							</div>
							<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5">
								<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Task Memory Cap</div>
								<div class="font-mono text-ctp-text font-semibold mt-0.5">
									{Math.round(selectedWorkflow.memory_defaults.task_max_bytes / 1024)} KiB
								</div>
								<div class="text-[10px] text-ctp-subtext0 mt-0.5">
									bounded per stage slice
								</div>
							</div>
						</div>

						<!-- Stage Pipeline -->
						<div class="space-y-2.5">
							<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
								Declarative Stage Pipeline ({selectedWorkflow.stages.length} outer stages)
							</h3>
							<div class="space-y-2">
								{#each selectedWorkflow.stages as stage, idx (stage.id)}
									<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2">
										<div class="flex flex-wrap items-center justify-between gap-2">
											<div class="flex flex-wrap items-center gap-2">
												<span class="font-mono text-[10px] text-ctp-overlay1">#{idx + 1}</span>
												<span class="font-semibold text-ctp-text">
													{stage.label ?? stage.id}
												</span>
												<span class="font-mono text-[11px] text-ctp-overlay1">{stage.id}</span>
												<span class="rounded border px-1.5 py-0.5 font-mono text-[10px] uppercase {stageKindBadgeClass(stage.kind)}">
													{stage.kind}
												</span>
												<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0">
													col:{stage.board_column}
												</span>
											</div>
											<div class="flex flex-wrap items-center gap-1.5 text-[10px] font-mono text-ctp-subtext0">
												{#if stage.persona}
													<span class="text-ctp-lavender">@{stage.persona}</span>
												{/if}
												{#if stage.allow_plan_edit}
													<span class="rounded border border-ctp-yellow/40 bg-ctp-yellow/10 px-1.5 py-0.5 text-ctp-status-yellow">
														plan-edit
													</span>
												{/if}
												{#if stage.require_human_confirm}
													<span class="rounded border border-ctp-yellow/40 bg-ctp-yellow/10 px-1.5 py-0.5 text-ctp-status-yellow">
														human-confirm
													</span>
												{/if}
											</div>
										</div>

										{#if formatTransitions(stage.transitions).length > 0}
											<div class="flex flex-wrap gap-1.5 text-[10px] font-mono">
												{#each formatTransitions(stage.transitions) as [k, target]}
													<span class="rounded bg-ctp-mantle border border-ctp-surface0 px-1.5 py-0.5 text-ctp-subtext1">
														{k} → <span class="text-ctp-text">{target}</span>
													</span>
												{/each}
											</div>
										{/if}

										<!-- Nested Change Loop Stages -->
										{#if stage.stages.length > 0}
											<div class="mt-2 pt-2 border-t border-ctp-surface0 space-y-1.5">
												<div class="text-[10px] font-semibold uppercase tracking-wider text-ctp-teal">
													Per-Change Loop ({stage.execution ?? 'sequential'} · source: {stage.source ?? 'plan.yaml#changes'})
												</div>
												<div class="grid sm:grid-cols-2 gap-2">
													{#each stage.stages as child (child.id)}
														<div class="rounded border border-ctp-surface0 bg-ctp-mantle p-2 space-y-1">
															<div class="flex items-center justify-between gap-1.5">
																<span class="font-medium text-ctp-text">{child.label ?? child.id}</span>
																<span class="rounded border px-1.5 py-0.2 font-mono text-[9px] uppercase {stageKindBadgeClass(child.kind)}">
																	{child.kind}
																</span>
															</div>
															<div class="flex items-center justify-between text-[10px] font-mono text-ctp-subtext0">
																<span>{child.id} · col:{child.board_column}</span>
																{#if child.persona}
																	<span class="text-ctp-lavender">@{child.persona}</span>
																{/if}
															</div>
														</div>
													{/each}
												</div>
											</div>
										{/if}
									</div>
								{/each}
							</div>
						</div>
					</div>
				{:else}
					<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-6 text-xs text-ctp-subtext0">
						No Workflow v2 playbooks loaded.
					</div>
				{/if}
			</div>
		</div>

	<!-- PILLAR 3: SKILLS, EXTENSIONS & 3-LAYER MCP ALLOWLIST -->
	{:else if activeTab === 'skills'}
		<div class="space-y-5 text-xs">
			<!-- Summary Strip -->
			<div class="grid sm:grid-cols-3 gap-3">
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4">
					<div class="text-[11px] uppercase tracking-wider text-ctp-subtext0">Registered Skills</div>
					<div class="text-2xl font-semibold text-ctp-text mt-1">{skillsCatalog.skills.length}</div>
					<div class="text-[11px] text-ctp-subtext0 mt-0.5">Mounted read-only per stage bundle</div>
				</div>
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4">
					<div class="text-[11px] uppercase tracking-wider text-ctp-subtext0">Harness Extensions</div>
					<div class="text-2xl font-semibold text-ctp-text mt-1">{skillsCatalog.extensions.length}</div>
					<div class="text-[11px] text-ctp-subtext0 mt-0.5">Structured bridge &amp; takeover hooks</div>
				</div>
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4">
					<div class="text-[11px] uppercase tracking-wider text-ctp-subtext0">Opt-In MCP Personas</div>
					<div class="text-2xl font-semibold text-ctp-text mt-1">
						{skillsCatalog.mcpAudit.filter((r) => !r.defaultDisabled).length} / {skillsCatalog.mcpAudit.length}
					</div>
					<div class="text-[11px] text-ctp-subtext0 mt-0.5">
						Default <span class="font-mono">--no-mcp</span>; host mcp.json never inherited
					</div>
				</div>
			</div>

			<div class="grid md:grid-cols-2 gap-4">
				<!-- Skills Inventory -->
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-3">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-teal">
						Skills Catalog ({skillsCatalog.skills.length})
					</h2>
					{#if skillsCatalog.skills.length === 0}
						<p class="text-ctp-subtext0">No skills attached to personas yet.</p>
					{:else}
						<div class="space-y-2">
							{#each skillsCatalog.skills as item (item.name)}
								<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-1.5">
									<div class="flex items-center justify-between">
										<span class="font-mono font-semibold text-ctp-text">{item.name}</span>
										<span class="font-mono text-[10px] text-ctp-subtext0">
											{item.personaIds.length} persona{item.personaIds.length === 1 ? '' : 's'}
										</span>
									</div>
									<div class="flex flex-wrap gap-1">
										{#each item.personaIds as pid}
											<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[10px] text-ctp-lavender">
												@{pid}
											</span>
										{/each}
									</div>
								</div>
							{/each}
						</div>
					{/if}
				</div>

				<!-- Extensions Inventory -->
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-3">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-lavender">
						Extensions Catalog ({skillsCatalog.extensions.length})
					</h2>
					{#if skillsCatalog.extensions.length === 0}
						<p class="text-ctp-subtext0">No extensions attached to personas yet.</p>
					{:else}
						<div class="space-y-2">
							{#each skillsCatalog.extensions as item (item.name)}
								<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-1.5">
									<div class="flex items-center justify-between">
										<span class="font-mono font-semibold text-ctp-text">{item.name}</span>
										<span class="font-mono text-[10px] text-ctp-subtext0">
											{item.personaIds.length} persona{item.personaIds.length === 1 ? '' : 's'}
										</span>
									</div>
									<div class="flex flex-wrap gap-1">
										{#each item.personaIds as pid}
											<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
												@{pid}
											</span>
										{/each}
									</div>
								</div>
							{/each}
						</div>
					{/if}
				</div>
			</div>

			<!-- 3-Layer MCP Allowlist Audit Matrix -->
			<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-hidden">
				<div class="px-4 py-3 border-b border-ctp-surface0 flex flex-wrap items-center justify-between gap-2">
					<div>
						<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
							3-Layer MCP Opt-In Allowlist Audit (Global → Project → Persona)
						</h2>
						<p class="text-[11px] text-ctp-subtext0">
							Personal <span class="font-mono">~/.pi/agent/mcp.json</span> is never inherited silently; secret env vars pass by name only.
						</p>
					</div>
				</div>
				<table class="w-full text-left text-xs">
					<thead class="border-b border-ctp-surface0 text-[11px] uppercase tracking-wider text-ctp-subtext0">
						<tr>
							<th class="px-4 py-2.5">Persona</th>
							<th class="px-4 py-2.5">Policy</th>
							<th class="px-4 py-2.5">Allowed Servers &amp; Env Passthrough</th>
						</tr>
					</thead>
					<tbody class="divide-y divide-ctp-surface0">
						{#each skillsCatalog.mcpAudit as row (row.personaId)}
							<tr>
								<td class="px-4 py-2.5">
									<div class="font-medium text-ctp-text">{row.personaName}</div>
									<div class="font-mono text-[10px] text-ctp-overlay1">{row.personaId}</div>
								</td>
								<td class="px-4 py-2.5">
									{#if row.defaultDisabled}
										<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 font-mono text-[10px] text-ctp-subtext0">
											--no-mcp (isolated)
										</span>
									{:else}
										<span class="rounded border border-ctp-yellow/45 bg-ctp-yellow/15 px-2 py-0.5 font-mono text-[10px] text-ctp-status-yellow">
											explicit opt-in ({row.servers.length})
										</span>
									{/if}
								</td>
								<td class="px-4 py-2.5 font-mono text-[11px]">
									{#if row.servers.length === 0}
										<span class="text-ctp-overlay1">none</span>
									{:else}
										<div class="space-y-1">
											{#each row.servers as srv}
												<div class="flex flex-wrap items-center gap-1.5">
													<span class="font-semibold text-ctp-text">{srv.name}</span>
													<span class="text-ctp-subtext0">
														{srv.url ?? `${srv.command ?? ''} ${srv.args.join(' ')}`.trim()}
													</span>
													{#each srv.env_passthrough as envName}
														<span class="rounded border border-ctp-lavender/35 bg-ctp-lavender/10 px-1.5 py-0.2 text-[10px] text-ctp-lavender">
															env:{envName}
														</span>
													{/each}
												</div>
											{/each}
										</div>
									{/if}
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		</div>

	<!-- PILLAR 4: 6-DIMENSION ORTHOGONAL MEMORY & AWARENESS FEED -->
	{:else if activeTab === 'memory'}
		<div class="space-y-5">
			<!-- Awareness Feed (Tier-3 Auto + Crash-Safe Git Journal) -->
			<div class="space-y-2.5">
				<div class="flex flex-wrap items-center justify-between gap-2">
					<div class="flex items-center gap-2">
						<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-teal">
							Awareness Feed — Auto-Promoted Memory Journal ({missionStore.snapshot.memory_awareness_events.length})
						</h2>
						{#if unackedAwarenessCount > 0}
							<span class="rounded-full border border-ctp-yellow/50 bg-ctp-yellow/18 px-2 py-0.5 text-[10px] font-semibold text-ctp-status-yellow">
								{unackedAwarenessCount} needs review
							</span>
						{/if}
					</div>
					<span class="text-[11px] text-ctp-subtext0">
						Tier-3 <span class="font-mono">auto_with_awareness</span> (WorkflowType &amp; Persona) · 1-click Acknowledge or Git Revert
					</span>
				</div>

				{#if missionStore.snapshot.memory_awareness_events.length === 0}
					<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 text-xs text-ctp-subtext0">
						No auto-promoted memory awareness events recorded yet.
					</div>
				{:else}
					<div class="space-y-2.5">
						{#each missionStore.snapshot.memory_awareness_events as ev (ev.id)}
							{@const pill = awarenessStatusPill(ev)}
							{@const needsReview = isAwarenessUnacknowledged(ev)}
							<div
								class="rounded-xl border p-4 text-xs space-y-2.5 {needsReview
									? 'border-ctp-yellow/45 bg-ctp-mantle'
									: 'border-ctp-surface0 bg-ctp-mantle'}"
							>
								<div class="flex flex-wrap items-center justify-between gap-2">
									<div class="flex flex-wrap items-center gap-2">
										<span class="rounded border px-1.5 py-0.5 font-mono text-[10px] uppercase {pill.cls}">
											{pill.label}
										</span>
										<span class="rounded border border-ctp-teal/35 bg-ctp-teal/10 px-1.5 py-0.5 font-mono text-[10px] uppercase text-ctp-teal">
											{ev.target_layer}
										</span>
										<span class="font-mono text-ctp-text font-medium">{ev.rel_path}</span>
										{#if ev.persona_id}
											<span class="font-mono text-[11px] text-ctp-lavender">@{ev.persona_id}</span>
										{/if}
									</div>
									<div class="flex items-center gap-2 font-mono text-[10px] text-ctp-overlay1">
										{#if ev.commit_sha}
											<span>commit {ev.commit_sha.slice(0, 10)}</span>
										{/if}
										{#if ev.revert_commit_sha}
											<span class="text-ctp-status-red">reverted {ev.revert_commit_sha.slice(0, 10)}</span>
										{/if}
										<a
											href="/runs/{ev.run_id}{demoSuffix}"
											class="text-ctp-lavender hover:underline"
										>
											{ev.run_id} ↗
										</a>
									</div>
								</div>

								<pre class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5 font-mono text-[11px] text-ctp-status-green overflow-x-auto whitespace-pre-wrap">{ev.diff_markdown}</pre>

								{#if ev.status === 'indexed'}
									<div class="flex flex-wrap items-center gap-2">
										{#if ev.acknowledged_at_ms === null}
											<button
												type="button"
												disabled={busyAwarenessId === ev.id}
												onclick={() => void handleAcknowledgeAwareness(ev)}
												class="rounded bg-ctp-action-success hover:bg-ctp-action-success-hover px-3 py-1 text-xs font-semibold text-ctp-action-success-text disabled:opacity-50 cursor-pointer"
											>
												Acknowledge
											</button>
										{/if}
										<button
											type="button"
											disabled={busyAwarenessId === ev.id}
											onclick={() => void handleRevertAwareness(ev)}
											class="rounded border border-ctp-red/40 bg-ctp-red/10 px-3 py-1 text-xs font-medium text-ctp-status-red hover:bg-ctp-red/20 disabled:opacity-50 cursor-pointer"
										>
											Revert Commit
										</button>
									</div>
								{/if}
							</div>
						{/each}
					</div>
				{/if}
			</div>

			<!-- Tier-2 Memory Promotion Proposals -->
			{#if missionStore.snapshot.memory_proposals.length > 0}
				<div class="space-y-2.5">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-status-yellow">
						Memory Promotion Proposals ({missionStore.snapshot.memory_proposals.length})
					</h2>
					{#each missionStore.snapshot.memory_proposals as mp (mp.id)}
						<div class="rounded-xl border border-ctp-yellow/40 bg-ctp-mantle p-4 text-xs space-y-2">
							<div class="flex items-center justify-between gap-2">
								<span class="font-mono text-ctp-status-yellow">[{mp.target_layer}] {mp.target_path}</span>
								<span class="uppercase font-mono text-[10px] text-ctp-subtext0">{mp.status}</span>
							</div>
							<p class="text-ctp-subtext1">{mp.rationale}</p>
							<pre class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5 font-mono text-[11px] text-ctp-status-green overflow-x-auto">{mp.diff_markdown}</pre>
							{#if mp.status === 'pending'}
								<div class="flex gap-2">
									<button
										type="button"
										onclick={() => void missionStore.acceptMemoryProposal(mp.id)}
										class="rounded bg-ctp-action-success hover:bg-ctp-action-success-hover px-3 py-1 text-xs font-semibold text-ctp-action-success-text cursor-pointer"
									>
										Accept &amp; Promote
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

			<!-- 6-Dimension FTS5 Explorer -->
			<div class="space-y-3">
				<div class="flex flex-wrap items-center justify-between gap-2">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
						6-Dimension Orthogonal Memory Explorer (SQLite FTS5)
					</h2>
					<div class="flex flex-wrap gap-1.5 text-[11px]">
						{#each [
							{ id: 'all', label: 'All Sources' },
							{ id: 'factory_repo', label: 'Factory Memory Repo' },
							{ id: 'in_repo', label: 'In-Repo (Read-Only)' }
						] as src}
							<button
								type="button"
								onclick={() => (activeSourceKind = src.id as MemorySourceKind | 'all')}
								class="rounded-md border px-2.5 py-1 transition cursor-pointer {activeSourceKind === src.id
									? 'border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender'
									: 'border-ctp-surface0 bg-ctp-mantle text-ctp-subtext0 hover:text-ctp-text'}"
							>
								{src.label}
							</button>
						{/each}
					</div>
				</div>

				<!-- 6-Dimension Filter Pills -->
				<div class="flex flex-wrap gap-1.5 text-[11px]">
					<button
						type="button"
						onclick={() => (activeMemoryLayer = 'all')}
						class="rounded-lg border px-2.5 py-1.5 transition cursor-pointer {activeMemoryLayer === 'all'
							? 'border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender font-semibold'
							: 'border-ctp-surface0 bg-ctp-mantle text-ctp-subtext0 hover:text-ctp-text'}"
					>
						All 6 Dimensions ({baseMemoryDocs.length})
					</button>
					{#each MEMORY_DIMENSIONS as dim (dim.layer)}
						{@const count = baseMemoryDocs.filter((d) => d.layer === dim.layer).length}
						<button
							type="button"
							title={dim.description}
							onclick={() => (activeMemoryLayer = dim.layer)}
							class="rounded-lg border px-2.5 py-1.5 transition cursor-pointer flex items-center gap-1.5 {activeMemoryLayer === dim.layer
								? 'border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender font-semibold'
								: 'border-ctp-surface0 bg-ctp-mantle text-ctp-subtext0 hover:text-ctp-text'}"
						>
							<span>{dim.shortLabel} ({count})</span>
							<span class="rounded border px-1 py-0.2 font-mono text-[9px] {governanceBadgeClass(dim.governance)}">
								{dim.governanceLabel}
							</span>
						</button>
					{/each}
				</div>

				<form onsubmit={handleMemorySearch} class="flex gap-2">
					<input
						type="search"
						bind:value={memoryQuery}
						oninput={() => {
							if (!memoryQuery.trim()) memoryResults = null;
						}}
						placeholder="Search all 6 Memory Dimensions (SQLite FTS5)..."
						class="flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-xs text-ctp-text placeholder:text-ctp-overlay0"
					/>
					<button
						type="submit"
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						Search
					</button>
				</form>

				{#if displayedMemoryDocs.length === 0}
					<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-5 text-xs text-ctp-subtext0">
						No memory documents match the current dimension, source, and search filters.
					</div>
				{:else}
					<div class="grid md:grid-cols-2 gap-4">
						{#each displayedMemoryDocs as doc (doc.id)}
							{@const meta = dimensionMetaFor(doc.layer)}
							<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2 text-xs">
								<div class="flex flex-wrap items-center justify-between gap-1.5">
									<span class="font-semibold text-ctp-text">{doc.title}</span>
									<div class="flex items-center gap-1">
										<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] uppercase text-ctp-lavender">
											{doc.layer}
										</span>
										<span class="rounded border px-1.5 py-0.5 font-mono text-[9px] {governanceBadgeClass(meta.governance)}">
											{meta.governanceLabel}
										</span>
										{#if doc.source_kind === 'in_repo'}
											<span class="rounded border border-ctp-sky/45 bg-ctp-sky/12 px-1.5 py-0.5 font-mono text-[9px] uppercase text-ctp-sky">
												in-repo ro
											</span>
										{/if}
									</div>
								</div>
								<div class="font-mono text-[11px] text-ctp-overlay1">
									{doc.rel_path} · scope={doc.scope_id}
								</div>
								<p class="text-ctp-subtext1 leading-relaxed">{doc.body}</p>
							</div>
						{/each}
					</div>
				{/if}
			</div>
		</div>

	<!-- PILLAR 5: WORKER NODES & VENDOR-NEUTRAL PLUGINS -->
	{:else if activeTab === 'nodes'}
		<div class="space-y-5">
			<div class="space-y-2.5">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
					Compute Worker Nodes ({missionStore.snapshot.nodes.length})
				</h2>
				<div class="grid md:grid-cols-2 gap-4">
					{#each missionStore.snapshot.nodes as node (node.id)}
						<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2.5 text-xs">
							<div class="flex items-center justify-between gap-2">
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
							<div class="font-mono text-[11px] text-ctp-overlay1">work_root={node.work_root}</div>
							{#if node.ssh_host}
								<div class="font-mono text-ctp-lavender">outbound SSH: {node.ssh_host} (zero inbound)</div>
							{/if}
							<div class="flex flex-wrap gap-1.5 pt-1">
								{#each [
									{ label: 'git', ok: node.health.git_available },
									{ label: 'mux/rex', ok: node.health.mux_available },
									{ label: 'harness/pi', ok: node.health.harness_available }
								] as probe}
									<span
										class="rounded border px-2 py-0.5 font-mono text-[10px] {probe.ok
											? 'border-ctp-green/40 bg-ctp-green/12 text-ctp-status-green'
											: 'border-ctp-red/40 bg-ctp-red/12 text-ctp-status-red'}"
									>
										{probe.ok ? '✓' : '✗'} {probe.label}
									</span>
								{/each}
							</div>
							{#if node.health.message}
								<p class="text-ctp-subtext0">{node.health.message}</p>
							{/if}
						</div>
					{/each}
				</div>
			</div>

			<div class="space-y-2.5">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
					Vendor-Neutral Plugins — Built-In &amp; JSON-RPC 2.0 Stdio ({missionStore.snapshot.plugins.length})
				</h2>
				<div class="grid md:grid-cols-2 gap-4">
					{#each missionStore.snapshot.plugins as plugin (plugin.id)}
						<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2 text-xs">
							<div class="flex items-center justify-between gap-2">
								<div class="flex items-center gap-2">
									<span class="text-sm font-semibold text-ctp-text">{plugin.name}</span>
									<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.2 font-mono text-[10px] text-ctp-subtext0">
										{plugin.builtin ? 'core' : 'stdio-rpc'}
									</span>
								</div>
								<span class="font-mono text-ctp-overlay1">v{plugin.version}</span>
							</div>
							{#if plugin.message}<p class="text-ctp-subtext1">{plugin.message}</p>{/if}
							<div class="flex flex-wrap gap-1 pt-1">
								{#each plugin.capabilities as cap}
									<span class="rounded bg-ctp-base border border-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
										{cap}
									</span>
								{/each}
							</div>
						</div>
					{/each}
				</div>
			</div>
		</div>

	<!-- PILLAR 6: RUN TELEMETRY & COST ROLLUP -->
	{:else}
		<div class="space-y-4">
			<!-- Aggregate KPI Strip -->
			<div class="grid grid-cols-2 lg:grid-cols-5 gap-3 text-xs">
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5">
					<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Total Cost</div>
					<div class="text-xl font-semibold font-mono text-ctp-status-green mt-1">
						{telemetryRollup.totalCostUsd.toFixed(2)} USD
					</div>
					<div class="text-[10px] text-ctp-subtext0 mt-0.5">{telemetryRollup.totalRuns} tracked runs</div>
				</div>
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5">
					<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Input Tokens</div>
					<div class="text-xl font-semibold font-mono text-ctp-text mt-1">
						{telemetryRollup.totalInputTokens.toLocaleString()}
					</div>
				</div>
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5">
					<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Output Tokens</div>
					<div class="text-xl font-semibold font-mono text-ctp-text mt-1">
						{telemetryRollup.totalOutputTokens.toLocaleString()}
					</div>
				</div>
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5">
					<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Cache Read</div>
					<div class="text-xl font-semibold font-mono text-ctp-teal mt-1">
						{telemetryRollup.totalCacheReadTokens.toLocaleString()}
					</div>
				</div>
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5">
					<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Failovers / Retries</div>
					<div class="text-xl font-semibold font-mono text-ctp-status-yellow mt-1">
						{telemetryRollup.totalFailovers} / {telemetryRollup.totalRetries}
					</div>
				</div>
			</div>

			<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-x-auto">
				<table class="w-full text-left text-xs">
					<thead class="border-b border-ctp-surface0 text-[11px] uppercase tracking-wider text-ctp-subtext0">
						<tr>
							<th class="px-4 py-2.5">Run</th>
							<th class="px-4 py-2.5 text-right">Input</th>
							<th class="px-4 py-2.5 text-right">Output</th>
							<th class="px-4 py-2.5 text-right">Cache Read</th>
							<th class="px-4 py-2.5 text-right">Cost</th>
							<th class="px-4 py-2.5 text-right">Failovers</th>
							<th class="px-4 py-2.5 text-right">Retries</th>
						</tr>
					</thead>
					<tbody class="divide-y divide-ctp-surface0">
						{#each missionStore.snapshot.telemetry_summaries as t (t.run_id)}
							<tr class="hover:bg-ctp-base/40">
								<td class="px-4 py-2.5">
									<a
										href="/runs/{t.run_id}{demoSuffix}"
										class="font-medium text-ctp-lavender hover:underline block"
									>
										{runTitleMap.get(t.run_id) ?? t.run_id}
									</a>
									<span class="font-mono text-[10px] text-ctp-overlay1">{t.run_id}</span>
								</td>
								<td class="px-4 py-2.5 text-right font-mono text-ctp-subtext1">
									{t.total_input_tokens.toLocaleString()}
								</td>
								<td class="px-4 py-2.5 text-right font-mono text-ctp-subtext1">
									{t.total_output_tokens.toLocaleString()}
								</td>
								<td class="px-4 py-2.5 text-right font-mono text-ctp-teal">
									{t.total_cache_read_tokens.toLocaleString()}
								</td>
								<td class="px-4 py-2.5 text-right font-mono text-ctp-status-green">
									{t.total_cost_usd.toFixed(2)} USD
								</td>
								<td class="px-4 py-2.5 text-right font-mono text-ctp-status-yellow">
									{t.model_failover_count}
								</td>
								<td class="px-4 py-2.5 text-right font-mono text-ctp-subtext1">
									{t.retry_count}
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		</div>
	{/if}
</div>

<!-- PERSONA CREATE / EDIT MODAL -->
{#if personaModalMode !== null}
	<div
		class="fixed inset-0 z-50 bg-ctp-crust/80 backdrop-blur-xs flex items-center justify-center p-4"
		role="dialog"
		aria-modal="true"
		aria-label={personaModalMode === 'edit' ? 'Edit Persona' : 'New Persona'}
	>
		<form
			onsubmit={handleSavePersona}
			class="w-full max-w-xl max-h-[90vh] overflow-y-auto rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 space-y-3.5 text-xs shadow-xl"
		>
			<div class="flex items-center justify-between border-b border-ctp-surface0 pb-2.5">
				<h2 class="text-sm font-semibold text-ctp-text">
					{personaModalMode === 'edit' ? `Edit Persona (${personaDraft.id})` : 'Create Persona'}
				</h2>
				<button
					type="button"
					onclick={closePersonaModal}
					class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			{#if personaFormError}
				<div class="rounded-md border border-ctp-red/45 bg-ctp-red/12 px-3 py-2 text-ctp-status-red">
					{personaFormError}
				</div>
			{/if}

			<div class="grid sm:grid-cols-2 gap-3">
				<label class="space-y-1 block">
					<span class="text-[11px] text-ctp-subtext0">Persona ID (slug)</span>
					<input
						type="text"
						required
						disabled={personaModalMode === 'edit'}
						bind:value={personaDraft.id}
						placeholder="security-auditor"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text disabled:opacity-60"
					/>
				</label>
				<label class="space-y-1 block">
					<span class="text-[11px] text-ctp-subtext0">Display Name</span>
					<input
						type="text"
						required
						bind:value={personaDraft.name}
						placeholder="Security Auditor"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text"
					/>
				</label>
			</div>

			<label class="space-y-1 block">
				<span class="text-[11px] text-ctp-subtext0">Role Summary</span>
				<input
					type="text"
					required
					bind:value={personaDraft.role}
					placeholder="Audit auth boundaries, SSRF guards, and least-privilege policies"
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text"
				/>
			</label>

			<label class="space-y-1 block">
				<span class="text-[11px] text-ctp-subtext0">System Instructions</span>
				<textarea
					rows="3"
					bind:value={personaDraft.system_instructions}
					placeholder="Concise instructions appended to the immutable stage bundle..."
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text"
				></textarea>
			</label>

			<label class="space-y-1 block">
				<span class="text-[11px] text-ctp-subtext0">
					Ordered Model Failover Chain (one per line: <span class="font-mono">provider/model-id:thinking</span>)
				</span>
				<textarea
					rows="3"
					required
					bind:value={personaDraft.modelsText}
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text"
				></textarea>
			</label>

			<div class="grid sm:grid-cols-2 gap-3">
				<label class="space-y-1 block">
					<span class="text-[11px] text-ctp-subtext0">Transient Errors Before Failover (1–20)</span>
					<input
						type="number"
						min="1"
						max="20"
						required
						bind:value={personaDraft.max_transient_errors_before_failover}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text"
					/>
				</label>
				<label class="space-y-1 block">
					<span class="text-[11px] text-ctp-subtext0">Stage Budget Cap USD (blank = unlimited)</span>
					<input
						type="text"
						bind:value={personaDraft.stage_budget_cap_usd}
						placeholder="2.50"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text"
					/>
				</label>
			</div>

			<div class="grid sm:grid-cols-2 gap-3">
				<label class="space-y-1 block">
					<span class="text-[11px] text-ctp-subtext0">Skills (comma-separated)</span>
					<input
						type="text"
						bind:value={personaDraft.skillsText}
						placeholder="cross-arch-check, living-docs"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text"
					/>
				</label>
				<label class="space-y-1 block">
					<span class="text-[11px] text-ctp-subtext0">Extensions (comma-separated)</span>
					<input
						type="text"
						bind:value={personaDraft.extensionsText}
						placeholder="factory-bridge.ts"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text"
					/>
				</label>
			</div>

			<label class="space-y-1 block">
				<span class="text-[11px] text-ctp-subtext0">
					Opt-In MCP Allowlist (blank = <span class="font-mono">--no-mcp</span>; one per line:
					<span class="font-mono">name|cmd|args|ENV1,ENV2</span> or <span class="font-mono">name|https://url|ENV1</span>)
				</span>
				<textarea
					rows="2"
					bind:value={personaDraft.mcpServersText}
					placeholder="github-ro|npx|-y @factory/mcp-github-readonly|GITHUB_READONLY_TOKEN"
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text"
				></textarea>
			</label>

			<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
				<button
					type="button"
					onclick={closePersonaModal}
					class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={personaSaving}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-4 py-1.5 font-semibold text-ctp-action-primary-text disabled:opacity-50 cursor-pointer"
				>
					{personaSaving ? 'Saving…' : personaModalMode === 'edit' ? 'Save Changes' : 'Create Persona'}
				</button>
			</div>
		</form>
	</div>
{/if}
