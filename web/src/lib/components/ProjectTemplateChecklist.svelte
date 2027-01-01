<script lang="ts">
	import type { MemoryDoc } from '$lib/generated';
	import { templatePacks } from '$lib/memory-templates';

	let { docs, selected, onchange }: {
		docs: MemoryDoc[];
		selected: string[];
		onchange: (next: string[]) => void;
	} = $props();
	const packs = $derived(templatePacks(docs));
	const choices = $derived([...new Set([...packs.keys(), ...selected])].sort());
</script>

<fieldset class="space-y-2 text-xs" data-testid="project-memory-templates">
	<legend class="font-medium text-ctp-text">Project Memory Templates (optional)</legend>
	<p class="text-[11px] text-ctp-subtext0">
		Subscribe to shared notes and skills. Updates apply on future stage launches, in selection order.
	</p>
	{#each choices as slug (slug)}
		<label class="flex items-center gap-2 break-all">
			<input type="checkbox" checked={selected.includes(slug)}
				onchange={(event) => onchange(event.currentTarget.checked
					? [...selected, slug] : selected.filter((s) => s !== slug))} />
			<span class="font-mono">{slug}</span>
			{#if !packs.has(slug)}<span class="text-ctp-yellow">Missing from index</span>{/if}
		</label>
	{:else}
		<p class="text-ctp-subtext0">Create a template in Hub → Memory to subscribe here.</p>
	{/each}
</fieldset>
