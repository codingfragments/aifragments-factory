<script lang="ts">
	import ProjectTemplateChecklist from './ProjectTemplateChecklist.svelte';
	import { untrack } from 'svelte';
	import type {
		Project,
		RepoApprovalPolicy,
		Repository,
		RepositoryDeliveryMode,
		WorkflowParamValue
	} from '$lib/generated';
	import { isWorkflowExecutableHarness } from '$lib/harnesses';
	import CreateProjectModal from './CreateProjectModal.svelte';
	import ProjectConfigExplorer from './ProjectConfigExplorer.svelte';
	import ProjectReadmeModal from './ProjectReadmeModal.svelte';
	import TestThisModal from './TestThisModal.svelte';
	import WorkflowParamsPicker from './WorkflowParamsPicker.svelte';
	import { resolveWorkflowParams } from '$lib/workflow-params';
	import {
		applyLocalFieldEdit,
		buildDirtyProjectPatch,
		buildDirtyRepoPatch,
		draftFromProject,
		filterActiveConflicts,
		getDirtyProjectFields,
		reconcileProjectSnapshotUpdate,
		type ProjectDraftField,
		type ProjectSettingsDraft
	} from '$lib/project-settings';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		initialProjectId?: string | null;
		onSelectProject?: (projectId: string) => void;
		/** Optional external trigger counter (incremented by parent Hub header `+ New Project` button). */
		createTrigger?: number;
	}
	let { initialProjectId = null, onSelectProject, createTrigger = 0 }: Props = $props();

	const projects = $derived(missionStore.snapshot.projects ?? []);
	const repositories = $derived(missionStore.snapshot.repositories ?? []);
	let createProjectModalOpen = $state(false);
	let lastCreateTrigger = untrack(() => createTrigger);

	$effect(() => {
		const nextTrigger = createTrigger;
		if (nextTrigger > lastCreateTrigger) {
			lastCreateTrigger = nextTrigger;
			if (!missionStore.staticMode && missionStore.connected) {
				createProjectModalOpen = true;
			}
		}
	});
	const harnessProfiles = $derived(missionStore.snapshot.harness_profiles ?? []);
	const globalDefaultHarness = $derived(missionStore.snapshot.default_harness_id || 'pi-plain');
	const workflows = $derived(missionStore.workflows ?? []);

	const EMPTY_DRAFT: ProjectSettingsDraft = {
		name: '',
		workflow_id: 'feature-sdlc-v2',
		memory_root: '',
		memory_templates: [],
		default_harness_id: '',
		pr_plugin_id: '',
		trust_project_pi: false,
		trust_project_workflows: false,
		strict_arch_blocking: false,
		pr_auto_reply: true
	};

	let selectedProjectId = $state<string>('');
	let baseline = $state<ProjectSettingsDraft>({ ...EMPTY_DRAFT });
	let draft = $state<ProjectSettingsDraft>({ ...EMPTY_DRAFT });
	let locallyTouched = $state<Set<ProjectDraftField>>(new Set());
	let draftRevision = $state(0);
	let conflictedFields = $state<ProjectDraftField[]>([]);
	let savingProject = $state(false);
	let projectError = $state<string | null>(null);
	let readmeModalOpen = $state(false);
	let testThisModalOpen = $state(false);

	// Track which project ID + remote snapshot signature was last reconciled into `baseline`/`draft`.
	let loadedProjectId = $state<string>('');
	let lastRemoteSig = $state<string>('');

	const selectedProject = $derived<Project | undefined>(
		projects.find((p) => p.id === selectedProjectId) ?? projects[0]
	);
	const projectRepos = $derived(
		selectedProject ? repositories.filter((r) => r.project_id === selectedProject.id) : []
	);

	function projectSignature(p: Project): string {
		return JSON.stringify([
			p.id,
			p.name,
			p.workflow_id,
			p.memory_root,
			p.memory_templates,
			p.default_harness_id ?? null,
			p.pr_plugin_id ?? null,
			p.trust_project_pi,
			p.trust_project_workflows,
			p.strict_arch_blocking,
			p.pr_auto_reply ?? true
		]);
	}

	const prPluginProfiles = $derived(
		(missionStore.snapshot.plugin_profiles ?? []).filter((p) => p.kind === 'pr_sensor')
	);

	function loadDraftFromProject(p: Project) {
		const next = draftFromProject(p);
		baseline = { ...next };
		draft = { ...next };
		locallyTouched = new Set();
		draftRevision += 1;
		conflictedFields = [];
		projectError = null;
		loadedProjectId = p.id;
		lastRemoteSig = projectSignature(p);
	}

	function markLocalEdit(field: ProjectDraftField) {
		const next = applyLocalFieldEdit(
			field,
			baseline,
			draft,
			locallyTouched,
			conflictedFields,
			savingProject
		);
		locallyTouched = next.locallyTouched;
		conflictedFields = next.conflictedFields;
		draftRevision += 1;
	}

	function selectProject(projectId: string) {
		selectedProjectId = projectId;
		onSelectProject?.(projectId);
	}

	// Honor deep-link `?project=<id>` when arriving from the Board swimlane "Settings →" link.
	let lastHandledInitialId = $state<string | null>(null);
	$effect(() => {
		const target = initialProjectId?.trim() || null;
		if (target && target !== lastHandledInitialId && projects.some((p) => p.id === target)) {
			lastHandledInitialId = target;
			selectedProjectId = target;
		}
	});

	$effect(() => {
		if (projects.length > 0 && !projects.some((p) => p.id === selectedProjectId)) {
			const preferred =
				initialProjectId && projects.some((p) => p.id === initialProjectId)
					? initialProjectId
					: projects[0].id;
			selectedProjectId = preferred;
		}
	});

	const dirtyFields = $derived(getDirtyProjectFields(baseline, draft));
	const hasProjectChanges = $derived(Boolean(selectedProject && dirtyFields.length > 0));
	const activeConflictedFields = $derived(
		filterActiveConflicts(conflictedFields, baseline, draft)
	);

	// Reconcile background SSE refreshes per-field against `baseline` + `locallyTouched`:
	// clean untouched fields adopt remote updates; dirty/touched fields preserve local edits (including
	// toggle-backs made during in-flight saves!) and clear conflicts automatically once aligned.
	$effect(() => {
		const p = selectedProject;
		if (!p) return;
		const sig = projectSignature(p);
		if (p.id !== loadedProjectId) {
			loadDraftFromProject(p);
			return;
		}
		if (sig !== lastRemoteSig) {
			const reconciled = reconcileProjectSnapshotUpdate(
				baseline,
				draft,
				draftFromProject(p),
				locallyTouched,
				savingProject
			);
			baseline = reconciled.baseline;
			draft = reconciled.draft;
			locallyTouched = reconciled.locallyTouched;
			const merged = new Set([...conflictedFields, ...reconciled.conflictedFields]);
			conflictedFields = filterActiveConflicts(
				Array.from(merged),
				reconciled.baseline,
				reconciled.draft
			);
			lastRemoteSig = sig;
		}
	});

	async function saveProjectSettings(ev: SubmitEvent) {
		ev.preventDefault();
		if (!selectedProject || savingProject) return;
		projectError = null;
		const patch = buildDirtyProjectPatch(baseline, draft);
		if (Object.keys(patch).length === 0) return;
		if (patch.name !== undefined && !patch.name) {
			projectError = 'Project display name cannot be empty.';
			return;
		}
		if (patch.memory_root !== undefined && !patch.memory_root) {
			projectError = 'Memory root path cannot be empty.';
			return;
		}
		// Capture submitted project ID + draft revision so switching projects or making newer edits
		// while the request is in flight can never be clobbered when this save resolves!
		const submittedProjectId = selectedProject.id;
		const submittedRevision = draftRevision;
		savingProject = true;
		try {
			const res = await missionStore.updateProjectSettings(submittedProjectId, patch);
			const stillMatchesForm =
				selectedProject?.id === submittedProjectId && draftRevision === submittedRevision;
			if (!res.ok) {
				if (selectedProject?.id === submittedProjectId) {
					projectError = res.error ?? 'Failed to save project settings.';
				}
				return;
			}
			if (stillMatchesForm) {
				const authoritative =
					res.project ??
					missionStore.snapshot.projects.find((p) => p.id === submittedProjectId);
				if (authoritative) {
					loadDraftFromProject(authoritative);
				}
			}
		} finally {
			savingProject = false;
		}
	}

	// ---- Repository Settings Modal ----
	let repoDialogEl: HTMLDialogElement | undefined = $state();
	let editingRepo = $state<Repository | null>(null);
	let editingRepoProjectId = $state<string>('');
	let repoDialogSessionId = $state(0);
	let projectParamDefaultsDraft = $state<Record<string, WorkflowParamValue>>({});
	let savingProjectParams = $state(false);

	const selectedProjectWorkflowSpec = $derived(
		selectedProject
			? (missionStore.workflows.find((w) => w.id === selectedProject.workflow_id) ?? null)
			: null
	);
	const resolvedProjectParamDefaults = $derived(
		selectedProjectWorkflowSpec
			? resolveWorkflowParams(
					selectedProjectWorkflowSpec,
					projectParamDefaultsDraft,
					{},
					null,
					{}
				)
			: {}
	);

	let lastParamProjectId = $state<string>('');
	$effect(() => {
		const p = selectedProject;
		if (p && p.id !== lastParamProjectId) {
			lastParamProjectId = p.id;
			const clean: Record<string, WorkflowParamValue> = {};
			for (const [k, v] of Object.entries(p.workflow_param_defaults ?? {})) {
				if (v !== undefined) clean[k] = v;
			}
			projectParamDefaultsDraft = clean;
		}
	});

	async function saveProjectParamDefaults() {
		if (!selectedProject || savingProjectParams || !missionStore.canMutate) return;
		savingProjectParams = true;
		try {
			await missionStore.updateProjectSettings(selectedProject.id, {
				workflow_param_defaults: { ...projectParamDefaultsDraft }
			});
		} finally {
			savingProjectParams = false;
		}
	}

	let repoBranchDraft = $state('');
	let repoRoleDraft = $state('');
	let repoMemoryPathsText = $state('');
	let repoApprovalPolicyDraft = $state<RepoApprovalPolicy>('allow_green_without_review_rule');
	let repoDeliveryModeDraft = $state<RepositoryDeliveryMode>('auto');
	let repoPrPluginIdDraft = $state('');
	let savingRepo = $state(false);
	let repoError = $state<string | null>(null);
	let deleteConfirmSlug = $state('');
	let deletingProject = $state(false);
	let deleteError = $state<string | null>(null);
	let projectViewMode = $state<'settings' | 'explorer'>('settings');

	// Track previous project ID so unrelated live SSE snapshot updates NEVER wipe the typed slug (P2 #7)!
	let prevDeleteProjectId: string | null = null;
	$effect(() => {
		const pid = selectedProjectId ?? null;
		if (pid !== prevDeleteProjectId) {
			prevDeleteProjectId = pid;
			deleteConfirmSlug = '';
			deleteError = null;
		}
	});

	async function handleDeleteProject() {
		if (!selectedProject || deletingProject) return;
		if (deleteConfirmSlug.trim() !== selectedProject.slug) return;
		deletingProject = true;
		deleteError = null;
		const targetId = selectedProject.id;
		try {
			const res = await missionStore.deleteProject(targetId);
			if (!res.ok) {
				deleteError = res.error ?? 'Failed to delete project.';
			} else {
				deleteConfirmSlug = '';
			}
		} finally {
			deletingProject = false;
		}
	}

	function parseMemoryPaths(raw: string): string[] {
		return raw
			.split('\n')
			.map((l) => l.trim())
			.filter(Boolean);
	}

	const repoPatch = $derived(
		editingRepo
			? buildDirtyRepoPatch(editingRepo, {
					default_branch: repoBranchDraft,
					arch_role: repoRoleDraft,
					in_repo_memory_paths: parseMemoryPaths(repoMemoryPathsText),
					approval_policy: repoApprovalPolicyDraft,
					delivery_mode: repoDeliveryModeDraft,
					pr_plugin_id: repoPrPluginIdDraft
				})
			: {}
	);
	const hasRepoChanges = $derived(Object.keys(repoPatch).length > 0);

	function openEditRepo(repo: Repository) {
		repoDialogSessionId += 1;
		editingRepo = repo;
		editingRepoProjectId = repo.project_id;
		repoBranchDraft = repo.default_branch;
		repoRoleDraft = repo.arch_role;
		repoMemoryPathsText = (repo.in_repo_memory_paths ?? []).join('\n');
		repoApprovalPolicyDraft = repo.approval_policy ?? 'allow_green_without_review_rule';
		repoDeliveryModeDraft = repo.delivery_mode ?? 'auto';
		repoPrPluginIdDraft = repo.pr_plugin_id ?? '';
		repoError = null;
		savingRepo = false;
		repoDialogEl?.showModal();
	}

	function closeRepoDialog() {
		repoDialogSessionId += 1;
		repoDialogEl?.close();
	}

	async function saveRepoSettings(ev: SubmitEvent) {
		ev.preventDefault();
		if (!editingRepo || !editingRepoProjectId || !hasRepoChanges || savingRepo) return;
		repoError = null;
		const submittedSession = repoDialogSessionId;
		const submittedProjectId = editingRepoProjectId;
		const submittedRepoId = editingRepo.id;
		const payload = { ...repoPatch };
		savingRepo = true;
		try {
			const res = await missionStore.updateRepositorySettings(
				submittedProjectId,
				submittedRepoId,
				payload
			);
			if (repoDialogSessionId !== submittedSession) {
				return;
			}
			if (!res.ok) {
				repoError = res.error ?? 'Failed to save repository settings.';
				return;
			}
			closeRepoDialog();
		} finally {
			if (repoDialogSessionId === submittedSession) {
				savingRepo = false;
			}
		}
	}
