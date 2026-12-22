<script lang="ts">
	import { factoryApi } from '$lib/api';
	import type {
		HarnessAgentDirMode,
		HarnessCatalogRefreshSpec,
		HarnessKind,
		HarnessModelInfo,
		HarnessModelSource,
		HarnessProfile,
		ModelSpec,
		RefreshHarnessCatalogResponse,
		ResolvedPersona,
		ThinkingLevel
	} from '$lib/generated';
	import {
		agentDirModeLabel,
		auditPersonaModelAlignment,
		deepClonePlain,
		effectivePersonaModels,
		emptyHarnessProfileDraft,
		filterHarnessModels,
		formatContextWindow,
		formatModelCost,
		harnessKindLabel,
		splitQualifiedModelId
	} from '$lib/harnesses';
	import { missionStore } from '$lib/store.svelte';

	const THINKING_LEVELS: ThinkingLevel[] = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh'];
	const HARNESS_KINDS: HarnessKind[] = ['pi', 'codex', 'claude_code', 'custom_pty'];

	const profiles = $derived(missionStore.snapshot.harness_profiles ?? []);
	const personas = $derived(missionStore.snapshot.personas ?? []);

	let selectedHarnessId = $state<string>('pi-plain');

	// Keep selectedHarnessId valid as profiles load/change & auto-load catalogs
	$effect(() => {
		const list = profiles;
		if (list.length > 0 && !list.some((h) => h.id === selectedHarnessId)) {
			selectedHarnessId = list[0].id;
		}
		for (const p of list) {
			if (!missionStore.harnessCatalogs[p.id]) {
				void missionStore.loadHarnessModels(p.id);
			}
		}
	});

	const selectedProfile = $derived(profiles.find((h) => h.id === selectedHarnessId) ?? profiles[0]);
	const selectedCatalog = $derived(
		selectedProfile ? missionStore.harnessCatalogs[selectedProfile.id] : undefined
	);

	// Catalog explorer filters
	let catalogQuery = $state('');
	let catalogSource = $state<'all' | HarnessModelSource>('all');
	let catalogReasoningOnly = $state(false);
	let catalogCuratedOnly = $state(false);

	const filteredCatalogModels = $derived(
		filterHarnessModels(selectedCatalog?.models ?? [], {
			query: catalogQuery,
			source: catalogSource,
			reasoningOnly: catalogReasoningOnly,
			curatedOnly: catalogCuratedOnly
		})
	);

	// Persona alignment audit rollup
	const personaAudits = $derived(
		personas.map((persona) => ({
			persona,
			alignment: auditPersonaModelAlignment(persona, profiles, missionStore.harnessCatalogs)
		}))
	);
	const alignedCount = $derived(
		personaAudits.filter((a) => a.alignment.status === 'aligned').length
	);
	const warningCount = $derived(
		personaAudits.filter(
			(a) =>
				a.alignment.status === 'missing_model' ||
				a.alignment.status === 'direct_api_warning' ||
				a.alignment.status === 'unknown_harness'
		).length
	);

	// ---- Modal 1: Harness Profile Editor ----
	let harnessDialogEl: HTMLDialogElement | undefined = $state();
	let harnessEditingId = $state<string | null>(null);
	let hDraft = $state<HarnessProfile>(emptyHarnessProfileDraft());
	let hHostSymlinksText = $state('');
	let hWritableDirsText = $state('');
	let hExtraExtText = $state('');
	let hExtraSkillsText = $state('');
	let hStageEnvText = $state('');
	let hEnvPassthroughText = $state('');
	let hEnabledModelsText = $state('');
	let hRefreshCmdText = $state('');
	let hRefreshDefaultArgs = $state<string[]>([]);
	let hRefreshPresetsText = $state('');
	let hRefreshTimeout = $state(45);
	let harnessSaveError = $state<string | null>(null);
	let savingHarness = $state(false);

	function openCreateHarnessModal(seed?: HarnessProfile) {
		harnessEditingId = null;
		const base = seed ? deepClonePlain(seed) : emptyHarnessProfileDraft();
		if (seed) {
			base.id = `${seed.id}-copy`;
			base.name = `${seed.name} (Copy)`;
			base.builtin = false;
		}
		populateHarnessForm(base);
		harnessSaveError = null;
		harnessDialogEl?.showModal();
	}

	function openEditHarnessModal(profile: HarnessProfile) {
		harnessEditingId = profile.id;
		populateHarnessForm(deepClonePlain(profile));
		harnessSaveError = null;
		harnessDialogEl?.showModal();
	}

	function populateHarnessForm(p: HarnessProfile) {
		hDraft = p;
		hHostSymlinksText = p.host_symlinks.join('\n');
		hWritableDirsText = p.writable_dirs.join('\n');
		hExtraExtText = p.extra_extensions.join('\n');
		hExtraSkillsText = p.extra_skills.join('\n');
		hStageEnvText = Object.entries(p.stage_env)
			.map(([k, v]) => `${k}=${v}`)
			.join('\n');
		hEnvPassthroughText = p.env_passthrough.join('\n');
		hEnabledModelsText = p.enabled_models.join('\n');
		hRefreshCmdText = p.catalog_refresh ? p.catalog_refresh.command.join('\n') : '';
		hRefreshDefaultArgs = p.catalog_refresh ? [...p.catalog_refresh.default_args] : [];
		hRefreshPresetsText = p.catalog_refresh ? p.catalog_refresh.presets.join(', ') : '';
		hRefreshTimeout = p.catalog_refresh?.timeout_secs ?? 45;
	}

	function splitLines(text: string): string[] {
		return text
			.split(/\r?\n/)
			.map((l) => l.trim())
			.filter(Boolean);
	}

	async function submitHarnessModal() {
		harnessSaveError = null;
		const stageEnv: Record<string, string> = {};
		for (const line of splitLines(hStageEnvText)) {
			const eq = line.indexOf('=');
			if (eq <= 0) {
				harnessSaveError = `Invalid stage_env line "${line}" (expected KEY=VALUE)`;
				return;
			}
			stageEnv[line.slice(0, eq).trim()] = line.slice(eq + 1).trim();
		}
		const refreshCmd = splitLines(hRefreshCmdText);
		const catalogRefresh: HarnessCatalogRefreshSpec | null =
			refreshCmd.length > 0
				? {
						command: refreshCmd,
						default_args: [...hRefreshDefaultArgs],
						presets: hRefreshPresetsText
							.split(',')
							.map((s) => s.trim())
							.filter(Boolean),
						timeout_secs: Math.max(5, Math.min(300, Number(hRefreshTimeout) || 45))
					}
				: null;

		const payload: HarnessProfile = {
			...hDraft,
			id: hDraft.id.trim(),
			name: hDraft.name.trim(),
			description: hDraft.description.trim(),
			binary: hDraft.binary.trim(),
			managed_agent_dir: hDraft.managed_agent_dir?.trim() || null,
			host_symlinks: splitLines(hHostSymlinksText),
			writable_dirs: splitLines(hWritableDirsText),
			extra_extensions: splitLines(hExtraExtText),
			extra_skills: splitLines(hExtraSkillsText),
			stage_env: stageEnv,
			env_passthrough: splitLines(hEnvPassthroughText),
			enabled_models: splitLines(hEnabledModelsText),
			catalog_refresh: catalogRefresh
		};

		savingHarness = true;
		try {
			const res = harnessEditingId
				? await missionStore.updateHarness(harnessEditingId, payload)
				: await missionStore.createHarness(payload);
			if (!res.ok) {
				harnessSaveError = res.error ?? 'Failed to save harness profile';
				return;
			}
			selectedHarnessId = payload.id;
			harnessDialogEl?.close();
		} finally {
			savingHarness = false;
		}
	}

	// ---- Modal 2: Interactive Catalog Refresh ----
	let refreshDialogEl: HTMLDialogElement | undefined = $state();
	let refreshTarget = $state<HarnessProfile | null>(null);
	let refreshDialogGen = $state(0);
	let refreshPreset = $state('');
	let refreshExtraArgs = $state<string[]>([]);
	let refreshRunning = $state(false);
	let refreshResult = $state<RefreshHarnessCatalogResponse | null>(null);

	function openRefreshModal(profile: HarnessProfile) {
		refreshDialogGen += 1;
		refreshTarget = profile;
		refreshPreset = '';
		refreshExtraArgs = [];
		refreshRunning = false;
		refreshResult = null;
		refreshDialogEl?.showModal();
	}

	async function runCatalogRefresh(dryRun: boolean) {
		if (!refreshTarget) return;
		const targetId = refreshTarget.id;
		const myGen = refreshDialogGen;
		refreshRunning = true;
		try {
			const extra: string[] = [];
			if (refreshPreset.trim()) extra.push(refreshPreset.trim());
			extra.push(...refreshExtraArgs);
			// Backend treats non-empty `args` as an exact override of `default_args`, so include
			// `default_args` (preserving exact whitespace/empty tokens) when adding interactive args.
			const args =
				extra.length > 0
					? [...(refreshTarget.catalog_refresh?.default_args ?? []), ...extra]
					: [];
			const res = await missionStore.refreshHarnessCatalog(targetId, {
				dry_run: dryRun,
				args
			});
			if (myGen === refreshDialogGen && refreshTarget?.id === targetId) {
				refreshResult = res;
			}
		} finally {
			if (myGen === refreshDialogGen && refreshTarget?.id === targetId) {
				refreshRunning = false;
			}
		}
	}

	async function runCopyHostInRefreshModal() {
		if (!refreshTarget) return;
		const targetId = refreshTarget.id;
		const myGen = refreshDialogGen;
		refreshRunning = true;
		try {
			await missionStore.copyHostCatalog(targetId);
		} finally {
			if (myGen === refreshDialogGen && refreshTarget?.id === targetId) {
				refreshRunning = false;
			}
		}
	}

	// ---- Modal 3: YAML Import / Export ----
	let yamlDialogEl: HTMLDialogElement | undefined = $state();
	let yamlMode = $state<'import' | 'export'>('import');
	let yamlContent = $state('');
	let yamlOverwrite = $state(true);
	let yamlTitle = $state('');
	let yamlError = $state<string | null>(null);
	let yamlBusy = $state(false);

	function openImportYamlModal() {
		yamlMode = 'import';
		yamlTitle = 'Import Harness Profile YAML';
		yamlContent = '';
		yamlOverwrite = true;
		yamlError = null;
		yamlDialogEl?.showModal();
	}

	async function openExportYamlModal(profile: HarnessProfile) {
		yamlMode = 'export';
		yamlTitle = `Export Harness YAML — ${profile.id}`;
		yamlError = null;
		yamlBusy = true;
		yamlContent = '';
		yamlDialogEl?.showModal();
		try {
			yamlContent = missionStore.staticMode
				? JSON.stringify(profile, null, 2)
				: await factoryApi.exportHarnessYaml(profile.id);
		} catch (err) {
			yamlError = err instanceof Error ? err.message : String(err);
		} finally {
			yamlBusy = false;
		}
	}

	async function handleYamlFileUpload(ev: Event) {
		const input = ev.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		if (!file) return;
		yamlContent = await file.text();
	}

	async function submitImportYaml() {
		yamlError = null;
		if (!yamlContent.trim()) {
			yamlError = 'Paste or load a HarnessProfile YAML document first.';
			return;
		}
		yamlBusy = true;
		try {
			const res = await missionStore.importHarnessYaml(yamlContent, yamlOverwrite);
			if (!res.ok) {
				yamlError = res.error ?? 'Import failed';
				return;
			}
			if (res.harness) selectedHarnessId = res.harness.id;
			yamlDialogEl?.close();
		} finally {
			yamlBusy = false;
		}
	}

	async function copyYamlToClipboard() {
		try {
			await navigator.clipboard.writeText(yamlContent);
			missionStore.showNotice('success', 'Copied harness YAML to clipboard');
		} catch {
			missionStore.showNotice('warn', 'Clipboard unavailable; copy manually from the box.');
		}
	}

	// ---- Modal 4: Persona Harness & Model Assignment Dialog ----
	let assignDialogEl: HTMLDialogElement | undefined = $state();
	let assignPersona = $state<ResolvedPersona | null>(null);
	let assignHarnessId = $state<string>('pi-plain');
	let assignPriority = $state<string[]>([]);
	let assignModels = $state<ModelSpec[]>([]);
	let assignSaveAsOverride = $state(false);
	let assignPickerQuery = $state('');
	let assignError = $state<string | null>(null);
	let assignSaving = $state(false);

	const assignCatalogModels = $derived(
		filterHarnessModels(missionStore.harnessCatalogs[assignHarnessId]?.models ?? [], {
			query: assignPickerQuery
		})
	);

	function openAssignPersonaModal(persona: ResolvedPersona, prefillModel?: HarnessModelInfo) {
		assignPersona = deepClonePlain(persona);
		assignHarnessId = prefillModel ? selectedHarnessId : persona.default_harness_id || 'pi-plain';
		assignPriority = [...(persona.harness_priority ?? [])].filter((h) => h !== assignHarnessId);
		const existingOverride = persona.harness_model_overrides?.[assignHarnessId];
		assignSaveAsOverride = Boolean(existingOverride && existingOverride.length > 0);
		assignModels = deepClonePlain(effectivePersonaModels(persona, assignHarnessId));
		if (prefillModel) {
			const nextPrimary: ModelSpec = {
				provider: prefillModel.provider,
				id: prefillModel.id,
				thinking: assignModels[0]?.thinking ?? 'high'
			};
			assignModels = [nextPrimary, ...assignModels.slice(1)];
		}
		assignPickerQuery = '';
		assignError = null;
		if (!missionStore.harnessCatalogs[assignHarnessId]) {
			void missionStore.loadHarnessModels(assignHarnessId);
		}
		assignDialogEl?.showModal();
	}

	function handleAssignHarnessChanged(nextId: string) {
		assignHarnessId = nextId;
		assignPriority = assignPriority.filter((h) => h !== nextId);
		if (!missionStore.harnessCatalogs[nextId]) {
			void missionStore.loadHarnessModels(nextId);
		}
		const ov = assignPersona?.harness_model_overrides?.[nextId];
		if (ov && ov.length > 0) {
			assignModels = deepClonePlain(ov);
			assignSaveAsOverride = true;
		} else {
			assignModels = deepClonePlain(assignPersona?.models ?? []);
			assignSaveAsOverride = false;
		}
	}

	function toggleAssignPriority(hid: string) {
		if (hid === assignHarnessId) return;
		if (assignPriority.includes(hid)) {
			assignPriority = assignPriority.filter((x) => x !== hid);
		} else {
			assignPriority = [...assignPriority, hid];
		}
	}

	function setAssignModelFromCatalog(idx: number, qualified: string) {
		const parsed = splitQualifiedModelId(qualified);
		if (!parsed) return;
		const next = [...assignModels];
		next[idx] = {
			provider: parsed.provider,
			id: parsed.id,
			thinking: next[idx]?.thinking ?? 'medium'
		};
		assignModels = next;
	}

	function appendCatalogModelAsFallback(model: HarnessModelInfo) {
		assignModels = [
			...assignModels,
			{ provider: model.provider, id: model.id, thinking: 'medium' }
		];
	}

	async function submitAssignPersonaModal() {
		if (!assignPersona) return;
		assignError = null;
		if (assignModels.length === 0) {
			assignError = 'Select at least one primary model.';
			return;
		}
		const updated: ResolvedPersona = deepClonePlain(assignPersona);
		updated.default_harness_id = assignHarnessId;
		updated.harness_priority = assignPriority.filter((h) => h !== assignHarnessId);
		if (assignSaveAsOverride) {
			updated.harness_model_overrides = {
				...(updated.harness_model_overrides ?? {}),
				[assignHarnessId]: deepClonePlain(assignModels)
			};
		} else {
			updated.models = deepClonePlain(assignModels);
			if (updated.harness_model_overrides?.[assignHarnessId]) {
				const copy = { ...updated.harness_model_overrides };
				delete copy[assignHarnessId];
				updated.harness_model_overrides = copy;
			}
		}
		assignSaving = true;
		try {
			const res = await missionStore.updatePersona(updated.id, updated);
			if (!res.ok) {
				assignError = res.error ?? 'Failed to save persona assignment';
				return;
			}
			assignDialogEl?.close();
		} finally {
			assignSaving = false;
		}
	}

	// ---- Modal 5: Bulk Remap Personas to Target Harness ----
	let bulkDialogEl: HTMLDialogElement | undefined = $state();
	let bulkHarnessId = $state<string>('pi-plain');
	let bulkSelectedPersonaIds = $state<string[]>([]);
	let bulkPrimaryQualified = $state<string>('');
	let bulkFallbackQualified = $state<string>('');
	let bulkThinking = $state<ThinkingLevel>('high');
	let bulkKeepPlainPriority = $state(true);
	let bulkBusy = $state(false);
	let bulkError = $state<string | null>(null);

	const bulkCatalogModels = $derived(missionStore.harnessCatalogs[bulkHarnessId]?.models ?? []);

	function openBulkRemapModal() {
		bulkHarnessId = selectedProfile?.id ?? 'pi-plain';
		bulkSelectedPersonaIds = personas.map((p) => p.id);
		const cat = missionStore.harnessCatalogs[bulkHarnessId]?.models ?? [];
		bulkPrimaryQualified = cat[0]?.qualified_id ?? '';
		bulkFallbackQualified = cat[1]?.qualified_id ?? '';
		bulkThinking = 'high';
		bulkKeepPlainPriority = bulkHarnessId !== 'pi-plain';
		bulkError = null;
		bulkDialogEl?.showModal();
	}

	function handleBulkHarnessChange(hid: string) {
		bulkHarnessId = hid;
		if (!missionStore.harnessCatalogs[hid]) {
			void missionStore.loadHarnessModels(hid);
		}
		const cat = missionStore.harnessCatalogs[hid]?.models ?? [];
		bulkPrimaryQualified = cat[0]?.qualified_id ?? '';
		bulkFallbackQualified = cat[1]?.qualified_id ?? '';
		bulkKeepPlainPriority = hid !== 'pi-plain';
	}

	async function submitBulkRemap() {
		bulkError = null;
		const primary = splitQualifiedModelId(bulkPrimaryQualified);
		if (!primary) {
			bulkError = 'Select a primary model from the target harness catalog.';
			return;
		}
		const fallback = bulkFallbackQualified ? splitQualifiedModelId(bulkFallbackQualified) : null;
		const chain: ModelSpec[] = [{ ...primary, thinking: bulkThinking }];
		if (fallback) {
			chain.push({ ...fallback, thinking: 'medium' });
		}
		const targets = personas.filter((p) => bulkSelectedPersonaIds.includes(p.id));
		if (targets.length === 0) {
			bulkError = 'Select at least one persona.';
			return;
		}
		bulkBusy = true;
		try {
			for (const p of targets) {
				const updated: ResolvedPersona = deepClonePlain(p);
				updated.default_harness_id = bulkHarnessId;
				updated.harness_priority =
					bulkKeepPlainPriority && bulkHarnessId !== 'pi-plain' ? ['pi-plain'] : [];
				updated.models = deepClonePlain(chain);
				// P1 #14: Clear any stale per-harness override for `bulkHarnessId` so the newly
				// assigned chain is guaranteed effective (preserving overrides for unrelated harnesses).
				if (updated.harness_model_overrides?.[bulkHarnessId]) {
					const copy = { ...updated.harness_model_overrides };
					delete copy[bulkHarnessId];
					updated.harness_model_overrides = copy;
				}
				const res = await missionStore.updatePersona(updated.id, updated);
				if (!res.ok) {
					bulkError = `Failed on ${p.id}: ${res.error}`;
					return;
				}
			}
			bulkDialogEl?.close();
		} finally {
			bulkBusy = false;
		}
	}
