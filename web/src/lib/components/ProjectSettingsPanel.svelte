<script lang="ts">
	import type { Project, Repository } from '$lib/generated';
	import { isWorkflowExecutableHarness } from '$lib/harnesses';
	import { missionStore } from '$lib/store.svelte';

	const projects = $derived(missionStore.snapshot.projects ?? []);
	const repositories = $derived(missionStore.snapshot.repositories ?? []);
	const harnessProfiles = $derived(missionStore.snapshot.harness_profiles ?? []);
	const globalDefaultHarness = $derived(missionStore.snapshot.default_harness_id || 'pi-plain');
	const workflows = $derived(missionStore.workflows ?? []);

	let selectedProjectId = $state<string>('');
	let nameDraft = $state('');
	let workflowIdDraft = $state('feature-sdlc-v2');
	let defaultHarnessDraft = $state('');
	let trustPiDraft = $state(false);
	let trustWorkflowsDraft = $state(false);
	let strictArchDraft = $state(false);
	let savingProject = $state(false);
	let projectError = $state<string | null>(null);

	// Track which project snapshot was loaded into the form so SSE updates don't clobber edits unless switching projects.
	let loadedProjectKey = $state<string>('');

	const selectedProject = $derived<Project | undefined>(
		projects.find((p) => p.id === selectedProjectId) ?? projects[0]
	);
	const projectRepos = $derived(
		selectedProject ? repositories.filter((r) => r.project_id === selectedProject.id) : []
	);

	function loadDraftFromProject(p: Project) {
		nameDraft = p.name;
		workflowIdDraft = p.workflow_id;
		defaultHarnessDraft = p.default_harness_id ?? '';
		trustPiDraft = p.trust_project_pi;
		trustWorkflowsDraft = p.trust_project_workflows;
		strictArchDraft = p.strict_arch_blocking;
		projectError = null;
		loadedProjectKey = `${p.id}:${p.name}:${p.workflow_id}:${p.default_harness_id ?? ''}:${p.trust_project_pi}:${p.trust_project_workflows}:${p.strict_arch_blocking}`;
	}

	$effect(() => {
		if (projects.length > 0 && !projects.some((p) => p.id === selectedProjectId)) {
			selectedProjectId = projects[0].id;
		}
	});

	$effect(() => {
		const p = selectedProject;
		if (!p) return;
		const key = `${p.id}:${p.name}:${p.workflow_id}:${p.default_harness_id ?? ''}:${p.trust_project_pi}:${p.trust_project_workflows}:${p.strict_arch_blocking}`;
		if (key !== loadedProjectKey) {
			loadDraftFromProject(p);
		}
	});

	const hasProjectChanges = $derived(
		Boolean(
			selectedProject &&
				(nameDraft.trim() !== selectedProject.name ||
					workflowIdDraft !== selectedProject.workflow_id ||
					(defaultHarnessDraft || null) !== (selectedProject.default_harness_id ?? null) ||
					trustPiDraft !== selectedProject.trust_project_pi ||
					trustWorkflowsDraft !== selectedProject.trust_project_workflows ||
					strictArchDraft !== selectedProject.strict_arch_blocking)
		)
	);

	async function saveProjectSettings(ev: SubmitEvent) {
		ev.preventDefault();
		if (!selectedProject) return;
		projectError = null;
		if (!nameDraft.trim()) {
			projectError = 'Project display name cannot be empty.';
			return;
		}
		savingProject = true;
		try {
			const res = await missionStore.updateProjectSettings(selectedProject.id, {
				name: nameDraft.trim(),
				workflow_id: workflowIdDraft,
				default_harness_id: defaultHarnessDraft.trim() ? defaultHarnessDraft.trim() : null,
				trust_project_pi: trustPiDraft,
				trust_project_workflows: trustWorkflowsDraft,
				strict_arch_blocking: strictArchDraft
			});
			if (!res.ok) {
				projectError = res.error ?? 'Failed to save project settings.';
			}
		} finally {
			savingProject = false;
		}
	}

	// ---- Repository Settings Modal ----
	let repoDialogEl: HTMLDialogElement | undefined = $state();
	let editingRepo = $state<Repository | null>(null);
	let repoBranchDraft = $state('');
	let repoRoleDraft = $state('');
	let repoMemoryPathsText = $state('');
	let savingRepo = $state(false);
	let repoError = $state<string | null>(null);

	function openEditRepo(repo: Repository) {
		editingRepo = repo;
		repoBranchDraft = repo.default_branch;
		repoRoleDraft = repo.arch_role;
		repoMemoryPathsText = (repo.in_repo_memory_paths ?? []).join('\n');
		repoError = null;
		repoDialogEl?.showModal();
	}

	async function saveRepoSettings(ev: SubmitEvent) {
		ev.preventDefault();
		if (!selectedProject || !editingRepo) return;
		repoError = null;
		const paths = repoMemoryPathsText
			.split('\n')
			.map((l) => l.trim())
			.filter(Boolean);
		savingRepo = true;
		try {
			const res = await missionStore.updateRepositorySettings(selectedProject.id, editingRepo.id, {
				default_branch: repoBranchDraft.trim(),
				arch_role: repoRoleDraft.trim(),
				in_repo_memory_paths: paths
			});
			if (!res.ok) {
				repoError = res.error ?? 'Failed to save repository settings.';
				return;
			}
			repoDialogEl?.close();
		} finally {
			savingRepo = false;
		}
	}
