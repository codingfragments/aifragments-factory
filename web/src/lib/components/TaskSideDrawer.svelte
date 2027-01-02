<script lang="ts">
	import { currentPlanPrs, formatRunStatus, isPrConflicting, statusBadgeClasses } from '$lib/board';
	import {
		buildAskGateResponse,
		buildBriefGateResponse,
		buildGrillGateResponse,
		questionDraftKey,
		questionHasExplicitAnswer,
		type GateQuestionDraftState
	} from '$lib/gate-answers';
	import {
		isWorkflowExecutableHarness,
		nodeProvidesHarness,
		resolveModelsForPersonaOnHarness
	} from '$lib/harnesses';
	import { buildTaskDisplaySummary, formatFriendlyStageName } from '$lib/task-display';
	import { isLiveAttemptStatus, isRunWaitingWithoutPrSensor } from '$lib/dag';
	import { formatFullBriefMarkdown, isStageAuditCommentBody } from '$lib/decisions';
	import { reconcileCommentDraftAfterSave } from '$lib/requirement-edit';
	import { findExternalMergeInterventionTarget, canPromoteRunToStacked } from '$lib/prs';
	import { extractRunQuickCopyTargets } from '$lib/runs-list';
	import { getWorkKindMeta } from '$lib/workflow-dag';
	import CopyPill from './CopyPill.svelte';
	import DagMindmapPopupModal from './DagMindmapPopupModal.svelte';
	import GateSubmittingBanner from './GateSubmittingBanner.svelte';
	import MarkdownPopupModal from './MarkdownPopupModal.svelte';
	import MarkdownView from './MarkdownView.svelte';
	import PrSensorWarningBanner from './PrSensorWarningBanner.svelte';
	import StructuredDataPopupModal from './StructuredDataPopupModal.svelte';
	import TerminalPopupModal from './TerminalPopupModal.svelte';
	import WorktreeInspectPanel from './WorktreeInspectPanel.svelte';
	import { parseStructuredData, type ParsedStructuredData } from '$lib/structured-data';
	import type {
		AskQuestion,
		GateRecord,
		HarnessSelectionReason,
		InterveneAction,
		StageAttempt
	} from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		runId: string | null;
		onClose: () => void;
		onSelectRun?: (runId: string) => void;
		onResubmit?: (runId: string) => void;
	}
	let { runId, onClose, onSelectRun, onResubmit }: Props = $props();

	let archivingRun = $state(false);
	let confirmingAbort = $state(false);
	let abortReason = $state('');
	let abortingRun = $state(false);
	let promotingStacked = $state(false);
	let commentDraftByRun = $state<Record<string, string>>({});
	let savingComment = $state(false);

	const run = $derived(
		runId ? missionStore.snapshot.runs.find((r) => r.id === runId) ?? null : null
	);
	const stackPromo = $derived(
		run ? canPromoteRunToStacked(missionStore.snapshot, run.id) : { eligible: false, queuedCount: 0 }
	);

	async function handleDrawerPromoteStacked() {
		if (!run || promotingStacked || !missionStore.canMutate) return;
		promotingStacked = true;
		try {
			await missionStore.promoteRunToStacked(run.id);
		} finally {
			promotingStacked = false;
		}
	}
	const isTerminalRun = $derived(
		run != null && (run.status === 'completed' || run.status === 'failed' || run.status === 'cancelled')
	);
	const parentRun = $derived(
		run?.parent_run_id
			? missionStore.snapshot.runs.find((r) => r.id === run.parent_run_id) ?? null
			: null
	);
	const parentRequirement = $derived(
		parentRun
			? missionStore.snapshot.requirements.find((req) => req.id === parentRun.requirement_id) ?? null
			: null
	);
	const childRuns = $derived(
		run
			? missionStore.snapshot.runs
					.filter((r) => r.parent_run_id === run.id)
					.sort((a, b) => b.created_at_ms - a.created_at_ms)
			: []
	);
	const requirement = $derived(
		run ? missionStore.snapshot.requirements.find((req) => req.id === run.requirement_id) : undefined
	);
	const isArchivedRun = $derived(
		run != null && (run.archived_at_ms != null || requirement?.status === 'archived')
	);
	const project = $derived(
		requirement
			? missionStore.snapshot.projects.find((p) => p.id === requirement.project_id)
			: undefined
	);
	const attempts = $derived(
		run
			? missionStore.snapshot.stage_attempts
					.filter((a) => a.run_id === run.id)
					.sort((a, b) => a.started_at_ms - b.started_at_ms)
			: []
	);
	const latestAttempt = $derived(attempts.length > 0 ? attempts[attempts.length - 1] : undefined);
	const plans = $derived(
		run
			? (missionStore.snapshot.plans ?? [])
					.filter((p) => p.run_id === run.id)
					.sort((a, b) => b.version - a.version)
			: []
	);
	const activePlan = $derived(plans.find((p) => p.status === 'active') ?? plans[0]);
	const changes = $derived(
		run
			? (missionStore.snapshot.changes ?? []).filter(
					(c) => c.run_id === run.id && (!activePlan || c.plan_id === activePlan.id)
				)
			: []
	);
	const changePrs = $derived(
		run ? currentPlanPrs(missionStore.snapshot, run.id, activePlan) : []
	);
	// Match `web/src/lib/board.ts` active-Plan conflict signal 1:1 (never consulting superseded Plans!).
	const hasConflict = $derived(changePrs.some(isPrConflicting));
	const drawerInspectWorktrees = $derived.by(() => {
		if (!run) return [];
		const activeWts = changes
			.filter(
				(c) =>
					c.status === 'running' ||
					c.status === 'waiting_for_human' ||
					c.status === 'waiting_for_external' ||
					c.status === 'needs_intervention'
			)
			.flatMap((c) => c.workspace?.repos ?? []);
		return activeWts.length > 0 ? activeWts : (run.workspace?.repos ?? []);
	});
	const pendingGates = $derived(
		run
			? missionStore.snapshot.gates.filter((g) => g.run_id === run.id && g.status === 'pending')
			: []
	);
	const runComments = $derived(
		run
			? (missionStore.snapshot.run_comments ?? [])
					.filter((c) => c.run_id === run.id && !isStageAuditCommentBody(c.body))
					.sort((a, b) => a.created_at_ms - b.created_at_ms)
			: []
	);
	const copyTargets = $derived(run ? extractRunQuickCopyTargets(run, changePrs) : null);
	const runSummary = $derived(
		run
			? (missionStore.snapshot.telemetry_summaries ?? []).find((s) => s.run_id === run.id)
			: undefined
	);
	const display = $derived(
		run
			? buildTaskDisplaySummary({
					run,
					requirement,
					activePlan,
					changes,
					attempts,
					pendingGates,
					personas: missionStore.snapshot.personas,
					hasConflict
				})
			: null
	);
	const workKindMeta = $derived(requirement ? getWorkKindMeta(requirement.work_kind) : null);

	// P1 #5: Action-specific attempt targets (NEVER blindly targeting latestAttempt across concurrent Changes!)
	const pausedAttempts = $derived(attempts.filter((a) => a.status === 'paused_for_takeover'));
	const steerableAttempts = $derived(
		run && run.status !== 'paused_for_takeover'
			? attempts.filter(
					(a) =>
						a.stage_kind === 'harness' &&
						a.mux_handle !== null &&
						a.verdict === null &&
						(a.status === 'running' || a.status === 'waiting_for_human')
				)
			: []
	);
	// Restrict Focus in Rex strictly to potentially live attempts (never offering Focus on an
	// already-completed/cleaned terminal attempt whose Rex pane has been destroyed!).
	const focusableAttempt = $derived(
		pausedAttempts.find((a) => a.mux_handle !== null) ??
			[...steerableAttempts].reverse()[0] ??
			[...attempts]
				.reverse()
				.find((a) => a.mux_handle !== null && a.status === 'needs_intervention')
	);

	// Scoped interactive state (reset cleanly when switching Runs; steer drafts keyed per attemptId!)
	let askSelected = $state<Record<string, string[]>>({});
	let askCustom = $state<Record<string, string>>({});
	let briefComment = $state<Record<string, string>>({});
	let humanNote = $state<Record<string, string>>({});
	let hselChoice = $state<Record<string, string>>({});
	let hselApplyRun = $state<Record<string, boolean>>({});
	let submittingGateIds = $state<Set<string>>(new Set());
	let interveneNote = $state('');
	let intervening = $state<InterveneAction | null>(null);
	let interveneError = $state<string | null>(null);
	let selectedSteerAttemptId = $state<string>('');
	let steerTextByAttempt = $state<Record<string, string>>({});
	let steering = $state(false);
	let handbackBusyIds = $state<Set<string>>(new Set());

	const questionState = $derived<GateQuestionDraftState>({
		selected: askSelected,
		custom: askCustom
	});

	let lastRunId = $state<string | null>(null);
	$effect(() => {
		if (runId !== lastRunId) {
			lastRunId = runId;
			askSelected = {};
			askCustom = {};
			briefComment = {};
			humanNote = {};
			hselChoice = {};
			hselApplyRun = {};
			interveneNote = '';
			intervening = null;
			interveneError = null;
			steerTextByAttempt = {};
			steering = false;
			selectedSteerAttemptId = '';
			confirmingAbort = false;
			abortReason = '';
		}
	});

	// Auto-clear Drawer abort confirmation if SSE transitions the run to terminal/archived!
	$effect(() => {
		if ((isTerminalRun || isArchivedRun || !missionStore.canMutate) && confirmingAbort) {
			confirmingAbort = false;
			abortReason = '';
		}
	});

	async function handleDrawerAbortRun() {
		if (!run || isTerminalRun || isArchivedRun || !missionStore.canMutate || abortingRun) return;
		const targetRunId = run.id;
		abortingRun = true;
		try {
			const ok = await missionStore.abortRun(targetRunId, abortReason.trim() || undefined);
			if (ok && run?.id === targetRunId) {
				confirmingAbort = false;
				abortReason = '';
			}
		} finally {
			abortingRun = false;
		}
	}

	async function handleDrawerAddComment(ev: SubmitEvent) {
		ev.preventDefault();
		if (!run || savingComment) return;
		const targetRunId = run.id;
		const submittedRaw = commentDraftByRun[targetRunId] ?? '';
		const body = submittedRaw.trim();
		if (!body) return;
		const stageId = latestAttempt?.stage_id ?? null;
		const attemptId = latestAttempt?.id ?? null;
		savingComment = true;
		try {
			const saved = await missionStore.addRunComment(targetRunId, body, {
				stageId,
				attemptId
			});
			if (saved) {
				// P1 #3: Clear ONLY `targetRunId`'s draft and ONLY if still unchanged — never erasing
				// another run's draft or text edited while the request was in flight!
				commentDraftByRun = reconcileCommentDraftAfterSave(
					commentDraftByRun,
					targetRunId,
					submittedRaw
				);
			}
		} finally {
			savingComment = false;
		}
	}

	$effect(() => {
		if (steerableAttempts.length > 0 && !steerableAttempts.some((a) => a.id === selectedSteerAttemptId)) {
			selectedSteerAttemptId = steerableAttempts[steerableAttempts.length - 1].id;
		} else if (steerableAttempts.length === 0) {
			selectedSteerAttemptId = '';
		}
	});

	function handleWindowKeydown(ev: KeyboardEvent) {
		if (ev.key !== 'Escape' || !runId) return;
		if (drawerMindmapOpen) return;
		// Let nested modal `<dialog open>` (e.g. MarkdownPopupModal, DagMindmapPopupModal) consume Escape first!
		if (typeof document !== 'undefined' && document.querySelector('dialog[open]')) {
			return;
		}
		ev.preventDefault();
		onClose();
	}

	function attemptLabel(att: StageAttempt): string {
		const stage = formatFriendlyStageName(att.stage_id, att.stage_label);
		if (!att.change_id) return stage;
		const ch = changes.find((c) => c.id === att.change_id);
		return ch ? `${ch.slug} · ${stage}` : stage;
	}

	function gateChangeContext(gate: GateRecord) {
		const att = attempts.find((a) => a.id === gate.attempt_id);
		if (!att?.change_id) return null;
		const ch = changes.find((c) => c.id === att.change_id) ?? null;
		const prs = changePrs.filter((p) => p.change_id === att.change_id);
		return { change: ch, prs };
	}

	function setGateBusy(gateId: string, busy: boolean) {
		const next = new Set(submittingGateIds);
		if (busy) next.add(gateId);
		else next.delete(gateId);
		submittingGateIds = next;
	}

	function toggleChoice(gateId: string, q: AskQuestion, label: string) {
		const key = questionDraftKey(gateId, q.id);
		const cur = askSelected[key] ?? [];
		if (q.multi_select) {
			askSelected[key] = cur.includes(label) ? cur.filter((x) => x !== label) : [...cur, label];
		} else {
			askSelected[key] = cur.includes(label) ? [] : [label];
		}
	}

	async function submitAskGate(gate: GateRecord, questions: AskQuestion[]) {
		if (!questions.every((q) => questionHasExplicitAnswer(questionState, gate.id, q))) return;
		setGateBusy(gate.id, true);
		try {
			await missionStore.resolveGate(gate.id, buildAskGateResponse(questionState, gate.id, questions));
		} finally {
			setGateBusy(gate.id, false);
		}
	}

	async function submitGrillGate(gate: GateRecord, q: AskQuestion) {
		if (!questionHasExplicitAnswer(questionState, gate.id, q)) return;
		setGateBusy(gate.id, true);
		try {
			await missionStore.resolveGate(gate.id, buildGrillGateResponse(questionState, gate.id, q));
		} finally {
			setGateBusy(gate.id, false);
		}
	}

	async function submitBriefGate(gate: GateRecord, allQuestions: AskQuestion[]) {
		setGateBusy(gate.id, true);
		try {
			await missionStore.resolveGate(
				gate.id,
				buildBriefGateResponse(questionState, gate.id, allQuestions, briefComment[gate.id] ?? '')
			);
		} finally {
			setGateBusy(gate.id, false);
		}
	}

	async function submitHumanStageDecision(gate: GateRecord, transition: string) {
		setGateBusy(gate.id, true);
		try {
			const note = humanNote[gate.id]?.trim();
			await missionStore.resolveGate(gate.id, {
				transition,
				...(note ? { note } : {})
			});
		} finally {
			setGateBusy(gate.id, false);
		}
	}

	async function submitStageApproval(gate: GateRecord, approved: boolean) {
		setGateBusy(gate.id, true);
		try {
			const note = humanNote[gate.id]?.trim();
			await missionStore.resolveGate(gate.id, {
				approved,
				...(note ? { note } : {})
			});
		} finally {
			setGateBusy(gate.id, false);
		}
	}

	function formatHarnessReason(reason: HarnessSelectionReason): string {
		switch (reason) {
			case 'declined_persona':
				return 'Persona is declined on this harness';
			case 'no_models_configured':
				return 'No models mapped for this persona';
			case 'node_unsupported':
				return 'Pinned worker node does not provide this harness';
		}
	}

	function compatibleHarnesses(personaId: string, nodeId: string): string[] {
		const node = missionStore.snapshot.nodes.find((n) => n.id === nodeId);
		const group = run?.node_group_id
			? (missionStore.snapshot.node_groups ?? []).find((g) => g.id === run.node_group_id)
			: undefined;
		const persona = missionStore.snapshot.personas.find((p) => p.id === personaId);
		return (missionStore.snapshot.harness_profiles ?? [])
			.filter((hp) => {
				if (!isWorkflowExecutableHarness(hp)) return false;
				if (node && !nodeProvidesHarness(node, hp.id)) return false;
				if (
					group &&
					group.provided_harnesses.length > 0 &&
					!group.provided_harnesses.includes(hp.id)
				) {
					return false;
				}
				if ((hp.declined_personas ?? []).includes(personaId)) return false;
				if (persona && resolveModelsForPersonaOnHarness(hp, persona).models.length === 0) {
					return false;
				}
				return true;
			})
			.map((hp) => hp.id);
	}

	async function submitHarnessSelection(gate: GateRecord, fallbackIds: string[]) {
		const selected = hselChoice[gate.id] || fallbackIds[0];
		if (!selected) return;
		setGateBusy(gate.id, true);
		try {
			await missionStore.resolveGate(gate.id, {
				harness_id: selected,
				apply_to_run: Boolean(hselApplyRun[gate.id])
			});
		} finally {
			setGateBusy(gate.id, false);
		}
	}

	const mergeTarget = $derived(run && findExternalMergeInterventionTarget(missionStore.snapshot, run.id));

	async function triggerIntervention(action: InterveneAction, changeId?: string) {
		if (!run || intervening) return;
		const submittedRunId = run.id;
		const submittedNote = interveneNote;
		intervening = action;
		interveneError = null;
		try {
			const res = await missionStore.interveneRun(submittedRunId, action, submittedNote, changeId);
			if (run?.id !== submittedRunId) return;
			if (!res.ok) {
				interveneError = res.error ?? 'Intervention action failed.';
			} else if (interveneNote === submittedNote) {
				interveneNote = '';
			}
		} finally {
			if (run?.id === submittedRunId) {
				intervening = null;
			}
		}
	}

	async function sendQuickSteer(ev: SubmitEvent) {
		ev.preventDefault();
		const targetId = selectedSteerAttemptId;
		const submittedRunId = run?.id ?? null;
		const submittedText = steerTextByAttempt[targetId] ?? '';
		if (!submittedRunId || !targetId || !submittedText.trim() || steering) return;
		steering = true;
		try {
			const ok = await missionStore.steerStage(targetId, 'steer', submittedText.trim());
			if (run?.id === submittedRunId && ok && steerTextByAttempt[targetId] === submittedText) {
				steerTextByAttempt[targetId] = '';
			}
		} finally {
			if (run?.id === submittedRunId) {
				steering = false;
			}
		}
	}

	async function handleHandback(attemptId: string) {
		if (handbackBusyIds.has(attemptId)) return;
		const next = new Set(handbackBusyIds);
		next.add(attemptId);
		handbackBusyIds = next;
		try {
			await missionStore.handbackStage(attemptId);
		} finally {
			const after = new Set(handbackBusyIds);
			after.delete(attemptId);
			handbackBusyIds = after;
		}
	}

	let pollingRunPrs = $state(false);
	// Phase D3 #2: Controlled briefing `<details>` state so SSE refreshes never collapse open chunks!
	let briefChunkOpenState = $state<Record<string, boolean>>({});
	let fullBriefReader = $state<{ title: string; subtitle: string; markdown: string } | null>(null);
	let drawerMindmapOpen = $state(false);
	let drawerTerminalAttemptId = $state<string | null>(null);
	const drawerTerminalAttempt = $derived(
		drawerTerminalAttemptId
			? attempts.find((a) => a.id === drawerTerminalAttemptId) ?? null
			: null
	);
	let drawerStructuredModal = $state<{
		title: string;
		subtitle: string;
		data: ParsedStructuredData;
	} | null>(null);

	function briefChunkKey(gateId: string, idx: number): string {
		return `${gateId}:${idx}`;
	}

	function isBriefChunkOpen(gateId: string, idx: number): boolean {
		const k = briefChunkKey(gateId, idx);
		return k in briefChunkOpenState ? briefChunkOpenState[k] : idx === 0;
	}

	const latestPlanForRun = $derived.by(() => {
		if (!run) return null;
		const runPlans = (missionStore.snapshot.plans ?? [])
			.filter((p) => p.run_id === run.id)
			.sort((a, b) => b.version - a.version);
		return runPlans[0] ?? null;
	});

	function inspectPlanYamlInDrawer() {
		const rawYaml = latestPlanForRun?.plan_yaml?.trim();
		if (!rawYaml) return;
		const parsed = parseStructuredData(rawYaml, 'yaml');
		if (!parsed) return;
		drawerStructuredModal = {
			title: `plan.yaml (v${latestPlanForRun!.version})`,
			subtitle: latestPlanForRun!.summary || run?.id || '',
			data: parsed
		};
	}
	const hasPollableRunPr = $derived(
		Boolean(
			run &&
				!isTerminalRun &&
				(run.status === 'waiting_for_external' ||
					changePrs.some(
						(pr) =>
							pr.pr_number != null &&
							pr.state !== 'merged' &&
							pr.state !== 'closed_without_merge'
					))
		)
	);

	async function handlePollRunPrs() {
		if (!run || pollingRunPrs || !missionStore.canMutate) return;
		pollingRunPrs = true;
		try {
			await missionStore.pollRunPrs(run.id);
		} finally {
			pollingRunPrs = false;
		}
	}

	async function handleArchiveToggle() {
		if (!run || archivingRun) return;
		const targetId = run.id;
		const shouldUnarchive = isArchivedRun;
		archivingRun = true;
		try {
			await missionStore.archiveRun(targetId, shouldUnarchive);
		} finally {
			archivingRun = false;
		}
	}

	function changeStatusBadge(status: string): string {
		if (status === 'merged') return 'border-ctp-green/45 bg-ctp-green/15 text-ctp-status-green';
		if (status === 'needs_intervention') return 'border-ctp-red/50 bg-ctp-red/15 text-ctp-status-red';
		if (status === 'running') return 'border-ctp-blue/45 bg-ctp-blue/15 text-ctp-blue';
		if (status === 'waiting_for_human') return 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-status-yellow';
		return 'border-ctp-surface1 bg-ctp-surface0 text-ctp-subtext0';
	}
