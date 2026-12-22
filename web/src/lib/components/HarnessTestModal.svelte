<script lang="ts">
	import type { HarnessTestSession } from '$lib/generated';
	import {
		agentDirModeLabel,
		collectProjectRepoCwdOptions,
		cwdAllowsProjectTrust,
		harnessesForNode,
		harnessKindLabel,
		nodeProvidesHarness,
		resolveModelsForPersonaOnHarness
	} from '$lib/harnesses';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		open: boolean;
		initialHarnessId?: string | null;
		initialNodeId?: string | null;
		initialPersonaId?: string | null;
		onStarted?: (session: HarnessTestSession) => void;
		onClose: () => void;
	}

	let {
		open,
		initialHarnessId = null,
		initialNodeId = null,
		initialPersonaId = null,
		onStarted,
		onClose
	}: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();
	let nodeId = $state('local');
	let harnessId = $state('pi-plain');
	let personaId = $state('staff-explorer');
	let cwdMode = $state<'scratch' | 'project' | 'custom'>('scratch');
	let selectedRepoPath = $state('');
	let customCwd = $state('');
	let prompt = $state('');
	let trustProjectPi = $state(false);
	let autoFocusRex = $state(true);
	let busy = $state(false);
	let error = $state<string | null>(null);

	const nodes = $derived(missionStore.snapshot.nodes ?? []);
	const profiles = $derived(missionStore.snapshot.harness_profiles ?? []);
	const personas = $derived(missionStore.snapshot.personas ?? []);
	const repoOptions = $derived(
		collectProjectRepoCwdOptions(
			missionStore.snapshot.projects ?? [],
			missionStore.snapshot.repositories ?? []
		)
	);

	const selectedNode = $derived(nodes.find((n) => n.id === nodeId) ?? nodes[0]);
	const compatibleHarnesses = $derived(harnessesForNode(selectedNode, profiles));
	const selectedProfile = $derived(profiles.find((p) => p.id === harnessId));
	const selectedPersona = $derived(personas.find((p) => p.id === personaId) ?? personas[0]);

	const resolvedModels = $derived(
		selectedPersona
			? resolveModelsForPersonaOnHarness(selectedProfile, selectedPersona)
			: { models: [], source: 'persona_legacy' as const }
	);

	const isDemoOrStatic = $derived(missionStore.staticMode || missionStore.snapshot.demo_mode);
	const isRemoteNode = $derived(Boolean(selectedNode && selectedNode.transport_kind !== 'local'));
	const nodeSupportsSelectedHarness = $derived(
		Boolean(selectedNode && selectedProfile && nodeProvidesHarness(selectedNode, selectedProfile.id))
	);
	const missingPiModels = $derived(
		Boolean(selectedProfile && selectedProfile.kind === 'pi' && resolvedModels.models.length === 0)
	);

	const effectivePreviewCwd = $derived(
		cwdMode === 'project' ? selectedRepoPath : cwdMode === 'custom' ? customCwd : null
	);
	const cwdAllowsTrust = $derived(
		cwdAllowsProjectTrust(
			effectivePreviewCwd,
			missionStore.snapshot.projects ?? [],
			missionStore.snapshot.repositories ?? []
		)
	);

	$effect(() => {
		if (!cwdAllowsTrust && trustProjectPi) {
			trustProjectPi = false;
		}
	});

	const canLaunch = $derived(
		!busy &&
			!isDemoOrStatic &&
			Boolean(selectedNode) &&
			Boolean(selectedProfile) &&
			Boolean(selectedPersona) &&
			!isRemoteNode &&
			nodeSupportsSelectedHarness &&
			!missingPiModels
	);

	let wasOpen = false;
	$effect(() => {
		if (open && !wasOpen) {
			wasOpen = true;
			error = null;
			busy = false;
			cwdMode = 'scratch';
			selectedRepoPath = repoOptions[0]?.path ?? '';
			customCwd = '';
			prompt = '';
			trustProjectPi = false;
			autoFocusRex = true;

			const pickedNode =
				(initialNodeId && nodes.find((n) => n.id === initialNodeId)) ||
				nodes.find((n) => n.transport_kind === 'local') ||
				nodes[0];
			nodeId = pickedNode?.id ?? 'local';

			const compat = harnessesForNode(pickedNode, profiles);
			const pickedHarness =
				(initialHarnessId && compat.find((h) => h.id === initialHarnessId)) ||
				(initialHarnessId && profiles.find((h) => h.id === initialHarnessId)) ||
				compat[0] ||
				profiles[0];
			harnessId = pickedHarness?.id ?? 'pi-plain';

			const pickedPersona =
				(initialPersonaId && personas.find((p) => p.id === initialPersonaId)) ||
				personas.find((p) => p.id === 'staff-explorer') ||
				personas[0];
			personaId = pickedPersona?.id ?? '';

			if (dialogEl && !dialogEl.open) {
				dialogEl.showModal();
			}
		} else if (!open && wasOpen) {
			wasOpen = false;
			if (dialogEl?.open) {
				dialogEl.close();
			}
		}
	});

	function handleNodeChange(nextNodeId: string) {
		nodeId = nextNodeId;
		const nextNode = nodes.find((n) => n.id === nextNodeId);
		if (nextNode && !nodeProvidesHarness(nextNode, harnessId)) {
			const firstCompat = harnessesForNode(nextNode, profiles)[0];
			if (firstCompat) {
				harnessId = firstCompat.id;
			}
		}
	}

	async function handleSubmit(ev: SubmitEvent) {
		ev.preventDefault();
		error = null;
		if (!selectedNode || !selectedProfile || !selectedPersona) {
			error = 'Select a node, harness profile, and persona first.';
			return;
		}
		let resolvedCwd: string | null = null;
		if (cwdMode === 'project') {
			if (!selectedRepoPath.trim()) {
				error = 'Select a registered project repository path or switch to scratch workspace.';
				return;
			}
			resolvedCwd = selectedRepoPath.trim();
		} else if (cwdMode === 'custom') {
			const trimmed = customCwd.trim();
			if (!trimmed || !trimmed.startsWith('/')) {
				error = 'Custom working directory must be an absolute path (starting with /).';
				return;
			}
			resolvedCwd = trimmed;
		}

		busy = true;
		try {
			const res = await missionStore.startHarnessTest({
				harness_id: selectedProfile.id,
				node_id: selectedNode.id,
				persona_id: selectedPersona.id,
				cwd: resolvedCwd,
				prompt: prompt.trim() ? prompt.trim() : null,
				trust_project_pi: selectedProfile.kind === 'pi' && cwdAllowsTrust ? trustProjectPi : false
			});
			if (!res.ok || !res.session) {
				error = res.error ?? 'Failed to start harness test session.';
				return;
			}
			if (autoFocusRex) {
				await missionStore.focusHarnessTestRex(res.session.id, {
					suppressSuccessNotice: Boolean(res.warning)
				});
			}
			onStarted?.(res.session);
			onClose();
		} finally {
			busy = false;
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	oncancel={(ev) => {
		ev.preventDefault();
		onClose();
	}}
	class="m-auto w-full max-w-2xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-ctp-text backdrop:bg-black/60"
>
	<form onsubmit={(ev) => void handleSubmit(ev)} class="space-y-4">
		<div class="flex items-start justify-between gap-3 border-b border-ctp-surface0 pb-3">
			<div>
				<h3 class="text-sm font-semibold text-ctp-text">Test Harness in Rex</h3>
				<p class="text-[11px] text-ctp-subtext0 mt-0.5">
					Spawns one isolated interactive harness session in Rex without creating a Requirement or Run on the Board.
				</p>
			</div>
			<button
				type="button"
				onclick={onClose}
				class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-xs text-ctp-subtext1 cursor-pointer"
			>
				Close
			</button>
		</div>

		{#if isDemoOrStatic}
			<div class="rounded-lg border border-ctp-yellow/45 bg-ctp-yellow/12 px-3 py-2 text-xs text-ctp-yellow">
				Live Rex harness tests are unavailable in demo / static mode. Restart <code class="font-mono">factoryd</code> without <code class="font-mono">--demo</code> and switch to Live.
			</div>
		{/if}

		<!-- Node, Harness, Persona selectors -->
		<div class="grid gap-3 sm:grid-cols-3 text-xs">
			<label class="space-y-1">
				<span class="block text-[11px] font-medium text-ctp-subtext1">Worker Node</span>
				<select
					value={nodeId}
					onchange={(ev) => handleNodeChange((ev.currentTarget as HTMLSelectElement).value)}
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text focus:border-ctp-lavender focus:outline-none"
				>
					{#each nodes as n (n.id)}
						<option value={n.id}>
							{n.label} ({n.id} · {n.transport_kind})
						</option>
					{/each}
				</select>
			</label>

			<label class="space-y-1">
				<span class="block text-[11px] font-medium text-ctp-subtext1">Harness Profile</span>
				<select
					bind:value={harnessId}
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text focus:border-ctp-lavender focus:outline-none"
				>
					{#each profiles as p (p.id)}
						{@const supported = nodeProvidesHarness(selectedNode, p.id)}
						<option value={p.id} disabled={!supported}>
							{p.name} ({p.id}){supported ? '' : ' — not on node'}
						</option>
					{/each}
				</select>
			</label>

			<label class="space-y-1">
				<span class="block text-[11px] font-medium text-ctp-subtext1">Persona</span>
				<select
					bind:value={personaId}
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text focus:border-ctp-lavender focus:outline-none"
				>
					{#each personas as persona (persona.id)}
						<option value={persona.id}>
							{persona.name} ({persona.id})
						</option>
					{/each}
				</select>
			</label>
		</div>

		<!-- Resolved launch preview -->
		{#if selectedProfile && selectedPersona}
			<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-1.5 text-[11px]">
				<div class="flex flex-wrap items-center justify-between gap-2">
					<span class="font-semibold uppercase tracking-wider text-[10px] text-ctp-overlay1">
						Resolved Launch Preview
					</span>
					<span class="font-mono text-[10px] text-ctp-subtext0">
						{selectedProfile.kind === 'pi' ? 'Tier-1 Pi Bridge' : 'Tier-2 PTY Fallback'} · {harnessKindLabel(selectedProfile.kind)} · binary={selectedProfile.binary}
					</span>
				</div>
				<div class="flex flex-wrap gap-x-3 gap-y-1 font-mono text-[11px]">
					{#if selectedProfile.kind === 'pi'}
						<span>
							agent_dir: <strong class="text-ctp-text">{agentDirModeLabel(selectedProfile.agent_dir_mode)}</strong>
						</span>
						{#if resolvedModels.models.length > 0}
							{@const primary = resolvedModels.models[0]}
							<span>
								primary: <strong class="text-ctp-lavender">{primary.provider}/{primary.id}</strong> ({primary.thinking})
							</span>
							{#if resolvedModels.models.length > 1}
								<span class="text-ctp-subtext0">
									+{resolvedModels.models.length - 1} fallback(s)
								</span>
							{/if}
						{:else}
							<span class="text-ctp-red">
								No models configured for `{selectedPersona.id}` on `{selectedProfile.id}`.
							</span>
						{/if}
					{:else}
						<span class="text-ctp-subtext0">
							Spawns <code class="text-ctp-text">{selectedProfile.binary}</code> directly in an interactive Rex PTY pane (<code class="text-ctp-text">keep_open=true</code>) without injecting model, MCP, or extension flags. Persona instructions are sent only when an optional initial prompt is entered.
						</span>
					{/if}
				</div>
			</div>
		{/if}

		{#if isRemoteNode}
			<div class="rounded-lg border border-ctp-red/45 bg-ctp-red/12 px-3 py-2 text-xs text-ctp-red">
				Node <code class="font-mono">{selectedNode?.id}</code> uses remote SSH transport, which is not yet executable for harness tests on this local daemon. Select the local node.
			</div>
		{:else if !nodeSupportsSelectedHarness && selectedNode && selectedProfile}
			<div class="rounded-lg border border-ctp-red/45 bg-ctp-red/12 px-3 py-2 text-xs text-ctp-red">
				Node <code class="font-mono">{selectedNode.id}</code> does not provide harness <code class="font-mono">{selectedProfile.id}</code>
				({compatibleHarnesses.length} compatible profile(s) available).
			</div>
		{/if}

		<!-- Working directory -->
		<fieldset class="space-y-2 text-xs">
			<legend class="text-[11px] font-medium text-ctp-subtext1">Working Directory</legend>
			<div class="flex flex-wrap gap-2">
				<label class="inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 cursor-pointer {cwdMode === 'scratch' ? 'border-ctp-lavender/60 bg-ctp-lavender/12 text-ctp-lavender' : 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}">
					<input type="radio" name="cwd-mode" value="scratch" bind:group={cwdMode} class="accent-ctp-lavender" />
					<span>Isolated scratch dir (Recommended)</span>
				</label>
				<label class="inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 {repoOptions.length === 0 ? 'opacity-45 cursor-not-allowed' : 'cursor-pointer'} {cwdMode === 'project' ? 'border-ctp-lavender/60 bg-ctp-lavender/12 text-ctp-lavender' : 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}">
					<input
						type="radio"
						name="cwd-mode"
						value="project"
						disabled={repoOptions.length === 0}
						bind:group={cwdMode}
						class="accent-ctp-lavender"
					/>
					<span>Registered project repo ({repoOptions.length})</span>
				</label>
				<label class="inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1.5 cursor-pointer {cwdMode === 'custom' ? 'border-ctp-lavender/60 bg-ctp-lavender/12 text-ctp-lavender' : 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}">
					<input type="radio" name="cwd-mode" value="custom" bind:group={cwdMode} class="accent-ctp-lavender" />
					<span>Custom absolute path</span>
				</label>
			</div>

			{#if cwdMode === 'project'}
				<select
					bind:value={selectedRepoPath}
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text focus:border-ctp-lavender focus:outline-none"
				>
					{#each repoOptions as opt (opt.path)}
						<option value={opt.path}>{opt.label} — {opt.path}</option>
					{/each}
				</select>
			{:else if cwdMode === 'custom'}
				<input
					type="text"
					bind:value={customCwd}
					placeholder="/absolute/path/to/directory"
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text placeholder:text-ctp-overlay0 focus:border-ctp-lavender focus:outline-none"
				/>
			{/if}
		</fieldset>

		<!-- Optional initial prompt -->
		<label class="block space-y-1 text-xs">
			<span class="text-[11px] font-medium text-ctp-subtext1">
				Optional Initial Prompt <span class="text-ctp-overlay1 font-normal">(leave blank for an idle interactive prompt)</span>
			</span>
			<textarea
				bind:value={prompt}
				rows={2}
				placeholder="Optional — e.g. Confirm your active model, loaded extensions, and MCP tools."
				class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text placeholder:text-ctp-overlay0 focus:border-ctp-lavender focus:outline-none"
			></textarea>
		</label>

		<!-- Options -->
		<div class="flex flex-wrap items-center gap-4 text-xs text-ctp-subtext1">
			<label class="inline-flex items-center gap-1.5 cursor-pointer">
				<input type="checkbox" bind:checked={autoFocusRex} class="accent-ctp-lavender" />
				<span>Focus Rex pane automatically after launch</span>
			</label>
			{#if selectedProfile?.kind === 'pi'}
				<label
					class="inline-flex items-center gap-1.5 {cwdAllowsTrust ? 'cursor-pointer' : 'opacity-55 cursor-not-allowed'}"
					title={cwdAllowsTrust
						? 'Owning project permits --approve'
						: 'Requires a registered project repo with trust_project_pi enabled'}
				>
					<input
						type="checkbox"
						disabled={!cwdAllowsTrust}
						bind:checked={trustProjectPi}
						class="accent-ctp-lavender"
					/>
					<span>
						Trust project <code class="font-mono">.pi</code> (<code class="font-mono">--approve</code>)
						{#if !cwdAllowsTrust}
							<span class="text-[10px] text-ctp-overlay1">(enforced --no-approve)</span>
						{/if}
					</span>
				</label>
			{/if}
		</div>

		{#if error}
			<div class="rounded-lg border border-ctp-red/45 bg-ctp-red/12 px-3 py-2 text-xs text-ctp-red">
				{error}
			</div>
		{/if}

		<div class="flex items-center justify-end gap-2 border-t border-ctp-surface0 pt-3">
			<button
				type="button"
				onclick={onClose}
				class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1.5 text-xs text-ctp-text cursor-pointer"
			>
				Cancel
			</button>
			<button
				type="submit"
				disabled={!canLaunch}
				class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
			>
				{busy ? 'Launching in Rex…' : 'Launch Test in Rex'}
			</button>
		</div>
	</form>
</dialog>
