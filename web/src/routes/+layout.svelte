<script lang="ts">
	import '../app.css';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { DEFAULT_API_BASE } from '$lib/api';
	import { countTotalAttention } from '$lib/board';
	import type { FeedbackKind, FeedbackStatus } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';
	import { themeStore } from '$lib/theme.svelte';

	let { children } = $props();

	let headerEl: HTMLElement | undefined = $state();
	let feedbackOpen = $state(false);
	let fbKind = $state<FeedbackKind>('idea');
	let fbTitle = $state('');
	let fbNotes = $state('');

	const attentionCount = $derived(countTotalAttention(missionStore.snapshot));
	const currentRoute = $derived(page.url.pathname);
	const currentRunId = $derived(page.params.id ?? null);

	onMount(() => {
		themeStore.init();
		const params = new URLSearchParams(window.location.search);
		const wantStatic = params.get('demo') === '1';
		void missionStore.init(wantStatic);

		// Publish live measured sticky header height as `--factory-header-height` so docked sticky
		// side panels never get obscured even when the header wraps onto multiple rows!
		const syncHeaderHeight = () => {
			if (!headerEl) return;
			const h = Math.ceil(headerEl.getBoundingClientRect().height);
			if (h > 0) {
				document.documentElement.style.setProperty('--factory-header-height', `${h}px`);
			}
		};
		syncHeaderHeight();
		let ro: ResizeObserver | null = null;
		if (headerEl && typeof ResizeObserver !== 'undefined') {
			ro = new ResizeObserver(syncHeaderHeight);
			ro.observe(headerEl);
		}
		window.addEventListener('resize', syncHeaderHeight);

		return () => {
			ro?.disconnect();
			window.removeEventListener('resize', syncHeaderHeight);
			missionStore.disconnectSse();
		};
	});

	async function handleSubmitFeedback(e: SubmitEvent) {
		e.preventDefault();
		if (!fbTitle.trim()) return;
		const activeRun = currentRunId
			? missionStore.snapshot.runs.find((r) => r.id === currentRunId)
			: undefined;
		const req = activeRun
			? missionStore.snapshot.requirements.find((r) => r.id === activeRun.requirement_id)
			: undefined;

		const created = await missionStore.submitFeedback({
			kind: fbKind,
			title: fbTitle,
			notes: fbNotes,
			route: currentRoute,
			project_id: req?.project_id ?? null,
			run_id: activeRun?.id ?? null,
			stage_id: activeRun?.current_stage ?? null,
			screenshot_path: null
		});
		if (created) {
			fbTitle = '';
			fbNotes = '';
		}
	}

	async function copyText(text: string) {
		try {
			await navigator.clipboard.writeText(text);
			missionStore.showNotice('info', 'Copied to clipboard', text);
		} catch {
			// ignore clipboard permission errors
		}
	}
</script>

