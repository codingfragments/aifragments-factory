<script lang="ts">
	import type {
		PluginEnvEntryPatch,
		PluginKind,
		PluginProfileSummary,
		UpsertPluginProfileRequest
	} from '$lib/generated';
	import { parsePluginTimeoutMs } from '$lib/plugins';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		open: boolean;
		editing: PluginProfileSummary | null;
		onClose: () => void;
		onSaving?: (pluginId: string) => void;
		onSaved?: (profile: PluginProfileSummary) => void;
	}

	interface EnvRowDraft {
		uid: number;
		key: string;
		value: string;
		keepExisting: boolean;
		existingDisplay: string | null;
	}

	let { open, editing, onClose, onSaving, onSaved }: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();
	let nextRowUid = 1;

	let idDraft = $state('');
	let nameDraft = $state('');
	let kindDraft = $state<PluginKind>('pr_sensor');
	let programDraft = $state('node');
	let argsText = $state('');
	let originalArgs = $state<string[]>([]);
	let argsTouched = $state(false);
	let matchReposText = $state('');
	let timeoutMsDraft = $state<number | null>(null);
	let enabledDraft = $state(true);
	let defaultDraft = $state(false);
	let envRows = $state<EnvRowDraft[]>([]);
	let saving = $state(false);
	let formError = $state<string | null>(null);

	function makeEnvRow(
		key = '',
		value = '',
		keepExisting = false,
		existingDisplay: string | null = null
	): EnvRowDraft {
		nextRowUid += 1;
		return { uid: nextRowUid, key, value, keepExisting, existingDisplay };
	}

	function resetFormFromTarget(target: PluginProfileSummary | null) {
		formError = null;
		saving = false;
		if (target) {
			idDraft = target.id;
			nameDraft = target.name;
			kindDraft = target.kind;
			programDraft = target.program || 'node';
			originalArgs = [...(target.args ?? [])];
			argsText = originalArgs.join('\n');
			argsTouched = false;
			matchReposText = (target.match_repos ?? []).join('\n');
			timeoutMsDraft = target.timeout_ms ?? null;
			enabledDraft = target.enabled;
			// Initialize strictly from `configured_default` (never effective sole-enabled fallback — P1 #9)!
			defaultDraft = target.configured_default;
			envRows = (target.env_keys ?? []).map((ek) =>
				makeEnvRow(ek.key, '', true, ek.display)
			);
		} else {
			applyPreset('github-pr');
		}
	}

	function applyPreset(preset: 'github-pr' | 'github-issues' | 'linear' | 'custom') {
		formError = null;
		originalArgs = [];
		argsTouched = true;
		if (preset === 'github-pr') {
			idDraft = 'github-personal';
			nameDraft = 'GitHub PR Sensor (Personal)';
			kindDraft = 'pr_sensor';
			programDraft = 'node';
			argsText = 'plugins/factory-plugin-github/factory-plugin-github.mjs';
			matchReposText = 'github.com/<owner>/*';
			timeoutMsDraft = 30000;
			enabledDraft = true;
			defaultDraft = false;
			envRows = [makeEnvRow('GH_TOKEN', '!gh auth token --user <handle>')];
		} else if (preset === 'github-issues') {
			idDraft = 'github-issues';
			nameDraft = 'GitHub Issues Tracker';
			kindDraft = 'tracker';
			programDraft = 'node';
			argsText = 'plugins/factory-plugin-github/factory-plugin-github.mjs';
			matchReposText = '';
			timeoutMsDraft = 30000;
			enabledDraft = true;
			defaultDraft = false;
			envRows = [makeEnvRow('GH_TOKEN', '!gh auth token --user <handle>')];
		} else if (preset === 'linear') {
			idDraft = 'linear-main';
			nameDraft = 'Linear Issue Tracker';
			kindDraft = 'tracker';
			programDraft = 'node';
			argsText = 'plugins/factory-plugin-linear/factory-plugin-linear.mjs';
			matchReposText = '';
			timeoutMsDraft = 30000;
			enabledDraft = true;
			defaultDraft = false;
			envRows = [makeEnvRow('LINEAR_API_KEY', 'env:LINEAR_API_KEY')];
		} else {
			idDraft = '';
			nameDraft = '';
			kindDraft = 'tracker';
			programDraft = 'node';
			argsText = '';
			matchReposText = '';
			timeoutMsDraft = null;
			enabledDraft = true;
			defaultDraft = false;
			envRows = [];
		}
	}

	let lastInitKey = $state<string | null>(null);
	$effect(() => {
		const el = dialogEl;
		if (!el) return;
		if (open) {
			const key = `open:${editing?.id ?? 'new'}`;
			if (lastInitKey !== key) {
				lastInitKey = key;
				resetFormFromTarget(editing);
			}
			if (!el.open) {
				el.showModal();
			}
		} else {
			lastInitKey = null;
			if (el.open) {
				el.close();
			}
		}
	});

	function handleCancel(ev: Event) {
		ev.preventDefault();
		if (!saving) onClose();
	}

	function handleBackdropClick(ev: MouseEvent) {
		if (ev.target === dialogEl && !saving) {
			onClose();
		}
	}

	function classifyDraftValue(v: string): '!command' | 'env:VAR' | 'literal' {
		if (v.startsWith('!')) return '!command';
		if (v.startsWith('env:')) return 'env:VAR';
		return 'literal';
	}

	function addEnvRow() {
		envRows = [...envRows, makeEnvRow('', '')];
	}

	function removeEnvRow(uid: number) {
		envRows = envRows.filter((r) => r.uid !== uid);
	}

	function switchRowToReplace(uid: number) {
		envRows = envRows.map((r) => (r.uid === uid ? { ...r, keepExisting: false, value: '' } : r));
	}

	async function handleSubmit(ev: SubmitEvent) {
		ev.preventDefault();
		if (saving) return;
		formError = null;

		const id = idDraft.trim();
		const program = programDraft.trim();
		if (!id) {
			formError = 'Profile ID is required (ASCII letters, digits, hyphens, or underscores).';
			return;
		}
		if (!program) {
			formError = 'Program executable is required (e.g. `node`, `python3`, or an absolute path).';
			return;
		}

		const parsedTimeout = parsePluginTimeoutMs(timeoutMsDraft);
		if (!parsedTimeout.ok) {
			formError = parsedTimeout.error;
			return;
		}
		const timeout_ms = parsedTimeout.value;

		const envPatches: PluginEnvEntryPatch[] = [];
		const seenKeys = new Set<string>();
		for (const row of envRows) {
			const key = row.key.trim();
			if (!key) continue;
			if (seenKeys.has(key)) {
				formError = `Duplicate environment variable key \`${key}\`.`;
				return;
			}
			seenKeys.add(key);
			if (row.keepExisting) {
				envPatches.push({ key, value: null, keep_existing: true });
			} else {
				if (!row.value) {
					formError = `Provide a value for \`${key}\` (e.g. \`!gh auth token --user ...\`, \`env:VAR\`, or literal), or remove the row.`;
					return;
				}
				envPatches.push({ key, value: row.value, keep_existing: false });
			}
		}

		const payload: UpsertPluginProfileRequest = {
			id,
			name: nameDraft.trim() ? nameDraft.trim() : null,
			kind: kindDraft,
			program,
			args:
				editing && !argsTouched
					? [...originalArgs]
					: argsText
							.split('\n')
							.map((l) => l.trim())
							.filter(Boolean),
			enabled: enabledDraft,
			default: defaultDraft,
			match_repos: matchReposText
				.split('\n')
				.map((l) => l.trim())
				.filter(Boolean),
			env: envPatches,
			timeout_ms
		};

		saving = true;
		// Invalidate any in-flight health test BEFORE awaiting save + refreshState (Phase D6 P2)!
		onSaving?.(id);
		try {
			const res = await missionStore.savePluginProfile(Boolean(editing), payload);
			if (!res.ok) {
				formError = res.error ?? 'Failed to save plugin profile.';
				return;
			}
			if (res.profile) {
				onSaved?.(res.profile);
			}
			onClose();
		} finally {
			saving = false;
		}
	}
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog
	bind:this={dialogEl}
	oncancel={handleCancel}
	onclick={handleBackdropClick}
	aria-label={editing ? `Edit Plugin Profile ${editing.id}` : 'Create Declarative Plugin Profile'}
	class="m-auto w-[94vw] max-w-2xl max-h-[90vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-xs text-ctp-text shadow-2xl backdrop:bg-ctp-crust/80 backdrop:backdrop-blur-xs overflow-hidden"
