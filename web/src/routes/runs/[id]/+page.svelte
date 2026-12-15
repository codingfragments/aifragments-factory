<script lang="ts">
	import { page } from '$app/state';
	import { formatRunStatus, statusBadgeClasses } from '$lib/board';
	import type { GateRecord } from '$lib/generated';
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
	const gates = $derived(missionStore.snapshot.gates.filter((g) => g.run_id === runId));
	const pendingGates = $derived(gates.filter((g) => g.status === 'pending'));
	const summary = $derived(
		missionStore.snapshot.telemetry_summaries.find((t) => t.run_id === runId)
	);
	const events = $derived(missionStore.runEvents[runId] ?? []);

	let steerMessage = $state('');
	let steerMode = $state<'steer' | 'follow_up'>('steer');
	let handbackNote = $state('');
	let selectedAnswers = $state<Record<string, string>>({});

	$effect(() => {
		if (runId && !missionStore.staticMode) {
			void missionStore.loadRunEvents(runId);
		}
	});

	async function handleSteer(e: SubmitEvent) {
		e.preventDefault();
		if (!latestAttempt || !steerMessage.trim()) return;
		await missionStore.steerStage(latestAttempt.id, steerMode, steerMessage.trim());
		steerMessage = '';
	}

	async function submitGateAnswer(gate: GateRecord, payload: Record<string, unknown>) {
		await missionStore.resolveGate(gate.id, payload as never);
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
					<span
						class="rounded border px-2 py-0.5 font-medium {statusBadgeClasses(run.status)}"
					>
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
				{#if run.status === 'paused_for_takeover' && latestAttempt}
					<button
						type="button"
						onclick={() => void missionStore.handbackStage(latestAttempt!.id, handbackNote || undefined)}
						class="rounded-md bg-fuchsia-500 hover:bg-fuchsia-400 px-3 py-1.5 text-xs font-semibold text-white cursor-pointer"
					>
						Hand Back to Factory
					</button>
				{/if}
				{#if latestAttempt}
					<button
						type="button"
						onclick={() => void missionStore.steerStage(latestAttempt!.id, 'abort', 'operator_abort')}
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

		<!-- Pending Interactive Gates (Ask / Brief / Grill / StageApproval) -->
		{#if pendingGates.length > 0}
			<section class="space-y-3">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-amber-300">
					Pending Interactive Gates ({pendingGates.length})
				</h2>
				{#each pendingGates as gate (gate.id)}
					<div class="rounded-xl border border-amber-500/40 bg-zinc-900 p-4 space-y-3">
						<div class="flex items-center justify-between">
							<span class="rounded bg-amber-500/20 px-2 py-0.5 text-[11px] font-semibold uppercase text-amber-200">
								{gate.gate_type}
							</span>
							<span class="text-[11px] font-mono text-zinc-500">{gate.id}</span>
						</div>

						{#if gate.request.type === 'ask'}
							{@const askQuestions = gate.request.questions}
							{#each askQuestions as q (q.id)}
								{@const key = `${gate.id}:${q.id}`}
								<div class="space-y-2">
									<div class="text-sm font-medium text-white">{q.question}</div>
									{#if q.context}<p class="text-xs text-zinc-400">{q.context}</p>{/if}
									<div class="grid sm:grid-cols-2 gap-2">
										{#each q.options as opt}
											<button
												type="button"
												onclick={() => (selectedAnswers[key] = opt.label)}
												class="text-left rounded-lg border p-2.5 text-xs transition cursor-pointer {selectedAnswers[
													key
												] === opt.label
													? 'border-indigo-400 bg-indigo-500/20'
													: 'border-zinc-700 bg-zinc-950 hover:border-zinc-600'}"
											>
												<div class="font-medium text-zinc-100">{opt.label}</div>
												{#if opt.description}<div class="text-zinc-400 mt-0.5">{opt.description}</div>{/if}
											</button>
										{/each}
									</div>
								</div>
							{/each}
							<button
								type="button"
								onclick={() => {
									const answers = Object.fromEntries(
										askQuestions.map((q) => [
											q.id,
											selectedAnswers[`${gate.id}:${q.id}`] ?? q.options[0]?.label ?? ''
										])
									);
									void submitGateAnswer(gate, { answers });
								}}
								class="rounded-md bg-amber-500 hover:bg-amber-400 px-3.5 py-1.5 text-xs font-semibold text-zinc-950 cursor-pointer"
							>
								Submit Answer
							</button>
						{:else if gate.request.type === 'brief'}
							<div class="space-y-2">
								<div class="text-sm font-semibold text-white">{gate.request.title}</div>
								<p class="text-xs text-zinc-300">{gate.request.goal}</p>
								{#each gate.request.chunks as chunk}
									<div class="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3 space-y-1">
										<div class="text-xs font-semibold text-indigo-300">{chunk.title}</div>
										<div class="text-xs text-zinc-100">{chunk.main_point}</div>
										{#if chunk.key_points.length > 0}
											<ul class="list-disc pl-4 text-[11px] text-zinc-400 space-y-0.5">
												{#each chunk.key_points as kp}<li>{kp}</li>{/each}
											</ul>
										{/if}
									</div>
								{/each}
								<div class="flex gap-2 pt-1">
									<button
										type="button"
										onclick={() => void submitGateAnswer(gate, { decision: 'approve' })}
										class="rounded-md bg-emerald-500 hover:bg-emerald-400 px-3.5 py-1.5 text-xs font-semibold text-zinc-950 cursor-pointer"
									>
										Approve Plan & Continue
									</button>
									<button
										type="button"
										onclick={() => void submitGateAnswer(gate, { decision: 'revise' })}
										class="rounded-md border border-zinc-700 px-3 py-1.5 text-xs text-zinc-200 hover:bg-zinc-800 cursor-pointer"
									>
										Request Revision
									</button>
								</div>
							</div>
						{:else if gate.request.type === 'grill'}
							<div class="space-y-2">
								<div class="text-xs font-mono text-fuchsia-300">
									GRILL ROUND {gate.request.round} · {gate.request.topic}
								</div>
								<div class="text-sm font-medium text-white">{gate.request.question.question}</div>
								<div class="grid sm:grid-cols-2 gap-2">
									{#each gate.request.question.options as opt}
										<button
											type="button"
											onclick={() => void submitGateAnswer(gate, { selected: opt.label })}
											class="text-left rounded-lg border border-zinc-700 bg-zinc-950 hover:border-fuchsia-400 p-2.5 text-xs cursor-pointer"
										>
											<div class="font-medium text-zinc-100">{opt.label}</div>
											{#if opt.description}<div class="text-zinc-400 mt-0.5">{opt.description}</div>{/if}
										</button>
									{/each}
								</div>
							</div>
						{:else if gate.request.type === 'stage_approval'}
							<div class="space-y-2">
								<div class="text-sm font-medium text-white">
									PR / Stage Sign-Off for `{gate.request.stage_id}`
								</div>
								<div class="text-xs text-zinc-400">
									Artifacts: {gate.request.artifact_ids.join(', ') || 'none'} · Memory proposals:
									{gate.request.memory_proposal_ids.length}
								</div>
								<div class="flex gap-2">
									<button
										type="button"
										onclick={() => void submitGateAnswer(gate, { approved: true })}
										class="rounded-md bg-emerald-500 hover:bg-emerald-400 px-3.5 py-1.5 text-xs font-semibold text-zinc-950 cursor-pointer"
									>
										Approve PR & Promote
									</button>
									<button
										type="button"
										onclick={() => void submitGateAnswer(gate, { approved: false })}
										class="rounded-md border border-zinc-700 px-3 py-1.5 text-xs text-zinc-200 hover:bg-zinc-800 cursor-pointer"
									>
										Send Back to Implement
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
					{#if run.status === 'paused_for_takeover'}
						<input
							type="text"
							bind:value={handbackNote}
							placeholder="Optional handback note..."
							class="rounded border border-zinc-700 bg-zinc-950 px-2 py-1 text-xs text-zinc-200 w-56"
						/>
					{/if}
				</div>

				{#if latestAttempt}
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
				{/if}

				<div class="max-h-96 overflow-y-auto space-y-1.5 font-mono text-[11px]">
					{#if events.length === 0}
						<div class="text-zinc-500 py-6 text-center">
							No events recorded yet for this run.
						</div>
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
