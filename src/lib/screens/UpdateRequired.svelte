<script lang="ts">
	import type { AppState } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import { text } from '$lib/text';

	// With a version, the update found is installed; without one, the server
	// asked for a newer version and none is known yet: the look is made again.
	let { app, version }: { app: AppState; version: string | null } = $props();
</script>

<section class="mx-auto flex w-full max-w-md flex-col gap-6 px-4 py-10" aria-labelledby="update-heading">
	<h1 id="update-heading" class="text-2xl font-extrabold">{text.update.heading}</h1>
	{#if version}
		<p>{text.update.needed(version)}</p>
		<div>
			<Button
				busy={app.installing}
				busyLabel={text.update.busy}
				aria-describedby="update-message"
				onclick={() => app.installUpdate()}>{text.update.button}</Button
			>
			<!-- Always in the page, so that its sentence is read out when it comes. -->
			<p id="update-message" role="alert" class="text-sm font-medium text-error-ink {app.updateMessage ? 'mt-2' : ''}">
				{app.updateMessage}
			</p>
		</div>
	{:else}
		<p>{text.update.server}</p>
		<div>
			<Button
				busy={app.looking}
				busyLabel={text.update.looking}
				aria-describedby="update-message"
				onclick={() => app.lookForUpdate()}>{text.update.again}</Button
			>
			<!-- Always in the page, so that its sentence is read out when it comes. -->
			<p id="update-message" role="status" class="text-sm text-muted {app.lookedAgain && !app.looking ? 'mt-2' : ''}">
				{app.lookedAgain && !app.looking ? text.update.notFound : ''}
			</p>
		</div>
	{/if}
</section>
