<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { partitionArchive } from '$lib/archive';
	import { queuedRequirements } from '$lib/intake';
	import { buildAttentionInbox, buildSidebarActiveRuns } from '$lib/attention';
	import { resolveHubTab } from '$lib/hub';
	import { countOpenActivePlanPrs } from '$lib/prs';
	import { missionStore } from '$lib/store.svelte';
	import { themeStore } from '$lib/theme.svelte';

	interface Props {
		onOpenFeedback: () => void;
	}
	let { onOpenFeedback }: Props = $props();

	const STORAGE_KEY = 'factory.sidebar.collapsed';

	let collapsed = $state(false);
	let mobileOpen = $state(false);
	let runsExpanded = $state(true);
	let hubExpanded = $state(true);
	let attentionOpen = $state(false);
	let activeRunsDialogOpen = $state(false);

	let mobileDialogEl: HTMLDialogElement | undefined = $state();
	let mobileTriggerEl: HTMLButtonElement | undefined = $state();
	let attentionDialogEl: HTMLDialogElement | undefined = $state();
	let activeRunsDialogEl: HTMLDialogElement | undefined = $state();

	const currentPath = $derived(page.url.pathname);
	const currentHubTab = $derived(
		currentPath === '/hub' ? resolveHubTab(page.url.searchParams.get('tab')) : null
	);
	const currentRunParam = $derived(
		currentPath.startsWith('/runs/') ? page.params.id ?? null : page.url.searchParams.get('run')
	);

	const attentionItems = $derived(buildAttentionInbox(missionStore.snapshot));
	const activeRuns = $derived(buildSidebarActiveRuns(missionStore.snapshot));
	const intakeCount = $derived(queuedRequirements(missionStore.snapshot).length);
	const archiveCount = $derived(partitionArchive(missionStore.snapshot).total);
	const openPrCount = $derived(countOpenActivePlanPrs(missionStore.snapshot));
	const openFeedbackCount = $derived(
		missionStore.snapshot.feedback_items.filter(
			(f) => f.status !== 'done' && f.status !== 'dismissed'
		).length
	);

	const hubLinks = $derived([
		{ id: 'projects', label: 'Projects', count: missionStore.snapshot.projects.length },
		{ id: 'personas', label: 'Personas', count: missionStore.snapshot.personas.length },
		{
			id: 'harnesses',
			label: 'Harnesses',
			count: (missionStore.snapshot.harness_profiles ?? []).length
		},
		{ id: 'workflows', label: 'Workflows', count: missionStore.workflows.length },
		{ id: 'skills', label: 'Skills & MCP', count: null },
		{ id: 'memory', label: 'Memory', count: missionStore.snapshot.memory_docs.length },
		{
			id: 'nodes',
			label: 'Nodes & Plugins',
			count: missionStore.snapshot.nodes.length + missionStore.snapshot.plugins.length
		},
		{ id: 'telemetry', label: 'Telemetry', count: null }
	]);

	onMount(() => {
		try {
			collapsed = window.localStorage.getItem(STORAGE_KEY) === '1';
		} catch {
			collapsed = false;
		}
	});

	function toggleCollapsed() {
		collapsed = !collapsed;
		try {
			window.localStorage.setItem(STORAGE_KEY, collapsed ? '1' : '0');
		} catch {
			// ignore storage errors
		}
	}

	function closeMobile(restoreFocus = false) {
		mobileOpen = false;
		if (restoreFocus) {
			queueMicrotask(() => mobileTriggerEl?.focus());
		}
	}

	// Native modal <dialog> for mobile navigation guarantees focus trap, inert background,
	// Escape handling, and zero offscreen tab stops when closed (Track 1B P1 #6)!
	$effect(() => {
		const el = mobileDialogEl;
		if (!el) return;
		if (mobileOpen && !el.open) {
			el.showModal();
		} else if (!mobileOpen && el.open) {
			el.close();
		}
	});

	$effect(() => {
		const el = attentionDialogEl;
		if (!el) return;
		if (attentionOpen && !el.open) {
			el.showModal();
		} else if (!attentionOpen && el.open) {
			el.close();
		}
	});

	$effect(() => {
		const el = activeRunsDialogEl;
		if (!el) return;
		if (activeRunsDialogOpen && !el.open) {
			el.showModal();
		} else if (!activeRunsDialogOpen && el.open) {
			el.close();
		}
	});

	function toneDotClass(tone: 'red' | 'mauve' | 'yellow' | null): string {
		if (tone === 'red') return 'bg-ctp-red';
		if (tone === 'mauve') return 'bg-ctp-mauve';
		if (tone === 'yellow') return 'bg-ctp-yellow';
		return 'bg-ctp-blue';
	}

	function toneBadgeClass(tone: 'red' | 'mauve' | 'yellow'): string {
		if (tone === 'red') return 'border-ctp-red/50 bg-ctp-red/15 text-ctp-status-red';
		if (tone === 'mauve') return 'border-ctp-mauve/50 bg-ctp-mauve/15 text-ctp-mauve';
		return 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-status-yellow';
	}
