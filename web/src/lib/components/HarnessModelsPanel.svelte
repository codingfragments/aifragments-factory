<script lang="ts">
	import { factoryApi } from '$lib/api';
	import ActiveHarnessTestsStrip from '$lib/components/ActiveHarnessTestsStrip.svelte';
	import HarnessTestModal from '$lib/components/HarnessTestModal.svelte';
	import ModelCatalogPickerDialog from '$lib/components/ModelCatalogPickerDialog.svelte';
	import type {
		HarnessCatalogRefreshSpec,
		HarnessFallbackRule,
		HarnessKind,
		HarnessModelInfo,
		HarnessProfile,
		HarnessTypeConfig,
		ModelSpec,
		RefreshHarnessCatalogResponse,
		ResolvedPersona,
		ThinkingLevel
	} from '$lib/generated';
	import {
		agentDirModeLabel,
		auditPersonaOnHarness,
		deepClonePlain,
		emptyHarnessProfileDraft,
		harnessKindLabel,
		resolveModelsForPersonaOnHarness
	} from '$lib/harnesses';
	import { missionStore } from '$lib/store.svelte';

	const THINKING_LEVELS: ThinkingLevel[] = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh'];
	const HARNESS_KINDS: HarnessKind[] = ['pi', 'codex', 'claude_code', 'custom_pty'];

	const profiles = $derived(missionStore.snapshot.harness_profiles ?? []);
	const fallbackRules = $derived(missionStore.snapshot.harness_fallback_rules ?? []);
	const harnessTypes = $derived(missionStore.snapshot.harness_types ?? []);
	const personas = $derived(missionStore.snapshot.personas ?? []);
	const nodes = $derived(missionStore.snapshot.nodes ?? []);

	let selectedHarnessId = $state<string>('pi-plain');
	let detailTab = $state<'personas' | 'capabilities' | 'runtime'>('personas');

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
	const selectedTypeConfig = $derived<HarnessTypeConfig | undefined>(
		selectedProfile
			? harnessTypes.find((t) => t.kind === selectedProfile.kind) ?? {
					kind: selectedProfile.kind,
					skills: [],
					extensions: [],
					mcp_allowlist: { servers: [] }
				}
			: undefined
	);

	function nodesProvidingHarness(harnessId: string) {
		return nodes.filter(
			(n) => (n.provided_harnesses ?? []).length === 0 || n.provided_harnesses.includes(harnessId)
		);
	}

	const personaMappings = $derived(
		selectedProfile
			? personas.map((persona) => ({
					persona,
					alignment: auditPersonaOnHarness(selectedProfile, persona, selectedCatalog)
				}))
			: []
	);

	// ---- Shared Model Catalog Picker Popup ----
	let pickerOpen = $state(false);
	let pickerHarnessId = $state('pi-plain');

	// ---- Interactive Harness Test Modal ----
	let testModalOpen = $state(false);
	let testModalHarnessId = $state<string | null>(null);
	let testModalPersonaId = $state<string | null>(null);

	function openHarnessTestModal(harnessId: string, personaId?: string) {
		testModalHarnessId = harnessId;
		testModalPersonaId = personaId ?? null;
		testModalOpen = true;
	}

	// ---- Declarative Fallback Rules (Phase C) ----
	let ruleDialogEl: HTMLDialogElement | undefined = $state();
	let ruleId = $state('');
	let rulePriority = $state(100);
	let rulePersonaId = $state('*');
	let ruleFromHarnessId = $state('');
	let ruleTargets = $state<string[]>([]);
	let ruleError = $state<string | null>(null);
	let ruleSaving = $state(false);

	function openNewRuleModal() {
		ruleId = `rule-${Date.now().toString(36).slice(-4)}`;
		rulePriority = 100;
		rulePersonaId = '*';
		ruleFromHarnessId = '';
		ruleTargets = profiles.filter((p) => p.kind === 'pi').slice(0, 1).map((p) => p.id);
		ruleError = null;
		ruleDialogEl?.showModal();
	}

	async function submitNewRule() {
		ruleError = null;
		if (!ruleId.trim() || ruleTargets.length === 0) {
			ruleError = 'Enter a rule ID and select at least one target Pi harness.';
			return;
		}
		ruleSaving = true;
		try {
			const parsedPriority = Number(rulePriority);
			const res = await missionStore.saveHarnessRule(
				{
					id: ruleId.trim(),
					priority: Number.isFinite(parsedPriority) ? Math.trunc(parsedPriority) : 100,
					persona_id: rulePersonaId.trim() || '*',
					from_harness_id: ruleFromHarnessId.trim() || null,
					target_harness_ids: [...ruleTargets],
					enabled: true
				},
				false
			);
			if (!res.ok) {
				ruleError = res.error ?? 'Failed to save fallback rule.';
				return;
			}
			ruleDialogEl?.close();
		} finally {
			ruleSaving = false;
		}
	}

	async function toggleRuleEnabled(rule: HarnessFallbackRule) {
		await missionStore.saveHarnessRule({ ...rule, enabled: !rule.enabled }, true);
	}
	let pickerTitle = $state('Pick Model from Harness Catalog');
	let pickerSelectedQid = $state<string | null>(null);
	let pickerReadOnly = $state(false);
	let pickerCallback: ((model: HarnessModelInfo) => void) | null = null;

	function openCatalogPicker(opts: {
		harnessId: string;
		title: string;
		selectedQualifiedId?: string | null;
		readOnly?: boolean;
		onSelect?: (model: HarnessModelInfo) => void;
	}) {
		pickerHarnessId = opts.harnessId;
		pickerTitle = opts.title;
		pickerSelectedQid = opts.selectedQualifiedId ?? null;
		pickerReadOnly = Boolean(opts.readOnly);
		pickerCallback = opts.onSelect ?? null;
		pickerOpen = true;
	}

	function handleCatalogPick(model: HarnessModelInfo) {
		pickerCallback?.(model);
		pickerOpen = false;
	}

	// ---- Dialog A: Harness Type Defaults (Skills / Extensions / MCP per Kind) ----
	let typeDialogEl: HTMLDialogElement | undefined = $state();
	let typeEditingKind = $state<HarnessKind>('pi');
	let typeSkillsText = $state('');
	let typeExtText = $state('');
	let typeMcpServers = $state<
		Array<{ name: string; command: string; args: string[]; url: string; envText: string }>
	>([]);
	let typeError = $state<string | null>(null);
	let typeSaving = $state(false);

	function openEditHarnessTypeModal(kind: HarnessKind) {
		const existing = harnessTypes.find((t) => t.kind === kind) ?? {
			kind,
			skills: [],
			extensions: [],
			mcp_allowlist: { servers: [] }
		};
		typeEditingKind = kind;
		typeSkillsText = existing.skills.join('\n');
		typeExtText = existing.extensions.join('\n');
		typeMcpServers = existing.mcp_allowlist.servers.map((s) => ({
			name: s.name,
			command: s.command ?? '',
			args: [...s.args],
			url: s.url ?? '',
			envText: s.env_passthrough.join(', ')
		}));
		typeError = null;
		typeDialogEl?.showModal();
	}

	async function submitHarnessTypeModal() {
		typeError = null;
		const servers = typeMcpServers.map((s) => ({
			name: s.name.trim(),
			command: s.command.trim() || null,
			args: s.command.trim() ? [...s.args] : [],
			url: s.url.trim() || null,
			env_passthrough: s.envText
				.split(',')
				.map((e) => e.trim())
				.filter(Boolean)
		}));
		typeSaving = true;
		try {
			const res = await missionStore.updateHarnessType(typeEditingKind, {
				kind: typeEditingKind,
				skills: splitLines(typeSkillsText),
				extensions: splitLines(typeExtText),
				mcp_allowlist: { servers }
			});
			if (!res.ok) {
				typeError = res.error ?? 'Failed to save harness type defaults';
				return;
			}
			typeDialogEl?.close();
		} finally {
			typeSaving = false;
		}
	}

	// ---- Toggle Inherited Capability or Persona Decline directly on selected Harness Profile ----
	let updatingCapability = $state(false);
	async function toggleDeclinedCapability(
		field:
			| 'declined_skills'
			| 'declined_extensions'
			| 'declined_mcp_servers'
			| 'declined_personas',
		value: string
	) {
		if (!selectedProfile || profileMutationBusy) return;
		updatingCapability = true;
		try {
			const updated = deepClonePlain(selectedProfile);
			const list = updated[field] ?? [];
			updated[field] = list.includes(value) ? list.filter((x) => x !== value) : [...list, value];
			await missionStore.updateHarness(updated.id, updated);
		} finally {
			updatingCapability = false;
		}
	}

	// ---- Dialog B: Edit Model Chain on THIS Harness (for one Persona OR Default Fallback) ----
	let chainDialogEl: HTMLDialogElement | undefined = $state();
	let chainMode = $state<'persona' | 'default'>('persona');
	let chainPersona = $state<ResolvedPersona | null>(null);
	let chainModels = $state<ModelSpec[]>([]);
	let chainUseHarnessDefault = $state(false);
	let chainError = $state<string | null>(null);
	let chainSaving = $state(false);

	function openEditDefaultModelsModal() {
		if (!selectedProfile || profileMutationBusy) return;
		chainMode = 'default';
		chainPersona = null;
		chainUseHarnessDefault = false;
		chainModels = deepClonePlain(selectedProfile.default_models ?? []);
		if (chainModels.length === 0 && selectedCatalog?.models[0]) {
			const m = selectedCatalog.models[0];
			chainModels = [{ provider: m.provider, id: m.id, thinking: 'medium' }];
		}
		chainError = null;
		chainDialogEl?.showModal();
	}

	function openEditPersonaMappingModal(persona: ResolvedPersona) {
		if (!selectedProfile || profileMutationBusy) return;
		chainMode = 'persona';
		chainPersona = deepClonePlain(persona);
		const explicit = selectedProfile.persona_models?.[persona.id];
		chainUseHarnessDefault = !(explicit && explicit.length > 0);
		chainModels = deepClonePlain(
			resolveModelsForPersonaOnHarness(selectedProfile, persona).models
		);
		chainError = null;
		chainDialogEl?.showModal();
	}

	function pickModelForChainSlot(slotIdx: number) {
		if (!selectedProfile) return;
		const cur = chainModels[slotIdx];
		openCatalogPicker({
			harnessId: selectedProfile.id,
			title:
				slotIdx === 0
					? `Pick Primary Model (${selectedProfile.id})`
					: `Pick Fallback #${slotIdx} (${selectedProfile.id})`,
			selectedQualifiedId: cur ? `${cur.provider}/${cur.id}` : null,
			onSelect: (model) => {
				const next = [...chainModels];
				next[slotIdx] = {
					provider: model.provider,
					id: model.id,
					thinking: next[slotIdx]?.thinking ?? (slotIdx === 0 ? 'high' : 'medium')
				};
				chainModels = next;
				chainUseHarnessDefault = false;
			}
		});
	}

	function addChainSlotViaPicker() {
		if (!selectedProfile) return;
		openCatalogPicker({
			harnessId: selectedProfile.id,
			title: `Add Fallback Model (${selectedProfile.id})`,
			onSelect: (model) => {
				chainModels = [
					...chainModels,
					{ provider: model.provider, id: model.id, thinking: 'medium' }
				];
				chainUseHarnessDefault = false;
			}
		});
	}

	async function submitChainModal() {
		if (!selectedProfile) return;
		chainError = null;
		const updated = deepClonePlain(selectedProfile);
		if (chainMode === 'default') {
			updated.default_models = deepClonePlain(chainModels);
		} else if (chainPersona) {
			const map = { ...(updated.persona_models ?? {}) };
			if (chainUseHarnessDefault) {
				delete map[chainPersona.id];
			} else {
				if (chainModels.length === 0) {
					chainError = 'Pick at least one primary model or choose "Use harness default".';
					return;
				}
				map[chainPersona.id] = deepClonePlain(chainModels);
			}
			updated.persona_models = map;
		}
		chainSaving = true;
		try {
			const res = await missionStore.updateHarness(updated.id, updated);
			if (!res.ok) {
				chainError = res.error ?? 'Failed to save model mapping';
				return;
			}
			chainDialogEl?.close();
		} finally {
			chainSaving = false;
		}
	}

	// ---- Dialog C: Bulk Assign Models inside Selected Harness ----
	let bulkDialogEl: HTMLDialogElement | undefined = $state();
	let bulkPersonaIds = $state<string[]>([]);
	let bulkPrimary = $state<ModelSpec | null>(null);
	let bulkFallback = $state<ModelSpec | null>(null);
	let bulkBusy = $state(false);
	let bulkError = $state<string | null>(null);

	function openBulkMapModal() {
		if (!selectedProfile || profileMutationBusy) return;
		bulkPersonaIds = personas.map((p) => p.id);
		const first = selectedCatalog?.models[0];
		const second = selectedCatalog?.models[1];
		bulkPrimary = first ? { provider: first.provider, id: first.id, thinking: 'high' } : null;
		bulkFallback = second ? { provider: second.provider, id: second.id, thinking: 'medium' } : null;
		bulkError = null;
		bulkDialogEl?.showModal();
	}

	async function submitBulkMap() {
		if (!selectedProfile) return;
		bulkError = null;
		if (!bulkPrimary) {
			bulkError = 'Pick a primary model first.';
			return;
		}
		if (bulkPersonaIds.length === 0) {
			bulkError = 'Select at least one persona.';
			return;
		}
		const chain: ModelSpec[] = [deepClonePlain(bulkPrimary)];
		if (bulkFallback) chain.push(deepClonePlain(bulkFallback));
		const updated = deepClonePlain(selectedProfile);
		const map = { ...(updated.persona_models ?? {}) };
		for (const pid of bulkPersonaIds) {
			map[pid] = deepClonePlain(chain);
		}
		updated.persona_models = map;
		bulkBusy = true;
		try {
			const res = await missionStore.updateHarness(updated.id, updated);
			if (!res.ok) {
				bulkError = res.error ?? 'Bulk update failed';
				return;
			}
			bulkDialogEl?.close();
		} finally {
			bulkBusy = false;
		}
	}

	// ---- Dialog D: Create / Edit Harness Profile Settings ----
	let harnessDialogEl: HTMLDialogElement | undefined = $state();
	let harnessEditingId = $state<string | null>(null);
	let hDraft = $state<HarnessProfile>(emptyHarnessProfileDraft());
	let hHostSymlinksText = $state('');
	let hWritableDirsText = $state('');
	let hExtraExtText = $state('');
	let hExtraSkillsText = $state('');
	let hStageEnvText = $state('');
	let hEnabledModelsText = $state('');
	let hRefreshCmdText = $state('');
	let hRefreshDefaultArgs = $state<string[]>([]);
	let hRefreshPresetsText = $state('');
	let hRefreshTimeout = $state(45);
	let harnessSaveError = $state<string | null>(null);
	let savingHarness = $state(false);
	const profileMutationBusy = $derived(
		updatingCapability ||
			savingHarness ||
			chainSaving ||
			bulkBusy ||
			missionStore.isHarnessMutating(selectedProfile?.id)
	);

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
		if (profileMutationBusy) return;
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
			...deepClonePlain(hDraft),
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
			env_passthrough: [],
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

	// ---- Dialog E: Interactive Catalog Refresh ----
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

	// ---- Dialog F: YAML Import / Export ----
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
</script>

