<script lang="ts">
	import type { AppState, Status } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import Field from '$lib/components/Field.svelte';
	import { bytes, text } from '$lib/text';

	// Where the large working files go (the originals downloaded and the
	// job's work folder), how much of that disk they use and how much is
	// free, on the main screen: its one home.
	let { app, status }: { app: AppState; status: Status } = $props();

	function onScratchKey(event: KeyboardEvent) {
		if (event.key === 'Enter') void app.commitScratch();
	}
</script>

<section class="flex flex-col gap-4" aria-labelledby="scratch-heading">
	<div class="flex flex-col gap-2">
		<h2 id="scratch-heading" class="text-lg font-extrabold">{text.settings.scratch}</h2>
		<p id="scratch-hint" class="text-sm text-muted">{text.settings.scratchHint}</p>
	</div>
	<div class="min-w-0">
		<Field
			id="scratch-dir"
			label={text.settings.scratchDir}
			mono
			autocomplete="off"
			autocapitalize="off"
			spellcheck={false}
			disabled={app.scratchHeld}
			value={app.scratchText}
			status={app.scratchMessage ? 'error' : undefined}
			aria-describedby="scratch-message scratch-dir-hint scratch-change"
			oninput={(event) => app.editScratch(event.currentTarget.value)}
			onblur={() => app.commitScratch()}
			onkeydown={onScratchKey}
		/>
		<div class="mt-2 flex flex-wrap gap-2">
			<Button
				variant="secondary"
				size="compact"
				disabled={app.scratchHeld || app.scratchBusy}
				onclick={() => app.chooseScratch()}>{text.tools.choose}</Button
			>
			<Button
				variant="secondary"
				size="compact"
				disabled={app.scratchHeld || app.scratchBusy || !app.scratch?.dir}
				onclick={() => app.useOwnScratch()}>{text.settings.useOwnFolder}</Button
			>
		</div>
	</div>
	<div class="flex flex-col gap-1">
		<p id="scratch-dir-hint" class="text-sm text-muted">{text.settings.scratchDirHint}</p>
		<p id="scratch-change" class="text-sm text-muted">{text.settings.scratchChange}</p>
	</div>
	<!-- Always in the page, read out when their sentence comes. -->
	<p id="scratch-message" role="alert" class="text-sm font-bold text-error-ink">{app.scratchMessage}</p>
	<p id="scratch-held" role="status" class="text-sm text-muted">{app.scratchHeldMessage}</p>
	<div>
		<p class="text-2xl font-bold tabular-nums">{text.settings.used(bytes(status.cacheBytes))}</p>
		{#if status.scratchFreeBytes != null}
			<p class="text-sm text-muted tabular-nums">{text.settings.free(bytes(status.scratchFreeBytes))}</p>
		{/if}
	</div>
	<div>
		<Button
			variant="secondary"
			size="compact"
			busy={app.clearing}
			busyLabel={text.settings.clearing}
			aria-describedby="scratch-hint"
			onclick={() => app.clearCache()}>{text.settings.clear}</Button
		>
	</div>
</section>
