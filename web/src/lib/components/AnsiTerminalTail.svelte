<script lang="ts">
	import { parseAnsiSpans, stripAnsi } from '$lib/ansi';
	import { factoryApi } from '$lib/api';
	import type { StageAttempt, StageTerminalResponse } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';
	import { formatFriendlyStageName } from '$lib/task-display';

	interface Props {
		attempt: StageAttempt | null;
		fillHeight?: boolean;
	}
	let { attempt, fillHeight = false }: Props = $props();

	const attemptId = $derived(attempt?.id ?? null);
	const isLiveCandidate = $derived(
		Boolean(
			attempt &&
				attempt.mux_handle !== null &&
				attempt.verdict === null &&
				(attempt.status === 'running' ||
					attempt.status === 'waiting_for_human' ||
					attempt.status === 'paused_for_takeover')
		)
	);

	let termResp = $state<StageTerminalResponse | null>(null);
	let loading = $state(false);
	let errorMsg = $state<string | null>(null);
	let autoTail = $state(true);
	let copiedState = $state<'plain' | 'ansi' | null>(null);
	let composerMode = $state<'steer' | 'raw'>('steer');
	let inputText = $state('');
	let sending = $state(false);
	let handbackBusy = $state(false);
	let sendFeedback = $state<string | null>(null);
	let preEl: HTMLPreElement | undefined = $state();
	let scrolledUp = $state(false);

	function handlePreScroll() {
		if (!preEl) return;
		const distanceFromBottom = preEl.scrollHeight - preEl.scrollTop - preEl.clientHeight;
		const isAwayFromBottom = distanceFromBottom > 32;
		scrolledUp = isAwayFromBottom;
		if (isAwayFromBottom && autoTail) {
			autoTail = false;
		}
	}

	function jumpToBottom() {
		if (!preEl) return;
		preEl.scrollTop = preEl.scrollHeight;
		scrolledUp = false;
		if (isLiveCandidate) {
			autoTail = true;
		}
	}
	let reqSeq = 0;

	const matchedResp = $derived(
		termResp && termResp.attempt_id === attemptId ? termResp : null
	);
	const spans = $derived(parseAnsiSpans(matchedResp?.ansi ?? ''));

	async function loadTerminal(targetId: string, silent = false) {
		// P2 #12: Never issue daemon requests in Static Demo Mode.
		if (missionStore.staticMode) {
			termResp = {
				attempt_id: targetId,
				live: false,
				ansi: `\x1b[36m[demo]\x1b[0m Stage \`${attempt?.stage_id ?? 'stage'}\` — Static Demo terminal preview.\n`,
				captured_at_ms: Date.now(),
				takeover_active: attempt?.status === 'paused_for_takeover',
				harness_kind: 'pi'
			};
			errorMsg = null;
			return;
		}
		if (activeInFlight && activeInFlight.id === targetId) {
			return activeInFlight.promise;
		}
		const mySeq = ++reqSeq;
		if (!silent) loading = true;
		errorMsg = null;
		const promise = (async () => {
			try {
				const res = await factoryApi.getStageTerminal(targetId);
				if (mySeq !== reqSeq || attemptId !== targetId) return;
				termResp = res;
				if (autoTail) {
					queueMicrotask(() => {
						if (preEl) preEl.scrollTop = preEl.scrollHeight;
					});
				}
			} catch (err) {
				if (mySeq !== reqSeq || attemptId !== targetId) return;
				errorMsg = err instanceof Error ? err.message : String(err);
			} finally {
				if (mySeq === reqSeq) {
					loading = false;
					if (activeInFlight?.id === targetId) activeInFlight = null;
				}
			}
		})();
		activeInFlight = { id: targetId, promise };
		return promise;
	}

	let activeInFlight: { id: string; promise: Promise<void> } | null = null;

	// Depend ONLY on stable `attemptId` so SSE snapshot updates NEVER erase operator drafts (P1 #7)!
	$effect(() => {
		const _id = attemptId;
		termResp = null;
		errorMsg = null;
		sendFeedback = null;
		inputText = '';
		composerMode = 'steer';
		sending = false;
		activeInFlight = null;
	});

	// Initial fetch depends ONLY on stable `attemptId` — toggling `autoTail` (e.g. when scrolling up)
	// NEVER triggers an extra immediate capture that could overwrite the scrollback being read (P2)!
	$effect(() => {
		const id = attemptId;
		if (!id) return;
		void loadTerminal(id, false);
	});

	// Separate single-flight sequential polling loop: runs strictly while `shouldPoll` is true,
	// waiting for any in-flight initial capture before scheduling the next 2s timer!
	$effect(() => {
		const id = attemptId;
		const shouldPoll = isLiveCandidate && autoTail && !missionStore.staticMode;
		if (!id || !shouldPoll) return;
		let cancelled = false;
		let timer: ReturnType<typeof setTimeout> | null = null;
		const scheduleNext = async () => {
			if (activeInFlight && activeInFlight.id === id) {
				await activeInFlight.promise;
			}
			if (cancelled) return;
			timer = setTimeout(async () => {
				if (cancelled) return;
				await loadTerminal(id, true);
				if (!cancelled) {
					void scheduleNext();
				}
			}, 2000);
		};
		void scheduleNext();
		return () => {
			cancelled = true;
			if (timer) clearTimeout(timer);
		};
	});

	async function copyTerminal(mode: 'plain' | 'ansi') {
		if (!matchedResp?.ansi) return;
		const text = mode === 'ansi' ? matchedResp.ansi : stripAnsi(matchedResp.ansi);
		try {
			await navigator.clipboard.writeText(text);
			copiedState = mode;
			setTimeout(() => {
				if (copiedState === mode) copiedState = null;
			}, 1800);
		} catch {
			// Clipboard API unavailable in non-secure context.
		}
	}

	async function handleSendComposer(ev: SubmitEvent) {
		ev.preventDefault();
		const targetId = attemptId;
		if (!targetId || !matchedResp?.live || !inputText.trim() || sending) return;
		const submittedText = inputText;
		sending = true;
		sendFeedback = null;
		try {
			if (composerMode === 'steer') {
				const ok = await missionStore.steerStage(targetId, 'steer', submittedText.trim());
				if (attemptId === targetId && ok) {
					if (inputText === submittedText) inputText = '';
					sendFeedback = 'Steering queued via inbox.jsonl (no takeover triggered).';
				}
			} else {
				const res = await factoryApi.sendStageInput(targetId, {
					text: submittedText.trim(),
					submit: true
				});
				if (attemptId === targetId) {
					if (inputText === submittedText) inputText = '';
					sendFeedback = res.takeover_notice ?? 'Raw input sent to terminal pane.';
					void loadTerminal(targetId, true);
				}
			}
		} catch (err) {
			if (attemptId === targetId) {
				sendFeedback = err instanceof Error ? err.message : String(err);
			}
		} finally {
			// Always reset sending flag cleanly even if attempt switched mid-flight (P1 #6).
			sending = false;
		}
	}

	async function sendRawKey(key: string) {
		const targetId = attemptId;
		if (!targetId || !matchedResp?.live || sending) return;
		sending = true;
		sendFeedback = null;
		try {
			const res = await factoryApi.sendStageInput(targetId, { text: '', submit: false, key });
			if (attemptId === targetId) {
				sendFeedback = res.takeover_notice ?? `Sent key ${key}.`;
				void loadTerminal(targetId, true);
			}
		} catch (err) {
			if (attemptId === targetId) {
				sendFeedback = err instanceof Error ? err.message : String(err);
			}
		} finally {
			sending = false;
		}
	}

	async function handleSelectedHandback() {
		const targetId = attemptId;
		if (!targetId || handbackBusy) return;
		handbackBusy = true;
		try {
			await missionStore.handbackStage(targetId);
		} finally {
			handbackBusy = false;
		}
	}