</script>

<div class="space-y-4">
	{#if projects.length === 0}
		<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-6 flex flex-wrap items-center justify-between gap-3 text-xs text-ctp-subtext0">
			<div class="space-y-2">
				<h2 class="text-base font-semibold text-ctp-text">Add your first project</h2>
				<p>Choose a local Git checkout or enter a remote Git URL. Group related repositories in the same project.</p>
				<p>Prefer the CLI? Run <code class="font-mono text-ctp-text">factory project add .</code> from your checkout.</p>
				<p>Once registered, start a requirement on the <a class="text-ctp-lavender hover:underline" href="/">board</a>.</p>
			</div>
			{#if !missionStore.staticMode}
				<button
					type="button"
					disabled={!missionStore.connected}
					onclick={() => (createProjectModalOpen = true)}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed"
				>
					+ New Project
				</button>
			{/if}
		</div>
	{:else}
		<div class="grid gap-4 lg:grid-cols-[280px_1fr] items-start">
			<!-- Left: Registered Projects List -->
			<aside class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3 space-y-2.5">
				<div class="flex items-center justify-between gap-2">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext1">
						Registered Projects ({projects.length})
					</h2>
					{#if !missionStore.staticMode}
						<button
							type="button"
							disabled={!missionStore.connected}
							onclick={() => (createProjectModalOpen = true)}
							class="shrink-0 rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1 text-[11px] font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed"
						>
							+ New Project
						</button>
					{/if}
				</div>
				<div class="space-y-1.5">
					{#each projects as p (p.id)}
						{@const active = selectedProject?.id === p.id}
						{@const rCount = repositories.filter((r) => r.project_id === p.id).length}
						<button
							type="button"
							onclick={() => selectProject(p.id)}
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

			<!-- Right: Selected Project Settings & Read-Only Config Explorer (#33) -->
			{#if selectedProject}
				<div class="space-y-4">
					<div class="inline-flex rounded-lg border border-ctp-surface1 bg-ctp-mantle p-1 text-xs">
						<button
							type="button"
							aria-pressed={projectViewMode === 'settings'}
							onclick={() => (projectViewMode = 'settings')}
							class="rounded-md px-3 py-1.5 font-medium transition cursor-pointer {projectViewMode ===
							'settings'
								? 'bg-ctp-lavender/20 text-ctp-lavender'
								: 'text-ctp-subtext0 hover:text-ctp-text'}"
						>
							Settings &amp; Repositories
						</button>
						<button
							type="button"
							aria-pressed={projectViewMode === 'explorer'}
							onclick={() => (projectViewMode = 'explorer')}
							class="rounded-md px-3 py-1.5 font-medium transition cursor-pointer {projectViewMode ===
							'explorer'
								? 'bg-ctp-lavender/20 text-ctp-lavender'
								: 'text-ctp-subtext0 hover:text-ctp-text'}"
						>
							Effective Config Explorer
						</button>
						<div class="ml-auto flex flex-wrap items-center gap-1.5">
							<button
								type="button"
								onclick={() => (readmeModalOpen = true)}
								class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1.5 font-medium text-ctp-text cursor-pointer"
							>
								README
							</button>
							<button
								type="button"
								onclick={() => (testThisModalOpen = true)}
								class="rounded-md border border-ctp-teal/50 bg-ctp-teal/12 hover:bg-ctp-teal/22 px-3 py-1.5 font-medium text-ctp-teal cursor-pointer"
							>
								Test This ↗
							</button>
							<a
								href="/prs?project={encodeURIComponent(selectedProject.id)}"
								class="rounded-md border border-ctp-blue/40 bg-ctp-blue/10 hover:bg-ctp-blue/20 px-3 py-1.5 font-medium text-ctp-blue"
							>
								Project PRs →
							</a>
						</div>
					</div>

					<ProjectReadmeModal
						open={readmeModalOpen}
						projectId={selectedProject.id}
						projectName={selectedProject.name}
						onClose={() => (readmeModalOpen = false)}
					/>
					<TestThisModal
						open={testThisModalOpen}
						projectId={selectedProject.id}
						projectName={selectedProject.name}
						onClose={() => (testThisModalOpen = false)}
					/>

					{#if projectViewMode === 'explorer'}
						<ProjectConfigExplorer projectId={selectedProject.id} />
					{:else}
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

						{#if activeConflictedFields.length > 0}
							<div class="rounded-lg border border-ctp-yellow/50 bg-ctp-yellow/12 p-2.5 text-xs text-ctp-status-yellow">
								Another session updated <code class="font-mono">{activeConflictedFields.join(', ')}</code> while you were editing. Your unsaved edits were preserved — click <strong>Save Project Settings</strong> to apply them or <strong>Reset</strong> to adopt the latest remote state.
							</div>
						{/if}

						<fieldset disabled={savingProject} class="space-y-4 disabled:opacity-70">
						<div class="grid gap-3 sm:grid-cols-3 text-xs">
							<label class="space-y-1 block">
								<span class="text-[11px] font-medium text-ctp-subtext1">Display Name</span>
								<input
									type="text"
									required
									bind:value={draft.name}
									oninput={() => markLocalEdit('name')}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text"
								/>
							</label>

							<label class="space-y-1 block">
								<span class="text-[11px] font-medium text-ctp-subtext1">Default Workflow</span>
								<select
									bind:value={draft.workflow_id}
									onchange={() => markLocalEdit('workflow_id')}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
								>
									{#each workflows as wf (wf.id)}
										<option value={wf.id}>{wf.id}</option>
									{/each}
									{#if draft.workflow_id !== 'default-sdlc-v1' && !workflows.some((w) => w.id === draft.workflow_id)}
										<option value={draft.workflow_id}>{draft.workflow_id}</option>
									{/if}
									<option value="default-sdlc-v1">default-sdlc-v1 (legacy)</option>
								</select>
							</label>

							<label class="space-y-1 block">
								<span class="text-[11px] font-medium text-ctp-subtext1">Default Harness</span>
								<select
									bind:value={draft.default_harness_id}
									onchange={() => markLocalEdit('default_harness_id')}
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

							<label class="space-y-1 block sm:col-span-3">
								<span class="text-[11px] font-medium text-ctp-subtext1">
									Default PR Plugin Profile (Phase D6 — multi-account routing)
								</span>
								<select
									bind:value={draft.pr_plugin_id}
									onchange={() => markLocalEdit('pr_plugin_id')}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
								>
									<option value="">Auto-match (`match_repos` rules → global default)</option>
									{#each prPluginProfiles as prof (prof.id)}
										<option value={prof.id}>
											{prof.name} ({prof.id}){prof.enabled ? '' : ' — disabled'}{prof.is_default ? ' [default]' : ''}
										</option>
									{/each}
									{#if draft.pr_plugin_id && !prPluginProfiles.some((p) => p.id === draft.pr_plugin_id)}
										<option value={draft.pr_plugin_id}>{draft.pr_plugin_id} (unloaded)</option>
									{/if}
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
									bind:checked={draft.trust_project_pi}
									onchange={() => markLocalEdit('trust_project_pi')}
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
									bind:checked={draft.trust_project_workflows}
									onchange={() => markLocalEdit('trust_project_workflows')}
									class="mt-0.5 accent-ctp-lavender"
								/>
								<div>
									<div class="font-medium text-ctp-text">Trust in-repo workflow definitions</div>
									<p class="text-[11px] text-ctp-subtext0">
										Stored project governance policy recording opt-in trust for repository-checked-in playbooks (currently Factory executes configured and built-in workflow playbooks only).
									</p>
								</div>
							</label>

							<label class="flex items-start gap-2.5 cursor-pointer">
								<input
									type="checkbox"
									bind:checked={draft.strict_arch_blocking}
									onchange={() => markLocalEdit('strict_arch_blocking')}
									class="mt-0.5 accent-ctp-lavender"
								/>
								<div>
									<div class="font-medium text-ctp-text">Strict cross-architecture blocking</div>
									<p class="text-[11px] text-ctp-subtext0">
										Treat cross-repo architecture boundary warnings from <code class="font-mono">topology.yaml</code> as blocking verification failures.
									</p>
								</div>
							</label>

							<label class="flex items-start gap-2.5 cursor-pointer">
								<input
									type="checkbox"
									bind:checked={draft.pr_auto_reply}
									onchange={() => markLocalEdit('pr_auto_reply')}
									class="mt-0.5 accent-ctp-lavender"
								/>
								<div>
									<div class="font-medium text-ctp-text">Auto-reply to PR review comments</div>
									<p class="text-[11px] text-ctp-subtext0">
										Post concise status comments when Factory picks up PR feedback and when the remediation commit is pushed (tagged with a hidden bot marker so polling never self-loops).
									</p>
								</div>
							</label>

							<label class="space-y-1 block pt-1.5 border-t border-ctp-surface0">
								<span class="text-[11px] font-medium text-ctp-subtext1">Memory Root Path</span>
								<input
									type="text"
									required
									bind:value={draft.memory_root}
									oninput={() => markLocalEdit('memory_root')}
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 font-mono text-[11px] text-ctp-text"
								/>
								<p class="text-[10px] text-ctp-overlay1">
									Absolute directory storing this project's durable memory docs; strictly validated and re-indexed in FTS5 on change.
								</p>
							</label>
							<ProjectTemplateChecklist docs={missionStore.snapshot.memory_docs}
								selected={draft.memory_templates} onchange={(next) => {
									draft.memory_templates = next;
									markLocalEdit('memory_templates');
								}} />
						</div>
						</fieldset>
					</form>

					<!-- P2 #17: Project-level Default Workflow Parameters (`fb-0960371b`) -->
					{#if selectedProjectWorkflowSpec && Object.keys(selectedProjectWorkflowSpec.parameters ?? {}).length > 0}
						<div class="border-t border-ctp-surface0 pt-4 space-y-2.5">
							<div class="flex flex-wrap items-center justify-between gap-2">
								<div>
									<h4 class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext0">
										Default Workflow Parameters ({selectedProjectWorkflowSpec.id})
									</h4>
									<p class="text-[11px] text-ctp-subtext0">
										Project defaults applied automatically to new Runs (overridable at Run start; never mutates already-running Runs).
									</p>
								</div>
								<button
									type="button"
									disabled={!missionStore.canMutate || savingProjectParams}
									onclick={() => void saveProjectParamDefaults()}
									class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
								>
									{savingProjectParams ? 'Saving…' : 'Save Parameter Defaults'}
								</button>
							</div>
							<WorkflowParamsPicker
								workflow={selectedProjectWorkflowSpec}
								values={resolvedProjectParamDefaults}
								disabled={!missionStore.canMutate || savingProjectParams}
								onSelectPreset={(pid) => {
									const presetVals = selectedProjectWorkflowSpec?.presets?.[pid]?.values ?? {};
									const next = { ...projectParamDefaultsDraft };
									for (const [k, v] of Object.entries(presetVals)) {
										if (v !== undefined) next[k] = v;
									}
									projectParamDefaultsDraft = next;
								}}
								onChangeParam={(k, v) => {
									projectParamDefaultsDraft = { ...projectParamDefaultsDraft, [k]: v };
								}}
							/>
						</div>
					{/if}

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
											<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.2 font-mono text-[10px] text-ctp-subtext0">
												merge: {repo.approval_policy === 'require_approved'
													? 'require APPROVED'
													: 'green CI (solo-safe)'}
											</span>
											<span class="rounded border border-ctp-sky/40 bg-ctp-sky/10 px-1.5 py-0.2 font-mono text-[10px] text-ctp-sky">
												delivery: {repo.delivery_mode ?? 'auto'}
											</span>
										</div>
										<div class="font-mono text-[10px] text-ctp-overlay1 truncate">
											{#if repo.local_path}
												{repo.local_path}
											{:else if repo.git_url}
												{repo.git_url} <span class="text-ctp-sky">(managed mirror)</span>
											{:else}
												(no path configured)
											{/if}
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

					<!-- Track 1A (`fb-047ebbda`): Guarded Project Deletion -->
					<div class="rounded-xl border border-ctp-red/35 bg-ctp-mantle p-4 space-y-2.5">
						<div>
							<h3 class="text-xs font-semibold uppercase tracking-wider text-ctp-red">
								Danger Zone — Delete Project
							</h3>
							<p class="text-[11px] text-ctp-subtext0 mt-0.5">
								Removes this project and its finished Factory runs, plans, and indexed memory from SQLite.
								Your source git repositories on disk are <strong>never</strong> deleted or modified.
								Blocked if any active (non-terminal) Runs remain.
							</p>
						</div>
						{#if deleteError}
							<div class="rounded border border-ctp-red/50 bg-ctp-red/12 px-2.5 py-1.5 text-xs text-ctp-status-red">
								{deleteError}
							</div>
						{/if}
						<div class="flex flex-wrap items-center gap-2 text-xs">
							<input
								type="text"
								bind:value={deleteConfirmSlug}
								placeholder={`Type "${selectedProject.slug}" to confirm`}
								aria-label="Confirm project slug to delete"
								class="flex-1 min-w-[200px] rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
							/>
							<button
								type="button"
								disabled={!missionStore.canMutate ||
									deletingProject ||
									deleteConfirmSlug.trim() !== selectedProject.slug}
								onclick={() => void handleDeleteProject()}
								class="rounded-md border border-ctp-red/50 bg-ctp-red/15 hover:bg-ctp-red/25 px-3 py-1.5 text-xs font-semibold text-ctp-status-red cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed"
							>
								{deletingProject ? 'Deleting…' : 'Delete Project'}
							</button>
						</div>
					</div>
				</section>
					{/if}
				</div>
			{/if}
		</div>
	{/if}
</div>

<CreateProjectModal
	open={createProjectModalOpen}
	onClose={() => (createProjectModalOpen = false)}
	onCreated={(proj) => selectProject(proj.id)}
/>

<dialog
	bind:this={repoDialogEl}
	onclose={() => {
		repoDialogSessionId += 1;
	}}
	class="m-auto w-full max-w-lg rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-black/60"
>
	{#if editingRepo}
		<form onsubmit={(ev) => void saveRepoSettings(ev)} class="space-y-3">
			<div class="flex items-center justify-between">
				<h3 class="text-sm font-semibold">Edit Repository — {editingRepo.slug}</h3>
				<button
					type="button"
					onclick={closeRepoDialog}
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
			<fieldset disabled={savingRepo} class="space-y-3 disabled:opacity-70">
			<div class="grid sm:grid-cols-2 gap-3">
				<label class="space-y-1 block">
					<span class="text-ctp-subtext1">Default Branch</span>
					<input
						type="text"
						required
						bind:value={repoBranchDraft}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono"
					/>
					<p class="text-[10px] text-ctp-overlay1">
						Locked while active Runs or pending stacked restacks reference this repo.
					</p>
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
			<div class="grid sm:grid-cols-2 gap-3">
				<label class="space-y-1 block">
					<span class="text-ctp-subtext1">Delivery Mode (Local / Remote PR)</span>
					<select
						bind:value={repoDeliveryModeDraft}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text"
					>
						<option value="auto">Auto (detect remote + PR plugin)</option>
						<option value="remote_pr">Remote PR (push_pr → PR plugin)</option>
						<option value="local_merge">Local Merge (merge into default_branch)</option>
						<option value="local_branch">Local Branch (keep verified branch only)</option>
					</select>
				</label>
				<label class="space-y-1 block">
					<span class="text-ctp-subtext1">Active Merge Approval Policy</span>
					<select
						bind:value={repoApprovalPolicyDraft}
						class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text"
					>
						<option value="allow_green_without_review_rule">
							Allow green CI without review rule (Solo / Default)
						</option>
						<option value="require_approved">
							Strictly require explicit APPROVED review + green CI
						</option>
					</select>
				</label>
			</div>
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">PR Plugin Profile Override (highest precedence)</span>
				<select
					bind:value={repoPrPluginIdDraft}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
				>
					<option value="">Inherit Project / `match_repos` / Global Default</option>
					{#each prPluginProfiles as prof (prof.id)}
						<option value={prof.id}>
							{prof.name} ({prof.id}){prof.enabled ? '' : ' — disabled'}{prof.is_default ? ' [default]' : ''}
						</option>
					{/each}
					{#if repoPrPluginIdDraft && !prPluginProfiles.some((p) => p.id === repoPrPluginIdDraft)}
						<option value={repoPrPluginIdDraft}>{repoPrPluginIdDraft} (unloaded)</option>
					{/if}
				</select>
			</label>
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">In-Repo Memory Paths (read-only relative paths, one per line)</span>
				<textarea
					rows="4"
					bind:value={repoMemoryPathsText}
					placeholder={"AGENTS.md\ndocs/architecture.md"}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 font-mono text-[11px] resize-y"
				></textarea>
			</label>
			</fieldset>
			<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
				<button
					type="button"
					onclick={closeRepoDialog}
					class="rounded border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={savingRepo || !hasRepoChanges}
					class="rounded bg-ctp-action-primary px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed"
				>
					{savingRepo ? 'Saving…' : 'Save Repository'}
				</button>
			</div>
		</form>
	{/if}
</dialog>