</script>

<svelte:window onkeydown={handleWindowKeydown} />

<!-- Docked side panel on desktop (shrinks Kanban board alongside it so full board remains visible & clickable!),
     slide-over drawer on compact screens (#29) -->
<aside
	aria-label="Task summary drawer"
	class="fixed inset-y-0 right-0 z-40 w-full max-w-[460px] lg:static lg:z-auto lg:w-[430px] xl:w-[470px] lg:shrink-0 lg:sticky lg:top-4 h-dvh lg:h-[calc(100dvh-2rem)] lg:max-h-[calc(100dvh-2rem)] lg:rounded-xl border-l lg:border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-xl flex flex-col overflow-hidden"
>
	{#if run && display}
		<!-- Sticky Drawer Header -->
		<header class="shrink-0 border-b border-ctp-surface0 bg-ctp-mantle/95 px-4 py-3.5 space-y-2.5">
			<div class="flex items-start justify-between gap-2">
				<div class="min-w-0 space-y-1">
					<div class="flex flex-wrap items-center gap-1.5">
						{#if project}
							<span class="font-mono text-[10px] uppercase tracking-wider text-ctp-overlay1">
								{project.name}
							</span>
						{/if}
						{#if workKindMeta}
							<span
								class="rounded border px-1.5 py-0.2 font-mono text-[9px] uppercase {workKindMeta.badgeClass}"
							>
								{workKindMeta.label}
							</span>
						{/if}
						<span
							class="inline-flex items-center rounded border px-1.5 py-0.2 text-[10px] font-medium {statusBadgeClasses(
								run.status
							)}"
						>
							{formatRunStatus(run.status)}
						</span>
						{#if isArchivedRun}
							<span
								class="inline-flex items-center rounded border border-ctp-surface2 bg-ctp-surface0 px-1.5 py-0.2 text-[9.5px] font-medium text-ctp-subtext0"
							>
								Archived
							</span>
						{/if}
					</div>
					<h2 class="text-sm font-semibold text-ctp-text leading-snug">
						{requirement?.title ?? run.id}
					</h2>
					<p class="text-xs text-ctp-subtext1">{display.headline}</p>
					{#if hasConflict}
						<span class="rounded bg-ctp-red/15 px-1.5 py-0.5 text-xs font-semibold text-ctp-status-red">Merge Conflict</span>
					{/if}
				</div>
				<button
					type="button"
					onclick={onClose}
					aria-label="Close task drawer"
					class="shrink-0 rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-xs text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
				>
					✕
				</button>
			</div>

			<!-- Quick Drawer Actions -->
			<div class="flex flex-wrap items-center gap-2 text-xs">
				{#if stackPromo.eligible && missionStore.canMutate}
					<button
						type="button"
						disabled={promotingStacked}
						onclick={() => void handleDrawerPromoteStacked()}
						title="Upgrade active Plan to stacked delivery mid-run and start Change N+1 immediately"
						class="rounded-md border border-ctp-teal/60 bg-ctp-teal/18 hover:bg-ctp-teal/28 px-2.5 py-1 font-semibold text-ctp-teal cursor-pointer disabled:opacity-50"
					>
						{promotingStacked ? 'Stacking…' : `Stack Next Change (${stackPromo.queuedCount})`}
					</button>
				{/if}
				<a
					href="/runs/{run.id}"
					class="inline-flex items-center gap-1 rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1 font-semibold text-ctp-action-primary-text"
				>
					Open full view →
				</a>
				<button
					type="button"
					onclick={() => (drawerMindmapOpen = true)}
					title="Open 40/60 auto-zooming DAG Mindmap split view"
					class="rounded-md border border-ctp-lavender/55 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1 font-medium text-ctp-lavender cursor-pointer"
				>
					DAG Mindmap ⤢
				</button>
				{#if focusableAttempt?.mux_handle && isLiveAttemptStatus(focusableAttempt.status) && missionStore.canFocusRex}
					<button
						type="button"
						onclick={() => void missionStore.focusRex(focusableAttempt.id)}
						class="ml-auto rounded-md border border-ctp-mauve/50 bg-ctp-mauve/15 hover:bg-ctp-mauve/25 px-2.5 py-1 font-medium text-ctp-mauve cursor-pointer"
					>
						Focus in Rex
					</button>
				{/if}
				{#if isTerminalRun && missionStore.canMutate}
					<button
						type="button"
						disabled={archivingRun}
						onclick={() => void handleArchiveToggle()}
						class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-ctp-subtext1 hover:text-ctp-text disabled:opacity-50 cursor-pointer"
					>
						{isArchivedRun ? 'Restore to DONE' : 'Archive'}
					</button>
					{#if onResubmit}
						<button
							type="button"
							onclick={() => onResubmit(run.id)}
							class="rounded-md border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1 font-medium text-ctp-lavender cursor-pointer"
						>
							Resubmit ↻
						</button>
					{/if}
				{:else if !isTerminalRun && !isArchivedRun && missionStore.canMutate}
					{#if hasPollableRunPr}
						<button
							type="button"
							disabled={pollingRunPrs || run.status === 'paused_for_takeover'}
							onclick={() => void handlePollRunPrs()}
							title="Poll open PRs & external wait sensor now"
							class="rounded-md border border-ctp-blue/50 bg-ctp-blue/12 hover:bg-ctp-blue/22 px-2.5 py-1 font-medium text-ctp-blue cursor-pointer disabled:opacity-45"
						>
							{pollingRunPrs ? 'Polling…' : '↻ Poll Now'}
						</button>
					{/if}
					<button
						type="button"
						disabled={abortingRun}
						onclick={() => {
							confirmingAbort = !confirmingAbort;
							abortReason = '';
						}}
						class="rounded-md border border-ctp-red/50 bg-ctp-red/12 hover:bg-ctp-red/22 px-2.5 py-1 font-medium text-ctp-status-red cursor-pointer disabled:opacity-50"
					>
						Abort Run
					</button>
				{/if}
			</div>

			{#if copyTargets}
				<div class="flex flex-wrap items-center gap-1.5">
					<CopyPill label="run" value={copyTargets.runId} compact />
					{#if copyTargets.branch}
						<CopyPill label="branch" value={copyTargets.branch} compact />
					{/if}
					{#if copyTargets.worktree}
						<CopyPill label="cwd" value={copyTargets.worktree} compact />
					{/if}
				</div>
			{/if}

			{#if drawerInspectWorktrees.length > 0 && (latestAttempt?.board_column === 'verify' || latestAttempt?.board_column === 'pr_and_merge' || changePrs.length > 0 || run.status === 'completed')}
				<WorktreeInspectPanel
					worktrees={drawerInspectWorktrees}
					repositories={missionStore.snapshot.repositories}
					projectId={project?.id ?? ''}
					projectName={project?.name ?? ''}
					runId={run.id}
					compact
				/>
			{/if}

			{#if confirmingAbort && !isTerminalRun && !isArchivedRun && missionStore.canMutate}
				<div class="rounded-lg border border-ctp-red/50 bg-ctp-red/10 p-2.5 space-y-2 text-xs">
					<div class="font-medium text-ctp-status-red">
						Abort this Run and archive its task?
					</div>
					<input
						type="text"
						bind:value={abortReason}
						placeholder="Optional reason…"
						class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-xs text-ctp-text placeholder:text-ctp-overlay0"
					/>
					<div class="flex items-center gap-2">
						<button
							type="button"
							disabled={abortingRun}
							onclick={() => void handleDrawerAbortRun()}
							class="rounded bg-ctp-red/85 hover:bg-ctp-red px-2.5 py-1 text-[11px] font-semibold text-ctp-crust cursor-pointer disabled:opacity-50"
						>
							{abortingRun ? 'Aborting…' : 'Confirm Abort'}
						</button>
						<button
							type="button"
							onclick={() => {
								confirmingAbort = false;
								abortReason = '';
							}}
							class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
						>
							Cancel
						</button>
					</div>
				</div>
			{/if}
		</header>

		<!-- Scrollable Drawer Body -->
		<div class="flex-1 overflow-y-auto px-4 py-4 space-y-4 text-xs">
			{#if isRunWaitingWithoutPrSensor(missionStore.snapshot, run)}
				<PrSensorWarningBanner />
			{/if}

			<!-- Progress Bar -->
			<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-1.5">
				<div class="flex items-center justify-between text-[11px]">
					<span class="font-medium text-ctp-text">{display.stageDisplay}</span>
					<span class="text-ctp-subtext0">{display.progress.label}</span>
				</div>
				<div class="h-1.5 w-full overflow-hidden rounded-full bg-ctp-surface0">
					<div
						class="h-full rounded-full transition-all {run.status === 'needs_intervention' ||
						run.status === 'failed'
							? 'bg-ctp-red'
							: run.status === 'completed'
								? 'bg-ctp-green'
								: 'bg-ctp-lavender'}"
						style="width: {display.progress.percent}%"
					></div>
				</div>
			</div>

			{#if run.parent_run_id || childRuns.length > 0}
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2">
					<div class="text-[10px] font-semibold uppercase tracking-wider text-ctp-subtext0">
						Run Lineage
					</div>
					{#if run.parent_run_id}
						<div class="flex items-center justify-between gap-2">
							<span class="text-[11px] text-ctp-subtext0">Resubmitted from</span>
							{#if parentRun && onSelectRun}
								<button
									type="button"
									onclick={() => onSelectRun(parentRun.id)}
									class="truncate text-[11px] font-medium text-ctp-lavender hover:underline cursor-pointer"
								>
									← {parentRequirement?.title ?? parentRun.id}
								</button>
							{:else}
								<a
									href="/runs/{run.parent_run_id}"
									class="truncate text-[11px] font-medium text-ctp-lavender hover:underline"
								>
									← {parentRequirement?.title ?? run.parent_run_id}
								</a>
							{/if}
						</div>
					{/if}
					{#if childRuns.length > 0}
						<div class="space-y-1">
							<div class="text-[11px] text-ctp-subtext0">
								Follow-up run{childRuns.length === 1 ? '' : 's'} ({childRuns.length})
							</div>
							<div class="flex flex-wrap gap-1.5">
								{#each childRuns as child (child.id)}
									{@const childReq = missionStore.snapshot.requirements.find(
										(r) => r.id === child.requirement_id
									)}
									{#if onSelectRun}
										<button
											type="button"
											onclick={() => onSelectRun(child.id)}
											class="inline-flex items-center gap-1 rounded border border-ctp-lavender/40 bg-ctp-lavender/10 hover:bg-ctp-lavender/20 px-2 py-0.5 text-[10.5px] text-ctp-lavender cursor-pointer"
										>
											→ {childReq?.title ?? child.id}
											<span class="font-mono text-[9.5px] opacity-80">
												({formatRunStatus(child.status)})
											</span>
										</button>
									{:else}
										<a
											href="/runs/{child.id}"
											class="inline-flex items-center gap-1 rounded border border-ctp-lavender/40 bg-ctp-lavender/10 hover:bg-ctp-lavender/20 px-2 py-0.5 text-[10.5px] text-ctp-lavender"
										>
											→ {childReq?.title ?? child.id}
										</a>
									{/if}
								{/each}
							</div>
						</div>
					{/if}
				</div>
			{/if}

			<!-- Human Takeover Banner (targets the actual paused attempt(s), never a running sibling!) -->
			{#if pausedAttempts.length > 0 || run.status === 'paused_for_takeover'}
				<section class="rounded-lg border border-ctp-mauve/55 bg-ctp-mauve/12 p-3 space-y-2">
					<div class="font-semibold text-ctp-mauve">Human Takeover Active</div>
					<p class="text-[11px] text-ctp-subtext1">
						Automation is paused while you control the live Rex terminal pane. Hand back the paused stage when you're ready for Factory to resume.
					</p>
					<div class="flex flex-wrap gap-2">
						{#each pausedAttempts as paused (paused.id)}
							<button
								type="button"
								disabled={handbackBusyIds.has(paused.id) || !missionStore.canMutate}
								onclick={() => void handleHandback(paused.id)}
								class="rounded-md bg-ctp-mauve px-3 py-1.5 font-semibold text-ctp-crust cursor-pointer disabled:opacity-45"
							>
								{handbackBusyIds.has(paused.id)
									? 'Handing back…'
									: pausedAttempts.length > 1
										? `Hand Back (${attemptLabel(paused)})`
										: 'Hand Back to Factory'}
							</button>
						{/each}
					</div>
				</section>
			{/if}

			<!-- Needs Your Intervention Card (authoritative run.status === 'needs_intervention') -->
			{#if run.status === 'needs_intervention'}
				<section class="rounded-lg border border-ctp-red/55 bg-ctp-red/10 p-3 space-y-2.5">
					<div class="flex items-center justify-between gap-2">
						<span class="font-semibold text-ctp-status-red uppercase tracking-wide text-[11px]">
							Needs Your Intervention
						</span>
						<span class="font-mono text-[10px] text-ctp-subtext0">
							{formatFriendlyStageName(run.current_stage)}
						</span>
					</div>
					<p class="text-ctp-text whitespace-pre-wrap leading-relaxed">
						{run.intervention_reason ??
							latestAttempt?.intervention_reason ??
							'Workflow stopped without a clean next transition.'}
					</p>
					{#if interveneError}
						<div class="rounded border border-ctp-red/45 bg-ctp-mantle px-2.5 py-1.5 text-ctp-status-red">
							{interveneError}
						</div>
					{/if}
					<label class="block space-y-1">
						<span class="sr-only">Corrective guidance for intervention</span>
						<textarea
							rows="2"
							bind:value={interveneNote}
							placeholder="Optional guidance for Controller or retried stage…"
							class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text placeholder:text-ctp-overlay0 resize-y"
						></textarea>
					</label>
					<div class="flex flex-wrap gap-1.5">
						{#if mergeTarget}
							<p class="w-full">Review <strong>{mergeTarget.repo_slug} #{mergeTarget.pr_number}</strong> at <code>{mergeTarget.remote_head_sha?.slice(0, 8)}</code> before accepting.</p>
							<button
								type="button"
								disabled={!missionStore.canMutate || intervening !== null}
								onclick={() => void triggerIntervention('accept_external_merge', mergeTarget.change_id)}
								class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
							>
								{intervening === 'accept_external_merge' ? 'Accepting…' : 'Accept External Merge & Continue'}
							</button>
						{/if}
						<button
							type="button"
							disabled={!missionStore.canMutate || intervening !== null}
							onclick={() => void triggerIntervention('spawn_controller')}
							class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
						>
							{intervening === 'spawn_controller' ? 'Starting…' : 'Ask Controller to Fix'}
						</button>
						<button
							type="button"
							disabled={!missionStore.canMutate || intervening !== null}
							onclick={() => void triggerIntervention('retry_stage')}
							class="rounded border border-ctp-lavender/60 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1.5 font-medium text-ctp-lavender cursor-pointer disabled:opacity-45"
						>
							{intervening === 'retry_stage' ? 'Retrying…' : 'Retry Stage'}
						</button>
						<button
							type="button"
							disabled={!missionStore.canMutate || intervening !== null}
							onclick={() => void triggerIntervention('reingest_and_advance')}
							class="rounded border border-ctp-teal/60 bg-ctp-teal/15 hover:bg-ctp-teal/25 px-2.5 py-1.5 font-medium text-ctp-teal cursor-pointer disabled:opacity-45"
						>
							Re-ingest
						</button>
						<button
							type="button"
							disabled={!missionStore.canMutate || intervening !== null}
							onclick={() => void triggerIntervention('abort')}
							class="ml-auto rounded border border-ctp-red/50 bg-ctp-base hover:bg-ctp-red/15 px-2.5 py-1.5 text-ctp-status-red cursor-pointer disabled:opacity-45"
						>
							Abort
						</button>
					</div>
				</section>
			{/if}

			<!-- Pending Interactive Gates -->
			{#if pendingGates.length > 0}
				<section class="space-y-2.5">
					<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-status-yellow">
						Waiting On You ({pendingGates.length})
					</h3>
					{#each pendingGates as gate (gate.id)}
						{@const pendingSub = missionStore.pendingGateSubmissions[gate.id] ?? null}
						{@const busy = submittingGateIds.has(gate.id) || pendingSub !== null}
						<div class="rounded-lg border border-ctp-yellow/50 bg-ctp-base p-3 space-y-3">
							{#if pendingSub}
								<GateSubmittingBanner
									label={pendingSub.label}
									status={pendingSub.status}
									startedAtMs={pendingSub.startedAtMs}
								/>
							{/if}
							<fieldset disabled={pendingSub !== null} class="space-y-3 min-w-0 border-0 p-0 m-0 disabled:opacity-60">
							{#if gate.request.type === 'human_stage_decision'}
								{@const ctx = gateChangeContext(gate)}
								<div class="space-y-1.5">
									<div class="flex flex-wrap items-center justify-between gap-2">
										<div class="font-semibold text-ctp-text">
											{formatFriendlyStageName(gate.request.stage_id, gate.request.stage_label)}
										</div>
										{#if gate.request.allow_plan_edit && latestPlanForRun?.plan_yaml}
											<button
												type="button"
												onclick={inspectPlanYamlInDrawer}
												class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2 py-0.5 font-mono text-[10px] font-medium text-ctp-lavender cursor-pointer"
											>
												Inspect YAML ⤢
											</button>
										{/if}
									</div>
									{#if ctx?.change}
										<div class="flex flex-wrap items-center gap-1.5 text-[11px]">
											<span class="font-mono text-ctp-lavender">{ctx.change.slug}</span>
											<span class="text-ctp-subtext1">{ctx.change.title}</span>
											{#each ctx.prs as pr (pr.id)}
												{#if pr.pr_url && pr.pr_url.startsWith('https://')}
													<a
														href={pr.pr_url}
														target="_blank"
														rel="noopener noreferrer"
														class="font-mono text-ctp-blue hover:underline"
													>
														#{pr.pr_number} ↗
													</a>
												{/if}
											{/each}
										</div>
									{/if}
									{#if gate.request.prompt}
										<p class="rounded border border-ctp-surface0 bg-ctp-mantle/80 p-2 text-[11px] text-ctp-subtext1 whitespace-pre-wrap leading-relaxed">
											{gate.request.prompt}
										</p>
									{/if}
									{#if gate.request.concurrency_review_required}
										<div class="rounded border border-ctp-yellow/50 bg-ctp-yellow/12 p-2 text-[11px] text-ctp-status-yellow">
											This decision requires reviewing Plan concurrency/overlap blockers before approving.{' '}
											<a
												href="/runs/{run.id}"
												class="underline font-semibold"
											>
												Open full view →
											</a>
										</div>
									{/if}
								</div>
								<label class="block">
									<span class="sr-only">Operator note for {gate.request.stage_id}</span>
									<textarea
										rows="2"
										bind:value={humanNote[gate.id]}
										placeholder="Optional steering instructions passed to the next stage…"
										class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 text-[11px] text-ctp-text placeholder:text-ctp-overlay0"
									></textarea>
								</label>
								<div class="flex flex-wrap gap-1.5">
									{#each gate.request.transitions as tr (tr)}
										<!-- P1 #6: When concurrency review is required, route ALL non-cancel decisions
										     through the full Run view regardless of custom transition key naming! -->
										{@const blockedByConcurrency =
											gate.request.concurrency_review_required && tr !== 'cancel'}
										<button
											type="button"
											disabled={!missionStore.canMutate || busy || blockedByConcurrency}
											onclick={() => void submitHumanStageDecision(gate, tr)}
											class="rounded px-3 py-1.5 font-semibold cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed {tr ===
												'approve' || tr === 'start'
												? 'bg-ctp-action-primary text-ctp-action-primary-text hover:bg-ctp-action-primary-hover'
												: tr === 'cancel'
													? 'border border-ctp-red/50 text-ctp-status-red hover:bg-ctp-red/15'
													: 'border border-ctp-surface1 bg-ctp-mantle text-ctp-text hover:bg-ctp-surface0'}"
										>
											{tr.replace(/_/g, ' ')}
										</button>
									{/each}
								</div>
							{:else if gate.request.type === 'ask'}
								{@const questions = gate.request.questions}
								{@const ready = questions.every((q) =>
									questionHasExplicitAnswer(questionState, gate.id, q)
								)}
								<div class="space-y-3">
									{#each questions as q (q.id)}
										{@const key = questionDraftKey(gate.id, q.id)}
										<div class="space-y-1.5">
											<div class="font-medium text-ctp-text">{q.question}</div>
											{#if q.context}
												<p class="text-[11px] text-ctp-subtext0">{q.context}</p>
											{/if}
											<div class="space-y-1">
												{#each q.options as opt}
													{@const active = (askSelected[key] ?? []).includes(opt.label)}
													<button
														type="button"
														aria-pressed={active}
														onclick={() => toggleChoice(gate.id, q, opt.label)}
														class="w-full text-left rounded border px-2.5 py-1.5 transition cursor-pointer {active
															? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
															: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1 hover:border-ctp-surface2'}"
													>
														<div class="flex items-center justify-between gap-2">
															<span class="font-medium">{opt.label}</span>
															{#if opt.recommended}
																<span class="text-[9px] text-ctp-green font-semibold">Recommended</span>
															{/if}
														</div>
														{#if opt.description}
															<p class="text-[10px] text-ctp-subtext0 mt-0.5">{opt.description}</p>
														{/if}
													</button>
												{/each}
											</div>
											<label class="block">
												<span class="sr-only">Custom answer for {q.question}</span>
												<input
													type="text"
													bind:value={askCustom[key]}
													placeholder="Optional custom note / answer…"
													class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1 text-[11px] text-ctp-text"
												/>
											</label>
										</div>
									{/each}
									<button
										type="button"
										disabled={!ready || !missionStore.canMutate || busy}
										onclick={() => void submitAskGate(gate, questions)}
										class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
									>
										{busy ? 'Submitting…' : 'Submit Answers'}
									</button>
								</div>
							{:else if gate.request.type === 'grill'}
								{@const q = gate.request.question}
								{@const key = questionDraftKey(gate.id, q.id)}
								<div class="space-y-2.5">
									<div class="text-[11px] font-medium text-ctp-lavender">
										Grill Round {gate.request.round} · {gate.request.topic}
									</div>
									<div class="font-medium text-ctp-text">{q.question}</div>
									{#if q.context}
										<p class="text-[11px] text-ctp-subtext0">{q.context}</p>
									{/if}
									<div class="space-y-1">
										{#each q.options as opt}
											{@const active = (askSelected[key] ?? []).includes(opt.label)}
											<button
												type="button"
												aria-pressed={active}
												onclick={() => toggleChoice(gate.id, q, opt.label)}
												class="w-full text-left rounded border px-2.5 py-1.5 transition cursor-pointer {active
													? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
													: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1 hover:border-ctp-surface2'}"
											>
												<div class="flex items-center justify-between gap-2">
													<span class="font-medium">{opt.label}</span>
													{#if opt.recommended}
														<span class="text-[9px] text-ctp-green font-semibold">Recommended</span>
													{/if}
												</div>
												{#if opt.description}
													<p class="text-[10px] text-ctp-subtext0 mt-0.5">{opt.description}</p>
												{/if}
											</button>
										{/each}
									</div>
									<label class="block">
										<span class="sr-only">Custom decision for {q.question}</span>
										<input
											type="text"
											bind:value={askCustom[key]}
											placeholder="Optional custom note / decision…"
											class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1 text-[11px] text-ctp-text"
										/>
									</label>
									<button
										type="button"
										disabled={!questionHasExplicitAnswer(questionState, gate.id, q) ||
											!missionStore.canMutate ||
											busy}
										onclick={() => void submitGrillGate(gate, q)}
										class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
									>
										{busy ? 'Submitting…' : 'Submit Decision'}
									</button>
								</div>
							{:else if gate.request.type === 'brief'}
								{@const briefChunkQs = gate.request.chunks.flatMap((c) => c.questions ?? [])}
								{@const allBriefQs = [...briefChunkQs, ...(gate.request.summary_questions ?? [])]}
								<div class="space-y-3">
									<div class="flex items-start justify-between gap-2">
										<div class="space-y-1 min-w-0">
											<div class="font-semibold text-ctp-text">{gate.request.title}</div>
											<p class="text-[11px] text-ctp-subtext0">{gate.request.goal}</p>
										</div>
										<button
											type="button"
											onclick={() => {
												if (gate.request.type !== 'brief') return;
												fullBriefReader = {
													title: gate.request.title,
													subtitle: gate.request.goal,
													markdown: formatFullBriefMarkdown(gate.request)
												};
											}}
											class="shrink-0 rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2 py-0.5 text-[10px] font-medium text-ctp-lavender cursor-pointer"
										>
											Read Full ⤢
										</button>
									</div>

									{#if gate.request.tray}
										<div class="rounded border border-ctp-lavender/35 bg-ctp-lavender/8 p-2 space-y-1 text-[10.5px]">
											{#if gate.request.tray.running_summary}
												<p class="text-ctp-text">{gate.request.tray.running_summary}</p>
											{/if}
											{#if gate.request.tray.key_context.length > 0}
												<div class="text-ctp-subtext0">
													<strong class="text-ctp-subtext1">Context:</strong>
													{gate.request.tray.key_context.join(' · ')}
												</div>
											{/if}
											{#if gate.request.tray.open_questions.length > 0}
												<div class="text-ctp-status-yellow">
													<strong>Open questions:</strong>
													{gate.request.tray.open_questions.join(' · ')}
												</div>
											{/if}
										</div>
									{/if}

									{#each gate.request.chunks as chunk, idx (chunk.title + idx)}
										<details
											class="rounded border border-ctp-surface0 bg-ctp-mantle/80 p-2"
											open={isBriefChunkOpen(gate.id, idx)}
											ontoggle={(e) => {
												briefChunkOpenState[briefChunkKey(gate.id, idx)] = (
													e.currentTarget as HTMLDetailsElement
												).open;
											}}
										>
											<summary class="cursor-pointer font-medium text-ctp-text">
												{idx + 1}. {chunk.title}
											</summary>
											{#if chunk.purpose}
												<p class="mt-1 text-[10.5px] italic text-ctp-subtext0">{chunk.purpose}</p>
											{/if}
											<p class="mt-1 text-[11px] text-ctp-subtext1">{chunk.main_point}</p>
											{#if chunk.key_points.length > 0}
												<ul class="mt-1 list-disc pl-4 space-y-0.5 text-[10.5px] text-ctp-subtext0">
													{#each chunk.key_points as kp}
														<li>{kp}</li>
													{/each}
												</ul>
											{/if}
											{#if chunk.details}
												<div class="mt-1.5 rounded bg-ctp-base/80 p-2">
													<MarkdownView
														content={chunk.details}
														title={chunk.title}
														subtitle="Briefing Details"
														compact
														allowPopup
													/>
												</div>
											{/if}
											{#if chunk.remember.length > 0}
												<div class="mt-1 text-[10px] text-ctp-lavender">
													<strong>Remember:</strong> {chunk.remember.join(' · ')}
												</div>
											{/if}
											{#if chunk.questions && chunk.questions.length > 0}
												<div class="mt-2 space-y-2 border-t border-ctp-surface0 pt-2">
													{#each chunk.questions as q (q.id)}
														{@const key = questionDraftKey(gate.id, q.id)}
														<div class="space-y-1">
															<div class="font-medium text-[11px] text-ctp-text">{q.question}</div>
															{#each q.options as opt}
																{@const active = (askSelected[key] ?? []).includes(opt.label)}
																<button
																	type="button"
																	aria-pressed={active}
																	onclick={() => toggleChoice(gate.id, q, opt.label)}
																	class="w-full text-left rounded border px-2 py-1 text-[11px] cursor-pointer {active
																		? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
																		: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}"
																>
																	{opt.label}{opt.recommended ? ' (Recommended)' : ''}
																</button>
															{/each}
															<input
																type="text"
																aria-label={`Custom answer for ${q.question}`}
																bind:value={askCustom[key]}
																placeholder="Custom answer…"
																class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-text"
															/>
														</div>
													{/each}
												</div>
											{/if}
										</details>
									{/each}

									{#if gate.request.summary_questions.length > 0}
										<div class="space-y-2 border-t border-ctp-surface0 pt-2">
											{#each gate.request.summary_questions as q (q.id)}
												{@const key = questionDraftKey(gate.id, q.id)}
												<div class="space-y-1">
													<div class="font-medium text-[11px] text-ctp-text">{q.question}</div>
													{#each q.options as opt}
														{@const active = (askSelected[key] ?? []).includes(opt.label)}
														<button
															type="button"
															aria-pressed={active}
															onclick={() => toggleChoice(gate.id, q, opt.label)}
															class="w-full text-left rounded border px-2 py-1 text-[11px] cursor-pointer {active
																? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-text'
																: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1'}"
														>
															{opt.label}{opt.recommended ? ' (Recommended)' : ''}
														</button>
													{/each}
													<input
														type="text"
														aria-label={`Custom answer for ${q.question}`}
														bind:value={askCustom[key]}
														placeholder="Custom answer…"
														class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-[11px] text-ctp-text"
													/>
												</div>
											{/each}
										</div>
									{/if}

									<label class="block">
										<span class="sr-only">Brief feedback notes</span>
										<input
											type="text"
											bind:value={briefComment[gate.id]}
											placeholder="Optional feedback notes…"
											class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 text-ctp-text"
										/>
									</label>
									<div class="flex items-center gap-2">
										<button
											type="button"
											disabled={!missionStore.canMutate || busy}
											onclick={() => void submitBriefGate(gate, allBriefQs)}
											class="rounded bg-ctp-action-primary px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
										>
											{busy ? 'Submitting…' : 'Submit Brief Feedback'}
										</button>
										<a
											href="/runs/{run.id}"
											class="text-[11px] text-ctp-lavender hover:underline"
										>
											Open full view →
										</a>
									</div>
								</div>
							{:else if gate.request.type === 'harness_selection'}
								{@const liveOpts = compatibleHarnesses(gate.request.persona_id, gate.request.node_id)}
								{@const opts = liveOpts.length > 0 ? liveOpts : gate.request.compatible_harness_ids}
								<div class="space-y-2">
									<div class="font-semibold text-ctp-text">
										Select Harness for {formatFriendlyStageName(gate.request.stage_id, gate.request.stage_label)}
									</div>
									<p class="text-[11px] text-ctp-subtext0">
										{formatHarnessReason(gate.request.reason)} (blocked: <code class="font-mono">{gate.request.blocked_harness_id}</code>).
									</p>
									{#if opts.length > 0}
										<label class="block">
											<span class="sr-only">Select compatible harness</span>
											<select
												value={hselChoice[gate.id] ?? opts[0]}
												onchange={(e) => {
													hselChoice[gate.id] = (e.currentTarget as HTMLSelectElement).value;
												}}
												class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 font-mono text-ctp-text"
											>
												{#each opts as hid (hid)}
													<option value={hid}>{hid}</option>
												{/each}
											</select>
										</label>
										{#if gate.request.allow_apply_to_run}
											<label class="flex items-center gap-2 text-[11px] text-ctp-subtext1 cursor-pointer">
												<input type="checkbox" bind:checked={hselApplyRun[gate.id]} class="accent-ctp-lavender" />
												Apply to remaining stages in this Run
											</label>
										{/if}
										<button
											type="button"
											disabled={!missionStore.canMutate || busy}
											onclick={() => void submitHarnessSelection(gate, opts)}
											class="rounded bg-ctp-action-primary px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
										>
											{busy ? 'Applying…' : 'Use Selected Harness'}
										</button>
									{:else}
										<p class="text-[11px] text-ctp-status-red">
											No compatible Pi harness available on node <code class="font-mono">{gate.request.node_id}</code>. Configure models in Hub → Harnesses.
										</p>
									{/if}
								</div>
							{:else if gate.request.type === 'stage_approval'}
								<div class="space-y-2">
									<div class="font-semibold text-ctp-text">
										Approve {formatFriendlyStageName(gate.request.stage_id)}
									</div>
									<label class="block">
										<span class="sr-only">Steering instructions for next stage</span>
										<textarea
											rows="2"
											bind:value={humanNote[gate.id]}
											placeholder="Optional steering instructions passed to the next stage…"
											class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 text-[11px] text-ctp-text placeholder:text-ctp-overlay0"
										></textarea>
									</label>
									<div class="flex gap-2">
										<button
											type="button"
											disabled={!missionStore.canMutate || busy}
											onclick={() => void submitStageApproval(gate, true)}
											class="rounded bg-ctp-action-primary px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
										>
											Approve
										</button>
										<button
											type="button"
											disabled={!missionStore.canMutate || busy}
											onclick={() => void submitStageApproval(gate, false)}
											class="rounded border border-ctp-red/50 px-3 py-1.5 text-ctp-status-red cursor-pointer disabled:opacity-45"
										>
											Reject
										</button>
									</div>
								</div>
							{/if}
							</fieldset>
						</div>
					{/each}
				</section>
			{/if}

			<!-- Requirement Description -->
			{#if requirement?.description}
				<section class="space-y-1">
					<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-overlay1">
						Goal
					</h3>
					<div class="rounded-lg border border-ctp-surface0 bg-ctp-base/70 p-2.5">
						<MarkdownView
							content={requirement.description}
							title={requirement.title}
							subtitle={`Requirement · ${requirement.slug}`}
							compact
							allowPopup
							maxHeightClass="max-h-36"
						/>
					</div>
				</section>
			{/if}

			<!-- Plan & Changes Checklist -->
			{#if activePlan && changes.length > 0}
				<section class="space-y-2">
					<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-overlay1">
						Plan v{activePlan.version} · Changes ({changes.length})
					</h3>
					<div class="space-y-1.5">
						{#each changes as ch (ch.id)}
							{@const prs = changePrs.filter((p) => p.change_id === ch.id)}
							<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5 space-y-1">
								<div class="flex items-start justify-between gap-2">
									<span class="font-medium text-ctp-text leading-snug">{ch.title}</span>
									<span
										class="shrink-0 rounded border px-1.5 py-0.2 text-[9px] font-medium uppercase {changeStatusBadge(
											ch.status
										)}"
									>
										{ch.status.replace(/_/g, ' ')}
									</span>
								</div>
								{#if prs.length > 0}
									<div class="flex flex-wrap gap-2 text-[10px]">
										{#each prs as pr (pr.id)}
											{#if pr.pr_url && pr.pr_url.startsWith('https://')}
												<a
													href={pr.pr_url}
													target="_blank"
													rel="noopener noreferrer"
													class="font-mono text-ctp-blue hover:underline"
												>
													{pr.repo_slug} #{pr.pr_number} ↗
												</a>
											{:else if pr.pr_number}
												<span class="font-mono text-ctp-subtext0">
													{pr.repo_slug} #{pr.pr_number}
												</span>
											{/if}
										{/each}
									</div>
								{/if}
							</div>
						{/each}
					</div>
				</section>
			{/if}

			<!-- Quick Steer (strictly for live, handle-bearing, verdict-free harness attempts while NOT in takeover!) -->
			{#if steerableAttempts.length > 0}
				{@const targetSteerAttempt =
					steerableAttempts.find((a) => a.id === selectedSteerAttemptId) ?? steerableAttempts[0]}
				<form onsubmit={sendQuickSteer} class="space-y-1.5">
					<div class="flex flex-wrap items-center justify-between gap-1.5">
						<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-overlay1">
							Quick Steer Agent
						</h3>
						{#if targetSteerAttempt}
							<span class="rounded border border-ctp-peach/45 bg-ctp-peach/12 px-1.5 py-0.2 font-mono text-[10px] text-ctp-peach">
								Target: {attemptLabel(targetSteerAttempt)} #{targetSteerAttempt.attempt_no}
							</span>
						{/if}
					</div>
					{#if steerableAttempts.length > 1}
						<label class="block">
							<span class="sr-only">Choose target agent pane to steer</span>
							<select
								bind:value={selectedSteerAttemptId}
								class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1 text-[11px] text-ctp-text"
							>
								{#each steerableAttempts as att (att.id)}
									<option value={att.id}>{attemptLabel(att)}</option>
								{/each}
							</select>
						</label>
					{/if}
					<div class="flex gap-1.5">
						<input
							type="text"
							aria-label="Steering instruction for running agent"
							value={steerTextByAttempt[selectedSteerAttemptId] ?? ''}
							oninput={(e) => {
								steerTextByAttempt[selectedSteerAttemptId] = (
									e.currentTarget as HTMLInputElement
								).value;
							}}
							placeholder="Send a gentle course-correction without taking over…"
							class="flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text placeholder:text-ctp-overlay0"
						/>
						<button
							type="submit"
							disabled={!missionStore.canMutate ||
								!(steerTextByAttempt[selectedSteerAttemptId] ?? '').trim() ||
								steering}
							class="rounded-md bg-ctp-surface0 hover:bg-ctp-surface1 border border-ctp-surface1 px-3 py-1.5 font-medium text-ctp-text cursor-pointer disabled:opacity-45"
						>
							{steering ? '…' : 'Steer'}
						</button>
					</div>
				</form>
			{/if}

			<!-- Inline Operator Comments (Track 1B PR 2) -->
			<details class="rounded-lg border border-ctp-surface0 bg-ctp-base/60 p-3">
				<summary class="cursor-pointer text-[11px] font-semibold uppercase tracking-wider text-ctp-overlay1 select-none flex items-center justify-between gap-2">
					<span>Operator Comments ({runComments.length})</span>
					<span class="font-normal normal-case text-[10px] text-ctp-subtext0">
						Read by later stages
					</span>
				</summary>
				<div class="mt-2.5 space-y-2.5">
					{#if runComments.length > 0}
						<ul class="space-y-1.5 max-h-48 overflow-y-auto">
							{#each runComments as comment (comment.id)}
								<li class="rounded border border-ctp-surface0 bg-ctp-mantle p-2 space-y-0.5">
									<div class="flex flex-wrap items-center gap-1.5 text-[10px] text-ctp-overlay1 font-mono">
										<span>{new Date(comment.created_at_ms).toLocaleTimeString()}</span>
										{#if comment.stage_id}
											<span class="rounded bg-ctp-surface0 px-1 py-0.2">{comment.stage_id}</span>
										{/if}
									</div>
									<p class="whitespace-pre-wrap text-[11.5px] text-ctp-subtext1">{comment.body}</p>
								</li>
							{/each}
						</ul>
					{:else}
						<p class="text-[11px] italic text-ctp-overlay1">No comments yet.</p>
					{/if}
					<form onsubmit={handleDrawerAddComment} class="space-y-1.5">
						<textarea
							rows="2"
							maxlength="8192"
							aria-label="Add operator comment for this run"
							value={commentDraftByRun[run.id] ?? ''}
							oninput={(e) => {
								commentDraftByRun[run.id] = (e.currentTarget as HTMLTextAreaElement).value;
							}}
							placeholder="Add context or constraints for later stages…"
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-mantle p-2 text-[11.5px] text-ctp-text placeholder:text-ctp-overlay0"
						></textarea>
						<div class="flex justify-end">
							<button
								type="submit"
								disabled={!missionStore.canMutate ||
									savingComment ||
									!(commentDraftByRun[run.id] ?? '').trim()}
								class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1 text-[11px] font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
							>
								{savingComment ? 'Saving…' : 'Add Comment'}
							</button>
						</div>
					</form>
				</div>
			</details>

			<!-- Collapsible Technical Details -->
			<details class="rounded-lg border border-ctp-surface0 bg-ctp-base/60 p-3">
				<summary class="cursor-pointer text-[11px] font-semibold uppercase tracking-wider text-ctp-overlay1 select-none">
					Technical Details &amp; Telemetry
				</summary>
				<dl class="mt-2.5 grid grid-cols-2 gap-x-3 gap-y-1.5 text-[11px]">
					<dt class="text-ctp-subtext0">Run ID</dt>
					<dd class="font-mono text-ctp-text truncate">{run.id}</dd>

					<dt class="text-ctp-subtext0">Workflow</dt>
					<dd class="font-mono text-ctp-text truncate">{run.workflow_id}</dd>

					<dt class="text-ctp-subtext0">Node / Harness</dt>
					<dd class="font-mono text-ctp-text truncate">
						{run.node_id} · {run.harness_id}
					</dd>

					{#if display.activePersonaName}
						<dt class="text-ctp-subtext0">Active Persona</dt>
						<dd class="text-ctp-text truncate">{display.activePersonaName}</dd>
					{/if}

					<dt class="text-ctp-subtext0">Repositories</dt>
					<dd class="font-mono text-ctp-text truncate">
						{run.workspace.repos.map((r) => r.slug).join(', ')}
					</dd>

					{#if runSummary}
						<dt class="text-ctp-subtext0">Tokens (In / Out)</dt>
						<dd class="font-mono text-ctp-text">
							{runSummary.total_input_tokens.toLocaleString()} / {runSummary.total_output_tokens.toLocaleString()}
						</dd>

						<dt class="text-ctp-subtext0">Est. Cost</dt>
						<dd class="font-mono text-ctp-green">{runSummary.total_cost_usd.toFixed(4)} USD</dd>
					{/if}

					<dt class="text-ctp-subtext0">Attempts</dt>
					<dd class="font-mono text-ctp-text">{attempts.length}</dd>
				</dl>
			</details>
		</div>
	{:else if runId}
		<header class="shrink-0 border-b border-ctp-surface0 px-4 py-3.5 flex items-center justify-between gap-2">
			<div class="min-w-0">
				<h2 class="text-sm font-semibold text-ctp-text truncate">Task {runId}</h2>
				<p class="text-xs text-ctp-subtext0">
					{missionStore.loading || missionStore.reconnecting
						? 'Syncing latest task state…'
						: 'This run is no longer in the current snapshot (archived or deleted).'}
				</p>
			</div>
			<button
				type="button"
				onclick={onClose}
				aria-label="Close task drawer"
				class="shrink-0 rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-xs text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
			>
				✕
			</button>
		</header>
	{/if}
</aside>

{#if run}
	<DagMindmapPopupModal
		open={drawerMindmapOpen}
		snapshot={missionStore.snapshot}
		runId={run.id}
		nestedModalOpen={drawerTerminalAttempt !== null ||
			drawerStructuredModal !== null ||
			fullBriefReader !== null}
		onClose={() => (drawerMindmapOpen = false)}
		onOpenTerminal={(id) => (drawerTerminalAttemptId = id)}
		onInspectStructured={(title, subtitle, data) =>
			(drawerStructuredModal = { title, subtitle, data })}
	/>
{/if}

<MarkdownPopupModal
	open={fullBriefReader !== null}
	title={fullBriefReader?.title ?? 'Briefing'}
	subtitle={fullBriefReader?.subtitle ?? ''}
	content={fullBriefReader?.markdown ?? ''}
	onClose={() => (fullBriefReader = null)}
/>

<StructuredDataPopupModal
	open={drawerStructuredModal !== null}
	title={drawerStructuredModal?.title ?? 'Structured Data'}
	subtitle={drawerStructuredModal?.subtitle ?? ''}
	data={drawerStructuredModal?.data ?? null}
	onClose={() => (drawerStructuredModal = null)}
/>

<TerminalPopupModal
	open={drawerTerminalAttempt !== null}
	attempt={drawerTerminalAttempt}
	onClose={() => (drawerTerminalAttemptId = null)}
/>