</script>

<div class="space-y-6">
	<!-- 1. Target Harness Profiles -->
	<section class="space-y-3">
		<div class="flex flex-wrap items-center justify-between gap-3">
			<div>
				<h2 class="text-sm font-semibold text-ctp-text">Target Harness Profiles</h2>
				<p class="text-xs text-ctp-subtext0">
					Define isolated harnesses (<code>pi-plain</code>, custom gateway profiles, future
					<code>codex</code> / <code>claude-code</code>) and import portable YAML configs from outside the repo.
				</p>
			</div>
			<div class="flex flex-wrap items-center gap-2">
				<button
					type="button"
					onclick={openImportYamlModal}
					class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1.5 text-xs font-medium text-ctp-text cursor-pointer"
				>
					Import YAML…
				</button>
				<button
					type="button"
					onclick={() => openCreateHarnessModal()}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer"
				>
					+ New Harness Profile
				</button>
			</div>
		</div>

		<div class="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
			{#each profiles as profile (profile.id)}
				{@const cat = missionStore.harnessCatalogs[profile.id]}
				{@const customCount = cat?.models.filter((m) => m.source === 'custom').length ?? 0}
				{@const builtinCount = cat?.models.filter((m) => m.source === 'builtin').length ?? 0}
				{@const isSelected = selectedProfile?.id === profile.id}
				<div
					class="rounded-xl border p-4 space-y-3 transition {isSelected
						? 'border-ctp-lavender bg-ctp-mantle ring-1 ring-ctp-lavender/40'
						: 'border-ctp-surface0 bg-ctp-mantle hover:border-ctp-surface1'}"
				>
					<div class="flex items-start justify-between gap-2">
						<button
							type="button"
							onclick={() => (selectedHarnessId = profile.id)}
							class="text-left cursor-pointer space-y-0.5 flex-1 min-w-0"
						>
							<div class="flex flex-wrap items-center gap-1.5">
								<span class="text-sm font-semibold text-ctp-text truncate">{profile.name}</span>
								{#if profile.builtin}
									<span
										class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0"
									>
										built-in
									</span>
								{/if}
							</div>
							<div class="font-mono text-[11px] text-ctp-overlay1">
								{profile.id} · bin: {profile.binary}
							</div>
						</button>
						<span
							class="shrink-0 rounded border px-2 py-0.5 text-[10px] font-medium {profile.kind === 'pi'
								? 'border-ctp-green/40 bg-ctp-green/15 text-ctp-status-green'
								: 'border-ctp-yellow/40 bg-ctp-yellow/15 text-ctp-yellow'}"
						>
							{harnessKindLabel(profile.kind)}
						</span>
					</div>

					{#if profile.description}
						<p class="text-xs text-ctp-subtext0 line-clamp-2">{profile.description}</p>
					{/if}

					<div class="flex flex-wrap gap-1.5 text-[10px]">
						<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 text-ctp-subtext1">
							{agentDirModeLabel(profile.agent_dir_mode)}
						</span>
						<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-ctp-text">
							{cat ? `${cat.models.length} models (${customCount} custom · ${builtinCount} builtin)` : 'loading catalog…'}
						</span>
						{#if profile.extra_extensions.length > 0}
							<span class="rounded border border-ctp-teal/40 bg-ctp-teal/15 px-1.5 py-0.5 text-ctp-teal">
								+{profile.extra_extensions.length} ext
							</span>
						{/if}
						{#if Object.keys(profile.stage_env).length > 0}
							<span class="rounded border border-ctp-blue/40 bg-ctp-blue/15 px-1.5 py-0.5 text-ctp-blue">
								{Object.keys(profile.stage_env).length} env
							</span>
						{/if}
						{#if profile.mcp_allowlist.servers.length > 0}
							<span class="rounded border border-ctp-mauve/40 bg-ctp-mauve/15 px-1.5 py-0.5 text-ctp-mauve">
								{profile.mcp_allowlist.servers.length} MCP
							</span>
						{/if}
					</div>

					<div class="flex flex-wrap items-center gap-1.5 pt-1 border-t border-ctp-surface0">
						<button
							type="button"
							onclick={() => openEditHarnessModal(profile)}
							class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-text cursor-pointer"
						>
							Edit
						</button>
						{#if profile.catalog_refresh}
							<button
								type="button"
								onclick={() => openRefreshModal(profile)}
								class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
							>
								Refresh Catalog…
							</button>
						{/if}
						{#if profile.agent_dir_mode === 'factory_managed'}
							<button
								type="button"
								onclick={() => void missionStore.copyHostCatalog(profile.id)}
								class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-subtext1 cursor-pointer"
							>
								Copy Host Catalog
							</button>
						{/if}
						<button
							type="button"
							onclick={() => void openExportYamlModal(profile)}
							class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-subtext1 cursor-pointer"
						>
							Export YAML
						</button>
						<button
							type="button"
							onclick={() => openCreateHarnessModal(profile)}
							class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-subtext1 cursor-pointer"
						>
							Duplicate
						</button>
						{#if !profile.builtin}
							<button
								type="button"
								onclick={() => void missionStore.deleteHarness(profile.id)}
								class="ml-auto rounded border border-ctp-red/40 bg-ctp-red/10 hover:bg-ctp-red/20 px-2 py-1 text-[11px] text-ctp-red cursor-pointer"
							>
								Delete
							</button>
						{/if}
					</div>
				</div>
			{/each}
		</div>
	</section>

	<!-- 2. Persona -> Harness & Model Assignment Matrix -->
	<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-3">
		<div class="flex flex-wrap items-center justify-between gap-3">
			<div>
				<h2 class="text-sm font-semibold text-ctp-text">
					Persona -> Target Harness &amp; Model Assignment
				</h2>
				<p class="text-xs text-ctp-subtext0">
					Assign each persona's default/priority harness and pick its primary &amp; fallback models
					directly from that harness's discovered catalog.
					<span class="ml-1 font-medium text-ctp-status-green">{alignedCount} aligned</span>
					{#if warningCount > 0}
						<span class="ml-1 font-medium text-ctp-yellow">· {warningCount} needing attention</span>
					{/if}
				</p>
			</div>
			<button
				type="button"
				onclick={openBulkRemapModal}
				class="rounded-md border border-ctp-lavender/60 bg-ctp-lavender/20 hover:bg-ctp-lavender/30 px-3 py-1.5 text-xs font-semibold text-ctp-lavender cursor-pointer"
			>
				Bulk Assign Harness &amp; Models…
			</button>
		</div>

		<div class="overflow-x-auto">
			<table class="w-full text-left text-xs">
				<thead class="border-b border-ctp-surface0 text-[11px] uppercase tracking-wider text-ctp-overlay1">
					<tr>
						<th class="py-2 pr-3">Persona</th>
						<th class="py-2 pr-3">Target Harness</th>
						<th class="py-2 pr-3">Primary Model</th>
						<th class="py-2 pr-3">Fallbacks</th>
						<th class="py-2 pr-3">Alignment</th>
						<th class="py-2 text-right">Action</th>
					</tr>
				</thead>
				<tbody class="divide-y divide-ctp-surface0">
					{#each personaAudits as { persona, alignment } (persona.id)}
						{@const primary = alignment.effectiveModels[0]}
						{@const fallbacks = alignment.effectiveModels.slice(1)}
						<tr class="hover:bg-ctp-base/40">
							<td class="py-2.5 pr-3">
								<div class="font-medium text-ctp-text">{persona.name}</div>
								<div class="font-mono text-[10px] text-ctp-overlay1">{persona.id}</div>
							</td>
							<td class="py-2.5 pr-3">
								<div class="flex flex-wrap items-center gap-1">
									<span
										class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-ctp-lavender"
									>
										{alignment.harnessId}
									</span>
									{#each persona.harness_priority as fb (fb)}
										<span
											class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0"
											title="Fallback harness priority"
										>
											-&gt; {fb}
										</span>
									{/each}
								</div>
							</td>
							<td class="py-2.5 pr-3 font-mono text-[11px]">
								{#if primary}
									<div class="text-ctp-text">{primary.provider}/{primary.id}</div>
									<div class="text-[10px] text-ctp-overlay1">thinking: {primary.thinking}</div>
								{:else}
									<span class="text-ctp-red">none</span>
								{/if}
							</td>
							<td class="py-2.5 pr-3 font-mono text-[10px] text-ctp-subtext1">
								{#if fallbacks.length > 0}
									{#each fallbacks as fb, i (i)}
										<div>{fb.provider}/{fb.id} ({fb.thinking})</div>
									{/each}
								{:else}
									<span class="text-ctp-overlay1">—</span>
								{/if}
							</td>
							<td class="py-2.5 pr-3">
								{#if alignment.status === 'aligned'}
									<span
										class="inline-flex items-center rounded border border-ctp-green/40 bg-ctp-green/15 px-2 py-0.5 text-[10px] font-medium text-ctp-status-green"
										title={alignment.messages.join(' ')}
									>
										Aligned
									</span>
								{:else if alignment.status === 'direct_api_warning'}
									<span
										class="inline-flex items-center rounded border border-ctp-yellow/50 bg-ctp-yellow/15 px-2 py-0.5 text-[10px] font-medium text-ctp-yellow"
										title={alignment.messages.join(' ')}
									>
										Direct API Bypass
									</span>
								{:else if alignment.status === 'missing_model' || alignment.status === 'unknown_harness'}
									<span
										class="inline-flex items-center rounded border border-ctp-red/50 bg-ctp-red/15 px-2 py-0.5 text-[10px] font-medium text-ctp-red"
										title={alignment.messages.join(' ')}
									>
										{alignment.status === 'unknown_harness' ? 'Unknown Harness' : 'Missing in Catalog'}
									</span>
								{:else}
									<span class="text-[10px] text-ctp-overlay1">Loading…</span>
								{/if}
								{#if alignment.status !== 'aligned' && alignment.messages[0]}
									<div class="mt-0.5 text-[10px] text-ctp-subtext0 max-w-[260px]">
										{alignment.messages[0]}
									</div>
								{/if}
							</td>
							<td class="py-2.5 text-right">
								<button
									type="button"
									onclick={() => openAssignPersonaModal(persona)}
									class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] font-medium text-ctp-text cursor-pointer"
								>
									Assign Models…
								</button>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	</section>

	<!-- 3. Model Catalog Explorer -->
	{#if selectedProfile}
		<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-3">
			<div class="flex flex-wrap items-center justify-between gap-3">
				<div>
					<h2 class="text-sm font-semibold text-ctp-text">
						Model Catalog — <span class="font-mono text-ctp-lavender">{selectedProfile.id}</span>
					</h2>
					<p class="text-[11px] font-mono text-ctp-overlay1">
						{selectedCatalog?.agent_dir ?? 'Loading…'}
						{#if selectedCatalog?.last_modified_ms}
							· updated {new Date(selectedCatalog.last_modified_ms).toLocaleString()}
						{/if}
					</p>
				</div>
				<div class="flex flex-wrap items-center gap-2">
					<button
						type="button"
						onclick={() => void missionStore.loadHarnessModels(selectedProfile.id)}
						class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-text cursor-pointer"
					>
						Reload Catalog
					</button>
					{#if selectedProfile.catalog_refresh}
						<button
							type="button"
							onclick={() => openRefreshModal(selectedProfile)}
							class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
						>
							Refresh Catalog…
						</button>
					{/if}
				</div>
			</div>

			{#if selectedCatalog?.warnings && selectedCatalog.warnings.length > 0}
				<div class="rounded-lg border border-ctp-yellow/50 bg-ctp-yellow/10 p-2.5 text-xs text-ctp-yellow space-y-1">
					{#each selectedCatalog.warnings as w, i (i)}
						<div>{w}</div>
					{/each}
				</div>
			{/if}

			<div class="flex flex-wrap items-center gap-2">
				<input
					type="search"
					bind:value={catalogQuery}
					placeholder="Filter by provider, model id, name, or gateway host…"
					class="min-w-[240px] flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text placeholder:text-ctp-overlay1"
				/>
				<select
					bind:value={catalogSource}
					class="rounded-md border border-ctp-surface1 bg-ctp-base px-2 py-1.5 text-xs text-ctp-text"
				>
					<option value="all">All sources</option>
					<option value="custom">Custom / Gateway only</option>
					<option value="builtin">Builtin Direct only</option>
				</select>
				<label class="flex items-center gap-1.5 text-xs text-ctp-subtext1 cursor-pointer">
					<input type="checkbox" bind:checked={catalogReasoningOnly} class="accent-ctp-lavender" />
					Reasoning
				</label>
				<label class="flex items-center gap-1.5 text-xs text-ctp-subtext1 cursor-pointer">
					<input type="checkbox" bind:checked={catalogCuratedOnly} class="accent-ctp-lavender" />
					Curated
				</label>
			</div>

			{#if filteredCatalogModels.length === 0}
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-6 text-center text-xs text-ctp-overlay1">
					No models match the current filter.
				</div>
			{:else}
				<div class="max-h-[420px] overflow-y-auto">
					<table class="w-full text-left text-xs">
						<thead class="sticky top-0 bg-ctp-mantle border-b border-ctp-surface0 text-[11px] uppercase tracking-wider text-ctp-overlay1">
							<tr>
								<th class="py-2 pr-3">Qualified Model ID</th>
								<th class="py-2 pr-3">Source / Endpoint</th>
								<th class="py-2 pr-3">Context / Max</th>
								<th class="py-2 pr-3">Cost (In / Out)</th>
								<th class="py-2 text-right">Quick Assign</th>
							</tr>
						</thead>
						<tbody class="divide-y divide-ctp-surface0">
							{#each filteredCatalogModels as model (model.qualified_id)}
								<tr class="hover:bg-ctp-base/40">
									<td class="py-2 pr-3">
										<div class="font-mono text-[11px] text-ctp-text">{model.qualified_id}</div>
										<div class="text-[10px] text-ctp-subtext0">
											{model.name}
											{#if model.reasoning}
												<span class="ml-1 rounded bg-ctp-mauve/15 px-1 text-ctp-mauve">reasoning</span>
											{/if}
										</div>
									</td>
									<td class="py-2 pr-3">
										<span
											class="rounded border px-1.5 py-0.5 text-[10px] font-medium {model.source === 'custom'
												? 'border-ctp-teal/40 bg-ctp-teal/15 text-ctp-teal'
												: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
										>
											{model.source === 'custom' ? 'Custom / Gateway' : 'Builtin Direct'}
										</span>
										{#if model.base_url_host}
											<div class="mt-0.5 font-mono text-[10px] text-ctp-overlay1">
												{model.base_url_host}
											</div>
										{/if}
									</td>
									<td class="py-2 pr-3 font-mono text-[11px] text-ctp-subtext1">
										{formatContextWindow(model.context_window)} / {formatContextWindow(model.max_tokens)}
									</td>
									<td class="py-2 pr-3 font-mono text-[11px] text-ctp-subtext1">
										{formatModelCost(model.cost_input_per_m, model.cost_output_per_m)}
									</td>
									<td class="py-2 text-right">
										<select
											class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-text cursor-pointer"
											onchange={(ev) => {
												const pid = (ev.currentTarget as HTMLSelectElement).value;
												(ev.currentTarget as HTMLSelectElement).value = '';
												const p = personas.find((x) => x.id === pid);
												if (p) openAssignPersonaModal(p, model);
											}}
										>
											<option value="">Assign to persona…</option>
											{#each personas as p (p.id)}
												<option value={p.id}>{p.name} ({p.id})</option>
											{/each}
										</select>
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{/if}
		</section>
	{/if}
</div>

<!-- Dialog 1: Create / Edit Harness Profile -->
<dialog
	bind:this={harnessDialogEl}
	class="m-auto w-full max-w-2xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-ctp-text backdrop:bg-black/60"
>
	<form
		onsubmit={(ev) => {
			ev.preventDefault();
			void submitHarnessModal();
		}}
		class="space-y-4"
	>
		<div class="flex items-center justify-between">
			<h3 class="text-sm font-semibold">
				{harnessEditingId ? `Edit Harness Profile — ${harnessEditingId}` : 'New Harness Profile'}
			</h3>
			<button
				type="button"
				onclick={() => harnessDialogEl?.close()}
				class="text-xs text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
			>
				✕
			</button>
		</div>

		{#if harnessSaveError}
			<div class="rounded-lg border border-ctp-red/50 bg-ctp-red/15 p-2.5 text-xs text-ctp-red">
				{harnessSaveError}
			</div>
		{/if}

		<div class="grid gap-3 sm:grid-cols-2">
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Profile ID</span>
				<input
					type="text"
					required
					disabled={Boolean(harnessEditingId)}
					bind:value={hDraft.id}
					placeholder="e.g. pi-custom"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs disabled:opacity-60"
				/>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Display Name</span>
				<input
					type="text"
					required
					bind:value={hDraft.name}
					placeholder="e.g. Pi (Managed Gateway)"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs"
				/>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Adapter Kind</span>
				<select
					bind:value={hDraft.kind}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs"
				>
					{#each HARNESS_KINDS as k (k)}
						<option value={k}>{harnessKindLabel(k)}</option>
					{/each}
				</select>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Binary</span>
				<input
					type="text"
					required
					bind:value={hDraft.binary}
					placeholder="pi"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs"
				/>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Agent Directory Mode</span>
				<select
					bind:value={hDraft.agent_dir_mode}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs"
				>
					<option value="factory_managed">Factory Managed (isolated catalog)</option>
					<option value="host_symlink">Host Symlink (~/.pi/agent)</option>
				</select>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Managed Agent Dir (optional)</span>
				<input
					type="text"
					value={hDraft.managed_agent_dir ?? ''}
					oninput={(ev) => (hDraft.managed_agent_dir = (ev.currentTarget as HTMLInputElement).value || null)}
					placeholder="default: ~/.aifragments-factory/harnesses/<id>/agent"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs"
				/>
			</label>
		</div>

		<label class="block space-y-1 text-xs">
			<span class="text-ctp-subtext1">Description</span>
			<input
				type="text"
				bind:value={hDraft.description}
				class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs"
			/>
		</label>

		<div class="grid gap-3 sm:grid-cols-2">
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Host Symlinks (one relative path/line)</span>
				<textarea
					rows="2"
					bind:value={hHostSymlinksText}
					placeholder="e.g. plugin-oauth-dir"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px]"
				></textarea>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Writable Dirs (relative under harness root)</span>
				<textarea
					rows="2"
					bind:value={hWritableDirsText}
					placeholder="e.g. research-web/web-usage"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px]"
				></textarea>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Extra Extensions (one entrypoint path/line)</span>
				<textarea
					rows="3"
					bind:value={hExtraExtText}
					placeholder="/path/to/extension/index.ts"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px]"
				></textarea>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Non-Secret Stage Env (KEY=VALUE per line)</span>
				<textarea
					rows="3"
					bind:value={hStageEnvText}
					placeholder="FEATURE_ENABLED=1"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px]"
				></textarea>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Curated Enabled Models (one provider/id per line)</span>
				<textarea
					rows="2"
					bind:value={hEnabledModelsText}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px]"
				></textarea>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Catalog Refresh Command (one argv token/line)</span>
				<textarea
					rows="2"
					bind:value={hRefreshCmdText}
					placeholder={"node\n/path/to/refresh-models.mjs"}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px]"
				></textarea>
			</label>
			<div class="space-y-1 text-xs">
				<div class="flex items-center justify-between">
					<span class="text-ctp-subtext1">Refresh Default Args (exact tokens)</span>
					<button
						type="button"
						onclick={() => (hRefreshDefaultArgs = [...hRefreshDefaultArgs, ''])}
						class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 text-[10px] text-ctp-lavender cursor-pointer"
					>
						+ Add Arg
					</button>
				</div>
				{#if hRefreshDefaultArgs.length === 0}
					<div class="text-[11px] text-ctp-overlay1 italic">No default args</div>
				{:else}
					<div class="space-y-1">
						{#each hRefreshDefaultArgs as _, i (i)}
							<div class="flex items-center gap-1">
								<input
									type="text"
									bind:value={hRefreshDefaultArgs[i]}
									placeholder="--json"
									class="flex-1 rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 font-mono text-[11px]"
								/>
								<button
									type="button"
									onclick={() =>
										(hRefreshDefaultArgs = hRefreshDefaultArgs.filter((_, idx) => idx !== i))}
									class="rounded border border-ctp-surface1 px-1.5 py-1 text-[10px] text-ctp-overlay1 hover:text-ctp-red cursor-pointer"
								>
									✕
								</button>
							</div>
						{/each}
					</div>
				{/if}
			</div>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Refresh Presets (comma-separated)</span>
				<input
					type="text"
					bind:value={hRefreshPresetsText}
					placeholder="pareto, all"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-[11px]"
				/>
			</label>
		</div>

		<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
			<button
				type="button"
				onclick={() => harnessDialogEl?.close()}
				class="rounded border border-ctp-surface1 bg-ctp-base px-3 py-1.5 text-xs text-ctp-subtext1 cursor-pointer"
			>
				Cancel
			</button>
			<button
				type="submit"
				disabled={savingHarness}
				class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
			>
				{savingHarness ? 'Saving…' : 'Save Harness Profile'}
			</button>
		</div>
	</form>
</dialog>

<!-- Dialog 2: Interactive Catalog Refresh -->
<dialog
	bind:this={refreshDialogEl}
	class="m-auto w-full max-w-xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-ctp-text backdrop:bg-black/60"
>
	{#if refreshTarget}
		<div class="space-y-4">
			<div class="flex items-center justify-between">
				<h3 class="text-sm font-semibold">
					Refresh Model Catalog — <span class="font-mono text-ctp-lavender">{refreshTarget.id}</span>
				</h3>
				<button
					type="button"
					onclick={() => refreshDialogEl?.close()}
					class="text-xs text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			{#if refreshTarget.catalog_refresh?.presets.length}
				<div class="space-y-1.5">
					<div class="text-xs text-ctp-subtext1">Preset (optional)</div>
					<div class="flex flex-wrap gap-1.5">
						<button
							type="button"
							onclick={() => (refreshPreset = '')}
							class="rounded border px-2 py-1 text-[11px] cursor-pointer {refreshPreset === ''
								? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender'
								: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}"
						>
							Saved default
						</button>
						{#each refreshTarget.catalog_refresh.presets as preset (preset)}
							<button
								type="button"
								onclick={() => (refreshPreset = preset)}
								class="rounded border px-2 py-1 font-mono text-[11px] cursor-pointer {refreshPreset === preset
									? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender'
									: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}"
							>
								{preset}
							</button>
						{/each}
					</div>
				</div>
			{/if}

			<div class="space-y-1.5 text-xs">
				<div class="flex items-center justify-between">
					<span class="text-ctp-subtext1">Extra Exact Args (optional)</span>
					<button
						type="button"
						onclick={() => (refreshExtraArgs = [...refreshExtraArgs, ''])}
						class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-[10px] text-ctp-lavender cursor-pointer"
					>
						+ Add Arg
					</button>
				</div>
				{#each refreshExtraArgs as _, i (i)}
					<div class="flex items-center gap-1.5">
						<input
							type="text"
							bind:value={refreshExtraArgs[i]}
							placeholder="e.g. all"
							class="flex-1 rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1 font-mono text-xs"
						/>
						<button
							type="button"
							onclick={() =>
								(refreshExtraArgs = refreshExtraArgs.filter((_, idx) => idx !== i))}
							class="rounded border border-ctp-surface1 px-2 py-1 text-[11px] text-ctp-overlay1 hover:text-ctp-red cursor-pointer"
						>
							✕
						</button>
					</div>
				{/each}
			</div>

			<div class="flex flex-wrap items-center gap-2">
				<button
					type="button"
					disabled={refreshRunning}
					onclick={() => void runCatalogRefresh(true)}
					class="rounded border border-ctp-lavender/60 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-3 py-1.5 text-xs font-medium text-ctp-lavender cursor-pointer disabled:opacity-50"
				>
					{refreshRunning ? 'Running…' : 'Preview (Dry Run)'}
				</button>
				<button
					type="button"
					disabled={refreshRunning}
					onclick={() => void runCatalogRefresh(false)}
					class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					Apply Refresh
				</button>
				{#if refreshTarget.agent_dir_mode === 'factory_managed'}
					<button
						type="button"
						disabled={refreshRunning}
						onclick={() => void runCopyHostInRefreshModal()}
						class="ml-auto rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1.5 text-xs text-ctp-subtext1 cursor-pointer disabled:opacity-50"
					>
						Copy Host models.json
					</button>
				{/if}
			</div>

			{#if refreshResult}
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2 text-xs">
					<div class="flex items-center justify-between font-mono text-[11px]">
						<span class={refreshResult.ok ? 'text-ctp-status-green' : 'text-ctp-red'}>
							{refreshResult.dry_run ? 'DRY RUN' : 'APPLIED'} · exit {refreshResult.exit_code} ·
							{refreshResult.changed ? 'changes detected' : 'no changes'}
						</span>
						<span class="text-ctp-overlay1">{refreshResult.catalog.models.length} models</span>
					</div>
					{#if refreshResult.added.length > 0}
						<div class="text-ctp-status-green font-mono text-[11px]">
							+ Added ({refreshResult.added.length}): {refreshResult.added.join(', ')}
						</div>
					{/if}
					{#if refreshResult.removed.length > 0}
						<div class="text-ctp-red font-mono text-[11px]">
							- Removed ({refreshResult.removed.length}): {refreshResult.removed.join(', ')}
						</div>
					{/if}
					{#if refreshResult.notices.length > 0}
						<ul class="list-disc pl-4 text-[11px] text-ctp-subtext1">
							{#each refreshResult.notices as n, i (i)}
								<li>{n}</li>
							{/each}
						</ul>
					{/if}
					{#if refreshResult.stderr.trim()}
						<pre class="max-h-32 overflow-auto rounded bg-ctp-mantle p-2 font-mono text-[10px] text-ctp-red">{refreshResult.stderr}</pre>
					{/if}
				</div>
			{/if}
		</div>
	{/if}
</dialog>

<!-- Dialog 3: Import / Export YAML -->
<dialog
	bind:this={yamlDialogEl}
	class="m-auto w-full max-w-2xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-ctp-text backdrop:bg-black/60"
>
	<div class="space-y-4">
		<div class="flex items-center justify-between">
			<h3 class="text-sm font-semibold">{yamlTitle}</h3>
			<button
				type="button"
				onclick={() => yamlDialogEl?.close()}
				class="text-xs text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
			>
				✕
			</button>
		</div>

		{#if yamlError}
			<div class="rounded-lg border border-ctp-red/50 bg-ctp-red/15 p-2.5 text-xs text-ctp-red">
				{yamlError}
			</div>
		{/if}

		{#if yamlMode === 'import'}
			<div class="flex flex-wrap items-center justify-between gap-2 text-xs">
				<input
					type="file"
					accept=".yaml,.yml,.json"
					onchange={(ev) => void handleYamlFileUpload(ev)}
					class="text-xs text-ctp-subtext1"
				/>
				<label class="flex items-center gap-1.5 text-ctp-subtext1 cursor-pointer">
					<input type="checkbox" bind:checked={yamlOverwrite} class="accent-ctp-lavender" />
					Overwrite existing profile with same ID
				</label>
			</div>
		{/if}

		<textarea
			rows="14"
			readonly={yamlMode === 'export'}
			bind:value={yamlContent}
			placeholder="Paste a HarnessProfile YAML file (e.g. from ~/.dotfiles/factory/…)…"
			class="w-full rounded-lg border border-ctp-surface1 bg-ctp-base p-3 font-mono text-[11px] text-ctp-text"
		></textarea>

		<div class="flex justify-end gap-2">
			<button
				type="button"
				onclick={() => yamlDialogEl?.close()}
				class="rounded border border-ctp-surface1 bg-ctp-base px-3 py-1.5 text-xs text-ctp-subtext1 cursor-pointer"
			>
				Close
			</button>
			{#if yamlMode === 'import'}
				<button
					type="button"
					disabled={yamlBusy}
					onclick={() => void submitImportYaml()}
					class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					{yamlBusy ? 'Importing…' : 'Import Profile'}
				</button>
			{:else}
				<button
					type="button"
					onclick={() => void copyYamlToClipboard()}
					class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer"
				>
					Copy YAML
				</button>
			{/if}
		</div>
	</div>
</dialog>

<!-- Dialog 4: Persona Harness & Model Assignment -->
<dialog
	bind:this={assignDialogEl}
	class="m-auto w-full max-w-2xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-ctp-text backdrop:bg-black/60"
>
	{#if assignPersona}
		<form
			onsubmit={(ev) => {
				ev.preventDefault();
				void submitAssignPersonaModal();
			}}
			class="space-y-4"
		>
			<div class="flex items-center justify-between">
				<div>
					<h3 class="text-sm font-semibold">
						Assign Harness &amp; Models — {assignPersona.name}
					</h3>
					<p class="font-mono text-[11px] text-ctp-overlay1">{assignPersona.id}</p>
				</div>
				<button
					type="button"
					onclick={() => assignDialogEl?.close()}
					class="text-xs text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			{#if assignError}
				<div class="rounded-lg border border-ctp-red/50 bg-ctp-red/15 p-2.5 text-xs text-ctp-red">
					{assignError}
				</div>
			{/if}

			<div class="grid gap-3 sm:grid-cols-2">
				<label class="space-y-1 text-xs">
					<span class="text-ctp-subtext1">Default Target Harness</span>
					<select
						value={assignHarnessId}
						onchange={(ev) => handleAssignHarnessChanged((ev.currentTarget as HTMLSelectElement).value)}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs"
					>
						{#each profiles as p (p.id)}
							<option value={p.id}>{p.id} — {p.name}</option>
						{/each}
					</select>
				</label>
				<div class="space-y-1 text-xs">
					<span class="text-ctp-subtext1">Fallback Harness Priority</span>
					<div class="flex flex-wrap gap-1.5 pt-1">
						{#each profiles.filter((p) => p.id !== assignHarnessId) as p (p.id)}
							{@const active = assignPriority.includes(p.id)}
							<button
								type="button"
								onclick={() => toggleAssignPriority(p.id)}
								class="rounded border px-2 py-1 font-mono text-[11px] cursor-pointer {active
									? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender'
									: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
							>
								{active ? '✓ ' : '+ '}{p.id}
							</button>
						{:else}
							<span class="text-[11px] text-ctp-overlay1">No other harnesses defined yet</span>
						{/each}
					</div>
				</div>
			</div>

			<label class="flex items-center gap-2 text-xs text-ctp-subtext1 cursor-pointer">
				<input type="checkbox" bind:checked={assignSaveAsOverride} class="accent-ctp-lavender" />
				Store as per-harness override for <code class="font-mono">{assignHarnessId}</code> (keeps the
				persona's base fallback chain intact for other harnesses)
			</label>

			<!-- Ordered Model Chain -->
			<div class="space-y-2">
				<div class="flex items-center justify-between">
					<span class="text-xs font-medium text-ctp-subtext1">
						Ordered Model Chain (Index 0 = Primary)
					</span>
					<button
						type="button"
						onclick={() =>
							(assignModels = [
								...assignModels,
								{
									provider: assignCatalogModels[0]?.provider ?? 'openai',
									id: assignCatalogModels[0]?.id ?? 'gpt-6.3-astra',
									thinking: 'medium'
								}
							])}
						class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-[11px] text-ctp-lavender cursor-pointer"
					>
						+ Add Fallback
					</button>
				</div>

				{#each assignModels as spec, idx (idx)}
					{@const currentQid = `${spec.provider}/${spec.id}`}
					<div class="grid gap-2 sm:grid-cols-[1fr_110px_auto] items-center rounded-lg border border-ctp-surface0 bg-ctp-base p-2">
						<div class="space-y-1">
							<div class="text-[10px] font-medium text-ctp-overlay1">
								{idx === 0 ? 'Primary Model' : `Fallback #${idx}`}
							</div>
							<select
								value={currentQid}
								onchange={(ev) =>
									setAssignModelFromCatalog(idx, (ev.currentTarget as HTMLSelectElement).value)}
								class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-[11px] text-ctp-text"
							>
								{#if !assignCatalogModels.some((m) => m.qualified_id === currentQid)}
									<option value={currentQid}>{currentQid} (current / custom)</option>
								{/if}
								{#each assignCatalogModels as m (m.qualified_id)}
									<option value={m.qualified_id}>
										{m.qualified_id} [{m.source === 'custom' ? 'GW' : 'direct'} · {formatContextWindow(m.context_window)}]
									</option>
								{/each}
							</select>
						</div>
						<label class="space-y-1">
							<span class="text-[10px] text-ctp-overlay1">Thinking</span>
							<select
								bind:value={spec.thinking}
								class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 text-[11px]"
							>
								{#each THINKING_LEVELS as t (t)}
									<option value={t}>{t}</option>
								{/each}
							</select>
						</label>
						{#if assignModels.length > 1}
							<button
								type="button"
								onclick={() => (assignModels = assignModels.filter((_, i) => i !== idx))}
								class="self-end rounded border border-ctp-red/40 px-2 py-1 text-[11px] text-ctp-red cursor-pointer"
							>
								Remove
							</button>
						{/if}
					</div>
				{/each}
			</div>

			<!-- Quick Catalog Search to append fallbacks -->
			<div class="space-y-1.5">
				<input
					type="search"
					bind:value={assignPickerQuery}
					placeholder={`Filter ${assignHarnessId} catalog models…`}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs"
				/>
				{#if assignPickerQuery.trim() && assignCatalogModels.length > 0}
					<div class="max-h-28 overflow-y-auto rounded border border-ctp-surface0 bg-ctp-base divide-y divide-ctp-surface0">
						{#each assignCatalogModels.slice(0, 8) as m (m.qualified_id)}
							<div class="flex items-center justify-between px-2.5 py-1.5 text-[11px]">
								<span class="font-mono text-ctp-text">{m.qualified_id}</span>
								<div class="flex gap-1.5">
									<button
										type="button"
										onclick={() => setAssignModelFromCatalog(0, m.qualified_id)}
										class="rounded bg-ctp-lavender/20 px-2 py-0.5 text-[10px] text-ctp-lavender cursor-pointer"
									>
										Set Primary
									</button>
									<button
										type="button"
										onclick={() => appendCatalogModelAsFallback(m)}
										class="rounded bg-ctp-surface0 px-2 py-0.5 text-[10px] text-ctp-subtext1 cursor-pointer"
									>
										+ Fallback
									</button>
								</div>
							</div>
						{/each}
					</div>
				{/if}
			</div>

			<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
				<button
					type="button"
					onclick={() => assignDialogEl?.close()}
					class="rounded border border-ctp-surface1 bg-ctp-base px-3 py-1.5 text-xs text-ctp-subtext1 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={assignSaving}
					class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					{assignSaving ? 'Saving…' : 'Save Assignment'}
				</button>
			</div>
		</form>
	{/if}
</dialog>

<!-- Dialog 5: Bulk Remap Personas -->
<dialog
	bind:this={bulkDialogEl}
	class="m-auto w-full max-w-xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-ctp-text backdrop:bg-black/60"
>
	<form
		onsubmit={(ev) => {
			ev.preventDefault();
			void submitBulkRemap();
		}}
		class="space-y-4"
	>
		<div class="flex items-center justify-between">
			<h3 class="text-sm font-semibold">Bulk Assign Target Harness &amp; Models</h3>
			<button
				type="button"
				onclick={() => bulkDialogEl?.close()}
				class="text-xs text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
			>
				✕
			</button>
		</div>

		{#if bulkError}
			<div class="rounded-lg border border-ctp-red/50 bg-ctp-red/15 p-2.5 text-xs text-ctp-red">
				{bulkError}
			</div>
		{/if}

		<div class="grid gap-3 sm:grid-cols-2">
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Target Harness</span>
				<select
					value={bulkHarnessId}
					onchange={(ev) => handleBulkHarnessChange((ev.currentTarget as HTMLSelectElement).value)}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs"
				>
					{#each profiles as p (p.id)}
						<option value={p.id}>{p.id} — {p.name}</option>
					{/each}
				</select>
			</label>
			<label class="space-y-1 text-xs">
				<span class="text-ctp-subtext1">Primary Thinking Level</span>
				<select
					bind:value={bulkThinking}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs"
				>
					{#each THINKING_LEVELS as t (t)}
						<option value={t}>{t}</option>
					{/each}
				</select>
			</label>
			<label class="space-y-1 text-xs sm:col-span-2">
				<span class="text-ctp-subtext1">Primary Model (from {bulkHarnessId})</span>
				<select
					bind:value={bulkPrimaryQualified}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs"
				>
					{#each bulkCatalogModels as m (m.qualified_id)}
						<option value={m.qualified_id}>
							{m.qualified_id} [{m.source === 'custom' ? 'GW' : 'direct'} · {formatContextWindow(m.context_window)}]
						</option>
					{/each}
				</select>
			</label>
			<label class="space-y-1 text-xs sm:col-span-2">
				<span class="text-ctp-subtext1">Fallback Model (optional)</span>
				<select
					bind:value={bulkFallbackQualified}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs"
				>
					<option value="">None</option>
					{#each bulkCatalogModels as m (m.qualified_id)}
						<option value={m.qualified_id}>{m.qualified_id}</option>
					{/each}
				</select>
			</label>
		</div>

		{#if bulkHarnessId !== 'pi-plain'}
			<label class="flex items-center gap-2 text-xs text-ctp-subtext1 cursor-pointer">
				<input type="checkbox" bind:checked={bulkKeepPlainPriority} class="accent-ctp-lavender" />
				Keep <code>pi-plain</code> as fallback priority harness for nodes without <code>{bulkHarnessId}</code>
			</label>
		{/if}

		<div class="space-y-1.5">
			<div class="text-xs text-ctp-subtext1">
				Apply to Personas ({bulkSelectedPersonaIds.length}/{personas.length})
			</div>
			<div class="grid grid-cols-2 gap-1.5 max-h-36 overflow-y-auto rounded border border-ctp-surface0 bg-ctp-base p-2">
				{#each personas as p (p.id)}
					<label class="flex items-center gap-1.5 text-[11px] text-ctp-text cursor-pointer">
						<input
							type="checkbox"
							checked={bulkSelectedPersonaIds.includes(p.id)}
							onchange={(ev) => {
								const checked = (ev.currentTarget as HTMLInputElement).checked;
								bulkSelectedPersonaIds = checked
									? [...bulkSelectedPersonaIds, p.id]
									: bulkSelectedPersonaIds.filter((id) => id !== p.id);
							}}
							class="accent-ctp-lavender"
						/>
						<span class="truncate">{p.name}</span>
					</label>
				{/each}
			</div>
		</div>

		<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
			<button
				type="button"
				onclick={() => bulkDialogEl?.close()}
				class="rounded border border-ctp-surface1 bg-ctp-base px-3 py-1.5 text-xs text-ctp-subtext1 cursor-pointer"
			>
				Cancel
			</button>
			<button
				type="submit"
				disabled={bulkBusy}
				class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
			>
				{bulkBusy ? 'Applying…' : `Apply to ${bulkSelectedPersonaIds.length} Persona(s)`}
			</button>
		</div>
	</form>
</dialog>