</script>

<div
	class="rounded-xl border border-ctp-surface0 bg-ctp-mantle flex flex-col overflow-hidden {fillHeight
		? 'h-full min-h-0 flex-1'
		: 'min-h-[420px] max-h-[680px]'}"
>
	<!-- Header -->
	<div class="shrink-0 border-b border-ctp-surface0 p-3 flex flex-wrap items-center justify-between gap-2">
		<div class="flex items-center gap-2">
			<h3 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
				Terminal Output
			</h3>
			{#if matchedResp?.live}
				<span class="inline-flex items-center gap-1 rounded-full bg-ctp-green/18 border border-ctp-green/45 px-2 py-0.2 text-[10px] font-semibold text-ctp-status-green">
					● Live
				</span>
			{:else if matchedResp?.ansi}
				<span class="rounded-full bg-ctp-surface0 border border-ctp-surface1 px-2 py-0.2 text-[10px] text-ctp-subtext0">
					Archived
				</span>
			{/if}
		</div>

		<div class="flex flex-wrap items-center gap-1.5 text-[11px]">
			{#if isLiveCandidate}
				<label class="flex items-center gap-1 text-ctp-subtext0 cursor-pointer mr-1">
					<input type="checkbox" bind:checked={autoTail} class="accent-ctp-lavender" />
					Auto-tail
				</label>
			{/if}
			<button
				type="button"
				disabled={!matchedResp?.ansi}
				onclick={() => void copyTerminal('plain')}
				class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-ctp-subtext1 cursor-pointer disabled:opacity-45"
			>
				{copiedState === 'plain' ? 'Copied!' : 'Copy plain'}
			</button>
			<button
				type="button"
				disabled={!matchedResp?.ansi}
				onclick={() => void copyTerminal('ansi')}
				class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-ctp-subtext1 cursor-pointer disabled:opacity-45"
				title="Copy raw terminal text including ANSI color escape codes"
			>
				{copiedState === 'ansi' ? 'Copied ANSI!' : 'Copy ANSI'}
			</button>
			<button
				type="button"
				disabled={!attemptId || loading}
				onclick={() => attemptId && void loadTerminal(attemptId, false)}
				class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-ctp-subtext1 cursor-pointer disabled:opacity-45"
			>
				{loading ? '…' : 'Refresh'}
			</button>
		</div>
	</div>

	<!-- Explicit Selected-Attempt Human Takeover Handback Bar (P1 #8) -->
	{#if attempt && attempt.status === 'paused_for_takeover'}
		<div class="shrink-0 border-b border-ctp-mauve/45 bg-ctp-mauve/12 px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-xs">
			<span class="text-ctp-mauve font-medium">
				Human Takeover active on {formatFriendlyStageName(attempt.stage_id, attempt.stage_label)} #{attempt.attempt_no}
			</span>
			<button
				type="button"
				disabled={handbackBusy || !missionStore.canMutate}
				onclick={() => void handleSelectedHandback()}
				class="rounded bg-ctp-mauve px-2.5 py-1 text-[11px] font-semibold text-ctp-crust cursor-pointer disabled:opacity-45"
			>
				{handbackBusy ? 'Handing back…' : 'Hand Back This Stage'}
			</button>
		</div>
	{/if}

	<!-- Colored ANSI Scrollback Area (fixed dark Macchiato Crust `#181926` canvas + WCAG AA >= 4.5:1 ANSI colors, zero @html XSS!) -->
	<div class="relative min-h-0 flex-1 flex flex-col">
		<pre
			bind:this={preEl}
			onscroll={handlePreScroll}
			aria-label="Scrollable terminal output"
			class="min-h-0 flex-1 overflow-y-auto overflow-x-auto bg-[#181926] p-3 font-mono text-[12px] leading-relaxed text-[#cad3f5] whitespace-pre-wrap break-words"
		>{#if !attempt}<span class="text-[#a5adcb] italic">Select a stage attempt to inspect terminal output.</span>{:else if errorMsg}<span class="text-[#ed8796]">Failed to capture terminal output: {errorMsg}</span>{:else if spans.length === 0}<span class="text-[#a5adcb] italic">{loading ? 'Capturing terminal…' : 'No terminal output captured yet.'}</span>{:else}{#each spans as sp}<span
					class="{sp.bold ? 'font-bold' : ''} {sp.italic ? 'italic' : ''} {sp.underline ? 'underline' : ''}"
					style="{sp.fgStyle ? `color:${sp.fgStyle};` : ''}{sp.bgStyle ? `background-color:${sp.bgStyle};` : ''}"
				>{sp.text}</span>{/each}{/if}</pre>

		{#if scrolledUp && spans.length > 0}
			<button
				type="button"
				onclick={jumpToBottom}
				class="absolute bottom-3 right-4 rounded-full border border-ctp-lavender/60 bg-ctp-mantle/95 hover:bg-ctp-surface0 px-3 py-1 text-[11px] font-medium text-ctp-lavender shadow-lg cursor-pointer"
			>
				↓ Jump to bottom
			</button>
		{/if}
	</div>

	<!-- Dual-Mode Live Terminal Composer (`fb-5451490a`: Steer vs Send raw input) -->
	{#if isLiveCandidate && matchedResp?.live && !missionStore.staticMode}
		<form onsubmit={handleSendComposer} class="shrink-0 border-t border-ctp-surface0 bg-ctp-mantle p-2.5 space-y-2 text-xs">
			<div class="flex flex-wrap items-center justify-between gap-2">
				<div class="inline-flex rounded-md border border-ctp-surface1 bg-ctp-base p-0.5 text-[11px]">
					<button
						type="button"
						aria-pressed={composerMode === 'steer'}
						onclick={() => (composerMode = 'steer')}
						class="rounded px-2.5 py-0.5 font-medium transition cursor-pointer {composerMode === 'steer'
							? 'bg-ctp-lavender/20 text-ctp-lavender'
							: 'text-ctp-subtext0 hover:text-ctp-text'}"
					>
						Steer (Safe)
					</button>
					<button
						type="button"
						aria-pressed={composerMode === 'raw'}
						onclick={() => (composerMode = 'raw')}
						class="rounded px-2.5 py-0.5 font-medium transition cursor-pointer {composerMode === 'raw'
							? 'bg-ctp-mauve/20 text-ctp-mauve'
							: 'text-ctp-subtext0 hover:text-ctp-text'}"
					>
						Send raw input
					</button>
				</div>

				{#if composerMode === 'raw'}
					<div class="flex items-center gap-1 text-[10px]">
						{#each ['Enter', 'Escape', 'Ctrl+C'] as k (k)}
							<button
								type="button"
								disabled={sending || !missionStore.canMutate}
								onclick={() => void sendRawKey(k)}
								class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-1.5 py-0.5 font-mono text-ctp-subtext1 cursor-pointer disabled:opacity-45"
							>
								{k}
							</button>
						{/each}
					</div>
				{/if}
			</div>

			{#if composerMode === 'raw' && matchedResp.harness_kind === 'pi'}
				<p class="text-[10.5px] text-ctp-mauve">
					Sending raw PTY input activates <strong>Human Takeover</strong> immediately before delivery (pausing auto-advance until you click Hand Back). Use <strong>Steer (Safe)</strong> to guide Pi without taking over.
				</p>
			{/if}

			<div class="flex gap-1.5">
				<input
					type="text"
					aria-label={composerMode === 'steer' ? 'Steer agent' : 'Send raw terminal input'}
					bind:value={inputText}
					placeholder={composerMode === 'steer'
						? 'Steer agent via inbox.jsonl without triggering takeover…'
						: 'Type raw text to send directly to terminal PTY (Enter submits)…'}
					class="flex-1 rounded-md border border-ctp-surface1 bg-ctp-base px-2.5 py-1.5 text-ctp-text placeholder:text-ctp-overlay0"
				/>
				<button
					type="submit"
					disabled={!missionStore.canMutate || !inputText.trim() || sending}
					class="rounded-md px-3 py-1.5 font-semibold cursor-pointer disabled:opacity-45 {composerMode === 'steer'
						? 'bg-ctp-action-primary text-ctp-action-primary-text hover:bg-ctp-action-primary-hover'
						: 'border border-ctp-mauve/60 bg-ctp-mauve/20 text-ctp-mauve hover:bg-ctp-mauve/30'}"
				>
					{sending ? '…' : composerMode === 'steer' ? 'Steer' : 'Send PTY'}
				</button>
			</div>

			{#if sendFeedback}
				<p class="text-[10.5px] text-ctp-subtext1">{sendFeedback}</p>
			{/if}
		</form>
	{/if}
</div>
