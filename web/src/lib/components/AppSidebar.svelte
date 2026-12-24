<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { buildAttentionInbox, buildSidebarActiveRuns } from '$lib/attention';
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
	let attentionDialogEl: HTMLDialogElement | undefined = $state();

	const currentPath = $derived(page.url.pathname);
	const currentHubTab = $derived(
		currentPath === '/hub' ? page.url.searchParams.get('tab') || 'personas' : null
	);
	const currentRunParam = $derived(
		currentPath.startsWith('/runs/') ? page.params.id ?? null : page.url.searchParams.get('run')
	);

	const attentionItems = $derived(buildAttentionInbox(missionStore.snapshot));
	const activeRuns = $derived(buildSidebarActiveRuns(missionStore.snapshot, 8));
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

	function closeMobile() {
		mobileOpen = false;
	}

	$effect(() => {
		const el = attentionDialogEl;
		if (!el) return;
		if (attentionOpen && !el.open) {
			el.showModal();
		} else if (!attentionOpen && el.open) {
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

<!-- Mobile compact floating menu trigger (< lg) -->
<button
	type="button"
	onclick={() => (mobileOpen = true)}
	aria-label="Open navigation menu"
	class="lg:hidden fixed bottom-4 left-4 z-40 inline-flex items-center gap-1.5 rounded-full border border-ctp-surface1 bg-ctp-mantle/95 px-3.5 py-2 text-xs font-semibold text-ctp-text shadow-xl backdrop-blur cursor-pointer"
>
	<span>☰</span>
	<span>Menu</span>
	{#if attentionItems.length > 0}
		<span class="rounded-full bg-ctp-yellow/25 px-1.5 py-0.2 text-[10px] text-ctp-status-yellow">
			{attentionItems.length}
		</span>
	{/if}
</button>

{#if mobileOpen}
	<button
		type="button"
		aria-label="Close navigation menu backdrop"
		onclick={closeMobile}
		class="lg:hidden fixed inset-0 z-40 bg-ctp-crust/70 backdrop-blur-[1px]"
	></button>
{/if}

<aside
	aria-label="Primary Factory Navigation"
	class="fixed inset-y-0 left-0 z-50 flex flex-col border-r border-ctp-surface0 bg-ctp-mantle text-ctp-text transition-all duration-150 lg:sticky lg:top-0 lg:z-30 lg:h-dvh lg:shrink-0 {mobileOpen
		? 'translate-x-0 w-[244px]'
		: '-translate-x-full lg:translate-x-0'} {collapsed ? 'lg:w-[60px]' : 'lg:w-[236px]'}"
>
	<!-- Brand + Collapse Control -->
	<div class="shrink-0 flex items-center justify-between gap-2 border-b border-ctp-surface0 px-3 py-3">
		<a
			href="/"
			onclick={closeMobile}
			class="flex items-center gap-2.5 min-w-0 group"
			title="aifragments-factory — Swimlane Board"
		>
			<span
				class="shrink-0 h-7 w-7 rounded-md bg-ctp-lavender/20 border border-ctp-lavender/50 text-ctp-lavender font-mono text-xs font-bold flex items-center justify-center"
			>
				AF
			</span>
			{#if !collapsed || mobileOpen}
				<div class="min-w-0">
					<div class="text-xs font-semibold tracking-tight text-ctp-text group-hover:text-ctp-lavender truncate">
						aifragments-factory
					</div>
					<div class="text-[10px] text-ctp-subtext0 leading-none truncate">
						Sovereign Factory
					</div>
				</div>
			{/if}
		</a>
		<button
			type="button"
			onclick={toggleCollapsed}
			aria-label={collapsed ? 'Expand sidebar' : 'Collapse sidebar'}
			title={collapsed ? 'Expand sidebar' : 'Collapse to icon rail'}
			class="hidden lg:inline-flex shrink-0 h-6 w-6 items-center justify-center rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 text-[10px] text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
		>
			{collapsed ? '▶' : '◀'}
		</button>
		<button
			type="button"
			onclick={closeMobile}
			aria-label="Close mobile menu"
			class="lg:hidden shrink-0 h-6 w-6 items-center justify-center rounded border border-ctp-surface1 bg-ctp-base text-xs text-ctp-subtext0 cursor-pointer"
		>
			✕
		</button>
	</div>

	<!-- Two-Level Scrollable Navigation Tree (#30) -->
	<nav class="flex-1 overflow-y-auto px-2 py-3 space-y-3 text-xs">
		<!-- Level 1: Swimlane Board -->
		<div>
			<a
				href="/"
				onclick={closeMobile}
				title="Swimlane Board"
				class="flex items-center gap-2.5 rounded-md px-2.5 py-2 transition {currentPath === '/'
					? 'bg-ctp-lavender/18 text-ctp-lavender font-semibold border border-ctp-lavender/35'
					: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
			>
				<span class="shrink-0 w-4 text-center font-mono text-sm">▦</span>
				{#if !collapsed || mobileOpen}
					<span class="truncate">Board</span>
					{#if missionStore.snapshot.runs.length > 0}
						<span class="ml-auto font-mono text-[10px] text-ctp-overlay1">
							{missionStore.snapshot.runs.length}
						</span>
					{/if}
				{/if}
			</a>
		</div>

		<!-- Level 1 + Level 2: Active Runs -->
		<div class="space-y-1">
			{#if !collapsed || mobileOpen}
				<button
					type="button"
					onclick={() => (runsExpanded = !runsExpanded)}
					class="w-full flex items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-[11px] font-semibold uppercase tracking-wider text-ctp-subtext0 hover:bg-ctp-base hover:text-ctp-text cursor-pointer"
				>
					<span class="flex items-center gap-2">
						<span class="font-mono text-[10px]">{runsExpanded ? '▾' : '▸'}</span>
						<span>Active Runs</span>
					</span>
					<span class="font-mono text-[10px] text-ctp-overlay1">{activeRuns.length}</span>
				</button>
				{#if runsExpanded}
					<div class="pl-2 space-y-0.5">
						{#if activeRuns.length === 0}
							<div class="px-2.5 py-1 text-[11px] italic text-ctp-overlay1">
								No active runs
							</div>
						{:else}
							{#each activeRuns as r (r.runId)}
								{@const isCurrent = currentRunParam === r.runId}
								<a
									href="/runs/{encodeURIComponent(r.runId)}"
									onclick={closeMobile}
									title={`${r.title} (${r.projectName} · ${r.stageLabel})`}
									class="flex items-center gap-2 rounded-md px-2 py-1.5 transition {isCurrent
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
						{/if}
					</div>
				{/if}
			{:else}
				<button
					type="button"
					onclick={() => (attentionOpen = true)}
					title={`Active Runs (${activeRuns.length}) · Attention (${attentionItems.length})`}
					class="w-full flex items-center justify-center rounded-md py-2 text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text cursor-pointer relative"
				>
					<span class="font-mono text-sm">⚡</span>
					{#if activeRuns.length > 0}
						<span class="absolute top-1 right-1.5 rounded-full bg-ctp-surface1 px-1 text-[9px] font-mono text-ctp-text">
							{activeRuns.length}
						</span>
					{/if}
				</button>
			{/if}
		</div>

		<!-- Level 1 + Level 2: Factory Hub -->
		<div class="space-y-1">
			{#if !collapsed || mobileOpen}
				<div class="flex items-center justify-between gap-1">
					<button
						type="button"
						onclick={() => (hubExpanded = !hubExpanded)}
						class="flex-1 flex items-center gap-2 rounded-md px-2.5 py-1.5 text-[11px] font-semibold uppercase tracking-wider hover:bg-ctp-base cursor-pointer {currentPath === '/hub'
							? 'text-ctp-lavender'
							: 'text-ctp-subtext0 hover:text-ctp-text'}"
					>
						<span class="font-mono text-[10px]">{hubExpanded ? '▾' : '▸'}</span>
						<span>Factory Hub</span>
					</button>
				</div>
				{#if hubExpanded}
					<div class="pl-2 space-y-0.5">
						{#each hubLinks as link (link.id)}
							{@const active = currentPath === '/hub' && currentHubTab === link.id}
							<a
								href="/hub?tab={link.id}"
								onclick={closeMobile}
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
			{:else}
				<a
					href="/hub?tab=projects"
					title="Factory Hub"
					class="flex items-center justify-center rounded-md py-2 transition {currentPath === '/hub'
						? 'bg-ctp-lavender/18 text-ctp-lavender border border-ctp-lavender/35'
						: 'text-ctp-subtext1 hover:bg-ctp-base hover:text-ctp-text border border-transparent'}"
				>
					<span class="font-mono text-sm">⚙</span>
				</a>
			{/if}
		</div>
	</nav>

	<!-- Sidebar Footer: Attention Inbox, Live/Demo Toggle, Theme & Feedback -->
	<footer class="shrink-0 border-t border-ctp-surface0 p-2.5 space-y-2 text-xs">
		<!-- Attention Inbox Jump-List Trigger -->
		<button
			type="button"
			onclick={() => (attentionOpen = true)}
			title={attentionItems.length > 0
				? `${attentionItems.length} item(s) need your attention`
				: 'Attention Inbox (all clear)'}
			class="w-full flex items-center {collapsed && !mobileOpen
				? 'justify-center px-1'
				: 'justify-between px-2.5'} py-1.5 rounded-md border transition cursor-pointer {attentionItems.length > 0
				? 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-status-yellow hover:bg-ctp-yellow/22 font-medium'
				: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0 hover:text-ctp-text hover:bg-ctp-surface0'}"
		>
			<span class="flex items-center gap-1.5">
				<span
					class="h-1.5 w-1.5 rounded-full {attentionItems.length > 0
						? 'bg-ctp-yellow animate-pulse'
						: 'bg-ctp-overlay0'}"
				></span>
				{#if !collapsed || mobileOpen}
					<span>Attention</span>
				{/if}
			</span>
			<span class="font-mono text-[10px]">
				{attentionItems.length}
			</span>
		</button>

		<!-- Live / Static Demo Switcher -->
		{#if !collapsed || mobileOpen}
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
		{:else}
			<button
				type="button"
				onclick={() =>
					missionStore.staticMode
						? void missionStore.connectLive()
						: missionStore.enableStaticDemoMode()}
				title={missionStore.staticMode
					? 'Static Demo Mode — click to switch to Live'
					: missionStore.connected
						? 'Live connected — click for Static Demo'
						: 'Reconnecting to factoryd…'}
				class="w-full flex items-center justify-center rounded-md border border-ctp-surface1 bg-ctp-base py-1.5 text-xs cursor-pointer"
			>
				<span
					class="h-2 w-2 rounded-full {missionStore.staticMode
						? 'bg-ctp-lavender'
						: missionStore.connected
							? 'bg-ctp-green'
							: 'bg-ctp-yellow animate-pulse'}"
				></span>
			</button>
		{/if}

		<!-- Theme + Feedback Utility Row -->
		<div class="flex items-center gap-1.5 {collapsed && !mobileOpen ? 'flex-col' : ''}">
			<button
				type="button"
				onclick={() => themeStore.toggle()}
				title="Cycle color theme ({themeStore.definition.label})"
				aria-label="Toggle color theme"
				class="{collapsed && !mobileOpen
					? 'w-full justify-center'
					: 'flex-1 justify-center'} inline-flex items-center gap-1 rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1.5 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
			>
				<span>{collapsed && !mobileOpen ? '☾' : themeStore.definition.shortLabel}</span>
			</button>
			<button
				type="button"
				onclick={() => {
					closeMobile();
					onOpenFeedback();
				}}
				title="Capture local dogfooding feedback"
				class="{collapsed && !mobileOpen
					? 'w-full justify-center'
					: 'flex-1 justify-center'} inline-flex items-center gap-1 rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2 py-1.5 text-[11px] text-ctp-text cursor-pointer"
			>
				<span>✎</span>
				{#if !collapsed || mobileOpen}
					<span>Feedback</span>
					<span class="rounded bg-ctp-surface0 px-1 py-0.2 font-mono text-[10px] text-ctp-subtext0">
						{openFeedbackCount}
					</span>
				{/if}
			</button>
		</div>
	</footer>
</aside>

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
				Pending gates, Human Takeovers, conflicts, and Runs needing intervention.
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
							onclick={() => {
								attentionOpen = false;
								closeMobile();
							}}
							class="rounded bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-2.5 py-1 text-[11px] font-semibold text-ctp-action-primary-text"
						>
							Open in Board Drawer
						</a>
						<a
							href={item.fullHref}
							onclick={() => {
								attentionOpen = false;
								closeMobile();
							}}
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
