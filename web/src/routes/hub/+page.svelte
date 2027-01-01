<script lang="ts">
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import ActiveHarnessTestsStrip from '$lib/components/ActiveHarnessTestsStrip.svelte';
	import HarnessModelsPanel from '$lib/components/HarnessModelsPanel.svelte';
	import HarnessTestModal from '$lib/components/HarnessTestModal.svelte';
	import MarkdownView from '$lib/components/MarkdownView.svelte';
	import ApplyMemoryModal from '$lib/components/ApplyMemoryModal.svelte';
	import MemoryDocModal from '$lib/components/MemoryDocModal.svelte';
	import PluginProfileModal from '$lib/components/PluginProfileModal.svelte';
	import ProjectSettingsPanel from '$lib/components/ProjectSettingsPanel.svelte';
	import StructuredDataPopupModal from '$lib/components/StructuredDataPopupModal.svelte';
	import WorkflowStepsDag from '$lib/components/WorkflowStepsDag.svelte';
	import { stringify as stringifyYaml } from 'yaml';
	import { parseStructuredData, type ParsedStructuredData } from '$lib/structured-data';
	import { resolveModelsForPersonaOnHarness } from '$lib/harnesses';
	import type {
		MemoryAwarenessEvent,
		MemoryDoc,
		MemoryLayer,
		MemorySourceKind,
		Node,
		NodeGroup,
		PluginHealthTestResponse,
		PluginProfileSummary,
		ResolvedPersona,
		WorkflowStageSpecV2
	} from '$lib/generated';
	import {
		filterAndPaginateWorkflows,
		formatStageKindPlain,
		formatTerminalTarget,
		getWorkflowRowOverview,
		matchesWorkflowFilter,
		WORKFLOW_FILTER_PILLS,
		type WorkflowPageSize,
		type WorkflowUseCaseFilter
	} from '$lib/workflow-dag';
	import {
		awarenessAttentionCount,
		buildSkillsExtensionsCatalog,
		computeTelemetryRollup,
		dimensionMetaFor,
		emptyMcpServerDraft,
		emptyPersonaFormDraft,
		filterMemoryDocs,
		filterMemoryDocsByScope,
		filterMemoryProposals,
		PROPOSAL_TABS,
		type MemoryScope,
		type ProposalTab,
		getWorkflowDisplayMeta,
		isAwarenessUnacknowledged,
		isBuiltinPersonaId,
		MEMORY_DIMENSIONS,
		memoryDocsRevision,
		parsePersonaFormDraft,
		personaToFormDraft,
		resolveHubTab,
		type HubTab,
		type PersonaFormDraft
	} from '$lib/hub';
	import { isMemoryDocEditable, type DurableMemoryLayer } from '$lib/memory-docs';
	import { missionStore } from '$lib/store.svelte';

	let newProjectTrigger = $state(0);
	let applyingDoc = $state<MemoryDoc | null>(null);
	let memoryDocModalOpen = $state(false);
	let editingMemoryDoc = $state<MemoryDoc | null>(null);
	let confirmingDeleteMemoryDocId = $state<string | null>(null);
	let deletingMemoryDocId = $state<string | null>(null);

	function openCreateMemoryDoc() {
		editingMemoryDoc = null;
		memoryDocModalOpen = true;
	}

	function openEditMemoryDoc(doc: MemoryDoc) {
		editingMemoryDoc = doc;
		memoryDocModalOpen = true;
	}

	async function handleDeleteMemoryDoc(docId: string) {
		if (deletingMemoryDocId) return;
		deletingMemoryDocId = docId;
		try {
			const res = await missionStore.deleteMemoryDoc(docId);
			if (res.ok) {
				confirmingDeleteMemoryDocId = null;
				memoryResults = null;
				submittedMemoryQuery = '';
			}
		} finally {
			deletingMemoryDocId = null;
		}
	}
	let nodeTestModalOpen = $state(false);
	let nodeTestModalNodeId = $state<string | null>(null);

	function openNodeHarnessTestModal(node: Node) {
		nodeTestModalNodeId = node.id;
		nodeTestModalOpen = true;
	}

	// ---- Phase C: Node Groups CRUD ----
	let nodeGroupDialogEl: HTMLDialogElement | undefined = $state();
	let ngEditingId = $state<string | null>(null);
	let ngId = $state('');
	let ngName = $state('');
	let ngDescription = $state('');
	let ngNodeIds = $state<string[]>([]);
	let ngProvidedHarnesses = $state<string[]>([]);
	let ngWorkRoot = $state('');
	let ngProjectsRoot = $state('');
	let ngSaving = $state(false);
	let ngError = $state<string | null>(null);

	function openCreateNodeGroup() {
		ngEditingId = null;
		ngId = '';
		ngName = '';
		ngDescription = '';
		ngNodeIds = missionStore.snapshot.nodes.slice(0, 1).map((n) => n.id);
		ngProvidedHarnesses = [];
		ngWorkRoot = '';
		ngProjectsRoot = '';
		ngError = null;
		nodeGroupDialogEl?.showModal();
	}

	function openEditNodeGroup(group: NodeGroup) {
		ngEditingId = group.id;
		ngId = group.id;
		ngName = group.name;
		ngDescription = group.description;
		ngNodeIds = [...group.node_ids];
		ngProvidedHarnesses = [...group.provided_harnesses];
		ngWorkRoot = group.work_root ?? '';
		ngProjectsRoot = group.projects_root ?? '';
		ngError = null;
		nodeGroupDialogEl?.showModal();
	}

	async function submitNodeGroup() {
		ngError = null;
		ngSaving = true;
		try {
			const res = await missionStore.saveNodeGroup(
				{
					id: ngId.trim(),
					name: ngName.trim(),
					description: ngDescription.trim(),
					node_ids: [...ngNodeIds],
					provided_harnesses: [...ngProvidedHarnesses],
					work_root: ngWorkRoot.trim() || undefined,
					projects_root: ngProjectsRoot.trim() || undefined
				},
				Boolean(ngEditingId)
			);
			if (!res.ok) {
				ngError = res.error ?? 'Failed to save node group.';
				return;
			}
			nodeGroupDialogEl?.close();
		} finally {
			ngSaving = false;
		}
	}
	const activeTab = $derived<HubTab>(resolveHubTab(page.url.searchParams.get('tab')));

	function selectHubTab(tab: HubTab) {
		const url = new URL(page.url);
		url.searchParams.set('tab', tab);
		void goto(url.pathname + url.search, {
			replaceState: true,
			noScroll: true,
			keepFocus: true
		});
	}

	// ---- Persona CRUD state (native <dialog> + instance token) ----
	let personaDialogEl = $state<HTMLDialogElement | null>(null);
	let personaModalMode = $state<'create' | 'edit' | null>(null);
	let modalInstanceId = $state(0);
	let personaDraft = $state<PersonaFormDraft>(emptyPersonaFormDraft());
	let personaFormError = $state<string | null>(null);
	let personaSaving = $state(false);
	let deletingPersonaIds = $state<Set<string>>(new Set());

	// ---- Node Paths (`work_root` / `projects_root`) dialog (Phase D2) ----
	let nodePathsDialogEl = $state<HTMLDialogElement | null>(null);
	let editingPathNode = $state<Node | null>(null);
	let editingNodeWorkRoot = $state('');
	let editingNodeProjectsRoot = $state('');
	let savingNodePaths = $state(false);
	let nodePathsError = $state<string | null>(null);

	function resolveNodeEffectivePaths(node: Node): {
		workRoot: string;
		workSource: 'node' | 'group' | 'default';
		projectsRoot: string | null;
		projectsSource: 'node' | 'group' | null;
	} {
		const groups = (missionStore.snapshot.node_groups ?? []).filter((g) =>
			g.node_ids.includes(node.id)
		);
		const groupWork = groups.map((g) => g.work_root?.trim() ?? '').find(Boolean) ?? '';
		const groupProj = groups.map((g) => g.projects_root?.trim() ?? '').find(Boolean) ?? '';
		const nodeWork = (node.work_root ?? '').trim();
		const nodeProj = (node.projects_root ?? '').trim();
		const defaultWork =
			(missionStore.snapshot.default_work_root ?? '').trim() || '~/.aifragments-factory/work';
		return {
			workRoot: nodeWork || groupWork || defaultWork,
			workSource: nodeWork ? 'node' : groupWork ? 'group' : 'default',
			projectsRoot: nodeProj || groupProj || null,
			projectsSource: nodeProj ? 'node' : groupProj ? 'group' : null
		};
	}

	function openEditNodePaths(node: Node) {
		editingPathNode = node;
		editingNodeWorkRoot = node.work_root ?? '';
		editingNodeProjectsRoot = node.projects_root ?? '';
		nodePathsError = null;
		nodePathsDialogEl?.showModal();
	}

	async function saveNodePaths() {
		if (!editingPathNode) return;
		savingNodePaths = true;
		nodePathsError = null;
		try {
			const res = await missionStore.updateNodePaths(
				editingPathNode.id,
				editingNodeWorkRoot.trim() || null,
				editingNodeProjectsRoot.trim() || null
			);
			if (!res.ok) {
				nodePathsError = res.error;
				return;
			}
			nodePathsDialogEl?.close();
		} finally {
			savingNodePaths = false;
		}
	}

	// ---- Node Provided Harnesses dialog ----
	let nodeHarnessesDialogEl = $state<HTMLDialogElement | null>(null);
	let editingNode = $state<Node | null>(null);
	let editingNodeHarnesses = $state<string[]>([]);
	let savingNodeHarnesses = $state(false);

	function openEditNodeHarnesses(node: Node) {
		editingNode = node;
		editingNodeHarnesses = [...(node.provided_harnesses ?? [])];
		nodeHarnessesDialogEl?.showModal();
	}

	async function saveNodeHarnesses() {
		if (!editingNode) return;
		savingNodeHarnesses = true;
		try {
			const res = await missionStore.updateNodeHarnesses(editingNode.id, editingNodeHarnesses);
			if (res.ok) nodeHarnessesDialogEl?.close();
		} finally {
			savingNodeHarnesses = false;
		}
	}

	// ---- Memory & Awareness state (query-bound + content-revision-checked) ----
	let memoryQuery = $state('');
	let submittedMemoryQuery = $state('');
	let memoryResults = $state<MemoryDoc[] | null>(null);
	let memoryResultsSnapshotGen = $state(-1);
	let memoryResultsDocsRev = $state('');
	let memorySearchSeq = 0;
	let activeMemoryScope = $state<MemoryScope>('all');
	let proposalTab = $state<ProposalTab>('Open');
	let activeMemoryLayer = $state<MemoryLayer | 'all'>('all');
	let activeSourceKind = $state<MemorySourceKind | 'all'>('all');
	let busyAwarenessIds = $state<Set<string>>(new Set());

	const currentMemoryDocsRev = $derived(memoryDocsRevision(missionStore.snapshot.memory_docs));

	// ---- Workflow Catalog table + native modal <dialog> side-panel / full-screen drawer state ----
	let inspectedWorkflowId = $state<string | null>(null);
	let workflowDetailFullscreen = $state(false);
	let hubYamlModal = $state<{ title: string; subtitle: string; data: ParsedStructuredData } | null>(
		null
	);

	function openWorkflowYamlInspector(wf: NonNullable<typeof inspectedWorkflow>) {
		const raw = stringifyYaml(wf);
		const parsed = parseStructuredData(raw, 'yaml');
		if (!parsed) return;
		hubYamlModal = {
			title: `${wf.id}.yaml`,
			subtitle: `Workflow v${wf.version} · ${wf.workflow_family}`,
			data: parsed
		};
	}
	let workflowFilter = $state<WorkflowUseCaseFilter>('all');
	let workflowSearch = $state('');
	let workflowPageSize = $state<WorkflowPageSize>('all');
	let workflowPage = $state(1);
	let workflowDialogEl = $state<HTMLDialogElement | null>(null);
	let workflowDrawerScrollEl = $state<HTMLDivElement | null>(null);
	let workflowTableScrollEl = $state<HTMLDivElement | null>(null);
	let lastWorkflowTriggerEl: HTMLElement | null = null;

	// P1-4 & P2-3: Reset page-local modal and search state whenever mode/connection generation changes.
	let lastObservedSnapshotGen = -1;
	$effect(() => {
		const gen = missionStore.snapshotGeneration;
		if (gen !== lastObservedSnapshotGen) {
			lastObservedSnapshotGen = gen;
			modalInstanceId += 1;
			personaModalMode = null;
			personaFormError = null;
			personaSaving = false;
			if (personaDialogEl?.open) {
				personaDialogEl.close();
			}
			inspectedWorkflowId = null;
			workflowDetailFullscreen = false;
			workflowFilter = 'all';
			workflowPage = 1;
			if (workflowDialogEl?.open) {
				workflowDialogEl.close();
			}
			memoryResults = null;
			submittedMemoryQuery = '';
			memoryResultsSnapshotGen = -1;
			memoryResultsDocsRev = '';
			memorySearchSeq += 1;
			activeMemoryScope = 'all';
			proposalTab = 'Open';
			applyingDoc = null;
			memoryDocModalOpen = false;
			editingMemoryDoc = null;
			confirmingDeleteMemoryDocId = null;
			deletingMemoryDocId = null;
		}
	});

	// Invalidate cached & in-flight memory search results ONLY when the content-based revision
	// of `memory_docs` actually changes (unrelated SSE snapshot refreshes preserve active searches).
	let lastObservedDocsRev: string | null = null;
	$effect(() => {
		const rev = currentMemoryDocsRev;
		untrack(() => {
			if (lastObservedDocsRev !== null && rev !== lastObservedDocsRev) {
				memorySearchSeq += 1;
				if (memoryResults !== null) {
					memoryResults = null;
					submittedMemoryQuery = '';
					memoryResultsSnapshotGen = -1;
					memoryResultsDocsRev = '';
				}
			}
			lastObservedDocsRev = rev;
		});
	});

	// Sync native modal <dialog> open state with `personaModalMode` for browser focus trap & Escape handling.
	$effect(() => {
		const dialog = personaDialogEl;
		if (!dialog) return;
		if (personaModalMode !== null && !dialog.open) {
			dialog.showModal();
		} else if (personaModalMode === null && dialog.open) {
			dialog.close();
		}
	});

	const effectiveWorkflows = $derived(missionStore.workflows);
	const workflowTable = $derived(
		filterAndPaginateWorkflows(effectiveWorkflows, {
			filter: workflowFilter,
			query: workflowSearch,
			page: workflowPage,
			pageSize: workflowPageSize
		})
	);
	const inspectedWorkflow = $derived(
		inspectedWorkflowId
			? (effectiveWorkflows.find((w) => w.id === inspectedWorkflowId) ?? null)
			: null
	);

	// Pass 7 P1: Sync native `<dialog>` with `showModal()` for real browser focus trapping,
	// inert background, Escape cancellation, and focus restoration to the invoking control!
	$effect(() => {
		const dialog = workflowDialogEl;
		if (!dialog) return;
		if (inspectedWorkflow !== null && !dialog.open) {
			dialog.showModal();
		} else if (inspectedWorkflow === null && dialog.open) {
			dialog.close();
		}
	});

	function resetWorkflowTableScroll() {
		if (workflowTableScrollEl) {
			workflowTableScrollEl.scrollTop = 0;
		}
	}

	function openWorkflowDetail(workflowId: string, fullscreen = false) {
		if (inspectedWorkflowId === null && typeof document !== 'undefined') {
			lastWorkflowTriggerEl =
				document.activeElement instanceof HTMLElement ? document.activeElement : null;
		}
		inspectedWorkflowId = workflowId;
		workflowDetailFullscreen = fullscreen;
		if (workflowDrawerScrollEl) {
			workflowDrawerScrollEl.scrollTop = 0;
		}
	}

	function closeWorkflowDetail() {
		const returnFocusEl = lastWorkflowTriggerEl;
		lastWorkflowTriggerEl = null;
		inspectedWorkflowId = null;
		workflowDetailFullscreen = false;
		if (returnFocusEl && returnFocusEl.isConnected) {
			queueMicrotask(() => returnFocusEl.focus());
		}
	}

	function selectWorkflowFilter(f: WorkflowUseCaseFilter) {
		workflowFilter = f;
		workflowPage = 1;
		resetWorkflowTableScroll();
	}

	function setWorkflowPageSize(size: WorkflowPageSize) {
		workflowPageSize = size;
		workflowPage = 1;
		resetWorkflowTableScroll();
	}

	function setWorkflowPage(nextPage: number) {
		workflowPage = nextPage;
		resetWorkflowTableScroll();
	}

	$effect(() => {
		if (activeTab !== 'workflows' && inspectedWorkflowId !== null) {
			closeWorkflowDetail();
		}
	});

	const skillsCatalog = $derived(buildSkillsExtensionsCatalog(missionStore.snapshot.personas));
	const unackedAwarenessCount = $derived(
		awarenessAttentionCount(missionStore.snapshot.memory_awareness_events)
	);
	const proposalGroups = $derived(
		filterMemoryProposals(missionStore.snapshot.memory_proposals, missionStore.snapshot.memory_awareness_events)
	);
	const pendingProposalsCount = $derived(proposalGroups.Open.length);
	const telemetryRollup = $derived(
		computeTelemetryRollup(missionStore.snapshot.telemetry_summaries)
	);

	const hasFreshSearchResults = $derived(
		memoryResults !== null &&
			memoryQuery.trim() !== '' &&
			memoryQuery.trim() === submittedMemoryQuery &&
			memoryResultsSnapshotGen === missionStore.snapshotGeneration &&
			memoryResultsDocsRev === currentMemoryDocsRev
	);
	const searchDocs = $derived(
		hasFreshSearchResults && memoryResults !== null
			? memoryResults
			: missionStore.snapshot.memory_docs
	);
	const baseMemoryDocs = $derived(
		filterMemoryDocsByScope(searchDocs, activeMemoryScope, missionStore.snapshot)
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
		if (!missionStore.canMutate) return;
		modalInstanceId += 1;
		personaDraft = emptyPersonaFormDraft();
		personaFormError = null;
		personaModalMode = 'create';
	}

	function openEditPersona(persona: ResolvedPersona) {
		if (!missionStore.canMutate) return;
		modalInstanceId += 1;
		personaDraft = personaToFormDraft(persona);
		personaFormError = null;
		personaModalMode = 'edit';
	}

	function closePersonaModal() {
		if (personaSaving) return;
		modalInstanceId += 1;
		personaModalMode = null;
		personaFormError = null;
	}

	function handleDialogCancel(e: Event) {
		if (personaSaving) {
			e.preventDefault();
			return;
		}
		e.preventDefault();
		closePersonaModal();
	}

	function addMcpServerRow() {
		personaDraft.mcpServers = [...personaDraft.mcpServers, emptyMcpServerDraft()];
	}

	function removeMcpServerRow(idx: number) {
		personaDraft.mcpServers = personaDraft.mcpServers.filter((_, i) => i !== idx);
	}

	function addMcpArg(srvIdx: number) {
		const next = [...personaDraft.mcpServers];
		next[srvIdx] = { ...next[srvIdx], args: [...next[srvIdx].args, ''] };
		personaDraft.mcpServers = next;
	}

	function removeMcpArg(srvIdx: number, argIdx: number) {
		const next = [...personaDraft.mcpServers];
		next[srvIdx] = {
			...next[srvIdx],
			args: next[srvIdx].args.filter((_, i) => i !== argIdx)
		};
		personaDraft.mcpServers = next;
	}

	async function handleSavePersona(e: SubmitEvent) {
		e.preventDefault();
		if (!missionStore.canMutate || personaSaving) return;
		const parsed = parsePersonaFormDraft(personaDraft);
		if (!parsed.ok) {
			personaFormError = parsed.error;
			return;
		}
		const instanceToken = modalInstanceId;
		const mode = personaModalMode;
		personaSaving = true;
		personaFormError = null;
		try {
			const res =
				mode === 'edit'
					? await missionStore.updatePersona(parsed.persona.id, parsed.persona)
					: await missionStore.createPersona(parsed.persona);
			if (instanceToken !== modalInstanceId) return;
			if (res.ok) {
				personaModalMode = null;
			} else if (res.error) {
				personaFormError = res.error;
			}
		} finally {
			if (instanceToken === modalInstanceId) {
				personaSaving = false;
			}
		}
	}

	async function handleDeletePersona(id: string) {
		if (!missionStore.canMutate || deletingPersonaIds.has(id)) return;
		const nextStart = new Set(deletingPersonaIds);
		nextStart.add(id);
		deletingPersonaIds = nextStart;
		try {
			await missionStore.deletePersona(id);
		} finally {
			const nextEnd = new Set(deletingPersonaIds);
			nextEnd.delete(id);
			deletingPersonaIds = nextEnd;
		}
	}

	async function handleMemorySearch(e: SubmitEvent) {
		e.preventDefault();
		const q = memoryQuery.trim();
		if (!q) {
			memoryResults = null;
			submittedMemoryQuery = '';
			memoryResultsSnapshotGen = -1;
			return;
		}
		const seq = ++memorySearchSeq;
		const gen = missionStore.snapshotGeneration;
		const rev = currentMemoryDocsRev;
		const results = await missionStore.searchMemory(q);
		if (
			seq !== memorySearchSeq ||
			gen !== missionStore.snapshotGeneration ||
			rev !== currentMemoryDocsRev
		) {
			return;
		}
		submittedMemoryQuery = q;
		memoryResultsSnapshotGen = gen;
		memoryResultsDocsRev = rev;
		memoryResults = results;
	}

	async function handleAcknowledgeAwareness(ev: MemoryAwarenessEvent) {
		if (!missionStore.canMutate || busyAwarenessIds.has(ev.id)) return;
		const nextStart = new Set(busyAwarenessIds);
		nextStart.add(ev.id);
		busyAwarenessIds = nextStart;
		try {
			await missionStore.acknowledgeMemoryAwareness(ev.id);
		} finally {
			const nextEnd = new Set(busyAwarenessIds);
			nextEnd.delete(ev.id);
			busyAwarenessIds = nextEnd;
		}
	}

	async function handleRevertAwareness(ev: MemoryAwarenessEvent) {
		if (!missionStore.canMutate || busyAwarenessIds.has(ev.id)) return;
		const nextStart = new Set(busyAwarenessIds);
		nextStart.add(ev.id);
		busyAwarenessIds = nextStart;
		try {
			await missionStore.revertMemoryAwareness(ev.id);
		} finally {
			const nextEnd = new Set(busyAwarenessIds);
			nextEnd.delete(ev.id);
			busyAwarenessIds = nextEnd;
		}
	}

	function governanceBadgeClass(
		tier: 'strict_pr' | 'approval_gate' | 'auto_with_awareness'
	): string {
		if (tier === 'strict_pr') return 'border-ctp-red/40 bg-ctp-red/15 text-ctp-status-red';
		if (tier === 'approval_gate')
			return 'border-ctp-yellow/40 bg-ctp-yellow/15 text-ctp-status-yellow';
		return 'border-ctp-teal/40 bg-ctp-teal/15 text-ctp-teal';
	}

	let testingPluginIds = $state<Set<string>>(new Set());
	let pluginTestResults = $state<Record<string, PluginHealthTestResponse>>({});
	let pluginTestRevisions = $state<Record<string, number>>({});
	let pluginModalOpen = $state(false);
	let editingPluginProfile = $state<PluginProfileSummary | null>(null);
	let confirmingDeletePluginId = $state<string | null>(null);
	let deletingPluginId = $state<string | null>(null);

	function invalidatePluginHealthResult(pluginId: string) {
		pluginTestRevisions = {
			...pluginTestRevisions,
			[pluginId]: (pluginTestRevisions[pluginId] ?? 0) + 1
		};
		const { [pluginId]: _, ...rest } = pluginTestResults;
		pluginTestResults = rest;
	}

	function openCreatePluginProfile() {
		editingPluginProfile = null;
		pluginModalOpen = true;
	}

	function openEditPluginProfile(prof: PluginProfileSummary) {
		editingPluginProfile = prof;
		pluginModalOpen = true;
	}

	async function handleDeletePluginProfile(pluginId: string) {
		if (deletingPluginId) return;
		deletingPluginId = pluginId;
		// Invalidate any in-flight health test immediately before awaiting DELETE + refreshState (P2)!
		invalidatePluginHealthResult(pluginId);
		try {
			const res = await missionStore.deletePluginProfile(pluginId);
			if (res.ok) {
				confirmingDeletePluginId = null;
			}
		} finally {
			deletingPluginId = null;
		}
	}

	async function handleTestPlugin(pluginId: string) {
		if (testingPluginIds.has(pluginId) || deletingPluginId === pluginId) return;
		const rev = (pluginTestRevisions[pluginId] ?? 0) + 1;
		pluginTestRevisions = { ...pluginTestRevisions, [pluginId]: rev };
		const next = new Set(testingPluginIds);
		next.add(pluginId);
		testingPluginIds = next;
		try {
			const res = await missionStore.testPlugin(pluginId, { silent: true });
			// Discard stale in-flight health result AND suppress obsolete toast if profile was saved/edited/deleted meanwhile (P1 #10 / P2)!
			if (pluginTestRevisions[pluginId] !== rev) return;
			if (res.result) {
				pluginTestResults = { ...pluginTestResults, [pluginId]: res.result };
				if (res.result.ok) {
					missionStore.showNotice(
						'success',
						`Plugin ${pluginId} healthy`,
						`${res.result.message} (${res.result.latency_ms}ms)`
					);
				} else {
					missionStore.showNotice('error', `Plugin ${pluginId} check failed`, res.result.message);
				}
			} else if (res.error) {
				missionStore.showNotice('error', `Failed to test plugin ${pluginId}`, res.error);
				pluginTestResults = {
					...pluginTestResults,
					[pluginId]: {
						ok: false,
						plugin_id: pluginId,
						status: 'degraded',
						capabilities: [],
						identity: null,
						latency_ms: 0,
						message: res.error
					}
				};
			}
		} finally {
			const after = new Set(testingPluginIds);
			after.delete(pluginId);
			testingPluginIds = after;
		}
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

	function formatTransitions(
		transitions: Record<string, string | undefined>
	): Array<[string, string]> {
		return Object.entries(transitions).filter((entry): entry is [string, string] =>
			Boolean(entry[1])
		);
	}
</script>

<div class="w-full space-y-5">
	<div class="flex flex-wrap items-start justify-between gap-3">
		<div>
			<h1 class="text-lg font-semibold text-ctp-text">
				Factory Hub — 6-Pillar Control Plane
			</h1>
			<p class="text-xs text-ctp-subtext0">
				Personas, Workflow v2 Playbooks, Skills &amp; MCP Declarations, Memory &amp; Awareness Feed, Worker Nodes &amp; Plugins, and Run Telemetry.
			</p>
		</div>
		{#if activeTab === 'projects' && !missionStore.staticMode}
			<button
				type="button"
				disabled={!missionStore.connected}
				onclick={() => (newProjectTrigger += 1)}
				class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text transition disabled:opacity-50 cursor-pointer"
			>
				+ New Project
			</button>
		{:else if activeTab === 'personas'}
			<button
				type="button"
				disabled={!missionStore.canMutate}
				onclick={openCreatePersona}
				class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text transition disabled:opacity-50 cursor-pointer"
			>
				+ New Persona
			</button>
		{:else if activeTab === 'memory' && !missionStore.staticMode}
			<button
				type="button"
				disabled={!missionStore.connected}
				onclick={openCreateMemoryDoc}
				class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text transition disabled:opacity-50 cursor-pointer"
			>
				+ New Memory Note
			</button>
		{/if}
	</div>

	<!-- Navigation Tabs -->
	<div class="flex flex-wrap gap-1.5 border-b border-ctp-surface0 pb-3 text-xs" role="tablist">
		{#each [
			{ id: 'projects', label: `Projects (${missionStore.snapshot.projects.length})`, badge: 0 },
			{ id: 'personas', label: `Personas (${missionStore.snapshot.personas.length})`, badge: 0 },
			{
				id: 'harnesses',
				label: `Harnesses (${(missionStore.snapshot.harness_profiles ?? []).length})`,
				badge: 0
			},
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
				onclick={() => selectHubTab(tab.id as HubTab)}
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

	<!-- PILLAR 0: PROJECTS & REPOSITORY SETTINGS -->
	{#if activeTab !== 'projects' && missionStore.snapshot.projects.length === 0}
		<p class="rounded-lg border border-ctp-surface1 bg-ctp-mantle px-4 py-3 text-xs text-ctp-subtext1">
			No projects yet. <a class="text-ctp-lavender hover:underline" href="/hub?tab=projects">Add your first project</a> to start running requirements.
		</p>
	{/if}

	{#if activeTab === 'projects'}
		<ProjectSettingsPanel
			createTrigger={newProjectTrigger}
			initialProjectId={page.url.searchParams.get('project')}
			onSelectProject={(projectId) => {
				const url = new URL(page.url);
				url.searchParams.set('tab', 'projects');
				url.searchParams.set('project', projectId);
				void goto(url.pathname + url.search, {
					replaceState: true,
					noScroll: true,
					keepFocus: true
				});
			}}
		/>

	<!-- PILLAR 1: PERSONAS (FULL CRUD) -->
	{:else if activeTab === 'personas'}
		<div class="grid md:grid-cols-2 gap-4">
			{#each missionStore.snapshot.personas as p (p.id)}
				{@const builtin = isBuiltinPersonaId(p.id)}
				{@const deleting = deletingPersonaIds.has(p.id)}
				{@const targetHid = missionStore.snapshot.default_harness_id || 'pi-plain'}
				{@const targetProfile = (missionStore.snapshot.harness_profiles ?? []).find(
					(h) => h.id === targetHid
				)}
				{@const resolvedModels = resolveModelsForPersonaOnHarness(targetProfile, p)}
				<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-3 text-xs flex flex-col justify-between">
					<div class="space-y-2.5">
						<div class="flex items-start justify-between gap-2">
							<div>
								<div class="flex items-center gap-1.5">
									<span class="text-sm font-semibold text-ctp-text">{p.name}</span>
									{#if builtin}
										<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.2 font-mono text-[9px] uppercase text-ctp-subtext0">
											built-in
										</span>
									{/if}
								</div>
								<div class="font-mono text-[11px] text-ctp-overlay1">{p.id}</div>
							</div>
							<div class="flex items-center gap-1.5">
								<button
									type="button"
									disabled={!missionStore.canMutate}
									onclick={() => openEditPersona(p)}
									class="rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1 text-[11px] font-medium text-ctp-subtext1 hover:text-ctp-text hover:border-ctp-lavender/50 disabled:opacity-50 cursor-pointer"
								>
									Edit
								</button>
								<button
									type="button"
									disabled={!missionStore.canMutate || builtin || deleting}
									title={builtin
										? 'Built-in workflow persona cannot be deleted'
										: 'Delete custom persona'}
									onclick={() => void handleDeletePersona(p.id)}
									class="rounded border border-ctp-red/35 bg-ctp-red/10 px-2.5 py-1 text-[11px] font-medium text-ctp-status-red hover:bg-ctp-red/20 disabled:opacity-40 disabled:cursor-not-allowed cursor-pointer"
								>
									{deleting ? 'Deleting…' : 'Delete'}
								</button>
							</div>
						</div>

						<p class="text-ctp-subtext1">{p.role}</p>

						<div class="space-y-1">
							<div class="flex items-center justify-between gap-2 text-[11px] text-ctp-subtext0">
								<span>
									Models on Factory Default <span class="font-mono text-ctp-lavender">{targetHid}</span>
								</span>
								<button
									type="button"
									onclick={() => selectHubTab('harnesses')}
									class="text-[10px] text-ctp-lavender hover:underline cursor-pointer"
								>
									Configure in Harnesses -&gt;
								</button>
							</div>
							<div class="flex flex-wrap gap-1.5">
								{#each resolvedModels.models as m, i}
									<span
										class="rounded border px-2 py-0.5 font-mono text-[11px] {i === 0
											? 'border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender'
											: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}"
									>
										{i === 0 ? 'primary' : `fallback #${i}`}: {m.provider}/{m.id}:{m.thinking}
									</span>
								{:else}
									<span class="text-[11px] italic text-ctp-overlay1">Configured per harness</span>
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
									mcp:none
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
			{:else}
				<p class="col-span-full rounded-xl border border-ctp-surface0 bg-ctp-mantle p-6 text-xs text-ctp-subtext1">
					No personas configured. Select <strong>+ New Persona</strong> to define instructions and tools for a stage.
				</p>
			{/each}
		</div>

	<!-- PILLAR 2: WORKFLOW v2 PLAYBOOK CATALOG -->
	<!-- PILLAR 2: HARNESSES (PROFILES, TYPE DEFAULTS & PERSONA MODEL MAPPINGS) -->
	{:else if activeTab === 'harnesses'}
		<HarnessModelsPanel />

	<!-- PILLAR 3: WORKFLOW V2 CATALOG -->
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

			<!-- Filter Pills + Search + Scroll/Paging Toolbar -->
			<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5 space-y-3">
				<div class="flex flex-wrap items-center justify-between gap-3">
					<div class="flex flex-wrap items-center gap-1.5" role="group" aria-label="Filter workflows by use case">
						{#each WORKFLOW_FILTER_PILLS as pill (pill.id)}
							{@const count = effectiveWorkflows.filter((w) => matchesWorkflowFilter(w, pill.id)).length}
							{@const active = workflowFilter === pill.id}
							{#if pill.id === 'all' || count > 0 || active}
								<button
									type="button"
									aria-pressed={active}
									title={pill.hint}
									onclick={() => selectWorkflowFilter(pill.id)}
									class="inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-[11px] font-medium transition cursor-pointer {active
										? 'border-ctp-lavender/70 bg-ctp-lavender/18 text-ctp-lavender'
										: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1 hover:border-ctp-surface2 hover:text-ctp-text'}"
								>
									<span>{pill.label}</span>
									<span class="font-mono text-[10px] opacity-80">{count}</span>
								</button>
							{/if}
						{/each}
					</div>

					<div class="flex flex-wrap items-center gap-2 text-xs">
						<input
							type="search"
							bind:value={workflowSearch}
							oninput={() => {
								workflowPage = 1;
								resetWorkflowTableScroll();
							}}
							placeholder="Filter by ID, summary, or use case…"
							aria-label="Search workflows"
							class="w-56 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1 text-xs text-ctp-text placeholder:text-ctp-overlay0 focus:border-ctp-lavender focus:outline-none"
						/>
						<div
							class="inline-flex items-center rounded-md border border-ctp-surface1 bg-ctp-base divide-x divide-ctp-surface0 font-mono text-[10px]"
							role="group"
							aria-label="Table scroll or pagination mode"
						>
							{#each (['all', 5, 10] as const) as sz (String(sz))}
								<button
									type="button"
									aria-pressed={workflowPageSize === sz}
									onclick={() => setWorkflowPageSize(sz)}
									class="px-2 py-1 transition cursor-pointer {workflowPageSize === sz
										? 'bg-ctp-lavender/18 text-ctp-lavender font-semibold'
										: 'text-ctp-subtext0 hover:text-ctp-text'}"
								>
									{sz === 'all' ? 'Scroll all' : `${sz}/page`}
								</button>
							{/each}
						</div>
					</div>
				</div>

				<!-- Full-Width Scrollable Workflow Table (preserves own scroll independently of side panel) -->
				<div
					bind:this={workflowTableScrollEl}
					class="overflow-auto max-h-[calc(100vh-300px)] rounded-lg border border-ctp-surface0 bg-ctp-base"
				>
					{#if workflowTable.items.length === 0}
						<div class="p-6 text-center text-xs text-ctp-subtext0">
							No workflows match the current filter.
						</div>
					{:else}
						<table class="w-full text-left border-collapse text-xs">
							<thead class="sticky top-0 z-10 bg-ctp-mantle border-b border-ctp-surface0 text-[10px] uppercase tracking-wider text-ctp-subtext0">
								<tr>
									<th class="px-3.5 py-2.5 font-semibold w-[220px]">Workflow</th>
									<th class="px-3.5 py-2.5 font-semibold">Main Summary &amp; Best Use</th>
									<th class="px-3.5 py-2.5 font-semibold w-[205px]">Fan-Out &amp; Concurrency</th>
									<th class="px-3.5 py-2.5 font-semibold w-[145px]">Delivery</th>
									<th class="px-3.5 py-2.5 font-semibold w-[140px]">Gates &amp; Steps</th>
									<th class="px-3.5 py-2.5 font-semibold text-right w-[135px]">Inspect</th>
								</tr>
							</thead>
							<tbody class="divide-y divide-ctp-surface0">
								{#each workflowTable.items as wf (wf.id)}
									{@const meta = getWorkflowDisplayMeta(wf)}
									{@const ov = getWorkflowRowOverview(wf)}
									{@const isSelected = inspectedWorkflowId === wf.id}
									<tr
										onclick={() => openWorkflowDetail(wf.id, false)}
										class="transition cursor-pointer align-top {isSelected
											? 'bg-ctp-lavender/12'
											: 'hover:bg-ctp-mantle/70'}"
									>
										<td class="px-3.5 py-3">
											<div class="font-mono text-xs font-semibold text-ctp-text">{wf.id}</div>
											<div class="flex flex-wrap items-center gap-1.5 mt-1">
												<span
													class="rounded border px-1.5 py-0.2 font-mono text-[9.5px] {ov.group === 'core'
														? 'border-ctp-blue/45 bg-ctp-blue/12 text-ctp-status-blue'
														: ov.group === 'methodology'
															? 'border-ctp-mauve/45 bg-ctp-mauve/12 text-ctp-mauve'
															: 'border-ctp-teal/45 bg-ctp-teal/12 text-ctp-teal'}"
												>
													{ov.groupLabel}
												</span>
												<span class="font-mono text-[10px] text-ctp-overlay1">v{wf.version}</span>
											</div>
										</td>
										<td class="px-3.5 py-3 space-y-1 max-w-xl">
											<p class="text-xs text-ctp-text leading-snug">{meta.summary}</p>
											{#if meta.bestUse}
												<p class="text-[11px] text-ctp-subtext1 leading-snug">
													<span class="font-semibold text-ctp-teal">Best use:</span>
													{meta.bestUse}
												</p>
											{/if}
										</td>
										<td class="px-3.5 py-3 space-y-1 font-mono text-[10.5px]">
											<div class="text-ctp-text font-medium">{ov.fanOutLabel}</div>
											<div class="flex flex-wrap gap-1">
												{#if ov.concurrencyBadge}
													<span class="rounded border border-ctp-teal/40 bg-ctp-teal/10 px-1.5 py-0.2 text-[9.5px] text-ctp-teal">
														{ov.concurrencyBadge}
													</span>
												{/if}
												{#if ov.overlapGuard}
													<span class="rounded border border-ctp-yellow/40 bg-ctp-yellow/10 px-1.5 py-0.2 text-[9.5px] text-ctp-status-yellow">
														overlap-guard
													</span>
												{/if}
											</div>
										</td>
										<td class="px-3.5 py-3 font-mono text-[10.5px]">
											<span
												class="inline-block rounded border px-1.5 py-0.5 text-[10px] {ov.isStacked
													? 'border-ctp-mauve/45 bg-ctp-mauve/12 text-ctp-mauve'
													: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1'}"
											>
												{ov.branchLabel}
											</span>
											<div class="text-[10px] text-ctp-overlay1 mt-1">
												merge: {wf.delivery.merge_mode}
											</div>
										</td>
										<td class="px-3.5 py-3 font-mono text-[10.5px] text-ctp-subtext1 space-y-0.5">
											<div>
												<span class="text-ctp-status-yellow font-semibold">{ov.humanGateCount}</span>
												human gate{ov.humanGateCount === 1 ? '' : 's'}
											</div>
											{#if ov.waitSensorCount > 0}
												<div>
													<span class="text-ctp-lavender font-semibold">{ov.waitSensorCount}</span>
													wait sensor{ov.waitSensorCount === 1 ? '' : 's'}
												</div>
											{/if}
											<div class="text-[10px] text-ctp-overlay1">
												{ov.outerCount} outer{ov.innerCount > 0 ? ` · ${ov.innerCount} inner` : ''}
											</div>
										</td>
										<td class="px-3.5 py-3 text-right">
											<div class="inline-flex items-center gap-1">
												<button
													type="button"
													onclick={(e) => {
														e.stopPropagation();
														openWorkflowDetail(wf.id, false);
													}}
													class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
												>
													Details →
												</button>
												<button
													type="button"
													title="Open full-screen DAG & specification"
													aria-label="Open {wf.id} full screen"
													onclick={(e) => {
														e.stopPropagation();
														openWorkflowDetail(wf.id, true);
													}}
													class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-1.5 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
												>
													⤢
												</button>
											</div>
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
					{/if}
				</div>

				<!-- Footer count + Pagination Controls -->
				<div class="flex flex-wrap items-center justify-between gap-2 text-[11px] text-ctp-subtext0">
					<div>
						Showing <strong class="text-ctp-text">{workflowTable.items.length}</strong> of
						<strong class="text-ctp-text">{workflowTable.filtered.length}</strong> matching workflows
						({effectiveWorkflows.length} total) · Click any row to open the side panel.
					</div>
					{#if workflowPageSize !== 'all' && workflowTable.totalPages > 1}
						<div class="inline-flex items-center gap-1.5 font-mono text-[10.5px]">
							<button
								type="button"
								disabled={workflowTable.page <= 1}
								onclick={() => setWorkflowPage(Math.max(1, workflowTable.page - 1))}
								class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-ctp-subtext1 hover:text-ctp-text disabled:opacity-35 cursor-pointer"
							>
								← Prev
							</button>
							<span class="px-1 text-ctp-text">
								Page {workflowTable.page} / {workflowTable.totalPages}
							</span>
							<button
								type="button"
								disabled={workflowTable.page >= workflowTable.totalPages}
								onclick={() => setWorkflowPage(Math.min(workflowTable.totalPages, workflowTable.page + 1))}
								class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-ctp-subtext1 hover:text-ctp-text disabled:opacity-35 cursor-pointer"
							>
								Next →
							</button>
						</div>
					{/if}
				</div>
			</div>

			<!-- Native Modal <dialog> Side Panel / Full-Screen Drawer (browser focus trap + inert background + Escape + focus restore) -->
			<dialog
				bind:this={workflowDialogEl}
				aria-label={inspectedWorkflow ? `Workflow details for ${inspectedWorkflow.id}` : 'Workflow details'}
				oncancel={(e) => {
					e.preventDefault();
					closeWorkflowDetail();
				}}
				onclick={(e) => {
					if (e.target === workflowDialogEl) {
						closeWorkflowDetail();
					}
				}}
				class="bg-transparent p-0 text-ctp-text backdrop:bg-ctp-crust/65 backdrop:backdrop-blur-[1px] {workflowDetailFullscreen
					? 'm-auto h-[calc(100dvh-1.5rem)] max-h-[calc(100dvh-1.5rem)] w-[calc(100vw-1.5rem)] max-w-none'
					: 'm-0 ml-auto h-dvh max-h-dvh w-full max-w-4xl'}"
			>
				{#if inspectedWorkflow}
					{@const selectedMeta = getWorkflowDisplayMeta(inspectedWorkflow)}
					{@const selectedOv = getWorkflowRowOverview(inspectedWorkflow)}
					<div
						class="flex h-full w-full flex-col bg-ctp-mantle border border-ctp-surface1 shadow-2xl {workflowDetailFullscreen
							? 'rounded-xl'
							: 'border-l border-y-0 border-r-0'}"
					>
						<!-- Sticky Drawer Header -->
						<div class="shrink-0 px-5 py-3.5 border-b border-ctp-surface0 bg-ctp-base/90 flex flex-wrap items-center justify-between gap-3 {workflowDetailFullscreen ? 'rounded-t-xl' : ''}">
							<div class="flex flex-wrap items-center gap-2 min-w-0">
								<h2 class="text-base font-semibold text-ctp-text font-mono truncate">
									{inspectedWorkflow.id}
								</h2>
								<span class="rounded bg-ctp-lavender/15 border border-ctp-lavender/40 px-2 py-0.5 font-mono text-[10px] text-ctp-lavender">
									v{inspectedWorkflow.version} · {selectedOv.groupLabel} · {inspectedWorkflow.workflow_family}
								</span>
							</div>
							<div class="flex items-center gap-2 text-xs">
								<button
									type="button"
									onclick={() => openWorkflowYamlInspector(inspectedWorkflow)}
									class="rounded-md border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2.5 py-1 font-mono text-[11px] font-medium text-ctp-lavender cursor-pointer"
								>
									Inspect YAML ⤢
								</button>
								<button
									type="button"
									onclick={() => (workflowDetailFullscreen = !workflowDetailFullscreen)}
									class="rounded-md border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] font-medium text-ctp-text cursor-pointer"
								>
									{workflowDetailFullscreen ? '⤡ Dock Side Panel' : '⤢ Full Screen'}
								</button>
								<button
									type="button"
									onclick={closeWorkflowDetail}
									class="rounded-md border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
								>
									Close ✕
								</button>
							</div>
						</div>

						<!-- Independent Scrollable Body -->
						<div bind:this={workflowDrawerScrollEl} class="flex-1 overflow-y-auto p-5 space-y-4 text-xs">
							<div class="space-y-2">
								<p class="text-xs font-medium text-ctp-text leading-relaxed">
									{selectedMeta.summary}
								</p>
								{#if selectedMeta.bestUse}
									<div class="rounded-lg border border-ctp-teal/35 bg-ctp-teal/10 px-3 py-2 text-xs text-ctp-text leading-relaxed">
										<span class="font-semibold text-ctp-teal">Best use:</span>
										{selectedMeta.bestUse}
									</div>
								{/if}
								{#if selectedMeta.description && selectedMeta.description !== selectedMeta.summary}
									<p class="text-ctp-subtext1 leading-relaxed">{selectedMeta.description}</p>
								{/if}
							</div>

							<div class="grid sm:grid-cols-2 xl:grid-cols-4 gap-2.5">
								<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5">
									<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Branch Strategy</div>
									<div class="font-mono text-ctp-text font-semibold mt-0.5">
										{selectedOv.branchLabel}
									</div>
									<div class="text-[10px] text-ctp-subtext0 mt-0.5">
										merge: {inspectedWorkflow.delivery.merge_mode}
									</div>
								</div>
								<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5">
									<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Plan Invalidation</div>
									<div class="font-mono text-ctp-text font-semibold mt-0.5">
										{inspectedWorkflow.delivery.on_plan_invalidated}
									</div>
									<div class="text-[10px] text-ctp-subtext0 mt-0.5">
										max revisions: {inspectedWorkflow.delivery.max_plan_revisions}
									</div>
								</div>
								<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5">
									<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Conflict Policy</div>
									<div class="font-mono text-ctp-text font-semibold mt-0.5">
										{inspectedWorkflow.delivery.conflict_policy.mode}
									</div>
									<div class="text-[10px] text-ctp-subtext0 mt-0.5">
										{inspectedWorkflow.delivery.conflict_policy.resolver_persona} → {inspectedWorkflow.delivery.conflict_policy.verifier_persona}
									</div>
								</div>
								<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5">
									<div class="text-[10px] uppercase tracking-wider text-ctp-subtext0">Task Memory Cap</div>
									<div class="font-mono text-ctp-text font-semibold mt-0.5">
										{Math.round(inspectedWorkflow.memory_defaults.task_max_bytes / 1024)} KiB
									</div>
									<div class="text-[10px] text-ctp-subtext0 mt-0.5">
										{inspectedWorkflow.memory_defaults.task_max_bytes.toLocaleString()} bytes per slice
									</div>
								</div>
							</div>

							<!-- Full Interactive Compound Workflow Steps DAG (zoom/pan + collapse/expand) -->
							<div class="rounded-xl border border-ctp-surface0 bg-ctp-base/70 p-3.5">
								<WorkflowStepsDag workflow={inspectedWorkflow} />
							</div>

							<details class="rounded-lg border border-ctp-surface0 bg-ctp-base/50 p-3">
								<summary class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0 cursor-pointer select-none">
									Raw Declarative Stage List ({inspectedWorkflow.stages.length} outer stages)
								</summary>
								<div class="space-y-2 mt-3">
									{#each inspectedWorkflow.stages as stage, idx (stage.id)}
										<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2">
											<div class="flex flex-wrap items-center justify-between gap-2">
												<div class="flex flex-wrap items-center gap-2">
													<span class="font-mono text-[10px] text-ctp-overlay1">#{idx + 1}</span>
													<span class="font-semibold text-ctp-text">
														{stage.label ?? stage.id}
													</span>
													<span class="font-mono text-[11px] text-ctp-overlay1">{stage.id}</span>
													<span
														title="YAML kind: {stage.kind}"
														class="rounded border px-1.5 py-0.5 font-mono text-[10px] {stageKindBadgeClass(stage.kind)}"
													>
														{formatStageKindPlain(stage.kind)}
													</span>
													<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0">
														col:{stage.board_column}
													</span>
												</div>
												<div class="flex flex-wrap items-center gap-1.5 text-[10px] font-mono text-ctp-subtext0">
													{#if stage.persona}
														<span class="text-ctp-lavender">@{stage.persona}</span>
													{/if}
													{#if stage.sensor}
														<span class="text-ctp-teal">
															sensor:{stage.sensor.plugin} ({stage.sensor.poll_interval_secs}s)
														</span>
													{/if}
													{#if stage.max_concurrent_changes != null}
														<span class="rounded border border-ctp-teal/40 bg-ctp-teal/10 px-1.5 py-0.5 text-ctp-teal">
															max {stage.max_concurrent_changes} Changes
														</span>
													{/if}
													{#if stage.concurrency_policy === 'block_on_overlap'}
														<span class="rounded border border-ctp-yellow/40 bg-ctp-yellow/10 px-1.5 py-0.5 text-ctp-status-yellow">
															overlap-guard
														</span>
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
															{k} → <span class="text-ctp-text">{formatTerminalTarget(target)}</span>
														</span>
													{/each}
												</div>
											{/if}

											{#if stage.stages.length > 0}
												<div class="mt-2 pt-2 border-t border-ctp-surface0 space-y-1.5">
													<div class="text-[10px] font-semibold uppercase tracking-wider text-ctp-teal">
														Per-Change Fan-Out · Change (1 PR) ({stage.execution ?? 'sequential'} · source: {stage.source ?? 'plan.yaml#changes'})
													</div>
													<div class="grid sm:grid-cols-2 gap-2">
														{#each stage.stages as child (child.id)}
															<div class="rounded border border-ctp-surface0 bg-ctp-mantle p-2 space-y-1">
																<div class="flex items-center justify-between gap-1.5">
																	<span class="font-medium text-ctp-text">{child.label ?? child.id}</span>
																	<span
																		title="YAML kind: {child.kind}"
																		class="rounded border px-1.5 py-0.2 font-mono text-[9px] {stageKindBadgeClass(child.kind)}"
																	>
																		{formatStageKindPlain(child.kind)}
																	</span>
																</div>
																<div class="flex items-center justify-between text-[10px] font-mono text-ctp-subtext0">
																	<span>{child.id} · col:{child.board_column}</span>
																	{#if child.persona}
																		<span class="text-ctp-lavender">@{child.persona}</span>
																	{:else if child.sensor}
																		<span class="text-ctp-teal">
																			{child.sensor.plugin} ({child.sensor.poll_interval_secs}s)
																		</span>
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
							</details>
						</div>
					</div>
				{/if}
			</dialog>
		</div>

	<!-- PILLAR 3: SKILLS, EXTENSIONS & PERSONA-LAYER MCP DECLARATIONS -->
	{:else if activeTab === 'skills'}
		<div class="space-y-5 text-xs">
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
					<div class="text-[11px] uppercase tracking-wider text-ctp-subtext0">Personas With MCP Additions</div>
					<div class="text-2xl font-semibold text-ctp-text mt-1">
						{skillsCatalog.mcpAudit.filter((r) => r.hasPersonaAdditions).length} / {skillsCatalog.mcpAudit.length}
					</div>
					<div class="text-[11px] text-ctp-subtext0 mt-0.5">
						Merged at launch with Global &amp; Project opt-in allowlists
					</div>
				</div>
			</div>

			<div class="grid md:grid-cols-2 gap-4">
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

			<!-- Persona-Layer MCP Declaration Audit -->
			<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle overflow-hidden">
				<div class="px-4 py-3 border-b border-ctp-surface0 flex flex-wrap items-center justify-between gap-2">
					<div>
						<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
							Persona-Layer MCP Opt-In Declarations
						</h2>
						<p class="text-[11px] text-ctp-subtext0">
							Shows persona-level MCP additions only; effective launch policy merges Global → Project → Persona (personal <span class="font-mono">~/.pi/agent/mcp.json</span> is never inherited, and env vars pass by name only).
						</p>
					</div>
				</div>
				<table class="w-full text-left text-xs">
					<thead class="border-b border-ctp-surface0 text-[11px] uppercase tracking-wider text-ctp-subtext0">
						<tr>
							<th class="px-4 py-2.5">Persona</th>
							<th class="px-4 py-2.5">Persona Additions</th>
							<th class="px-4 py-2.5">Declared Servers &amp; Env Passthrough</th>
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
									{#if !row.hasPersonaAdditions}
										<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 font-mono text-[10px] text-ctp-subtext0">
											no persona additions
										</span>
									{:else}
										<span class="rounded border border-ctp-yellow/45 bg-ctp-yellow/15 px-2 py-0.5 font-mono text-[10px] text-ctp-status-yellow">
											+{row.servers.length} persona server{row.servers.length === 1 ? '' : 's'}
										</span>
									{/if}
								</td>
								<td class="px-4 py-2.5 font-mono text-[11px]">
									{#if row.servers.length === 0}
										<span class="text-ctp-overlay1">inherits global/project allowlist (or --no-mcp if empty)</span>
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

	<!-- PILLAR 4: ORTHOGONAL MEMORY & AWARENESS FEED -->
	{:else if activeTab === 'memory'}
		<div class="space-y-5">
			<!-- Awareness Feed -->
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
							{@const busy = busyAwarenessIds.has(ev.id)}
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

								<MarkdownView content={ev.diff_markdown} title="Awareness Feed" subtitle={ev.rel_path} promotionDiff forcePopup />

								{#if ev.status === 'indexed'}
									<div class="flex flex-wrap items-center gap-2">
										{#if ev.acknowledged_at_ms === null}
											<button
												type="button"
												disabled={!missionStore.canMutate || busy}
												onclick={() => void handleAcknowledgeAwareness(ev)}
												class="rounded bg-ctp-action-success hover:bg-ctp-action-success-hover px-3 py-1 text-xs font-semibold text-ctp-action-success-text disabled:opacity-50 cursor-pointer"
											>
												Acknowledge
											</button>
										{/if}
										<button
											type="button"
											disabled={!missionStore.canMutate || busy}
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
					<div role="group" aria-label="Proposal status" class="flex flex-wrap gap-1.5 text-[11px]">
						{#each PROPOSAL_TABS as tab}
							<button
								type="button"
								aria-pressed={proposalTab === tab}
								onclick={() => (proposalTab = tab)}
								class="rounded-md border px-2.5 py-1 transition cursor-pointer {proposalTab === tab
									? 'border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender'
									: 'border-ctp-surface0 bg-ctp-mantle text-ctp-subtext0 hover:text-ctp-text'}"
							>
								{tab} ({proposalGroups[tab].length})
							</button>
						{/each}
					</div>
					{#each proposalGroups[proposalTab] as mp (mp.id)}
						<div class="rounded-xl border border-ctp-yellow/40 bg-ctp-mantle p-4 text-xs space-y-2">
							<div class="flex items-center justify-between gap-2">
								<span class="font-mono text-ctp-status-yellow">[{mp.target_layer}] {mp.target_path}</span>
								<span class="uppercase font-mono text-[10px] text-ctp-subtext0">{proposalGroups.Edited.includes(mp) ? 'Edited' : mp.status}</span>
							</div>
							<p class="text-ctp-subtext1">{mp.rationale}</p>
							<MarkdownView content={mp.diff_markdown} title="Memory Promotion Proposal" subtitle={mp.target_path} promotionDiff forcePopup />
							{#if mp.status === 'pending'}
								<div class="flex gap-2">
									<button
										type="button"
										disabled={!missionStore.canMutate}
										onclick={() => void missionStore.acceptMemoryProposal(mp.id)}
										class="rounded bg-ctp-action-success hover:bg-ctp-action-success-hover px-3 py-1 text-xs font-semibold text-ctp-action-success-text disabled:opacity-50 cursor-pointer"
									>
										Accept &amp; Promote
									</button>
									<button
										type="button"
										disabled={!missionStore.canMutate}
										onclick={() => void missionStore.rejectMemoryProposal(mp.id)}
										class="rounded border border-ctp-surface1 px-3 py-1 text-xs text-ctp-subtext1 hover:bg-ctp-surface0 disabled:opacity-50 cursor-pointer"
									>
										Reject
									</button>
								</div>
							{/if}
						</div>
					{:else}
						<p class="text-xs text-ctp-subtext0">No {proposalTab.toLowerCase()} proposals.</p>
					{/each}
				</div>
			{/if}

			<!-- Memory FTS5 Explorer -->
			<div class="space-y-3">
				<div class="flex flex-wrap items-center justify-between gap-2">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
						Memory Explorer (SQLite FTS5)
					</h2>
					<label class="flex items-center gap-2 text-xs text-ctp-subtext1">
						Scope
						<select bind:value={activeMemoryScope} class="rounded-md border border-ctp-surface1 bg-ctp-mantle px-2 py-1 text-ctp-text">
							<option value="all">All Scopes</option>
							<option value="global">Global</option>
							<option value="templates">Project Templates</option>
							{#each missionStore.snapshot.projects as project (project.id)}
								<option value={`project:${project.id}`}>Project: {project.name}</option>
							{/each}
						</select>
					</label>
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

				<div class="flex flex-wrap gap-1.5 text-[11px]">
					<button
						type="button"
						onclick={() => (activeMemoryLayer = 'all')}
						class="rounded-lg border px-2.5 py-1.5 transition cursor-pointer {activeMemoryLayer === 'all'
							? 'border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender font-semibold'
							: 'border-ctp-surface0 bg-ctp-mantle text-ctp-subtext0 hover:text-ctp-text'}"
					>
						All {MEMORY_DIMENSIONS.length} Dimensions ({baseMemoryDocs.length})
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
							if (memoryQuery.trim() !== submittedMemoryQuery) {
								memoryResults = null;
								submittedMemoryQuery = '';
							}
						}}
						placeholder="Search all Memory Dimensions (SQLite FTS5)..."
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
										{:else if !missionStore.staticMode && isMemoryDocEditable(doc)}
											<button
												type="button"
												disabled={!missionStore.connected || deletingMemoryDocId === doc.id}
												onclick={() => openEditMemoryDoc(doc)}
												class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 font-mono text-[10px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer disabled:opacity-45"
											>
												Edit
											</button>
											{#if confirmingDeleteMemoryDocId === doc.id}
												<button
													type="button"
													disabled={deletingMemoryDocId === doc.id}
													onclick={() => void handleDeleteMemoryDoc(doc.id)}
													class="rounded border border-ctp-red/60 bg-ctp-red/20 hover:bg-ctp-red/30 px-2 py-0.5 font-mono text-[10px] font-semibold text-ctp-status-red cursor-pointer disabled:opacity-45"
												>
													{deletingMemoryDocId === doc.id ? 'Deleting…' : 'Confirm'}
												</button>
												<button
													type="button"
													disabled={deletingMemoryDocId === doc.id}
													onclick={() => (confirmingDeleteMemoryDocId = null)}
													class="rounded border border-ctp-surface1 px-1.5 py-0.5 font-mono text-[10px] text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
												>
													Cancel
												</button>
											{:else}
												<button
													type="button"
													disabled={!missionStore.connected || Boolean(deletingMemoryDocId)}
													onclick={() => (confirmingDeleteMemoryDocId = doc.id)}
													class="rounded border border-ctp-red/40 bg-ctp-red/10 hover:bg-ctp-red/20 px-2 py-0.5 font-mono text-[10px] text-ctp-status-red cursor-pointer disabled:opacity-45"
												>
													Delete
												</button>
											{/if}
										{/if}
									</div>
								</div>
								<div class="font-mono text-[11px] text-ctp-overlay1">
									{doc.rel_path} · scope={doc.scope_id}
									{#if doc.layer === 'project_template'}
										· Linked projects: {missionStore.snapshot.projects.filter((p) => p.memory_templates.includes(doc.scope_id)).length}
									{/if}
								</div>
								{#if doc.layer === 'project_template' || doc.layer === 'project'}
									<button type="button" class="rounded border border-ctp-blue/50 px-2 py-1 text-ctp-blue hover:bg-ctp-blue/10 cursor-pointer"
										onclick={() => (applyingDoc = doc)}>Apply to Projects…</button>
								{/if}
								<MarkdownView
									content={doc.body}
									title={doc.title}
									subtitle={`${doc.layer} · ${doc.rel_path}`}
									compact
									forcePopup
									maxHeightClass="max-h-48"
								/>
							</div>
						{/each}
					</div>
				{/if}
			</div>

			<ApplyMemoryModal source={applyingDoc} onClose={() => (applyingDoc = null)} />
			<MemoryDocModal
				open={memoryDocModalOpen}
				editing={editingMemoryDoc}
				defaultLayer={activeMemoryLayer !== 'all' && activeMemoryLayer !== 'task'
					? (activeMemoryLayer as DurableMemoryLayer)
					: activeMemoryScope === 'templates' ? 'project_template' : 'project'}
				onClose={() => (memoryDocModalOpen = false)}
				onSaved={() => {
					memoryResults = null;
					submittedMemoryQuery = '';
				}}
			/>
		</div>

	<!-- PILLAR 5: WORKER NODES & VENDOR-NEUTRAL PLUGINS -->
	{:else if activeTab === 'nodes'}
		<div class="space-y-5">
			<ActiveHarnessTestsStrip />

			<div class="space-y-2.5">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
					Compute Worker Nodes ({missionStore.snapshot.nodes.length})
				</h2>
				<div class="grid md:grid-cols-2 gap-4">
					{#each missionStore.snapshot.nodes as node (node.id)}
						{@const effPaths = resolveNodeEffectivePaths(node)}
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
							<div class="font-mono text-[11px] text-ctp-overlay1 flex flex-wrap items-center gap-1.5">
								<span>work_root={effPaths.workRoot}</span>
								<span class="rounded border border-ctp-surface1 bg-ctp-base px-1 py-0.2 text-[9.5px] uppercase text-ctp-subtext1">
									{effPaths.workSource}
								</span>
							</div>
							{#if effPaths.projectsRoot}
								<div class="font-mono text-[11px] text-ctp-overlay1 flex flex-wrap items-center gap-1.5">
									<span>projects_root={effPaths.projectsRoot}</span>
									{#if effPaths.projectsSource}
										<span class="rounded border border-ctp-surface1 bg-ctp-base px-1 py-0.2 text-[9.5px] uppercase text-ctp-subtext1">
											{effPaths.projectsSource}
										</span>
									{/if}
								</div>
							{/if}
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
							<div class="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-ctp-surface0">
								<div class="flex flex-wrap items-center gap-1">
									<span class="text-[10px] text-ctp-overlay1">Provided harnesses:</span>
									{#if (node.provided_harnesses ?? []).length === 0}
										<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
											all local profiles
										</span>
									{:else}
										{#each node.provided_harnesses as hid (hid)}
											<span class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 px-1.5 py-0.5 font-mono text-[10px] text-ctp-lavender">
												{hid}
											</span>
										{/each}
									{/if}
								</div>
								<div class="flex items-center gap-1.5">
									<button
										type="button"
										onclick={() => openNodeHarnessTestModal(node)}
										class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2 py-0.5 text-[10px] font-semibold text-ctp-action-primary-text cursor-pointer"
									>
										Test Harness…
									</button>
									<button
										type="button"
										onclick={() => openEditNodePaths(node)}
										class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-[10px] text-ctp-text cursor-pointer"
									>
										Configure Paths…
									</button>
									<button
										type="button"
										onclick={() => openEditNodeHarnesses(node)}
										class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-[10px] text-ctp-text cursor-pointer"
									>
										Configure Harnesses…
									</button>
								</div>
							</div>
						</div>
					{/each}
				</div>
			</div>

			<!-- Node Groups (Phase C) -->
			<div class="space-y-2.5">
				<div class="flex items-center justify-between gap-2">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
						Node Groups ({(missionStore.snapshot.node_groups ?? []).length})
					</h2>
					<button
						type="button"
						onclick={openCreateNodeGroup}
						class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
					>
						+ New Node Group
					</button>
				</div>
				{#if (missionStore.snapshot.node_groups ?? []).length === 0}
					<p class="text-xs italic text-ctp-overlay1">
						No Node Groups configured yet. Group worker nodes to share harness allowlists and select a group when starting Runs.
					</p>
				{:else}
					<div class="grid md:grid-cols-2 gap-4">
						{#each missionStore.snapshot.node_groups ?? [] as group (group.id)}
							<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2 text-xs">
								<div class="flex items-center justify-between gap-2">
									<div>
										<span class="text-sm font-semibold text-ctp-text">{group.name}</span>
										<span class="ml-1.5 font-mono text-[10px] text-ctp-overlay1">{group.id}</span>
									</div>
									<div class="flex items-center gap-1.5">
										<button
											type="button"
											onclick={() => openEditNodeGroup(group)}
											class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-[10px] text-ctp-text hover:bg-ctp-surface0 cursor-pointer"
										>
											Edit
										</button>
										<button
											type="button"
											onclick={() => void missionStore.deleteNodeGroup(group.id)}
											class="rounded border border-ctp-red/35 bg-ctp-red/10 px-2 py-0.5 text-[10px] text-ctp-red hover:bg-ctp-red/20 cursor-pointer"
										>
											Delete
										</button>
									</div>
								</div>
								{#if group.description}
									<p class="text-ctp-subtext0">{group.description}</p>
								{/if}
								<div class="font-mono text-[11px] text-ctp-subtext1">
									nodes: {group.node_ids.join(', ') || 'none'}
								</div>
								{#if group.work_root || group.projects_root}
									<div class="font-mono text-[10.5px] text-ctp-overlay1 space-y-0.5">
										{#if group.work_root}
											<div>work_root={group.work_root}</div>
										{/if}
										{#if group.projects_root}
											<div>projects_root={group.projects_root}</div>
										{/if}
									</div>
								{/if}
								<div class="flex flex-wrap items-center gap-1">
									<span class="text-[10px] text-ctp-overlay1">Allowed harnesses:</span>
									{#if group.provided_harnesses.length === 0}
										<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1">
											all profiles
										</span>
									{:else}
										{#each group.provided_harnesses as hid (hid)}
											<span class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 px-1.5 py-0.5 font-mono text-[10px] text-ctp-lavender">
												{hid}
											</span>
										{/each}
									{/if}
								</div>
							</div>
						{/each}
					</div>
				{/if}
			</div>

			<div class="space-y-2.5">
				<div class="flex flex-wrap items-center justify-between gap-2">
					<div class="space-y-0.5">
						<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
							Declarative External Plugin Profiles ({(missionStore.snapshot.plugin_profiles ?? []).length})
						</h2>
						<span class="font-mono text-[10px] text-ctp-overlay1">
							Auto-loaded from ~/.aifragments-factory/plugins/*.yaml (GitHub PR sensors, Linear/Jira trackers — !command secrets redacted)
						</span>
					</div>
					{#if missionStore.canFocusRex}
						<button
							type="button"
							onclick={openCreatePluginProfile}
							class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer"
						>
							+ New Plugin Profile
						</button>
					{/if}
				</div>
				{#if (missionStore.snapshot.plugin_profiles ?? []).length === 0}
					<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 text-xs text-ctp-subtext0 space-y-1">
						<p>No declarative plugin profiles configured yet.</p>
						<p class="font-mono text-[10.5px] text-ctp-overlay1">
							Click "+ New Plugin Profile" (or drop YAML files under ~/.aifragments-factory/plugins/*.yaml) to configure multi-account GitHub PR sensors, Linear trackers, or custom JSON-RPC plugins.
						</p>
					</div>
				{:else}
					<div class="grid md:grid-cols-2 gap-4">
						{#each missionStore.snapshot.plugin_profiles ?? [] as prof (prof.id)}
							{@const testResult = pluginTestResults[prof.id]}
							<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-2.5 text-xs">
								<div class="flex flex-wrap items-start justify-between gap-2">
									<div class="space-y-0.5">
										<div class="flex flex-wrap items-center gap-1.5">
											<span class="text-sm font-semibold text-ctp-text">{prof.name}</span>
											<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.2 font-mono text-[10px] text-ctp-lavender">
												{prof.id}
											</span>
											<span
												class="rounded border px-1.5 py-0.2 font-mono text-[10px] {prof.kind === 'tracker'
													? 'border-ctp-blue/45 bg-ctp-blue/12 text-ctp-blue'
													: 'border-ctp-mauve/45 bg-ctp-mauve/12 text-ctp-mauve'}"
											>
												{prof.kind}
											</span>
											{#if prof.is_default}
												<span class="rounded border border-ctp-teal/50 bg-ctp-teal/15 px-1.5 py-0.2 font-mono text-[10px] font-semibold text-ctp-teal">
													default
												</span>
											{/if}
											<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.2 font-mono text-[10px] text-ctp-subtext0">
												{prof.source}
											</span>
										</div>
										{#if prof.message}
											<p class="text-[11px] font-mono text-ctp-subtext0">{prof.message}</p>
										{/if}
									</div>
									<div class="flex flex-wrap items-center gap-1.5">
										<span
											class="rounded px-1.5 py-0.5 font-mono text-[10px] uppercase {prof.enabled
												? 'bg-ctp-green/18 text-ctp-status-green'
												: 'bg-ctp-surface0 text-ctp-overlay1'}"
										>
											{prof.enabled ? prof.status : 'disabled'}
										</span>
										{#if missionStore.canFocusRex}
											<button
												type="button"
												disabled={testingPluginIds.has(prof.id) || deletingPluginId === prof.id}
												onclick={() => void handleTestPlugin(prof.id)}
												class="rounded-md border border-ctp-lavender/55 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2 py-0.5 font-mono text-[10.5px] font-semibold text-ctp-lavender cursor-pointer disabled:opacity-45"
											>
												{testingPluginIds.has(prof.id) ? 'Testing…' : 'Test'}
											</button>
											{#if prof.source === 'config_dir'}
												<button
													type="button"
													disabled={deletingPluginId === prof.id}
													onclick={() => openEditPluginProfile(prof)}
													class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 font-mono text-[10.5px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer disabled:opacity-45"
												>
													Edit
												</button>
												{#if confirmingDeletePluginId === prof.id}
													<button
														type="button"
														disabled={deletingPluginId === prof.id}
														onclick={() => void handleDeletePluginProfile(prof.id)}
														class="rounded-md border border-ctp-red/60 bg-ctp-red/20 hover:bg-ctp-red/30 px-2 py-0.5 font-mono text-[10.5px] font-semibold text-ctp-status-red cursor-pointer disabled:opacity-45"
													>
														{deletingPluginId === prof.id ? 'Deleting…' : 'Confirm'}
													</button>
													<button
														type="button"
														onclick={() => (confirmingDeletePluginId = null)}
														class="rounded-md border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext0 cursor-pointer"
													>
														Cancel
													</button>
												{:else}
													<button
														type="button"
														onclick={() => (confirmingDeletePluginId = prof.id)}
														class="rounded-md border border-ctp-red/40 bg-ctp-red/10 hover:bg-ctp-red/20 px-2 py-0.5 font-mono text-[10.5px] text-ctp-status-red cursor-pointer"
													>
														Delete
													</button>
												{/if}
											{/if}
										{/if}
									</div>
								</div>

								{#if prof.match_repos.length > 0}
									<div class="flex flex-wrap items-center gap-1 text-[10.5px]">
										<span class="text-ctp-overlay1 font-mono mr-1">match_repos:</span>
										{#each prof.match_repos as pat}
											<span class="rounded border border-ctp-blue/40 bg-ctp-blue/10 px-1.5 py-0.5 font-mono text-[10px] text-ctp-blue">
												{pat}
											</span>
										{/each}
									</div>
								{/if}

								{#if prof.env_keys.length > 0}
									<div class="flex flex-wrap items-center gap-1 text-[10.5px]">
										<span class="text-ctp-overlay1 font-mono mr-1">env:</span>
										{#each prof.env_keys as ek}
											<span
												class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1"
												title="Resolved lazily at plugin spawn; secrets never stored in SQLite or API"
											>
												{ek.key}={ek.display}
											</span>
										{/each}
									</div>
								{/if}

								{#if testResult}
									<div
										class="rounded-lg border px-2.5 py-2 text-[11px] font-mono {testResult.ok
											? 'border-ctp-green/45 bg-ctp-green/10 text-ctp-status-green'
											: 'border-ctp-red/45 bg-ctp-red/10 text-ctp-status-red'}"
									>
										<div class="font-semibold">
											{testResult.ok ? '✓ Healthy' : '✗ Failed'} · {testResult.latency_ms}ms{testResult.identity
												? ` · ${testResult.identity}`
												: ''}
										</div>
										<div class="text-ctp-text mt-0.5 whitespace-pre-wrap">{testResult.message}</div>
									</div>
								{/if}
							</div>
						{/each}
					</div>
				{/if}
			</div>

			<PluginProfileModal
				open={pluginModalOpen}
				editing={editingPluginProfile}
				onClose={() => (pluginModalOpen = false)}
				onSaving={(id) => invalidatePluginHealthResult(id)}
				onSaved={(prof) => invalidatePluginHealthResult(prof.id)}
			/>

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
						{:else}
							<tr>
								<td colspan="7" class="p-6 text-center text-ctp-subtext1">
									No telemetry yet. Token usage and costs appear here when runs report them.
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		</div>
	{/if}
</div>

<!-- NATIVE MODAL <dialog> FOR PERSONA CREATE / EDIT (focus-trapped, Escape-safe, lossless MCP editor) -->
<dialog
	bind:this={personaDialogEl}
	oncancel={handleDialogCancel}
	aria-label={personaModalMode === 'edit' ? 'Edit Persona' : 'Create Persona'}
	class="m-auto w-full max-w-2xl max-h-[90vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-xl backdrop:bg-ctp-crust/80 backdrop:backdrop-blur-xs"
>
	{#if personaModalMode !== null}
		<form
			onsubmit={handleSavePersona}
			class="max-h-[90vh] overflow-y-auto p-5 space-y-3.5 text-xs"
		>
			<div class="flex items-center justify-between border-b border-ctp-surface0 pb-2.5">
				<h2 class="text-sm font-semibold text-ctp-text">
					{personaModalMode === 'edit' ? `Edit Persona (${personaDraft.id})` : 'Create Persona'}
				</h2>
				<button
					type="button"
					disabled={personaSaving}
					onclick={closePersonaModal}
					aria-label="Close modal"
					class="text-ctp-subtext0 hover:text-ctp-text disabled:opacity-40 cursor-pointer"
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
					<span class="text-[11px] text-ctp-subtext0">Persona ID (letters, digits, _, -)</span>
					<input
						type="text"
						required
						disabled={personaModalMode === 'edit' || personaSaving}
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
						disabled={personaSaving}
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
					disabled={personaSaving}
					bind:value={personaDraft.role}
					placeholder="Audit auth boundaries, SSRF guards, and least-privilege policies"
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text"
				/>
			</label>

			<label class="space-y-1 block">
				<span class="text-[11px] text-ctp-subtext0">System Instructions</span>
				<textarea
					rows="3"
					disabled={personaSaving}
					bind:value={personaDraft.system_instructions}
					placeholder="Concise instructions appended to the immutable stage bundle..."
					class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text"
				></textarea>
			</label>

			<div class="rounded-md border border-ctp-surface0 bg-ctp-base px-3 py-2 text-[11px] text-ctp-subtext0">
				Personas are harness-agnostic. Set the <strong>Global Factory Default</strong> harness and per-Persona model mappings under
				<strong>Harnesses -&gt; Persona Models</strong>.
			</div>

			<div class="grid sm:grid-cols-2 gap-3">
				<label class="space-y-1 block">
					<span class="text-[11px] text-ctp-subtext0">Transient Errors Before Failover (1–20)</span>
					<input
						type="text"
						inputmode="numeric"
						pattern="[0-9]*"
						required
						disabled={personaSaving}
						bind:value={personaDraft.max_transient_errors_before_failover}
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text"
					/>
				</label>
				<label class="space-y-1 block">
					<span class="text-[11px] text-ctp-subtext0">Stage Budget Cap USD (blank = unlimited)</span>
					<input
						type="text"
						inputmode="decimal"
						disabled={personaSaving}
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
						disabled={personaSaving}
						bind:value={personaDraft.skillsText}
						placeholder="cross-arch-check, living-docs"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text"
					/>
				</label>
				<label class="space-y-1 block">
					<span class="text-[11px] text-ctp-subtext0">Extensions (comma-separated)</span>
					<input
						type="text"
						disabled={personaSaving}
						bind:value={personaDraft.extensionsText}
						placeholder="factory-bridge.ts"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-ctp-text"
					/>
				</label>
			</div>

			<!-- Lossless Structured MCP Server Editor -->
			<div class="space-y-2 rounded-lg border border-ctp-surface0 bg-ctp-base p-3">
				<div class="flex items-center justify-between gap-2">
					<div>
						<div class="text-[11px] font-semibold text-ctp-text">
							Persona MCP Allowlist Additions ({personaDraft.mcpServers.length})
						</div>
						<div class="text-[10px] text-ctp-subtext0">
							Each server uses either stdio command + exact arg list or an HTTP(S) URL.
						</div>
					</div>
					<button
						type="button"
						disabled={personaSaving}
						onclick={addMcpServerRow}
						class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 px-2.5 py-1 text-[11px] font-medium text-ctp-lavender hover:bg-ctp-lavender/20 disabled:opacity-50 cursor-pointer"
					>
						+ Add MCP Server
					</button>
				</div>

				{#each personaDraft.mcpServers as srv, srvIdx}
					<div class="rounded-md border border-ctp-surface1 bg-ctp-mantle p-2.5 space-y-2">
						<div class="grid sm:grid-cols-[1fr_140px_auto] gap-2 items-end">
							<label class="space-y-1 block">
								<span class="text-[10px] text-ctp-subtext0">Server Name</span>
								<input
									type="text"
									required
									disabled={personaSaving}
									bind:value={srv.name}
									placeholder="github-ro"
									class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 font-mono text-[11px] text-ctp-text"
								/>
							</label>
							<label class="space-y-1 block">
								<span class="text-[10px] text-ctp-subtext0">Transport</span>
								<select
									disabled={personaSaving}
									bind:value={srv.transport}
									class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 font-mono text-[11px] text-ctp-text"
								>
									<option value="command">Command (stdio)</option>
									<option value="url">HTTP(S) URL</option>
								</select>
							</label>
							<button
								type="button"
								disabled={personaSaving}
								onclick={() => removeMcpServerRow(srvIdx)}
								class="rounded border border-ctp-red/35 bg-ctp-red/10 px-2 py-1 text-[11px] text-ctp-status-red hover:bg-ctp-red/20 cursor-pointer"
							>
								Remove
							</button>
						</div>

						{#if srv.transport === 'command'}
							<label class="space-y-1 block">
								<span class="text-[10px] text-ctp-subtext0">Command</span>
								<input
									type="text"
									required
									disabled={personaSaving}
									bind:value={srv.command}
									placeholder="npx"
									class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 font-mono text-[11px] text-ctp-text"
								/>
							</label>
							<div class="space-y-1">
								<div class="flex items-center justify-between">
									<span class="text-[10px] text-ctp-subtext0">
										Arguments ({srv.args.length} — exact strings, spaces preserved)
									</span>
									<button
										type="button"
										disabled={personaSaving}
										onclick={() => addMcpArg(srvIdx)}
										class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 text-[10px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
									>
										+ Add Arg
									</button>
								</div>
								{#each srv.args as _, argIdx}
									<div class="flex gap-1.5">
										<input
											type="text"
											disabled={personaSaving}
											bind:value={srv.args[argIdx]}
											placeholder="arg {argIdx + 1}"
											class="flex-1 rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 font-mono text-[11px] text-ctp-text"
										/>
										<button
											type="button"
											disabled={personaSaving}
											onclick={() => removeMcpArg(srvIdx, argIdx)}
											aria-label="Remove argument"
											class="rounded border border-ctp-surface1 px-2 py-1 text-[10px] text-ctp-subtext0 hover:text-ctp-status-red cursor-pointer"
										>
											✕
										</button>
									</div>
								{/each}
							</div>
						{:else}
							<label class="space-y-1 block">
								<span class="text-[10px] text-ctp-subtext0">HTTP(S) Endpoint URL</span>
								<input
									type="text"
									required
									disabled={personaSaving}
									bind:value={srv.url}
									placeholder="https://mcp.internal.local/readonly"
									class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 font-mono text-[11px] text-ctp-text"
								/>
							</label>
						{/if}

						<label class="space-y-1 block">
							<span class="text-[10px] text-ctp-subtext0">
								Env Var Names to Pass Through (comma-separated, names only)
							</span>
							<input
								type="text"
								disabled={personaSaving}
								bind:value={srv.envPassthroughText}
								placeholder="GITHUB_READONLY_TOKEN"
								class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 font-mono text-[11px] text-ctp-text"
							/>
						</label>
					</div>
				{/each}
			</div>

			<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
				<button
					type="button"
					disabled={personaSaving}
					onclick={closePersonaModal}
					class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 disabled:opacity-40 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={personaSaving || !missionStore.canMutate}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-4 py-1.5 font-semibold text-ctp-action-primary-text disabled:opacity-50 cursor-pointer"
				>
					{personaSaving
						? 'Saving…'
						: personaModalMode === 'edit'
							? 'Save Changes'
							: 'Create Persona'}
				</button>
			</div>
		</form>
	{/if}
</dialog>

<!-- Configure Node Provided Harnesses Dialog -->
<dialog
	bind:this={nodeHarnessesDialogEl}
	class="m-auto w-full max-w-md rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-black/60"
>
	{#if editingNode}
		<form
			onsubmit={(ev) => {
				ev.preventDefault();
				void saveNodeHarnesses();
			}}
			class="space-y-4"
		>
			<div class="flex items-center justify-between">
				<div>
					<h3 class="text-sm font-semibold">Provided Harnesses — {editingNode.label}</h3>
					<div class="font-mono text-[11px] text-ctp-overlay1">node: {editingNode.id}</div>
				</div>
				<button
					type="button"
					onclick={() => nodeHarnessesDialogEl?.close()}
					class="text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			<p class="text-[11px] text-ctp-subtext0">
				Select which harness profiles this Node advertises. Leave all unchecked to allow any
				configured local profile on this Node.
			</p>

			<div class="space-y-1.5 rounded-lg border border-ctp-surface0 bg-ctp-base p-3">
				{#each missionStore.snapshot.harness_profiles ?? [] as hp (hp.id)}
					<label class="flex items-center justify-between gap-2 py-1 cursor-pointer">
						<span class="flex items-center gap-2">
							<input
								type="checkbox"
								checked={editingNodeHarnesses.includes(hp.id)}
								onchange={(ev) => {
									const checked = (ev.currentTarget as HTMLInputElement).checked;
									editingNodeHarnesses = checked
										? [...editingNodeHarnesses, hp.id]
										: editingNodeHarnesses.filter((id) => id !== hp.id);
								}}
								class="accent-ctp-lavender"
							/>
							<span class="font-mono text-ctp-text">{hp.id}</span>
							<span class="text-ctp-subtext0">{hp.name}</span>
						</span>
						<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono text-[10px] text-ctp-overlay1">
							{hp.kind}
						</span>
					</label>
				{/each}
			</div>

			<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
				<button
					type="button"
					onclick={() => nodeHarnessesDialogEl?.close()}
					class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={savingNodeHarnesses}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					{savingNodeHarnesses ? 'Saving…' : 'Save Node Harnesses'}
				</button>
			</div>
		</form>
	{/if}
</dialog>

<dialog
	bind:this={nodePathsDialogEl}
	class="m-auto w-full max-w-lg rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-black/60"
>
	{#if editingPathNode}
		<form
			onsubmit={(ev) => {
				ev.preventDefault();
				void saveNodePaths();
			}}
			class="space-y-3"
		>
			<div class="flex items-center justify-between">
				<h3 class="text-sm font-semibold">
					Configure Local Paths — {editingPathNode.label} ({editingPathNode.id})
				</h3>
				<button
					type="button"
					onclick={() => nodePathsDialogEl?.close()}
					class="text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>
			{#if nodePathsError}
				<div class="rounded border border-ctp-red/45 bg-ctp-red/12 p-2 text-ctp-red">
					{nodePathsError}
				</div>
			{/if}
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">Work Root (worktrees, managed bare mirrors, stages, tmp)</span>
				<input
					type="text"
					bind:value={editingNodeWorkRoot}
					placeholder={`Leave blank to inherit NodeGroup or default (${missionStore.snapshot.default_work_root || '~/.aifragments-factory/work'})`}
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-[11px]"
				/>
			</label>
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">Projects Root (optional checkout base directory)</span>
				<input
					type="text"
					bind:value={editingNodeProjectsRoot}
					placeholder="Leave blank to inherit NodeGroup or use per-project paths / managed mirrors"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-[11px]"
				/>
			</label>
			<p class="text-[10.5px] text-ctp-overlay1">
				Precedence: Node override → NodeGroup definition → daemon default. Running tasks keep their pinned work root until completion.
			</p>
			<div class="flex justify-end gap-2 pt-2 border-t border-ctp-surface0">
				<button
					type="button"
					onclick={() => nodePathsDialogEl?.close()}
					class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
				>
					Cancel
				</button>
				<button
					type="submit"
					disabled={savingNodePaths}
					class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
				>
					{savingNodePaths ? 'Saving…' : 'Save Node Paths'}
				</button>
			</div>
		</form>
	{/if}
</dialog>

<HarnessTestModal
	open={nodeTestModalOpen}
	initialNodeId={nodeTestModalNodeId}
	onClose={() => (nodeTestModalOpen = false)}
/>

<StructuredDataPopupModal
	open={hubYamlModal !== null}
	title={hubYamlModal?.title ?? 'Structured YAML'}
	subtitle={hubYamlModal?.subtitle ?? ''}
	data={hubYamlModal?.data ?? null}
	onClose={() => (hubYamlModal = null)}
/>

<dialog
	bind:this={nodeGroupDialogEl}
	class="m-auto w-full max-w-lg rounded-xl border border-ctp-surface1 bg-ctp-mantle p-5 text-xs text-ctp-text backdrop:bg-black/60"
>
	<form
		onsubmit={(ev) => {
			ev.preventDefault();
			void submitNodeGroup();
		}}
		class="space-y-3"
	>
		<div class="flex items-center justify-between">
			<h3 class="text-sm font-semibold">
				{ngEditingId ? `Edit Node Group — ${ngEditingId}` : 'New Node Group'}
			</h3>
			<button
				type="button"
				onclick={() => nodeGroupDialogEl?.close()}
				class="text-ctp-overlay1 hover:text-ctp-text cursor-pointer"
			>
				✕
			</button>
		</div>
		{#if ngError}
			<div class="rounded border border-ctp-red/45 bg-ctp-red/12 p-2 text-ctp-red">{ngError}</div>
		{/if}
		<div class="grid sm:grid-cols-2 gap-3">
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">Group ID</span>
				<input
					type="text"
					required
					disabled={Boolean(ngEditingId)}
					bind:value={ngId}
					placeholder="e.g. local-pool"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono disabled:opacity-60"
				/>
			</label>
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">Name</span>
				<input
					type="text"
					required
					bind:value={ngName}
					placeholder="e.g. Local Fleet"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5"
				/>
			</label>
		</div>
		<label class="space-y-1 block">
			<span class="text-ctp-subtext1">Description</span>
			<input
				type="text"
				bind:value={ngDescription}
				class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5"
			/>
		</label>
		<div class="grid sm:grid-cols-2 gap-3">
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">Group Work Root (optional)</span>
				<input
					type="text"
					bind:value={ngWorkRoot}
					placeholder="e.g. /srv/factory-work"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-[11px]"
				/>
			</label>
			<label class="space-y-1 block">
				<span class="text-ctp-subtext1">Group Projects Root (optional)</span>
				<input
					type="text"
					bind:value={ngProjectsRoot}
					placeholder="e.g. /srv/projects"
					class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 font-mono text-[11px]"
				/>
			</label>
		</div>
		<div class="space-y-1">
			<span class="text-ctp-subtext1 block">Member Nodes</span>
			<div class="flex flex-wrap gap-1.5">
				{#each missionStore.snapshot.nodes as n (n.id)}
					{@const checked = ngNodeIds.includes(n.id)}
					<button
						type="button"
						onclick={() => {
							ngNodeIds = checked ? ngNodeIds.filter((x) => x !== n.id) : [...ngNodeIds, n.id];
						}}
						class="rounded border px-2 py-1 font-mono text-[11px] cursor-pointer {checked
							? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender'
							: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0'}"
					>
						{checked ? '✓ ' : '+ '}{n.id}
					</button>
				{/each}
			</div>
		</div>
		<div class="space-y-1">
			<span class="text-ctp-subtext1 block">Allowed Harnesses (leave all unchecked to allow all)</span>
			<div class="flex flex-wrap gap-1.5">
				{#each missionStore.snapshot.harness_profiles ?? [] as hp (hp.id)}
					{@const checked = ngProvidedHarnesses.includes(hp.id)}
					<button
						type="button"
						onclick={() => {
							ngProvidedHarnesses = checked
								? ngProvidedHarnesses.filter((x) => x !== hp.id)
								: [...ngProvidedHarnesses, hp.id];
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
				onclick={() => nodeGroupDialogEl?.close()}
				class="rounded border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 cursor-pointer"
			>
				Cancel
			</button>
			<button
				type="submit"
				disabled={ngSaving}
				class="rounded bg-ctp-action-primary px-3.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
			>
				{ngSaving ? 'Saving…' : 'Save Node Group'}
			</button>
		</div>
	</form>
</dialog>
