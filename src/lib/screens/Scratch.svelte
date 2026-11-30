<script lang="ts">
	import type { AppState } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import { text } from '$lib/text';

	// Shown in place of Work while the scratch folder kept cannot be made or
	// written to: no engine runs, and the app never falls back to its own
	// folder by itself (the person chose another drive for a reason).
	let { app }: { app: AppState } = $props();
</script>

<section class="mx-auto flex w-full max-w-md flex-col gap-6 px-4 py-10" aria-labelledby="scratch-screen-heading">
	<h1 id="scratch-screen-heading" class="text-2xl font-extrabold">{text.scratch.heading}</h1>
	<p class="[overflow-wrap:anywhere]">{text.scratch.body(app.scratch?.dir ?? '')}</p>
	<div class="flex flex-col gap-3">
		<Button disabled={app.scratchBusy} onclick={() => app.retryScratch()}>{text.scratch.tryAgain}</Button>
		<Button variant="secondary" disabled={app.scratchBusy} onclick={() => app.chooseScratch()}
			>{text.scratch.chooseAnother}</Button
		>
		<Button variant="secondary" disabled={app.scratchBusy} onclick={() => app.useOwnScratch()}
			>{text.settings.useOwnFolder}</Button
		>
	</div>
	<!-- Always in the page, so that its sentence is read out when it comes. -->
	<p id="scratch-screen-message" role="alert" class="-mt-3 text-sm font-bold text-error-ink">{app.scratchMessage}</p>
</section>
