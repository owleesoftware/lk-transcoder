<script lang="ts">
	import type { AppState, Status } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import Icon from '$lib/components/Icon.svelte';
	import { text } from '$lib/text';

	// The drives the server wants found: where each was found, or a way to
	// point at it. Nothing is typed: a folder is chosen in the system's picker.
	let { app, status }: { app: AppState; status: Status } = $props();

	const missing = $derived(status.drives.some((drive) => !drive.path));
</script>

{#if status.drives.length > 0}
	<section class="flex flex-col gap-2.5" aria-labelledby="drives-heading">
		<h2 id="drives-heading" class="text-lg font-extrabold">{text.drives.heading}</h2>
		<div class="rounded-2xl bg-surface p-4">
			<ul class="flex flex-col divide-y divide-line">
				{#each status.drives as drive (drive.locationId)}
					<li class="flex items-start gap-3 py-3 first:pt-0 last:pb-0">
						<Icon name="folder" class="mt-px text-muted" />
						<div class="min-w-0 flex-1">
							<p class="font-bold [overflow-wrap:anywhere]">
								{drive.path ? text.drives.found(drive.name, drive.path) : text.drives.notFound(drive.name)}
							</p>
							{#if !drive.path}
								<div class="mt-2">
									<Button
										variant="secondary"
										size="compact"
										on="card"
										disabled={app.driveBusy}
										aria-describedby="drive-message-{drive.locationId}"
										onclick={() => app.chooseDriveFolder(drive)}>{text.drives.choose}</Button
									>
								</div>
							{/if}
							<!-- Always in the page, read out when its sentence comes; it takes room only then. -->
							<p id="drive-message-{drive.locationId}" role="alert" class="mt-2 text-sm font-bold text-error-ink empty:mt-0">{app.driveMessage(drive)}</p>
						</div>
					</li>
				{/each}
			</ul>
			{#if missing}
				<div class="mt-4">
					<Button
						variant="secondary"
						size="compact"
						on="card"
						busy={status.searchingDrives}
						busyLabel={text.drives.searching}
						onclick={() => app.searchDrives()}>{text.drives.searchAgain}</Button
					>
				</div>
			{/if}
		</div>
	</section>
{/if}
