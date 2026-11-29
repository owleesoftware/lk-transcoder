<script lang="ts">
	import { DIR_KEYS, type AppState, type DirKey } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import Field from '$lib/components/Field.svelte';
	import { text } from '$lib/text';

	// The two folders of one's own copy of the tools, on the Tools screen and
	// in Settings: each typed (saved when the field is left, or on Enter),
	// chosen with the system's picker, or emptied for the download.
	let { app, disabled = false }: { app: AppState; disabled?: boolean } = $props();

	function onkeydown(key: DirKey, event: KeyboardEvent) {
		if (event.key === 'Enter') void app.commitDir(key);
	}
</script>

<div class="flex flex-col gap-4">
	{#each DIR_KEYS as key (key)}
		<div class="min-w-0">
			<Field
				id="tools-{key}"
				label={text.tools[key]}
				mono
				autocomplete="off"
				autocapitalize="off"
				spellcheck={false}
				{disabled}
				value={app.dirText(key)}
				status={app.dirsMessage ? 'error' : undefined}
				aria-describedby="tools-dirs-message tools-dirs-hint"
				oninput={(event) => app.editDir(key, event.currentTarget.value)}
				onblur={() => app.commitDir(key)}
				onkeydown={(event) => onkeydown(key, event)}
			/>
			<div class="mt-2 flex flex-wrap gap-2">
				<Button variant="secondary" size="compact" {disabled} onclick={() => app.chooseFolder(key)}
					>{text.tools.choose}</Button
				>
				<Button
					variant="secondary"
					size="compact"
					disabled={disabled || !app.tools?.[key]}
					onclick={() => app.useDownload(key)}>{text.tools.useDownload}</Button
				>
			</div>
		</div>
	{/each}
	<p id="tools-dirs-hint" class="text-sm text-muted">{text.tools.dirsHint}</p>
	<!-- Always in the page, so that its sentence is read out when it comes. -->
	<p id="tools-dirs-message" role="alert" class="text-sm font-bold text-error-ink">{app.dirsMessage}</p>
</div>
