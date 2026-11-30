<script lang="ts">
	import { onMount } from 'svelte';
	import { AppState, type Tab } from '$lib/app.svelte';
	import { backend } from '$lib/backend';
	import Button from '$lib/components/Button.svelte';
	import Connect from '$lib/screens/Connect.svelte';
	import Scratch from '$lib/screens/Scratch.svelte';
	import Settings from '$lib/screens/Settings.svelte';
	import Tools from '$lib/screens/Tools.svelte';
	import UpdateRequired from '$lib/screens/UpdateRequired.svelte';
	import Work from '$lib/screens/Work.svelte';
	import { text } from '$lib/text';

	const app = new AppState(backend);
	let question: HTMLDialogElement | undefined = $state();

	onMount(() => {
		let stop: (() => void) | undefined;
		let gone = false;
		void app.init().then((off) => {
			if (gone) off();
			else stop = off;
		});
		return () => {
			gone = true;
			stop?.();
		};
	});

	$effect(() => {
		if (!question) return;
		if (app.closeAsked && !question.open) question.showModal();
		if (!app.closeAsked && question.open) question.close();
	});

	/** Left and right move between the tabs, as in any tab list. */
	function onTabKey(event: KeyboardEvent) {
		if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
		event.preventDefault();
		const tabs = app.tabs;
		const at = tabs.indexOf(app.tab);
		const next = tabs[(at + (event.key === 'ArrowRight' ? 1 : tabs.length - 1)) % tabs.length];
		app.tab = next;
		document.getElementById(`tab-${next}`)?.focus();
	}

	function tabClass(tab: Tab): string {
		const shape =
			'cursor-pointer rounded-xl px-4 py-2 text-sm font-bold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus';
		return app.tab === tab
			? `${shape} bg-surface text-ink underline decoration-main decoration-[3px] underline-offset-6`
			: `${shape} text-muted hover:text-ink`;
	}
</script>

<main class="min-h-dvh bg-page font-sans text-ink">
	{#if app.page === 'checking'}
		<p class="mx-auto w-full max-w-md px-4 py-10 text-muted" role="status">{text.update.checking}</p>
	{:else if app.page === 'update' && app.required}
		<UpdateRequired {app} version={app.required} />
	{:else if app.page === 'tools'}
		<Tools {app} />
	{:else if app.page === 'connect'}
		<Connect {app} />
	{:else if app.page === 'scratch'}
		<Scratch {app} />
	{:else if app.page === 'work' && app.status && app.view}
		<div class="mx-auto flex w-full max-w-2xl flex-col gap-6 px-4 py-6">
			<div role="tablist" class="flex gap-2" tabindex="-1" onkeydown={onTabKey}>
				{#each app.tabs as tab (tab)}
					<button
						type="button"
						role="tab"
						id="tab-{tab}"
						aria-selected={app.tab === tab}
						aria-controls={app.tab === tab ? `panel-${tab}` : undefined}
						tabindex={app.tab === tab ? 0 : -1}
						class={tabClass(tab)}
						onclick={() => (app.tab = tab)}>{text.tabs[tab]}</button
					>
				{/each}
			</div>
			<div role="tabpanel" id="panel-{app.tab}" aria-labelledby="tab-{app.tab}">
				{#if app.tab === 'work'}
					<Work {app} status={app.status} />
				{:else}
					<Settings {app} status={app.status} version={app.view.version} />
				{/if}
			</div>
		</div>
	{/if}

	<dialog
		bind:this={question}
		aria-labelledby="close-heading"
		class="m-auto w-[min(26rem,calc(100%-2rem))] rounded-2xl bg-surface p-6 text-ink backdrop:bg-scrim/50"
		oncancel={() => app.keepWorking()}
	>
		<h2 id="close-heading" class="text-lg font-extrabold">{text.close.heading}</h2>
		<p class="mt-2 text-sm text-muted">{text.close.body}</p>
		<div class="mt-6 flex flex-wrap justify-end gap-3">
			<Button variant="secondary" size="compact" onclick={() => app.keepWorking()}>{text.close.stay}</Button>
			<Button variant="danger" size="compact" onclick={() => app.quit()}>{text.close.quit}</Button>
		</div>
	</dialog>
</main>
