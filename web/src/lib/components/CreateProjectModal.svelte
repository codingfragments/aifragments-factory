<script lang="ts">
	import ProjectTemplateChecklist from './ProjectTemplateChecklist.svelte';
	import { untrack } from 'svelte';
	import type { Project, RemoteRepoCandidate } from '$lib/generated';
	import { isWorkflowExecutableHarness } from '$lib/harnesses';
	import {
		applyAutocompleteSelection,
		buildCreateProjectRequest,
		deriveRepoSlugFromGitUrl,
		deriveRepoSlugFromLocalPath,
		deriveSlug,
		type CreateRepoRowDraft
	} from '$lib/project-create';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		open: boolean;
		onClose: () => void;
		onCreated?: (project: Project) => void;
	}

	let { open, onClose, onCreated }: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();
	let nextRowUid = 1;

	let nameDraft = $state('');
	let slugDraft = $state('');
	let slugTouched = $state(false);
	let workflowIdDraft = $state('feature-sdlc-v2');
	let defaultHarnessDraft = $state('');
	let prPluginIdDraft = $state('');
	let memoryRootDraft = $state('');
	let memoryTemplates = $state<string[]>([]);
	let trustProjectPiDraft = $state(false);
	let strictArchDraft = $state(false);
	let repoRows = $state<CreateRepoRowDraft[]>([]);

	let saving = $state(false);
	let formError = $state<string | null>(null);

	// Remote repository autocomplete state (shared cleanly per active row)
	let activeAutocompleteUid = $state<number | null>(null);
	let selectedAutocompletePluginId = $state('');
	let preferredRemoteProto = $state<'ssh' | 'https'>('ssh');
	let autocompleteQuery = $state('');
	let autocompleteLoading = $state(false);
	let autocompleteError = $state<string | null>(null);
	let autocompleteResults = $state<RemoteRepoCandidate[]>([]);
	let autocompleteResultsPluginId = $state<string | null>(null);
	let autocompleteSupported = $state(true);
	let autocompleteTimer: ReturnType<typeof setTimeout> | null = null;
	let autocompleteAbort: AbortController | null = null;
	let autocompleteSeq = 0;

	const workflows = $derived(missionStore.workflows);
	const harnessProfiles = $derived(missionStore.snapshot.harness_profiles ?? []);
	const globalDefaultHarness = $derived(missionStore.snapshot.default_harness_id || 'pi-plain');
	const prPluginProfiles = $derived(
		(missionStore.snapshot.plugin_profiles ?? []).filter((p) => p.kind === 'pr_sensor')
	);
	const enabledPrPlugins = $derived(prPluginProfiles.filter((p) => p.enabled));

	function makeEmptyRepoRow(mode: 'local' | 'git_url' = 'local'): CreateRepoRowDraft {
		return {
			uid: nextRowUid++,
			mode,
			slug: '',
			slugTouched: false,
			local_path: '',
			git_url: '',
			default_branch: 'main',
			arch_role: '',
			delivery_mode: 'auto',
			pr_plugin_id: '',
			prPluginTouched: false,
			in_repo_memory_text: ''
		};
	}

	function cancelAutocompleteInFlight() {
		autocompleteSeq += 1;
		if (autocompleteTimer) {
			clearTimeout(autocompleteTimer);
			autocompleteTimer = null;
		}
		if (autocompleteAbort) {
			autocompleteAbort.abort();
			autocompleteAbort = null;
		}
		autocompleteLoading = false;
	}

	function resetForm() {
		cancelAutocompleteInFlight();
		const hasFeatureV2 = workflows.some((w) => w.id === 'feature-sdlc-v2');
		nameDraft = '';
		slugDraft = '';
		slugTouched = false;
		workflowIdDraft = hasFeatureV2 ? 'feature-sdlc-v2' : (workflows[0]?.id ?? 'default-sdlc-v1');
		defaultHarnessDraft = '';
		prPluginIdDraft = '';
		memoryRootDraft = '';
		memoryTemplates = [];
		trustProjectPiDraft = false;
		strictArchDraft = false;
		repoRows = [makeEmptyRepoRow(enabledPrPlugins.length > 0 ? 'git_url' : 'local')];
		formError = null;
		saving = false;
		activeAutocompleteUid = null;
		autocompleteQuery = '';
		autocompleteResults = [];
		autocompleteResultsPluginId = null;
		autocompleteError = null;
		autocompleteLoading = false;
		autocompleteSupported = true;
		const defaultPlugin =
			enabledPrPlugins.find((p) => p.is_default) ?? enabledPrPlugins[0] ?? null;
		selectedAutocompletePluginId = defaultPlugin?.id ?? '';
	}

	// P1: Only initialize/reset the form on a real closed -> open edge using `untrack` so live SSE
	// snapshot updates NEVER wipe an in-progress draft while the dialog is open!
	let wasOpen = false;
	$effect(() => {
		const isOpen = open;
		if (isOpen && !wasOpen) {
			wasOpen = true;
			untrack(() => resetForm());
			if (dialogEl && !dialogEl.open) {
				dialogEl.showModal();
			}
		} else if (!isOpen && wasOpen) {
			wasOpen = false;
			untrack(() => cancelAutocompleteInFlight());
			if (dialogEl?.open) {
				dialogEl.close();
			}
		}
		return () => {
			if (!open) {
				cancelAutocompleteInFlight();
			}
		};
	});

	$effect(() => {
		return () => cancelAutocompleteInFlight();
	});

	function handleNameInput() {
		if (!slugTouched) {
			slugDraft = deriveSlug(nameDraft);
		}
	}

	function addRepoRow(mode: 'local' | 'git_url') {
		repoRows = [...repoRows, makeEmptyRepoRow(mode)];
	}

	function removeRepoRow(uid: number) {
		if (repoRows.length <= 1) return;
		if (activeAutocompleteUid === uid) {
			activeAutocompleteUid = null;
			cancelAutocompleteInFlight();
		}
		repoRows = repoRows.filter((r) => r.uid !== uid);
	}

	function updateRepoLocalPath(row: CreateRepoRowDraft, val: string) {
		row.local_path = val;
		if (!row.slugTouched) {
			const derived = deriveRepoSlugFromLocalPath(val);
			if (derived) row.slug = derived;
		}
		if (!nameDraft.trim() && row.slug) {
			nameDraft = row.slug;
			if (!slugTouched) slugDraft = deriveSlug(row.slug);
		}
	}

	function updateRepoGitUrl(row: CreateRepoRowDraft, val: string) {
		row.git_url = val;
		if (!row.slugTouched) {
			const derived = deriveRepoSlugFromGitUrl(val);
			if (derived) row.slug = derived;
		}
	}

	async function fetchRemoteReposNow(pluginId: string, query: string) {
		if (!pluginId) return;
		cancelAutocompleteInFlight();
		const seq = ++autocompleteSeq;
		const controller = new AbortController();
		autocompleteAbort = controller;
		autocompleteLoading = true;
		autocompleteError = null;
		try {
			const res = await missionStore.listPluginRepos(pluginId, query, 25, controller.signal);
			if (seq !== autocompleteSeq || controller.signal.aborted) return;
			if (res.ok && res.result) {
				autocompleteSupported = res.result.supported;
				autocompleteResults = res.result.repos;
				autocompleteResultsPluginId = pluginId;
				if (!res.result.supported) {
					autocompleteError =
						res.result.message ?? `Plugin ${pluginId} does not support repo autocomplete.`;
				}
			} else if (res.error) {
				autocompleteError = res.error;
				autocompleteResults = [];
				autocompleteResultsPluginId = null;
			}
		} finally {
			if (seq === autocompleteSeq) {
				autocompleteLoading = false;
			}
		}
	}

	function clearAutocompleteResults() {
		autocompleteResults = [];
		autocompleteResultsPluginId = null;
		autocompleteError = null;
	}

	function openAutocompleteForRow(uid: number) {
		if (enabledPrPlugins.length === 0) return;
		const pluginId =
			selectedAutocompletePluginId &&
			enabledPrPlugins.some((p) => p.id === selectedAutocompletePluginId)
				? selectedAutocompletePluginId
				: (enabledPrPlugins.find((p) => p.is_default)?.id ?? enabledPrPlugins[0].id);
		selectedAutocompletePluginId = pluginId;
		if (activeAutocompleteUid !== uid) {
			activeAutocompleteUid = uid;
			autocompleteQuery = '';
			clearAutocompleteResults();
			void fetchRemoteReposNow(pluginId, '');
		}
	}

	function handleAutocompleteQueryInput(val: string) {
		autocompleteQuery = val;
		// P1/P2: Immediately cancel in-flight work AND clear stale candidates so an older profile's
		// list can NEVER remain selectable during the 250ms debounce window!
		cancelAutocompleteInFlight();
		clearAutocompleteResults();
		if (!selectedAutocompletePluginId) return;
		autocompleteTimer = setTimeout(() => {
			void fetchRemoteReposNow(selectedAutocompletePluginId, autocompleteQuery);
		}, 250);
	}

	function handleAutocompletePluginChange(pluginId: string) {
		selectedAutocompletePluginId = pluginId;
		cancelAutocompleteInFlight();
		clearAutocompleteResults();
		void fetchRemoteReposNow(pluginId, autocompleteQuery);
	}

	function closeAutocomplete() {
		activeAutocompleteUid = null;
		cancelAutocompleteInFlight();
		clearAutocompleteResults();
	}

	function pickAutocompleteCandidate(row: CreateRepoRowDraft, cand: RemoteRepoCandidate) {
		// P1: Refuse selection unless results were explicitly produced by the active plugin profile!
		if (
			!autocompleteResultsPluginId ||
			autocompleteResultsPluginId !== selectedAutocompletePluginId
		) {
			return;
		}
		const updated = applyAutocompleteSelection(row, cand, {
			selectedPluginId: autocompleteResultsPluginId,
			preferredProto: preferredRemoteProto,
			projectName: nameDraft,
			projectSlug: slugDraft,
			projectSlugTouched: slugTouched,
			projectPrPluginId: prPluginIdDraft
		});
		nameDraft = updated.projectName;
		slugDraft = updated.projectSlug;
		prPluginIdDraft = updated.projectPrPluginId;
		closeAutocomplete();
	}

	async function handleSubmit(ev: SubmitEvent) {
		ev.preventDefault();
		if (saving) return;
		formError = null;
		const built = buildCreateProjectRequest({
			name: nameDraft,
			slug: slugDraft,
			workflow_id: workflowIdDraft,
			default_harness_id: defaultHarnessDraft,
			pr_plugin_id: prPluginIdDraft,
			memory_root: memoryRootDraft,
			memory_templates: memoryTemplates,
			trust_project_pi: trustProjectPiDraft,
			strict_arch_blocking: strictArchDraft,
			repositories: repoRows
		});
		if (!built.ok) {
			formError = built.error;
			return;
		}

		saving = true;
		try {
			const res = await missionStore.createProject(built.payload);
			if (!res.ok || !res.project) {
				formError = res.error ?? 'Failed to create project.';
				return;
			}
			onCreated?.(res.project);
			onClose();
		} finally {
			saving = false;
		}
	}

	function handleCancel(ev: Event) {
		ev.preventDefault();
		if (!saving) onClose();
	}

	function handleBackdropClick(ev: MouseEvent) {
		if (ev.target === dialogEl && !saving) onClose();
	}