<div class="space-y-5">
	<ActiveHarnessTestsStrip />

	<!-- 1. Compact Harness Type Defaults Strip (inherited by all profiles of that kind) -->
	<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5 space-y-2.5">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<div>
				<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext1">
					Harness Type Defaults (Shared Skills, Extensions &amp; MCP)
				</h2>
				<p class="text-[11px] text-ctp-overlay1">
					Enabled across every profile of that type; individual profiles can decline any item.
				</p>
			</div>
		</div>
		<div class="grid gap-2 sm:grid-cols-2 lg:grid-cols-4">
			{#each HARNESS_KINDS as kind (kind)}
				{@const tc = harnessTypes.find((t) => t.kind === kind)}
				{@const skillN = tc?.skills.length ?? 0}
				{@const extN = tc?.extensions.length ?? 0}
				{@const mcpN = tc?.mcp_allowlist.servers.length ?? 0}
				<div class="flex items-center justify-between gap-2 rounded-lg border border-ctp-surface0 bg-ctp-base px-3 py-2 text-xs">
					<div class="min-w-0">
						<div class="font-medium text-ctp-text">{harnessKindLabel(kind)}</div>
						<div class="font-mono text-[10px] text-ctp-overlay1">
							{skillN} skill · {extN} ext · {mcpN} MCP
						</div>
					</div>
					<button
						type="button"
						onclick={() => openEditHarnessTypeModal(kind)}
						class="shrink-0 rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2 py-1 text-[10px] text-ctp-text cursor-pointer"
					>
						Defaults…
					</button>
				</div>
			{/each}
		</div>
	</section>

	<!-- 2. Master-Detail Harness Profiles -->
	<div class="grid gap-4 lg:grid-cols-[300px_1fr] items-start">
		<!-- Left: Harness Profile List -->
		<aside class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3 space-y-3">
			<div class="flex items-center justify-between gap-2">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext1">
					Harness Profiles ({profiles.length})
				</h2>
				<div class="flex items-center gap-1">
					<button
						type="button"
						onclick={openImportYamlModal}
						class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-[10px] text-ctp-text cursor-pointer"
					>
						Import
					</button>
					<button
						type="button"
						onclick={() => openCreateHarnessModal()}
						class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2 py-1 text-[10px] font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						+ New
					</button>
				</div>
			</div>

			<div class="space-y-1.5">
				{#each profiles as p (p.id)}
					{@const cat = missionStore.harnessCatalogs[p.id]}
					{@const mappedCount = Object.keys(p.persona_models ?? {}).length}
					{@const providingNodes = nodesProvidingHarness(p.id)}
					{@const active = selectedProfile?.id === p.id}
					{@const isGlobalDefault = (missionStore.snapshot.default_harness_id || 'pi-plain') === p.id}
					<button
						type="button"
						onclick={() => (selectedHarnessId = p.id)}
						class="w-full text-left rounded-lg border p-2.5 space-y-1 transition cursor-pointer {active
							? 'border-ctp-lavender bg-ctp-lavender/12'
							: 'border-ctp-surface0 bg-ctp-base hover:border-ctp-surface1'}"
					>
						<div class="flex items-center justify-between gap-1.5">
							<span class="text-xs font-semibold text-ctp-text truncate">{p.name}</span>
							<div class="flex items-center gap-1 shrink-0">
								{#if isGlobalDefault}
									<span class="rounded border border-ctp-yellow/55 bg-ctp-yellow/18 px-1.5 py-0.2 font-mono text-[9px] font-semibold text-ctp-yellow">
										★ Default
									</span>
								{/if}
								<span class="font-mono text-[9px] uppercase text-ctp-overlay1">
									{p.kind}
								</span>
							</div>
						</div>
						<div class="font-mono text-[10px] text-ctp-subtext0">{p.id}</div>
						<div class="flex flex-wrap gap-1 text-[10px] text-ctp-overlay1">
							<span>{cat ? `${cat.models.length} models` : '…'}</span>
							<span>·</span>
							<span>{mappedCount} mapped</span>
							<span>·</span>
							<span>{providingNodes.length} node(s)</span>
						</div>
					</button>
				{/each}
			</div>
		</aside>

		<!-- Right: Selected Harness Profile Detail -->
		{#if selectedProfile}
			{@const customCount = selectedCatalog?.models.filter((m) => m.source === 'custom').length ?? 0}
			{@const builtinCount = selectedCatalog?.models.filter((m) => m.source === 'builtin').length ?? 0}
			{@const providingNodes = nodesProvidingHarness(selectedProfile.id)}
			{@const isSelectedGlobalDefault = (missionStore.snapshot.default_harness_id || 'pi-plain') === selectedProfile.id}
			<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-4">
				<!-- Profile Header -->
				<div class="flex flex-wrap items-start justify-between gap-3 border-b border-ctp-surface0 pb-3">
					<div class="space-y-1">
						<div class="flex flex-wrap items-center gap-2">
							<h3 class="text-base font-semibold text-ctp-text">{selectedProfile.name}</h3>
							{#if isSelectedGlobalDefault}
								<span class="rounded border border-ctp-yellow/55 bg-ctp-yellow/18 px-2 py-0.5 font-mono text-[10px] font-semibold text-ctp-yellow">
									★ Factory Default
								</span>
							{/if}
							<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
								{selectedProfile.id}
							</span>
							<span class="rounded border border-ctp-green/40 bg-ctp-green/12 px-1.5 py-0.5 text-[10px] text-ctp-status-green">
								{harnessKindLabel(selectedProfile.kind)}
							</span>
							<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 text-[10px] text-ctp-subtext0">
								{agentDirModeLabel(selectedProfile.agent_dir_mode)}
							</span>
						</div>
						{#if selectedProfile.description}
							<p class="text-xs text-ctp-subtext0">{selectedProfile.description}</p>
						{/if}
						<div class="flex flex-wrap items-center gap-2 text-[11px] font-mono text-ctp-overlay1">
							<span>catalog: {selectedCatalog ? `${selectedCatalog.models.length} (${customCount} custom · ${builtinCount} builtin)` : 'loading…'}</span>
							<span>·</span>
							<span>nodes: {providingNodes.map((n) => n.id).join(', ') || 'none'}</span>
						</div>
					</div>

					<div class="flex flex-wrap items-center gap-1.5">
						{#if !isSelectedGlobalDefault}
							<button
								type="button"
								disabled={profileMutationBusy || selectedProfile.kind !== 'pi'}
								title={selectedProfile.kind !== 'pi'
									? 'Workflow execution currently supports Pi profiles only (non-Pi profiles can be tested interactively via Test in Rex)'
									: 'Make this the Global Factory Default harness'}
								onclick={() => void missionStore.setGlobalDefaultHarness(selectedProfile.id)}
								class="rounded border border-ctp-yellow/55 bg-ctp-yellow/15 hover:bg-ctp-yellow/25 px-2.5 py-1 text-[11px] font-semibold text-ctp-yellow cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed"
							>
								★ Set as Factory Default
							</button>
						{/if}
						<button
							type="button"
							onclick={() => openHarnessTestModal(selectedProfile.id)}
							class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1 text-[11px] font-semibold text-ctp-action-primary-text cursor-pointer"
						>
							Test in Rex…
						</button>
						<button
							type="button"
							onclick={() =>
								openCatalogPicker({
									harnessId: selectedProfile.id,
									title: `Model Catalog — ${selectedProfile.name}`,
									readOnly: true
								})}
							class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-text cursor-pointer"
						>
							Browse Catalog…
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
						{#if selectedProfile.agent_dir_mode === 'factory_managed'}
							<button
								type="button"
								onclick={() => void missionStore.copyHostCatalog(selectedProfile.id)}
								class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-subtext1 cursor-pointer"
							>
								Copy Host Catalog
							</button>
						{/if}
						<button
							type="button"
							disabled={profileMutationBusy}
							onclick={() => openEditHarnessModal(selectedProfile)}
							class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-text cursor-pointer disabled:opacity-50"
						>
							Edit Settings…
						</button>
						<button
							type="button"
							onclick={() => void openExportYamlModal(selectedProfile)}
							class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-subtext1 cursor-pointer"
						>
							Export YAML
						</button>
						<button
							type="button"
							onclick={() => openCreateHarnessModal(selectedProfile)}
							class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-subtext1 cursor-pointer"
						>
							Duplicate
						</button>
						{#if !selectedProfile.builtin}
							<button
								type="button"
								disabled={isSelectedGlobalDefault}
								title={isSelectedGlobalDefault
									? 'Switch the Factory Default harness before deleting this profile'
									: 'Delete harness profile'}
								onclick={() => void missionStore.deleteHarness(selectedProfile.id)}
								class="rounded border border-ctp-red/40 bg-ctp-red/10 hover:bg-ctp-red/20 px-2.5 py-1 text-[11px] text-ctp-red cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed"
							>
								Delete
							</button>
						{/if}
					</div>
				</div>

				<!-- Detail Sub-Tabs -->
				<div class="flex flex-wrap gap-1.5 text-xs border-b border-ctp-surface0 pb-2.5">
					{#each [
						{ id: 'personas', label: `Persona Models (${personas.length})` },
						{ id: 'capabilities', label: 'Capabilities (Type & Profile)' },
						{ id: 'runtime', label: 'Runtime & Env' }
					] as sub}
						<button
							type="button"
							onclick={() => (detailTab = sub.id as 'personas' | 'capabilities' | 'runtime')}
							class="rounded-md px-3 py-1 font-medium cursor-pointer {detailTab === sub.id
								? 'bg-ctp-lavender/20 text-ctp-lavender border border-ctp-lavender/50'
								: 'text-ctp-subtext0 hover:text-ctp-text border border-transparent'}"
						>
							{sub.label}
						</button>
					{/each}
				</div>

				<!-- Sub-Tab 1: Persona -> Model Mapping owned by THIS Harness -->
				{#if detailTab === 'personas'}
					<div class="space-y-4">
						<!-- Default fallback chain for unmapped personas -->
						<div class="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-ctp-surface0 bg-ctp-base p-3">
							<div class="space-y-1">
								<div class="text-xs font-medium text-ctp-text">
									Default Fallback Chain (for unmapped / custom personas)
								</div>
								<div class="flex flex-wrap gap-1.5 font-mono text-[11px]">
									{#if (selectedProfile.default_models ?? []).length > 0}
										{#each selectedProfile.default_models as m, i (i)}
											<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-0.5 text-ctp-subtext1">
												{i === 0 ? 'primary' : `fb #${i}`}: {m.provider}/{m.id} ({m.thinking})
											</span>
										{/each}
									{:else}
										<span class="text-ctp-overlay1 italic">Not set (falls back to persona legacy models)</span>
									{/if}
								</div>
							</div>
							<div class="flex items-center gap-2">
								<button
									type="button"
									disabled={profileMutationBusy}
									onclick={openEditDefaultModelsModal}
									class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-text cursor-pointer disabled:opacity-50"
								>
									Edit Default Chain…
								</button>
								<button
									type="button"
									disabled={profileMutationBusy}
									onclick={openBulkMapModal}
									class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer disabled:opacity-50"
								>
									Bulk Assign Personas…
								</button>
							</div>
						</div>

						<!-- Per-Persona Table -->
						<div class="overflow-x-auto">
							<table class="w-full text-left text-xs">
								<thead class="border-b border-ctp-surface0 text-[10px] uppercase tracking-wider text-ctp-overlay1">
									<tr>
										<th class="py-2 pr-3">Persona</th>
										<th class="py-2 pr-3">Support</th>
										<th class="py-2 pr-3">Mapping</th>
										<th class="py-2 pr-3">Primary Model</th>
										<th class="py-2 pr-3">Fallbacks</th>
										<th class="py-2 pr-3">Catalog Status</th>
										<th class="py-2 text-right">Configure</th>
									</tr>
								</thead>
								<tbody class="divide-y divide-ctp-surface0">
									{#each personaMappings as { persona, alignment } (persona.id)}
										{@const primary = alignment.effectiveModels[0]}
										{@const fallbacks = alignment.effectiveModels.slice(1)}
										{@const personaDeclined = (selectedProfile.declined_personas ?? []).includes(persona.id)}
										<tr class="hover:bg-ctp-base/40 {personaDeclined ? 'opacity-70' : ''}">
											<td class="py-2.5 pr-3">
												<div class="font-medium text-ctp-text">{persona.name}</div>
												<div class="font-mono text-[10px] text-ctp-overlay1">{persona.id}</div>
											</td>
											<td class="py-2.5 pr-3">
												<button
													type="button"
													disabled={profileMutationBusy || updatingCapability}
													onclick={() => void toggleDeclinedCapability('declined_personas', persona.id)}
													title={personaDeclined
														? 'Declined on this harness (workflow stages needing this persona will ask you to pick another harness). Click to re-enable.'
														: 'Supported on this harness. Click to decline this persona.'}
													class="rounded border px-2 py-0.5 text-[10px] font-medium cursor-pointer disabled:opacity-50 {personaDeclined
														? 'border-ctp-yellow/55 bg-ctp-yellow/15 text-ctp-yellow hover:bg-ctp-yellow/25'
														: 'border-ctp-green/40 bg-ctp-green/12 text-ctp-status-green hover:bg-ctp-green/20'}"
												>
													{personaDeclined ? 'Declined' : 'Supported'}
												</button>
											</td>
											<td class="py-2.5 pr-3">
												{#if alignment.modelSource === 'persona_mapping'}
													<span class="rounded border border-ctp-lavender/45 bg-ctp-lavender/15 px-1.5 py-0.5 text-[10px] text-ctp-lavender">
														Explicit
													</span>
												{:else if alignment.modelSource === 'harness_default'}
													<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 text-[10px] text-ctp-subtext0">
														Harness Default
													</span>
												{:else}
													<span class="rounded border border-ctp-yellow/40 bg-ctp-yellow/10 px-1.5 py-0.5 text-[10px] text-ctp-yellow">
														Legacy Fallback
													</span>
												{/if}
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
													<span class="rounded border border-ctp-green/40 bg-ctp-green/15 px-2 py-0.5 text-[10px] text-ctp-status-green">
														Aligned
													</span>
												{:else if alignment.status === 'direct_api_warning'}
													<span
														class="rounded border border-ctp-yellow/50 bg-ctp-yellow/15 px-2 py-0.5 text-[10px] text-ctp-yellow"
														title={alignment.messages.join(' ')}
													>
														Direct API
													</span>
												{:else if alignment.status === 'missing_model'}
													<span
														class="rounded border border-ctp-red/50 bg-ctp-red/15 px-2 py-0.5 text-[10px] text-ctp-red"
														title={alignment.messages.join(' ')}
													>
														Missing
													</span>
												{:else}
													<span class="text-[10px] text-ctp-overlay1">Loading…</span>
												{/if}
											</td>
											<td class="py-2.5 text-right">
												<div class="inline-flex items-center gap-1.5">
													<button
														type="button"
														onclick={() => openHarnessTestModal(selectedProfile.id, persona.id)}
														class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
													>
														Test
													</button>
													<button
														type="button"
														disabled={profileMutationBusy}
														onclick={() => openEditPersonaMappingModal(persona)}
														class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] font-medium text-ctp-text cursor-pointer disabled:opacity-50"
													>
														Pick Models…
													</button>
												</div>
											</td>
										</tr>
									{/each}
								</tbody>
							</table>
						</div>
					</div>

				<!-- Sub-Tab 2: Inherited Type Capabilities (with Decline Toggles) + Profile Additions -->
				{:else if detailTab === 'capabilities'}
					<div class="grid gap-4 md:grid-cols-2 text-xs">
						<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3.5 space-y-3">
							<div class="flex items-center justify-between">
								<h4 class="font-semibold text-ctp-text">
									Inherited from {harnessKindLabel(selectedProfile.kind)} Type
								</h4>
								<button
									type="button"
									onclick={() => openEditHarnessTypeModal(selectedProfile.kind)}
									class="text-[11px] text-ctp-lavender hover:underline cursor-pointer"
								>
									Edit Type Defaults…
								</button>
							</div>
							{#if (selectedTypeConfig?.extensions.length ?? 0) === 0 && (selectedTypeConfig?.skills.length ?? 0) === 0 && (selectedTypeConfig?.mcp_allowlist.servers.length ?? 0) === 0}
								<p class="text-[11px] text-ctp-overlay1 italic">
									No type-level skills, extensions, or MCP servers defined for <code>{selectedProfile.kind}</code> yet.
								</p>
							{:else}
								{#if selectedTypeConfig?.extensions.length}
									<div class="space-y-1">
										<div class="text-[10px] uppercase text-ctp-overlay1">Extensions</div>
										{#each selectedTypeConfig.extensions as ext (ext)}
											{@const declined = (selectedProfile.declined_extensions ?? []).includes(ext)}
											<div class="flex items-center justify-between gap-2 rounded border border-ctp-surface0 bg-ctp-mantle px-2.5 py-1.5">
												<span class="font-mono text-[11px] truncate {declined ? 'line-through text-ctp-overlay1' : 'text-ctp-text'}">
													{ext}
												</span>
												<button
													type="button"
													disabled={profileMutationBusy}
													onclick={() => void toggleDeclinedCapability('declined_extensions', ext)}
													class="shrink-0 rounded border px-2 py-0.5 text-[10px] cursor-pointer disabled:opacity-50 {declined
														? 'border-ctp-red/40 bg-ctp-red/10 text-ctp-red'
														: 'border-ctp-green/40 bg-ctp-green/12 text-ctp-status-green'}"
												>
													{declined ? 'Declined' : 'Enabled'}
												</button>
											</div>
										{/each}
									</div>
								{/if}
								{#if selectedTypeConfig?.skills.length}
									<div class="space-y-1">
										<div class="text-[10px] uppercase text-ctp-overlay1">Skills</div>
										{#each selectedTypeConfig.skills as sk (sk)}
											{@const declined = (selectedProfile.declined_skills ?? []).includes(sk)}
											<div class="flex items-center justify-between gap-2 rounded border border-ctp-surface0 bg-ctp-mantle px-2.5 py-1.5">
												<span class="font-mono text-[11px] truncate {declined ? 'line-through text-ctp-overlay1' : 'text-ctp-text'}">
													{sk}
												</span>
												<button
													type="button"
													disabled={profileMutationBusy}
													onclick={() => void toggleDeclinedCapability('declined_skills', sk)}
													class="shrink-0 rounded border px-2 py-0.5 text-[10px] cursor-pointer disabled:opacity-50 {declined
														? 'border-ctp-red/40 bg-ctp-red/10 text-ctp-red'
														: 'border-ctp-green/40 bg-ctp-green/12 text-ctp-status-green'}"
												>
													{declined ? 'Declined' : 'Enabled'}
												</button>
											</div>
										{/each}
									</div>
								{/if}
								{#if selectedTypeConfig?.mcp_allowlist.servers.length}
									<div class="space-y-1">
										<div class="text-[10px] uppercase text-ctp-overlay1">MCP Servers</div>
										{#each selectedTypeConfig.mcp_allowlist.servers as srv (srv.name)}
											{@const declined = (selectedProfile.declined_mcp_servers ?? []).includes(srv.name)}
											<div class="flex items-center justify-between gap-2 rounded border border-ctp-surface0 bg-ctp-mantle px-2.5 py-1.5">
												<span class="font-mono text-[11px] {declined ? 'line-through text-ctp-overlay1' : 'text-ctp-text'}">
													{srv.name}
												</span>
												<button
													type="button"
													disabled={profileMutationBusy}
													onclick={() => void toggleDeclinedCapability('declined_mcp_servers', srv.name)}
													class="shrink-0 rounded border px-2 py-0.5 text-[10px] cursor-pointer disabled:opacity-50 {declined
														? 'border-ctp-red/40 bg-ctp-red/10 text-ctp-red'
														: 'border-ctp-green/40 bg-ctp-green/12 text-ctp-status-green'}"
												>
													{declined ? 'Declined' : 'Enabled'}
												</button>
											</div>
										{/each}
									</div>
								{/if}
							{/if}
						</div>

						<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3.5 space-y-3">
							<div class="flex items-center justify-between">
								<h4 class="font-semibold text-ctp-text">Profile-Specific Additions</h4>
								<button
									type="button"
									onclick={() => openEditHarnessModal(selectedProfile)}
									class="text-[11px] text-ctp-lavender hover:underline cursor-pointer"
								>
									Edit…
								</button>
							</div>
							<div class="space-y-2 text-[11px]">
								<div>
									<div class="text-[10px] uppercase text-ctp-overlay1">Extra Extensions</div>
									{#if selectedProfile.extra_extensions.length === 0}
										<div class="text-ctp-overlay1 italic">None</div>
									{:else}
										{#each selectedProfile.extra_extensions as ext (ext)}
											<div class="font-mono text-ctp-subtext1 break-all">{ext}</div>
										{/each}
									{/if}
								</div>
								<div>
									<div class="text-[10px] uppercase text-ctp-overlay1">Extra Skills</div>
									{#if selectedProfile.extra_skills.length === 0}
										<div class="text-ctp-overlay1 italic">None</div>
									{:else}
										{#each selectedProfile.extra_skills as sk (sk)}
											<div class="font-mono text-ctp-subtext1 break-all">{sk}</div>
										{/each}
									{/if}
								</div>
								<div>
									<div class="text-[10px] uppercase text-ctp-overlay1">Profile MCP Servers</div>
									{#if selectedProfile.mcp_allowlist.servers.length === 0}
										<div class="text-ctp-overlay1 italic">None (--no-mcp unless inherited/persona)</div>
									{:else}
										{#each selectedProfile.mcp_allowlist.servers as srv (srv.name)}
											<div class="font-mono text-ctp-subtext1">{srv.name} ({srv.url ?? srv.command})</div>
										{/each}
									{/if}
								</div>
							</div>
						</div>
					</div>

				<!-- Sub-Tab 3: Runtime & Catalog Settings Summary -->
				{:else}
					<dl class="grid gap-3 sm:grid-cols-2 text-xs rounded-lg border border-ctp-surface0 bg-ctp-base p-4">
						<div>
							<dt class="text-[10px] uppercase text-ctp-overlay1">Binary</dt>
							<dd class="font-mono text-ctp-text">{selectedProfile.binary}</dd>
						</div>
						<div>
							<dt class="text-[10px] uppercase text-ctp-overlay1">Agent Dir Mode</dt>
							<dd class="text-ctp-text">{agentDirModeLabel(selectedProfile.agent_dir_mode)}</dd>
						</div>
						<div class="sm:col-span-2">
							<dt class="text-[10px] uppercase text-ctp-overlay1">Resolved Agent Dir</dt>
							<dd class="font-mono text-ctp-subtext1 break-all">
								{selectedCatalog?.agent_dir ?? selectedProfile.managed_agent_dir ?? 'default'}
							</dd>
						</div>
						<div>
							<dt class="text-[10px] uppercase text-ctp-overlay1">Host Symlinks</dt>
							<dd class="font-mono text-ctp-subtext1">
								{selectedProfile.host_symlinks.join(', ') || 'none (fully isolated)'}
							</dd>
						</div>
						<div>
							<dt class="text-[10px] uppercase text-ctp-overlay1">Writable Dirs</dt>
							<dd class="font-mono text-ctp-subtext1">
								{selectedProfile.writable_dirs.join(', ') || 'none'}
							</dd>
						</div>
						<div class="sm:col-span-2">
							<dt class="text-[10px] uppercase text-ctp-overlay1">Non-Secret Stage Env</dt>
							<dd class="font-mono text-[11px] text-ctp-subtext1 space-y-0.5">
								{#each Object.entries(selectedProfile.stage_env) as [k, v] (k)}
									<div>{k}={v}</div>
								{:else}
									<span class="italic text-ctp-overlay1">None</span>
								{/each}
							</dd>
						</div>
						<div class="sm:col-span-2">
							<dt class="text-[10px] uppercase text-ctp-overlay1">Catalog Refresh Command</dt>
							<dd class="font-mono text-[11px] text-ctp-subtext1 break-all">
								{#if selectedProfile.catalog_refresh}
									{selectedProfile.catalog_refresh.command.join(' ')}
									{selectedProfile.catalog_refresh.default_args.length
										? ` ${selectedProfile.catalog_refresh.default_args.join(' ')}`
										: ''}
								{:else}
									<span class="italic text-ctp-overlay1">Not configured</span>
								{/if}
							</dd>
						</div>
					</dl>
				{/if}
			</section>
		{/if}
	</div>

	<!-- 3. Declarative Pre-Gate Fallback Rules (Phase C) -->
	<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5 space-y-2.5">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<div>
				<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext1">
					Automatic Fallback Rules ({fallbackRules.length})
				</h2>
				<p class="text-[11px] text-ctp-overlay1">
					Evaluated in priority order when a Persona is declined or unmapped on a harness; only falls back to the human HarnessSelection gate if no rule matches.
				</p>
			</div>
			<button
				type="button"
				onclick={openNewRuleModal}
				class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
			>
				+ Add Rule…
			</button>
		</div>
		{#if fallbackRules.length === 0}
			<p class="text-[11px] italic text-ctp-overlay1">
				No automatic rules configured — incompatible stages escalate directly to the human HarnessSelection gate.
			</p>
		{:else}
			<div class="space-y-1.5">
				{#each fallbackRules as rule (rule.id)}
					<div class="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-ctp-surface0 bg-ctp-base px-3 py-2 text-xs">
						<div class="flex flex-wrap items-center gap-2 font-mono text-[11px]">
							<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-[10px] text-ctp-subtext0">
								p={rule.priority}
							</span>
							<span class="font-semibold text-ctp-text">{rule.id}</span>
							<span class="text-ctp-overlay1">persona=</span>
							<span class="text-ctp-lavender">{rule.persona_id}</span>
							{#if rule.from_harness_id}
								<span class="text-ctp-overlay1">from=</span>
								<span class="text-ctp-yellow">{rule.from_harness_id}</span>
							{/if}
							<span class="text-ctp-overlay1">-&gt;</span>
							<span class="text-ctp-status-green">{rule.target_harness_ids.join(' , ')}</span>
						</div>
						<div class="flex items-center gap-1.5">
							<button
								type="button"
								onclick={() => void toggleRuleEnabled(rule)}
								class="rounded border px-2 py-0.5 text-[10px] cursor-pointer {rule.enabled
									? 'border-ctp-green/40 bg-ctp-green/12 text-ctp-status-green'
									: 'border-ctp-surface1 bg-ctp-mantle text-ctp-overlay1'}"
							>
								{rule.enabled ? 'Enabled' : 'Disabled'}
							</button>
							<button
								type="button"
								onclick={() => void missionStore.deleteHarnessRule(rule.id)}
								class="rounded border border-ctp-red/35 bg-ctp-red/10 px-2 py-0.5 text-[10px] text-ctp-red hover:bg-ctp-red/20 cursor-pointer"
							>
								Delete
							</button>
						</div>
					</div>
				{/each}
			</div>
		{/if}
	</section>
</div>

<!-- Dialog G: Add Harness Fallback Rule -->
<dialog
	bind:this={ruleDialogEl}
	class="m-auto w-full max-w-lg rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-black/60"
>
	<form
		onsubmit={(ev) => {
			ev.preventDefault();
			void submitNewRule();
		}}
		class="space-y-3"
	>
		<div class="flex items-center justify-between">
			<h3 class="text-sm font-semibold">New Automatic Fallback Rule</h3>
			<button
				type="button"
				onclick={() => ruleDialogEl?.close()}
				class="text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
			>
				✕
			</button>
		</div>
		{#if ruleError}
			<div class="rounded border border-ctp-red/45 bg-ctp-red/12 p-2 text-ctp-red">{ruleError}</div>
		{/if}
		<div class="grid sm:grid-cols-2 gap-3">
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">Rule ID</span>
				<input
					type="text"
					required
					bind:value={ruleId}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono"
				/>
			</label>
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">Priority (lower runs first)</span>
				<input
					type="number"
					bind:value={rulePriority}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono"
				/>
			</label>
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">Persona (`*` = any)</span>
				<select
					bind:value={rulePersonaId}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono"
				>
					<option value="*">* (any persona)</option>
					{#each personas as p (p.id)}
						<option value={p.id}>{p.id} — {p.name}</option>
					{/each}
				</select>
			</label>
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">When Blocked From (optional)</span>
				<select
					bind:value={ruleFromHarnessId}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono"
				>
					<option value="">Any harness</option>
					{#each profiles as hp (hp.id)}
						<option value={hp.id}>{hp.id}</option>
					{/each}
				</select>
			</label>
		</div>
		<div class="space-y-1">
			<span class="text-ctp-subtext1 block">Target Replacement Harnesses (Pi profiles, tried in order)</span>
			<div class="flex flex-wrap gap-1.5">
				{#each profiles.filter((p) => p.kind === 'pi') as hp (hp.id)}
					{@const checked = ruleTargets.includes(hp.id)}
					<button
						type="button"
						onclick={() => {
							ruleTargets = checked
								? ruleTargets.filter((x) => x !== hp.id)
								: [...ruleTargets, hp.id];
						}}
						class="rounded border px-2 py-1 font-mono text-[11px] cursor-pointer {checked
							? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender'
							: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
					>
						{checked ? '✓ ' : '+ '}{hp.id}
					</button>
				{/each}
			</div>
		</div>
		<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
			<button
				type="button"
				onclick={() => ruleDialogEl?.close()}
				class="rounded border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 cursor-pointer"
			>
				Cancel
			</button>
			<button
				type="submit"
				disabled={ruleSaving}
				class="rounded bg-ctp-action-primary px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
			>
				{ruleSaving ? 'Saving…' : 'Save Rule'}
			</button>
		</div>
	</form>
</dialog>

<!-- Shared Searchable / Filterable Model Catalog Picker Popup -->
<ModelCatalogPickerDialog
	open={pickerOpen}
	harnessId={pickerHarnessId}
	title={pickerTitle}
	selectedQualifiedId={pickerSelectedQid}
	readOnly={pickerReadOnly}
	onSelect={handleCatalogPick}
	onClose={() => (pickerOpen = false)}
/>

<!-- Dialog A: Edit Harness Type Defaults -->
<dialog
	bind:this={typeDialogEl}
	class="m-auto w-full max-w-xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-black/60"
>
	<form
		onsubmit={(ev) => {
			ev.preventDefault();
			void submitHarnessTypeModal();
		}}
		class="space-y-4"
	>
		<div class="flex items-center justify-between">
			<h3 class="text-sm font-semibold">
				Harness Type Defaults — {harnessKindLabel(typeEditingKind)}
			</h3>
			<button
				type="button"
				onclick={() => typeDialogEl?.close()}
				class="text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
			>
				✕
			</button>
		</div>

		{#if typeError}
			<div class="rounded border border-ctp-red/50 bg-ctp-red/15 p-2 text-ctp-red">{typeError}</div>
		{/if}

		<p class="text-[11px] text-ctp-subtext0">
			Inherited automatically by all <code>{typeEditingKind}</code> harness profiles unless a profile
			explicitly declines an item.
		</p>

		<label class="block space-y-1">
			<span class="text-ctp-subtext1">Default Extensions (one path/line)</span>
			<textarea
				rows="3"
				bind:value={typeExtText}
				class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px]"
			></textarea>
		</label>

		<label class="block space-y-1">
			<span class="text-ctp-subtext1">Default Skills (one path/line)</span>
			<textarea
				rows="3"
				bind:value={typeSkillsText}
				class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px]"
			></textarea>
		</label>

		<div class="space-y-2">
			<div class="flex items-center justify-between">
				<span class="text-ctp-subtext1">Default MCP Servers ({typeMcpServers.length})</span>
				<button
					type="button"
					onclick={() =>
						(typeMcpServers = [
							...typeMcpServers,
							{ name: '', command: '', args: [], url: '', envText: '' }
						])}
					class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-[10px] text-ctp-lavender cursor-pointer"
				>
					+ Add Server
				</button>
			</div>
			{#each typeMcpServers as srv, i (i)}
				<div class="rounded border border-ctp-surface0 bg-ctp-base p-2.5 space-y-2">
					<div class="flex items-center gap-2">
						<input
							type="text"
							required
							bind:value={srv.name}
							placeholder="server-name"
							class="flex-1 rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-[11px]"
						/>
						<button
							type="button"
							onclick={() => (typeMcpServers = typeMcpServers.filter((_, idx) => idx !== i))}
							class="text-ctp-red text-[11px] cursor-pointer"
						>
							Remove
						</button>
					</div>
					<div class="grid gap-2 sm:grid-cols-2">
						<input
							type="text"
							bind:value={srv.command}
							placeholder="stdio command (or leave blank for URL)"
							class="rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-[11px]"
						/>
						<input
							type="text"
							bind:value={srv.url}
							placeholder="https://… URL (or leave blank for command)"
							class="rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-[11px]"
						/>
					</div>
				</div>
			{/each}
		</div>

		<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
			<button
				type="button"
				onclick={() => typeDialogEl?.close()}
				class="rounded border border-ctp-surface1 bg-ctp-base px-3 py-1.5 text-ctp-subtext1 cursor-pointer"
			>
				Cancel
			</button>
			<button
				type="submit"
				disabled={typeSaving}
				class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
			>
				{typeSaving ? 'Saving…' : 'Save Type Defaults'}
			</button>
		</div>
	</form>
</dialog>

<!-- Dialog B: Edit Model Chain on Selected Harness (opens searchable ModelCatalogPickerDialog!) -->
<dialog
	bind:this={chainDialogEl}
	class="m-auto w-full max-w-xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-black/60"
>
	{#if selectedProfile}
		<form
			onsubmit={(ev) => {
				ev.preventDefault();
				void submitChainModal();
			}}
			class="space-y-4"
		>
			<div class="flex items-center justify-between">
				<div>
					<h3 class="text-sm font-semibold">
						{chainMode === 'default'
							? `Default Fallback Chain — ${selectedProfile.id}`
							: `Models for ${chainPersona?.name} on ${selectedProfile.id}`}
					</h3>
					{#if chainPersona}
						<div class="font-mono text-[11px] text-ctp-overlay1">{chainPersona.id}</div>
					{/if}
				</div>
				<button
					type="button"
					onclick={() => chainDialogEl?.close()}
					class="text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			{#if chainError}
				<div class="rounded border border-ctp-red/50 bg-ctp-red/15 p-2 text-ctp-red">{chainError}</div>
			{/if}

			{#if chainMode === 'persona'}
				<label class="flex items-center gap-2 text-ctp-subtext1 cursor-pointer">
					<input type="checkbox" bind:checked={chainUseHarnessDefault} class="accent-ctp-lavender" />
					Use <code>{selectedProfile.id}</code>'s Default Fallback Chain (no per-persona override)
				</label>
			{/if}

			{#if !chainUseHarnessDefault}
				<div class="space-y-2">
					<div class="flex items-center justify-between">
						<span class="font-medium text-ctp-subtext1">Ordered Model Chain</span>
						<button
							type="button"
							onclick={addChainSlotViaPicker}
							class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 px-2.5 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
						>
							+ Add Model from Catalog…
						</button>
					</div>

					{#each chainModels as spec, idx (idx)}
						<div class="flex flex-wrap items-center gap-2 rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5">
							<div class="flex-1 min-w-[200px]">
								<div class="text-[10px] text-ctp-overlay1">
									{idx === 0 ? 'Primary Model' : `Fallback #${idx}`}
								</div>
								<div class="font-mono text-[11px] text-ctp-text break-all">
									{spec.provider}/{spec.id}
								</div>
							</div>
							<button
								type="button"
								onclick={() => pickModelForChainSlot(idx)}
								class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
							>
								Pick Model…
							</button>
							<select
								bind:value={spec.thinking}
								class="rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 text-[11px]"
							>
								{#each THINKING_LEVELS as t (t)}
									<option value={t}>{t}</option>
								{/each}
							</select>
							{#if chainModels.length > 1}
								<button
									type="button"
									onclick={() => (chainModels = chainModels.filter((_, i) => i !== idx))}
									class="rounded border border-ctp-red/40 px-2 py-1 text-[11px] text-ctp-red cursor-pointer"
								>
									✕
								</button>
							{/if}
						</div>
					{:else}
						<div class="rounded border border-ctp-surface0 bg-ctp-base p-4 text-center text-ctp-overlay1">
							No models selected yet. Click <strong>+ Add Model from Catalog…</strong> to pick one.
						</div>
					{/each}
				</div>
			{/if}

			<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
				<button
					type="button"
					onclick={() => chainDialogEl?.close()}
					class="rounded border border-ctp-surface1 bg-ctp-base px-3 py-1.5 text-ctp-subtext1 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={chainSaving}
					class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					{chainSaving ? 'Saving…' : 'Save Mapping'}
				</button>
			</div>
		</form>
	{/if}
</dialog>

<!-- Dialog C: Bulk Assign Models inside Selected Harness -->
<dialog
	bind:this={bulkDialogEl}
	class="m-auto w-full max-w-xl rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-black/60"
>
	{#if selectedProfile}
		<form
			onsubmit={(ev) => {
				ev.preventDefault();
				void submitBulkMap();
			}}
			class="space-y-4"
		>
			<div class="flex items-center justify-between">
				<h3 class="text-sm font-semibold">
					Bulk Assign Persona Models on <span class="font-mono text-ctp-lavender">{selectedProfile.id}</span>
				</h3>
				<button
					type="button"
					onclick={() => bulkDialogEl?.close()}
					class="text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			{#if bulkError}
				<div class="rounded border border-ctp-red/50 bg-ctp-red/15 p-2 text-ctp-red">{bulkError}</div>
			{/if}

			<div class="space-y-2">
				<div class="flex items-center justify-between gap-2 rounded border border-ctp-surface0 bg-ctp-base p-2.5">
					<div>
						<div class="text-[10px] text-ctp-overlay1">Primary Model</div>
						<div class="font-mono text-[11px]">
							{bulkPrimary ? `${bulkPrimary.provider}/${bulkPrimary.id}` : 'Not selected'}
						</div>
					</div>
					<div class="flex items-center gap-1.5">
						{#if bulkPrimary}
							<select
								bind:value={bulkPrimary.thinking}
								class="rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 text-[11px]"
							>
								{#each THINKING_LEVELS as t (t)}
									<option value={t}>{t}</option>
								{/each}
							</select>
						{/if}
						<button
							type="button"
							onclick={() =>
								openCatalogPicker({
									harnessId: selectedProfile.id,
									title: `Pick Bulk Primary (${selectedProfile.id})`,
									selectedQualifiedId: bulkPrimary ? `${bulkPrimary.provider}/${bulkPrimary.id}` : null,
									onSelect: (m) =>
										(bulkPrimary = {
											provider: m.provider,
											id: m.id,
											thinking: bulkPrimary?.thinking ?? 'high'
										})
								})}
							class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 px-2.5 py-1 text-[11px] text-ctp-lavender cursor-pointer"
						>
							Pick…
						</button>
					</div>
				</div>

				<div class="flex items-center justify-between gap-2 rounded border border-ctp-surface0 bg-ctp-base p-2.5">
					<div>
						<div class="text-[10px] text-ctp-overlay1">Fallback Model (optional)</div>
						<div class="font-mono text-[11px]">
							{bulkFallback ? `${bulkFallback.provider}/${bulkFallback.id}` : 'None'}
						</div>
					</div>
					<div class="flex items-center gap-1.5">
						{#if bulkFallback}
							<button
								type="button"
								onclick={() => (bulkFallback = null)}
								class="rounded border border-ctp-surface1 px-2 py-1 text-[10px] text-ctp-subtext0 cursor-pointer"
							>
								Clear
							</button>
						{/if}
						<button
							type="button"
							onclick={() =>
								openCatalogPicker({
									harnessId: selectedProfile.id,
									title: `Pick Bulk Fallback (${selectedProfile.id})`,
									selectedQualifiedId: bulkFallback
										? `${bulkFallback.provider}/${bulkFallback.id}`
										: null,
									onSelect: (m) =>
										(bulkFallback = { provider: m.provider, id: m.id, thinking: 'medium' })
								})}
							class="rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1 text-[11px] text-ctp-text cursor-pointer"
						>
							Pick…
						</button>
					</div>
				</div>
			</div>

			<div class="space-y-1.5">
				<div class="text-ctp-subtext1">Personas ({bulkPersonaIds.length}/{personas.length})</div>
				<div class="grid grid-cols-2 gap-1.5 max-h-36 overflow-y-auto rounded border border-ctp-surface0 bg-ctp-base p-2">
					{#each personas as p (p.id)}
						<label class="flex items-center gap-1.5 text-[11px] cursor-pointer">
							<input
								type="checkbox"
								checked={bulkPersonaIds.includes(p.id)}
								onchange={(ev) => {
									const checked = (ev.currentTarget as HTMLInputElement).checked;
									bulkPersonaIds = checked
										? [...bulkPersonaIds, p.id]
										: bulkPersonaIds.filter((id) => id !== p.id);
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
					class="rounded border border-ctp-surface1 bg-ctp-base px-3 py-1.5 text-ctp-subtext1 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={bulkBusy}
					class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					{bulkBusy ? 'Applying…' : `Apply to ${bulkPersonaIds.length} Persona(s)`}
				</button>
			</div>
		</form>
	{/if}
</dialog>

<!-- Dialog D: Create / Edit Harness Profile Settings -->
<dialog
	bind:this={harnessDialogEl}
	class="m-auto w-[92vw] md:w-[60vw] max-w-[60vw] max-h-[70vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text backdrop:bg-black/60 overflow-hidden"
>
	<form
		onsubmit={(ev) => {
			ev.preventDefault();
			void submitHarnessModal();
		}}
		class="flex flex-col max-h-[70vh]"
	>
		<div class="flex items-center justify-between px-5 py-4 border-b border-ctp-surface0 shrink-0">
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

		<div class="flex-1 overflow-y-auto px-5 py-4 space-y-4">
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

			<!-- Full-width vertically stacked path/env/list fields -->
			<div class="space-y-3">
				<label class="block space-y-1 text-xs">
					<span class="text-ctp-subtext1">Extra Extensions (one entrypoint path/line)</span>
					<textarea
						rows="4"
						bind:value={hExtraExtText}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] resize-y"
					></textarea>
				</label>
				<label class="block space-y-1 text-xs">
					<span class="text-ctp-subtext1">Non-Secret Stage Env (KEY=VALUE per line)</span>
					<textarea
						rows="4"
						bind:value={hStageEnvText}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] resize-y"
					></textarea>
				</label>
				<label class="block space-y-1 text-xs">
					<span class="text-ctp-subtext1">Extra Skills (one path/line)</span>
					<textarea
						rows="3"
						bind:value={hExtraSkillsText}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] resize-y"
					></textarea>
				</label>
				<label class="block space-y-1 text-xs">
					<span class="text-ctp-subtext1">Host Symlinks (one relative path/line)</span>
					<textarea
						rows="2"
						bind:value={hHostSymlinksText}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] resize-y"
					></textarea>
				</label>
				<label class="block space-y-1 text-xs">
					<span class="text-ctp-subtext1">Writable Dirs (relative under harness root)</span>
					<textarea
						rows="2"
						bind:value={hWritableDirsText}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] resize-y"
					></textarea>
				</label>
				<label class="block space-y-1 text-xs">
					<span class="text-ctp-subtext1">Catalog Refresh Command (one argv token/line)</span>
					<textarea
						rows="3"
						bind:value={hRefreshCmdText}
						placeholder={"node\n/path/to/refresh-models.mjs"}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] resize-y"
					></textarea>
				</label>
			</div>

			<div class="grid gap-3 sm:grid-cols-2">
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
				<label class="space-y-1 text-xs">
					<span class="text-ctp-subtext1">Refresh Presets (comma-separated)</span>
					<input
						type="text"
						bind:value={hRefreshPresetsText}
						placeholder="e.g. preset-a, preset-b"
						class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-[11px]"
					/>
				</label>
			</div>
		</div>

		<div class="flex justify-end gap-2 px-5 py-3.5 border-t border-ctp-surface0 shrink-0">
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

<!-- Dialog E: Interactive Catalog Refresh -->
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
							placeholder="e.g. preset-a"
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

<!-- Dialog F: Import / Export YAML -->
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
			placeholder="Paste a HarnessProfile YAML file (e.g. from /path/to/profile.yaml)…"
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

<HarnessTestModal
	open={testModalOpen}
	initialHarnessId={testModalHarnessId}
	initialPersonaId={testModalPersonaId}
	onClose={() => (testModalOpen = false)}
/>
