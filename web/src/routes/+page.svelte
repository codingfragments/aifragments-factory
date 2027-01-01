<script lang="ts">
	import CreateProjectModal from '$lib/components/CreateProjectModal.svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { factoryApi } from '$lib/api';
	import {
		buildProjectSwimlanes,
		buildVisibleSubCardsByColumn,
		KANBAN_COLUMNS,
		shouldShowSubtasksForRun,
		type SubtaskDisplayMode
	} from '$lib/board';
	import PrSensorWarningBanner from '$lib/components/PrSensorWarningBanner.svelte';
	import ProjectReadmeModal from '$lib/components/ProjectReadmeModal.svelte';
	import TaskSideDrawer from '$lib/components/TaskSideDrawer.svelte';
	import TestThisModal from '$lib/components/TestThisModal.svelte';
	import WorkflowParamsPicker from '$lib/components/WorkflowParamsPicker.svelte';
	import WorkflowStepsDag from '$lib/components/WorkflowStepsDag.svelte';
	import { isLiveAttemptStatus, isRunWaitingWithoutPrSensor } from '$lib/dag';
	import { isWorkflowExecutableHarness, resolveQueuedStartHarnessId } from '$lib/harnesses';
	import { getAttemptTerminalState } from '$lib/task-display';
	import type {
		EffectiveRepoDeliveryInfo,
		PatchRequirementRequest,
		RepositoryDeliveryMode,
		Requirement,
		RequirementPriority,
		RequirementWorkKind,
		WorkflowParamValue
	} from '$lib/generated';
	import {
		getWorkflowDisplayMeta,
		LEGACY_V1_WORKFLOW_META,
		summarizeWorkflowStages
	} from '$lib/hub';
	import { isPrPluginActiveInSnapshot } from '$lib/prs';
	import {
		previewCompiledWorkflow,
		resolveEffectiveRepoDeliveryFallback,
		resolveWorkflowParams
	} from '$lib/workflow-params';
	import {
		buildDirtyRequirementPatch,
		createRequirementEditBaseline,
		rustTrim,
		type RequirementEditDraft
	} from '$lib/requirement-edit';
	import { missionStore } from '$lib/store.svelte';
	import { buildTaskDisplaySummary } from '$lib/task-display';
	import {
		getWorkKindMeta,
		REQUIREMENT_WORK_KINDS,
		resolveWorkflowSelection
	} from '$lib/workflow-dag';

	const swimlanes = $derived(buildProjectSwimlanes(boardSnapshot()));

	// PR 1 + Track 1A P1 #6: Pass the URL-requested `?run=` directly to TaskSideDrawer so transient
	// snapshot frames where a run is briefly absent NEVER close the dialog or wipe user drafts!
	const requestedDrawerRunId = $derived(page.url.searchParams.get('run')?.trim() || null);
	const activeDrawerRunId = $derived(requestedDrawerRunId);

	function openTaskDrawer(runId: string) {
		const url = new URL(page.url);
		url.searchParams.set('run', runId);
		void goto(url.pathname + url.search, {
			replaceState: true,
			noScroll: true,
			keepFocus: true
		});
	}

	function closeTaskDrawer() {
		const url = new URL(page.url);
		url.searchParams.delete('run');
		void goto(url.pathname + url.search, {
			replaceState: true,
			noScroll: true,
			keepFocus: true
		});
	}

	function attentionBadgeClasses(tone: 'red' | 'yellow' | 'mauve'): string {
		if (tone === 'red') return 'border-ctp-red/50 bg-ctp-red/18 text-ctp-status-red';
		if (tone === 'mauve') return 'border-ctp-mauve/50 bg-ctp-mauve/18 text-ctp-mauve';
		return 'border-ctp-yellow/55 bg-ctp-yellow/18 text-ctp-status-yellow';
	}

	// Feedback fb-6fa47fc4 + PR 3 (#28): archived tasks & archived DONE runs leave the board by default (toggleable).
	let showArchived = $state(false);
	let subtaskMode = $state<SubtaskDisplayMode>('selected');
	let readmeModalProject = $state<{ id: string; name: string } | null>(null);
	let testThisModalProject = $state<{ id: string; name: string } | null>(null);
	let manuallyExpandedRunIds = $state<Set<string>>(new Set());
	let manuallyCollapsedRunIds = $state<Set<string>>(new Set());

	const SUBTASK_MODE_STORAGE_KEY = 'factory.board.subtaskMode';

	$effect(() => {
		if (typeof window === 'undefined') return;
		try {
			const saved = window.localStorage.getItem(SUBTASK_MODE_STORAGE_KEY);
			if (saved === 'selected' || saved === 'all' || saved === 'collapsed') {
				subtaskMode = saved;
			}
		} catch {
			// ignore storage errors
		}
	});

	function setSubtaskMode(nextMode: SubtaskDisplayMode) {
		subtaskMode = nextMode;
		manuallyExpandedRunIds = new Set();
		manuallyCollapsedRunIds = new Set();
		if (typeof window !== 'undefined') {
			try {
				window.localStorage.setItem(SUBTASK_MODE_STORAGE_KEY, nextMode);
			} catch {
				// ignore storage errors
			}
		}
	}

	function toggleStorySubtasks(runId: string, currentlyVisible: boolean) {
		const exp = new Set(manuallyExpandedRunIds);
		const col = new Set(manuallyCollapsedRunIds);
		if (currentlyVisible) {
			exp.delete(runId);
			col.add(runId);
		} else {
			col.delete(runId);
			exp.add(runId);
		}
		manuallyExpandedRunIds = exp;
		manuallyCollapsedRunIds = col;
	}
	let archivingRunIds = $state<Set<string>>(new Set());
	const archivedRequirementIds = $derived(
		new Set(
			missionStore.snapshot.requirements
				.filter((r) => r.status === 'archived')
				.map((r) => r.id)
		)
	);
	const archivedRunCount = $derived(
		missionStore.snapshot.runs.filter(
			(r) => r.archived_at_ms != null || archivedRequirementIds.has(r.requirement_id)
		).length
	);

	function isRunArchived(run: { archived_at_ms?: number | null; requirement_id: string }): boolean {
		return run.archived_at_ms != null || archivedRequirementIds.has(run.requirement_id);
	}

	// Track 1B PR 2: Native modal <dialog> for Edit Queued Requirement on Intake cards
	// Captures an immutable baseline for dirty-only PATCHes, tracks monotonic session IDs to prevent
	// stale async saves from closing a newer dialog, and restores focus to the triggering button!
	let editQueuedReq = $state<Requirement | null>(null);
	let editBaseline = $state<RequirementEditDraft | null>(null);
	let editSessionId = $state(0);
	let editDialogEl: HTMLDialogElement | undefined = $state();
	let editTriggerEl: HTMLElement | null = null;
	let editReqTitle = $state('');
	let editReqDesc = $state('');
	let editReqKind = $state<RequirementWorkKind>('feature');
	let editReqPriority = $state<RequirementPriority>('normal');
	let editReqLabels = $state<string[]>([]);
	let editReqNewLabel = $state('');
	let editReqRepoIds = $state<string[]>([]);
	let editReqWorkflowId = $state('');
	let editReqHarnessId = $state('');
	let editReqSaving = $state(false);
	let editReqError = $state<string | null>(null);
	let editReqConfirmArchive = $state(false);

	const editReqProjectRepos = $derived(
		editQueuedReq
			? missionStore.snapshot.repositories.filter(
					(r) => r.project_id === editQueuedReq!.project_id
				)
			: []
	);

	const editDirtyPreview = $derived.by(() => {
		if (!editBaseline) return null;
		return buildDirtyRequirementPatch(editBaseline, {
			title: editReqTitle,
			description: editReqDesc,
			work_kind: editReqKind,
			priority: editReqPriority,
			labels: editReqLabels,
			target_repo_ids: editReqRepoIds,
			preferred_workflow_id: editReqWorkflowId,
			preferred_harness_id: editReqHarnessId
		});
	});

	$effect(() => {
		const el = editDialogEl;
		if (!el) return;
		if (editQueuedReq && !el.open) {
			el.showModal();
		} else if (!editQueuedReq && el.open) {
			el.close();
		}
	});

	function openEditQueuedModal(req: Requirement, trigger?: HTMLElement | null) {
		if (editReqSaving) return;
		editSessionId += 1;
		editTriggerEl = trigger ?? null;
		const base = createRequirementEditBaseline(req);
		editBaseline = base;
		editQueuedReq = req;
		editReqTitle = base.title;
		editReqDesc = base.description;
		editReqKind = base.work_kind;
		editReqPriority = base.priority;
		editReqLabels = [...base.labels];
		editReqNewLabel = '';
		editReqRepoIds = [...base.target_repo_ids];
		editReqWorkflowId = base.preferred_workflow_id;
		editReqHarnessId = base.preferred_harness_id;
		editReqError = null;
		editReqConfirmArchive = false;
	}

	function closeEditQueuedModal(restoreFocus = true) {
		if (editReqSaving) return;
		editQueuedReq = null;
		editBaseline = null;
		editReqError = null;
		editReqConfirmArchive = false;
		const target = editTriggerEl;
		editTriggerEl = null;
		if (restoreFocus && target) {
			queueMicrotask(() => target.focus());
		}
	}

	// P1 #1: Queued requirements explicitly permit 0..N target repositories (`api.rs:284-286`).
	function toggleEditQueuedRepo(repoId: string) {
		if (editReqSaving) return;
		if (editReqRepoIds.includes(repoId)) {
			editReqRepoIds = editReqRepoIds.filter((id) => id !== repoId);
		} else {
			editReqRepoIds = [...editReqRepoIds, repoId];
		}
	}

	function addEditQueuedLabel() {
		if (editReqSaving) return;
		const trimmed = rustTrim(editReqNewLabel);
		if (!trimmed) return;
		if (!editReqLabels.includes(trimmed)) {
			editReqLabels = [...editReqLabels, trimmed];
		}
		editReqNewLabel = '';
		editReqError = null;
	}

	function removeEditQueuedLabel(label: string) {
		if (editReqSaving) return;
		editReqLabels = editReqLabels.filter((l) => l !== label);
		editReqError = null;
	}

	async function handleSaveEditQueued(ev: SubmitEvent) {
		ev.preventDefault();
		if (!editQueuedReq || !editBaseline || editReqSaving) return;
		const reqId = editQueuedReq.id;
		const session = editSessionId;
		const built = buildDirtyRequirementPatch(editBaseline, {
			title: editReqTitle,
			description: editReqDesc,
			work_kind: editReqKind,
			priority: editReqPriority,
			labels: editReqLabels,
			target_repo_ids: editReqRepoIds,
			preferred_workflow_id: editReqWorkflowId,
			preferred_harness_id: editReqHarnessId
		});
		if (!built.ok) {
			editReqError = built.error;
			return;
		}
		if (!built.hasChanges) {
			closeEditQueuedModal(true);
			return;
		}
		editReqSaving = true;
		editReqError = null;
		try {
			const res = await missionStore.updateRequirement(reqId, built.patch);
			if (session !== editSessionId) return;
			if (res.ok) {
				editReqSaving = false;
				closeEditQueuedModal(true);
			} else {
				editReqError = res.error;
			}
		} finally {
			if (session === editSessionId) {
				editReqSaving = false;
			}
		}
	}

	async function handleArchiveEditQueued() {
		if (!editQueuedReq || editReqSaving) return;
		const reqId = editQueuedReq.id;
		const session = editSessionId;
		editReqSaving = true;
		editReqError = null;
		try {
			const res = await missionStore.updateRequirement(reqId, { archive: true });
			if (session !== editSessionId) return;
			if (res.ok) {
				editReqSaving = false;
				closeEditQueuedModal(true);
			} else {
				editReqError = res.error;
			}
		} finally {
			if (session === editSessionId) {
				editReqSaving = false;
			}
		}
	}

	function boardSnapshot() {
		const snapshot = missionStore.snapshot;
		if (showArchived || archivedRunCount === 0) return snapshot;
		return {
			...snapshot,
			runs: snapshot.runs.filter((r) => !isRunArchived(r))
		};
	}

	async function toggleArchiveRun(runId: string, unarchive: boolean) {
		if (archivingRunIds.has(runId)) return;
		const next = new Set(archivingRunIds);
		next.add(runId);
		archivingRunIds = next;
		try {
			await missionStore.archiveRun(runId, unarchive);
		} finally {
			const after = new Set(archivingRunIds);
			after.delete(runId);
			archivingRunIds = after;
		}
	}

	let launchOpen = $state(false);
	let createProjectOpen = $state(false);
	const noProjects = $derived(missionStore.snapshot.projects.length === 0);
	let projectName = $state('');
	let repoPath = $state('');
	let reqTitle = $state('');
	let stageId = $state('discover');
	let prompt = $state('');
	let launching = $state(false);

	// M1a/v2: Full Requirement launcher with Work Type + reactive Recommended-first Workflow selector & compact DAG
	let newReqOpen = $state(false);
	let selectedProjectId = $state('');
	let selectedRepoIds = $state<string[]>([]);
	let selectedWorkKind = $state<RequirementWorkKind>('story');
	let newWorkflowOverrideId = $state<string | null>(null);
	let selectedHarnessOverrideId = $state<string>('');
	let selectedTargetNodeRef = $state<string>('');
	let queuedHarnessOverrideId = $state<string>('');
	let newReqTitle = $state('');
	let resubmitParentRunId = $state<string | null>(null);
	let resubmitParentTitle = $state<string | null>(null);
	let resubmitNotes = $state('');
	let resubmitMissingRepos = $state<string[]>([]);
	let resubmitUnavailableWorkflowId = $state<string | null>(null);
	const resubmitNeedsWorkflowReplacement = $derived(
		resubmitUnavailableWorkflowId != null && !newWorkflowOverrideId
	);

	const newReqProjectDefaultHarness = $derived(
		missionStore.snapshot.projects.find((p) => p.id === selectedProjectId)?.default_harness_id ??
			null
	);
	const newReqEffectiveDefaultHarness = $derived(
		newReqProjectDefaultHarness || missionStore.snapshot.default_harness_id || 'pi-plain'
	);
	const queuedProjectDefaultHarness = $derived(
		missionStore.snapshot.projects.find((p) => p.id === startQueuedReq?.project_id)
			?.default_harness_id ?? null
	);
	const queuedEffectiveDefaultHarness = $derived(
		queuedProjectDefaultHarness || missionStore.snapshot.default_harness_id || 'pi-plain'
	);
	let newReqDescription = $state('');
	let newReqError = $state<string | null>(null);
	let startingReq = $state(false);
	let queueingReq = $state(false);

	// Start Queued Requirement modal (Pass 1 P1 #3 & #4: preserves unresolved preferred_workflow_id & reactive catalog loading!)
	let startQueuedReq = $state<Requirement | null>(null);
	let queuedRepoIds = $state<string[]>([]);
	let queuedWorkflowOverrideId = $state<string | null>(null);
	let queuedWorkflowPresetId = $state<string | null>(null);
	let queuedWorkflowParamOverrides = $state<Record<string, WorkflowParamValue>>({});
	let startingQueuedModal = $state(false);
	let startQueuedError = $state<string | null>(null);
	let backlogErrors = $state<Record<string, string>>({});

	// Track 2B (`fb-0960371b` & `fb-1bbd62e1`): Workflow parameters/presets + live per-repo DeliveryMode preview
	let newWorkflowPresetId = $state<string | null>(null);
	let newWorkflowParamOverrides = $state<Record<string, WorkflowParamValue>>({});
	let liveEffectiveDeliveryByRepo = $state<Record<string, EffectiveRepoDeliveryInfo>>({});
	const prPluginActive = $derived(isPrPluginActiveInSnapshot(missionStore.snapshot));

	const catalogReady = $derived(
		missionStore.staticMode ||
			(missionStore.connected && missionStore.workflowsLoaded && !missionStore.workflowsError)
	);
	const selectedProject = $derived(
		missionStore.snapshot.projects.find((p) => p.id === selectedProjectId) ?? null
	);
	const newSelection = $derived(
		resolveWorkflowSelection({
			explicitOverrideId: newWorkflowOverrideId,
			workKind: selectedWorkKind,
			storedPreferredId: null,
			projectDefaultId: selectedProject?.workflow_id ?? null,
			availableWorkflows: missionStore.workflows,
			catalogReady,
			allowLegacyV1: true
		})
	);
	const selectedWorkflowId = $derived(newSelection.effectiveId);
	const queuedProject = $derived(
		startQueuedReq
			? (missionStore.snapshot.projects.find((p) => p.id === startQueuedReq!.project_id) ?? null)
			: null
	);
	const queuedProjectRepos = $derived(
		startQueuedReq
			? missionStore.snapshot.repositories.filter((r) => r.project_id === startQueuedReq!.project_id)
			: []
	);
	const queuedSelection = $derived(
		startQueuedReq
			? resolveWorkflowSelection({
					explicitOverrideId: queuedWorkflowOverrideId,
					workKind: startQueuedReq.work_kind,
					storedPreferredId: startQueuedReq.preferred_workflow_id,
					projectDefaultId: queuedProject?.workflow_id ?? null,
					availableWorkflows: missionStore.workflows,
					catalogReady,
					allowLegacyV1: false
				})
			: null
	);
	const queuedWorkflowSpec = $derived(queuedSelection?.effectiveSpec ?? null);
	const queuedResolvedParams = $derived(
		queuedWorkflowSpec
			? resolveWorkflowParams(
					queuedWorkflowSpec,
					queuedProject?.workflow_param_defaults ?? {},
					startQueuedReq?.preferred_workflow_params ?? {},
					queuedWorkflowPresetId,
					queuedWorkflowParamOverrides
				)
			: {}
	);
	const queuedCompiledPreview = $derived(
		queuedWorkflowSpec ? previewCompiledWorkflow(queuedWorkflowSpec, queuedResolvedParams) : null
	);

	function selectWorkKind(kind: RequirementWorkKind) {
		selectedWorkKind = kind;
	}

	function openStartQueuedModal(req: Requirement) {
		startQueuedReq = req;
		const projRepos = missionStore.snapshot.repositories
			.filter((r) => r.project_id === req.project_id)
			.map((r) => r.id);
		queuedRepoIds = req.target_repo_ids.length > 0 ? [...req.target_repo_ids] : projRepos;
		queuedWorkflowOverrideId = null;
		queuedWorkflowPresetId = null;
		queuedWorkflowParamOverrides = {};
		queuedHarnessOverrideId = req.preferred_harness_id ?? '';
		startQueuedError = null;
	}

	function toggleQueuedRepo(repoId: string) {
		queuedRepoIds = queuedRepoIds.includes(repoId)
			? queuedRepoIds.filter((id) => id !== repoId)
			: [...queuedRepoIds, repoId];
	}

	async function handleConfirmStartQueued(e: SubmitEvent) {
		e.preventDefault();
		if (!startQueuedReq || !queuedSelection) return;
		if (!catalogReady) {
			startQueuedError =
				missionStore.workflowsError ?? 'Workflow catalog is still loading; please wait or retry.';
			return;
		}
		if (queuedSelection.unresolvedPreferredId && !queuedWorkflowOverrideId) {
			startQueuedError = `Preferred workflow "${queuedSelection.unresolvedPreferredId}" is not in the catalog. Select an explicit replacement workflow before starting.`;
			return;
		}
		if (queuedSelection.unresolvedProjectDefaultId && !queuedWorkflowOverrideId) {
			startQueuedError = `Project default workflow "${queuedSelection.unresolvedProjectDefaultId}" is not in the catalog. Select an explicit replacement workflow before starting.`;
			return;
		}
		if (queuedRepoIds.length === 0) {
			startQueuedError = 'Select at least one target repository before starting.';
			return;
		}
		if (!queuedSelection.effectiveId || !queuedWorkflowSpec) {
			startQueuedError = 'Select a valid workflow before starting.';
			return;
		}
		startingQueuedModal = true;
		startQueuedError = null;
		try {
			// Pass 1 P1 #3: When using the stored preference without override, pass `workflow_id: null` /
			// `workflow_yaml: null` so the daemon resolves the stored preferred workflow authoritatively.
			const useDaemonStoredPref = queuedSelection.usingStoredPreferredWithoutOverride;
			const resp = await factoryApi.startQueuedRequirement(startQueuedReq.id, {
				target_repo_ids: queuedRepoIds,
				workflow_id: useDaemonStoredPref ? null : queuedSelection.effectiveId,
				workflow_yaml: useDaemonStoredPref ? null : JSON.stringify(queuedWorkflowSpec),
				workflow_preset: queuedWorkflowPresetId ?? undefined,
				workflow_params:
					Object.keys(queuedWorkflowParamOverrides).length > 0
						? queuedWorkflowParamOverrides
						: undefined,
				delivery_override: null,
				skip_enqueue: false,
				harness_id: resolveQueuedStartHarnessId(
					queuedHarnessOverrideId,
					startQueuedReq.preferred_harness_id,
					queuedEffectiveDefaultHarness
				)
			});
			startQueuedReq = null;
			await missionStore.refreshState();
			await goto(`/runs/${resp.run_id}`);
		} catch (err) {
			startQueuedError =
				err instanceof Error ? err.message : 'Failed to start queued requirement.';
		} finally {
			startingQueuedModal = false;
		}
	}

	function queuedBacklogForProject(projectId: string) {
		const startedReqIds = new Set(missionStore.snapshot.runs.map((r) => r.requirement_id));
		return missionStore.snapshot.requirements.filter(
			(r) => r.project_id === projectId && r.status === 'queued' && !startedReqIds.has(r.id)
		);
	}

	async function handleQueueRequirement() {
		newReqError = null;
		if (!selectedProjectId) {
			newReqError = 'Select a project before queueing a requirement.';
			return;
		}
		if (!newReqTitle.trim()) {
			newReqError = 'Enter a requirement title first.';
			return;
		}
		if (selectedWorkflowId === 'default-sdlc-v1') {
			newReqError =
				'Queue to Backlog requires a Workflow v2 playbook. Select a v2 workflow above, or use Start Pipeline for legacy v1.';
			return;
		}
		if (!catalogReady || !selectedWorkflowSpec || selectedWorkflowSpec.stages.length === 0) {
			newReqError =
				missionStore.workflowsError ??
				'Workflow v2 catalog is still loading; wait for it to finish before queueing.';
			return;
		}
		queueingReq = true;
		try {
			await factoryApi.createRequirement({
				project_id: selectedProjectId,
				title: newReqTitle.trim(),
				description: newReqDescription.trim(),
				target_repo_ids: selectedRepoIds,
				work_kind: selectedWorkKind,
				priority: 'normal',
				labels: [],
				preferred_workflow_id: selectedWorkflowId,
				preferred_workflow_params:
					Object.keys(newResolvedParams).length > 0 ? newResolvedParams : undefined,
				preferred_harness_id: selectedHarnessOverrideId || undefined,
				external_ref: null,
				external_metadata_json: null
			});
			newReqOpen = false;
			newReqTitle = '';
			newReqDescription = '';
			newWorkflowPresetId = null;
			newWorkflowParamOverrides = {};
			await missionStore.refreshState();
		} catch (err) {
			newReqError = err instanceof Error ? err.message : 'Failed to queue requirement.';
		} finally {
			queueingReq = false;
		}
	}

	const projectRepos = $derived(
		missionStore.snapshot.repositories.filter((r) => r.project_id === selectedProjectId)
	);
	const selectedWorkflowSpec = $derived(newSelection.effectiveSpec);
	const newResolvedParams = $derived(
		selectedWorkflowSpec
			? resolveWorkflowParams(
					selectedWorkflowSpec,
					selectedProject?.workflow_param_defaults ?? {},
					{},
					newWorkflowPresetId,
					newWorkflowParamOverrides
				)
			: {}
	);
	const newCompiledPreview = $derived(
		selectedWorkflowSpec ? previewCompiledWorkflow(selectedWorkflowSpec, newResolvedParams) : null
	);

	// P1 #15: Reset parameter overrides cleanly whenever the active workflow ID changes in EITHER modal!
	let lastNewWfId = $state<string>('');
	$effect(() => {
		const id = selectedWorkflowId;
		if (id !== lastNewWfId) {
			lastNewWfId = id;
			newWorkflowPresetId = null;
			newWorkflowParamOverrides = {};
		}
	});
	let lastQueuedWfId = $state<string>('');
	$effect(() => {
		const id = queuedSelection?.effectiveId ?? '';
		if (id !== lastQueuedWfId) {
			lastQueuedWfId = id;
			queuedWorkflowPresetId = null;
			queuedWorkflowParamOverrides = {};
		}
	});

	// P2 #16: Fetch live per-repository effective DeliveryMode, immediately clearing stale cached
	// badges whenever project or workflow delivery mode changes!
	$effect(() => {
		const pid = startQueuedReq?.project_id ?? (newReqOpen ? selectedProjectId : '');
		const wfDelRaw = startQueuedReq
			? queuedCompiledPreview?.spec.delivery.delivery_mode
			: newCompiledPreview?.spec.delivery.delivery_mode;
		const wfDel = (wfDelRaw ?? 'auto') as RepositoryDeliveryMode;
		liveEffectiveDeliveryByRepo = {};
		if (!pid || missionStore.staticMode || !missionStore.connected) return;
		const ac = new AbortController();
		void factoryApi
			.getProjectEffectiveDelivery(pid, wfDel, undefined, ac.signal)
			.then((resp) => {
				if (ac.signal.aborted) return;
				const map: Record<string, EffectiveRepoDeliveryInfo> = {};
				for (const item of resp.repositories) map[item.repo_id] = item;
				liveEffectiveDeliveryByRepo = map;
			})
			.catch(() => {
				if (!ac.signal.aborted) {
					liveEffectiveDeliveryByRepo = {};
				}
			});
		return () => ac.abort();
	});

	function effectiveDeliveryLabelForRepo(
		repo: (typeof missionStore.snapshot.repositories)[number],
		wfDeliveryMode: RepositoryDeliveryMode | null | undefined
	): string {
		const live = liveEffectiveDeliveryByRepo[repo.id];
		const mode =
			live?.resolved_mode ??
			resolveEffectiveRepoDeliveryFallback(repo, wfDeliveryMode, prPluginActive);
		if (mode === 'local_merge') return 'local merge';
		if (mode === 'local_branch') return 'local branch';
		return 'remote PR';
	}
	const selectedWorkflowMeta = $derived(
		selectedWorkflowId === 'default-sdlc-v1'
			? LEGACY_V1_WORKFLOW_META
			: selectedWorkflowSpec
				? getWorkflowDisplayMeta(selectedWorkflowSpec)
				: null
	);
	const selectedWorkflowStages = $derived(
		selectedWorkflowSpec ? summarizeWorkflowStages(selectedWorkflowSpec) : null
	);
	const selectedWorkflowReady = $derived(
		newWorkflowOverrideId === 'default-sdlc-v1' ||
			(catalogReady &&
				Boolean(selectedWorkflowSpec && selectedWorkflowSpec.stages.length > 0) &&
				!newCompiledPreview?.previewError)
	);
	const canQueueRequirement = $derived(
		!queueingReq &&
			!startingReq &&
			Boolean(newReqTitle.trim()) &&
			selectedWorkflowId !== 'default-sdlc-v1' &&
			catalogReady &&
			Boolean(selectedWorkflowSpec && selectedWorkflowSpec.stages.length > 0) &&
			!newCompiledPreview?.previewError
	);

	function closeNewRequirementModal() {
		newReqOpen = false;
		newWorkflowPresetId = null;
		newWorkflowParamOverrides = {};
		if (resubmitParentRunId) {
			newReqTitle = '';
			newReqDescription = '';
			resubmitParentRunId = null;
			resubmitParentTitle = null;
			resubmitNotes = '';
			resubmitMissingRepos = [];
			resubmitUnavailableWorkflowId = null;
		}
		newReqError = null;
	}

	function openNewRequirementModal() {
		const firstProj = missionStore.snapshot.projects[0];
		selectedProjectId = firstProj?.id ?? '';
		selectedRepoIds = missionStore.snapshot.repositories
			.filter((r) => r.project_id === selectedProjectId)
			.map((r) => r.id);
		selectedWorkKind = 'story';
		newWorkflowOverrideId = null;
		newWorkflowPresetId = null;
		newWorkflowParamOverrides = {};
		selectedHarnessOverrideId = '';
		selectedTargetNodeRef = '';
		newReqTitle = '';
		newReqDescription = '';
		resubmitParentRunId = null;
		resubmitParentTitle = null;
		resubmitNotes = '';
		resubmitMissingRepos = [];
		resubmitUnavailableWorkflowId = null;
		newReqError = null;
		newReqOpen = true;
	}

	function openResubmitModal(parentRunId: string) {
		const parentRun = missionStore.snapshot.runs.find((r) => r.id === parentRunId);
		if (!parentRun) return;
		const parentReq = missionStore.snapshot.requirements.find(
			(r) => r.id === parentRun.requirement_id
		);
		const projId = parentReq?.project_id ?? missionStore.snapshot.projects[0]?.id ?? '';
		const projRepoIds = missionStore.snapshot.repositories
			.filter((r) => r.project_id === projId)
			.map((r) => r.id);
		const originalRepos =
			parentReq && parentReq.target_repo_ids.length > 0
				? parentReq.target_repo_ids
				: parentRun.workspace.repos.map((w) => w.repo_id);
		const preferredRepos = originalRepos.filter((id) => projRepoIds.includes(id));
		const missingRepos = originalRepos.filter((id) => !projRepoIds.includes(id));

		const wfAvailable =
			parentRun.workflow_id === 'default-sdlc-v1' ||
			missionStore.workflows.some((w) => w.id === parentRun.workflow_id);

		selectedProjectId = projId;
		// PR 3 P1 #5: NEVER silently broaden scope to all project repos if original targets are missing!
		selectedRepoIds = preferredRepos;
		resubmitMissingRepos = missingRepos;
		selectedWorkKind = parentReq?.work_kind ?? 'story';
		// PR 3 P1 #6: Surface unavailable custom/file-based predecessor workflows explicitly!
		newWorkflowOverrideId = wfAvailable ? parentRun.workflow_id : null;
		resubmitUnavailableWorkflowId = wfAvailable ? null : parentRun.workflow_id;
		selectedHarnessOverrideId = parentRun.harness_id || '';
		selectedTargetNodeRef = '';
		newReqTitle = parentReq?.title ?? parentRun.id;
		newReqDescription = parentReq?.description ?? '';
		resubmitParentRunId = parentRun.id;
		resubmitParentTitle = parentReq?.title ?? parentRun.id;
		resubmitNotes = '';
		newReqError = null;
		closeTaskDrawer();
		newReqOpen = true;
	}

	function selectProjectForReq(projectId: string) {
		selectedProjectId = projectId;
		newWorkflowPresetId = null;
		newWorkflowParamOverrides = {};
		selectedRepoIds = missionStore.snapshot.repositories
			.filter((r) => r.project_id === projectId)
			.map((r) => r.id);
	}

	function toggleRepoSelection(repoId: string) {
		selectedRepoIds = selectedRepoIds.includes(repoId)
			? selectedRepoIds.filter((id) => id !== repoId)
			: [...selectedRepoIds, repoId];
	}

	async function handleStartRequirement(e: SubmitEvent) {
		e.preventDefault();
		if (!selectedProjectId || selectedRepoIds.length === 0) return;
		if (resubmitUnavailableWorkflowId && !newWorkflowOverrideId) {
			newReqError = `Predecessor workflow "${resubmitUnavailableWorkflowId}" is not in the active workflow catalog. Select a replacement workflow above before resubmitting.`;
			return;
		}
		if (newSelection.unresolvedProjectDefaultId && !newWorkflowOverrideId) {
			newReqError = `Project default workflow "${newSelection.unresolvedProjectDefaultId}" is not in the catalog. Select an explicit replacement workflow before starting.`;
			return;
		}
		if (!selectedWorkflowReady) {
			newReqError =
				missionStore.workflowsError ??
				`Workflow specification for "${selectedWorkflowId}" has not finished loading yet.`;
			return;
		}
		startingReq = true;
		newReqError = null;
		try {
			// Reserve `workflow_yaml: null` strictly for explicit `default-sdlc-v1` (or Static Demo Mode)!
			const workflowYaml =
				selectedWorkflowId === 'default-sdlc-v1'
					? null
					: selectedWorkflowSpec && selectedWorkflowSpec.stages.length > 0
						? JSON.stringify(selectedWorkflowSpec)
						: null;
			const chosenNodeId = selectedTargetNodeRef.startsWith('node:')
				? selectedTargetNodeRef.slice(5)
				: undefined;
			const chosenNodeGroupId = selectedTargetNodeRef.startsWith('group:')
				? selectedTargetNodeRef.slice(6)
				: undefined;
			const finalDescription =
				resubmitParentRunId && resubmitNotes.trim()
					? `${newReqDescription.trimEnd()}\n\n## Follow-up Notes (from ${resubmitParentRunId})\n${resubmitNotes.trim()}`
					: newReqDescription;
			const runId = await missionStore.startRequirement({
				project_id: selectedProjectId,
				title: newReqTitle,
				description: finalDescription,
				target_repo_ids: selectedRepoIds,
				work_kind: selectedWorkKind,
				workflow_yaml: workflowYaml,
				workflow_id: selectedWorkflowId,
				workflow_preset: newWorkflowPresetId ?? undefined,
				workflow_params:
					Object.keys(newWorkflowParamOverrides).length > 0
						? newWorkflowParamOverrides
						: undefined,
				harness_id: selectedHarnessOverrideId || undefined,
				node_id: chosenNodeId,
				node_group_id: chosenNodeGroupId,
				parent_run_id: resubmitParentRunId ?? undefined
			});
			if (runId) {
				newReqOpen = false;
				newReqTitle = '';
				newReqDescription = '';
				resubmitParentRunId = null;
				resubmitParentTitle = null;
				resubmitNotes = '';
				resubmitMissingRepos = [];
				resubmitUnavailableWorkflowId = null;
				await goto(`/runs/${runId}`);
			} else {
				newReqError =
					missionStore.notice?.detail ??
					missionStore.notice?.title ??
					'Failed to start 6-stage requirement pipeline.';
			}
		} finally {
			startingReq = false;
		}
	}

	async function handleLaunch(e: SubmitEvent) {
		e.preventDefault();
		launching = true;
		try {
			const runId = await missionStore.launchStage({
				project_name: projectName.trim() || null,
				repo_path: repoPath,
				title: reqTitle,
				stage_id: stageId,
				persona_id: null,
				trust_project_pi: null,
				prompt
			});
			if (runId) {
				launchOpen = false;
				await goto(`/runs/${runId}`);
			}
		} finally {
			launching = false;
		}
	}
