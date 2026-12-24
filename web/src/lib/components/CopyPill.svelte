<script lang="ts">
	interface Props {
		label: string;
		value: string;
		displayValue?: string;
		title?: string;
		compact?: boolean;
	}
	let { label, value, displayValue, title, compact = false }: Props = $props();

	let copied = $state(false);
	let timer: ReturnType<typeof setTimeout> | null = null;

	async function copyValue(ev: MouseEvent) {
		ev.stopPropagation();
		try {
			await navigator.clipboard.writeText(value);
			copied = true;
			if (timer) clearTimeout(timer);
			timer = setTimeout(() => {
				copied = false;
			}, 1500);
		} catch {
			// clipboard unavailable
		}
	}
</script>

<button
	type="button"
	onclick={copyValue}
	title={title ?? `Copy ${label}: ${value}`}
	aria-label={`Copy ${label} ${value}`}
	class="inline-flex items-center gap-1 rounded border font-mono transition cursor-pointer max-w-full {compact
		? 'px-1.5 py-0.5 text-[10px]'
		: 'px-2 py-0.5 text-[11px]'} {copied
		? 'border-ctp-green/50 bg-ctp-green/15 text-ctp-status-green'
		: 'border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 text-ctp-subtext1 hover:text-ctp-text'}"
>
	<span class="shrink-0 text-ctp-overlay1">{label}:</span>
	<span class="truncate max-w-[180px]">{copied ? 'Copied!' : (displayValue ?? value)}</span>
	<span class="shrink-0 text-[9px] opacity-75" aria-hidden="true">{copied ? '✓' : '⧉'}</span>
</button>
