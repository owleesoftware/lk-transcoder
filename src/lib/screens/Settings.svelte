<script lang="ts">
	import type { AppState, Status } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import Toggle from '$lib/components/Toggle.svelte';
	import { bytes, text } from '$lib/text';

	let { app, status, version }: { app: AppState; status: Status; version: string } = $props();
</script>

<div class="flex flex-col gap-8">
	<section class="flex flex-col gap-2">
		<h2 class="text-lg font-extrabold">{text.settings.encoder}</h2>
		<p>
			{status.lookingForGpu
				? text.settings.lookingForGpu
				: status.gpu
					? status.gpuGivenUp
						? text.settings.gpuGivenUp(status.gpu)
						: text.settings.gpuFound(status.gpu)
					: text.settings.noGpu}
		</p>
		<div class="mt-2 flex items-center gap-4">
			<Toggle
				checked={app.forceSoftware}
				label={text.settings.forceSoftware}
				describedby="software-message"
				onchange={(on) => app.setForceSoftware(on)}
			/>
			<p class="min-w-0 font-bold" aria-hidden="true">{text.settings.forceSoftware}</p>
		</div>
		<p id="software-message" class="text-sm font-bold text-error-ink" role="alert">
			{app.forceSoftwareMessage}
		</p>
	</section>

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