</script>

<div class="flex items-start gap-4">
<div class="min-w-0 flex-1 space-y-6">
	<div class="flex flex-wrap items-center justify-between gap-4">
		<div>
			<h1 class="text-lg font-semibold text-ctp-text">Parallel Swimlane Board</h1>
			<p class="text-xs text-ctp-subtext0">
				{missionStore.snapshot.projects.length} projects · {missionStore.snapshot.runs.length} runs ·
				{missionStore.snapshot.nodes.length} nodes
				{#if missionStore.staticMode || missionStore.snapshot.demo_mode}
					<span class="ml-1 text-ctp-lavender font-medium">(Demo Fixture Data)</span>
				{/if}
			</p>
		</div>

		<div class="flex flex-wrap items-center gap-2">
			{#if archivedRunCount > 0 || showArchived}
				<label
					class="flex items-center gap-1.5 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 text-[11px] text-ctp-subtext1 cursor-pointer"
				>
					<input type="checkbox" bind:checked={showArchived} class="accent-ctp-lavender" />
					Show archived ({archivedRunCount})
				</label>
			{/if}
			<div
				hidden={noProjects}
				class="inline-flex items-center rounded-md border border-ctp-surface1 bg-ctp-base p-0.5 text-[11px]"
				role="group"
				aria-label="Subtask card visibility"
			>
				<span class="px-2 text-[10px] uppercase tracking-wider text-ctp-overlay1">Subtasks:</span>
				{#each [
					{ id: 'selected', label: 'Selected Story' },
					{ id: 'all', label: 'All' },
					{ id: 'collapsed', label: 'Stories Only' }
				] as opt (opt.id)}
					<button
						type="button"
						aria-pressed={subtaskMode === opt.id}
						onclick={() => setSubtaskMode(opt.id as SubtaskDisplayMode)}
						class="rounded px-2 py-1 transition cursor-pointer {subtaskMode === opt.id
							? 'bg-ctp-teal/20 text-ctp-teal font-semibold'
							: 'text-ctp-subtext1 hover:text-ctp-text'}"
					>
						{opt.label}
					</button>
				{/each}
			</div>
			<button
				type="button"
				onclick={() => (launchOpen = true)}
				class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-2 text-xs font-medium text-ctp-text transition cursor-pointer"
			>
				Quick Single Stage
			</button>
			<button
				type="button"
				onclick={openNewRequirementModal}
				disabled={noProjects}
				class="rounded-md disabled:opacity-45 disabled:cursor-not-allowed bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text shadow transition cursor-pointer"
			>
				+ New Requirement (6-Stage DAG)
			</button>
		</div>
	</div>

	{#if noProjects}
		<section class="rounded-xl border border-ctp-surface1 bg-ctp-mantle p-6 space-y-4 text-xs text-ctp-subtext1">
			<h2 class="text-base font-semibold text-ctp-text">Start with a Git repository</h2>
			<p>Add a local checkout or remote Git URL to create your first project. Then start a requirement and follow its progress here.</p>
			<div class="flex flex-wrap items-center gap-4">
				<button
					type="button"
					disabled={!missionStore.connected}
					onclick={() => (createProjectOpen = true)}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-2 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed"
				>
					+ Add Your First Project
				</button>
				<a class="text-ctp-lavender hover:underline" href="/hub?tab=projects">Project settings</a>
			</div>
			<p>From your checkout: <code class="rounded bg-ctp-base px-2 py-1">factory project add .</code></p>
			<button type="button" class="text-ctp-lavender hover:underline cursor-pointer" onclick={() => missionStore.enableStaticDemoMode()}>
				Preview in Static Demo Mode
			</button>
		</section>
	{/if}
	<CreateProjectModal open={createProjectOpen} onClose={() => (createProjectOpen = false)} />

	{#each swimlanes as lane (lane.project.id)}
		{@const visibleSubCardsByCol = buildVisibleSubCardsByColumn({
			lane,
			mode: subtaskMode,
			selectedRunId: activeDrawerRunId,
			manuallyExpandedRunIds,
			manuallyCollapsedRunIds
		})}
		<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-hidden">
			<div
				class="px-4 py-2.5 border-b border-ctp-surface0 bg-ctp-base/70 flex items-center justify-between"
			>
				<div class="flex flex-wrap items-center gap-3">
					<h2 class="text-sm font-semibold text-ctp-text">{lane.project.name}</h2>
					<span class="text-[11px] font-mono text-ctp-overlay1">{lane.project.workflow_id}</span>
					<label class="inline-flex items-center gap-1.5 text-[11px] text-ctp-subtext0">
						<span>Harness:</span>
						<select
							aria-label={`Default harness for ${lane.project.name}`}
							disabled={!missionStore.canMutate}
							value={lane.project.default_harness_id ?? ''}
							onchange={(ev) => {
								const val = (ev.currentTarget as HTMLSelectElement).value;
								void missionStore.updateProjectHarness(lane.project.id, val || null);
							}}
							class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 font-mono text-[11px] text-ctp-text disabled:opacity-50"
						>
							<option value="">
								Inherit ({missionStore.snapshot.default_harness_id || 'pi-plain'})
							</option>
							{#each missionStore.snapshot.harness_profiles ?? [] as hp (hp.id)}
								<option value={hp.id} disabled={!isWorkflowExecutableHarness(hp)}>
									{hp.id}{isWorkflowExecutableHarness(hp) ? '' : ' (Rex test only)'}
								</option>
							{/each}
						</select>
					</label>
					<button
						type="button"
						onclick={() => (readmeModalProject = { id: lane.project.id, name: lane.project.name })}
						class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
					>
						README
					</button>
					<button
						type="button"
						onclick={() =>
							(testThisModalProject = { id: lane.project.id, name: lane.project.name })}
						class="rounded border border-ctp-teal/50 bg-ctp-teal/12 hover:bg-ctp-teal/22 px-2 py-0.5 text-[11px] font-medium text-ctp-teal cursor-pointer"
					>
						Test This ↗
					</button>
					<a
						href={`/hub?tab=projects&project=${encodeURIComponent(lane.project.id)}`}
						class="text-[11px] text-ctp-lavender hover:underline"
					>
						Settings →
					</a>
				</div>
				<div class="flex items-center gap-2 text-xs">
					<span class="text-ctp-subtext0">{lane.totalRuns} runs</span>
					{#if lane.attentionCount > 0}
						<span
							class="rounded-full border border-ctp-yellow/50 bg-ctp-yellow/18 px-2 py-0.5 text-[11px] font-medium text-ctp-status-yellow"
						>
							{lane.attentionCount} attention
						</span>
					{/if}
				</div>
			</div>

			<div
				class="grid {activeDrawerRunId
					? 'grid-cols-1 md:grid-cols-3 xl:grid-cols-4 2xl:grid-cols-7'
					: 'grid-cols-1 md:grid-cols-4 xl:grid-cols-7'} divide-y md:divide-y-0 md:divide-x divide-ctp-surface0"
			>
				{#each KANBAN_COLUMNS as col (col.id)}
					{@const cards = lane.byColumn[col.id] ?? []}
					{@const subCards = visibleSubCardsByCol[col.id] ?? []}
					{@const backlogItems = col.id === 'intake' ? queuedBacklogForProject(lane.project.id) : []}
					<div class="p-2.5 min-h-[140px] flex flex-col gap-2">
						<div class="flex items-center justify-between px-1">
							<span class="text-[11px] font-medium uppercase tracking-wider text-ctp-subtext0">
								{col.label}
							</span>
							{#if cards.length + subCards.length + backlogItems.length > 0}
								<span class="text-[10px] font-mono text-ctp-overlay1">
									{cards.length + backlogItems.length}{#if subCards.length > 0}
										<span class="text-ctp-teal">+{subCards.length}</span>
									{/if}
								</span>
							{/if}
						</div>

						{#each backlogItems as queued (queued.id)}
							{@const qKind = getWorkKindMeta(queued.work_kind)}
							<div
								class="rounded-lg border border-ctp-lavender/40 bg-ctp-base/80 p-2.5 space-y-2 transition"
							>
								<div class="text-xs font-medium text-ctp-text leading-snug line-clamp-2">
									{queued.title}
								</div>
								<div class="flex flex-wrap items-center gap-1 text-[10px]">
									<span
										class="rounded border px-1.5 py-0.5 font-mono text-[9px] uppercase {qKind.badgeClass}"
									>
										{qKind.label}
									</span>
									<span
										class="rounded border border-ctp-lavender/40 bg-ctp-lavender/15 px-1.5 py-0.5 font-mono text-[9px] uppercase text-ctp-lavender"
									>
										queued
									</span>
									{#if queued.external_ref?.external_key}
										{#if queued.external_ref.external_url?.startsWith('https://')}
											<a
												href={queued.external_ref.external_url}
												target="_blank"
												rel="noopener noreferrer"
												class="font-mono text-ctp-blue hover:underline"
											>
												{queued.external_ref.external_key}
											</a>
										{:else}
											<span class="font-mono text-ctp-subtext0">
												{queued.external_ref.external_key}
											</span>
										{/if}
									{/if}
								</div>
								{#if backlogErrors[queued.id]}
									<div
										class="rounded border border-ctp-red/50 bg-ctp-red/15 px-2 py-1 text-[10px] text-ctp-status-red"
									>
										{backlogErrors[queued.id]}
									</div>
								{/if}
								<div class="flex items-center gap-1.5">
									{#if missionStore.canMutate}
										<button
											type="button"
											onclick={(e) =>
												openEditQueuedModal(queued, e.currentTarget as HTMLElement)}
											class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
										>
											Edit
										</button>
									{/if}
									{#if !missionStore.staticMode}
										<button
											type="button"
											onclick={() => openStartQueuedModal(queued)}
											class="flex-1 rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2 py-1 text-[11px] font-semibold text-ctp-action-primary-text cursor-pointer"
										>
											Review &amp; Start…
										</button>
									{/if}
								</div>
							</div>
						{/each}

						{#each cards as card (card.run.id)}
							{@const cKind = card.requirement ? getWorkKindMeta(card.requirement.work_kind) : null}
							{@const runAttempts = missionStore.snapshot.stage_attempts
								.filter((a) => a.run_id === card.run.id)
								.sort((a, b) => a.started_at_ms - b.started_at_ms)}
							{@const summary = buildTaskDisplaySummary({
								run: card.run,
								requirement: card.requirement,
								activePlan: card.activePlan,
								changes: card.changes,
								attempts: runAttempts,
								pendingGates: card.pendingGates,
								personas: missionStore.snapshot.personas,
								hasConflict: card.hasConflict
							})}
							{@const isSelected = activeDrawerRunId === card.run.id}
							{@const cardChildren = missionStore.snapshot.runs.filter(
								(r) => r.parent_run_id === card.run.id
							)}
							<div
								class="rounded-lg border p-2.5 space-y-2 transition {isSelected
									? 'border-ctp-lavender bg-ctp-base ring-1 ring-ctp-lavender/40 shadow-sm'
									: card.needsAttention
										? 'border-ctp-yellow/60 bg-ctp-base shadow-sm'
										: 'border-ctp-surface0 bg-ctp-base/75 hover:border-ctp-surface1'}"
							>
								<button
									type="button"
									onclick={() => openTaskDrawer(card.run.id)}
									class="w-full text-left space-y-2 cursor-pointer"
								>
									<div class="flex items-start justify-between gap-1.5">
										<span class="text-xs font-semibold text-ctp-text leading-snug line-clamp-2">
											{card.requirement?.title ?? card.run.id}
										</span>
										{#if cKind}
											<span
												class="shrink-0 rounded border px-1.5 py-0.2 font-mono text-[9px] uppercase {cKind.badgeClass}"
											>
												{cKind.label}
											</span>
										{/if}
									</div>

									<!-- Human-first plain-English status line -->
									<p class="text-[11px] text-ctp-subtext1 leading-snug line-clamp-2">
										{summary.headline}
									</p>

									<!-- Compact progress bar + friendly stage label -->
									<div class="space-y-1">
										<div class="flex items-center justify-between gap-1 text-[10px]">
											<span class="text-ctp-subtext0 truncate">{summary.stageDisplay}</span>
											<span class="shrink-0 text-[9.5px] text-ctp-overlay1">
												{summary.progress.percent}%
											</span>
										</div>
										<div class="h-1 w-full overflow-hidden rounded-full bg-ctp-surface0">
											<div
												class="h-full rounded-full transition-all {card.run.status ===
													'needs_intervention' || card.run.status === 'failed'
													? 'bg-ctp-red'
													: card.run.status === 'completed'
														? 'bg-ctp-green'
														: 'bg-ctp-lavender'}"
												style="width: {summary.progress.percent}%"
											></div>
										</div>
									</div>

									{#if summary.attentionBadge || card.run.parent_run_id || isRunArchived(card.run)}
										<div class="flex flex-wrap items-center gap-1">
											{#if summary.attentionBadge}
												<span
													class="inline-flex items-center rounded border px-1.5 py-0.5 text-[10px] font-semibold {attentionBadgeClasses(
														summary.attentionBadge.tone
													)}"
												>
													{summary.attentionBadge.label}
												</span>
											{/if}
											{#if isRunArchived(card.run)}
												<span
													class="inline-flex items-center rounded border border-ctp-surface2 bg-ctp-surface0 px-1.5 py-0.5 text-[9.5px] font-medium text-ctp-subtext0"
												>
													Archived
												</span>
											{/if}
										</div>
									{/if}
								</button>

								{#if isRunWaitingWithoutPrSensor(missionStore.snapshot, card.run)}
									<div class="pt-0.5">
										<PrSensorWarningBanner compact />
									</div>
								{/if}

								{#if card.run.parent_run_id || cardChildren.length > 0}
									<div class="flex flex-wrap items-center gap-1 pt-0.5">
										{#if card.run.parent_run_id}
											<button
												type="button"
												onclick={() => openTaskDrawer(card.run.parent_run_id!)}
												class="inline-flex items-center rounded border border-ctp-lavender/40 bg-ctp-lavender/12 hover:bg-ctp-lavender/20 px-1.5 py-0.5 text-[9.5px] font-medium text-ctp-lavender cursor-pointer"
												title={`Inspect predecessor run ${card.run.parent_run_id}`}
											>
												← Predecessor
											</button>
										{/if}
										{#if cardChildren.length > 0}
											<button
												type="button"
												onclick={() => openTaskDrawer(cardChildren[0].id)}
												class="inline-flex items-center rounded border border-ctp-sapphire/40 bg-ctp-sapphire/12 hover:bg-ctp-sapphire/20 px-1.5 py-0.5 text-[9.5px] font-medium text-ctp-sapphire cursor-pointer"
												title={`Inspect follow-up run ${cardChildren[0].id}`}
											>
												→ {cardChildren.length} follow-up{cardChildren.length === 1 ? '' : 's'}
											</button>
										{/if}
									</div>
								{/if}

								{#if card.subCards.length > 1}
									{@const cardIsTerminal =
										card.run.status === 'completed' ||
										card.run.status === 'failed' ||
										card.run.status === 'cancelled'}
									{@const subtasksVisible = shouldShowSubtasksForRun({
										runId: card.run.id,
										subCardCount: card.subCards.length,
										mode: subtaskMode,
										selectedRunId: activeDrawerRunId,
										manuallyExpandedRunIds,
										manuallyCollapsedRunIds,
										isTerminalRun: cardIsTerminal
									})}
									<div class="flex items-center justify-between gap-1 pt-0.5">
										<button
											type="button"
											onclick={() => toggleStorySubtasks(card.run.id, subtasksVisible)}
											aria-expanded={subtasksVisible}
											class="inline-flex items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-[9.5px] transition cursor-pointer {subtasksVisible
												? 'border-ctp-teal/60 bg-ctp-teal/15 text-ctp-teal font-semibold'
												: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1 hover:text-ctp-text'}"
											title="Show or hide this Story's Change sub-cards across their individual columns"
										>
											<span>
												{card.mergedChangeCount}/{card.subCards.length} subtasks
											</span>
											<span>{subtasksVisible ? '▴' : '▾'}</span>
										</button>
									</div>
								{/if}

								<div class="flex flex-wrap items-center justify-between gap-1 pt-1 border-t border-ctp-surface0">
									<button
										type="button"
										onclick={() => openTaskDrawer(card.run.id)}
										class="text-[11px] text-ctp-lavender hover:underline font-medium cursor-pointer"
									>
										Details →
									</button>
									<div class="flex flex-wrap items-center gap-1.5">
										{#if (card.run.status === 'completed' || card.run.status === 'failed' || card.run.status === 'cancelled') && missionStore.canMutate}
											{@const cardArchived = isRunArchived(card.run)}
											<button
												type="button"
												disabled={archivingRunIds.has(card.run.id)}
												onclick={() => void toggleArchiveRun(card.run.id, cardArchived)}
												class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-1.5 py-0.5 text-[10px] text-ctp-subtext1 hover:text-ctp-text disabled:opacity-40 cursor-pointer"
												title={cardArchived
													? 'Restore this run to the active DONE column'
													: 'Archive this finished run from the Board'}
											>
												{cardArchived ? 'Restore' : 'Archive'}
											</button>
											<button
												type="button"
												onclick={() => openResubmitModal(card.run.id)}
												class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/20 px-1.5 py-0.5 text-[10px] font-medium text-ctp-lavender cursor-pointer"
												title="Resubmit as a new linked follow-up run"
											>
												Resubmit
											</button>
										{/if}
										<a
											href="/runs/{card.run.id}"
											class="text-[10px] text-ctp-subtext0 hover:text-ctp-text hover:underline"
											title="Open full task view"
										>
											Full →
										</a>
										{#if card.latestAttempt?.mux_handle && isLiveAttemptStatus(card.latestAttempt.status) && missionStore.canFocusRex}
											<button
												type="button"
												onclick={() => void missionStore.focusRex(card.latestAttempt!.id)}
												class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-1.5 py-0.5 text-[10px] font-mono text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
												title="Switch connected Rex client directly to this agent pane"
											>
												Rex ↗
											</button>
										{/if}
									</div>
								</div>
							</div>
						{/each}

						<!-- Phase C2 (Item #7 / fb-59f4c4b2) + Phase D3 (#17): Slanted / chamfered Change sub-cards with subtask-level Rex ↗ -->
						{#each subCards as sub (sub.change.id)}
							{@const isParentSelected = activeDrawerRunId === sub.parentRunId}
							{@const liveSubAttempt =
								sub.latestAttempt && getAttemptTerminalState(sub.latestAttempt) === 'live'
									? sub.latestAttempt
									: null}
							<div
								style="clip-path: polygon(10px 0, 100% 0, 100% calc(100% - 10px), calc(100% - 10px) 100%, 0 100%, 0 10px);"
								class="w-full text-left border-l-[3px] border border-ctp-surface1/90 px-2.5 py-2 space-y-1 transition {sub.hasConflict || sub.change.status === 'needs_intervention'
									? 'border-l-ctp-red bg-ctp-red/8 hover:bg-ctp-red/14'
									: sub.change.status === 'merged'
										? 'border-l-ctp-green bg-ctp-green/8 hover:bg-ctp-green/14'
										: sub.isQueued
											? 'border-l-ctp-overlay1 bg-ctp-base/60 hover:bg-ctp-base/90 opacity-85'
											: isParentSelected
												? 'border-l-ctp-teal bg-ctp-teal/12 hover:bg-ctp-teal/18'
												: 'border-l-ctp-teal/70 bg-ctp-base/80 hover:bg-ctp-base'}"
							>
								<button
									type="button"
									onclick={() => openTaskDrawer(sub.parentRunId)}
									class="w-full text-left space-y-1 cursor-pointer"
								>
									<div class="flex items-center justify-between gap-1 text-[9.5px] font-mono text-ctp-overlay1">
										<span class="truncate">↳ {sub.parentRunTitle}</span>
										<span class="shrink-0 text-ctp-teal font-semibold">
											{sub.index}/{sub.totalChanges}
										</span>
									</div>
									<div class="text-[11px] font-semibold text-ctp-text leading-snug line-clamp-2">
										{sub.change.title}
									</div>
								</button>
								<div class="flex flex-wrap items-center justify-between gap-1 text-[10px]">
									<span class="font-mono text-ctp-subtext0 truncate">{sub.stageLabel}</span>
									<div class="flex items-center gap-1 shrink-0">
										{#if liveSubAttempt && missionStore.canFocusRex}
											<button
												type="button"
												onclick={(e) => {
													e.stopPropagation();
													void missionStore.focusRex(liveSubAttempt.id);
												}}
												title={`Focus Rex pane for ${sub.change.slug} (${liveSubAttempt.stage_id})`}
												class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/28 px-1.5 py-0.2 font-mono text-[9.5px] font-semibold text-ctp-lavender cursor-pointer"
											>
												Rex ↗
											</button>
										{/if}
										{#if sub.isQueued}
											<span class="rounded border border-ctp-surface2 bg-ctp-surface0 px-1 py-0.2 font-mono text-[9px] uppercase text-ctp-subtext0">
												queued
											</span>
										{:else if sub.hasConflict}
											<span class="rounded border border-ctp-red/50 bg-ctp-red/15 px-1 py-0.2 font-mono text-[9px] uppercase text-ctp-status-red">
												conflict
											</span>
										{:else if sub.change.status === 'merged'}
											<span class="rounded border border-ctp-green/50 bg-ctp-green/15 px-1 py-0.2 font-mono text-[9px] uppercase text-ctp-status-green">
												merged
											</span>
										{/if}
										{#each sub.prs.filter((p) => p.pr_number !== null) as pr (pr.id)}
											<span class="font-mono text-[9.5px] text-ctp-blue">
												#{pr.pr_number}
											</span>
										{/each}
									</div>
								</div>
							</div>
						{/each}
					</div>
				{/each}
			</div>
		</section>
	{/each}
</div>

{#if activeDrawerRunId}
	<TaskSideDrawer
		runId={activeDrawerRunId}
		onClose={closeTaskDrawer}
		onSelectRun={openTaskDrawer}
		onResubmit={openResubmitModal}
	/>
{/if}

{#if readmeModalProject}
	<ProjectReadmeModal
		open={true}
		projectId={readmeModalProject.id}
		projectName={readmeModalProject.name}
		onClose={() => (readmeModalProject = null)}
	/>
{/if}

{#if testThisModalProject}
	<TestThisModal
		open={true}
		projectId={testThisModalProject.id}
		projectName={testThisModalProject.name}
		onClose={() => (testThisModalProject = null)}
	/>
{/if}
</div>

{#if newReqOpen}
	<div class="fixed inset-0 z-50 flex items-center justify-center bg-ctp-crust/80 backdrop-blur-xs p-4">
		<div class="w-full max-w-2xl max-h-[92vh] overflow-y-auto rounded-xl border border-ctp-surface1 bg-ctp-mantle shadow-2xl">
			<div class="px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between">
				<div>
					<h2 class="text-sm font-semibold text-ctp-text">
						{resubmitParentRunId ? 'Resubmit Task as Linked Follow-up' : 'Start New Requirement'}
					</h2>
					<p class="text-xs text-ctp-subtext0">
						{#if resubmitParentRunId}
							Creates a new immutable Requirement + Run linked to predecessor
							<code class="font-mono text-ctp-lavender">{resubmitParentTitle ?? resubmitParentRunId}</code>.
						{:else}
							Creates isolated git worktrees (<code class="font-mono">factory/&lt;slug&gt;</code>) and runs
							the selected Workflow v2 playbook across your target repositories.
						{/if}
					</p>
				</div>
				<button
					type="button"
					onclick={closeNewRequirementModal}
					class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			<form onsubmit={handleStartRequirement} class="p-5 space-y-3 text-xs">
				{#if newReqError}
					<div
						class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red"
					>
						{newReqError}
					</div>
				{/if}
				{#if resubmitUnavailableWorkflowId && !newWorkflowOverrideId}
					<div
						class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow"
					>
						Predecessor workflow <code class="font-mono">{resubmitUnavailableWorkflowId}</code> is not in
						the active workflow catalog. Select an explicit replacement workflow below before resubmitting.
					</div>
				{/if}
				{#if resubmitMissingRepos.length > 0}
					<div
						class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow"
					>
						Original repository target{resubmitMissingRepos.length === 1 ? '' : 's'} no longer registered in
						this project (<code class="font-mono">{resubmitMissingRepos.join(', ')}</code>). Confirm or select
						your replacement target repositories below.
					</div>
				{/if}
				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Project</span>
					<select
						value={selectedProjectId}
						disabled={resubmitParentRunId != null}
						onchange={(e) => selectProjectForReq((e.currentTarget as HTMLSelectElement).value)}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text disabled:opacity-60"
					>
						{#each missionStore.snapshot.projects as proj (proj.id)}
							<option value={proj.id}>{proj.name} ({proj.slug})</option>
						{/each}
					</select>
				</label>

				<div class="space-y-1.5">
					<span class="text-ctp-subtext0 block">Work Type</span>
					<div class="grid grid-cols-2 sm:grid-cols-4 gap-1.5">
						{#each REQUIREMENT_WORK_KINDS as wk (wk.kind)}
							{@const active = selectedWorkKind === wk.kind}
							<button
								type="button"
								aria-pressed={active}
								onclick={() => selectWorkKind(wk.kind)}
								class="text-left rounded-md border px-2.5 py-1.5 transition cursor-pointer {active
									? wk.badgeClass
									: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0 hover:border-ctp-surface2'}"
							>
								<div class="font-semibold text-[11px]">{wk.label}</div>
								<div class="text-[9.5px] opacity-85 truncate">{wk.shortHint}</div>
							</button>
						{/each}
					</div>
				</div>

				<div class="space-y-2">
					{#if newSelection.unresolvedProjectDefaultId && !newWorkflowOverrideId}
						<div class="rounded-md border border-ctp-yellow/55 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow">
							Project default workflow <code class="font-mono font-semibold">{newSelection.unresolvedProjectDefaultId}</code>
							is no longer available in the loaded catalog. Choose an explicit replacement workflow below before starting.
						</div>
					{/if}
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Workflow</span>
						<select
							value={resubmitNeedsWorkflowReplacement ? '' : selectedWorkflowId}
							onchange={(e) => {
								const val = (e.currentTarget as HTMLSelectElement).value;
								newWorkflowOverrideId = val || null;
							}}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						>
							{#if resubmitNeedsWorkflowReplacement || !selectedWorkflowId}
								<option value="">
									{#if resubmitNeedsWorkflowReplacement}
										— Select replacement for unavailable predecessor workflow "{resubmitUnavailableWorkflowId}" —
									{:else if newSelection.unresolvedProjectDefaultId && !newWorkflowOverrideId}
										— Select replacement for unavailable project default "{newSelection.unresolvedProjectDefaultId}" —
									{:else if missionStore.workflowsError}
										— Workflow catalog unavailable (retry below) —
									{:else}
										— Loading workflows… —
									{/if}
								</option>
							{/if}
							{#if newSelection.recommendedSpec}
								{@const recMeta = getWorkflowDisplayMeta(newSelection.recommendedSpec)}
								<optgroup label="Recommended for {getWorkKindMeta(selectedWorkKind).label}">
									<option value={newSelection.recommendedSpec.id}>
										★ {newSelection.recommendedSpec.id} — {recMeta.summary}
									</option>
								</optgroup>
							{/if}
							{#each newSelection.groupedWithoutRecommended as sec (sec.group)}
								<optgroup label={sec.title}>
									{#each sec.workflows as wf (wf.id)}
										{@const meta = getWorkflowDisplayMeta(wf)}
										<option value={wf.id}>
											{wf.id} ({wf.delivery.branch_strategy}) — {meta.summary}
										</option>
									{/each}
								</optgroup>
							{/each}
							<optgroup label="Legacy">
								<option value="default-sdlc-v1">
									default-sdlc-v1 — {LEGACY_V1_WORKFLOW_META.summary}
								</option>
							</optgroup>
						</select>
					</label>

					{#if selectedWorkflowMeta}
						<div class="rounded-lg border border-ctp-surface1 bg-ctp-base/90 p-3 space-y-2.5">
							<div class="flex flex-wrap items-center justify-between gap-2">
								<span class="font-mono text-[11px] font-semibold text-ctp-lavender">
									{selectedWorkflowId}
								</span>
								{#if selectedWorkflowSpec && selectedWorkflowStages}
									<div class="flex flex-wrap items-center gap-1.5 text-[10px] font-mono text-ctp-subtext0">
										<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5">
											{selectedWorkflowSpec.delivery.branch_strategy === 'stacked' ? 'stacked PRs' : 'rebase on main'}
										</span>
										{#if selectedWorkflowStages.changeExecutionMode}
											<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5">
												{selectedWorkflowStages.changeExecutionMode === 'dependency_dag' ? 'parallel DAG' : 'sequential'}
											</span>
										{/if}
										<span>
											{selectedWorkflowStages.outerCount} outer · {selectedWorkflowStages.humanGateCount} gate{selectedWorkflowStages.humanGateCount === 1 ? '' : 's'}
										</span>
									</div>
								{/if}
							</div>
							<p class="text-[11px] text-ctp-text leading-snug">
								<span class="font-semibold text-ctp-subtext0">Summary:</span>
								{selectedWorkflowMeta.summary}
							</p>
							{#if selectedWorkflowMeta.bestUse}
								<p class="rounded-md border border-ctp-teal/35 bg-ctp-teal/10 px-2.5 py-1.5 text-[11px] text-ctp-text leading-snug">
									<span class="font-semibold text-ctp-teal">Best use:</span>
									{selectedWorkflowMeta.bestUse}
								</p>
							{/if}
							{#if selectedWorkflowSpec && newCompiledPreview}
								<WorkflowParamsPicker
									workflow={selectedWorkflowSpec}
									values={newResolvedParams}
									activePresetId={newWorkflowPresetId}
									skippedStageIds={newCompiledPreview.skippedStageIds}
									onSelectPreset={(pid) => {
										newWorkflowPresetId = newWorkflowPresetId === pid ? null : pid;
										newWorkflowParamOverrides = {};
									}}
									onChangeParam={(k, v) => {
										newWorkflowParamOverrides = { ...newWorkflowParamOverrides, [k]: v };
									}}
								/>
								{#if newCompiledPreview.previewError}
									<div
										role="alert"
										class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red"
									>
										Invalid workflow parameter configuration: {newCompiledPreview.previewError}
									</div>
								{:else}
									<WorkflowStepsDag workflow={newCompiledPreview.spec} compact={true} />
								{/if}
							{/if}
						</div>
					{/if}
				</div>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Target Harness (pins this Run; defaults to Project / Factory Default)</span>
					<select
						bind:value={selectedHarnessOverrideId}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
					>
						<option value="">
							Default ({newReqEffectiveDefaultHarness}{newReqProjectDefaultHarness ? ' — project default' : ' — factory default'})
						</option>
						{#each missionStore.snapshot.harness_profiles ?? [] as hp (hp.id)}
							<option value={hp.id} disabled={!isWorkflowExecutableHarness(hp)}>
								{hp.name} ({hp.id} · {hp.kind}){isWorkflowExecutableHarness(hp) ? '' : ' — Rex test only'}
							</option>
						{/each}
					</select>
				</label>

				{#if (missionStore.snapshot.node_groups ?? []).length > 0 || missionStore.snapshot.nodes.length > 1}
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Target Node / Node Group (pins Run to one Node for its lifetime)</span>
						<select
							bind:value={selectedTargetNodeRef}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
						>
							<option value="">Default (active local node)</option>
							{#each missionStore.snapshot.node_groups ?? [] as ng (ng.id)}
								<option value={`group:${ng.id}`}>
									Group: {ng.name} ({ng.id} · {ng.node_ids.length} node(s))
								</option>
							{/each}
							{#each missionStore.snapshot.nodes as n (n.id)}
								<option value={`node:${n.id}`}>
									Node: {n.label} ({n.id} · {n.transport_kind})
								</option>
							{/each}
						</select>
					</label>
				{/if}

				<div class="space-y-1.5">
					<span class="text-ctp-subtext0 block">Target Repositories (1..N isolated worktrees)</span>
					<div class="grid sm:grid-cols-2 gap-1.5">
						{#each projectRepos as repo (repo.id)}
							{@const checked = selectedRepoIds.includes(repo.id)}
							{@const delLabel = effectiveDeliveryLabelForRepo(
								repo,
								newCompiledPreview?.spec.delivery.delivery_mode
							)}
							<button
								type="button"
								onclick={() => toggleRepoSelection(repo.id)}
								class="text-left rounded-md border px-2.5 py-2 transition cursor-pointer {checked
									? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
									: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
							>
								<div class="flex items-center justify-between gap-1 font-mono font-medium">
									<span>{checked ? '☑' : '☐'} {repo.slug}</span>
									<span class="rounded bg-ctp-mantle/80 px-1.5 py-0.2 text-[9px] text-ctp-sky">
										{delLabel}
									</span>
								</div>
								<div class="text-[10px] text-ctp-overlay1 truncate">{repo.local_path}</div>
							</button>
						{/each}
					</div>
				</div>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Requirement Title</span>
					<input
						type="text"
						bind:value={newReqTitle}
						placeholder="Describe the desired outcome"
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Requirement Description</span>
					<textarea
						bind:value={newReqDescription}
						rows="4"
						placeholder="Describe scope, acceptance criteria, and any architectural constraints..."
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					></textarea>
				</label>

				{#if resubmitParentRunId}
					<label class="space-y-1 block">
						<span class="text-ctp-lavender font-medium">
							Follow-up Notes (optional — appended to description)
						</span>
						<textarea
							bind:value={resubmitNotes}
							rows="2"
							placeholder="What should change or build on top of the previous run?"
							class="w-full rounded-md border border-ctp-lavender/40 bg-ctp-base px-3 py-2 text-ctp-text"
						></textarea>
					</label>
				{/if}

				{#if !selectedWorkflowReady}
					<div
						class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow flex items-center justify-between gap-2"
					>
						<span>
							{#if missionStore.workflowsError}
								Failed to load live Workflow v2 catalog: {missionStore.workflowsError}
							{:else}
								Loading live Workflow v2 specification for <code>{selectedWorkflowId}</code>…
							{/if}
						</span>
						<button
							type="button"
							onclick={() => void missionStore.loadWorkflowCatalog()}
							class="rounded border border-ctp-yellow/50 px-2 py-0.5 text-[11px] font-semibold hover:bg-ctp-yellow/20 cursor-pointer"
						>
							Retry
						</button>
					</div>
				{/if}

				{#if selectedWorkflowId === 'default-sdlc-v1'}
					<p class="text-[11px] text-ctp-subtext0">
						Queue to Backlog requires a Workflow v2 playbook (select a v2 workflow above, or click
						<strong>Start Pipeline</strong> for legacy <code>default-sdlc-v1</code>).
					</p>
				{/if}

				<div class="flex justify-end gap-2 pt-2">
					<button
						type="button"
						onclick={closeNewRequirementModal}
						class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
					>
						Cancel
					</button>
					{#if !resubmitParentRunId}
						<button
							type="button"
							disabled={!canQueueRequirement}
							onclick={() => void handleQueueRequirement()}
							class="rounded-md border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 disabled:opacity-40 px-3 py-1.5 font-medium text-ctp-lavender cursor-pointer"
						>
							{queueingReq ? 'Queueing...' : 'Queue to Backlog'}
						</button>
					{/if}
					<button
						type="submit"
						disabled={startingReq ||
							queueingReq ||
							selectedRepoIds.length === 0 ||
							!selectedWorkflowReady ||
							resubmitNeedsWorkflowReplacement}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-40 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						{startingReq
							? 'Preparing Worktrees...'
							: resubmitParentRunId
								? 'Resubmit & Start Pipeline'
								: 'Start Pipeline'}
					</button>
				</div>
			</form>
		</div>
	</div>
{/if}

{#if launchOpen}
	<div class="fixed inset-0 z-50 flex items-center justify-center bg-ctp-crust/80 backdrop-blur-xs p-4">
		<div class="w-full max-w-lg rounded-xl border border-ctp-surface1 bg-ctp-mantle shadow-2xl">
			<div class="px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between">
				<div>
					<h2 class="text-sm font-semibold text-ctp-text">Launch Live Pi Stage in Rex (M0)</h2>
					<p class="text-xs text-ctp-subtext0">
						Spawns always-interactive <code class="font-mono">pi</code> +
						<code class="font-mono">factory-bridge.ts</code> inside a background Rex window.
					</p>
				</div>
				<button
					type="button"
					onclick={() => (launchOpen = false)}
					class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			<form onsubmit={handleLaunch} class="p-5 space-y-3 text-xs">
				<div class="grid grid-cols-2 gap-3">
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Project Name (optional)</span>
						<input
							type="text"
							bind:value={projectName}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						/>
					</label>
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Stage</span>
						<select
							bind:value={stageId}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						>
							<option value="discover">discover</option>
							<option value="plan">plan</option>
							<option value="implement">implement</option>
							<option value="test">test</option>
							<option value="review">review</option>
							<option value="pr_deploy">pr_deploy</option>
						</select>
					</label>
				</div>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Local Repository Path (absolute)</span>
					<input
						type="text"
						bind:value={repoPath}
						placeholder="/path/to/repository"
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 font-mono text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Requirement Title</span>
					<input
						type="text"
						bind:value={reqTitle}
						placeholder="Review the repository structure"
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Initial Stage Prompt</span>
					<textarea
						bind:value={prompt}
						rows="4"
						placeholder="Describe the task and expected output..."
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					></textarea>
				</label>

				<div class="flex justify-end gap-2 pt-2">
					<button
						type="button"
						onclick={() => (launchOpen = false)}
						class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
					>
						Cancel
					</button>
					<button
						type="submit"
						disabled={launching}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-50 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						{launching ? 'Launching...' : 'Launch in Rex'}
					</button>
				</div>
			</form>
		</div>
	</div>
{/if}

{#if startQueuedReq && queuedSelection}
	{@const qKindMeta = getWorkKindMeta(startQueuedReq.work_kind)}
	{@const queuedCanSubmit =
		!startingQueuedModal &&
		catalogReady &&
		queuedRepoIds.length > 0 &&
		Boolean(queuedWorkflowSpec) &&
		!queuedCompiledPreview?.previewError &&
		!(queuedSelection.unresolvedPreferredId && !queuedWorkflowOverrideId) &&
		!(queuedSelection.unresolvedProjectDefaultId && !queuedWorkflowOverrideId)}
	<div class="fixed inset-0 z-50 flex items-center justify-center bg-ctp-crust/80 backdrop-blur-xs p-4">
		<div class="w-full max-w-2xl max-h-[92vh] overflow-y-auto rounded-xl border border-ctp-surface1 bg-ctp-mantle shadow-2xl">
			<div class="px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between">
				<div class="space-y-1">
					<div class="flex flex-wrap items-center gap-2">
						<h2 class="text-sm font-semibold text-ctp-text">Start Queued Requirement</h2>
						<span class="rounded border px-1.5 py-0.5 font-mono text-[10px] uppercase {qKindMeta.badgeClass}">
							{qKindMeta.label}
						</span>
					</div>
					<p class="text-xs text-ctp-subtext0 line-clamp-1">{startQueuedReq.title}</p>
				</div>
				<button
					type="button"
					onclick={() => (startQueuedReq = null)}
					class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			<form onsubmit={handleConfirmStartQueued} class="p-5 space-y-3 text-xs">
				{#if startQueuedError}
					<div class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red">
						{startQueuedError}
					</div>
				{/if}

				{#if !catalogReady}
					<div class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow flex items-center justify-between gap-2">
						<span>
							{#if missionStore.workflowsError}
								Failed to load live Workflow v2 catalog: {missionStore.workflowsError}
							{:else}
								Loading live Workflow v2 catalog…
							{/if}
						</span>
						<button
							type="button"
							onclick={() => void missionStore.loadWorkflowCatalog()}
							class="rounded border border-ctp-yellow/50 px-2 py-0.5 text-[11px] font-semibold hover:bg-ctp-yellow/20 cursor-pointer"
						>
							Retry
						</button>
					</div>
				{/if}

				{#if queuedSelection.unresolvedPreferredId && !queuedWorkflowOverrideId}
					<div class="rounded-md border border-ctp-yellow/55 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow">
						Stored preferred workflow <code class="font-mono font-semibold">{queuedSelection.unresolvedPreferredId}</code>
						is no longer available in the loaded catalog. Choose an explicit replacement workflow below before starting.
					</div>
				{:else if queuedSelection.unresolvedProjectDefaultId && !queuedWorkflowOverrideId}
					<div class="rounded-md border border-ctp-yellow/55 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow">
						Project default workflow <code class="font-mono font-semibold">{queuedSelection.unresolvedProjectDefaultId}</code>
						is no longer available in the loaded catalog. Choose an explicit replacement workflow below before starting.
					</div>
				{/if}

				{#if startQueuedReq.description}
					<p class="rounded-md border border-ctp-surface0 bg-ctp-base/70 px-3 py-2 text-[11px] text-ctp-subtext1 whitespace-pre-wrap max-h-28 overflow-y-auto">
						{startQueuedReq.description}
					</p>
				{/if}

				<div class="space-y-2">
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Workflow</span>
						<select
							value={queuedSelection.effectiveId}
							onchange={(e) => {
								const val = (e.currentTarget as HTMLSelectElement).value;
								queuedWorkflowOverrideId = val || null;
							}}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						>
							{#if queuedSelection.unresolvedPreferredId && !queuedWorkflowOverrideId}
								<option value="">
									— Select replacement for unavailable "{queuedSelection.unresolvedPreferredId}" —
								</option>
							{:else if queuedSelection.unresolvedProjectDefaultId && !queuedWorkflowOverrideId}
								<option value="">
									— Select replacement for unavailable project default "{queuedSelection.unresolvedProjectDefaultId}" —
								</option>
							{/if}
							{#if queuedSelection.recommendedSpec}
								{@const recMeta = getWorkflowDisplayMeta(queuedSelection.recommendedSpec)}
								<optgroup
									label={queuedSelection.usingStoredPreferredWithoutOverride
										? 'Stored Preferred Workflow'
										: `Recommended for this ${qKindMeta.label}`}
								>
									<option value={queuedSelection.recommendedSpec.id}>
										★ {queuedSelection.recommendedSpec.id} — {recMeta.summary}
									</option>
								</optgroup>
							{/if}
							{#each queuedSelection.groupedWithoutRecommended as sec (sec.group)}
								<optgroup label={sec.title}>
									{#each sec.workflows as wf (wf.id)}
										{@const meta = getWorkflowDisplayMeta(wf)}
										<option value={wf.id}>
											{wf.id} ({wf.delivery.branch_strategy}) — {meta.summary}
										</option>
									{/each}
								</optgroup>
							{/each}
						</select>
					</label>

					{#if queuedWorkflowSpec && queuedCompiledPreview}
						<WorkflowParamsPicker
							workflow={queuedWorkflowSpec}
							values={queuedResolvedParams}
							activePresetId={queuedWorkflowPresetId}
							skippedStageIds={queuedCompiledPreview.skippedStageIds}
							onSelectPreset={(pid) => {
								queuedWorkflowPresetId = queuedWorkflowPresetId === pid ? null : pid;
								queuedWorkflowParamOverrides = {};
							}}
							onChangeParam={(k, v) => {
								queuedWorkflowParamOverrides = { ...queuedWorkflowParamOverrides, [k]: v };
							}}
						/>
						{#if queuedCompiledPreview.previewError}
							<div
								role="alert"
								class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red"
							>
								Invalid workflow parameter configuration: {queuedCompiledPreview.previewError}
							</div>
						{:else}
							<div class="rounded-lg border border-ctp-surface1 bg-ctp-base/90 p-3">
								<WorkflowStepsDag workflow={queuedCompiledPreview.spec} compact={true} />
							</div>
						{/if}
					{/if}
				</div>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Target Harness (pins this Run; defaults to Project / Factory Default)</span>
					<select
						bind:value={queuedHarnessOverrideId}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-xs text-ctp-text"
					>
						<option value="">
							Default ({queuedEffectiveDefaultHarness}{queuedProjectDefaultHarness ? ' — project default' : ' — factory default'})
						</option>
						{#each missionStore.snapshot.harness_profiles ?? [] as hp (hp.id)}
							<option value={hp.id} disabled={!isWorkflowExecutableHarness(hp)}>
								{hp.name} ({hp.id} · {hp.kind}){isWorkflowExecutableHarness(hp) ? '' : ' — Rex test only'}
							</option>
						{/each}
					</select>
				</label>

				<div class="space-y-1.5">
					<span class="text-ctp-subtext0 block">Target Repositories (1..N isolated worktrees)</span>
					<div class="grid sm:grid-cols-2 gap-1.5">
						{#each queuedProjectRepos as repo (repo.id)}
							{@const checked = queuedRepoIds.includes(repo.id)}
							{@const delLabel = effectiveDeliveryLabelForRepo(
								repo,
								queuedCompiledPreview?.spec.delivery.delivery_mode
							)}
							<button
								type="button"
								onclick={() => toggleQueuedRepo(repo.id)}
								class="text-left rounded-md border px-2.5 py-2 transition cursor-pointer {checked
									? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
									: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
							>
								<div class="flex items-center justify-between gap-1 font-mono font-medium">
									<span>{checked ? '☑' : '☐'} {repo.slug}</span>
									<span class="rounded bg-ctp-mantle/80 px-1.5 py-0.2 text-[9px] text-ctp-sky">
										{delLabel}
									</span>
								</div>
								<div class="text-[10px] text-ctp-overlay1 truncate">{repo.local_path}</div>
							</button>
						{/each}
					</div>
				</div>

				<div class="flex justify-end gap-2 pt-2">
					<button
						type="button"
						onclick={() => (startQueuedReq = null)}
						class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
					>
						Cancel
					</button>
					<button
						type="submit"
						disabled={!queuedCanSubmit}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-40 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						{startingQueuedModal ? 'Starting Pipeline…' : 'Start Pipeline'}
					</button>
				</div>
			</form>
		</div>
	</div>
{/if}

<!-- Native Modal Dialog: Edit Queued Requirement (focus trap, Escape, focus restoration, dirty-only PATCH) -->
<dialog
	bind:this={editDialogEl}
	oncancel={(ev) => {
		ev.preventDefault();
		if (!editReqSaving) closeEditQueuedModal(true);
	}}
	onclick={(ev) => {
		if (ev.target === editDialogEl && !editReqSaving) closeEditQueuedModal(true);
	}}
	aria-label="Edit Queued Requirement"
	class="m-auto w-[min(94vw,672px)] max-h-[92vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-ctp-crust/80 backdrop:backdrop-blur-xs open:flex open:flex-col"
>
	{#if editQueuedReq}
		<div class="shrink-0 px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between gap-2">
			<div>
				<h2 class="text-sm font-semibold text-ctp-text">Edit Queued Requirement</h2>
				<p class="font-mono text-[10px] text-ctp-overlay1">{editQueuedReq.id}</p>
			</div>
			<button
				type="button"
				disabled={editReqSaving}
				onclick={() => closeEditQueuedModal(true)}
				aria-label="Close edit queued requirement modal"
				class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer disabled:opacity-40"
			>
				✕
			</button>
		</div>

		<form onsubmit={handleSaveEditQueued} class="flex-1 overflow-y-auto p-5 space-y-3 text-xs">
			{#if editReqError}
				<div
					role="alert"
					class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-xs text-ctp-status-red"
				>
					{editReqError}
				</div>
			{/if}

			<fieldset disabled={editReqSaving} class="space-y-3 disabled:opacity-70">
				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Title</span>
					<input
						type="text"
						bind:value={editReqTitle}
						required
						maxlength="300"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					/>
				</label>

				<label class="space-y-1 block">
					<span class="text-ctp-subtext0">Description (Markdown)</span>
					<textarea
						bind:value={editReqDesc}
						rows="4"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
					></textarea>
				</label>

				<div class="grid sm:grid-cols-2 gap-3">
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Work Kind</span>
						<select
							bind:value={editReqKind}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 text-ctp-text"
						>
							{#each REQUIREMENT_WORK_KINDS as wk (wk.kind)}
								<option value={wk.kind}>{wk.label}</option>
							{/each}
						</select>
					</label>

					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Priority</span>
						<select
							bind:value={editReqPriority}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 text-ctp-text"
						>
							<option value="urgent">Urgent</option>
							<option value="high">High</option>
							<option value="normal">Normal</option>
							<option value="low">Low</option>
						</select>
					</label>
				</div>

				<!-- Lossless Chip Label Editor (preserves comma-containing labels verbatim!) -->
				<div class="space-y-1.5">
					<span class="text-ctp-subtext0 block">Labels ({editReqLabels.length}/32)</span>
					{#if editReqLabels.length > 0}
						<div class="flex flex-wrap gap-1.5">
							{#each editReqLabels as lbl (lbl)}
								<span class="inline-flex items-center gap-1 rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-[11px] text-ctp-text">
									<span>{lbl}</span>
									<button
										type="button"
										onclick={() => removeEditQueuedLabel(lbl)}
										aria-label={`Remove label ${lbl}`}
										class="text-ctp-overlay1 hover:text-ctp-red cursor-pointer"
									>
										×
									</button>
								</span>
							{/each}
						</div>
					{/if}
					<div class="flex gap-1.5">
						<input
							type="text"
							bind:value={editReqNewLabel}
							maxlength="64"
							placeholder="Add a label (commas allowed)…"
							onkeydown={(ev) => {
								if (ev.key === 'Enter') {
									ev.preventDefault();
									addEditQueuedLabel();
								}
							}}
							class="flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text placeholder:text-ctp-overlay0"
						/>
						<button
							type="button"
							disabled={!rustTrim(editReqNewLabel) || editReqLabels.length >= 32}
							onclick={addEditQueuedLabel}
							class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1.5 text-ctp-text cursor-pointer disabled:opacity-45"
						>
							+ Add
						</button>
					</div>
				</div>

				<div class="grid sm:grid-cols-2 gap-3">
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Preferred Workflow (optional)</span>
						<select
							bind:value={editReqWorkflowId}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 font-mono text-xs text-ctp-text"
						>
							<option value="">(Project / work-kind default)</option>
							{#each missionStore.workflows as wf (wf.id)}
								<option value={wf.id}>{wf.id}</option>
							{/each}
						</select>
					</label>

					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Preferred Harness (optional)</span>
						<select
							bind:value={editReqHarnessId}
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 font-mono text-xs text-ctp-text"
						>
							<option value="">(Project / Factory default)</option>
							{#each missionStore.snapshot.harness_profiles ?? [] as hp (hp.id)}
								<option value={hp.id} disabled={!isWorkflowExecutableHarness(hp)}>
									{hp.name} ({hp.id})
								</option>
							{/each}
						</select>
					</label>
				</div>

				{#if editReqProjectRepos.length > 0}
					<div class="space-y-1.5">
						<div class="flex items-center justify-between gap-2">
							<span class="text-ctp-subtext0">
								Target Repositories (0..N while queued; required at pipeline start)
							</span>
							{#if editReqRepoIds.length > 0}
								<button
									type="button"
									onclick={() => (editReqRepoIds = [])}
									class="text-[10.5px] text-ctp-subtext0 hover:text-ctp-text underline cursor-pointer"
								>
									Clear all
								</button>
							{/if}
						</div>
						<div class="grid sm:grid-cols-2 gap-1.5">
							{#each editReqProjectRepos as repo (repo.id)}
								{@const checked = editReqRepoIds.includes(repo.id)}
								<button
									type="button"
									aria-pressed={checked}
									onclick={() => toggleEditQueuedRepo(repo.id)}
									class="text-left rounded-md border px-2.5 py-1.5 transition cursor-pointer {checked
										? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
										: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
								>
									<div class="font-mono font-medium">{checked ? '☑' : '☐'} {repo.slug}</div>
									<div class="text-[10px] text-ctp-overlay1 truncate">{repo.local_path}</div>
								</button>
							{/each}
						</div>
					</div>
				{/if}
			</fieldset>

			<div class="flex flex-wrap items-center justify-between gap-2 pt-3 border-t border-ctp-surface0">
				<div>
					{#if editReqConfirmArchive}
						<div class="flex items-center gap-1.5">
							<button
								type="button"
								disabled={editReqSaving}
								onclick={() => void handleArchiveEditQueued()}
								class="rounded bg-ctp-red/85 hover:bg-ctp-red px-2.5 py-1 text-[11px] font-semibold text-ctp-crust cursor-pointer disabled:opacity-50"
							>
								{editReqSaving ? 'Archiving…' : 'Confirm Archive'}
							</button>
							<button
								type="button"
								disabled={editReqSaving}
								onclick={() => (editReqConfirmArchive = false)}
								class="rounded border border-ctp-surface1 px-2 py-1 text-[11px] text-ctp-subtext1 cursor-pointer disabled:opacity-45"
							>
								Cancel
							</button>
						</div>
					{:else}
						<button
							type="button"
							disabled={editReqSaving}
							onclick={() => (editReqConfirmArchive = true)}
							class="rounded border border-ctp-red/45 bg-ctp-red/10 hover:bg-ctp-red/20 px-2.5 py-1 text-[11px] text-ctp-status-red cursor-pointer disabled:opacity-45"
						>
							Archive Queued
						</button>
					{/if}
				</div>
				<div class="flex items-center gap-2">
					<button
						type="button"
						disabled={editReqSaving}
						onclick={() => closeEditQueuedModal(true)}
						class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer disabled:opacity-45"
					>
						Cancel
					</button>
					<button
						type="submit"
						disabled={editReqSaving || Boolean(editDirtyPreview?.ok && !editDirtyPreview.hasChanges)}
						class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-45 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
					>
						{editReqSaving ? 'Saving…' : 'Save Changes'}
					</button>
				</div>
			</div>
		</form>
	{/if}
</dialog>
