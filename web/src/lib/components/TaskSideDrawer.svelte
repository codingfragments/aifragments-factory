<script lang="ts">
	import { onDestroy } from 'svelte';
	import { formatRunStatus, statusBadgeClasses } from '$lib/board';
	import {
		isWorkflowExecutableHarness,
		nodeProvidesHarness,
		resolveModelsForPersonaOnHarness
	} from '$lib/harnesses';
	import { buildTaskDisplaySummary, formatFriendlyStageName } from '$lib/task-display';
	import { getWorkKindMeta } from '$lib/workflow-dag';
	import type {
		AskQuestion,
		GateRecord,
		HarnessSelectionReason,
		InterveneAction,
		JsonValue
	} from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		runId: string | null;
		onClose: () => void;
	}
	let { runId, onClose }: Props = $props();

	let closeBtnEl: HTMLButtonElement | undefined = $state();
	let previouslyFocused: HTMLElement | null = null;

	const run = $derived(
		runId ? missionStore.snapshot.runs.find((r) => r.id === runId) ?? null : null
	);
	const requirement = $derived(
		run ? missionStore.snapshot.requirements.find((req) => req.id === run.requirement_id) : undefined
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
	const activePlan = $derived(
		plans.find((p) => p.status === 'active') ?? plans.find((p) => p.status === 'draft') ?? plans[0]
	);
	const changes = $derived(
		run
			? (missionStore.snapshot.changes ?? []).filter(
					(c) => c.run_id === run.id && (!activePlan || c.plan_id === activePlan.id)
				)
			: []
	);
	const changePrs = $derived(
		run ? (missionStore.snapshot.change_repo_prs ?? []).filter((p) => p.run_id === run.id) : []
	);
	const pendingGates = $derived(
		run
			? missionStore.snapshot.gates.filter((g) => g.run_id === run.id && g.status === 'pending')
			: []
	);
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
					personas: missionStore.snapshot.personas
				})
			: null
	);
	const workKindMeta = $derived(requirement ? getWorkKindMeta(requirement.work_kind) : null);

	// Interactive gate / intervention / steer local state (reset when switching runs)
	let askAnswers = $state<Record<string, string[]>>({});
	let askCustom = $state<Record<string, string>>({});
	let briefComment = $state<Record<string, string>>({});
	let humanNote = $state<Record<string, string>>({});
	let hselChoice = $state<Record<string, string>>({});
	let hselApplyRun = $state<Record<string, boolean>>({});
	let submittingGateId = $state<string | null>(null);
	let interveneNote = $state('');
	let intervening = $state<InterveneAction | null>(null);
	let interveneError = $state<string | null>(null);
	let steerText = $state('');
	let steering = $state(false);
	let handbackBusy = $state(false);

	let lastRunId = $state<string | null>(null);
	$effect(() => {
		if (runId !== lastRunId) {
			if (runId && !lastRunId && typeof document !== 'undefined') {
				previouslyFocused = document.activeElement as HTMLElement | null;
			}
			lastRunId = runId;
			askAnswers = {};
			askCustom = {};
			briefComment = {};
			humanNote = {};
			hselChoice = {};
			hselApplyRun = {};
			interveneNote = '';
			interveneError = null;
			steerText = '';
			if (runId) {
				queueMicrotask(() => closeBtnEl?.focus());
			} else if (previouslyFocused) {
				previouslyFocused.focus();
				previouslyFocused = null;
			}
		}
	});

	function handleKeydown(ev: KeyboardEvent) {
		if (ev.key === 'Escape' && runId) {
			ev.preventDefault();
			onClose();
		}
	}

	onDestroy(() => {
		if (previouslyFocused) {
			previouslyFocused.focus();
		}
	});

	function toggleAskChoice(gateId: string, q: AskQuestion, label: string) {
		const key = `${gateId}:${q.id}`;
		const cur = askAnswers[key] ?? [];
		if (q.multi_select) {
			askAnswers[key] = cur.includes(label) ? cur.filter((x) => x !== label) : [...cur, label];
		} else {
			askAnswers[key] = cur.includes(label) ? [] : [label];
		}
	}

	function questionAnswered(gateId: string, q: AskQuestion): boolean {
		const key = `${gateId}:${q.id}`;
		return (askAnswers[key]?.length ?? 0) > 0 || Boolean(askCustom[key]?.trim());
	}

	function collectQuestionAnswer(gateId: string, q: AskQuestion): JsonValue {
		const key = `${gateId}:${q.id}`;
		const picked = askAnswers[key] ?? [];
		const custom = askCustom[key]?.trim();
		if (q.multi_select) {
			return custom ? [...picked, custom] : picked;
		}
		return custom || picked[0] || '';
	}

	async function submitAskGate(gate: GateRecord, questions: AskQuestion[]) {
		submittingGateId = gate.id;
		try {
			const answers: Record<string, JsonValue> = {};
			for (const q of questions) {
				answers[q.id] = collectQuestionAnswer(gate.id, q);
			}
			await missionStore.resolveGate(gate.id, { answers });
		} finally {
			submittingGateId = null;
		}
	}

	async function submitGrillGate(gate: GateRecord, q: AskQuestion) {
		if (!questionAnswered(gate.id, q)) return;
		submittingGateId = gate.id;
		try {
			await missionStore.resolveGate(gate.id, {
				answer: collectQuestionAnswer(gate.id, q)
			});
		} finally {
			submittingGateId = null;
		}
	}

	async function submitBriefGate(gate: GateRecord, allQuestions: AskQuestion[]) {
		submittingGateId = gate.id;
		try {
			const answers: Record<string, JsonValue> = {};
			for (const q of allQuestions) {
				if (questionAnswered(gate.id, q)) {
					answers[q.id] = collectQuestionAnswer(gate.id, q);
				}
			}
			await missionStore.resolveGate(gate.id, {
				answers,
				notes: briefComment[gate.id]?.trim() || null
			});
		} finally {
			submittingGateId = null;
		}
	}

	async function submitHumanStageDecision(gate: GateRecord, transition: string) {
		submittingGateId = gate.id;
		try {
			const note = humanNote[gate.id]?.trim();
			await missionStore.resolveGate(gate.id, {
				transition,
				...(note ? { note } : {})
			});
		} finally {
			submittingGateId = null;
		}
	}

	async function submitStageApproval(gate: GateRecord, approved: boolean) {
		submittingGateId = gate.id;
		try {
			await missionStore.resolveGate(gate.id, { approved });
		} finally {
			submittingGateId = null;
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
		submittingGateId = gate.id;
		try {
			await missionStore.resolveGate(gate.id, {
				harness_id: selected,
				apply_to_run: Boolean(hselApplyRun[gate.id])
			});
		} finally {
			submittingGateId = null;
		}
	}

	async function triggerIntervention(action: InterveneAction) {
		if (!run || intervening) return;
		intervening = action;
		interveneError = null;
		try {
			const res = await missionStore.interveneRun(run.id, action, interveneNote);
			if (!res.ok) {
				interveneError = res.error ?? 'Intervention action failed.';
			} else {
				interveneNote = '';
			}
		} finally {
			intervening = null;
		}
	}

	async function sendQuickSteer(ev: SubmitEvent) {
		ev.preventDefault();
		if (!latestAttempt || !steerText.trim() || steering) return;
		steering = true;
		try {
			await missionStore.steerStage(latestAttempt.id, 'steer', steerText.trim());
			steerText = '';
		} finally {
			steering = false;
		}
	}

	async function handleHandback() {
		if (!latestAttempt || handbackBusy) return;
		handbackBusy = true;
		try {
			await missionStore.handbackStage(latestAttempt.id);
		} finally {
			handbackBusy = false;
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

<svelte:window onkeydown={handleKeydown} />

{#if run && display}
	<!-- Backdrop -->
	<div
		class="fixed inset-0 z-40 bg-ctp-crust/55 backdrop-blur-[1px] transition-opacity"
		role="presentation"
		onclick={onClose}
	></div>

	<!-- Right-Hand Task Side Drawer (#29 / fb-2b6ad630) -->
	<div
		role="dialog"
		aria-modal="true"
		aria-label="Task summary drawer"
		class="fixed inset-y-0 right-0 z-50 flex w-full max-w-[500px] flex-col border-l border-ctp-surface1 bg-ctp-mantle shadow-2xl"
	>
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
					</div>
					<h2 class="text-sm font-semibold text-ctp-text leading-snug">
						{requirement?.title ?? run.id}
					</h2>
					<p class="text-xs text-ctp-subtext1">{display.headline}</p>
				</div>
				<button
					bind:this={closeBtnEl}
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
				<a
					href="/runs/{run.id}"
					target="_blank"
					rel="noopener noreferrer"
					class="inline-flex items-center gap-1 rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1 font-semibold text-ctp-action-primary-text"
				>
					Open full view ↗
				</a>
				<a
					href="/runs/{run.id}"
					class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-ctp-subtext1 hover:text-ctp-text"
				>
					Open here
				</a>
				{#if latestAttempt?.mux_handle}
					<button
						type="button"
						onclick={() => void missionStore.focusRex(latestAttempt.id)}
						class="ml-auto rounded-md border border-ctp-mauve/50 bg-ctp-mauve/15 hover:bg-ctp-mauve/25 px-2.5 py-1 font-medium text-ctp-mauve cursor-pointer"
					>
						Focus in Rex
					</button>
				{/if}
			</div>
		</header>

		<!-- Scrollable Drawer Body -->
		<div class="flex-1 overflow-y-auto px-4 py-4 space-y-4 text-xs">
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

			<!-- Human Takeover Banner -->
			{#if run.status === 'paused_for_takeover'}
				<section class="rounded-lg border border-ctp-mauve/55 bg-ctp-mauve/12 p-3 space-y-2">
					<div class="font-semibold text-ctp-mauve">Human Takeover Active</div>
					<p class="text-[11px] text-ctp-subtext1">
						Automation is paused while you control the live Rex terminal pane. Hand back control when you're ready for Factory to resume.
					</p>
					<div class="flex flex-wrap gap-2">
						{#if latestAttempt}
							<button
								type="button"
								disabled={handbackBusy || !missionStore.canMutate}
								onclick={() => void handleHandback()}
								class="rounded-md bg-ctp-mauve px-3 py-1.5 font-semibold text-ctp-crust cursor-pointer disabled:opacity-45"
							>
								{handbackBusy ? 'Handing back…' : 'Hand Back to Factory'}
							</button>
						{/if}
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
					<textarea
						rows="2"
						bind:value={interveneNote}
						placeholder="Optional guidance for Controller or retried stage…"
						class="w-full rounded border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text placeholder:text-ctp-overlay0 resize-y"
					></textarea>
					<div class="flex flex-wrap gap-1.5">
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

			<!-- Pending Interactive Gates (inline actionable resolution right from the Board!) -->
			{#if pendingGates.length > 0}
				<section class="space-y-2.5">
					<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-status-yellow">
						Waiting On You ({pendingGates.length})
					</h3>
					{#each pendingGates as gate (gate.id)}
						<div class="rounded-lg border border-ctp-yellow/50 bg-ctp-base p-3 space-y-3">
							{#if gate.request.type === 'human_stage_decision'}
								<div class="space-y-1">
									<div class="font-semibold text-ctp-text">
										{formatFriendlyStageName(gate.request.stage_id, gate.request.stage_label)}
									</div>
									<p class="text-[11px] text-ctp-subtext0">
										Choose how to proceed with this stage. Open full view if you want to edit `plan.yaml` or inspect full diffs.
									</p>
								</div>
								<input
									type="text"
									bind:value={humanNote[gate.id]}
									placeholder="Optional operator note…"
									class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 text-ctp-text"
								/>
								<div class="flex flex-wrap gap-1.5">
									{#each gate.request.transitions as tr (tr)}
										<button
											type="button"
											disabled={!missionStore.canMutate || submittingGateId === gate.id}
											onclick={() => void submitHumanStageDecision(gate, tr)}
											class="rounded px-3 py-1.5 font-semibold cursor-pointer disabled:opacity-45 {tr ===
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
								{@const ready = questions.every((q) => questionAnswered(gate.id, q))}
								<div class="space-y-3">
									{#each questions as q (q.id)}
										{@const key = `${gate.id}:${q.id}`}
										<div class="space-y-1.5">
											<div class="font-medium text-ctp-text">{q.question}</div>
											{#if q.context}
												<p class="text-[11px] text-ctp-subtext0">{q.context}</p>
											{/if}
											<div class="space-y-1">
												{#each q.options as opt}
													{@const active = (askAnswers[key] ?? []).includes(opt.label)}
													<button
														type="button"
														onclick={() => toggleAskChoice(gate.id, q, opt.label)}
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
											<input
												type="text"
												bind:value={askCustom[key]}
												placeholder="Or type a custom answer…"
												class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1 text-[11px] text-ctp-text"
											/>
										</div>
									{/each}
									<button
										type="button"
										disabled={!ready || !missionStore.canMutate || submittingGateId === gate.id}
										onclick={() => void submitAskGate(gate, questions)}
										class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
									>
										{submittingGateId === gate.id ? 'Submitting…' : 'Submit Answers'}
									</button>
								</div>
							{:else if gate.request.type === 'grill'}
								{@const q = gate.request.question}
								{@const key = `${gate.id}:${q.id}`}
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
											{@const active = (askAnswers[key] ?? []).includes(opt.label)}
											<button
												type="button"
												onclick={() => toggleAskChoice(gate.id, q, opt.label)}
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
									<input
										type="text"
										bind:value={askCustom[key]}
										placeholder="Or type a custom decision…"
										class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1 text-[11px] text-ctp-text"
									/>
									<button
										type="button"
										disabled={!questionAnswered(gate.id, q) ||
											!missionStore.canMutate ||
											submittingGateId === gate.id}
										onclick={() => void submitGrillGate(gate, q)}
										class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
									>
										{submittingGateId === gate.id ? 'Submitting…' : 'Submit Decision'}
									</button>
								</div>
							{:else if gate.request.type === 'brief'}
								{@const briefChunkQs = gate.request.chunks.flatMap((c) => c.questions ?? [])}
								{@const allBriefQs = [...briefChunkQs, ...(gate.request.summary_questions ?? [])]}
								<div class="space-y-2">
									<div class="font-semibold text-ctp-text">{gate.request.title}</div>
									<p class="text-[11px] text-ctp-subtext0">{gate.request.goal}</p>
									{#if gate.request.chunks.length > 0}
										<ul class="space-y-1 text-[11px] text-ctp-subtext1 list-disc pl-4">
											{#each gate.request.chunks.slice(0, 4) as chunk (chunk.title)}
												<li>
													<strong class="text-ctp-text">{chunk.title}:</strong> {chunk.main_point}
												</li>
											{/each}
										</ul>
									{/if}
									<input
										type="text"
										bind:value={briefComment[gate.id]}
										placeholder="Optional feedback notes…"
										class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2.5 py-1.5 text-ctp-text"
									/>
									<div class="flex items-center gap-2">
										<button
											type="button"
											disabled={!missionStore.canMutate || submittingGateId === gate.id}
											onclick={() => void submitBriefGate(gate, allBriefQs)}
											class="rounded bg-ctp-action-primary px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
										>
											Acknowledge &amp; Continue
										</button>
										<a
											href="/runs/{run.id}"
											target="_blank"
											rel="noopener noreferrer"
											class="text-[11px] text-ctp-lavender hover:underline"
										>
											Read full brief ↗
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
										{#if gate.request.allow_apply_to_run}
											<label class="flex items-center gap-2 text-[11px] text-ctp-subtext1 cursor-pointer">
												<input type="checkbox" bind:checked={hselApplyRun[gate.id]} class="accent-ctp-lavender" />
												Apply to remaining stages in this Run
											</label>
										{/if}
										<button
											type="button"
											disabled={!missionStore.canMutate || submittingGateId === gate.id}
											onclick={() => void submitHarnessSelection(gate, opts)}
											class="rounded bg-ctp-action-primary px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
										>
											Use Selected Harness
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
									<div class="flex gap-2">
										<button
											type="button"
											disabled={!missionStore.canMutate || submittingGateId === gate.id}
											onclick={() => void submitStageApproval(gate, true)}
											class="rounded bg-ctp-action-primary px-3 py-1.5 font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-45"
										>
											Approve
										</button>
										<button
											type="button"
											disabled={!missionStore.canMutate || submittingGateId === gate.id}
											onclick={() => void submitStageApproval(gate, false)}
											class="rounded border border-ctp-red/50 px-3 py-1.5 text-ctp-status-red cursor-pointer disabled:opacity-45"
										>
											Reject
										</button>
									</div>
								</div>
							{/if}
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
					<p class="rounded-lg border border-ctp-surface0 bg-ctp-base/70 p-2.5 text-ctp-subtext1 whitespace-pre-wrap line-clamp-5">
						{requirement.description}
					</p>
				</section>
			{/if}

			<!-- Plan & Changes Checklist -->
			{#if activePlan && changes.length > 0}
				<section class="space-y-2">
					<div class="flex items-center justify-between">
						<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-overlay1">
							Plan v{activePlan.version} · Changes ({changes.length})
						</h3>
					</div>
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

			<!-- Quick Steer (when live harness is active & not paused for takeover) -->
			{#if latestAttempt && latestAttempt.stage_kind === 'harness' && (latestAttempt.status === 'running' || latestAttempt.status === 'waiting_for_human')}
				<form onsubmit={sendQuickSteer} class="space-y-1.5">
					<h3 class="text-[11px] font-semibold uppercase tracking-wider text-ctp-overlay1">
						Quick Steer Agent
					</h3>
					<div class="flex gap-1.5">
						<input
							type="text"
							bind:value={steerText}
							placeholder="Send a gentle course-correction without taking over…"
							class="flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text placeholder:text-ctp-overlay0"
						/>
						<button
							type="submit"
							disabled={!missionStore.canMutate || !steerText.trim() || steering}
							class="rounded-md bg-ctp-surface0 hover:bg-ctp-surface1 border border-ctp-surface1 px-3 py-1.5 font-medium text-ctp-text cursor-pointer disabled:opacity-45"
						>
							{steering ? '…' : 'Steer'}
						</button>
					</div>
				</form>
			{/if}

			<!-- Collapsible Technical Details (progressive disclosure) -->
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
	</div>
{/if}