>
	{#if open}
		<form onsubmit={(ev) => void handleSubmit(ev)} class="flex flex-col max-h-[90vh]">
			<header class="shrink-0 px-5 py-3.5 border-b border-ctp-surface0 bg-ctp-base/75 flex items-center justify-between gap-2">
				<div>
					<h3 class="text-sm font-semibold text-ctp-text">
						{editing ? `Edit Plugin Profile — ${editing.id}` : 'New Declarative Plugin Profile'}
					</h3>
					<p class="text-[11px] font-mono text-ctp-subtext0">
						{#if editing}
							Stored strictly on disk in ~/.aifragments-factory/plugins/ (mode 0600, existing file updated in place — never SQLite)
						{:else}
							Stored strictly on disk in ~/.aifragments-factory/plugins/{idDraft.trim() || '<id>'}.yaml (mode 0600, never SQLite)
						{/if}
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
				{#if !editing}
					<div class="space-y-1.5">
						<div class="text-[10.5px] font-semibold uppercase tracking-wider text-ctp-overlay1">
							Quick-Start Template
						</div>
						<div class="flex flex-wrap gap-1.5">
							<button
								type="button"
								onclick={() => applyPreset('github-pr')}
								class="rounded-md border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2.5 py-1 font-mono text-[10.5px] text-ctp-lavender cursor-pointer"
							>
								GitHub PR Sensor (gh)
							</button>
							<button
								type="button"
								onclick={() => applyPreset('github-issues')}
								class="rounded-md border border-ctp-blue/45 bg-ctp-blue/12 hover:bg-ctp-blue/22 px-2.5 py-1 font-mono text-[10.5px] text-ctp-blue cursor-pointer"
							>
								GitHub Issues Tracker
							</button>
							<button
								type="button"
								onclick={() => applyPreset('linear')}
								class="rounded-md border border-ctp-teal/45 bg-ctp-teal/12 hover:bg-ctp-teal/22 px-2.5 py-1 font-mono text-[10.5px] text-ctp-teal cursor-pointer"
							>
								Linear Tracker
							</button>
							<button
								type="button"
								onclick={() => applyPreset('custom')}
								class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 font-mono text-[10.5px] text-ctp-subtext1 cursor-pointer"
							>
								Custom (Jira / GitLab / …)
							</button>
						</div>
					</div>
				{/if}

				{#if formError}
					<div
						role="alert"
						class="rounded-lg border border-ctp-red/50 bg-ctp-red/12 px-3 py-2 text-xs text-ctp-status-red"
					>
						{formError}
					</div>
				{/if}

				<fieldset disabled={saving} class="space-y-4 disabled:opacity-65">
					<div class="grid sm:grid-cols-3 gap-3">
						<label class="space-y-1 block">
							<span class="text-[11px] font-medium text-ctp-subtext1">Profile ID</span>
							<input
								type="text"
								required
								disabled={Boolean(editing)}
								bind:value={idDraft}
								placeholder="github-work"
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text disabled:opacity-60"
							/>
						</label>

						<label class="space-y-1 block">
							<span class="text-[11px] font-medium text-ctp-subtext1">Display Name</span>
							<input
								type="text"
								bind:value={nameDraft}
								placeholder="GitHub Work EMU"
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text"
							/>
						</label>

						<label class="space-y-1 block">
							<span class="text-[11px] font-medium text-ctp-subtext1">Plugin Kind</span>
							<select
								bind:value={kindDraft}
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
							>
								<option value="pr_sensor">pr_sensor (PR polling / merge / replies)</option>
								<option value="tracker">tracker (Linear / GitHub Issues / Jira intake)</option>
							</select>
						</label>
					</div>

					<div class="grid sm:grid-cols-3 gap-3">
						<label class="space-y-1 block sm:col-span-2">
							<span class="text-[11px] font-medium text-ctp-subtext1">Executable (`program`)</span>
							<input
								type="text"
								required
								bind:value={programDraft}
								placeholder="node"
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
							/>
						</label>

						<label class="space-y-1 block">
							<span class="text-[11px] font-medium text-ctp-subtext1">Timeout (ms, optional)</span>
							<input
								type="number"
								min="1000"
								max="120000"
								bind:value={timeoutMsDraft}
								placeholder="30000"
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
							/>
						</label>
					</div>

					<label class="space-y-1 block">
						<span class="text-[11px] font-medium text-ctp-subtext1">
							Arguments (`args`, one per line — never put secrets here!)
						</span>
						<textarea
							rows="2"
							bind:value={argsText}
							oninput={() => (argsTouched = true)}
							placeholder="/path/to/plugins/factory-plugin-github/factory-plugin-github.mjs"
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] text-ctp-text resize-y"
						></textarea>
					</label>

					{#if kindDraft === 'pr_sensor'}
						<label class="space-y-1 block">
							<span class="text-[11px] font-medium text-ctp-subtext1">
								Auto-Match Repositories (`match_repos`, one glob per line)
							</span>
							<textarea
								rows="2"
								bind:value={matchReposText}
								placeholder={"github.com/codingfragments/*\ncodingfragments/*"}
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] text-ctp-text resize-y"
							></textarea>
							<p class="text-[10.5px] text-ctp-overlay1">
								Matched automatically against each repo's remote URL &amp; slug when no Repository or Project override is set.
							</p>
						</label>
					{/if}

					<div class="flex flex-wrap items-center gap-5 rounded-lg border border-ctp-surface0 bg-ctp-base px-3.5 py-2.5">
						<label class="inline-flex items-center gap-2 cursor-pointer">
							<input type="checkbox" bind:checked={enabledDraft} class="accent-ctp-green cursor-pointer" />
							<span class="font-medium text-ctp-text">Enabled</span>
						</label>
						<label class="inline-flex items-center gap-2 cursor-pointer">
							<input type="checkbox" bind:checked={defaultDraft} class="accent-ctp-teal cursor-pointer" />
							<span class="font-medium text-ctp-text">Global Default for `{kindDraft}`</span>
						</label>
					</div>

					<!-- Secret-Safe Environment Variables Editor -->
					<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3.5 space-y-2.5">
						<div class="flex flex-wrap items-center justify-between gap-2">
							<div>
								<div class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext1">
									Environment Variables &amp; Secret Resolvers
								</div>
								<p class="text-[10.5px] text-ctp-overlay1">
									Use <code class="font-mono text-ctp-lavender">!command</code> (e.g.
									<code class="font-mono text-ctp-text">!gh auth token --user leika</code>),
									<code class="font-mono text-ctp-blue">env:VAR</code>, or a literal. Injected strictly into child process env.
								</p>
							</div>
							<button
								type="button"
								onclick={addEnvRow}
								class="rounded border border-ctp-lavender/50 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2 py-0.5 font-mono text-[10.5px] text-ctp-lavender cursor-pointer"
							>
								+ Add Env Var
							</button>
						</div>

						{#if envRows.length === 0}
							<p class="text-[11px] text-ctp-overlay1 italic">
								No custom environment overrides — plugin inherits coordinator environment.
							</p>
						{:else}
							<div class="space-y-2">
								{#each envRows as row (row.uid)}
									<div class="flex flex-wrap sm:flex-nowrap items-center gap-2">
										<input
											type="text"
											disabled={row.keepExisting}
											bind:value={row.key}
											placeholder="GH_TOKEN"
											aria-label="Environment variable name"
											class="w-36 shrink-0 rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-[11px] text-ctp-text disabled:opacity-65"
										/>
										{#if row.keepExisting}
											<div class="flex-1 min-w-0 flex items-center justify-between gap-2 rounded border border-ctp-surface1 bg-ctp-mantle/80 px-2.5 py-1 font-mono text-[11px] text-ctp-subtext0">
												<span class="truncate">Kept on disk ({row.existingDisplay ?? 'redacted'})</span>
												<button
													type="button"
													onclick={() => switchRowToReplace(row.uid)}
													class="shrink-0 text-[10px] text-ctp-lavender hover:underline cursor-pointer"
												>
													Replace
												</button>
											</div>
										{:else}
											{@const vKind = classifyDraftValue(row.value)}
											<div class="flex-1 min-w-0 flex items-center gap-1.5">
												<input
													type="text"
													bind:value={row.value}
													placeholder="!gh auth token --user leika"
													aria-label="Environment variable value or !command resolver"
													class="flex-1 min-w-0 rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1 font-mono text-[11px] text-ctp-text"
												/>
												<span
													class="shrink-0 rounded px-1.5 py-0.5 font-mono text-[9.5px] {vKind === '!command'
														? 'bg-ctp-lavender/18 text-ctp-lavender'
														: vKind === 'env:VAR'
															? 'bg-ctp-blue/18 text-ctp-blue'
															: 'bg-ctp-surface0 text-ctp-subtext0'}"
												>
													{vKind}
												</span>
											</div>
										{/if}
										<button
											type="button"
											onclick={() => removeEnvRow(row.uid)}
											aria-label="Remove env row {row.key}"
											class="shrink-0 rounded border border-ctp-red/40 bg-ctp-red/10 hover:bg-ctp-red/20 px-2 py-1 text-[10.5px] text-ctp-status-red cursor-pointer"
										>
											✕
										</button>
									</div>
								{/each}
							</div>
						{/if}
					</div>
				</fieldset>
			</div>

			<footer class="shrink-0 px-5 py-3 border-t border-ctp-surface0 bg-ctp-base/75 flex items-center justify-end gap-2">
				<button
					type="button"
					disabled={saving}
					onclick={onClose}
					class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={saving}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
				>
					{saving ? 'Saving & Reloading…' : editing ? 'Save Changes' : 'Create Plugin Profile'}
				</button>
			</footer>
		</form>
	{/if}
</dialog>
