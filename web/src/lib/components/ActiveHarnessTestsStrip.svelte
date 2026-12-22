<script lang="ts">
	import type { HarnessTestSession } from '$lib/generated';
	import { agentDirModeLabel, harnessKindLabel, harnessTestStatusBadge } from '$lib/harnesses';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		filterHarnessId?: string;
		filterNodeId?: string;
	}

	let { filterHarnessId, filterNodeId }: Props = $props();

	let showStopped = $state(false);
	let busyIds = $state<Record<string, boolean>>({});
	let copiedId = $state<string | null>(null);

	const matchingSessions = $derived(
		missionStore.harnessTests.filter((s) => {
			if (filterHarnessId && s.harness_id !== filterHarnessId) return false;
			if (filterNodeId && s.node_id !== filterNodeId) return false;
			return true;
		})
	);

	const activeSessions = $derived(matchingSessions.filter((s) => s.status !== 'stopped'));
	const stoppedSessions = $derived(matchingSessions.filter((s) => s.status === 'stopped'));
	const visibleSessions = $derived(showStopped ? matchingSessions : activeSessions);

	async function handleFocus(session: HarnessTestSession) {
		busyIds = { ...busyIds, [session.id]: true };
		try {
			await missionStore.focusHarnessTestRex(session.id);
		} finally {
			const next = { ...busyIds };
			delete next[session.id];
			busyIds = next;
		}
	}

	async function handleHandback(session: HarnessTestSession) {
		busyIds = { ...busyIds, [session.id]: true };
		try {
			await missionStore.handbackHarnessTest(session.id);
		} finally {
			const next = { ...busyIds };
			delete next[session.id];
			busyIds = next;
		}
	}

	async function handleStop(session: HarnessTestSession) {
		busyIds = { ...busyIds, [session.id]: true };
		try {
			await missionStore.stopHarnessTest(session.id);
		} finally {
			const next = { ...busyIds };
			delete next[session.id];
			busyIds = next;
		}
	}

	async function copyFocusCommand(session: HarnessTestSession) {
		try {
			await navigator.clipboard.writeText(session.manual_focus_command);
			copiedId = session.id;
			setTimeout(() => {
				if (copiedId === session.id) copiedId = null;
			}, 1800);
		} catch {
			// clipboard unavailable
		}
	}

	function badgeClasses(tone: 'green' | 'amber' | 'red' | 'muted'): string {
		switch (tone) {
			case 'green':
				return 'border-ctp-green/45 bg-ctp-green/15 text-ctp-status-green';
			case 'amber':
				return 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-yellow';
			case 'red':
				return 'border-ctp-red/45 bg-ctp-red/15 text-ctp-red';
			case 'muted':
				return 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0';
		}
	}
</script>