<div class="min-h-screen flex flex-col bg-ctp-crust text-ctp-text transition-colors duration-150">
	<header
		bind:this={headerEl}
		class="sticky top-0 z-30 border-b border-ctp-surface0 bg-ctp-mantle/95 backdrop-blur px-5 py-3 flex flex-wrap items-center justify-between gap-4"
	>
		<div class="flex items-center gap-6">
			<a href="/" class="flex items-center gap-2.5 group">
				<span
					class="h-7 w-7 rounded-md bg-ctp-lavender/20 border border-ctp-lavender/50 text-ctp-lavender font-mono text-xs font-bold flex items-center justify-center"
				>
					AF
				</span>
				<div>
					<div class="text-sm font-semibold tracking-tight text-ctp-text group-hover:text-ctp-lavender transition-colors">
						aifragments-factory
					</div>
					<div class="text-[11px] text-ctp-subtext0 leading-none">
						Sovereign Agentic Coding Factory · M1b
					</div>
				</div>
			</a>

			<nav class="flex items-center gap-1 text-sm">
				<a
					href="/"
					class="px-3 py-1.5 rounded-md transition {currentRoute === '/'
						? 'bg-ctp-surface0 text-ctp-text font-medium'
						: 'text-ctp-subtext0 hover:text-ctp-text hover:bg-ctp-base'}"
				>
					Swimlane Board
				</a>
				<a
					href="/hub"
					class="px-3 py-1.5 rounded-md transition {currentRoute.startsWith('/hub')
						? 'bg-ctp-surface0 text-ctp-text font-medium'
						: 'text-ctp-subtext0 hover:text-ctp-text hover:bg-ctp-base'}"
				>
					Factory Hub
				</a>
			</nav>
		</div>

		<div class="flex flex-wrap items-center gap-2.5">
			{#if attentionCount > 0}
				<span
					class="inline-flex items-center gap-1.5 rounded-full border border-ctp-yellow/50 bg-ctp-yellow/18 px-2.5 py-1 text-xs font-medium text-ctp-status-yellow"
				>
					<span class="h-1.5 w-1.5 rounded-full bg-ctp-yellow animate-pulse"></span>
					{attentionCount} need attention
				</span>
			{/if}

			<div class="inline-flex rounded-md border border-ctp-surface1 bg-ctp-base p-0.5 text-xs">
				<button
					type="button"
					onclick={() => void missionStore.connectLive()}
					class="px-2.5 py-1 rounded transition cursor-pointer {!missionStore.staticMode
						? missionStore.reconnecting
							? 'bg-ctp-yellow/18 text-ctp-status-yellow font-medium'
							: 'bg-ctp-green/18 text-ctp-status-green font-medium'
						: 'text-ctp-subtext0 hover:text-ctp-text'}"
				>
					{#if !missionStore.staticMode && missionStore.connected}
						● Live
					{:else if !missionStore.staticMode && missionStore.reconnecting}
						◌ Reconnecting…
					{:else}
						Live
					{/if}
				</button>
				<button
					type="button"
					onclick={() => missionStore.enableStaticDemoMode()}
					class="px-2.5 py-1 rounded transition cursor-pointer {missionStore.staticMode
						? 'bg-ctp-lavender/18 text-ctp-status-lavender font-medium'
						: 'text-ctp-subtext0 hover:text-ctp-text'}"
				>
					Static Demo
				</button>
			</div>

			<button
				type="button"
				onclick={() => themeStore.toggle()}
				class="inline-flex items-center gap-1.5 rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1.5 text-xs font-medium text-ctp-subtext1 hover:text-ctp-text transition cursor-pointer"
				title="Cycle color theme ({themeStore.definition.label})"
				aria-label="Toggle color theme"
			>
				<span>{themeStore.definition.shortLabel}</span>
			</button>

			<button
				type="button"
				onclick={() => (feedbackOpen = true)}
				class="inline-flex items-center gap-1.5 rounded-md border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-3 py-1.5 text-xs font-medium text-ctp-text transition cursor-pointer"
				title="Capture local dogfooding feedback for this screen"
			>
				<span>✎ Feedback</span>
				<span class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-[10px] text-ctp-subtext0">
					{missionStore.snapshot.feedback_items.length}
				</span>
			</button>
		</div>
	</header>

	{#if !missionStore.staticMode && missionStore.reconnecting}
		<div class="px-5 pt-3">
			<div
				class="rounded-lg border border-ctp-yellow/50 bg-ctp-yellow/15 px-4 py-2.5 text-xs text-ctp-status-yellow flex flex-wrap items-center justify-between gap-3"
				role="status"
			>
				<div class="flex flex-wrap items-center gap-2">
					<span class="h-2 w-2 rounded-full bg-ctp-yellow animate-pulse"></span>
					<span class="font-semibold">Reconnecting to factoryd</span>
					<span class="text-ctp-text/85">
						Waiting for <code class="font-mono">{DEFAULT_API_BASE}</code> — retrying automatically
						without switching to Static Demo.
					</span>
				</div>
				<div class="flex items-center gap-2">
					<button
						type="button"
						onclick={() => void missionStore.connectLive()}
						class="rounded border border-ctp-yellow/50 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] font-medium text-ctp-text cursor-pointer"
					>
						Retry now
					</button>
					<button
						type="button"
						onclick={() => missionStore.enableStaticDemoMode()}
						class="rounded border border-ctp-surface1 bg-ctp-base hover:bg-ctp-surface0 px-2.5 py-1 text-[11px] text-ctp-subtext1 hover:text-ctp-text cursor-pointer"
					>
						Open Static Demo
					</button>
				</div>
			</div>
		</div>
	{/if}

	{#if missionStore.notice}
		{@const n = missionStore.notice}
		<div class="px-5 pt-3">
			<div
				class="rounded-lg border px-4 py-2.5 text-xs flex items-center justify-between gap-4 {n.tone ===
				'error'
					? 'border-ctp-red/50 bg-ctp-red/15 text-ctp-red'
					: n.tone === 'warn'
						? 'border-ctp-yellow/50 bg-ctp-yellow/15 text-ctp-yellow'
						: n.tone === 'success'
							? 'border-ctp-green/50 bg-ctp-green/15 text-ctp-green'
							: 'border-ctp-lavender/50 bg-ctp-lavender/15 text-ctp-lavender'}"
			>
				<div class="flex flex-wrap items-center gap-2">
					<span class="font-semibold">{n.title}</span>
					{#if n.detail}
						<span class="text-ctp-text/90">{n.detail}</span>
					{/if}
					{#if n.copyText}
						<button
							type="button"
							onclick={() => copyText(n.copyText!)}
							class="font-mono bg-ctp-base border border-ctp-surface1 text-ctp-text rounded px-2 py-0.5 hover:bg-ctp-surface0 cursor-pointer"
						>
							{n.copyText} · Copy
						</button>
					{/if}
				</div>
				<button
					type="button"
					onclick={() => missionStore.clearNotice()}
					class="opacity-70 hover:opacity-100 cursor-pointer"
				>
					✕
				</button>
			</div>
		</div>
	{/if}

	<main class="flex-1 p-5">
		{@render children()}
	</main>

	{#if feedbackOpen}
		<div class="fixed inset-0 z-50 flex justify-end bg-ctp-crust/75 backdrop-blur-xs">
			<div
				class="w-full max-w-md bg-ctp-mantle border-l border-ctp-surface0 h-full flex flex-col shadow-2xl"
			>
				<div class="px-5 py-4 border-b border-ctp-surface0 flex items-center justify-between">
					<div>
						<h2 class="text-sm font-semibold text-ctp-text">Local Dogfooding Feedback</h2>
						<p class="text-xs text-ctp-subtext0">
							Route: <span class="font-mono">{currentRoute}</span>
						</p>
					</div>
					<button
						type="button"
						onclick={() => (feedbackOpen = false)}
						class="text-ctp-subtext0 hover:text-ctp-text cursor-pointer"
					>
						✕
					</button>
				</div>

				<form onsubmit={handleSubmitFeedback} class="p-5 border-b border-ctp-surface0 space-y-3">
					<div class="flex gap-2">
						{#each ['bug', 'feature', 'polish', 'idea'] as kind}
							<button
								type="button"
								onclick={() => (fbKind = kind as FeedbackKind)}
								class="flex-1 rounded-md border px-2 py-1 text-xs capitalize transition cursor-pointer {fbKind ===
								kind
									? 'border-ctp-lavender bg-ctp-lavender/20 text-ctp-lavender font-medium'
									: 'border-ctp-surface1 bg-ctp-base text-ctp-subtext0 hover:text-ctp-text'}"
							>
								{kind}
							</button>
						{/each}
					</div>
					<input
						type="text"
						bind:value={fbTitle}
						placeholder="Short summary..."
						required
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-sm text-ctp-text placeholder:text-ctp-overlay0 focus:border-ctp-lavender focus:outline-none"
					/>
					<textarea
						bind:value={fbNotes}
						rows="3"
						placeholder="Details, friction, or expected behavior..."
						class="w-full rounded-md border border-ctp-surface1 bg-ctp-base px-3 py-2 text-xs text-ctp-text placeholder:text-ctp-overlay0 focus:border-ctp-lavender focus:outline-none"
					></textarea>
					<div class="flex items-center justify-between gap-2">
						<button
							type="button"
							onclick={() => copyText(missionStore.getFeedbackMarkdown())}
							class="text-xs text-ctp-subtext0 hover:text-ctp-text underline cursor-pointer"
						>
							Copy Markdown export
						</button>
						<button
							type="submit"
							class="rounded-md bg-ctp-action-primary hover:bg-ctp-action-primary-hover px-3.5 py-1.5 text-xs font-semibold text-ctp-action-primary-text transition cursor-pointer"
						>
							Save Feedback
						</button>
					</div>
				</form>

				<div class="flex-1 overflow-y-auto p-5 space-y-2.5">
					{#each missionStore.snapshot.feedback_items as item (item.id)}
						<div class="rounded-lg border border-ctp-surface0 bg-ctp-base p-3 space-y-1.5">
							<div class="flex items-center justify-between gap-2">
								<span
									class="rounded bg-ctp-surface0 px-1.5 py-0.5 text-[10px] uppercase tracking-wide text-ctp-lavender font-medium"
								>
									{item.kind}
								</span>
								<select
									value={item.status}
									onchange={(e) =>
										void missionStore.updateFeedbackStatus(
											item.id,
											(e.currentTarget as HTMLSelectElement).value as FeedbackStatus
										)}
									class="rounded border border-ctp-surface1 bg-ctp-mantle px-1.5 py-0.5 text-[11px] text-ctp-text"
								>
									<option value="new">new</option>
									<option value="triaged">triaged</option>
									<option value="promoted">promoted</option>
									<option value="done">done</option>
									<option value="dismissed">dismissed</option>
								</select>
							</div>
							<div class="text-xs font-medium text-ctp-text">{item.title}</div>
							{#if item.notes}
								<p class="text-[11px] text-ctp-subtext0">{item.notes}</p>
							{/if}
							<div class="text-[10px] font-mono text-ctp-overlay1">
								{item.id} · {item.route}
							</div>
						</div>
					{/each}
				</div>
			</div>
		</div>
	{/if}
</div>