</script>

<div class="space-y-4">
	{#if projects.length === 0}
		<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-6 text-xs text-ctp-subtext0">
			No projects registered yet. Register a project via <code class="font-mono">factory project add</code> or from the Board to manage its settings here.
		</div>
	{:else}
		<div class="grid gap-4 lg:grid-cols-[280px_1fr] items-start">
			<!-- Left: Registered Projects List -->
			<aside class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3 space-y-2.5">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext1">
					Registered Projects ({projects.length})
				</h2>
				<div class="space-y-1.5">
					{#each projects as p (p.id)}
						{@const active = selectedProject?.id === p.id}
						{@const rCount = repositories.filter((r) => r.project_id === p.id).length}
						<button
							type="button"
							onclick={() => (selectedProjectId = p.id)}
							class="w-full text-left rounded-lg border p-2.5 space-y-1 transition cursor-pointer {active
								? 'border-ctp-lavender bg-ctp-lavender/12'
								: 'border-ctp-surface0 bg-ctp-base hover:border-ctp-surface1'}"
						>
							<div class="flex items-center justify-between gap-1.5">
								<span class="text-xs font-semibold text-ctp-text truncate">{p.name}</span>
								<span class="shrink-0 font-mono text-[9px] text-ctp-lavender">
									{p.default_harness_id ?? `inherit (${globalDefaultHarness})`}
								</span>
							</div>
							<div class="font-mono text-[10px] text-ctp-subtext0">{p.slug} · {rCount} repo(s)</div>
							<div class="flex flex-wrap gap-1 text-[9px] font-mono text-ctp-overlay1">
								<span>{p.workflow_id}</span>
								{#if p.trust_project_pi}
									<span class="text-ctp-yellow">· --approve</span>
								{/if}
								{#if p.strict_arch_blocking}
									<span class="text-ctp-teal">· strict-arch</span>
								{/if}
							</div>
						</button>
					{/each}
				</div>
			</aside>

			<!-- Right: Selected Project Settings -->
			{#if selectedProject}
				<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-5">
					<form onsubmit={(ev) => void saveProjectSettings(ev)} class="space-y-4">
						<div class="flex flex-wrap items-start justify-between gap-2 border-b border-ctp-surface0 pb-3">
							<div>
								<h3 class="text-base font-semibold text-ctp-text">{selectedProject.name}</h3>
								<div class="font-mono text-[11px] text-ctp-overlay1">
									id={selectedProject.id} · slug={selectedProject.slug}
								</div>
							</div>
							<div class="flex items-center gap-2">
								{#if hasProjectChanges}
									<button
										type="button"
										onclick={() => loadDraftFromProject(selectedProject)}
										class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-xs text-ctp-subtext1 cursor-pointer"
									>
										Reset
									</button>
								{/if}
								<button
									type="submit"
									disabled={!missionStore.canMutate || savingProject || !hasProjectChanges}
									class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed"
								>
									{savingProject ? 'Saving…' : 'Save Project Settings'}
								</button>
							</div>
						</div>

						{#if projectError}
							<div class="rounded-lg border border-ctp-red/45 bg-ctp-red/12 p-2.5 text-xs text-ctp-red">
								{projectError}
							</div>
						{/if}

						<div class="grid gap-3 sm:grid-cols-3 text-xs">
							<label class="space-y-1 block">
								<span class="text-[11px] font-medium text-ctp-subtext1">Display Name</span>
								<input
									type="text"
									required
									bind:value={nameDraft}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text"
								/>
							</label>

							<label class="space-y-1 block">
								<span class="text-[11px] font-medium text-ctp-subtext1">Default Workflow</span>
								<select
									bind:value={workflowIdDraft}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
								>
									{#each workflows as wf (wf.id)}
										<option value={wf.id}>{wf.id}</option>
									{/each}
									{#if !workflows.some((w) => w.id === workflowIdDraft)}
										<option value={workflowIdDraft}>{workflowIdDraft}</option>
									{/if}
									<option value="default-sdlc-v1">default-sdlc-v1 (legacy)</option>
								</select>
							</label>

							<label class="space-y-1 block">
								<span class="text-[11px] font-medium text-ctp-subtext1">Default Harness</span>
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
						</div>

						<!-- Security & Governance Policy Toggles -->
						<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3.5 space-y-2.5 text-xs">
							<div class="text-[11px] font-semibold uppercase tracking-wider text-ctp-overlay1">
								Security &amp; Governance Policies
							</div>

							<label class="flex items-start gap-2.5 cursor-pointer">
								<input
									type="checkbox"
									bind:checked={trustPiDraft}
									class="mt-0.5 accent-ctp-lavender"
								/>
								<div>
									<div class="font-medium text-ctp-text">
										Trust project <code class="font-mono">.pi</code> configuration (<code class="font-mono">--approve</code>)
									</div>
									<p class="text-[11px] text-ctp-subtext0">
										Off by default (<code class="font-mono">--no-approve</code>). Enable only for trusted repositories whose in-repo Pi settings/extensions you review. Also gates <code class="font-mono">--approve</code> in Harness Test.
									</p>
								</div>
							</label>

							<label class="flex items-start gap-2.5 cursor-pointer">
								<input
									type="checkbox"
									bind:checked={trustWorkflowsDraft}
									class="mt-0.5 accent-ctp-lavender"
								/>
								<div>
									<div class="font-medium text-ctp-text">Trust in-repo workflow definitions</div>
									<p class="text-[11px] text-ctp-subtext0">
										Allows workflow playbooks checked into this project's repositories to be loaded alongside Factory-managed workflows.
									</p>
								</div>
							</label>

							<label class="flex items-start gap-2.5 cursor-pointer">
								<input
									type="checkbox"
									bind:checked={strictArchDraft}
									class="mt-0.5 accent-ctp-lavender"
								/>
								<div>
									<div class="font-medium text-ctp-text">Strict cross-architecture blocking</div>
									<p class="text-[11px] text-ctp-subtext0">
										Treat cross-repo architecture boundary warnings from <code class="font-mono">topology.yaml</code> as blocking verification failures.
									</p>
								</div>
							</label>

							<div class="pt-1 border-t border-ctp-surface0 font-mono text-[11px] text-ctp-overlay1">
								memory_root: <span class="text-ctp-subtext1">{selectedProject.memory_root}</span>
							</div>
						</div>
					</form>

					<!-- Repositories Table -->
					<div class="space-y-2.5 pt-1 border-t border-ctp-surface0">
						<h4 class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext1">
							Repositories ({projectRepos.length})
						</h4>
						<div class="space-y-2">
							{#each projectRepos as repo (repo.id)}
								<div class="flex flex-wrap items-start justify-between gap-2 rounded-lg border border-ctp-surface0 bg-ctp-base p-3 text-xs">
									<div class="space-y-1 min-w-0">
										<div class="flex flex-wrap items-center gap-2">
											<span class="font-semibold text-ctp-text">{repo.slug}</span>
											<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.2 font-mono text-[10px] text-ctp-lavender">
												branch: {repo.default_branch}
											</span>
											<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.2 font-mono text-[10px] text-ctp-subtext0">
												role: {repo.arch_role}
											</span>
										</div>
										<div class="font-mono text-[10px] text-ctp-overlay1 truncate">
											{repo.local_path}
										</div>
										{#if (repo.in_repo_memory_paths ?? []).length > 0}
											<div class="font-mono text-[10px] text-ctp-subtext1">
												in-repo memory: {repo.in_repo_memory_paths.join(', ')}
											</div>
										{/if}
									</div>
									<button
										type="button"
										disabled={!missionStore.canMutate}
										onclick={() => openEditRepo(repo)}
										class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-text cursor-pointer disabled:opacity-45"
									>
										Edit Repo…
									</button>
								</div>
							{:else}
								<p class="text-xs italic text-ctp-overlay1">No repositories attached to this project.</p>
							{/each}
						</div>
					</div>
				</section>
			{/if}
		</div>
	{/if}
</div>

<dialog
	bind:this={repoDialogEl}
	class="m-auto w-full max-w-lg rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-black/60"
>
	{#if editingRepo}
		<form onsubmit={(ev) => void saveRepoSettings(ev)} class="space-y-3">
			<div class="flex items-center justify-between">
				<h3 class="text-sm font-semibold">Edit Repository — {editingRepo.slug}</h3>
				<button
					type="button"
					onclick={() => repoDialogEl?.close()}
					class="text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>
			{#if repoError}
				<div class="rounded border border-ctp-red/45 bg-ctp-red/12 p-2 text-ctp-red">
					{repoError}
				</div>
			{/if}
			<div class="grid sm:grid-cols-2 gap-3">
				<label class="space-y-1 block">
					<span class="text-ctp-subtext1">Default Branch</span>
					<input
						type="text"
						required
						bind:value={repoBranchDraft}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono"
					/>
				</label>
				<label class="space-y-1 block">
					<span class="text-ctp-subtext1">Architecture Role</span>
					<input
						type="text"
						required
						bind:value={repoRoleDraft}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono"
					/>
				</label>
			</div>
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">In-Repo Memory Paths (read-only relative paths, one per line)</span>
				<textarea
					rows="4"
					bind:value={repoMemoryPathsText}
					placeholder={"AGENTS.md\ndocs/architecture.md"}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] resize-y"
				></textarea>
			</label>
			<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
				<button
					type="button"
					onclick={() => repoDialogEl?.close()}
					class="rounded border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={savingRepo}
					class="rounded bg-ctp-action-primary px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					{savingRepo ? 'Saving…' : 'Save Repository'}
				</button>
			</div>
		</form>
	{/if}
</dialog>
