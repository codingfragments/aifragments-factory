<script lang="ts">
	import { parseAnsiSpans, stripAnsi } from '$lib/ansi';
	import { factoryApi } from '$lib/api';
	import type { StageAttempt, StageTerminalResponse } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';

	interface Props {
		attempt: StageAttempt | null;
	}
	let { attempt }: Props = $props();

	let termResp = $state<StageTerminalResponse | null>(null);
	let loading = $state(false);
	let errorMsg = $state<string | null>(null);
	let autoTail = $state(true);
	let copiedState = $state<'plain' | 'ansi' | null>(null);
	let composerMode = $state<'steer' | 'raw'>('steer');
	let inputText = $state('');
	let sending = $state(false);
	let sendFeedback = $state<string | null>(null);
	let preEl: HTMLPreElement | undefined = $state();
	let reqSeq = 0;

	const isLiveAttempt = $derived(
		Boolean(
			attempt &&
				attempt.mux_handle !== null &&
				(attempt.status === 'running' ||
					attempt.status === 'waiting_for_human' ||
					attempt.status === 'paused_for_takeover')
		)
	);

	const spans = $derived(parseAnsiSpans(termResp?.ansi ?? ''));

	async function loadTerminal(targetId: string, silent = false) {
		const mySeq = ++reqSeq;
		if (!silent) loading = true;
		errorMsg = null;
		try {
			const res = await factoryApi.getStageTerminal(targetId);
			if (mySeq !== reqSeq || attempt?.id !== targetId) return;
			termResp = res;
			if (autoTail) {
				queueMicrotask(() => {
					if (preEl) preEl.scrollTop = preEl.scrollHeight;
				});
			}
		} catch (err) {
			if (mySeq !== reqSeq || attempt?.id !== targetId) return;
			errorMsg = err instanceof Error ? err.message : String(err);
		} finally {
			if (mySeq === reqSeq) loading = false;
		}
	}

	$effect(() => {
		const id = attempt?.id ?? null;
		sendFeedback = null;
		inputText = '';
		if (!id) {
			termResp = null;
			errorMsg = null;
			return;
		}
		void loadTerminal(id, false);
	});

	$effect(() => {
		const id = attempt?.id ?? null;
		if (!id || !isLiveAttempt || !autoTail || missionStore.staticMode) return;
		const timer = setInterval(() => {
			void loadTerminal(id, true);
		}, 2000);
		return () => clearInterval(timer);
	});

	async function copyTerminal(mode: 'plain' | 'ansi') {
		if (!termResp?.ansi) return;
		const text = mode === 'ansi' ? termResp.ansi : stripAnsi(termResp.ansi);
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
		if (!attempt || !inputText.trim() || sending) return;
		const targetId = attempt.id;
		const text = inputText;
		sending = true;
		sendFeedback = null;
		try {
			if (composerMode === 'steer') {
				const ok = await missionStore.steerStage(targetId, 'steer', text.trim());
				if (attempt?.id === targetId && ok) {
					if (inputText === text) inputText = '';
					sendFeedback = 'Steering queued via inbox.jsonl (no takeover triggered).';
				}
			} else {
				const res = await factoryApi.sendStageInput(targetId, {
					text: text.trim(),
					submit: true
				});
				if (attempt?.id === targetId) {
					if (inputText === text) inputText = '';
					sendFeedback = res.takeover_notice ?? 'Raw input sent to terminal pane.';
					void loadTerminal(targetId, true);
				}
			}
		} catch (err) {
			if (attempt?.id === targetId) {
				sendFeedback = err instanceof Error ? err.message : String(err);
			}
		} finally {
			if (attempt?.id === targetId) sending = false;
		}
	}

	async function sendRawKey(key: string) {
		if (!attempt || sending) return;
		const targetId = attempt.id;
		sending = true;
		sendFeedback = null;
		try {
			const res = await factoryApi.sendStageInput(targetId, { text: '', submit: false, key });
			if (attempt?.id === targetId) {
				sendFeedback = res.takeover_notice ?? `Sent key ${key}.`;
				void loadTerminal(targetId, true);
			}
		} catch (err) {
			if (attempt?.id === targetId) {
				sendFeedback = err instanceof Error ? err.message : String(err);
			}
		} finally {
			if (attempt?.id === targetId) sending = false;
		}
	}
