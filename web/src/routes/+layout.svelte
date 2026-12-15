<script lang="ts">
	import '../app.css';
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { countTotalAttention } from '$lib/board';
	import type { FeedbackKind, FeedbackStatus } from '$lib/generated';
	import { missionStore } from '$lib/store.svelte';

	let { children } = $props();

	let feedbackOpen = $state(false);
	let fbKind = $state<FeedbackKind>('idea');
	let fbTitle = $state('');
	let fbNotes = $state('');

	const attentionCount = $derived(countTotalAttention(missionStore.snapshot));
	const currentRoute = $derived(page.url.pathname);
	const currentRunId = $derived(page.params.id ?? null);

	onMount(() => {
		const params = new URLSearchParams(window.location.search);
		const wantStatic = params.get('demo') === '1';
		void missionStore.init(wantStatic);
		return () => missionStore.disconnectSse();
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
		// P2-16: Only clear form inputs when feedback persistence succeeded.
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

<div class="min-h-screen flex flex-col bg-zinc-950 text-zinc-100">
	<header
		class="sticky top-0 z-30 border-b border-zinc-800/80 bg-zinc-950/90 backdrop-blur px-5 py-3 flex items-center justify-between gap-4"
	>
		<div class="flex items-center gap-6">
			<a href="/" class="flex items-center gap-2.5 group">
				<span
					class="h-7 w-7 rounded-md bg-indigo-500/20 border border-indigo-400/40 text-indigo-300 font-mono text-xs font-bold flex items-center justify-center"
				>
					AF
				</span>
				<div>
					<div class="text-sm font-semibold tracking-tight text-zinc-100 group-hover:text-white">
						aifragments-factory
					</div>
					<div class="text-[11px] text-zinc-400 leading-none">
						Sovereign Agentic Coding Factory · M0
					</div>
				</div>
			</a>

			<nav class="flex items-center gap-1 text-sm">
				<a
					href="/"
					class="px-3 py-1.5 rounded-md transition {currentRoute === '/'
						? 'bg-zinc-800 text-white font-medium'
						: 'text-zinc-400 hover:text-zinc-200 hover:bg-zinc-900'}"
				>
					Swimlane Board
				</a>
				<a
					href="/hub"
					class="px-3 py-1.5 rounded-md transition {currentRoute.startsWith('/hub')
						? 'bg-zinc-800 text-white font-medium'
						: 'text-zinc-400 hover:text-zinc-200 hover:bg-zinc-900'}"
				>
					Factory Hub
				</a>
			</nav>
		</div>

		<div class="flex items-center gap-3">
			{#if attentionCount > 0}
				<span
					class="inline-flex items-center gap-1.5 rounded-full border border-amber-500/40 bg-amber-500/15 px-2.5 py-1 text-xs font-medium text-amber-300"
				>
					<span class="h-1.5 w-1.5 rounded-full bg-amber-400 animate-pulse"></span>
					{attentionCount} need attention
				</span>
			{/if}

			<div class="inline-flex rounded-md border border-zinc-800 bg-zinc-900 p-0.5 text-xs">
				<button
					type="button"
					onclick={() => void missionStore.connectLive()}
					class="px-2.5 py-1 rounded transition cursor-pointer {!missionStore.staticMode
						? 'bg-emerald-500/20 text-emerald-300 font-medium'
						: 'text-zinc-400 hover:text-zinc-200'}"
				>
					{missionStore.connected ? '● Live' : 'Live'}
				</button>
				<button
					type="button"
					onclick={() => missionStore.enableStaticDemoMode()}
					class="px-2.5 py-1 rounded transition cursor-pointer {missionStore.staticMode
						? 'bg-indigo-500/25 text-indigo-300 font-medium'
						: 'text-zinc-400 hover:text-zinc-200'}"
				>
					Static Demo
				</button>
			</div>

			<button
				type="button"
				onclick={() => (feedbackOpen = true)}
				class="inline-flex items-center gap-1.5 rounded-md border border-zinc-700 bg-zinc-900 hover:bg-zinc-800 px-3 py-1.5 text-xs font-medium text-zinc-200 transition cursor-pointer"
				title="Capture local dogfooding feedback for this screen"
			>
				<span>✎ Feedback</span>
				<span class="rounded bg-zinc-800 px-1.5 py-0.5 text-[10px] text-zinc-400">
					{missionStore.snapshot.feedback_items.length}
				</span>
			</button>
		</div>
	</header>

	{#if missionStore.notice}
		{@const n = missionStore.notice}
		<div class="px-5 pt-3">
			<div
				class="rounded-lg border px-4 py-2.5 text-xs flex items-center justify-between gap-4 {n.tone ===
				'error'
					? 'border-rose-500/40 bg-rose-500/10 text-rose-200'
					: n.tone === 'warn'
						? 'border-amber-500/40 bg-amber-500/10 text-amber-200'
						: n.tone === 'success'
							? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-200'
							: 'border-indigo-500/40 bg-indigo-500/10 text-indigo-200'}"
			>
				<div class="flex flex-wrap items-center gap-2">
					<span class="font-semibold">{n.title}</span>
					{#if n.detail}
						<span class="opacity-85">{n.detail}</span>
					{/if}
					{#if n.copyText}
						<button
							type="button"
							onclick={() => copyText(n.copyText!)}
							class="font-mono bg-zinc-950/70 border border-current/25 rounded px-2 py-0.5 hover:bg-zinc-900 cursor-pointer"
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
		<div class="fixed inset-0 z-50 flex justify-end bg-black/60 backdrop-blur-xs">
			<div
				class="w-full max-w-md bg-zinc-900 border-l border-zinc-800 h-full flex flex-col shadow-2xl"
			>
				<div class="px-5 py-4 border-b border-zinc-800 flex items-center justify-between">
					<div>
						<h2 class="text-sm font-semibold text-white">Local Dogfooding Feedback</h2>
						<p class="text-xs text-zinc-400">Route: <span class="font-mono">{currentRoute}</span></p>
					</div>
					<button
						type="button"
						onclick={() => (feedbackOpen = false)}
						class="text-zinc-400 hover:text-white cursor-pointer"
					>
						✕
					</button>
				</div>

				<form onsubmit={handleSubmitFeedback} class="p-5 border-b border-zinc-800 space-y-3">
					<div class="flex gap-2">
						{#each ['bug', 'feature', 'polish', 'idea'] as kind}
							<button
								type="button"
								onclick={() => (fbKind = kind as FeedbackKind)}
								class="flex-1 rounded-md border px-2 py-1 text-xs capitalize transition cursor-pointer {fbKind ===
								kind
									? 'border-indigo-400 bg-indigo-500/20 text-indigo-200 font-medium'
									: 'border-zinc-700 bg-zinc-950 text-zinc-400 hover:text-zinc-200'}"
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
						class="w-full rounded-md border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm text-zinc-100 placeholder:text-zinc-500 focus:border-indigo-400 focus:outline-none"
					/>
					<textarea
						bind:value={fbNotes}
						rows="3"
						placeholder="Details, friction, or expected behavior..."
						class="w-full rounded-md border border-zinc-700 bg-zinc-950 px-3 py-2 text-xs text-zinc-100 placeholder:text-zinc-500 focus:border-indigo-400 focus:outline-none"
					></textarea>
					<div class="flex items-center justify-between gap-2">
						<button
							type="button"
							onclick={() => copyText(missionStore.getFeedbackMarkdown())}
							class="text-xs text-zinc-400 hover:text-zinc-200 underline cursor-pointer"
						>
							Copy Markdown export
						</button>
						<button
							type="submit"
							class="rounded-md bg-indigo-500 hover:bg-indigo-400 px-3.5 py-1.5 text-xs font-semibold text-white transition cursor-pointer"
						>
							Save Feedback
						</button>
					</div>
				</form>

				<div class="flex-1 overflow-y-auto p-5 space-y-2.5">
					{#each missionStore.snapshot.feedback_items as item (item.id)}
						<div class="rounded-lg border border-zinc-800 bg-zinc-950/70 p-3 space-y-1.5">
							<div class="flex items-center justify-between gap-2">
								<span
									class="rounded bg-zinc-800 px-1.5 py-0.5 text-[10px] uppercase tracking-wide text-indigo-300"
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
									class="rounded border border-zinc-700 bg-zinc-900 px-1.5 py-0.5 text-[11px] text-zinc-300"
								>
									<option value="new">new</option>
									<option value="triaged">triaged</option>
									<option value="promoted">promoted</option>
									<option value="done">done</option>
									<option value="dismissed">dismissed</option>
								</select>
							</div>
							<div class="text-xs font-medium text-zinc-100">{item.title}</div>
							{#if item.notes}
								<p class="text-[11px] text-zinc-400">{item.notes}</p>
							{/if}
							<div class="text-[10px] font-mono text-zinc-500">
								{item.id} · {item.route}
							</div>
						</div>
					{/each}
				</div>
			</div>
		</div>
	{/if}
</div>
