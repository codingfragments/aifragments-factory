<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { activePlanPrsForRun } from '$lib/attention';
	import { factoryApi } from '$lib/api';
	import { formatRunStatus, statusBadgeClasses } from '$lib/board';
	import {
		buildAskGateResponse,
		buildBriefGateResponse,
		buildGrillGateResponse,
		questionHasExplicitAnswer as sharedQuestionHasExplicitAnswer
	} from '$lib/gate-answers';
	import CopyPill from '$lib/components/CopyPill.svelte';
	import DagMindmapPopupModal from '$lib/components/DagMindmapPopupModal.svelte';
	import DecisionTrailPanel from '$lib/components/DecisionTrailPanel.svelte';
	import GateSubmittingBanner from '$lib/components/GateSubmittingBanner.svelte';
	import InitialPromptContextModal from '$lib/components/InitialPromptContextModal.svelte';
	import MarkdownPopupModal from '$lib/components/MarkdownPopupModal.svelte';
	import MarkdownView from '$lib/components/MarkdownView.svelte';
	import PrSensorWarningBanner from '$lib/components/PrSensorWarningBanner.svelte';
	import SessionChatViewer from '$lib/components/SessionChatViewer.svelte';
	import StructuredDataPopupModal from '$lib/components/StructuredDataPopupModal.svelte';
	import TaskHistoryDag from '$lib/components/TaskHistoryDag.svelte';
	import TerminalPopupModal from '$lib/components/TerminalPopupModal.svelte';
	import WorktreeInspectPanel from '$lib/components/WorktreeInspectPanel.svelte';
	import { isLiveAttemptStatus, isRunWaitingWithoutPrSensor } from '$lib/dag';
	import {
		buildDecisionTrail,
		extractRunPrFeedbackEvents,
		formatFullBriefMarkdown,
		isStageAuditCommentBody
	} from '$lib/decisions';
	import { findExternalMergeInterventionTarget, canPromoteRunToStacked } from '$lib/prs';
	import { extractRunQuickCopyTargets } from '$lib/runs-list';
	import { parseStructuredData, type ParsedStructuredData } from '$lib/structured-data';
	import { formatFriendlyStageName, getAttemptTerminalState } from '$lib/task-display';
	import {
		isWorkflowExecutableHarness,
		nodeProvidesHarness,
		resolveModelsForPersonaOnHarness
	} from '$lib/harnesses';
	import { getWorkKindMeta } from '$lib/workflow-dag';
	import type {
		ArchCheckReport,
		AskQuestion,
		GateRecord,
		HarnessSelectionReason,
		InterveneAction,
		JsonValue,
		PlanConcurrencyReport,
		StageAttemptStatus,
		SteerMode
	} from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';

	let harnessSelectionChoice = $state<Record<string, string>>({});
	let harnessSelectionApplyToRun = $state<Record<string, boolean>>({});
	let interveneNote = $state('');
	let intervening = $state<InterveneAction | null>(null);
	let interveneError = $state<string | null>(null);
	let selectedSessionAttemptId = $state<string>('');
	let terminalPopupOpen = $state<boolean>(false);
	let dagMindmapOpen = $state<boolean>(false);
	let dagMindmapFocusNodeId = $state<string | null>(null);
	let initialPromptOpen = $state<boolean>(false);
	let sessionTab = $state<'transcript' | 'decisions'>('transcript');
	let structuredModal = $state<{
		title: string;
		subtitle: string;
		data: ParsedStructuredData;
	} | null>(null);

	function openStructuredModal(title: string, subtitle: string, data: ParsedStructuredData) {
		structuredModal = { title, subtitle, data };
	}

	// Anti-flicker (`fb-80ecbfd3`): pin the viewed attempt once initialized so background stage
	// transitions NEVER yank the user out of what they are reading — show a "Jump to latest" pill instead!
	let lastInitializedSessionRunId = $state<string>('');
	$effect(() => {
		const rid = runId;
		if (rid !== lastInitializedSessionRunId) {
			lastInitializedSessionRunId = rid;
			selectedSessionAttemptId = '';
			terminalPopupOpen = false;
			initialPromptOpen = false;
			structuredModal = null;
		}
		if (!selectedSessionAttemptId && attempts.length > 0) {
			const latestHarness = [...attempts].reverse().find((a) => a.stage_kind === 'harness');
			selectedSessionAttemptId = (latestHarness ?? attempts[attempts.length - 1]).id;
		}
	});

	const selectedSessionAttempt = $derived.by(() => {
		if (selectedSessionAttemptId) {
			const hit = attempts.find((a) => a.id === selectedSessionAttemptId);
			if (hit) return hit;
		}
		const latestHarness = [...attempts].reverse().find((a) => a.stage_kind === 'harness');
		return latestHarness ?? latestAttempt ?? null;
	});
	// P2 #11: Compare chronological position against the truly newest attempt so "Jump to latest"
	// NEVER points backwards to an older finished harness when viewing a newer non-harness attempt!
	const latestSessionCandidate = $derived.by(() => latestAttempt ?? null);
	const hasNewerAttemptAvailable = $derived.by(() => {
		if (!latestSessionCandidate || !selectedSessionAttempt) return false;
		if (latestSessionCandidate.id === selectedSessionAttempt.id) return false;
		const selIdx = attempts.findIndex((a) => a.id === selectedSessionAttempt.id);
		const latIdx = attempts.findIndex((a) => a.id === latestSessionCandidate.id);
		return latIdx > selIdx;
	});
	const latestSessionCandidateIsActive = $derived.by(() =>
		Boolean(
			latestSessionCandidate &&
				(latestSessionCandidate.status === 'running' ||
					latestSessionCandidate.status === 'waiting_for_human' ||
					latestSessionCandidate.status === 'waiting_for_external' ||
					latestSessionCandidate.status === 'paused_for_takeover')
		)
	);

	async function triggerIntervention(action: InterveneAction, changeId?: string) {
		if (!run || intervening) return;
		intervening = action;
		interveneError = null;
		try {
			const res = await missionStore.interveneRun(run.id, action, interveneNote, changeId);
			if (!res.ok) {
				interveneError = res.error ?? 'Intervention failed.';
			} else {
				interveneNote = '';
			}
		} finally {
			intervening = null;
		}
	}

	function formatHarnessSelectionReason(reason: HarnessSelectionReason): string {
		switch (reason) {
			case 'declined_persona':
				return 'Persona is explicitly declined on this harness';
			case 'no_models_configured':
				return 'No models are mapped for this persona on this harness';
			case 'node_unsupported':
				return 'Pinned worker node does not provide this harness';
		}
	}

	function liveCompatibleHarnessesForGate(personaId: string, nodeId: string): string[] {
		const node = missionStore.snapshot.nodes.find((n) => n.id === nodeId);
		const group = run?.node_group_id
			? (missionStore.snapshot.node_groups ?? []).find((g) => g.id === run.node_group_id)
			: undefined;
		const persona = missionStore.snapshot.personas.find((p) => p.id === personaId);
		const profiles = missionStore.snapshot.harness_profiles ?? [];
		return profiles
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
				if (persona) {
					const { models } = resolveModelsForPersonaOnHarness(hp, persona);
					if (models.length === 0) return false;
				}
				return true;
			})
			.map((hp) => hp.id);
	}

	const runId = $derived(page.params.id ?? '');
	const run = $derived(missionStore.snapshot.runs.find((r) => r.id === runId));
	const mergeTarget = $derived(findExternalMergeInterventionTarget(missionStore.snapshot, runId));
	const requirement = $derived(
		run ? missionStore.snapshot.requirements.find((r) => r.id === run.requirement_id) : undefined
	);
	const attempts = $derived(
		missionStore.snapshot.stage_attempts
			.filter((a) => a.run_id === runId)
			.sort((a, b) => a.started_at_ms - b.started_at_ms)
	);
	const latestAttempt = $derived(attempts.length > 0 ? attempts[attempts.length - 1] : undefined);
	const firstAttempt = $derived(attempts.length > 0 ? attempts[0] : undefined);
	const ancestryDecisionCount = $derived(
		buildDecisionTrail({
			snapshot: missionStore.snapshot,
			runId,
			selectedAttemptId: selectedSessionAttempt?.id ?? latestAttempt?.id ?? null,
			includeParents: true
		}).length
	);
	const inspectWorktrees = $derived.by(() => {
		if (!run) return [];
		const activePlan = (missionStore.snapshot.plans ?? []).find(
			(p) => p.run_id === run.id && p.status === 'active'
		);
		const activeWts = (missionStore.snapshot.changes ?? [])
			.filter(
				(c) =>
					c.run_id === run.id &&
					(!activePlan || c.plan_id === activePlan.id) &&
					(c.status === 'running' ||
						c.status === 'waiting_for_human' ||
						c.status === 'waiting_for_external' ||
						c.status === 'needs_intervention')
			)
			.flatMap((c) => c.workspace?.repos ?? []);
		return activeWts.length > 0 ? activeWts : (run.workspace?.repos ?? []);
	});
	const isTerminal = $derived(
		latestAttempt
			? latestAttempt.verdict !== null ||
				(['succeeded', 'failed', 'aborted'] as StageAttemptStatus[]).includes(latestAttempt.status)
			: true
	);
	const gates = $derived(missionStore.snapshot.gates.filter((g) => g.run_id === runId));
	const pendingGates = $derived(gates.filter((g) => g.status === 'pending'));
	const runComments = $derived(
		(missionStore.snapshot.run_comments ?? [])
			.filter((c) => c.run_id === runId && !isStageAuditCommentBody(c.body))
			.sort((a, b) => a.created_at_ms - b.created_at_ms)
	);
	const project = $derived(
		run ? missionStore.snapshot.projects.find((p) => p.id === requirement?.project_id) : undefined
	);
	const activePlanPrs = $derived(run ? activePlanPrsForRun(missionStore.snapshot, run.id) : []);
	const copyTargets = $derived(run ? extractRunQuickCopyTargets(run, activePlanPrs) : null);
	const targetRepos = $derived(
		requirement
			? missionStore.snapshot.repositories.filter((r) =>
					requirement.target_repo_ids.includes(r.id)
				)
			: []
	);
	// Archive is always offered at a human step and once a Run reached a stable final state.
	const latestIsHumanStage = $derived(latestAttempt?.stage_kind === 'human');
	const runIsFinal = $derived(
		!!run && (run.status === 'completed' || run.status === 'cancelled' || run.status === 'failed')
	);
	const canArchiveTask = $derived(
		!!requirement &&
			requirement.status !== 'archived' &&
			(runIsFinal || latestIsHumanStage || pendingGates.length > 0)
	);
	const summary = $derived(
		missionStore.snapshot.telemetry_summaries.find((t) => t.run_id === runId)
	);
	const events = $derived(missionStore.runEvents[runId] ?? []);

	let steerMessage = $state('');
	let steerMode = $state<SteerMode>('steer');
	let handbackNote = $state('');
	let commentDraft = $state('');
	let savingComment = $state(false);
	let closingRun = $state(false);
	let promotingStacked = $state(false);
	let togglingAutoMerge = $state(false);

	const stackPromo = $derived(
		run ? canPromoteRunToStacked(missionStore.snapshot, run.id) : { eligible: false, queuedCount: 0 }
	);

	async function handlePromoteStacked() {
		if (!run || promotingStacked || !missionStore.canMutate) return;
		promotingStacked = true;
		try {
			await missionStore.promoteRunToStacked(run.id);
		} finally {
			promotingStacked = false;
		}
	}

	async function handleToggleRunAutoMerge() {
		if (!run || togglingAutoMerge || !missionStore.canMutate) return;
		togglingAutoMerge = true;
		try {
			await missionStore.updateRunAutoMerge(run.id, !run.auto_merge_when_green);
		} finally {
			togglingAutoMerge = false;
		}
	}

	let selectedMulti = $state<Record<string, string[]>>({});
	let customText = $state<Record<string, string>>({});
	let briefNotes = $state<Record<string, string>>({});
	let editedPlanYaml = $state<Record<string, string>>({});
	let gateSteeringNote = $state<Record<string, string>>({});
	let pollingRunPrs = $state(false);
	let fullBriefPopup = $state<{ title: string; subtitle: string; markdown: string } | null>(null);
	let planYamlInspectError = $state<Record<string, string | null>>({});

	const latestRunPlan = $derived.by(() => {
		if (!run) return null;
		const list = (missionStore.snapshot.plans ?? [])
			.filter((p) => p.run_id === run.id)
			.sort((a, b) => b.version - a.version);
		return list[0] ?? null;
	});

	function inspectPlanYaml(gateId: string, rawYaml: string, label: string) {
		const parsed = parseStructuredData(rawYaml, 'yaml');
		if (!parsed) {
			planYamlInspectError = {
				...planYamlInspectError,
				[gateId]: 'Could not parse YAML — fix syntax errors to inspect the structured tree.'
			};
			return;
		}
		planYamlInspectError = { ...planYamlInspectError, [gateId]: null };
		openStructuredModal(label, run?.id ?? '', parsed);
	}

	const selectedAttemptPrFeedback = $derived.by(() => {
		if (!run || !selectedSessionAttempt) return [];
		const waits = (missionStore.snapshot.external_waits ?? []).filter((w) => w.run_id === run.id);
		// Attribute feedback strictly to the originating wait that spawned this remediation attempt
		// (or to this wait attempt itself), preventing earlier cycles from bleeding into later attempts!
		const originatingWait =
			selectedSessionAttempt.stage_kind === 'wait'
				? waits.find((w) => w.attempt_id === selectedSessionAttempt.id)
				: selectedSessionAttempt.parent_attempt_id
					? waits.find((w) => w.attempt_id === selectedSessionAttempt.parent_attempt_id)
					: undefined;
		if (!originatingWait) return [];
		return extractRunPrFeedbackEvents(
			missionStore.snapshot,
			run.id,
			selectedSessionAttempt.change_id ?? null,
			originatingWait.id
		);
	});

	const hasPollableRunPr = $derived(
		Boolean(
			run &&
				!runIsFinal &&
				(run.status === 'waiting_for_external' ||
					activePlanPrs.some(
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
	let planEditSeq = $state<Record<string, number>>({});
	let acknowledgeBlockers = $state<Record<string, boolean>>({});
	let acknowledgedForYaml = $state<Record<string, string>>({});
	let refreshedConcurrency = $state<Record<string, PlanConcurrencyReport | null>>({});
	let analyzedPlanYaml = $state<Record<string, string>>({});
	// P1 #5: Key structured reports & errors strictly by `runId` so navigating between Runs
	// NEVER leaks a previous Run's findings or suppresses a failed fetch!
	let structuredConcurrencyByRun = $state<Record<string, PlanConcurrencyReport | null>>({});
	let structuredConcurrencyErrorByRun = $state<Record<string, string | null>>({});
	let analyzePlanError = $state<Record<string, string | null>>({});
	let analyzingGateId = $state<string | null>(null);
	let historyView = $state<'dag' | 'list'>('dag');

	function handlePlanYamlEdited(gateId: string) {
		const nextSeq = (planEditSeq[gateId] ?? 0) + 1;
		planEditSeq = { ...planEditSeq, [gateId]: nextSeq };
		// P1 #8: Every edit immediately invalidates any prior refreshed report & blocker acknowledgment!
		refreshedConcurrency = { ...refreshedConcurrency, [gateId]: null };
		analyzedPlanYaml = { ...analyzedPlanYaml, [gateId]: '' };
		analyzePlanError = { ...analyzePlanError, [gateId]: null };
		acknowledgeBlockers = { ...acknowledgeBlockers, [gateId]: false };
		acknowledgedForYaml = { ...acknowledgedForYaml, [gateId]: '' };
	}

	async function handleReanalyzeEditedPlan(gateId: string) {
		const yaml = (editedPlanYaml[gateId] ?? '').trim();
		if (!yaml || !runId) return;
		const reqSeq = planEditSeq[gateId] ?? 0;
		analyzingGateId = gateId;
		analyzePlanError = { ...analyzePlanError, [gateId]: null };
		try {
			const report = await factoryApi.analyzeRunPlan(runId, yaml);
			// Discard stale out-of-order response if user already edited again!
			if ((planEditSeq[gateId] ?? 0) !== reqSeq) return;
			refreshedConcurrency = { ...refreshedConcurrency, [gateId]: report };
			analyzedPlanYaml = { ...analyzedPlanYaml, [gateId]: yaml };
			acknowledgeBlockers = { ...acknowledgeBlockers, [gateId]: false };
			acknowledgedForYaml = { ...acknowledgedForYaml, [gateId]: '' };
		} catch (err) {
			if ((planEditSeq[gateId] ?? 0) !== reqSeq) return;
			// Failed re-analysis MUST clear previous successful report & acknowledgment!
			refreshedConcurrency = { ...refreshedConcurrency, [gateId]: null };
			analyzedPlanYaml = { ...analyzedPlanYaml, [gateId]: '' };
			acknowledgeBlockers = { ...acknowledgeBlockers, [gateId]: false };
			acknowledgedForYaml = { ...acknowledgedForYaml, [gateId]: '' };
			analyzePlanError = {
				...analyzePlanError,
				[gateId]: err instanceof Error ? err.message : 'Failed to analyze edited plan.yaml'
			};
		} finally {
			if (analyzingGateId === gateId) {
				analyzingGateId = null;
			}
		}
	}

	// Anti-flicker (`fb-80ecbfd3`): Split active-run event loading from gate artifact/concurrency
	// preloading so background SSE snapshot refreshes NEVER re-fetch events or already-loaded artifacts!
	$effect(() => {
		const rid = runId;
		const isStatic = missionStore.staticMode;
		missionStore.setActiveRunId(rid || null);
		if (rid && !isStatic) {
			void missionStore.loadRunEvents(rid);
		}
		return () => missionStore.setActiveRunId(null);
	});

	const pendingGateArtifactIdsKey = $derived(
		pendingGates
			.flatMap((g) =>
				g.request.type === 'stage_approval' || g.request.type === 'human_stage_decision'
					? g.request.artifact_ids
					: []
			)
			.sort()
			.join(',')
	);
	const needsStructuredConcurrencyForRun = $derived(
		pendingGates.some((g) => {
			if (g.request.type === 'stage_approval') {
				return g.request.artifact_ids.some(
					(id) =>
						missionStore.snapshot.artifacts.find((a) => a.id === id)?.name ===
						'plan-concurrency-report.json'
				);
			}
			if (g.request.type === 'human_stage_decision') {
				return (
					g.request.concurrency_review_required ||
					g.request.allow_plan_edit ||
					g.request.artifact_ids.some(
						(id) =>
							missionStore.snapshot.artifacts.find((a) => a.id === id)?.name ===
							'plan-concurrency-report.json'
					)
				);
			}
			return false;
		})
	);

	$effect(() => {
		const idsKey = pendingGateArtifactIdsKey;
		if (!idsKey) return;
		for (const artId of idsKey.split(',')) {
			if (artId && !missionStore.artifactContents[artId]) {
				void missionStore.loadArtifactContent(artId);
			}
		}
	});

	$effect(() => {
		const reqRunId = runId;
		const needed = needsStructuredConcurrencyForRun;
		if (!needed || !reqRunId || missionStore.staticMode) return;
		let cancelled = false;
		factoryApi
			.getRunConcurrencyReport(reqRunId)
			.then((rep) => {
				if (!cancelled) {
					structuredConcurrencyByRun = { ...structuredConcurrencyByRun, [reqRunId]: rep };
					structuredConcurrencyErrorByRun = {
						...structuredConcurrencyErrorByRun,
						[reqRunId]: null
					};
				}
			})
			.catch((err) => {
				if (!cancelled) {
					structuredConcurrencyByRun = { ...structuredConcurrencyByRun, [reqRunId]: null };
					structuredConcurrencyErrorByRun = {
						...structuredConcurrencyErrorByRun,
						[reqRunId]:
							err instanceof Error
								? err.message
								: 'Failed to load structured concurrency report'
					};
				}
			});
		return () => {
			cancelled = true;
		};
	});

	function tryParseArchReport(raw: string | undefined): ArchCheckReport | null {
		if (!raw) return null;
		try {
			const parsed = JSON.parse(raw) as Partial<ArchCheckReport>;
			if (typeof parsed.verdict === 'string' && Array.isArray(parsed.violations)) {
				return parsed as ArchCheckReport;
			}
		} catch {
			// not an ArchCheckReport JSON
		}
		return null;
	}

	function tryParseConcurrencyReport(raw: string | undefined): PlanConcurrencyReport | null {
		if (!raw) return null;
		try {
			const parsed = JSON.parse(raw) as Partial<PlanConcurrencyReport>;
			if (
				parsed &&
				Array.isArray(parsed.waves) &&
				Array.isArray(parsed.findings) &&
				typeof parsed.effective_max_parallelism === 'number'
			) {
				return parsed as PlanConcurrencyReport;
			}
		} catch {
			// not a PlanConcurrencyReport JSON
		}
		return null;
	}

	async function handleSteer(e: SubmitEvent) {
		e.preventDefault();
		if (!latestAttempt || isTerminal || !steerMessage.trim()) return;
		await missionStore.steerStage(latestAttempt.id, steerMode, steerMessage.trim());
		steerMessage = '';
	}

	function toggleChoice(gateId: string, q: AskQuestion, label: string) {
		const key = `${gateId}:${q.id}`;
		const prev = selectedMulti[key] ?? [];
		if (q.multi_select) {
			selectedMulti[key] = prev.includes(label)
				? prev.filter((item) => item !== label)
				: [...prev, label];
		} else {
			selectedMulti[key] = [label];
		}
	}

	function questionHasExplicitAnswer(gateId: string, q: AskQuestion): boolean {
		return sharedQuestionHasExplicitAnswer({ selected: selectedMulti, custom: customText }, gateId, q);
	}

	async function submitAskGate(gate: GateRecord, questions: AskQuestion[]) {
		if (!questions.every((q) => questionHasExplicitAnswer(gate.id, q))) return;
		await missionStore.resolveGate(
			gate.id,
			buildAskGateResponse({ selected: selectedMulti, custom: customText }, gate.id, questions)
		);
	}

	async function submitBriefGate(
		gate: GateRecord,
		chunkQuestions: AskQuestion[],
		summaryQuestions: AskQuestion[]
	) {
		await missionStore.resolveGate(
			gate.id,
			buildBriefGateResponse(
				{ selected: selectedMulti, custom: customText },
				gate.id,
				[...chunkQuestions, ...summaryQuestions],
				briefNotes[gate.id] ?? ''
			)
		);
	}

	async function submitGrillGate(gate: GateRecord, q: AskQuestion) {
		if (!questionHasExplicitAnswer(gate.id, q)) return;
		await missionStore.resolveGate(
			gate.id,
			buildGrillGateResponse({ selected: selectedMulti, custom: customText }, gate.id, q)
		);
	}

	async function handleAddComment() {
		const body = commentDraft.trim();
		if (!body || !runId) return;
		savingComment = true;
		try {
			// Stage identity is derived server-side from the bound attempt (never guessed here).
			const saved = await missionStore.addRunComment(runId, body, {
				stageId: null,
				attemptId: latestAttempt?.id ?? null
			});
			if (saved) commentDraft = '';
		} finally {
			savingComment = false;
		}
	}

	// PR 3 (#28): Run-level Archive/Restore & Linked Resubmit (`parent_run_id`)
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
	const isArchivedRun = $derived(
		!!run && (run.archived_at_ms != null || requirement?.status === 'archived')
	);
	let archivingRun = $state(false);
	let resubmitOpen = $state(false);
	let resubmitTitle = $state('');
	let resubmitDesc = $state('');
	let resubmitNotes = $state('');
	let resubmitWorkflowId = $state('');
	let resubmitUnavailableWorkflowId = $state<string | null>(null);
	let resubmitRepoIds = $state<string[]>([]);
	let resubmitMissingRepos = $state<string[]>([]);
	let resubmitSubmitting = $state(false);
	let resubmitError = $state<string | null>(null);

	const resubmitProjectRepos = $derived(
		requirement
			? missionStore.snapshot.repositories.filter((r) => r.project_id === requirement.project_id)
			: []
	);
	const resubmitWorkflowValid = $derived(
		resubmitWorkflowId === 'default-sdlc-v1' ||
			missionStore.workflows.some((w) => w.id === resubmitWorkflowId)
	);

	function openResubmitDialog() {
		if (!run || !requirement) return;
		const projRepoIds = missionStore.snapshot.repositories
			.filter((r) => r.project_id === requirement.project_id)
			.map((r) => r.id);
		const originalRepos =
			requirement.target_repo_ids.length > 0
				? requirement.target_repo_ids
				: run.workspace.repos.map((w) => w.repo_id);
		const matchedRepos = originalRepos.filter((id) => projRepoIds.includes(id));
		const missingRepos = originalRepos.filter((id) => !projRepoIds.includes(id));
		const wfAvailable =
			run.workflow_id === 'default-sdlc-v1' ||
			missionStore.workflows.some((w) => w.id === run.workflow_id);

		resubmitTitle = requirement.title;
		resubmitDesc = requirement.description;
		resubmitNotes = '';
		resubmitWorkflowId = wfAvailable ? run.workflow_id : '';
		resubmitUnavailableWorkflowId = wfAvailable ? null : run.workflow_id;
		// PR 3 P1 #5: NEVER silently broaden scope to all project repos!
		resubmitRepoIds = matchedRepos;
		resubmitMissingRepos = missingRepos;
		resubmitError = null;
		resubmitOpen = true;
	}

	function toggleResubmitRepo(repoId: string) {
		resubmitRepoIds = resubmitRepoIds.includes(repoId)
			? resubmitRepoIds.filter((id) => id !== repoId)
			: [...resubmitRepoIds, repoId];
	}

	async function handleArchiveRunToggle() {
		if (!run || archivingRun) return;
		archivingRun = true;
		try {
			await missionStore.archiveRun(run.id, isArchivedRun);
		} finally {
			archivingRun = false;
		}
	}

	async function handleSubmitResubmit(ev: SubmitEvent) {
		ev.preventDefault();
		if (!run || !requirement || resubmitSubmitting) return;
		if (resubmitRepoIds.length === 0) {
			resubmitError = 'Select at least one target repository before resubmitting.';
			return;
		}
		if (!resubmitWorkflowValid) {
			resubmitError = `Select a workflow from the active catalog before resubmitting.`;
			return;
		}
		resubmitSubmitting = true;
		resubmitError = null;
		try {
			const finalDescription = resubmitNotes.trim()
				? `${resubmitDesc.trimEnd()}\n\n## Follow-up Notes (from ${run.id})\n${resubmitNotes.trim()}`
				: resubmitDesc;
			const newRunId = await missionStore.startRequirement({
				project_id: requirement.project_id,
				title: resubmitTitle.trim() || requirement.title,
				description: finalDescription,
				target_repo_ids: resubmitRepoIds,
				work_kind: requirement.work_kind,
				workflow_yaml: null,
				workflow_id: resubmitWorkflowId,
				harness_id: run.harness_id || undefined,
				parent_run_id: run.id
			});
			if (newRunId) {
				resubmitOpen = false;
				await goto(`/runs/${newRunId}`);
			} else {
				resubmitError =
					missionStore.notice?.detail ??
					missionStore.notice?.title ??
					'Failed to resubmit run.';
			}
		} finally {
			resubmitSubmitting = false;
		}
	}

	async function handleAbortRun() {
		if (!runId) return;
		closingRun = true;
		try {
			await missionStore.abortRun(runId, 'operator_abort');
		} finally {
			closingRun = false;
		}
	}

	async function handleArchiveTask() {
		if (!requirement) return;
		closingRun = true;
		try {
			await missionStore.archiveRequirement(requirement.id, 'operator_archive');
		} finally {
			closingRun = false;
		}
	}
</script>

{#if !run}
	<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-8 text-center space-y-3">
		<div class="text-sm font-medium text-ctp-text">Run `{runId}` not found</div>
		<a href="/" class="text-xs text-ctp-blue hover:underline">← Back to Swimlane Board</a>
	</div>
{:else}
	<div class="space-y-4 w-full">
		<!-- Scannable Run Summary Header + 1-click Copy pills (Track 1B PR 2) -->
		<header class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-3">
			<div class="flex flex-wrap items-start justify-between gap-4">
				<div class="space-y-1.5 min-w-0">
					<div class="flex flex-wrap items-center gap-2 text-xs text-ctp-subtext0">
						<a href="/" class="hover:text-ctp-text">← Swimlane Board</a>
						<span aria-hidden="true">·</span>
						<a
							href={`/?run=${encodeURIComponent(run.id)}`}
							class="rounded border border-ctp-lavender/40 bg-ctp-lavender/10 hover:bg-ctp-lavender/20 px-2 py-0.2 font-medium text-ctp-lavender"
						>
							Show on Board →
						</a>
						<span aria-hidden="true">·</span>
						<a href="/runs" class="hover:text-ctp-text">All Runs</a>
						{#if project}
							<span aria-hidden="true">·</span>
							<span class="font-mono text-[11px] text-ctp-overlay1">{project.name}</span>
						{/if}
					</div>
					<h1 class="text-lg font-semibold text-ctp-text">{requirement?.title ?? run.id}</h1>
					<div class="flex flex-wrap items-center gap-2 text-xs">
						<span class="rounded border px-2 py-0.5 font-medium {statusBadgeClasses(run.status)}">
							{formatRunStatus(run.status)}
						</span>
						{#if isArchivedRun}
							<span class="rounded border border-ctp-surface2 bg-ctp-surface0 px-2 py-0.5 text-[11px] font-medium text-ctp-subtext0">
								Archived
							</span>
						{/if}
						<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 font-mono text-[11px] text-ctp-subtext1">
							stage: {formatFriendlyStageName(run.current_stage)}
						</span>
						<span class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-0.5 font-mono text-[11px] text-ctp-subtext1">
							{run.workflow_id}
						</span>
						<span class="rounded border border-ctp-lavender/35 bg-ctp-lavender/10 px-2 py-0.5 font-mono text-[11px] text-ctp-lavender">
							{run.harness_id || 'pi-plain'} @ {run.node_id || 'local'}
						</span>
						{#if run.parent_run_id}
							<a
								href="/runs/{run.parent_run_id}"
								class="inline-flex items-center gap-1 rounded border border-ctp-lavender/40 bg-ctp-lavender/12 hover:bg-ctp-lavender/20 px-2 py-0.5 text-[11px] font-medium text-ctp-lavender"
							>
								← Resubmitted from {parentRequirement?.title ?? run.parent_run_id}
							</a>
						{/if}
						{#each childRuns as child (child.id)}
							{@const childReq = missionStore.snapshot.requirements.find(
								(r) => r.id === child.requirement_id
							)}
							<a
								href="/runs/{child.id}"
								class="inline-flex items-center gap-1 rounded border border-ctp-sapphire/40 bg-ctp-sapphire/12 hover:bg-ctp-sapphire/20 px-2 py-0.5 text-[11px] font-medium text-ctp-sapphire"
							>
								→ Follow-up: {childReq?.title ?? child.id} ({formatRunStatus(child.status)})
							</a>
						{/each}
					</div>
				</div>

				<div class="flex flex-wrap items-center gap-2">
					<button
						type="button"
						onclick={() => (initialPromptOpen = true)}
						class="rounded-md border border-ctp-sky/50 bg-ctp-sky/12 hover:bg-ctp-sky/22 px-3 py-1.5 text-xs font-medium text-ctp-sky cursor-pointer"
					>
						Initial Prompt &amp; Context
					</button>
					{#if selectedSessionAttempt?.mux_handle && isLiveAttemptStatus(selectedSessionAttempt.status) && missionStore.canFocusRex}
						<button
							type="button"
							onclick={() => void missionStore.focusRex(selectedSessionAttempt!.id)}
							class="rounded-md border border-ctp-lavender/60 bg-ctp-lavender/20 hover:bg-ctp-lavender/30 px-3 py-1.5 text-xs font-semibold text-ctp-lavender cursor-pointer"
						>
							Switch Rex to Agent ↗
						</button>
					{/if}
					{#if stackPromo.eligible && missionStore.canMutate}
						<button
							type="button"
							disabled={promotingStacked}
							onclick={() => void handlePromoteStacked()}
							title="Upgrade active Plan to stacked delivery mid-run and start the next queued Change on top of the parked PR right now"
							class="rounded-md border border-ctp-teal/60 bg-ctp-teal/18 hover:bg-ctp-teal/28 px-3 py-1.5 text-xs font-semibold text-ctp-teal cursor-pointer disabled:opacity-50"
						>
							{promotingStacked
								? 'Stacking…'
								: `Stack Next Change Now (${stackPromo.queuedCount} queued)`}
						</button>
					{/if}
					{#if !runIsFinal && missionStore.canMutate && activePlanPrs.some((p) => p.delivery_mode === 'remote_pr')}
						<button
							type="button"
							disabled={togglingAutoMerge}
							onclick={() => void handleToggleRunAutoMerge()}
							title="Opt-in parent→child auto-merge when CI & approval policy pass. Pauses immediately on conflict, review comment, CI failure, or Human Takeover."
							class="rounded-md border px-3 py-1.5 text-xs font-medium cursor-pointer disabled:opacity-50 {run.auto_merge_when_green
								? 'border-ctp-green/60 bg-ctp-green/15 text-ctp-status-green font-semibold'
								: 'border-ctp-surface1 bg-ctp-surface0 hover:bg-ctp-surface1 text-ctp-subtext1'}"
						>
							{run.auto_merge_when_green ? 'Auto-Merge Stack: ON' : 'Auto-Merge Stack: OFF'}
						</button>
					{/if}
					{#if latestAttempt?.status === 'paused_for_takeover'}
						<button
							type="button"
							onclick={() =>
								void missionStore.handbackStage(latestAttempt!.id, handbackNote || undefined)}
							class="rounded-md bg-ctp-action-mauve hover:bg-ctp-action-mauve-hover px-3 py-1.5 text-xs font-semibold text-ctp-action-mauve-text cursor-pointer"
						>
							Hand Back to Factory
						</button>
					{/if}
					{#if latestAttempt?.mux_handle && !isTerminal}
						<button
							type="button"
							onclick={() =>
								void missionStore.steerStage(latestAttempt!.id, 'abort', 'operator_abort')}
							class="rounded-md border border-ctp-red/50 bg-ctp-red/15 hover:bg-ctp-red/25 px-3 py-1.5 text-xs font-medium text-ctp-red cursor-pointer"
						>
							Abort Turn
						</button>
					{/if}
					{#if runIsFinal && missionStore.canMutate}
						<button
							type="button"
							disabled={archivingRun}
							onclick={() => void handleArchiveRunToggle()}
							class="rounded-md border border-ctp-surface1 bg-ctp-surface0 hover:bg-ctp-surface1 px-3 py-1.5 text-xs font-medium text-ctp-text cursor-pointer disabled:opacity-50"
						>
							{isArchivedRun ? 'Restore to DONE' : 'Archive Run'}
						</button>
						<button
							type="button"
							onclick={openResubmitDialog}
							class="rounded-md border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-3 py-1.5 text-xs font-semibold text-ctp-lavender cursor-pointer"
						>
							Resubmit ↻
						</button>
					{/if}
					{#if canArchiveTask && !runIsFinal}
						<button
							type="button"
							disabled={closingRun}
							title="Archive this task and leave the board (works on any human step and on a finished task)"
							onclick={() => void handleArchiveTask()}
							class="rounded-md border border-ctp-surface1 bg-ctp-surface0 hover:bg-ctp-surface1 px-3 py-1.5 text-xs font-medium text-ctp-text cursor-pointer disabled:opacity-50"
						>
							Archive Task
						</button>
					{/if}
					{#if !runIsFinal}
						<button
							type="button"
							disabled={closingRun}
							title="Stop this run from any step (including a human gate) and archive the task"
							onclick={() => void handleAbortRun()}
							class="rounded-md border border-ctp-red/50 bg-ctp-red/15 hover:bg-ctp-red/25 px-3 py-1.5 text-xs font-medium text-ctp-red cursor-pointer disabled:opacity-50"
						>
							Abort Run
						</button>
					{/if}
				</div>
			</div>

			{#if activePlanPrs.length > 0}
				<!-- Item #9: Direct Clickable PR Link(s) prominently in the Run full view header -->
				<div class="flex flex-wrap items-center gap-2 pt-2 border-t border-ctp-surface0/70 text-xs">
					<span class="font-mono text-[10.5px] uppercase tracking-wider text-ctp-overlay1">
						Pull Requests:
					</span>
					{#each activePlanPrs as pr (pr.id)}
						{@const safePrUrl = pr.pr_url && pr.pr_url.startsWith('https://') ? pr.pr_url : null}
						{#if safePrUrl}
							<a
								href={safePrUrl}
								target="_blank"
								rel="noopener noreferrer"
								class="inline-flex items-center gap-1.5 rounded-md border border-ctp-blue/50 bg-ctp-blue/12 hover:bg-ctp-blue/22 px-2.5 py-0.5 font-mono text-[11px] font-semibold text-ctp-blue"
							>
								<span>{pr.repo_slug}{pr.pr_number ? `#${pr.pr_number}` : ''} ↗</span>
								<span class="text-[10px] font-normal opacity-80">({pr.state.replace(/_/g, ' ')})</span>
							</a>
						{:else}
							<span class="inline-flex items-center gap-1.5 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-0.5 font-mono text-[11px] text-ctp-subtext1">
								<span>{pr.repo_slug} · {pr.branch}</span>
								<span class="text-[10px] opacity-80">({pr.state.replace(/_/g, ' ')})</span>
							</span>
						{/if}
					{/each}
					{#if hasPollableRunPr && missionStore.canMutate}
						<button
							type="button"
							disabled={pollingRunPrs || run.status === 'paused_for_takeover'}
							onclick={() => void handlePollRunPrs()}
							title="Poll open PRs & external wait sensor now"
							class="rounded-md border border-ctp-blue/50 bg-ctp-blue/12 hover:bg-ctp-blue/22 px-2.5 py-0.5 text-[11px] font-semibold text-ctp-blue cursor-pointer disabled:opacity-45"
						>
							{pollingRunPrs ? 'Polling…' : '↻ Poll Now'}
						</button>
					{/if}
					<a
						href="/prs{project ? `?project=${encodeURIComponent(project.id)}` : ''}"
						class="ml-auto text-[11px] text-ctp-lavender hover:underline"
					>
						Open PR Registry →
					</a>
				</div>
			{/if}

			{#if copyTargets}
				<div class="flex flex-wrap items-center gap-1.5 pt-2 border-t border-ctp-surface0/70">
					<CopyPill label="run" value={copyTargets.runId} />
					{#if copyTargets.branch}
						<CopyPill label="branch" value={copyTargets.branch} />
					{/if}
					{#if copyTargets.worktree}
						<CopyPill label="worktree" value={copyTargets.worktree} />
					{/if}
				</div>
			{/if}

			<!-- Item #10 + Phase D3 #21: Manual Local Test / Scratch Worktree Helper on Verify, PR/Merge, & Done Stories -->
			{#if inspectWorktrees.length > 0 && (latestAttempt?.board_column === 'verify' || latestAttempt?.board_column === 'pr_and_merge' || activePlanPrs.length > 0 || run.status === 'completed')}
				<div class="pt-2 border-t border-ctp-surface0/70">
					<WorktreeInspectPanel
						worktrees={inspectWorktrees}
						repositories={missionStore.snapshot.repositories}
						projectId={project?.id ?? ''}
						projectName={project?.name ?? ''}
						runId={run.id}
					/>
				</div>
			{/if}
		</header>

		<!-- Phase D5: Explicit warning when waiting_for_external without an active PR sensor plugin -->
		{#if isRunWaitingWithoutPrSensor(missionStore.snapshot, run)}
			<PrSensorWarningBanner />
		{/if}

		<!-- Priority 1: Immediate Recovery Banner (promoted above secondary metadata!) -->
		{#if run.status === 'needs_intervention'}
			{@const reasonText =
				run.intervention_reason ??
				latestAttempt?.intervention_reason ??
				'This stage stopped without a clean next transition. Choose a recovery action below.'}
			<section
				class="rounded-xl border border-ctp-red/55 bg-ctp-red/10 p-4 space-y-3"
				aria-label="Needs Your Intervention"
			>
				<div class="flex flex-wrap items-start justify-between gap-2">
					<div class="space-y-1">
						<div class="flex items-center gap-2">
							<span
								class="rounded bg-ctp-red/20 px-2 py-0.5 text-[11px] font-semibold uppercase tracking-wide text-ctp-status-red"
							>
								Needs Your Intervention
							</span>
							<span class="font-mono text-[11px] text-ctp-subtext0">
								stage={run.current_stage === 'factory-controller-recover' ? 'Controller Recovery' : run.current_stage}
							</span>
						</div>
						<p class="text-xs text-ctp-text whitespace-pre-wrap leading-relaxed">{reasonText}</p>
					</div>
				</div>

				{#if interveneError}
					<div class="rounded border border-ctp-red/45 bg-ctp-mantle px-3 py-2 text-xs text-ctp-status-red">
						{interveneError}
					</div>
				{/if}

				<div class="space-y-2">
					<textarea
						rows="2"
						bind:value={interveneNote}
						placeholder="Optional corrective instructions or notes for the retried stage or Factory Controller…"
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-xs text-ctp-text placeholder:text-ctp-overlay0 resize-y"
					></textarea>
					<div class="flex flex-wrap items-center gap-2 text-xs">
						{#if mergeTarget}
							<p class="w-full">Review <strong>{mergeTarget.repo_slug} #{mergeTarget.pr_number}</strong> at <code>{mergeTarget.remote_head_sha?.slice(0, 8)}</code> before accepting.</p>
							<button
								type="button"
								disabled={!missionStore.canMutate || intervening !== null}
								onclick={() => void triggerIntervention('accept_external_merge', mergeTarget.change_id)}
								class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
							>
								{intervening === 'accept_external_merge' ? 'Accepting…' : 'Accept External Merge & Continue'}
							</button>
						{/if}
						<button
							type="button"
							disabled={!missionStore.canMutate || intervening !== null}
							onclick={() => void triggerIntervention('spawn_controller')}
							class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
						>
							{intervening === 'spawn_controller' ? 'Starting Controller…' : 'Ask Controller to Diagnose & Fix'}
						</button>
						<button
							type="button"
							disabled={!missionStore.canMutate || intervening !== null}
							onclick={() => void triggerIntervention('retry_stage')}
							class="rounded-md border border-ctp-lavender/60 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-3 py-1.5 font-medium text-ctp-lavender cursor-pointer disabled:opacity-45"
						>
							{intervening === 'retry_stage' ? 'Retrying…' : 'Retry Stage'}
						</button>
						<button
							type="button"
							disabled={!missionStore.canMutate || intervening !== null}
							onclick={() => void triggerIntervention('reingest_and_advance')}
							class="rounded-md border border-ctp-teal/60 bg-ctp-teal/15 hover:bg-ctp-teal/25 px-3 py-1.5 font-medium text-ctp-teal cursor-pointer disabled:opacity-45"
						>
							{intervening === 'reingest_and_advance' ? 'Re-ingesting…' : 'Re-ingest Artifacts & Advance'}
						</button>
						{#if latestAttempt?.mux_handle && missionStore.canFocusRex}
							<button
								type="button"
								onclick={() => void missionStore.focusRex(latestAttempt.id)}
								class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1.5 text-ctp-text cursor-pointer"
							>
								Focus in Rex
							</button>
						{/if}
						<button
							type="button"
							disabled={!missionStore.canMutate || intervening !== null}
							onclick={() => void triggerIntervention('abort')}
							class="ml-auto rounded-md border border-ctp-red/50 bg-ctp-base hover:bg-ctp-red/15 px-3 py-1.5 text-ctp-status-red cursor-pointer disabled:opacity-45"
						>
							{intervening === 'abort' ? 'Aborting…' : 'Abort Run'}
						</button>
					</div>
				</div>
			</section>
		{/if}

		<!-- Progressive Disclosure: Requirement Goal & Operator Comments -->
		<div class="grid gap-3 lg:grid-cols-2">
			{#if requirement}
				{@const kind = getWorkKindMeta(requirement.work_kind)}
				<details
					class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5"
					aria-label="Requirement details"
				>
					<summary class="cursor-pointer select-none flex flex-wrap items-center justify-between gap-2 list-none">
						<div class="flex items-center gap-2 min-w-0">
							<span class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext1">
								Requirement Goal &amp; Metadata
							</span>
							<span class="rounded border px-1.5 py-0.2 font-mono text-[10px] uppercase {kind.badgeClass}">
								{kind.label}
							</span>
							<span class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.2 text-[10px] uppercase text-ctp-subtext0">
								{requirement.priority}
							</span>
						</div>
						<span class="text-[10px] font-mono text-ctp-overlay1">
							{targetRepos.map((r) => r.slug).join(', ') || 'expand ▾'}
						</span>
					</summary>
					<div class="mt-3 pt-3 border-t border-ctp-surface0 space-y-3">
						{#if requirement.description.trim()}
							<MarkdownView
								content={requirement.description}
								title={requirement.title}
								subtitle={`Requirement · ${requirement.slug}`}
								allowPopup
							/>
						{:else}
							<p class="text-xs italic text-ctp-overlay1">No description was provided.</p>
						{/if}

						<dl class="grid gap-x-4 gap-y-1.5 text-[11px] sm:grid-cols-2">
							<div class="flex gap-1.5">
								<dt class="text-ctp-overlay1">Slug</dt>
								<dd class="font-mono text-ctp-subtext1">{requirement.slug}</dd>
							</div>
							<div class="flex gap-1.5">
								<dt class="text-ctp-overlay1">Project</dt>
								<dd class="text-ctp-subtext1">{project?.name ?? requirement.project_id}</dd>
							</div>
							<div class="flex gap-1.5">
								<dt class="text-ctp-overlay1">Family</dt>
								<dd class="font-mono text-ctp-subtext1">{requirement.workflow_family}</dd>
							</div>
							<div class="flex gap-1.5">
								<dt class="text-ctp-overlay1">Created</dt>
								<dd class="font-mono text-ctp-subtext1">
									{new Date(requirement.created_at_ms).toLocaleString()}
								</dd>
							</div>
							<div class="flex gap-1.5">
								<dt class="text-ctp-overlay1">Requirement ID</dt>
								<dd class="font-mono text-ctp-subtext1">{requirement.id}</dd>
							</div>
							<div class="flex gap-1.5 sm:col-span-2">
								<dt class="text-ctp-overlay1">Repositories</dt>
								<dd class="flex flex-wrap gap-1">
									{#each targetRepos as repo (repo.id)}
										<span
											class="rounded border border-ctp-surface1 bg-ctp-base px-1.5 py-0.5 font-mono text-[10px] text-ctp-subtext1"
											>{repo.slug} <span class="text-ctp-overlay1">({repo.default_branch})</span></span
										>
									{:else}
										<span class="text-ctp-overlay1">—</span>
									{/each}
								</dd>
							</div>
							{#if requirement.labels.length > 0}
								<div class="flex gap-1.5 sm:col-span-2">
									<dt class="text-ctp-overlay1">Labels</dt>
									<dd class="flex flex-wrap gap-1">
										{#each requirement.labels as label (label)}
											<span
												class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-[10px] text-ctp-subtext1"
												>{label}</span
											>
										{/each}
									</dd>
								</div>
							{/if}
							{#if requirement.preferred_workflow_id}
								<div class="flex gap-1.5">
									<dt class="text-ctp-overlay1">Preferred workflow</dt>
									<dd class="font-mono text-ctp-subtext1">{requirement.preferred_workflow_id}</dd>
								</div>
							{/if}
							{#if requirement.external_ref}
								<div class="flex gap-1.5 sm:col-span-2">
									<dt class="text-ctp-overlay1">External</dt>
									<dd class="font-mono text-ctp-subtext1">
										{requirement.external_ref.source_plugin} · {requirement.external_ref
											.external_key ?? requirement.external_ref.external_id}
									</dd>
								</div>
							{/if}
						</dl>
					</div>
				</details>
			{/if}

			<details
				class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-3.5"
				aria-label="Operator comments"
			>
				<summary class="cursor-pointer select-none flex flex-wrap items-center justify-between gap-2 list-none">
					<span class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext1">
						Operator Comments ({runComments.length})
					</span>
					<span class="text-[10px] text-ctp-overlay1">
						Read by later stages · click to view / add
					</span>
				</summary>
				<div class="mt-3 pt-3 border-t border-ctp-surface0 space-y-3">
					{#if runComments.length > 0}
						<ul class="space-y-1.5">
							{#each runComments as comment (comment.id)}
								<li class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2">
									<div class="flex flex-wrap items-center gap-2 text-[10px] text-ctp-overlay1">
										<span class="font-mono">{new Date(comment.created_at_ms).toLocaleString()}</span>
										{#if comment.stage_id}
											<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 font-mono">
												{comment.stage_id}
											</span>
										{/if}
									</div>
									<p class="whitespace-pre-wrap text-xs text-ctp-subtext1">{comment.body}</p>
								</li>
							{/each}
						</ul>
					{:else}
						<p class="text-xs italic text-ctp-overlay1">No operator comments yet.</p>
					{/if}
					<div class="space-y-2">
						<textarea
							bind:value={commentDraft}
							rows="3"
							maxlength="8192"
							placeholder="Add context, constraints or decisions the agents must respect in later stages…"
							class="w-full rounded-lg border border-ctp-surface1 bg-ctp-base p-2 text-xs text-ctp-text placeholder:text-ctp-overlay1"
						></textarea>
						<div class="flex items-center justify-between gap-2">
							<span class="text-[10px] text-ctp-overlay1">
								{#if latestAttempt}
									Attached to stage
									<span class="font-mono">{latestAttempt.stage_id}</span>
								{:else}
									Attached to the run
								{/if}
							</span>
							<button
								type="button"
								disabled={savingComment || !commentDraft.trim()}
								onclick={() => void handleAddComment()}
								class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 text-xs font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
							>
								{savingComment ? 'Saving…' : 'Add Comment'}
							</button>
						</div>
					</div>
				</div>
			</details>
		</div>

		{#if summary}
			<div class="grid grid-cols-2 sm:grid-cols-5 gap-3">
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3">
					<div class="text-[11px] text-ctp-subtext0">Tokens (In / Out)</div>
					<div class="text-sm font-mono font-semibold text-ctp-text">
						{summary.total_input_tokens.toLocaleString()} / {summary.total_output_tokens.toLocaleString()}
					</div>
				</div>
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3">
					<div class="text-[11px] text-ctp-subtext0">Est. Cost</div>
					<div class="text-sm font-mono font-semibold text-ctp-green">
						{summary.total_cost_usd.toFixed(4)} USD
					</div>
				</div>
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3">
					<div class="text-[11px] text-ctp-subtext0">Auto Failovers</div>
					<div class="text-sm font-mono font-semibold text-ctp-yellow">
						{summary.model_failover_count}
					</div>
				</div>
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3">
					<div class="text-[11px] text-ctp-subtext0">Stage Retries</div>
					<div class="text-sm font-mono font-semibold text-ctp-text">{summary.retry_count}</div>
				</div>
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-mantle p-3">
					<div class="text-[11px] text-ctp-subtext0">Worktrees</div>
					<div class="text-sm font-mono font-semibold text-ctp-text">
						{run.workspace.repos.map((r) => r.slug).join(', ')}
					</div>
				</div>
			</div>
		{/if}

		{#if pendingGates.length > 0}
			<section class="space-y-3">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-yellow">
					Pending Interactive Gates ({pendingGates.length})
				</h2>
				{#each pendingGates as gate (gate.id)}
					{@const pendingSub = missionStore.pendingGateSubmissions[gate.id] ?? null}
					<div class="rounded-xl border border-ctp-yellow/50 bg-ctp-mantle p-4 space-y-4">
						<div class="flex items-center justify-between">
							<span
								class="rounded bg-ctp-yellow/20 px-2 py-0.5 text-[11px] font-semibold uppercase text-ctp-yellow"
							>
								{gate.gate_type}
							</span>
							<span class="text-[11px] font-mono text-ctp-overlay1">{gate.id}</span>
						</div>

						{#if pendingSub}
							<GateSubmittingBanner
								label={pendingSub.label}
								status={pendingSub.status}
								startedAtMs={pendingSub.startedAtMs}
							/>
						{/if}
						<fieldset disabled={pendingSub !== null} class="space-y-4 min-w-0 border-0 p-0 m-0 disabled:opacity-60">

						{#if gate.request.type === 'ask'}
							{@const askQuestions = gate.request.questions}
							{@const allAnswered = askQuestions.every((q) => questionHasExplicitAnswer(gate.id, q))}
							{#each askQuestions as q (q.id)}
								{@const key = `${gate.id}:${q.id}`}
								<div class="space-y-2">
									<div class="text-sm font-medium text-ctp-text">
										{q.question}
										{#if q.multi_select}
											<span class="ml-1.5 text-[10px] font-mono text-ctp-lavender">
												(multi-select)
											</span>
										{/if}
									</div>
									{#if q.context}<p class="text-xs text-ctp-subtext0">{q.context}</p>{/if}
									<div class="grid sm:grid-cols-2 gap-2">
										{#each q.options as opt}
											{@const active = (selectedMulti[key] ?? []).includes(opt.label)}
											<button
												type="button"
												onclick={() => toggleChoice(gate.id, q, opt.label)}
												class="text-left rounded-lg border p-2.5 text-xs transition cursor-pointer {active
													? 'border-ctp-lavender bg-ctp-lavender/20'
													: 'border-ctp-surface1 bg-ctp-base hover:border-ctp-surface2'}"
											>
												<div class="flex items-center justify-between gap-2">
													<span class="font-medium text-ctp-text">{opt.label}</span>
													{#if opt.recommended}
														<span class="rounded bg-ctp-green/20 px-1.5 py-0.5 text-[10px] text-ctp-green">
															Recommended
														</span>
													{/if}
												</div>
												{#if opt.description}<div class="text-ctp-subtext0 mt-0.5">{opt.description}</div>{/if}
												{#if opt.tradeoffs.length > 0}
													<ul class="mt-1 list-disc pl-4 text-[11px] text-ctp-overlay1">
														{#each opt.tradeoffs as t}<li>{t}</li>{/each}
													</ul>
												{/if}
											</button>
										{/each}
									</div>
									<input
										type="text"
										bind:value={customText[key]}
										placeholder="Or type a custom answer..."
										class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text placeholder:text-ctp-overlay0"
									/>
								</div>
							{/each}
							<button
								type="button"
								disabled={!allAnswered}
								onclick={() => void submitAskGate(gate, askQuestions)}
								class="rounded-md bg-ctp-action-warn hover:bg-ctp-action-warn-hover disabled:opacity-40 disabled:cursor-not-allowed px-3.5 py-1.5 text-xs font-semibold text-ctp-action-warn-text cursor-pointer"
							>
								{allAnswered ? 'Submit Explicit Answer' : 'Select or type an answer for every question'}
							</button>
						{:else if gate.request.type === 'brief'}
							{@const briefReq = gate.request}
							{@const chunkQs = briefReq.chunks.flatMap((c) => c.questions)}
							{@const allBriefQs = [...chunkQs, ...briefReq.summary_questions]}
							<div class="space-y-3">
								<div class="flex flex-wrap items-start justify-between gap-2">
									<div>
										<div class="text-sm font-semibold text-ctp-text">{briefReq.title}</div>
										<p class="text-xs text-ctp-subtext1">{briefReq.goal}</p>
									</div>
									<button
										type="button"
										onclick={() => {
											fullBriefPopup = {
												title: briefReq.title,
												subtitle: briefReq.goal,
												markdown: formatFullBriefMarkdown(briefReq)
											};
										}}
										class="shrink-0 rounded border border-ctp-lavender/50 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2.5 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer"
									>
										Read Full Briefing ⤢
									</button>
								</div>

								{#if briefReq.tray}
									<div class="rounded-lg border border-ctp-lavender/40 bg-ctp-lavender/10 p-3 text-xs space-y-1.5">
										<div class="text-[10px] uppercase tracking-wider font-semibold text-ctp-lavender">
											Context Tray
										</div>
										{#if briefReq.tray.running_summary}
											<p class="text-ctp-text">{briefReq.tray.running_summary}</p>
										{/if}
										{#if briefReq.tray.key_context.length > 0}
											<ul class="list-disc pl-4 text-[11px] text-ctp-subtext0">
												{#each briefReq.tray.key_context as kc}<li>{kc}</li>{/each}
											</ul>
										{/if}
										{#if briefReq.tray.open_questions.length > 0}
											<div class="text-[11px] text-ctp-yellow">
												Open: {briefReq.tray.open_questions.join(' · ')}
											</div>
										{/if}
									</div>
								{/if}

								{#each briefReq.chunks as chunk}
									<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-1.5">
										<div class="text-xs font-semibold text-ctp-lavender">{chunk.title}</div>
										<div class="text-xs text-ctp-text">{chunk.main_point}</div>
										{#if chunk.purpose}<div class="text-[11px] text-ctp-subtext0">Why: {chunk.purpose}</div>{/if}
										{#if chunk.key_points.length > 0}
											<ul class="list-disc pl-4 text-[11px] text-ctp-subtext1 space-y-0.5">
												{#each chunk.key_points as kp}<li>{kp}</li>{/each}
											</ul>
										{/if}
										{#if chunk.details}
											<div class="rounded bg-ctp-base/70 p-2">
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
											<div class="text-[11px] text-ctp-green">
												Remember: {chunk.remember.join(' · ')}
											</div>
										{/if}
									</div>
								{/each}

								{#each allBriefQs as q (q.id)}
									{@const key = `${gate.id}:${q.id}`}
									<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2">
										<div class="text-xs font-medium text-ctp-text">{q.question}</div>
										{#if q.options.length > 0}
											<div class="grid sm:grid-cols-2 gap-2">
												{#each q.options as opt}
													{@const active = (selectedMulti[key] ?? []).includes(opt.label)}
													<button
														type="button"
														onclick={() => toggleChoice(gate.id, q, opt.label)}
														class="text-left rounded border p-2 text-xs cursor-pointer {active
															? 'border-ctp-lavender bg-ctp-lavender/20'
															: 'border-ctp-surface1 bg-ctp-mantle'}"
													>
														<div class="font-medium text-ctp-text">{opt.label}</div>
														{#if opt.description}<div class="text-ctp-subtext0">{opt.description}</div>{/if}
													</button>
												{/each}
											</div>
										{/if}
										<input
											type="text"
											bind:value={customText[key]}
											placeholder="Optional custom answer..."
											class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 text-xs text-ctp-text"
										/>
									</div>
								{/each}

								<textarea
									bind:value={briefNotes[gate.id]}
									rows="2"
									placeholder="Optional review notes for the agent..."
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-xs text-ctp-text"
								></textarea>
								<button
									type="button"
									onclick={() => void submitBriefGate(gate, chunkQs, briefReq.summary_questions)}
									class="rounded-md bg-ctp-action-success hover:bg-ctp-action-success-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-success-text cursor-pointer"
								>
									Submit Briefing Feedback
								</button>
							</div>
						{:else if gate.request.type === 'grill'}
							{@const grillReq = gate.request}
							{@const grillKey = `${gate.id}:${grillReq.question.id}`}
							{@const grillReady = questionHasExplicitAnswer(gate.id, grillReq.question)}
							<div class="space-y-3">
								<div class="text-xs font-mono text-ctp-mauve">
									GRILL ROUND {grillReq.round} · {grillReq.topic}
								</div>
								{#if grillReq.prior_decisions.length > 0}
									<div class="rounded border border-ctp-surface0 bg-ctp-base p-2.5 text-[11px] space-y-1">
										<div class="text-ctp-subtext0 font-semibold">Prior Decisions:</div>
										{#each grillReq.prior_decisions as pd}
											<div class="text-ctp-subtext1">
												R{pd.round}: {pd.question} → <span class="text-ctp-mauve">{pd.selected}</span>
											</div>
										{/each}
									</div>
								{/if}
								<div class="text-sm font-medium text-ctp-text">{grillReq.question.question}</div>
								{#if grillReq.question.context}
									<p class="text-xs text-ctp-subtext0">{grillReq.question.context}</p>
								{/if}
								<div class="grid sm:grid-cols-2 gap-2">
									{#each grillReq.question.options as opt}
										{@const active = (selectedMulti[grillKey] ?? []).includes(opt.label)}
										<button
											type="button"
											onclick={() => toggleChoice(gate.id, grillReq.question, opt.label)}
											class="text-left rounded-lg border p-2.5 text-xs cursor-pointer {active
												? 'border-ctp-mauve bg-ctp-mauve/20'
												: 'border-ctp-surface1 bg-ctp-base hover:border-ctp-surface2'}"
										>
											<div class="flex items-center justify-between gap-2">
												<span class="font-medium text-ctp-text">{opt.label}</span>
												{#if opt.recommended}
													<span class="rounded bg-ctp-green/20 px-1.5 py-0.5 text-[10px] text-ctp-green">
														Recommended
													</span>
												{/if}
											</div>
											{#if opt.description}<div class="text-ctp-subtext0 mt-0.5">{opt.description}</div>{/if}
										</button>
									{/each}
								</div>
								<input
									type="text"
									bind:value={customText[grillKey]}
									placeholder="Or enter a custom decision..."
									class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-xs text-ctp-text"
								/>
								<button
									type="button"
									disabled={!grillReady}
									onclick={() => void submitGrillGate(gate, grillReq.question)}
									class="rounded-md bg-ctp-action-mauve hover:bg-ctp-action-mauve-hover disabled:opacity-40 disabled:cursor-not-allowed px-3.5 py-1.5 text-xs font-semibold text-ctp-action-mauve-text cursor-pointer"
								>
									Record Grill Decision
								</button>
							</div>
						{:else if gate.request.type === 'stage_approval'}
							{@const approvalReq = gate.request}
							{@const linkedArtifacts = missionStore.snapshot.artifacts.filter((a) =>
								approvalReq.artifact_ids.includes(a.id)
							)}
							{@const linkedProposals = missionStore.snapshot.memory_proposals.filter((mp) =>
								approvalReq.memory_proposal_ids.includes(mp.id)
							)}
							<div class="space-y-3">
								<div class="text-sm font-medium text-ctp-text">
									Stage Sign-Off for `{approvalReq.stage_id}`
								</div>
								{#if linkedArtifacts.length > 0}
									<div class="space-y-2">
										<div class="text-[11px] font-semibold text-ctp-subtext0">
											Stage Artifacts & Quality Checks:
										</div>
										{#each linkedArtifacts as art (art.id)}
											{@const loaded = missionStore.artifactContents[art.id]}
											{@const isEngineArch = art.name === 'engine-arch-check.json'}
											{@const arch = isEngineArch ? tryParseArchReport(loaded?.content) : null}
											<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2">
												<div class="flex items-center justify-between text-[11px] font-mono">
													<span class="text-ctp-lavender font-semibold">
														{art.name}
														{#if isEngineArch}
															<span class="ml-1.5 rounded bg-ctp-lavender/18 px-1.5 py-0.5 text-[10px] font-normal">
																Engine Evaluated
															</span>
														{/if}
													</span>
													<span class="text-ctp-overlay1">sha256:{art.sha256.slice(0, 12)}…</span>
												</div>
												{#if arch}
													<div class="space-y-2">
														<div class="text-xs font-medium text-ctp-text">
															Cross-Architecture Verdict:
															<span
																class="ml-1 uppercase font-mono {arch.verdict === 'fail'
																	? 'text-ctp-status-red'
																	: arch.verdict === 'warn'
																		? 'text-ctp-status-yellow'
																		: 'text-ctp-status-green'}"
															>
																{arch.verdict}
															</span>
														</div>
														{#each arch.violations as v}
															<div
																class="rounded border p-2.5 text-xs space-y-1 {v.severity ===
																'hard_blocker'
																	? 'border-ctp-red/50 bg-ctp-red/12'
																	: 'border-ctp-yellow/50 bg-ctp-yellow/12'}"
															>
																<div class="flex items-center justify-between gap-2 font-mono text-[10px]">
																	<span class="uppercase font-semibold {v.severity === 'hard_blocker' ? 'text-ctp-status-red' : 'text-ctp-status-yellow'}">
																		{v.severity} · {v.origin}
																	</span>
																	<span class="text-ctp-subtext0">{v.repo}:{v.file}</span>
																</div>
																<div class="text-ctp-text">{v.summary}</div>
																<div class="text-[11px] text-ctp-subtext0">
																	Rule: <span class="font-mono">{v.rule_ref}</span> · Fix: {v.suggested_fix}
																</div>
															</div>
														{/each}
													</div>
												{:else if loaded}
													{#if art.name.endsWith('.md')}
														<div class="rounded bg-ctp-mantle p-2.5">
															<MarkdownView
																content={loaded.content}
																title={art.name}
																subtitle={art.rel_path}
																compact
																allowPopup
																maxHeightClass="max-h-56"
															/>
														</div>
													{:else}
														<pre
															class="max-h-56 overflow-auto rounded bg-ctp-mantle p-2.5 font-mono text-[11px] text-ctp-subtext1 whitespace-pre-wrap">{loaded.content}</pre>
													{/if}
												{:else}
													<div class="text-[11px] text-ctp-overlay1">Loading artifact content…</div>
												{/if}
											</div>
										{/each}
									</div>
								{/if}
								{#if linkedProposals.length > 0}
									<div class="space-y-1.5">
										<div class="text-[11px] font-semibold text-ctp-subtext0">
											Proposed Memory Promotions (Git Layers 0–2 + FTS5):
										</div>
										{#each linkedProposals as mp (mp.id)}
											<div class="rounded border border-ctp-surface0 bg-ctp-base p-2.5 text-xs space-y-2">
												<div class="flex items-center justify-between gap-2">
													<span class="font-mono text-ctp-status-yellow">
														[{mp.target_layer}] {mp.target_path}
													</span>
													<span class="uppercase font-mono text-[10px] text-ctp-subtext0">
														{mp.status}
													</span>
												</div>
												<p class="text-[11px] text-ctp-subtext1">{mp.rationale}</p>
												<pre class="font-mono text-[11px] text-ctp-status-green overflow-x-auto">{mp.diff_markdown}</pre>
												{#if mp.status === 'pending'}
													<div class="flex gap-2">
														<button
															type="button"
															onclick={() => void missionStore.acceptMemoryProposal(mp.id)}
															class="rounded bg-ctp-action-success hover:bg-ctp-action-success-hover px-2.5 py-1 text-[11px] font-semibold text-ctp-action-success-text cursor-pointer"
														>
															Accept & Promote
														</button>
														<button
															type="button"
															onclick={() => void missionStore.rejectMemoryProposal(mp.id)}
															class="rounded border border-ctp-surface1 px-2.5 py-1 text-[11px] text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
														>
															Reject
														</button>
													</div>
												{/if}
											</div>
										{/each}
									</div>
								{/if}
								<label class="block space-y-1 text-xs">
									<span class="text-[11px] font-semibold text-ctp-subtext0">
										Steering / Additional Instructions (passed directly into the next stage's prompt):
									</span>
									<textarea
										rows="2"
										bind:value={gateSteeringNote[gate.id]}
										placeholder="Optional guidance for Request Changes or Approval…"
										class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 text-xs text-ctp-text placeholder:text-ctp-overlay0"
									></textarea>
								</label>
								<div class="flex gap-2">
									<button
										type="button"
										onclick={() => {
											const note = (gateSteeringNote[gate.id] ?? '').trim();
											void missionStore.resolveGate(gate.id, {
												approved: true,
												...(note ? { note } : {})
											});
										}}
										class="rounded-md bg-ctp-action-success hover:bg-ctp-action-success-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-success-text cursor-pointer"
									>
										Record Stage Approval
									</button>
									<button
										type="button"
										onclick={() => {
											const note = (gateSteeringNote[gate.id] ?? '').trim();
											void missionStore.resolveGate(gate.id, {
												approved: false,
												...(note ? { note } : {})
											});
										}}
										class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-xs text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
									>
										Request Changes
									</button>
								</div>
							</div>
						{:else if gate.request.type === 'human_stage_decision'}
							{@const hsd = gate.request}
							{@const linkedArts = missionStore.snapshot.artifacts.filter((a) =>
								hsd.artifact_ids.includes(a.id)
							)}
							{@const currentYaml = (editedPlanYaml[gate.id] ?? '').trim()}
							{@const hasEditedYaml = hsd.allow_plan_edit && currentYaml.length > 0}
							{@const hasFreshEditedAnalysis =
								hasEditedYaml &&
								refreshedConcurrency[gate.id] !== null &&
								refreshedConcurrency[gate.id] !== undefined &&
								analyzedPlanYaml[gate.id] === currentYaml}
							{@const hasConcurrencyArtifact = linkedArts.some(
								(a) => a.name === 'plan-concurrency-report.json'
							)}
							{@const gateRequiresConcurrency =
								hsd.concurrency_review_required ||
								hsd.allow_plan_edit ||
								hasConcurrencyArtifact}
							{@const runStructuredConc = gateRequiresConcurrency
								? (structuredConcurrencyByRun[runId] ?? null)
								: null}
							{@const runStructuredErr = gateRequiresConcurrency
								? (structuredConcurrencyErrorByRun[runId] ?? null)
								: null}
							{@const baseConc = gateRequiresConcurrency
								? (runStructuredConc ??
									linkedArts
										.map((a) =>
											tryParseConcurrencyReport(missionStore.artifactContents[a.id]?.content)
										)
										.find((r) => r !== null) ??
									null)
								: null}
							{@const activeConc = hasEditedYaml
								? hasFreshEditedAnalysis
									? refreshedConcurrency[gate.id]!
									: null
								: baseConc}
							{@const hasBlockers =
								activeConc?.findings.some((f) => f.severity === 'blocker') ?? false}
							{@const canAckCurrentRevision =
								gateRequiresConcurrency &&
								hasBlockers &&
								(!hasEditedYaml || hasFreshEditedAnalysis)}
							<div class="space-y-3">
								<div class="space-y-1">
									<div class="text-xs font-semibold text-ctp-text">
										{hsd.stage_label ?? hsd.stage_id}
									</div>
									{#if hsd.prompt}
										<p class="text-xs text-ctp-subtext1">{hsd.prompt}</p>
									{/if}
								</div>

								{#if linkedArts.length > 0}
									<div class="space-y-2">
										{#each linkedArts as art (art.id)}
											{@const loaded = missionStore.artifactContents[art.id]}
											{@const arch = tryParseArchReport(loaded?.content)}
											{@const conc =
												art.name === 'plan-concurrency-report.json'
													? (runStructuredConc ?? tryParseConcurrencyReport(loaded?.content))
													: tryParseConcurrencyReport(loaded?.content)}
											<div class="rounded border border-ctp-surface0 bg-ctp-base p-2.5 space-y-1.5">
												<div class="flex items-center justify-between text-[11px] font-mono">
													<span class="text-ctp-lavender font-semibold">{art.name}</span>
													<span class="text-ctp-overlay1">sha256:{art.sha256.slice(0, 12)}…</span>
												</div>
												{#if arch}
													<div class="text-xs font-mono text-ctp-text">
														Cross-Arch Verdict: <span class="uppercase">{arch.verdict}</span>
													</div>
												{:else if conc}
													<div class="space-y-2 text-xs">
														<div class="flex flex-wrap items-center gap-2 font-mono text-[11px]">
															<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-ctp-text">
																{conc.waves.length} wave(s)
															</span>
															<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-ctp-subtext1">
																max parallel: {conc.effective_max_parallelism}/{conc.theoretical_max_parallelism}
															</span>
															<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-ctp-subtext1">
																{conc.findings.length} finding(s)
															</span>
														</div>
														{#each conc.findings as finding, fi (fi)}
															<div
																class="rounded border px-2 py-1.5 space-y-0.5 text-[11px] {finding.severity ===
																'blocker'
																	? 'border-ctp-red/50 bg-ctp-red/12 text-ctp-status-red'
																	: finding.severity === 'warning'
																		? 'border-ctp-yellow/50 bg-ctp-yellow/12 text-ctp-status-yellow'
																		: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1'}"
															>
																<div class="font-mono font-semibold uppercase">
																	{finding.severity} · {finding.kind} ({finding.change_ids.join(', ')})
																</div>
																<div>{finding.detail}</div>
																<div class="text-ctp-subtext0">
																	Suggested: {finding.suggested_action}
																</div>
															</div>
														{/each}
													</div>
												{:else if loaded}
													{#if art.name.endsWith('.md')}
														<div class="rounded bg-ctp-mantle p-2">
															<MarkdownView
																content={loaded.content}
																title={art.name}
																subtitle={art.rel_path}
																compact
																allowPopup
																maxHeightClass="max-h-52"
															/>
														</div>
													{:else}
														<pre
															class="max-h-52 overflow-auto rounded bg-ctp-mantle p-2 font-mono text-[11px] text-ctp-subtext1 whitespace-pre-wrap">{loaded.content}</pre>
													{/if}
												{:else}
													<div class="text-[11px] text-ctp-overlay1">Loading artifact…</div>
												{/if}
											</div>
										{/each}
									</div>
								{/if}

								{#if gateRequiresConcurrency && !hasConcurrencyArtifact && baseConc}
									<div class="rounded border border-ctp-surface0 bg-ctp-base p-2.5 space-y-2 text-xs">
										<div class="flex flex-wrap items-center gap-2 font-mono text-[11px]">
											<span class="text-ctp-lavender font-semibold">plan-concurrency-report</span>
											<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-ctp-text">
												{baseConc.waves.length} wave(s)
											</span>
											<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-ctp-subtext1">
												max parallel: {baseConc.effective_max_parallelism}/{baseConc.theoretical_max_parallelism}
											</span>
											<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-ctp-subtext1">
												{baseConc.findings.length} finding(s)
											</span>
										</div>
										{#each baseConc.findings as finding, fi (fi)}
											<div
												class="rounded border px-2 py-1.5 space-y-0.5 text-[11px] {finding.severity ===
												'blocker'
													? 'border-ctp-red/50 bg-ctp-red/12 text-ctp-status-red'
													: finding.severity === 'warning'
														? 'border-ctp-yellow/50 bg-ctp-yellow/12 text-ctp-status-yellow'
														: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1'}"
											>
												<div class="font-mono font-semibold uppercase">
													{finding.severity} · {finding.kind} ({finding.change_ids.join(', ')})
												</div>
												<div>{finding.detail}</div>
												<div class="text-ctp-subtext0">
													Suggested: {finding.suggested_action}
												</div>
											</div>
										{/each}
									</div>
								{/if}

								{#if gateRequiresConcurrency && runStructuredErr && !baseConc}
									<div class="rounded border border-ctp-red/50 bg-ctp-red/12 px-2.5 py-2 text-xs text-ctp-status-red">
										Concurrency report error: {runStructuredErr}
									</div>
								{/if}

								{#if hsd.allow_plan_edit}
									{@const draftPlanYaml =
										(editedPlanYaml[gate.id] ?? '').trim() || latestRunPlan?.plan_yaml || ''}
									<div class="space-y-2">
										<div class="flex flex-wrap items-center justify-between gap-2 text-xs">
											<span class="text-[11px] font-semibold text-ctp-subtext0">
												Optional `plan.yaml` Override (validated before resolution):
											</span>
											{#if draftPlanYaml}
												<button
													type="button"
													onclick={() =>
														inspectPlanYaml(
															gate.id,
															draftPlanYaml,
															(editedPlanYaml[gate.id] ?? '').trim()
																? 'Edited plan.yaml'
																: `Drafted plan.yaml (v${latestRunPlan?.version ?? 1})`
														)}
													class="rounded border border-ctp-lavender/45 bg-ctp-lavender/12 hover:bg-ctp-lavender/22 px-2 py-0.5 font-mono text-[10.5px] font-medium text-ctp-lavender cursor-pointer"
												>
													Inspect YAML ⤢
												</button>
											{/if}
										</div>
										{#if planYamlInspectError[gate.id]}
											<p class="text-[11px] text-ctp-status-red">
												{planYamlInspectError[gate.id]}
											</p>
										{/if}
										<label class="block space-y-1 text-xs">
											<span class="sr-only">Optional plan.yaml override</span>
											<textarea
												rows="5"
												bind:value={editedPlanYaml[gate.id]}
												oninput={() => handlePlanYamlEdited(gate.id)}
												placeholder="Leave blank to approve the drafted plan.yaml as-is..."
												class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2.5 font-mono text-[11px] text-ctp-text placeholder:text-ctp-overlay0"
											></textarea>
										</label>
										{#if !missionStore.staticMode && hasEditedYaml}
											<div class="flex items-center gap-2">
												<button
													type="button"
													disabled={analyzingGateId === gate.id}
													onclick={() => void handleReanalyzeEditedPlan(gate.id)}
													class="rounded border border-ctp-lavender/50 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1 text-[11px] font-medium text-ctp-lavender cursor-pointer disabled:opacity-40"
												>
													{analyzingGateId === gate.id
														? 'Analyzing…'
														: 'Re-analyze Edited plan.yaml'}
												</button>
												{#if !hasFreshEditedAnalysis && !analyzePlanError[gate.id]}
													<span class="text-[11px] text-ctp-status-yellow">
														Edited YAML not yet analyzed — re-analyze to inspect concurrency blockers.
													</span>
												{/if}
												{#if analyzePlanError[gate.id]}
													<span class="text-[11px] text-ctp-status-red">
														{analyzePlanError[gate.id]}
													</span>
												{/if}
											</div>
										{/if}
										{#if hasFreshEditedAnalysis}
											{@const rc = refreshedConcurrency[gate.id]!}
											<div class="rounded border border-ctp-lavender/40 bg-ctp-base p-2.5 space-y-1.5 text-xs">
												<div class="font-mono text-[11px] font-semibold text-ctp-lavender">
													Refreshed Edited-Plan Concurrency ({rc.waves.length} wave(s), max parallel {rc.effective_max_parallelism}/{rc.theoretical_max_parallelism}, {rc.findings.length} finding(s))
												</div>
												{#each rc.findings as f, idx (idx)}
													<div class="text-[11px] text-ctp-subtext1">
														<span class="font-mono uppercase font-semibold">{f.severity}</span> · {f.detail}
													</div>
												{/each}
											</div>
										{/if}
									</div>
								{/if}

								{#if canAckCurrentRevision}
									<label class="inline-flex items-center gap-2 text-xs text-ctp-status-red cursor-pointer">
										<input
											type="checkbox"
											checked={Boolean(acknowledgeBlockers[gate.id]) &&
												(acknowledgedForYaml[gate.id] ?? '') ===
													(hasEditedYaml ? currentYaml : '')}
											onchange={(e) => {
												const checked = (e.currentTarget as HTMLInputElement).checked;
												acknowledgeBlockers = { ...acknowledgeBlockers, [gate.id]: checked };
												acknowledgedForYaml = {
													...acknowledgedForYaml,
													[gate.id]: checked ? (hasEditedYaml ? currentYaml : '') : ''
												};
											}}
											class="rounded border-ctp-red accent-ctp-red"
										/>
										<span>Acknowledge concurrency blocker(s) and allow approval</span>
									</label>
								{/if}

								<label class="block space-y-1 text-xs">
									<span class="text-[11px] font-semibold text-ctp-subtext0">
										Steering / Additional Instructions (injected into the next stage's prompt on Revise or Approve):
									</span>
									<textarea
										rows="2"
										bind:value={gateSteeringNote[gate.id]}
										placeholder="Optional instructions for the agent (e.g. specific changes to make on Revise)…"
										class="w-full rounded border border-ctp-surface1 bg-ctp-base p-2 text-xs text-ctp-text placeholder:text-ctp-overlay0"
									></textarea>
								</label>

								<div class="flex flex-wrap gap-2">
									{#each hsd.transitions as tr, idx (tr)}
										<button
											type="button"
											onclick={() => {
												const yaml = (editedPlanYaml[gate.id] ?? '').trim();
												const note = (gateSteeringNote[gate.id] ?? '').trim();
												const effectiveYamlKey = hsd.allow_plan_edit ? yaml : '';
												const payload: Record<string, JsonValue> = { transition: tr };
												if (note) {
													payload.note = note;
												}
												if (hsd.allow_plan_edit && yaml.length > 0) {
													payload.plan_yaml = yaml;
												}
												if (
													acknowledgeBlockers[gate.id] &&
													(acknowledgedForYaml[gate.id] ?? '') === effectiveYamlKey
												) {
													payload.acknowledge_blockers = true;
												}
												void missionStore.resolveGate(gate.id, payload);
											}}
											class="rounded-md px-3.5 py-1.5 text-xs font-semibold cursor-pointer transition {idx ===
											0
												? 'bg-ctp-action-success hover:bg-ctp-action-success-hover text-ctp-action-success-text'
												: tr.includes('cancel')
													? 'border border-ctp-red/50 bg-ctp-red/12 hover:bg-ctp-red/22 text-ctp-status-red'
													: 'border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 text-ctp-subtext1'}"
										>
											{tr.replace(/_/g, ' ')}
										</button>
									{/each}
								</div>
							</div>
						{:else if gate.request.type === 'harness_selection'}
							{@const hs = gate.request}
							{@const hasLiveCatalog = (missionStore.snapshot.harness_profiles ?? []).length > 0}
							{@const liveChoices = liveCompatibleHarnessesForGate(hs.persona_id, hs.node_id)}
							{@const choices = hasLiveCatalog ? liveChoices : hs.compatible_harness_ids}
							{@const rawChoice = harnessSelectionChoice[gate.id]}
							{@const chosenHarness = rawChoice && choices.includes(rawChoice) ? rawChoice : (choices[0] ?? '')}
							{@const applyToRun = harnessSelectionApplyToRun[gate.id] ?? false}
							<div class="space-y-3">
								<div class="space-y-1">
									<div class="text-sm font-semibold text-ctp-status-yellow">
										Select Harness for {hs.stage_label ?? hs.stage_id}
									</div>
									<p class="text-xs text-ctp-subtext1">
										Persona <code class="font-mono text-ctp-text">{hs.persona_id}</code> cannot run on
										<code class="font-mono text-ctp-text">{hs.blocked_harness_id}</code>
										(node <code class="font-mono text-ctp-text">{hs.node_id}</code>):
										<strong>{formatHarnessSelectionReason(hs.reason)}</strong>.
									</p>
								</div>

								{#if choices.length === 0}
									<div class="rounded-lg border border-ctp-red/45 bg-ctp-red/12 p-3 text-xs text-ctp-red space-y-1.5">
										<div>
											No compatible Pi harness is currently enabled on node <code class="font-mono">{hs.node_id}</code> for persona <code class="font-mono">{hs.persona_id}</code>.
										</div>
										<div>
											Enable or map models on a harness in
											<a href="/hub?tab=harnesses" class="underline font-semibold text-ctp-lavender">Hub -&gt; Harnesses</a>,
											then return here to resume (or abort this Run).
										</div>
									</div>
								{:else}
									<div class="space-y-1.5">
										<span class="block text-[11px] font-medium text-ctp-subtext0">
											Compatible Harnesses on <code class="font-mono">{hs.node_id}</code>
										</span>
										<div class="flex flex-wrap gap-2">
											{#each choices as hid (hid)}
												{@const hp = (missionStore.snapshot.harness_profiles ?? []).find((h) => h.id === hid)}
												{@const selected = chosenHarness === hid}
												<button
													type="button"
													onclick={() => {
														harnessSelectionChoice = {
															...harnessSelectionChoice,
															[gate.id]: hid
														};
													}}
													class="rounded-md border px-3 py-1.5 text-xs font-mono transition cursor-pointer {selected
														? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender font-semibold'
														: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext1 hover:text-ctp-text'}"
												>
													{selected ? '● ' : '○ '}{hp ? `${hp.name} (${hid})` : hid}
												</button>
											{/each}
										</div>
									</div>

									{#if hs.allow_apply_to_run}
										<label class="inline-flex items-center gap-2 text-xs text-ctp-subtext1 cursor-pointer">
											<input
												type="checkbox"
												checked={applyToRun}
												onchange={(ev) => {
													harnessSelectionApplyToRun = {
														...harnessSelectionApplyToRun,
														[gate.id]: (ev.currentTarget as HTMLInputElement).checked
													};
												}}
												class="accent-ctp-lavender"
											/>
											<span>
												Switch this Run's default harness to <code class="font-mono text-ctp-lavender">{chosenHarness}</code> for all remaining stages
												<span class="text-ctp-overlay1">(unchecked = this stage only)</span>
											</span>
										</label>
									{/if}

									<div class="flex items-center gap-2 pt-1">
										<button
											type="button"
											disabled={!chosenHarness}
											onclick={() =>
												void missionStore.resolveGate(gate.id, {
													harness_id: chosenHarness,
													apply_to_run: hs.allow_apply_to_run ? applyToRun : false
												})}
											class="rounded-md bg-ctp-action-success hover:bg-ctp-action-success-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-success-text cursor-pointer disabled:opacity-45"
										>
											Use {chosenHarness} &amp; Resume Stage
										</button>
									</div>
								{/if}
							</div>
						{/if}
						</fieldset>
					</div>
				{/each}
			</section>
		{/if}

		<!-- M1b PR 1: Interactive Branching Task-History DAG Graph & Synchronized Node/Artifact Inspector -->
		<div class="space-y-3">
			<div class="flex flex-wrap items-center justify-between gap-2 text-xs">
				<div class="flex flex-wrap items-center gap-1.5">
					{#if run.parent_run_id}
						<a
							href="/runs/{run.parent_run_id}"
							class="inline-flex items-center gap-1 rounded border border-ctp-lavender/40 bg-ctp-lavender/10 hover:bg-ctp-lavender/20 px-2 py-0.5 text-[11px] text-ctp-lavender"
						>
							← Predecessor: {parentRequirement?.title ?? run.parent_run_id}
						</a>
					{/if}
					{#if childRuns.length > 0}
						{#each childRuns as child (child.id)}
							{@const childReq = missionStore.snapshot.requirements.find(
								(r) => r.id === child.requirement_id
							)}
							<a
								href="/runs/{child.id}"
								class="inline-flex items-center gap-1 rounded border border-ctp-sapphire/40 bg-ctp-sapphire/10 hover:bg-ctp-sapphire/20 px-2 py-0.5 text-[11px] text-ctp-sapphire"
							>
								→ Follow-up: {childReq?.title ?? child.id} ({formatRunStatus(child.status)})
							</a>
						{/each}
					{/if}
				</div>
				<div class="flex items-center gap-1.5">
					<button
						type="button"
						onclick={() => {
							dagMindmapFocusNodeId = selectedSessionAttempt
								? `att:${selectedSessionAttempt.id}`
								: null;
							dagMindmapOpen = true;
						}}
						class="rounded-md border border-ctp-lavender/60 bg-ctp-lavender/15 hover:bg-ctp-lavender/25 px-2.5 py-1 font-medium text-ctp-lavender cursor-pointer transition"
						title="Open 40/60 auto-zooming DAG Mindmap split view"
					>
						Mindmap ⤢
					</button>
					<button
						type="button"
						onclick={() => (historyView = 'dag')}
						class="rounded-md border px-2.5 py-1 font-medium cursor-pointer transition {historyView ===
						'dag'
							? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender'
							: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1 hover:text-ctp-text'}"
					>
						DAG Graph View
					</button>
					<button
						type="button"
						onclick={() => (historyView = 'list')}
						class="rounded-md border px-2.5 py-1 font-medium cursor-pointer transition {historyView ===
						'list'
							? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender'
							: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1 hover:text-ctp-text'}"
					>
						Compact List ({attempts.length})
					</button>
				</div>
			</div>

			{#if historyView === 'dag'}
				<TaskHistoryDag
					snapshot={missionStore.snapshot}
					{runId}
					selectedAttemptId={selectedSessionAttempt?.id ?? null}
					onSelectAttempt={(id) => {
						selectedSessionAttemptId = id;
					}}
					onOpenTerminal={(id) => {
						selectedSessionAttemptId = id;
						terminalPopupOpen = true;
					}}
					onOpenMindmap={(focusNodeId) => {
						dagMindmapFocusNodeId = focusNodeId;
						dagMindmapOpen = true;
					}}
					onInspectStructured={(title, subtitle, data) =>
						openStructuredModal(title, subtitle, data)}
				/>
			{/if}
		</div>

		<!-- PR 2 + Track 1A (`fb-5451490a`, `fb-46abeb9e`, `fb-80ecbfd3`): Clutter-free full-width
		     Chat Session Viewer with on-demand Terminal Popup (zero background terminal polling!) -->
		<section class="space-y-3" aria-label="Session History, Decisions and Live Terminal">
			<div class="flex flex-wrap items-center justify-between gap-2">
				<div class="flex flex-wrap items-center gap-2 text-xs">
					<div
						class="inline-flex rounded-lg border border-ctp-surface1 bg-ctp-mantle p-0.5 text-xs"
						role="tablist"
						aria-label="Session inspection view"
					>
						<button
							type="button"
							role="tab"
							aria-selected={sessionTab === 'transcript'}
							onclick={() => (sessionTab = 'transcript')}
							class="rounded-md px-2.5 py-1 font-medium transition cursor-pointer {sessionTab === 'transcript'
								? 'bg-ctp-lavender/20 text-ctp-lavender'
								: 'text-ctp-subtext1 hover:text-ctp-text'}"
						>
							Session History
						</button>
						<button
							type="button"
							role="tab"
							aria-selected={sessionTab === 'decisions'}
							onclick={() => (sessionTab = 'decisions')}
							class="rounded-md px-2.5 py-1 font-medium transition cursor-pointer {sessionTab === 'decisions'
								? 'bg-ctp-lavender/20 text-ctp-lavender'
								: 'text-ctp-subtext1 hover:text-ctp-text'}"
						>
							Decisions &amp; Q&amp;A
							<span class="ml-1 font-mono text-[10px] opacity-80">{ancestryDecisionCount}</span>
						</button>
					</div>
					{#if attempts.length > 0}
						<label class="inline-flex items-center gap-1.5">
							<span class="sr-only">Select stage attempt to inspect</span>
							<select
								value={selectedSessionAttempt?.id ?? ''}
								onchange={(e) => {
									selectedSessionAttemptId = (e.currentTarget as HTMLSelectElement).value;
								}}
								class="rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1 font-mono text-[11px] text-ctp-text"
							>
								{#each [...attempts].reverse() as att (att.id)}
									<option value={att.id}>
										{formatFriendlyStageName(att.stage_id, att.stage_label)} #{att.attempt_no} ({att.status})
									</option>
								{/each}
							</select>
						</label>
					{/if}
					{#if hasNewerAttemptAvailable && latestSessionCandidate}
						<button
							type="button"
							onclick={() => {
								selectedSessionAttemptId = latestSessionCandidate.id;
							}}
							class="inline-flex items-center gap-1 rounded-full border border-ctp-blue/50 bg-ctp-blue/15 hover:bg-ctp-blue/25 px-2.5 py-0.5 text-[11px] font-medium text-ctp-blue cursor-pointer"
						>
							{latestSessionCandidateIsActive ? 'Newer stage active' : 'Jump to latest stage'} ({formatFriendlyStageName(latestSessionCandidate.stage_id, latestSessionCandidate.stage_label)}) →
						</button>
					{/if}
				</div>

				{#if selectedSessionAttempt}
					{@const termState = getAttemptTerminalState(selectedSessionAttempt)}
					{#if termState !== 'hidden'}
						<button
							type="button"
							onclick={() => (terminalPopupOpen = true)}
							class="inline-flex items-center gap-1.5 rounded-md border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-3 py-1.5 text-xs font-medium text-ctp-text cursor-pointer"
						>
							<span class="font-mono text-ctp-green">&gt;_</span>
							{termState === 'live' ? 'Open Live Terminal ⤢' : 'View Terminal Output ⤢'}
						</button>
					{/if}
				{/if}
			</div>

			<!-- Pass 1 P2 #7: Keep SessionChatViewer mounted across tab switches so search, filters,
			     expanded items, and scroll position survive switching to Decisions & Q&A and back! -->
			<div class:hidden={sessionTab !== 'transcript'} class="space-y-2.5">
				{#if selectedAttemptPrFeedback.length > 0 && selectedSessionAttempt && (selectedSessionAttempt.transition_reason?.includes('review_comment') || selectedSessionAttempt.transition_reason?.includes('changes_requested') || selectedSessionAttempt.stage_id === 'pr_review_wait')}
					<div class="rounded-xl border border-ctp-blue/40 bg-ctp-blue/10 p-3 space-y-2 text-xs">
						<div class="flex items-center justify-between gap-2">
							<span class="font-semibold text-ctp-blue">
								PR Review Feedback ({selectedAttemptPrFeedback.length})
							</span>
							<span class="font-mono text-[10px] text-ctp-subtext0">
								triggered {selectedSessionAttempt.stage_id} #{selectedSessionAttempt.attempt_no}
							</span>
						</div>
						<div class="space-y-1.5">
							{#each selectedAttemptPrFeedback as ev (ev.id)}
								<div class="rounded-lg border border-ctp-surface1 bg-ctp-base/80 px-2.5 py-2 space-y-1">
									<div class="flex flex-wrap items-center justify-between gap-2 text-[11px]">
										<div class="flex flex-wrap items-center gap-1.5">
											<span class="font-mono font-semibold text-ctp-text">
												PR #{ev.prNumber} · @{ev.author}
											</span>
											{#if ev.path}
												<span class="rounded bg-ctp-surface0 px-1.5 py-0.2 font-mono text-[10px] text-ctp-teal">
													{ev.path}{ev.line != null ? `:${ev.line}` : ''}
												</span>
											{/if}
										</div>
										{#if ev.commentUrl}
											<a
												href={ev.commentUrl}
												target="_blank"
												rel="noopener noreferrer"
												class="rounded border border-ctp-blue/45 bg-ctp-blue/12 hover:bg-ctp-blue/22 px-2 py-0.5 font-mono text-[10px] font-semibold text-ctp-blue"
											>
												Open Comment ↗
											</a>
										{/if}
									</div>
									{#if ev.body.trim()}
										<p class="text-[11px] text-ctp-subtext1 whitespace-pre-wrap">
											{ev.body.trim()}
										</p>
									{/if}
								</div>
							{/each}
						</div>
					</div>
				{/if}
				<SessionChatViewer
					attempt={selectedSessionAttempt}
					active={sessionTab === 'transcript' && !dagMindmapOpen}
					baseInitialPrompt={requirement
						? {
								title: requirement.title,
								description: requirement.description,
								isStep1: Boolean(
									firstAttempt && selectedSessionAttempt?.id === firstAttempt.id
								)
							}
						: null}
					onInspectStructured={(title, subtitle, data) =>
						openStructuredModal(title, subtitle, data)}
				/>
			</div>
			{#if sessionTab === 'decisions'}
				<DecisionTrailPanel
					snapshot={missionStore.snapshot}
					{runId}
					selectedAttemptId={selectedSessionAttempt?.id ?? null}
					onSelectAttempt={(id) => {
						selectedSessionAttemptId = id;
						sessionTab = 'transcript';
					}}
				/>
			{/if}
			<DagMindmapPopupModal
				open={dagMindmapOpen}
				snapshot={missionStore.snapshot}
				{runId}
				initialFocusNodeId={dagMindmapFocusNodeId}
				nestedModalOpen={terminalPopupOpen ||
					structuredModal !== null ||
					fullBriefPopup !== null}
				onClose={() => (dagMindmapOpen = false)}
				onSelectAttempt={(id) => {
					selectedSessionAttemptId = id;
				}}
				onOpenTerminal={(id) => {
					selectedSessionAttemptId = id;
					terminalPopupOpen = true;
				}}
				onInspectStructured={(title, subtitle, data) =>
					openStructuredModal(title, subtitle, data)}
			/>
			<TerminalPopupModal
				open={terminalPopupOpen}
				attempt={selectedSessionAttempt}
				onClose={() => (terminalPopupOpen = false)}
			/>
			<InitialPromptContextModal
				open={initialPromptOpen}
				{run}
				{requirement}
				repositories={missionStore.snapshot.repositories}
				{firstAttempt}
				onInspectStructured={(title, data) =>
					openStructuredModal(title, run.id, data)}
				onClose={() => (initialPromptOpen = false)}
			/>
			<StructuredDataPopupModal
				open={structuredModal !== null}
				title={structuredModal?.title ?? 'Structured Data'}
				subtitle={structuredModal?.subtitle ?? ''}
				data={structuredModal?.data ?? null}
				onClose={() => (structuredModal = null)}
			/>
			<MarkdownPopupModal
				open={fullBriefPopup !== null}
				title={fullBriefPopup?.title ?? 'Briefing'}
				subtitle={fullBriefPopup?.subtitle ?? ''}
				content={fullBriefPopup?.markdown ?? ''}
				onClose={() => (fullBriefPopup = null)}
			/>
		</section>

		<div class="grid {historyView === 'list' ? 'lg:grid-cols-3' : 'lg:grid-cols-1'} gap-5">
			{#if historyView === 'list'}
				<section class="rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4 space-y-3">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-subtext0">
						Stage History ({attempts.length} attempts)
					</h2>
					<div class="space-y-2">
						{#each attempts as att (att.id)}
							<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-2.5 text-xs space-y-1">
								<div class="flex items-center justify-between">
									<span class="font-semibold text-ctp-text">
										{att.stage_label ?? att.stage_id} #{att.attempt_no}
									</span>
									<span class="font-mono text-[10px] text-ctp-subtext0">{att.status}</span>
								</div>
								<div class="flex flex-wrap items-center gap-1.5 text-[11px] text-ctp-subtext0">
									<span>{att.stage_kind} · {att.persona_id ?? 'coordinator'}</span>
									{#if att.harness_id}
										<span class="rounded border border-ctp-lavender/40 bg-ctp-lavender/12 px-1.5 py-0.2 font-mono text-[10px] text-ctp-lavender">
											{att.harness_id}
										</span>
									{/if}
								</div>
								{#if att.transition_reason}
									<div class="text-[11px] font-mono text-ctp-yellow">
										↳ {att.transition_reason}
									</div>
								{/if}
							</div>
						{/each}
					</div>
				</section>
			{/if}

			<details class="{historyView === 'list' ? 'lg:col-span-2' : ''} rounded-xl border border-ctp-surface0 bg-ctp-mantle p-4">
				<summary class="cursor-pointer text-xs font-semibold uppercase tracking-wider text-ctp-subtext0 select-none">
					Technical Debug · Raw Steering &amp; Harness Event Ledger ({events.length})
				</summary>
				<div class="mt-4 space-y-4">
					<div class="flex items-center justify-end">
						{#if latestAttempt?.status === 'paused_for_takeover'}
							<input
								type="text"
								bind:value={handbackNote}
								placeholder="Optional handback note..."
								class="rounded border border-ctp-surface1 bg-ctp-base px-2 py-1 text-xs text-ctp-text w-56"
							/>
						{/if}
					</div>

					{#if latestAttempt && !isTerminal}
						<div class="flex flex-wrap items-center gap-2 text-[11px]">
							<span class="rounded border border-ctp-peach/45 bg-ctp-peach/12 px-2 py-0.5 font-mono text-ctp-peach">
								Target: {formatFriendlyStageName(latestAttempt.stage_id, latestAttempt.stage_label)} #{latestAttempt.attempt_no}
							</span>
						</div>
						<form onsubmit={handleSteer} class="flex gap-2">
							<select
								bind:value={steerMode}
								class="rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-2 text-xs text-ctp-text"
							>
								<option value="steer">Steer</option>
								<option value="follow_up">Follow-up</option>
							</select>
							<input
								type="text"
								bind:value={steerMessage}
								placeholder="Send live steering instruction to Pi via inbox.jsonl..."
								class="flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-xs text-ctp-text placeholder:text-ctp-overlay0"
							/>
							<button
								type="submit"
								class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-2 text-xs font-semibold text-ctp-action-primary-text cursor-pointer"
							>
								Send
							</button>
						</form>
					{:else if latestAttempt}
						<div class="rounded border border-ctp-surface0 bg-ctp-base px-3 py-2 text-xs text-ctp-subtext0">
							Stage attempt `{latestAttempt.id}` is completed/terminal (`{latestAttempt.status}`); steering disabled.
						</div>
					{/if}

					<div class="max-h-96 overflow-y-auto space-y-1.5 font-mono text-[11px]">
						{#if events.length === 0}
							<div class="text-ctp-overlay1 py-6 text-center">No events recorded yet for this run.</div>
						{:else}
							{#each events as evt, idx (idx)}
								<div class="rounded border border-ctp-surface0 bg-ctp-base px-3 py-2 text-ctp-subtext1">
									<span class="text-ctp-lavender font-semibold">{evt.kind}</span>
									<span class="text-ctp-overlay1 ml-2">{JSON.stringify(evt)}</span>
								</div>
							{/each}
						{/if}
					</div>
				</div>
			</details>
		</div>
	</div>

	{#if resubmitOpen}
		<div
			class="fixed inset-0 z-50 flex items-center justify-center bg-ctp-crust/80 backdrop-blur-xs p-4"
		>
			<div
				class="w-full max-w-xl max-h-[90vh] overflow-y-auto rounded-xl border border-ctp-surface1 bg-ctp-mantle shadow-2xl"
			>
				<div class="px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between">
					<div>
						<h2 class="text-sm font-semibold text-ctp-text">
							Resubmit Run as Linked Follow-up
						</h2>
						<p class="text-xs text-ctp-subtext0">
							Creates a new immutable Requirement + Run linked to
							<code class="font-mono text-ctp-lavender">{run.id}</code>.
						</p>
					</div>
					<button
						type="button"
						onclick={() => (resubmitOpen = false)}
						class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
					>
						✕
					</button>
				</div>
				<form onsubmit={handleSubmitResubmit} class="p-5 space-y-3 text-xs">
					{#if resubmitError}
						<div
							class="rounded-md border border-ctp-red/50 bg-ctp-red/15 px-3 py-2 text-ctp-status-red"
						>
							{resubmitError}
						</div>
					{/if}
					{#if resubmitUnavailableWorkflowId && !resubmitWorkflowValid}
						<div
							class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow"
						>
							Predecessor workflow <code class="font-mono">{resubmitUnavailableWorkflowId}</code> is not in
							the active workflow catalog. Choose a replacement workflow below.
						</div>
					{/if}
					{#if resubmitMissingRepos.length > 0}
						<div
							class="rounded-md border border-ctp-yellow/50 bg-ctp-yellow/15 px-3 py-2 text-xs text-ctp-status-yellow"
						>
							Original repository target{resubmitMissingRepos.length === 1 ? '' : 's'} no longer registered in
							this project (<code class="font-mono">{resubmitMissingRepos.join(', ')}</code>). Explicitly
							confirm your replacement target repositories below.
						</div>
					{/if}
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Title</span>
						<input
							type="text"
							bind:value={resubmitTitle}
							required
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						/>
					</label>
					<div class="space-y-1.5">
						<span class="text-ctp-subtext0 block">Target Repositories</span>
						<div class="grid grid-cols-1 sm:grid-cols-2 gap-1.5">
							{#each resubmitProjectRepos as repo (repo.id)}
								{@const checked = resubmitRepoIds.includes(repo.id)}
								<button
									type="button"
									onclick={() => toggleResubmitRepo(repo.id)}
									class="rounded-md border px-2.5 py-1.5 text-left transition cursor-pointer {checked
										? 'border-ctp-lavender bg-ctp-lavender/15 text-ctp-text'
										: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0 hover:border-ctp-surface2'}"
								>
									<div class="font-mono font-medium">{checked ? '☑' : '☐'} {repo.slug}</div>
									<div class="text-[10px] text-ctp-overlay1 truncate">{repo.local_path}</div>
								</button>
							{/each}
						</div>
					</div>
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Workflow Playbook ID</span>
						<select
							bind:value={resubmitWorkflowId}
							required
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 font-mono text-ctp-text"
						>
							{#if !resubmitWorkflowValid}
								<option value="">— Select replacement workflow —</option>
							{/if}
							{#each missionStore.workflows as wf (wf.id)}
								<option value={wf.id}>{wf.id} ({wf.workflow_family})</option>
							{/each}
							<option value="default-sdlc-v1">default-sdlc-v1 (Legacy 6-stage)</option>
						</select>
					</label>
					<label class="space-y-1 block">
						<span class="text-ctp-subtext0">Requirement Description</span>
						<textarea
							bind:value={resubmitDesc}
							rows="4"
							required
							class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-ctp-text"
						></textarea>
					</label>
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
					<div class="flex justify-end gap-2 pt-2">
						<button
							type="button"
							onclick={() => (resubmitOpen = false)}
							class="rounded-md border border-ctp-surface1 px-3 py-1.5 text-ctp-subtext1 hover:bg-ctp-surface0 cursor-pointer"
						>
							Cancel
						</button>
						<button
							type="submit"
							disabled={resubmitSubmitting || resubmitRepoIds.length === 0 || !resubmitWorkflowValid}
							class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover disabled:opacity-40 px-4 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer"
						>
							{resubmitSubmitting ? 'Starting Follow-up...' : 'Resubmit & Start Pipeline'}
						</button>
					</div>
				</form>
			</div>
		</div>
	{/if}
{/if}
