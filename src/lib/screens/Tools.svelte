<script lang="ts">
	import type { AppState } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import ToolFolders from '$lib/components/ToolFolders.svelte';
	import { text } from '$lib/text';

	// Shown while the tools are not ready: what will be downloaded, from whom,
	// under which licence, how large, and one button; or folders of one's own.
	let { app }: { app: AppState } = $props();

	const tools = $derived(app.tools);
	const downloading = $derived(tools?.state === 'downloading');
	/** A folder of one's own is set: its fields stay while it is looked at, so that it can be changed. */
	const ownFolder = $derived(Boolean(tools?.ffmpegDir || tools?.vipsDir));
</script>

<section class="mx-auto flex w-full max-w-md flex-col gap-6 px-4 py-10" aria-labelledby="tools-heading">
	{#if tools?.state === 'checking'}
		<p class="text-muted" role="status">{text.tools.checking}</p>
	{:else if tools}
		<h1 id="tools-heading" class="text-2xl font-extrabold">{text.tools.heading}</h1>
		<p>{text.tools.body(app.toolsToDownload ? app.toolsMegabytes : null)}</p>
		<ul class="flex flex-col gap-2 text-sm text-muted">
			{#each tools.pins as pin (pin.name)}
				<li class="[overflow-wrap:anywhere]">
					{text.tools.pin(text.tools.names[pin.name] ?? pin.name, pin.version, pin.licence, pin.from)}
				</li>
			{/each}
		</ul>
		{#if downloading}
			<div class="flex flex-col gap-2">
				<p id="tools-progress" class="font-bold tabular-nums">{text.tools.downloading(app.toolsPercent)}</p>
				<progress class="h-3 w-full accent-main" max="100" value={app.toolsPercent} aria-labelledby="tools-progress"
				></progress>
			</div>
			<Button variant="secondary" onclick={() => app.cancelFetchTools()}>{text.tools.cancel}</Button>
		{:else if app.toolsToDownload}
			<Button disabled={app.toolsBusy || app.toolsHeld} onclick={() => app.fetchTools()}>
				{tools.state === 'failed' ? text.tools.tryAgain : text.tools.download}
			</Button>
		{/if}
	{/if}
	<!-- Why the tools are not ready, and why they cannot be changed now. Always
	     in the page and only their text changes, so that it is read out when
	     it comes. Empty, they take no room and add no gap: the group cancels
	     the column's gap before it, and a region takes one back only once it
	     has a sentence. -->
	<div id="tools-live" class="-mt-6 flex flex-col">
		<p id="tools-message" role="alert" class="text-sm font-bold text-error-ink not-empty:mt-6">{app.toolsMessage}</p>
		<p id="tools-held" role="status" class="text-sm text-muted not-empty:mt-6">{app.toolsHeldMessage}</p>
	</div>
	{#if tools && (tools.state !== 'checking' || ownFolder) && !downloading}
		<div class="flex flex-col gap-4">
			<div>
				<Button
					variant="secondary"
					size="compact"
					aria-expanded={app.foldersOpen}
					aria-controls="tools-folders"
					onclick={() => app.toggleFolders()}>{text.tools.haveThem}</Button
				>
			</div>
			<div id="tools-folders">
				{#if app.foldersOpen}
					<ToolFolders {app} disabled={app.toolsHeld} />
				{/if}
			</div>
		</div>
	{/if}
</section>