</script>

<div class="rounded-xl border border-ctp-surface0 bg-ctp-mantle flex flex-col min-h-[420px] max-h-[680px]">
	<!-- Header -->
	<div class="shrink-0 border-b border-ctp-surface0 p-3 flex flex-wrap items-center justify-between gap-2">
		<div class="flex items-center gap-2">
			<h3 class="text-xs font-semibold uppercase tracking-wider text-ctp-text">
				Terminal Output
			</h3>
			{#if termResp?.live}
				<span class="inline-flex items-center gap-1 rounded-full bg-ctp-green/18 border border-ctp-green/45 px-2 py-0.2 text-[10px] font-semibold text-ctp-status-green">
					● Live
				</span>
			{:else if termResp?.ansi}
				<span class="rounded-full bg-ctp-surface0 border border-ctp-surface1 px-2 py-0.2 text-[10px] text-ctp-subtext0">
					Archived
				</span>
			{/if}
		</div>

		<div class="flex flex-wrap items-center gap-1.5 text-[11px]">
			{#if isLiveAttempt}
				<label class="flex items-center gap-1 text-ctp-subtext0 cursor-pointer mr-1">
					<input type="checkbox" bind:checked={autoTail} class="accent-ctp-lavender" />
					Auto-tail
				</label>
			{/if}
			<button
				type="button"
				disabled={!termResp?.ansi}
				onclick={() => void copyTerminal('plain')}
				class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-ctp-subtext1 cursor-pointer disabled:opacity-45"
			>
				{copiedState === 'plain' ? 'Copied!' : 'Copy plain'}
			</button>
			<button
				type="button"
				disabled={!termResp?.ansi}
				onclick={() => void copyTerminal('ansi')}
				class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-ctp-subtext1 cursor-pointer disabled:opacity-45"
				title="Copy raw terminal text including ANSI color escape codes"
			>
				{copiedState === 'ansi' ? 'Copied ANSI!' : 'Copy ANSI'}
			</button>
			<button
				type="button"
				disabled={!attempt || loading}
				onclick={() => attempt && void loadTerminal(attempt.id, false)}
				class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-0.5 text-ctp-subtext1 cursor-pointer disabled:opacity-45"
			>
				{loading ? '…' : 'Refresh'}
			</button>
		</div>
	</div>

	<!-- Colored ANSI Scrollback Area (strictly Svelte text nodes, zero @html XSS!) -->
	<pre
		bind:this={preEl}
		class="flex-1 overflow-auto bg-ctp-crust p-3 font-mono text-[11.5px] leading-relaxed text-ctp-text whitespace-pre-wrap break-words"
	>{#if !attempt}<span class="text-ctp-overlay1 italic">Select a stage attempt to inspect terminal output.</span>{:else if errorMsg}<span class="text-ctp-status-red">Failed to capture terminal output: {errorMsg}</span>{:else if spans.length === 0}<span class="text-ctp-overlay1 italic">{loading ? 'Capturing terminal…' : 'No terminal output captured yet.'}</span>{:else}{#each spans as sp}<span
					class="{sp.fgClass ?? ''} {sp.bold ? 'font-bold' : ''} {sp.dim ? 'opacity-65' : ''} {sp.italic ? 'italic' : ''} {sp.underline ? 'underline' : ''}"
					style="{sp.fgStyle ? `color:${sp.fgStyle};` : ''}{sp.bgStyle ? `background-color:${sp.bgStyle};` : ''}"
				>{sp.text}</span>{/each}{/if}</pre>

	<!-- Dual-Mode Live Terminal Composer (`fb-5451490a`: Steer vs Send raw input) -->
	{#if isLiveAttempt && termResp?.live && !missionStore.staticMode}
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

			{#if composerMode === 'raw' && termResp.harness_kind === 'pi'}
				<p class="text-[10.5px] text-ctp-mauve">
					Heads up: sending raw PTY input to a live Pi pane triggers <strong>Human Takeover</strong> (pausing auto-advance until you click Hand Back). Use <strong>Steer (Safe)</strong> to guide Pi without taking over.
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