</script>

{#snippet collectionLink(href: string, label: string, icon: string, count: number, rail: boolean, mobile = false)}
	<a
		{href}
		aria-label={`${label} (${count})`}
		aria-current={currentPath === href ? 'page' : undefined}
		title={rail ? `${label} (${count})` : undefined}
		onclick={() => mobile && closeMobile()}
		class="flex items-center rounded-md border py-2 transition {rail ? 'w-full flex-col justify-center gap-0.5' : 'gap-2.5 px-2.5'} {currentPath === href
			? 'bg-ctp-lavender/18 text-ctp-lavender font-semibold border-ctp-lavender/35'
			: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border-transparent'}"
	>
		<span class="shrink-0 w-4 text-center font-mono text-sm" aria-hidden="true">{icon}</span>
		{#if !rail}<span class="truncate">{label}</span>{/if}
		<span class="rounded bg-ctp-lavender/15 px-1.5 font-mono text-[10px] text-ctp-lavender {rail ? '' : 'ml-auto'}">{count}</span>
	</a>
{/snippet}

{#snippet expandedNavTree(isMobile: boolean)}
	<nav aria-label={isMobile ? 'Mobile Factory Navigation' : 'Primary Factory Navigation'} class="flex-1 overflow-y-auto px-2 py-3 space-y-3 text-xs">
		<!-- Work and history -->
		<div class="space-y-0.5">
			<a
				href="/"
				aria-current={currentPath === '/' ? 'page' : undefined}
				onclick={() => isMobile && closeMobile()}
				class="flex items-center gap-2.5 rounded-md px-2.5 py-2 transition {currentPath === '/'
					? 'bg-ctp-lavender/18 text-ctp-lavender font-semibold border border-ctp-lavender/35'
					: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
			>
				<span class="shrink-0 w-4 text-center font-mono text-sm" aria-hidden="true">▦</span>
				<span class="truncate">Board</span>
			</a>
			{@render collectionLink('/intake', 'Intake', '⇥', intakeCount, false, isMobile)}
			<a
				href="/runs"
				aria-current={currentPath === '/runs' ? 'page' : undefined}
				onclick={() => isMobile && closeMobile()}
				class="flex items-center gap-2.5 rounded-md px-2.5 py-2 transition {currentPath === '/runs'
					? 'bg-ctp-lavender/18 text-ctp-lavender font-semibold border border-ctp-lavender/35'
					: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
			>
				<span class="shrink-0 w-4 text-center font-mono text-sm" aria-hidden="true">☰</span>
				<span class="truncate">All Runs</span>
				{#if missionStore.snapshot.runs.length > 0}
					<span class="ml-auto font-mono text-[10px] text-ctp-overlay1">
						{missionStore.snapshot.runs.length}
					</span>
				{/if}
			</a>
			<a
				href="/prs"
				aria-current={currentPath === '/prs' ? 'page' : undefined}
				onclick={() => isMobile && closeMobile()}
				class="flex items-center gap-2.5 rounded-md px-2.5 py-2 transition {currentPath === '/prs'
					? 'bg-ctp-lavender/18 text-ctp-lavender font-semibold border border-ctp-lavender/35'
					: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
			>
				<span class="shrink-0 w-4 text-center font-mono text-sm" aria-hidden="true">⑂</span>
				<span class="truncate">PRs</span>
				{#if openPrCount > 0}
					<span class="ml-auto rounded bg-ctp-blue/15 px-1.5 py-0.2 font-mono text-[10px] text-ctp-blue">
						{openPrCount}
					</span>
				{/if}
			</a>
			{@render collectionLink('/archive', 'Archive', '▤', archiveCount, false, isMobile)}
		</div>

		<!-- Level 1 + Level 2: Active Runs -->
		<div class="space-y-1">
			<button
				type="button"
				aria-expanded={runsExpanded}
				onclick={() => (runsExpanded = !runsExpanded)}
				class="w-full flex items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0 hover:bg-ctp-base hover:text-ctp-text cursor-pointer"
			>
				<span class="flex items-center gap-2">
					<span class="font-mono text-[10px]" aria-hidden="true">{runsExpanded ? '▾' : '▸'}</span>
					<span>Active Runs</span>
				</span>
				<span class="font-mono text-[10px] text-ctp-overlay1">{activeRuns.length}</span>
			</button>
			{#if runsExpanded}
				<div class="pl-2 space-y-0.5">
					{#if activeRuns.length === 0}
						<div class="px-2.5 py-1 text-[11px] italic text-ctp-overlay1">No active runs</div>
					{:else}
						{#each activeRuns.slice(0, 8) as r (r.runId)}
							{@const isRouteMatch = currentPath === `/runs/${encodeURIComponent(r.runId)}`}
							{@const isHighlighted = isRouteMatch || currentRunParam === r.runId}
							<a
								href="/runs/{encodeURIComponent(r.runId)}"
								aria-current={isRouteMatch ? 'page' : undefined}
								onclick={() => isMobile && closeMobile()}
								title={`${r.title} (${r.projectName} · ${r.stageLabel})`}
								class="flex items-center gap-2 rounded-md px-2 py-1.5 transition {isHighlighted
									? 'bg-ctp-surface0 text-ctp-text font-medium'
									: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text'}"
							>
								<span
									class="shrink-0 h-1.5 w-1.5 rounded-full {toneDotClass(r.attentionTone)} {r.needsAttention
										? 'animate-pulse'
										: ''}"
								></span>
								<span class="min-w-0 flex-1 truncate text-[11.5px]">{r.title}</span>
								{#if r.needsAttention}
									<span class="shrink-0 text-[10px] text-ctp-status-yellow" title="Needs attention">
										⚠
									</span>
								{/if}
							</a>
						{/each}
						{#if activeRuns.length > 8}
							<button
								type="button"
								onclick={() => {
									if (isMobile) closeMobile();
									activeRunsDialogOpen = true;
								}}
								class="w-full text-left rounded-md px-2 py-1 text-[10.5px] text-ctp-lavender hover:bg-ctp-base cursor-pointer"
							>
								View all {activeRuns.length} active runs…
							</button>
						{/if}
					{/if}
				</div>
			{/if}
		</div>

		<!-- Level 1 + Level 2: Factory Hub -->
		<div class="space-y-1">
			<button
				type="button"
				aria-expanded={hubExpanded}
				onclick={() => (hubExpanded = !hubExpanded)}
				class="w-full flex items-center gap-2 rounded-md px-2.5 py-1.5 text-[11px] font-semibold uppercase tracking-wider hover:bg-ctp-base cursor-pointer {currentPath === '/hub'
					? 'text-ctp-lavender'
					: 'text-ctp-subtext0 hover:text-ctp-text'}"
			>
				<span class="font-mono text-[10px]" aria-hidden="true">{hubExpanded ? '▾' : '▸'}</span>
				<span>Factory Hub</span>
			</button>
			{#if hubExpanded}
				<div class="pl-2 space-y-0.5">
					{#each hubLinks as link (link.id)}
						{@const active = currentPath === '/hub' && currentHubTab === link.id}
						<a
							href="/hub?tab={link.id}"
							aria-current={active ? 'page' : undefined}
							onclick={() => isMobile && closeMobile()}
							class="flex items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-[11.5px] transition {active
								? 'bg-ctp-lavender/18 text-ctp-lavender font-medium border border-ctp-lavender/35'
								: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
						>
							<span class="truncate">{link.label}</span>
							{#if link.count !== null}
								<span class="font-mono text-[10px] text-ctp-overlay1">{link.count}</span>
							{/if}
						</a>
					{/each}
				</div>
			{/if}
		</div>
	</nav>

	<footer class="shrink-0 border-t border-ctp-surface0 p-2.5 space-y-2 text-xs">
		<button
			type="button"
			onclick={() => {
				if (isMobile) closeMobile();
				attentionOpen = true;
			}}
			class="w-full flex items-center justify-between px-2.5 py-1.5 rounded-md border transition cursor-pointer {attentionItems.length > 0
				? 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-status-yellow hover:bg-ctp-yellow/22 font-medium'
				: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0 hover:text-ctp-text hover:bg-ctp-surface0'}"
		>
			<span class="flex items-center gap-1.5">
				<span
					class="h-1.5 w-1.5 rounded-full {attentionItems.length > 0
						? 'bg-ctp-yellow animate-pulse'
						: 'bg-ctp-overlay0'}"
				></span>
				<span>Attention</span>
			</span>
			<span class="font-mono text-[10px]">{attentionItems.length}</span>
		</button>

		<div class="grid grid-cols-2 rounded-md border border-ctp-surface1 bg-ctp-base p-0.5 text-[11px]">
			<button
				type="button"
				onclick={() => void missionStore.connectLive()}
				class="px-2 py-1 rounded transition cursor-pointer text-center {!missionStore.staticMode
					? missionStore.reconnecting
						? 'bg-ctp-yellow/18 text-ctp-status-yellow font-medium'
						: 'bg-ctp-green/18 text-ctp-status-green font-medium'
					: 'text-ctp-subtext0 hover:text-ctp-text'}"
			>
				{#if !missionStore.staticMode && missionStore.connected}
					● Live
				{:else if !missionStore.staticMode && missionStore.reconnecting}
					◌ Retry…
				{:else}
					Live
				{/if}
			</button>
			<button
				type="button"
				onclick={() => missionStore.enableStaticDemoMode()}
				class="px-2 py-1 rounded transition cursor-pointer text-center {missionStore.staticMode
					? 'bg-ctp-lavender/18 text-ctp-status-lavender font-medium'
					: 'text-ctp-subtext0 hover:text-ctp-text'}"
			>
				Demo
			</button>
		</div>

		<div class="flex items-center gap-1.5">
			<button
				type="button"
				onclick={() => themeStore.toggle()}
				title="Cycle color theme ({themeStore.definition.label})"
				aria-label="Toggle color theme"
				class="flex-1 justify-center inline-flex items-center gap-1 rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1.5 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
			>
				<span>{themeStore.definition.shortLabel}</span>
			</button>
			<button
				type="button"
				onclick={() => {
					if (isMobile) closeMobile();
					onOpenFeedback();
				}}
				title="Capture local dogfooding feedback"
				class="flex-1 justify-center inline-flex items-center gap-1 rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1.5 text-[11px] text-ctp-text cursor-pointer"
			>
				<span>✎</span>
				<span>Feedback</span>
				<span class="rounded bg-ctp-surface0 px-1 py-0.2 font-mono text-[10px] text-ctp-subtext0">
					{openFeedbackCount}
				</span>
			</button>
		</div>
	</footer>
{/snippet}

<!-- Mobile compact floating menu trigger (< lg) -->
<button
	bind:this={mobileTriggerEl}
	type="button"
	onclick={() => (mobileOpen = true)}
	aria-label="Open navigation menu"
	aria-expanded={mobileOpen}
	class="lg:hidden fixed bottom-4 left-4 z-40 inline-flex items-center gap-1.5 rounded-full border border-ctp-surface1 bg-ctp-mantle/95 px-3.5 py-2 text-xs font-semibold text-ctp-text shadow-xl backdrop-blur cursor-pointer"
>
	<span aria-hidden="true">☰</span>
	<span>Menu</span>
	{#if attentionItems.length > 0}
		<span class="rounded-full bg-ctp-yellow/25 px-1.5 py-0.2 text-[10px] text-ctp-status-yellow">
			{attentionItems.length}
		</span>
	{/if}
</button>

<!-- Mobile Navigation Modal Dialog (fully inert when closed, focus-trapped when open — P1 #6) -->
<dialog
	bind:this={mobileDialogEl}
	oncancel={(ev) => {
		ev.preventDefault();
		closeMobile(true);
	}}
	onclick={(ev) => {
		if (ev.target === mobileDialogEl) closeMobile(true);
	}}
	aria-label="Mobile Navigation"
	class="m-0 mr-auto h-dvh max-h-none w-[256px] max-w-[85vw] border-0 border-r border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-ctp-crust/70 backdrop:backdrop-blur-[1px] open:flex open:flex-col lg:hidden"
>
	<div class="shrink-0 flex items-center justify-between gap-2 border-b border-ctp-surface0 px-3 py-3">
		<a href="/" onclick={() => closeMobile()} class="flex items-center gap-2.5 min-w-0">
			<span class="shrink-0 h-7 w-7 rounded-md bg-ctp-lavender/20 border border-ctp-lavender/50 text-ctp-lavender font-mono text-xs font-bold flex items-center justify-center">
				AF
			</span>
			<div class="min-w-0">
				<div class="text-xs font-semibold text-ctp-text truncate">aifragments-factory</div>
				<div class="text-[10px] text-ctp-subtext0 leading-none truncate">Sovereign Factory</div>
			</div>
		</a>
		<button
			type="button"
			onclick={() => closeMobile(true)}
			aria-label="Close mobile navigation"
			class="shrink-0 h-6 w-6 inline-flex items-center justify-center rounded border border-ctp-surface1 bg-ctp-base text-xs text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
		>
			✕
		</button>
	</div>
	{@render expandedNavTree(true)}
</dialog>

<!-- Desktop Collapsible Two-Level Left Sidebar (always visible on >= lg, never hidden offscreen!) -->
<aside
	aria-label="Desktop Factory Navigation"
	class="hidden lg:flex flex-col border-r border-ctp-surface0 bg-ctp-mantle text-ctp-text sticky top-0 z-30 h-dvh shrink-0 transition-all duration-150 {collapsed
		? 'w-[60px]'
		: 'w-[236px]'}"
>
	{#if collapsed}
		<!-- Collapsed Icon Rail (stacked cleanly inside 60px with zero overflow!) -->
		<div class="shrink-0 flex flex-col items-center gap-2 border-b border-ctp-surface0 py-3 px-1.5">
			<a
				href="/"
				aria-label="aifragments-factory home"
				title="aifragments-factory — Swimlane Board"
				class="h-7 w-7 rounded-md bg-ctp-lavender/20 border border-ctp-lavender/50 text-ctp-lavender font-mono text-xs font-bold flex items-center justify-center"
			>
				AF
			</a>
			<button
				type="button"
				onclick={toggleCollapsed}
				aria-label="Expand sidebar"
				title="Expand sidebar"
				class="h-6 w-6 inline-flex items-center justify-center rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 text-[10px] text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
			>
				▶
			</button>
		</div>

		<nav aria-label="Collapsed Factory Navigation" class="flex-1 overflow-y-auto px-1.5 py-3 flex flex-col items-center gap-2 text-xs">
			<a
				href="/"
				aria-label="Swimlane Board"
				aria-current={currentPath === '/' ? 'page' : undefined}
				title="Swimlane Board"
				class="w-full flex items-center justify-center rounded-md py-2 transition {currentPath === '/'
					? 'bg-ctp-lavender/18 text-ctp-lavender border border-ctp-lavender/35'
					: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
			>
				<span class="font-mono text-sm" aria-hidden="true">▦</span>
			</a>
			{@render collectionLink('/intake', 'Intake', '⇥', intakeCount, true)}
			<a
				href="/runs"
				aria-label={`All Runs (${missionStore.snapshot.runs.length})`}
				aria-current={currentPath === '/runs' ? 'page' : undefined}
				title={`All Runs (${missionStore.snapshot.runs.length})`}
				class="w-full flex items-center justify-center rounded-md py-2 transition {currentPath === '/runs'
					? 'bg-ctp-lavender/18 text-ctp-lavender border border-ctp-lavender/35'
					: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
			>
				<span class="font-mono text-sm" aria-hidden="true">☰</span>
			</a>
			<a
				href="/prs"
				aria-label={`PR Registry (${openPrCount} open)`}
				aria-current={currentPath === '/prs' ? 'page' : undefined}
				title={`PR Registry (${openPrCount} open)`}
				class="w-full flex items-center justify-center rounded-md py-2 transition relative {currentPath === '/prs'
					? 'bg-ctp-lavender/18 text-ctp-lavender border border-ctp-lavender/35'
					: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
			>
				<span class="font-mono text-sm" aria-hidden="true">⑂</span>
				{#if openPrCount > 0}
					<span class="absolute top-0.5 right-0.5 rounded-full bg-ctp-blue/25 px-1 text-[9px] font-mono text-ctp-blue">
						{openPrCount}
					</span>
				{/if}
			</a>
			{@render collectionLink('/archive', 'Archive', '▤', archiveCount, true)}
			<button
				type="button"
				onclick={() => (activeRunsDialogOpen = true)}
				aria-label={`Active Runs (${activeRuns.length})`}
				title={`Active Runs (${activeRuns.length})`}
				class="w-full flex items-center justify-center rounded-md py-2 text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text cursor-pointer relative"
			>
				<span class="font-mono text-sm" aria-hidden="true">⚡</span>
				{#if activeRuns.length > 0}
					<span class="absolute top-0.5 right-0.5 rounded-full bg-ctp-surface1 px-1 text-[9px] font-mono text-ctp-text">
						{activeRuns.length}
					</span>
				{/if}
			</button>
			<a
				href="/hub?tab=projects"
				aria-label="Factory Hub"
				aria-current={currentPath === '/hub' ? 'page' : undefined}
				title="Factory Hub"
				class="w-full flex items-center justify-center rounded-md py-2 transition {currentPath === '/hub'
					? 'bg-ctp-lavender/18 text-ctp-lavender border border-ctp-lavender/35'
					: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
			>
				<span class="font-mono text-sm" aria-hidden="true">⚙</span>
			</a>
		</nav>

		<footer class="shrink-0 border-t border-ctp-surface0 p-1.5 flex flex-col items-center gap-1.5">
			<button
				type="button"
				onclick={() => (attentionOpen = true)}
				aria-label={`Attention Inbox (${attentionItems.length})`}
				title={`Attention Inbox (${attentionItems.length})`}
				class="w-full flex items-center justify-center gap-1 py-1.5 rounded-md border cursor-pointer {attentionItems.length > 0
					? 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-status-yellow font-medium'
					: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0 hover:text-ctp-text'}"
			>
				<span class="font-mono text-[10px]">{attentionItems.length}</span>
			</button>
			<button
				type="button"
				onclick={() =>
					missionStore.staticMode
						? void missionStore.connectLive()
						: missionStore.enableStaticDemoMode()}
				aria-label={missionStore.staticMode
					? 'Switch from Static Demo to Live'
					: 'Switch from Live to Static Demo'}
				title={missionStore.staticMode
					? 'Static Demo Mode — click for Live'
					: missionStore.connected
						? 'Live connected — click for Static Demo'
						: 'Reconnecting to factoryd…'}
				class="w-full flex items-center justify-center rounded-md border border-ctp-surface1 bg-ctp-base py-1.5 cursor-pointer"
			>
				<span
					class="h-2 w-2 rounded-full {missionStore.staticMode
						? 'bg-ctp-lavender'
						: missionStore.connected
							? 'bg-ctp-green'
							: 'bg-ctp-yellow animate-pulse'}"
				></span>
			</button>
			<button
				type="button"
				onclick={() => themeStore.toggle()}
				aria-label="Toggle color theme"
				title="Cycle color theme ({themeStore.definition.label})"
				class="w-full flex items-center justify-center rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 py-1.5 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
			>
				☾
			</button>
			<button
				type="button"
				onclick={onOpenFeedback}
				aria-label={`Open Feedback (${openFeedbackCount} open)`}
				title="Capture local dogfooding feedback"
				class="w-full flex items-center justify-center rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 py-1.5 text-[11px] text-ctp-text cursor-pointer"
			>
				✎
			</button>
		</footer>
	{:else}
		<div class="shrink-0 flex items-center justify-between gap-2 border-b border-ctp-surface0 px-3 py-3">
			<a
				href="/"
				class="flex items-center gap-2.5 min-w-0 group"
				title="aifragments-factory — Swimlane Board"
			>
				<span
					class="shrink-0 h-7 w-7 rounded-md bg-ctp-lavender/20 border border-ctp-lavender/50 text-ctp-lavender font-mono text-xs font-bold flex items-center justify-center"
				>
					AF
				</span>
				<div class="min-w-0">
					<div class="text-xs font-semibold tracking-tight text-ctp-text group-hover:text-ctp-lavender truncate">
						aifragments-factory
					</div>
					<div class="text-[10px] text-ctp-subtext0 leading-none truncate">
						Sovereign Factory
					</div>
				</div>
			</a>
			<button
				type="button"
				onclick={toggleCollapsed}
				aria-label="Collapse sidebar"
				title="Collapse to icon rail"
				class="shrink-0 h-6 w-6 inline-flex items-center justify-center rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 text-[10px] text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
			>
				◀
			</button>
		</div>
		{@render expandedNavTree(false)}
	{/if}
</aside>

<!-- Active Runs Quick-Jump Modal (reachable from collapsed icon rail) -->
<dialog
	bind:this={activeRunsDialogEl}
	oncancel={(ev) => {
		ev.preventDefault();
		activeRunsDialogOpen = false;
	}}
	onclick={(ev) => {
		if (ev.target === activeRunsDialogEl) activeRunsDialogOpen = false;
	}}
	aria-label="Active Runs"
	class="m-auto w-[min(94vw,520px)] max-h-[80vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-ctp-crust/70 backdrop:backdrop-blur-[1px] open:flex open:flex-col"
>
	<header class="shrink-0 flex items-center justify-between gap-2 border-b border-ctp-surface0 px-4 py-3">
		<div>
			<h2 class="text-sm font-semibold text-ctp-text">Active Runs ({activeRuns.length})</h2>
			<p class="text-[11px] text-ctp-subtext0">Jump directly to any live task on the Board or Full View.</p>
		</div>
		<button
			type="button"
			onclick={() => (activeRunsDialogOpen = false)}
			aria-label="Close Active Runs"
			class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-xs text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
		>
			✕
		</button>
	</header>
	<div class="flex-1 overflow-y-auto p-4 space-y-2 text-xs">
		{#if activeRuns.length === 0}
			<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-6 text-center text-ctp-subtext0">
				No active runs right now.
			</div>
		{:else}
			{#each activeRuns as r (r.runId)}
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 flex items-center justify-between gap-2">
					<div class="min-w-0">
						<div class="flex items-center gap-1.5">
							<span class="h-1.5 w-1.5 rounded-full {toneDotClass(r.attentionTone)}"></span>
							<span class="font-semibold text-ctp-text truncate">{r.title}</span>
						</div>
						<div class="font-mono text-[10px] text-ctp-overlay1 mt-0.5">
							{r.projectName} · {r.stageLabel} ({r.status})
						</div>
					</div>
					<div class="shrink-0 flex items-center gap-1.5">
						<a
							href="/?run={encodeURIComponent(r.runId)}"
							onclick={() => (activeRunsDialogOpen = false)}
							class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text"
						>
							Drawer
						</a>
						<a
							href="/runs/{encodeURIComponent(r.runId)}"
							onclick={() => (activeRunsDialogOpen = false)}
							class="rounded bg-ctp-action-primary px-2 py-1 text-[11px] font-semibold text-ctp-action-primary-text"
						>
							Open →
						</a>
					</div>
				</div>
			{/each}
		{/if}
	</div>
</dialog>

<!-- Attention Inbox Jump-List Modal -->
<dialog
	bind:this={attentionDialogEl}
	oncancel={(ev) => {
		ev.preventDefault();
		attentionOpen = false;
	}}
	onclick={(ev) => {
		if (ev.target === attentionDialogEl) attentionOpen = false;
	}}
	aria-label="Attention Inbox"
	class="m-auto w-[min(94vw,560px)] max-h-[82vh] rounded-xl border border-ctp-surface1 bg-ctp-mantle p-0 text-ctp-text shadow-2xl backdrop:bg-ctp-crust/70 backdrop:backdrop-blur-[1px] open:flex open:flex-col"
>
	<header class="shrink-0 flex items-center justify-between gap-2 border-b border-ctp-surface0 px-4 py-3">
		<div>
			<h2 class="text-sm font-semibold text-ctp-text">
				Attention Inbox ({attentionItems.length})
			</h2>
			<p class="text-[11px] text-ctp-subtext0">
				Pending gates, Human Takeovers, active-plan conflicts, and Runs needing intervention.
			</p>
		</div>
		<button
			type="button"
			onclick={() => (attentionOpen = false)}
			aria-label="Close Attention Inbox"
			class="rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1 text-xs text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
		>
			✕
		</button>
	</header>

	<div class="flex-1 overflow-y-auto p-4 space-y-2 text-xs">
		{#if attentionItems.length === 0}
			<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-6 text-center text-ctp-subtext0">
				All clear — no Runs currently require your attention.
			</div>
		{:else}
			{#each attentionItems as item (item.runId)}
				<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-2">
					<div class="flex items-start justify-between gap-2">
						<div class="min-w-0">
							<div class="font-mono text-[10px] uppercase tracking-wider text-ctp-overlay1">
								{item.projectName} · {item.stageLabel}
							</div>
							<div class="text-xs font-semibold text-ctp-text truncate">{item.title}</div>
						</div>
						<span class="shrink-0 rounded border px-1.5 py-0.5 text-[10px] font-medium {toneBadgeClass(item.tone)}">
							{item.reasonLabel}
						</span>
					</div>
					<div class="flex items-center gap-2 pt-1 border-t border-ctp-surface0/70">
						<a
							href={item.drawerHref}
							onclick={() => (attentionOpen = false)}
							class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1 text-[11px] font-semibold text-ctp-action-primary-text"
						>
							Open in Board Drawer
						</a>
						<a
							href={item.fullHref}
							onclick={() => (attentionOpen = false)}
							class="rounded border border-ctp-surface1 bg-ctp-mantle hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text"
						>
							Open Full View →
						</a>
					</div>
				</div>
			{/each}
		{/if}
	</div>
</dialog>
