<script lang="ts">
	import type { AppState, Status } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import { bytes, text } from '$lib/text';

	let { app, status, version }: { app: AppState; status: Status; version: string } = $props();
</script>

<div class="flex flex-col gap-8">
	<section class="flex flex-col gap-2">
		<h2 class="text-lg font-extrabold">{text.settings.cache}</h2>
		<p class="text-2xl font-bold tabular-nums">{bytes(status.cacheBytes)}</p>
		<p id="cache-hint" class="text-sm text-muted">{text.settings.cacheHint}</p>
		<div>
			<Button
				variant="secondary"
				size="compact"
				busy={app.clearing}
				busyLabel={text.settings.clearing}
				aria-describedby="cache-hint"
				onclick={() => app.clearCache()}>{text.settings.clear}</Button
			>
		</div>
	</section>

	<section class="flex flex-col gap-2">
		<p class="font-bold">{text.settings.version(version)}</p>
		<p class="text-sm text-muted">{text.settings.licence}</p>
	</section>

	<section class="flex flex-col gap-2">
		<div>
			<Button
				variant="danger"
				size="compact"
				busy={app.disconnecting}
				busyLabel={text.settings.disconnecting}
				aria-describedby="disconnect-hint"
				onclick={() => app.disconnect()}>{text.settings.disconnect}</Button
			>
		</div>
		<p id="disconnect-hint" class="text-sm text-muted">{text.settings.disconnectHint}</p>
	</section>
</div>
