<script lang="ts">
	import type { WorkflowParamValue, WorkflowSpecV2 } from '$lib/generated';

	interface Props {
		workflow: WorkflowSpecV2;
		values: Record<string, WorkflowParamValue>;
		activePresetId?: string | null;
		skippedStageIds?: string[];
		disabled?: boolean;
		onSelectPreset?: (presetId: string) => void;
		onChangeParam: (key: string, value: WorkflowParamValue) => void;
	}
	let {
		workflow,
		values,
		activePresetId = null,
		skippedStageIds = [],
		disabled = false,
		onSelectPreset,
		onChangeParam
	}: Props = $props();

	const paramEntries = $derived(
		Object.entries(workflow.parameters ?? {}).filter(
			(e): e is [string, NonNullable<(typeof e)[1]>] => Boolean(e[1])
		)
	);
	const presetEntries = $derived(
		Object.entries(workflow.presets ?? {}).filter(
			(e): e is [string, NonNullable<(typeof e)[1]>] => Boolean(e[1])
		)
	);
</script>

{#if paramEntries.length > 0}
	<div class="rounded-lg border border-ctp-surface1 bg-ctp-base/75 p-3 space-y-2.5 text-xs">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<span class="text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0">
				Workflow Parameters &amp; Presets
			</span>
			{#if skippedStageIds.length > 0}
				<span class="rounded border border-ctp-sky/40 bg-ctp-sky/12 px-1.5 py-0.2 font-mono text-[10px] text-ctp-sky">
					skips: {skippedStageIds.join(', ')}
				</span>
			{/if}
		</div>

		{#if presetEntries.length > 0 && onSelectPreset}
			<div class="flex flex-wrap items-center gap-1.5" role="group" aria-label="Workflow presets">
				{#each presetEntries as [pid, preset] (pid)}
					{@const active = activePresetId === pid}
					<button
						type="button"
						{disabled}
						aria-pressed={active}
						title={preset.description ?? preset.label}
						onclick={() => onSelectPreset(pid)}
						class="rounded-md border px-2 py-1 text-[11px] transition cursor-pointer disabled:opacity-45 {active
							? 'border-ctp-lavender bg-ctp-lavender/18 text-ctp-lavender font-semibold'
							: 'border-ctp-surface1 bg-ctp-mantle text-ctp-subtext1 hover:text-ctp-text hover:bg-ctp-surface0'}"
					>
						{preset.label}
					</button>
				{/each}
			</div>
		{/if}

		<div class="grid sm:grid-cols-2 gap-2.5">
			{#each paramEntries as [key, spec] (key)}
				{@const cur = values[key] ?? spec.default}
				{#if spec.type === 'bool'}
					<label class="flex items-start gap-2 rounded border border-ctp-surface0 bg-ctp-mantle px-2.5 py-2 cursor-pointer">
						<input
							type="checkbox"
							{disabled}
							checked={Boolean(cur)}
							onchange={(ev) =>
								onChangeParam(key, (ev.currentTarget as HTMLInputElement).checked)}
							class="mt-0.5 accent-ctp-lavender"
						/>
						<span class="min-w-0">
							<span class="block font-medium text-ctp-text leading-snug">{spec.label}</span>
							{#if spec.description}
								<span class="block text-[10px] text-ctp-overlay1 mt-0.5">{spec.description}</span>
							{/if}
						</span>
					</label>
				{:else if spec.type === 'enum'}
					<label class="space-y-1 block">
						<span class="text-[11px] text-ctp-subtext1 font-medium">{spec.label}</span>
						<select
							{disabled}
							value={String(cur)}
							onchange={(ev) =>
								onChangeParam(key, (ev.currentTarget as HTMLSelectElement).value)}
							class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1.5 font-mono text-[11px] text-ctp-text"
						>
							{#each spec.options as opt (opt)}
								<option value={opt}>{opt}</option>
							{/each}
						</select>
						{#if spec.description}
							<span class="block text-[10px] text-ctp-overlay1">{spec.description}</span>
						{/if}
					</label>
				{:else if spec.type === 'int'}
					<label class="space-y-1 block">
						<span class="text-[11px] text-ctp-subtext1 font-medium">{spec.label}</span>
						<input
							type="number"
							{disabled}
							value={Number(cur)}
							onchange={(ev) => {
								const n = Number.parseInt((ev.currentTarget as HTMLInputElement).value, 10);
								if (Number.isFinite(n)) onChangeParam(key, n);
							}}
							class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1.5 font-mono text-[11px] text-ctp-text"
						/>
					</label>
				{:else}
					<label class="space-y-1 block">
						<span class="text-[11px] text-ctp-subtext1 font-medium">{spec.label}</span>
						<input
							type="text"
							{disabled}
							value={String(cur)}
							oninput={(ev) =>
								onChangeParam(key, (ev.currentTarget as HTMLInputElement).value)}
							class="w-full rounded border border-ctp-surface1 bg-ctp-mantle px-2 py-1.5 text-[11px] text-ctp-text"
						/>
					</label>
				{/if}
			{/each}
		</div>
	</div>
{/if}
