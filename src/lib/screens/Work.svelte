<script lang="ts">
	import type { AppState, Counts, Finished, Status } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import ScratchDisk from '$lib/components/ScratchDisk.svelte';
	import Toggle from '$lib/components/Toggle.svelte';
	import { bytes, connectionText, grouped, reasonText, stageText, text } from '$lib/text';

	let { app, status }: { app: AppState; status: Status } = $props();

	// The light before the words that say how the connection stands. Online
	// is the main green and glows; the other two are still. The words say it
	// all, so the light is hidden from a screen reader.
	const lights: Record<string, string> = {
		online: 'bg-main text-main shadow-[0_0_0.6rem_0.1rem_currentColor] animate-glow motion-reduce:animate-none',
		connecting: 'bg-neutral',
		unreachable: 'bg-warning'
	};

	function result(finished: Finished): string {
		if (finished.result === 'done') {
			if (!finished.encoder) return text.work.done;
			return text.work.doneBy(
				finished.encoder === 'software' ? text.work.software : finished.encoder
			);
		}
		if (finished.result === 'cancelled') return text.work.cancelled;
		return text.work.failed(reasonText(finished.reason ?? ''));
	}

	/** The line of "processed" for one kind. */
	function processed(say: typeof text.work.images, counts: Counts): string {
		return say(grouped(counts.count), counts.count === 1, bytes(counts.originalBytes), bytes(counts.variantBytes));
	}
</script>

<div class="flex flex-col gap-6">
	<header>
		{#if status.name}
			<h1 class="text-2xl font-extrabold [overflow-wrap:anywhere]">{status.name}</h1>
		{/if}
		<p class="mt-1 text-sm text-muted [overflow-wrap:anywhere]">
			{text.work.connectedTo(status.server, status.account)}
		</p>
		<p class="mt-2 flex items-center gap-2.5 text-base font-bold" role="status">
			{#if lights[status.connection]}
				<span
					aria-hidden="true"
					data-light={status.connection}
					class="size-2.5 shrink-0 rounded-full {lights[status.connection]}"
				></span>
			{/if}
			{connectionText(status.connection)}
		</p>
	</header>

	<div class="flex items-center gap-4">
		<!-- On while the app takes new work; the back end keeps `paused`. -->
		<Toggle
			checked={!status.paused}
			label={text.work.enabled}
			describedby="enabled-hint"
			onchange={(enabled) => app.setPaused(!enabled)}
		/>
		<div class="min-w-0">
			<p class="font-bold" aria-hidden="true">{text.work.enabled}</p>
			<p id="enabled-hint" class="text-sm text-muted">
				{status.paused ? text.work.pausedHint : text.work.enabledHint}
			</p>
		</div>
	</div>

	<section class="rounded-2xl bg-surface p-4">
		{#if status.job}
			{@const job = status.job}
			<p class="font-bold [overflow-wrap:anywhere]">{job.file}</p>
			<p class="text-sm text-muted [overflow-wrap:anywhere]">{job.recipe}</p>
			<div class="mt-3 flex items-center gap-3">
				<span class="w-28 shrink-0 text-sm font-bold">{stageText(job.stage)}</span>
				<progress
					class="h-3 min-w-0 flex-1 appearance-none overflow-hidden rounded-full bg-neutral-soft [&::-moz-progress-bar]:bg-main [&::-webkit-progress-bar]:bg-neutral-soft [&::-webkit-progress-value]:bg-main"
					max="100"
					value={job.percent}
					aria-label={text.work.progress(job.file)}
				></progress>
				<span class="w-12 shrink-0 text-right text-sm tabular-nums">{text.work.percent(job.percent)}</span>
			</div>
		{:else}
			<p class="text-muted">{text.work.nothing}</p>
		{/if}
	</section>

	<section class="flex flex-col gap-1" aria-labelledby="processed-heading">
		<h2 id="processed-heading" class="text-lg font-extrabold">{text.work.processed}</h2>
		<p class="tabular-nums">{processed(text.work.images, status.stats.images)}</p>
		<p class="tabular-nums">{processed(text.work.videos, status.stats.videos)}</p>
	</section>

	{#if status.recent.length > 0}
		<section>
			<h2 class="text-lg font-extrabold">{text.work.recent}</h2>
			<ul class="mt-2 flex flex-col divide-y divide-line">
				{#each status.recent as finished, i (i)}
					<li class="py-2">
						<p class="font-bold [overflow-wrap:anywhere]">{finished.file}</p>
						<p class="text-sm text-muted [overflow-wrap:anywhere]">{finished.recipe}</p>
						<p class="text-sm font-bold {finished.result === 'failed' ? 'text-error-ink' : ''}">
							{result(finished)}
						</p>
						{#if finished.detail}
							<p class="text-sm text-muted [overflow-wrap:anywhere]">{finished.detail}</p>
						{/if}
					</li>
				{/each}
			</ul>
		</section>
	{/if}

	<ScratchDisk {app} {status} />

	<section class="flex flex-col gap-2" aria-label={text.update.check}>
		<p class="font-bold">{text.settings.version(app.view?.version ?? '')}</p>
		<div>
			<Button
				variant="secondary"
				size="compact"
				busy={app.lookingForUpdates}
				busyLabel={text.update.looking}
				aria-describedby="updates-message"
				onclick={() => app.checkForUpdates()}>{text.update.check}</Button
			>
		</div>
		<!-- Always in the page, so that their sentences are read out when they come. -->
		<p id="updates-message" role="status" class="text-sm">{app.updatesMessage}</p>
		{#if app.newer}
			<div>
				<Button
					size="compact"
					busy={app.installing}
					busyLabel={text.update.busy}
					aria-describedby="updates-job updates-install-message"
					onclick={() => app.installUpdate()}>{text.update.button}</Button
				>
			</div>
		{/if}
		<p id="updates-job" role="status" class="text-sm text-muted">{app.updateJobMessage}</p>
		<p id="updates-install-message" role="alert" class="text-sm font-bold text-error-ink">{app.updateMessage}</p>
	</section>
</div>
