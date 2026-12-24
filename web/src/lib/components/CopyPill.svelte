<script lang="ts">
	interface Props {
		label: string;
		value: string;
		displayValue?: string;
		title?: string;
		compact?: boolean;
	}
	let { label, value, displayValue, title, compact = false }: Props = $props();

	let copyStatus = $state<'idle' | 'copied' | 'failed'>('idle');
	let timer: ReturnType<typeof setTimeout> | null = null;

	function clearTimer() {
		if (timer) {
			clearTimeout(timer);
			timer = null;
		}
	}

	// Reset copy feedback whenever `value` changes (e.g. switching runs in the drawer)
	// and clean up any pending timeout on unmount (Track 1B PR 2 P2).
	$effect(() => {
		const _currentVal = value;
		void _currentVal;
		copyStatus = 'idle';
		clearTimer();
		return () => {
			clearTimer();
		};
	});

	async function copyValue(ev: MouseEvent) {
		ev.stopPropagation();
		const targetValue = value;
		try {
			if (!navigator.clipboard?.writeText) {
				throw new Error('Clipboard API unavailable');
			}
			await navigator.clipboard.writeText(targetValue);
			if (value !== targetValue) return;
			copyStatus = 'copied';
		} catch {
			if (value !== targetValue) return;
			copyStatus = 'failed';
		}
		clearTimer();
		timer = setTimeout(() => {
			copyStatus = 'idle';
			timer = null;
		}, 1600);
	}
</script>

<button
	type="button"
	onclick={copyValue}
	title={title ?? `Copy ${label}: ${value}`}
	aria-label={`Copy ${label} ${value}`}
	class="inline-flex items-center gap-1 rounded border font-mono transition cursor-pointer max-w-full {compact
		? 'px-1.5 py-0.5 text-[10px]'
		: 'px-2 py-0.5 text-[11px]'} {copyStatus === 'copied'
		? 'border-ctp-green/50 bg-ctp-green/15 text-ctp-status-green'
		: copyStatus === 'failed'
			? 'border-ctp-red/50 bg-ctp-red/15 text-ctp-status-red'
			: 'border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 text-ctp-subtext1 hover:text-ctp-text'}"
>
	<span class="shrink-0 text-ctp-overlay1">{label}:</span>
	<span class="truncate max-w-[180px]">
		{#if copyStatus === 'copied'}
			Copied!
		{:else if copyStatus === 'failed'}
			Copy failed
		{:else}
			{displayValue ?? value}
		{/if}
	</span>
	<span class="shrink-0 text-[9px] opacity-75" aria-hidden="true">
		{copyStatus === 'copied' ? '✓' : copyStatus === 'failed' ? '!' : '⧉'}
	</span>
	<span class="sr-only" role="status" aria-live="polite">
		{#if copyStatus === 'copied'}
			Copied {label} to clipboard
		{:else if copyStatus === 'failed'}
			Failed to copy {label} to clipboard
		{/if}
	</span>
</button>
