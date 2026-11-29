<script lang="ts">
	import type { AppState } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import { text } from '$lib/text';

	let { app, version }: { app: AppState; version: string } = $props();
</script>

<section class="mx-auto flex w-full max-w-md flex-col gap-6 px-4 py-10" aria-labelledby="update-heading">
	<h1 id="update-heading" class="text-2xl font-extrabold">{text.update.heading}</h1>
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
</section>
