<script lang="ts">
	import { page } from '$app/state';
	import { formatRunStatus, statusBadgeClasses } from '$lib/board';
	import type { AskQuestion, GateRecord, JsonValue, StageAttemptStatus, SteerMode } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';

	const runId = $derived(page.params.id ?? '');
	const run = $derived(missionStore.snapshot.runs.find((r) => r.id === runId));
	const requirement = $derived(
		run ? missionStore.snapshot.requirements.find((r) => r.id === run.requirement_id) : undefined
	);
	const attempts = $derived(
		missionStore.snapshot.stage_attempts
			.filter((a) => a.run_id === runId)
			.sort((a, b) => a.started_at_ms - b.started_at_ms)
	);
	const latestAttempt = $derived(attempts.length > 0 ? attempts[attempts.length - 1] : undefined);
	const isTerminal = $derived(
		latestAttempt
			? latestAttempt.verdict !== null ||
				(['succeeded', 'failed', 'aborted'] as StageAttemptStatus[]).includes(latestAttempt.status)
			: true
	);
	const gates = $derived(missionStore.snapshot.gates.filter((g) => g.run_id === runId));
	const pendingGates = $derived(gates.filter((g) => g.status === 'pending'));
	const summary = $derived(
		missionStore.snapshot.telemetry_summaries.find((t) => t.run_id === runId)
	);
	const events = $derived(missionStore.runEvents[runId] ?? []);

	let steerMessage = $state('');
	let steerMode = $state<SteerMode>('steer');
	let handbackNote = $state('');

	// Explicit operator gate responses keyed by `${gate.id}:${question.id}` (never silently defaulting!)
	let selectedMulti = $state<Record<string, string[]>>({});
	let customText = $state<Record<string, string>>({});
	let briefNotes = $state<Record<string, string>>({});

	$effect(() => {
		missionStore.setActiveRunId(runId || null);
		if (runId && !missionStore.staticMode) {
			void missionStore.loadRunEvents(runId);
		}
		return () => missionStore.setActiveRunId(null);
	});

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
		const key = `${gateId}:${q.id}`;
		const chosen = selectedMulti[key] ?? [];
		const typed = (customText[key] ?? '').trim();
		return chosen.length > 0 || typed.length > 0;
	}

	function collectQuestionAnswer(gateId: string, q: AskQuestion): JsonValue {
		const key = `${gateId}:${q.id}`;
		return {
			selected: selectedMulti[key] ?? [],
			custom: (customText[key] ?? '').trim() || null
		};
	}

	async function submitAskGate(gate: GateRecord, questions: AskQuestion[]) {
		if (!questions.every((q) => questionHasExplicitAnswer(gate.id, q))) return;
		const answers: Record<string, JsonValue> = {};
		for (const q of questions) {
			answers[q.id] = collectQuestionAnswer(gate.id, q);
		}
		await missionStore.resolveGate(gate.id, { answers });
	}

	async function submitBriefGate(
		gate: GateRecord,
		chunkQuestions: AskQuestion[],
		summaryQuestions: AskQuestion[]
	) {
		const answers: Record<string, JsonValue> = {};
		for (const q of [...chunkQuestions, ...summaryQuestions]) {
			if (questionHasExplicitAnswer(gate.id, q)) {
				answers[q.id] = collectQuestionAnswer(gate.id, q);
			}
		}
		await missionStore.resolveGate(gate.id, {
			answers,
			notes: (briefNotes[gate.id] ?? '').trim() || null
		});
	}

	async function submitGrillGate(gate: GateRecord, q: AskQuestion) {
		if (!questionHasExplicitAnswer(gate.id, q)) return;
		await missionStore.resolveGate(gate.id, {
			answer: collectQuestionAnswer(gate.id, q)
		});
	}
</script>