</script>

<dialog
	bind:this={dialogEl}
	oncancel={handleCancel}
	onclose={() => {
		if (open) onClose();
	}}
	onclick={handleBackdropClick}
	aria-label="Register New Project"
	class="m-auto w-[95vw] max-w-3xl max-h-[90vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-xs text-ctp-text shadow-2xl backdrop:bg-ctp-crust/80 backdrop:backdrop-blur-xs overflow-hidden"
>
	{#if open}
		<form onsubmit={(ev) => void handleSubmit(ev)} class="flex flex-col max-h-[90vh]">
			<header
				class="shrink-0 px-5 py-3.5 border-b border-ctp-surface0 bg-ctp-base/75 flex items-center justify-between gap-2"
			>
				<div>
					<h3 class="text-sm font-semibold text-ctp-text">New Project</h3>
					<p class="text-[11px] text-ctp-subtext0">
						Attach 1..N repositories via local Git checkout path or zero-checkout remote Git URL
						(managed bare mirror).
					</p>
				</div>
				<button
					type="button"
					disabled={saving}
					onclick={onClose}
					class="rounded border border-ctp-surface1 px-2 py-1 text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</header>

			<div class="flex-1 overflow-y-auto p-5 space-y-4">
				{#if formError}
					<div class="rounded-lg border border-ctp-red/50 bg-ctp-red/12 px-3 py-2 text-xs text-ctp-status-red">
						{formError}
					</div>
				{/if}

				<fieldset disabled={saving} class="space-y-4 disabled:opacity-70">
					<!-- Project Identity & Routing -->
					<div class="grid sm:grid-cols-2 gap-3">
						<label class="space-y-1 block">
							<span class="font-medium text-ctp-subtext1">Project Display Name *</span>
							<input
								type="text"
								required
								bind:value={nameDraft}
								oninput={handleNameInput}
								placeholder="e.g. My Project"
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text"
							/>
						</label>
						<label class="space-y-1 block">
							<span class="font-medium text-ctp-subtext1">Project Slug *</span>
							<input
								type="text"
								required
								bind:value={slugDraft}
								oninput={() => (slugTouched = true)}
								placeholder="e.g. my-project"
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
							/>
						</label>
					</div>

					<div class="grid sm:grid-cols-3 gap-3">
						<label class="space-y-1 block">
							<span class="font-medium text-ctp-subtext1">Default Workflow</span>
							<select
								bind:value={workflowIdDraft}
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
							>
								{#each workflows as wf (wf.id)}
									<option value={wf.id}>{wf.id}</option>
								{/each}
								<option value="default-sdlc-v1">default-sdlc-v1 (legacy)</option>
							</select>
						</label>
						<label class="space-y-1 block">
							<span class="font-medium text-ctp-subtext1">Default Harness</span>
							<select
								bind:value={defaultHarnessDraft}
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
							>
								<option value="">Inherit Factory Default ({globalDefaultHarness})</option>
								{#each harnessProfiles as hp (hp.id)}
									<option value={hp.id} disabled={!isWorkflowExecutableHarness(hp)}>
										{hp.name} ({hp.id}){isWorkflowExecutableHarness(hp) ? '' : ' — Rex test only'}
									</option>
								{/each}
							</select>
						</label>
						<label class="space-y-1 block">
							<span class="font-medium text-ctp-subtext1">Default PR Plugin</span>
							<select
								bind:value={prPluginIdDraft}
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
							>
								<option value="">Auto-match (`match_repos` → default)</option>
								{#each prPluginProfiles as prof (prof.id)}
									<option value={prof.id}>
										{prof.name} ({prof.id}){prof.enabled ? '' : ' — disabled'}{prof.is_default ? ' [default]' : ''}
									</option>
								{/each}
							</select>
						</label>
					</div>

					<!-- Repositories -->
					<div class="space-y-2.5 pt-2 border-t border-ctp-surface0">
						<div class="flex flex-wrap items-center justify-between gap-2">
							<div>
								<h4 class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext1">
									Repositories ({repoRows.length}) *
								</h4>
								<p class="text-[11px] text-ctp-overlay1">
									Choose a local checkout path or a credential-free Git URL (auto-cloned as a managed bare mirror on Run start).
								</p>
							</div>
							<div class="flex items-center gap-1.5">
								<button
									type="button"
									onclick={() => addRepoRow('local')}
									class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-text cursor-pointer"
								>
									+ Local Repo
								</button>
								<button
									type="button"
									onclick={() => addRepoRow('git_url')}
									class="rounded border border-ctp-lavender/50 bg-ctp-lavender/12 hover:bg-ctp-lavender/20 px-2 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
								>
									+ Git URL Repo
								</button>
							</div>
						</div>

						<div class="space-y-3">
							{#each repoRows as row, idx (row.uid)}
								<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3.5 space-y-3">
									<div class="flex flex-wrap items-center justify-between gap-2">
										<div class="inline-flex rounded-md border border-ctp-surface1 bg-ctp-mantle p-0.5 text-[11px]">
											<button
												type="button"
												onclick={() => {
													row.mode = 'local';
													if (activeAutocompleteUid === row.uid) closeAutocomplete();
												}}
												class="rounded px-2.5 py-1 font-medium cursor-pointer transition {row.mode === 'local'
													? 'bg-ctp-lavender/20 text-ctp-lavender'
													: 'text-ctp-subtext0 hover:text-ctp-text'}"
											>
												Local Path
											</button>
											<button
												type="button"
												onclick={() => (row.mode = 'git_url')}
												class="rounded px-2.5 py-1 font-medium cursor-pointer transition {row.mode === 'git_url'
													? 'bg-ctp-lavender/20 text-ctp-lavender'
													: 'text-ctp-subtext0 hover:text-ctp-text'}"
											>
												Git URL (Zero Checkout)
											</button>
										</div>

										<div class="flex items-center gap-2">
											<span class="font-mono text-[10px] text-ctp-overlay1">Repo #{idx + 1}</span>
											{#if repoRows.length > 1}
												<button
													type="button"
													onclick={() => removeRepoRow(row.uid)}
													class="rounded border border-ctp-red/40 px-1.5 py-0.5 text-[10px] text-ctp-red hover:bg-ctp-red/12 cursor-pointer"
												>
													Remove
												</button>
											{/if}
										</div>
									</div>

									{#if row.mode === 'local'}
										<label class="space-y-1 block">
											<span class="text-[11px] font-medium text-ctp-subtext1">
												Local Git Checkout Path (absolute) *
											</span>
											<input
												type="text"
												required
												value={row.local_path}
												oninput={(e) => updateRepoLocalPath(row, e.currentTarget.value)}
												placeholder="/path/to/repo"
												class="w-full rounded-md border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 font-mono text-xs text-ctp-text"
											/>
										</label>
									{:else}
										<div class="space-y-2">
											{#if enabledPrPlugins.length > 0}
												<div class="rounded-md border border-ctp-lavender/35 bg-ctp-lavender/6 p-2.5 space-y-2">
													<div class="flex flex-wrap items-center justify-between gap-2">
														<span class="text-[11px] font-medium text-ctp-lavender">
															Autocomplete from Plugin
														</span>
														<div class="flex flex-wrap items-center gap-1.5">
															{#if enabledPrPlugins.length > 1}
																<select
																	value={selectedAutocompletePluginId}
																	onchange={(e) => handleAutocompletePluginChange(e.currentTarget.value)}
																	class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 font-mono text-[10.5px] text-ctp-text"
																>
																	{#each enabledPrPlugins as p (p.id)}
																		<option value={p.id}>{p.name} ({p.id})</option>
																	{/each}
																</select>
															{:else}
																<span class="font-mono text-[10px] text-ctp-subtext0">
																	via {enabledPrPlugins[0].name}
																</span>
															{/if}
															<div class="inline-flex rounded border border-ctp-surface1 bg-ctp-base p-0.5 text-[10px] font-mono">
																<button
																	type="button"
																	onclick={() => (preferredRemoteProto = 'ssh')}
																	class="rounded px-1.5 py-0.5 cursor-pointer {preferredRemoteProto === 'ssh'
																		? 'bg-ctp-lavender/20 text-ctp-lavender'
																		: 'text-ctp-subtext0'}"
																>
																	SSH
																</button>
																<button
																	type="button"
																	onclick={() => (preferredRemoteProto = 'https')}
																	class="rounded px-1.5 py-0.5 cursor-pointer {preferredRemoteProto === 'https'
																		? 'bg-ctp-lavender/20 text-ctp-lavender'
																		: 'text-ctp-subtext0'}"
																>
																	HTTPS
																</button>
															</div>
															<button
																type="button"
																onclick={() =>
																	activeAutocompleteUid === row.uid
																		? closeAutocomplete()
																		: openAutocompleteForRow(row.uid)}
																class="rounded border border-ctp-lavender/50 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-[10.5px] font-medium text-ctp-lavender cursor-pointer"
															>
																{activeAutocompleteUid === row.uid ? 'Hide List' : 'Browse Repos…'}
															</button>
														</div>
													</div>

													{#if activeAutocompleteUid === row.uid}
														<div class="space-y-1.5">
															<input
																type="search"
																value={autocompleteQuery}
																oninput={(e) => handleAutocompleteQueryInput(e.currentTarget.value)}
																placeholder="Filter or search repositories (e.g. my-repo)…"
																class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text"
															/>
															{#if autocompleteLoading}
																<div class="text-[11px] text-ctp-subtext0 px-1 py-1">
																	Searching repositories via {selectedAutocompletePluginId}…
																</div>
															{:else if autocompleteError}
																<div class="text-[11px] text-ctp-status-yellow px-1 py-1">
																	{autocompleteError}
																</div>
															{:else if !autocompleteSupported}
																<div class="text-[11px] text-ctp-overlay1 px-1 py-1">
																	This plugin does not implement repo autocomplete — enter any Git URL manually below.
																</div>
															{:else if autocompleteResults.length === 0}
																<div class="text-[11px] text-ctp-overlay1 px-1 py-1">
																	No matching repositories found. You can still enter any Git URL manually below.
																</div>
															{:else}
																<div class="max-h-44 overflow-y-auto divide-y divide-ctp-surface0 rounded border border-ctp-surface1 bg-ctp-mantle">
																	{#each autocompleteResults as cand (cand.full_name)}
																		<button
																			type="button"
																			onclick={() => pickAutocompleteCandidate(row, cand)}
																			class="w-full text-left px-2.5 py-2 hover:bg-ctp-surface0/70 transition cursor-pointer space-y-0.5"
																		>
																			<div class="flex items-center justify-between gap-2">
																				<span class="font-mono text-[11.5px] font-semibold text-ctp-text truncate">
																					{cand.full_name}
																				</span>
																				<div class="flex items-center gap-1.5 shrink-0 font-mono text-[10px]">
																					<span class="text-ctp-lavender">{cand.default_branch}</span>
																					<span class="rounded border border-ctp-surface1 px-1 py-0.2 text-ctp-overlay1">
																						{cand.private ? 'private' : 'public'}
																					</span>
																				</div>
																			</div>
																			{#if cand.description}
																				<div class="text-[10.5px] text-ctp-subtext0 truncate">
																					{cand.description}
																				</div>
																			{/if}
																		</button>
																	{/each}
																</div>
															{/if}
														</div>
													{/if}
												</div>
											{/if}

											<label class="space-y-1 block">
												<span class="text-[11px] font-medium text-ctp-subtext1">
													Credential-Free Git URL *
												</span>
												<input
													type="text"
													required
													value={row.git_url}
													oninput={(e) => updateRepoGitUrl(row, e.currentTarget.value)}
													placeholder="git@git.example.org:org/my-repo.git"
													class="w-full rounded-md border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 font-mono text-xs text-ctp-text"
												/>
											</label>
										</div>
									{/if}

									<div class="grid sm:grid-cols-3 gap-2.5">
										<label class="space-y-1 block">
											<span class="text-[11px] text-ctp-subtext1">Repo Slug *</span>
											<input
												type="text"
												required
												bind:value={row.slug}
												oninput={() => (row.slugTouched = true)}
												placeholder="my-repo"
												class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-xs text-ctp-text"
											/>
										</label>
										<label class="space-y-1 block">
											<span class="text-[11px] text-ctp-subtext1">Default Branch *</span>
											<input
												type="text"
												required
												bind:value={row.default_branch}
												placeholder="main"
												class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-xs text-ctp-text"
											/>
										</label>
										<label class="space-y-1 block">
											<span class="text-[11px] text-ctp-subtext1">Architecture Role</span>
											<input
												type="text"
												bind:value={row.arch_role}
												placeholder="Defaults to workspace"
												class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-xs text-ctp-text"
											/>
										</label>
									</div>

									<details class="text-[11px]">
										<summary class="cursor-pointer text-ctp-overlay1 hover:text-ctp-subtext1">
											Optional repo overrides (delivery mode, PR plugin, in-repo memory paths)
										</summary>
										<div class="mt-2 grid sm:grid-cols-2 gap-2.5">
											<label class="space-y-1 block">
												<span class="text-ctp-subtext1">Delivery Mode</span>
												<select
													bind:value={row.delivery_mode}
													class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 text-xs text-ctp-text"
												>
													<option value="auto">Auto (detect remote + PR plugin)</option>
													<option value="remote_pr">Remote PR</option>
													<option value="local_merge">Local Merge</option>
													<option value="local_branch">Local Branch</option>
												</select>
											</label>
											<label class="space-y-1 block">
												<span class="text-ctp-subtext1">Repo PR Plugin Override</span>
												<select
													bind:value={row.pr_plugin_id}
													onchange={() => (row.prPluginTouched = true)}
													class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-xs text-ctp-text"
												>
													<option value="">Inherit Project / Auto-match</option>
													{#each prPluginProfiles as prof (prof.id)}
														<option value={prof.id}>{prof.name} ({prof.id})</option>
													{/each}
												</select>
											</label>
											<label class="space-y-1 block sm:col-span-2">
												<span class="text-ctp-subtext1">In-Repo Memory Paths (one per line)</span>
												<textarea
													rows="2"
													bind:value={row.in_repo_memory_text}
													placeholder={"AGENTS.md\ndocs/architecture.md"}
													class="w-full rounded border border-ctp-surface1 bg-ctp-mantle p-1.5 font-mono text-[11px]"
												></textarea>
											</label>
										</div>
									</details>
								</div>
							{/each}
						</div>
					</div>

					<ProjectTemplateChecklist docs={missionStore.snapshot.memory_docs}
						selected={memoryTemplates} onchange={(next) => (memoryTemplates = next)} />

					<!-- Optional Advanced Governance -->
					<details class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 text-xs">
						<summary class="cursor-pointer font-medium text-ctp-subtext1">
							Advanced Project Policies &amp; Custom Memory Root (optional)
						</summary>
						<div class="mt-3 space-y-2.5">
							<label class="flex items-start gap-2 cursor-pointer">
								<input
									type="checkbox"
									bind:checked={trustProjectPiDraft}
									class="mt-0.5 accent-ctp-lavender"
								/>
								<span>
									Trust project <code class="font-mono">.pi</code> config (<code class="font-mono">--approve</code>)
								</span>
							</label>
							<label class="flex items-start gap-2 cursor-pointer">
								<input
									type="checkbox"
									bind:checked={strictArchDraft}
									class="mt-0.5 accent-ctp-lavender"
								/>
								<span>Strict cross-architecture blocking</span>
							</label>
							<label class="space-y-1 block pt-1">
								<span class="text-[11px] text-ctp-subtext1">Custom Memory Root (leave blank for default)</span>
								<input
									type="text"
									bind:value={memoryRootDraft}
									placeholder="Defaults to <work_root>/memory"
									class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 font-mono text-[11px]"
								/>
							</label>
						</div>
					</details>
				</fieldset>
			</div>

			<footer
				class="shrink-0 px-5 py-3 border-t border-ctp-surface0 bg-ctp-base/75 flex items-center justify-end gap-2"
			>
				<button
					type="button"
					disabled={saving}
					onclick={onClose}
					class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1.5 text-xs text-ctp-subtext1 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={saving}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-4 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					{saving ? 'Creating…' : 'Create Project'}
				</button>
			</footer>
		</form>
	{/if}
</dialog>
