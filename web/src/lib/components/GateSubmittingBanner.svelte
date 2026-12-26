<script lang="ts">
	interface Props {
		label: string;
		status: 'submitting' | 'advancing';
		startedAtMs: number;
	}

	let { label, status, startedAtMs }: Props = $props();

	let nowMs = $state(Date.now());

	$effect(() => {
		const timer = setInterval(() => {
			nowMs = Date.now();
		}, 500);
		return () => clearInterval(timer);
	});

	const elapsedSec = $derived(Math.max(0, Math.floor((nowMs - startedAtMs) / 1000)));
	const slowHint = $derived(elapsedSec >= 8);
</script>

<div
	role="status"
	aria-live="polite"
	class="rounded-lg border px-3 py-2 text-xs space-y-1 {slowHint
		? 'border-ctp-yellow/55 bg-ctp-yellow/12 text-ctp-status-yellow'
		: 'border-ctp-green/50 bg-ctp-green/12 text-ctp-status-green'}"
>
	<div class="flex items-center justify-between gap-2">
		<span class="inline-flex items-center gap-1.5 font-semibold">
			<span class="inline-block h-2 w-2 rounded-full bg-current animate-pulse"></span>
			{status === 'submitting'
				? `Submitting ${label}…`
				: `✓ ${label} submitted — advancing pipeline…`}
		</span>
		<span class="font-mono text-[10.5px] opacity-80">{elapsedSec}s</span>
	</div>
	{#if slowHint}
		<p class="text-[11px] opacity-90">
			Still advancing the next stage in the background (worktree or harness launch can take a few seconds).
		</p>
	{/if}
</div>