{#if !run}
	<div class="rounded-xl border border-zinc-800 bg-zinc-900/50 p-8 text-center space-y-3">
		<div class="text-sm font-medium text-zinc-200">Run `{runId}` not found</div>
		<a href="/" class="text-xs text-indigo-300 hover:underline">← Back to Swimlane Board</a>
	</div>
{:else}
	<div class="space-y-5 max-w-6xl mx-auto">
		<div class="flex flex-wrap items-start justify-between gap-4">
			<div class="space-y-1">
				<a href="/" class="text-xs text-zinc-400 hover:text-zinc-200">← Swimlane Board</a>
				<h1 class="text-lg font-semibold text-white">{requirement?.title ?? run.id}</h1>
				<div class="flex flex-wrap items-center gap-2 text-xs">
					<span class="rounded border px-2 py-0.5 font-medium {statusBadgeClasses(run.status)}">
						{formatRunStatus(run.status)}
					</span>
					<span class="font-mono text-zinc-400">stage: {run.current_stage}</span>
					<span class="font-mono text-zinc-500">cwd: {run.workspace.active_cwd}</span>
				</div>
			</div>

			<div class="flex flex-wrap items-center gap-2">
				{#if latestAttempt?.mux_handle}
					<button
						type="button"
						onclick={() => void missionStore.focusRex(latestAttempt!.id)}
						class="rounded-md border border-indigo-400/50 bg-indigo-500/20 hover:bg-indigo-500/30 px-3 py-1.5 text-xs font-semibold text-indigo-200 cursor-pointer"
					>
						Switch Rex to Agent ↗
					</button>
				{/if}
				{#if latestAttempt?.status === 'paused_for_takeover'}
					<button
						type="button"
						onclick={() =>
							void missionStore.handbackStage(latestAttempt!.id, handbackNote || undefined)}
						class="rounded-md bg-fuchsia-500 hover:bg-fuchsia-400 px-3 py-1.5 text-xs font-semibold text-white cursor-pointer"
					>
						Hand Back to Factory
					</button>
				{/if}
				{#if latestAttempt && !isTerminal}
					<button
						type="button"
						onclick={() =>
							void missionStore.steerStage(latestAttempt!.id, 'abort', 'operator_abort')}
						class="rounded-md border border-rose-500/40 bg-rose-500/10 hover:bg-rose-500/20 px-3 py-1.5 text-xs font-medium text-rose-300 cursor-pointer"
					>
						Abort Turn
					</button>
				{/if}
			</div>
		</div>

		{#if summary}
			<div class="grid grid-cols-2 sm:grid-cols-5 gap-3">
				<div class="rounded-lg border border-zinc-800 bg-zinc-900/50 p-3">
					<div class="text-[11px] text-zinc-400">Tokens (In / Out)</div>
					<div class="text-sm font-mono font-semibold text-zinc-100">
						{summary.total_input_tokens.toLocaleString()} / {summary.total_output_tokens.toLocaleString()}
					</div>
				</div>
				<div class="rounded-lg border border-zinc-800 bg-zinc-900/50 p-3">
					<div class="text-[11px] text-zinc-400">Est. Cost</div>
					<div class="text-sm font-mono font-semibold text-emerald-300">
						{summary.total_cost_usd.toFixed(4)} USD
					</div>
				</div>
				<div class="rounded-lg border border-zinc-800 bg-zinc-900/50 p-3">
					<div class="text-[11px] text-zinc-400">Auto Failovers</div>
					<div class="text-sm font-mono font-semibold text-amber-300">
						{summary.model_failover_count}
					</div>
				</div>
				<div class="rounded-lg border border-zinc-800 bg-zinc-900/50 p-3">
					<div class="text-[11px] text-zinc-400">Stage Retries</div>
					<div class="text-sm font-mono font-semibold text-zinc-100">{summary.retry_count}</div>
				</div>
				<div class="rounded-lg border border-zinc-800 bg-zinc-900/50 p-3">
					<div class="text-[11px] text-zinc-400">Worktrees</div>
					<div class="text-sm font-mono font-semibold text-zinc-100">
						{run.workspace.repos.map((r) => r.slug).join(', ')}
					</div>
				</div>
			</div>
		{/if}

		<!-- Pending Interactive Gates (Explicit Answers Required — Zero Implicit Choices) -->
		{#if pendingGates.length > 0}
			<section class="space-y-3">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-amber-300">
					Pending Interactive Gates ({pendingGates.length})
				</h2>
				{#each pendingGates as gate (gate.id)}
					<div class="rounded-xl border border-amber-500/40 bg-zinc-900 p-4 space-y-4">
						<div class="flex items-center justify-between">
							<span
								class="rounded bg-amber-500/20 px-2 py-0.5 text-[11px] font-semibold uppercase text-amber-200"
							>
								{gate.gate_type}
							</span>
							<span class="text-[11px] font-mono text-zinc-500">{gate.id}</span>
						</div>

						{#if gate.request.type === 'ask'}
							{@const askQuestions = gate.request.questions}
							{@const allAnswered = askQuestions.every((q) => questionHasExplicitAnswer(gate.id, q))}
							{#each askQuestions as q (q.id)}
								{@const key = `${gate.id}:${q.id}`}
								<div class="space-y-2">
									<div class="text-sm font-medium text-white">
										{q.question}
										{#if q.multi_select}
											<span class="ml-1.5 text-[10px] font-mono text-indigo-300">(multi-select)</span>
										{/if}
									</div>
									{#if q.context}<p class="text-xs text-zinc-400">{q.context}</p>{/if}
									<div class="grid sm:grid-cols-2 gap-2">
										{#each q.options as opt}
											{@const active = (selectedMulti[key] ?? []).includes(opt.label)}
											<button
												type="button"
												onclick={() => toggleChoice(gate.id, q, opt.label)}
												class="text-left rounded-lg border p-2.5 text-xs transition cursor-pointer {active
													? 'border-indigo-400 bg-indigo-500/20'
													: 'border-zinc-700 bg-zinc-950 hover:border-zinc-600'}"
											>
												<div class="flex items-center justify-between gap-2">
													<span class="font-medium text-zinc-100">{opt.label}</span>
													{#if opt.recommended}
														<span class="rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] text-emerald-300">
															Recommended
														</span>
													{/if}
												</div>
												{#if opt.description}<div class="text-zinc-400 mt-0.5">{opt.description}</div>{/if}
												{#if opt.tradeoffs.length > 0}
													<ul class="mt-1 list-disc pl-4 text-[11px] text-zinc-500">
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
										class="w-full rounded-md border border-zinc-800 bg-zinc-950 px-2.5 py-1.5 text-xs text-zinc-200 placeholder:text-zinc-500"
									/>
								</div>
							{/each}
							<button
								type="button"
								disabled={!allAnswered}
								onclick={() => void submitAskGate(gate, askQuestions)}
								class="rounded-md bg-amber-500 hover:bg-amber-400 disabled:opacity-40 disabled:cursor-not-allowed px-3.5 py-1.5 text-xs font-semibold text-zinc-950 cursor-pointer"
							>
								{allAnswered ? 'Submit Explicit Answer' : 'Select or type an answer for every question'}
							</button>
						{:else if gate.request.type === 'brief'}
							{@const briefReq = gate.request}
							{@const chunkQs = briefReq.chunks.flatMap((c) => c.questions)}
							{@const allBriefQs = [...chunkQs, ...briefReq.summary_questions]}
							<div class="space-y-3">
								<div>
									<div class="text-sm font-semibold text-white">{briefReq.title}</div>
									<p class="text-xs text-zinc-300">{briefReq.goal}</p>
								</div>

								{#if briefReq.tray}
									<div class="rounded-lg border border-indigo-500/30 bg-indigo-500/5 p-3 text-xs space-y-1.5">
										<div class="text-[10px] uppercase tracking-wider font-semibold text-indigo-300">
											Context Tray
										</div>
										{#if briefReq.tray.running_summary}
											<p class="text-zinc-200">{briefReq.tray.running_summary}</p>
										{/if}
										{#if briefReq.tray.key_context.length > 0}
											<ul class="list-disc pl-4 text-[11px] text-zinc-400">
												{#each briefReq.tray.key_context as kc}<li>{kc}</li>{/each}
											</ul>
										{/if}
										{#if briefReq.tray.open_questions.length > 0}
											<div class="text-[11px] text-amber-300">
												Open: {briefReq.tray.open_questions.join(' · ')}
											</div>
										{/if}
									</div>
								{/if}

								{#each briefReq.chunks as chunk}
									<div class="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3 space-y-1.5">
										<div class="text-xs font-semibold text-indigo-300">{chunk.title}</div>
										<div class="text-xs text-zinc-100">{chunk.main_point}</div>
										{#if chunk.purpose}<div class="text-[11px] text-zinc-400">Why: {chunk.purpose}</div>{/if}
										{#if chunk.key_points.length > 0}
											<ul class="list-disc pl-4 text-[11px] text-zinc-300 space-y-0.5">
												{#each chunk.key_points as kp}<li>{kp}</li>{/each}
											</ul>
										{/if}
										{#if chunk.details}
											<p class="text-[11px] text-zinc-400 whitespace-pre-wrap">{chunk.details}</p>
										{/if}
										{#if chunk.remember.length > 0}
											<div class="text-[11px] text-emerald-300/90">
												Remember: {chunk.remember.join(' · ')}
											</div>
										{/if}
									</div>
								{/each}

								{#each allBriefQs as q (q.id)}
									{@const key = `${gate.id}:${q.id}`}
									<div class="rounded-lg border border-zinc-800 bg-zinc-950 p-3 space-y-2">
										<div class="text-xs font-medium text-white">{q.question}</div>
										{#if q.options.length > 0}
											<div class="grid sm:grid-cols-2 gap-2">
												{#each q.options as opt}
													{@const active = (selectedMulti[key] ?? []).includes(opt.label)}
													<button
														type="button"
														onclick={() => toggleChoice(gate.id, q, opt.label)}
														class="text-left rounded border p-2 text-xs cursor-pointer {active
															? 'border-indigo-400 bg-indigo-500/20'
															: 'border-zinc-700 bg-zinc-900'}"
													>
														<div class="font-medium text-zinc-100">{opt.label}</div>
														{#if opt.description}<div class="text-zinc-400">{opt.description}</div>{/if}
													</button>
												{/each}
											</div>
										{/if}
										<input
											type="text"
											bind:value={customText[key]}
											placeholder="Optional custom answer..."
											class="w-full rounded border border-zinc-800 bg-zinc-900 px-2.5 py-1.5 text-xs text-zinc-200"
										/>
									</div>
								{/each}

								<textarea
									bind:value={briefNotes[gate.id]}
									rows="2"
									placeholder="Optional review notes for the agent..."
									class="w-full rounded-md border border-zinc-800 bg-zinc-950 px-3 py-2 text-xs text-zinc-200"
								></textarea>
								<button
									type="button"
									onclick={() => void submitBriefGate(gate, chunkQs, briefReq.summary_questions)}
									class="rounded-md bg-emerald-500 hover:bg-emerald-400 px-3.5 py-1.5 text-xs font-semibold text-zinc-950 cursor-pointer"
								>
									Submit Briefing Feedback
								</button>
							</div>
						{:else if gate.request.type === 'grill'}
							{@const grillReq = gate.request}
							{@const grillKey = `${gate.id}:${grillReq.question.id}`}
							{@const grillReady = questionHasExplicitAnswer(gate.id, grillReq.question)}
							<div class="space-y-3">
								<div class="text-xs font-mono text-fuchsia-300">
									GRILL ROUND {grillReq.round} · {grillReq.topic}
								</div>
								{#if grillReq.prior_decisions.length > 0}
									<div class="rounded border border-zinc-800 bg-zinc-950 p-2.5 text-[11px] space-y-1">
										<div class="text-zinc-400 font-semibold">Prior Decisions:</div>
										{#each grillReq.prior_decisions as pd}
											<div class="text-zinc-300">
												R{pd.round}: {pd.question} → <span class="text-fuchsia-300">{pd.selected}</span>
											</div>
										{/each}
									</div>
								{/if}
								<div class="text-sm font-medium text-white">{grillReq.question.question}</div>
								{#if grillReq.question.context}
									<p class="text-xs text-zinc-400">{grillReq.question.context}</p>
								{/if}
								<div class="grid sm:grid-cols-2 gap-2">
									{#each grillReq.question.options as opt}
										{@const active = (selectedMulti[grillKey] ?? []).includes(opt.label)}
										<button
											type="button"
											onclick={() => toggleChoice(gate.id, grillReq.question, opt.label)}
											class="text-left rounded-lg border p-2.5 text-xs cursor-pointer {active
												? 'border-fuchsia-400 bg-fuchsia-500/20'
												: 'border-zinc-700 bg-zinc-950 hover:border-zinc-600'}"
										>
											<div class="flex items-center justify-between gap-2">
												<span class="font-medium text-zinc-100">{opt.label}</span>
												{#if opt.recommended}
													<span class="rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] text-emerald-300">
														Recommended
													</span>
												{/if}
											</div>
											{#if opt.description}<div class="text-zinc-400 mt-0.5">{opt.description}</div>{/if}
										</button>
									{/each}
								</div>
								<input
									type="text"
									bind:value={customText[grillKey]}
									placeholder="Or enter a custom decision..."
									class="w-full rounded-md border border-zinc-800 bg-zinc-950 px-2.5 py-1.5 text-xs text-zinc-200"
								/>
								<button
									type="button"
									disabled={!grillReady}
									onclick={() => void submitGrillGate(gate, grillReq.question)}
									class="rounded-md bg-fuchsia-500 hover:bg-fuchsia-400 disabled:opacity-40 disabled:cursor-not-allowed px-3.5 py-1.5 text-xs font-semibold text-white cursor-pointer"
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
								<div class="text-sm font-medium text-white">
									Stage Sign-Off for `{approvalReq.stage_id}`
								</div>
								{#if linkedArtifacts.length > 0}
									<div class="space-y-1.5">
										<div class="text-[11px] font-semibold text-zinc-400">Linked Artifacts:</div>
										{#each linkedArtifacts as art (art.id)}
											<div class="rounded border border-zinc-800 bg-zinc-950 px-3 py-2 text-[11px] font-mono">
												<span class="text-indigo-300">{art.name}</span>
												<span class="text-zinc-500 ml-2">{art.rel_path}</span>
												<span class="text-zinc-600 ml-2">sha256:{art.sha256.slice(0, 12)}…</span>
											</div>
										{/each}
									</div>
								{/if}
								{#if linkedProposals.length > 0}
									<div class="space-y-1.5">
										<div class="text-[11px] font-semibold text-zinc-400">
											Proposed Memory Promotions (applied in M1a):
										</div>
										{#each linkedProposals as mp (mp.id)}
											<div class="rounded border border-zinc-800 bg-zinc-950 p-2.5 text-xs space-y-1">
												<div class="font-mono text-amber-200">[{mp.target_layer}] {mp.target_path}</div>
												<pre class="font-mono text-[11px] text-emerald-300 overflow-x-auto">{mp.diff_markdown}</pre>
											</div>
										{/each}
									</div>
								{/if}
								<div class="flex gap-2">
									<button
										type="button"
										onclick={() => void missionStore.resolveGate(gate.id, { approved: true })}
										class="rounded-md bg-emerald-500 hover:bg-emerald-400 px-3.5 py-1.5 text-xs font-semibold text-zinc-950 cursor-pointer"
									>
										Record Stage Approval
									</button>
									<button
										type="button"
										onclick={() => void missionStore.resolveGate(gate.id, { approved: false })}
										class="rounded-md border border-zinc-700 px-3 py-1.5 text-xs text-zinc-200 hover:bg-zinc-800 cursor-pointer"
									>
										Request Changes
									</button>
								</div>
							</div>
						{/if}
					</div>
				{/each}
			</section>
		{/if}

		<!-- Task-History Timeline Preview + Live Steering & Event Stream -->
		<div class="grid lg:grid-cols-3 gap-5">
			<section class="rounded-xl border border-zinc-800 bg-zinc-900/40 p-4 space-y-3">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-zinc-400">
					Stage History ({attempts.length} attempts)
				</h2>
				<div class="space-y-2">
					{#each attempts as att (att.id)}
						<div class="rounded-lg border border-zinc-800 bg-zinc-950/70 p-2.5 text-xs space-y-1">
							<div class="flex items-center justify-between">
								<span class="font-semibold text-zinc-100">
									{att.stage_id} #{att.attempt_no}
								</span>
								<span class="font-mono text-[10px] text-zinc-400">{att.status}</span>
							</div>
							<div class="text-[11px] text-zinc-400">persona: {att.persona_id}</div>
							{#if att.transition_reason}
								<div class="text-[11px] font-mono text-amber-300/90">
									↳ {att.transition_reason}
								</div>
							{/if}
						</div>
					{/each}
				</div>
			</section>

			<section class="lg:col-span-2 rounded-xl border border-zinc-800 bg-zinc-900/40 p-4 space-y-4">
				<div class="flex items-center justify-between">
					<h2 class="text-xs font-semibold uppercase tracking-wider text-zinc-400">
						Live Steering & Event Stream ({events.length})
					</h2>
					{#if latestAttempt?.status === 'paused_for_takeover'}
						<input
							type="text"
							bind:value={handbackNote}
							placeholder="Optional handback note..."
							class="rounded border border-zinc-700 bg-zinc-950 px-2 py-1 text-xs text-zinc-200 w-56"
						/>
					{/if}
				</div>

				{#if latestAttempt && !isTerminal}
					<form onsubmit={handleSteer} class="flex gap-2">
						<select
							bind:value={steerMode}
							class="rounded-md border border-zinc-700 bg-zinc-950 px-2.5 py-2 text-xs text-zinc-200"
						>
							<option value="steer">Steer</option>
							<option value="follow_up">Follow-up</option>
						</select>
						<input
							type="text"
							bind:value={steerMessage}
							placeholder="Send live steering instruction to Pi via inbox.jsonl..."
							class="flex-1 rounded-md border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500"
						/>
						<button
							type="submit"
							class="rounded-md bg-indigo-500 hover:bg-indigo-400 px-3.5 py-2 text-xs font-semibold text-white cursor-pointer"
						>
							Send
						</button>
					</form>
				{:else if latestAttempt}
					<div class="rounded border border-zinc-800 bg-zinc-950/60 px-3 py-2 text-xs text-zinc-400">
						Stage attempt `{latestAttempt.id}` is terminal (`{latestAttempt.status}`); steering controls disabled.
					</div>
				{/if}

				<div class="max-h-96 overflow-y-auto space-y-1.5 font-mono text-[11px]">
					{#if events.length === 0}
						<div class="text-zinc-500 py-6 text-center">No events recorded yet for this run.</div>
					{:else}
						{#each events as evt, idx (idx)}
							<div class="rounded border border-zinc-800/80 bg-zinc-950 px-3 py-2 text-zinc-300">
								<span class="text-indigo-300 font-semibold">{evt.kind}</span>
								<span class="text-zinc-500 ml-2">{JSON.stringify(evt)}</span>
							</div>
						{/each}
					{/if}
				</div>
			</section>
		</div>
	</div>
{/if}
