<script lang="ts">
	import type { AppState, Status } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import Icon from '$lib/components/Icon.svelte';
	import { bytes, text } from '$lib/text';

	// Where the large working files go (the originals downloaded and the
	// job's work folder), on the main screen: its one home. A card that
	// shows the folder in use, whole, also when it is the app's own; how
	// much the app uses there and how much the disk has free; and what can
	// be done about it. Nothing is typed: another folder is chosen in the
	// system's picker.
	let { app, status }: { app: AppState; status: Status } = $props();
</script>

<section class="flex flex-col gap-2.5" aria-labelledby="scratch-heading">
	<h2 id="scratch-heading" class="text-lg font-extrabold">{text.settings.scratch}</h2>
	<div class="rounded-2xl bg-surface p-4">
		<div class="flex items-start gap-3">
			<Icon name="folder" class="mt-px text-muted" />
			<div class="min-w-0">
				<p id="scratch-root" class="font-bold [overflow-wrap:anywhere]">{app.scratch?.root ?? ''}</p>
				{#if !app.scratch?.dir}
					<p class="text-sm text-muted">{text.settings.ownFolder}</p>
				{/if}
			</div>
		</div>
		<dl class="mt-3.5 grid gap-1 border-t border-line pt-3 text-sm">
			<div class="flex justify-between gap-4">
				<dt class="text-muted">{text.settings.used}</dt>
				<dd class="font-bold tabular-nums">{bytes(status.cacheBytes)}</dd>
			</div>
			{#if status.scratchFreeBytes != null}
				<div class="flex justify-between gap-4">
					<dt class="text-muted">{text.settings.free}</dt>
					<dd class="font-bold tabular-nums">{bytes(status.scratchFreeBytes)}</dd>
				</div>
			{/if}
		</dl>
		<div class="mt-4 flex flex-wrap gap-2">
			<Button
				variant="secondary"
				size="compact"
				on="card"
				disabled={app.scratchHeld || app.scratchBusy}
				aria-describedby="scratch-root scratch-message scratch-held"
				onclick={() => app.chooseScratch()}>{text.settings.changeFolder}</Button
			>
			{#if app.scratch?.dir}
				<Button
					variant="secondary"
					size="compact"
					on="card"
					disabled={app.scratchHeld || app.scratchBusy}
					onclick={() => app.useOwnScratch()}>{text.settings.useOwnFolder}</Button
				>
			{/if}
			<div class="ml-auto">
				<Button
					variant="secondary"
					size="compact"
					on="card"
					busy={app.clearing}
					busyLabel={text.settings.clearing}
					onclick={() => app.clearCache()}>{text.settings.clear}</Button
				>
			</div>
		</div>
		<!-- Always in the page, read out when their sentence comes; they take room only then. -->
		<p id="scratch-message" role="alert" class="mt-3 text-sm font-bold text-error-ink empty:mt-0">{app.scratchMessage}</p>
		<p id="scratch-held" role="status" class="mt-3 text-sm text-muted empty:mt-0">{app.scratchHeldMessage}</p>
	</div>
</section>
