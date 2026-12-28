<script lang="ts">
	interface Props {
		compact?: boolean;
	}

	let { compact = false }: Props = $props();
</script>

{#if compact}
	<span
		role="status"
		title="Waiting on external PR events, but no active PR sensor plugin (pr.poll) is attached to factoryd. Start factoryd with --pr-plugin or configure one in Hub -> Plugins."
		class="inline-flex items-center gap-1 rounded border border-ctp-yellow/60 bg-ctp-yellow/15 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-ctp-yellow"
	>
		<span aria-hidden="true">⚠</span>
		<span>No PR sensor</span>
	</span>
{:else}
	<div
		role="alert"
		class="rounded-lg border border-ctp-yellow/55 bg-ctp-yellow/10 px-3.5 py-2.5 text-xs text-ctp-text flex flex-wrap items-start justify-between gap-2.5"
	>
		<div class="space-y-1 min-w-0 flex-1">
			<div class="flex items-center gap-1.5 font-semibold text-ctp-yellow">
				<span aria-hidden="true">⚠</span>
				<span>No PR Sensor Plugin Attached — External Wait Will Not Auto-Advance</span>
			</div>
			<p class="text-[11px] text-ctp-subtext1 leading-relaxed">
				This run is waiting for an external PR event (<code class="font-mono text-ctp-text">waiting_for_external</code>),
				but <code class="font-mono text-ctp-text">factoryd</code> currently has no active
				<code class="font-mono text-ctp-text">pr.poll</code> sensor plugin. Start the daemon with
				<code class="font-mono text-ctp-text">--pr-plugin</code> (or <code class="font-mono text-ctp-text">FACTORY_PR_PLUGIN_CMD</code>)
				so PR reviews, CI checks, and merges are detected automatically.
			</p>
		</div>
		<a
			href="/hub"
			class="shrink-0 rounded-md border border-ctp-yellow/55 bg-ctp-yellow/15 hover:bg-ctp-yellow/25 px-2.5 py-1 font-mono text-[10.5px] font-semibold text-ctp-yellow transition"
		>
			Inspect Plugins →
		</a>
	</div>
{/if}