{#if matchingSessions.length > 0}
	<section class="rounded-xl border border-ctp-lavender/35 bg-ctp-mantle p-3.5 space-y-3">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<div class="flex flex-wrap items-center gap-2">
				<h2 class="text-xs font-semibold uppercase tracking-wider text-ctp-lavender">
					Harness Test Sessions ({activeSessions.length} active)
				</h2>
				<span class="text-[11px] text-ctp-overlay1">
					Ephemeral Rex sessions — isolated from Mission Board runs.
				</span>
			</div>
			<div class="flex items-center gap-2">
				{#if stoppedSessions.length > 0}
					<button
						type="button"
						onclick={() => (showStopped = !showStopped)}
						class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-[10px] text-ctp-subtext1 cursor-pointer"
					>
						{showStopped ? 'Hide stopped' : `Show stopped (${stoppedSessions.length})`}
					</button>
				{/if}
				<button
					type="button"
					disabled={missionStore.harnessTestsLoading}
					onclick={() => void missionStore.loadHarnessTests()}
					class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-[10px] text-ctp-text cursor-pointer disabled:opacity-50"
				>
					{missionStore.harnessTestsLoading ? 'Checking…' : 'Refresh status'}
				</button>
			</div>
		</div>

		{#if visibleSessions.length === 0}
			<p class="text-[11px] text-ctp-overlay1">
				No active harness tests. Toggle “Show stopped” to inspect previous sessions.
			</p>
		{:else}
			<div class="space-y-2">
				{#each visibleSessions as session (session.id)}
					{@const badge = harnessTestStatusBadge(session.status, session.exit_code)}
					{@const isBusy = busyIds[session.id] === true}
					<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2 text-xs">
						<div class="flex flex-wrap items-start justify-between gap-2">
							<div class="space-y-1 min-w-0">
								<div class="flex flex-wrap items-center gap-1.5">
									<span
										class="rounded-full border px-2 py-0.5 font-mono text-[10px] font-medium {badgeClasses(badge.tone)}"
									>
										{badge.label}
									</span>
									{#if session.takeover_active && session.status === 'running'}
										<span class="rounded-full border border-ctp-yellow/55 bg-ctp-yellow/18 px-2 py-0.5 font-mono text-[10px] font-medium text-ctp-yellow">
											Takeover Active
										</span>
									{/if}
									<span class="font-semibold text-ctp-text">{session.harness_name}</span>
									<span class="font-mono text-[10px] text-ctp-subtext0">({session.harness_id})</span>
									<span class="text-ctp-overlay0">·</span>
									<span class="text-ctp-text">{session.persona_name}</span>
									<span class="font-mono text-[10px] text-ctp-overlay1">on {session.node_id}</span>
									<span class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 font-mono text-[9px] text-ctp-subtext0">
										{session.tier === 'structured' ? 'Pi Bridge' : 'PTY Fallback'}
									</span>
								</div>

								<div class="flex flex-wrap items-center gap-x-2.5 gap-y-1 font-mono text-[10px] text-ctp-subtext0">
									<span>kind: {harnessKindLabel(session.harness_kind)}</span>
									{#if session.primary_model}
										<span>
											model: <strong class="text-ctp-text">{session.primary_model}</strong>
											{#if session.model_chain.length > 1}
												<span class="text-ctp-overlay1">
													(+{session.model_chain.length - 1} fallback)
												</span>
											{/if}
										</span>
									{/if}
									{#if session.tier === 'structured'}
										<span>dir: {agentDirModeLabel(session.agent_dir_mode)}</span>
										<span>
											mcp: {session.mcp_enabled
												? session.mcp_servers.join(', ')
												: '--no-mcp'}
										</span>
										{#if session.extensions.length > 0 || session.skills.length > 0}
											<span>
												{session.extensions.length} ext · {session.skills.length} skill
											</span>
										{/if}
									{:else}
										<span class="text-ctp-overlay1">
											direct binary PTY (no model/MCP flags injected)
										</span>
									{/if}
								</div>

								<div class="flex flex-wrap items-center gap-2 font-mono text-[10px] text-ctp-overlay1">
									<span class="truncate max-w-xl" title={session.cwd}>
										cwd: {session.cwd}
										{#if session.scratch_workspace}
											<span class="ml-1 rounded border border-ctp-surface1 bg-ctp-mantle px-1 py-0.2 text-[9px]">
												scratch
											</span>
										{/if}
									</span>
								</div>
							</div>

							<div class="flex flex-wrap items-center gap-1.5 shrink-0">
								{#if session.status !== 'stopped'}
									{#if session.mux_handle.block_id}
										<button
											type="button"
											disabled={isBusy}
											onclick={() => void handleFocus(session)}
											class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1 text-[11px] font-semibold text-ctp-action-primary-text cursor-pointer disabled:opacity-50"
										>
											Open in Rex
										</button>
									{/if}
									{#if session.takeover_active && session.status === 'running'}
										<button
											type="button"
											disabled={isBusy}
											onclick={() => void handleHandback(session)}
											class="rounded border border-ctp-yellow/55 bg-ctp-yellow/15 hover:bg-ctp-yellow/25 px-2.5 py-1 text-[11px] font-medium text-ctp-yellow cursor-pointer disabled:opacity-50"
										>
											Handback
										</button>
									{/if}
									<button
										type="button"
										onclick={() => void copyFocusCommand(session)}
										title={session.manual_focus_command}
										class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2 py-1 font-mono text-[10px] text-ctp-subtext1 cursor-pointer"
									>
										{copiedId === session.id ? 'Copied!' : 'Copy rex cmd'}
									</button>
									<button
										type="button"
										disabled={isBusy}
										onclick={() => void handleStop(session)}
										class="rounded border border-ctp-red/45 bg-ctp-red/12 hover:bg-ctp-red/22 px-2.5 py-1 text-[11px] text-ctp-red cursor-pointer disabled:opacity-50"
									>
										Stop &amp; Clean Up
									</button>
								{:else}
									<span class="font-mono text-[10px] text-ctp-overlay1">cleaned up</span>
								{/if}
							</div>
						</div>
					</div>
				{/each}
			</div>
		{/if}
	</section>
{/if}
