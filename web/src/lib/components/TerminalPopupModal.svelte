<script lang="ts">
	import type { StageAttempt } from '$lib/generated';
	import { formatFriendlyStageName } from '$lib/task-display';
	import AnsiTerminalTail from './AnsiTerminalTail.svelte';

	interface Props {
		open: boolean;
		attempt: StageAttempt | null;
		onClose: () => void;
	}

	let { open, attempt, onClose }: Props = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();

	$effect(() => {
		const el = dialogEl;
		if (!el) return;
		if (open && attempt && !el.open) {
			el.showModal();
		} else if ((!open || !attempt) && el.open) {
			el.close();
		}
	});

	function handleCancel(ev: Event) {
		ev.preventDefault();
		onClose();
	}

	function handleBackdropClick(ev: MouseEvent) {
		if (ev.target === dialogEl) {
			onClose();
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	oncancel={handleCancel}
	onclick={handleBackdropClick}
	aria-label="Stage terminal output"
	class="m-auto w-[min(96vw,1120px)] h-[86vh] max-h-[86vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-ctp-crust/75 backdrop:backdrop-blur-[1px] open:flex open:flex-col overflow-hidden"
>
	<header class="shrink-0 flex items-center justify-between gap-3 border-b border-ctp-surface0 px-4 py-3">
		<div class="min-w-0">
			<h2 class="text-sm font-semibold text-ctp-text truncate">
				Terminal Output
				{#if attempt}
					<span class="font-normal text-ctp-subtext0">
						— {formatFriendlyStageName(attempt.stage_id, attempt.stage_label)} #{attempt.attempt_no}
					</span>
				{/if}
			</h2>
			<p class="text-[11px] text-ctp-subtext0">
				Scroll freely through output (auto-tail pauses when scrolled up). Polling runs only while this popup is open.
			</p>
		</div>
		<button
			type="button"
			onclick={onClose}
			aria-label="Close terminal popup"
			class="shrink-0 rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-xs text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
		>
			✕
		</button>
	</header>

	<div class="min-h-0 flex-1 flex flex-col overflow-hidden p-4">
		<!-- Mount AnsiTerminalTail ONLY while popup is open so zero terminal polling runs in background! -->
		{#if open && attempt}
			<AnsiTerminalTail {attempt} fillHeight />
		{/if}
	</div>
</dialog>
