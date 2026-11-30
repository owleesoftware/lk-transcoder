<script lang="ts">
	import { LIMIT_KEYS, dirOf, type AppState, type LimitKey, type Status } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import Field from '$lib/components/Field.svelte';
	import Toggle from '$lib/components/Toggle.svelte';
	import ToolFolders from '$lib/components/ToolFolders.svelte';
	import { bytes, text } from '$lib/text';

	let { app, status, version }: { app: AppState; status: Status; version: string } = $props();

	function onkeydown(key: LimitKey, event: KeyboardEvent) {
		if (event.key === 'Enter') void app.commitLimit(key);
	}

	function onScratchKey(event: KeyboardEvent) {
		if (event.key === 'Enter') void app.commitScratch();
	}

	const pins = $derived(app.tools?.pins ?? []);
	/** Some tool is the app's download, which can be fetched again. */
	const downloads = $derived(pins.some((pin) => !app.tools?.[dirOf(pin)]));
</script>

<div class="flex flex-col gap-8">
	{#if pins.length > 0}
		<section class="flex flex-col gap-4" aria-labelledby="tools-part-heading">
			<div class="flex flex-col gap-2">
				<h2 id="tools-part-heading" class="text-lg font-extrabold">{text.settings.tools}</h2>
				{#each pins as pin (pin.name)}
					{@const name = text.tools.names[pin.name] ?? pin.name}
					{@const folder = app.tools?.[dirOf(pin)]}
					<p class="[overflow-wrap:anywhere]">
						{folder ? text.settings.fromFolder(name, folder) : text.settings.downloaded(name, pin.version)}
					</p>
				{/each}
			</div>
			<ToolFolders {app} disabled={app.toolsHeld} />
			{#if downloads}
				<div>
					<Button
						variant="secondary"
						size="compact"
						disabled={app.toolsBusy || app.toolsHeld}
						onclick={() => app.fetchTools()}>{text.settings.downloadAgain}</Button
					>
				</div>
			{/if}
			<!-- Always in the page, read out politely when their sentence comes. -->
			<p id="tools-held" role="status" class="text-sm text-muted">{app.toolsHeldMessage}</p>
			<p id="tools-download-failed" role="status" class="text-sm font-bold text-warning-ink">
				{app.toolsDownloadFailed ? text.settings.downloadFailed : ''}
			</p>
		</section>
	{/if}

	<section class="flex flex-col gap-2">
		<h2 class="text-lg font-extrabold">{text.settings.encoder}</h2>
		<p>
			{status.lookingForGpu
				? text.settings.lookingForGpu
				: status.gpu
					? status.gpuGivenUp && status.limits.gpuFailures
						? text.settings.gpuGivenUp(status.gpu, status.limits.gpuFailures)
						: text.settings.gpuFound(status.gpu)
					: text.settings.noGpu}
		</p>
		{#each status.gpuSkipped as skipped (skipped.name)}
			<p class="text-sm text-muted [overflow-wrap:anywhere]">
				{text.settings.gpuSkipped(skipped.name, skipped.reason)}
			</p>
		{/each}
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

	<section class="flex flex-col gap-4" aria-labelledby="limits-heading">
		<div class="flex flex-col gap-2">
			<h2 id="limits-heading" class="text-lg font-extrabold">{text.settings.limits}</h2>
			<p id="limits-hint" class="text-sm text-muted">{text.settings.limitsHint}</p>
		</div>
		{#each LIMIT_KEYS as key (key)}
			<div>
				<Field
					id="limit-{key}"
					label={text.settings.limitLabels[key]}
					type="text"
					inputmode="numeric"
					autocomplete="off"
					placeholder={text.settings.noLimit}
					value={app.limitText(key)}
					status={app.limitMessage(key) ? 'error' : undefined}
					aria-describedby="limit-{key}-error limits-hint"
					oninput={(event) => app.editLimit(key, event.currentTarget.value)}
					onblur={() => app.commitLimit(key)}
					onkeydown={(event) => onkeydown(key, event)}
				/>
				<p id="limit-{key}-error" class="mt-2 text-sm font-bold text-error-ink" role="alert">
					{app.limitMessage(key)}
				</p>
			</div>
		{/each}
		<p id="limits-message" class="text-sm font-bold text-error-ink" role="alert">
			{app.limitsMessage}
		</p>
	</section>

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

	<section class="flex flex-col gap-2">
		<p class="font-bold">{text.settings.version(version)}</p>
		<p id="licence" class="text-sm text-muted">{text.settings.licence}</p>
		<div>
			<Button
				variant="secondary"
				size="compact"
				aria-describedby="licence"
				onclick={() => app.showLicences()}>{text.settings.showLicences}</Button
			>
		</div>
		<p id="licences-message" class="text-sm font-bold text-error-ink" role="alert">
			{app.licencesMessage}
		</p>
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
