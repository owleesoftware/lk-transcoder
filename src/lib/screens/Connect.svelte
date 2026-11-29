<script lang="ts">
	import type { AppState } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import Field from '$lib/components/Field.svelte';
	import Notice from '$lib/components/Notice.svelte';
	import { text } from '$lib/text';

	let { app }: { app: AppState } = $props();

	// After a failed connect the field takes the focus, so a screen reader
	// reads it with the message tied to it by `aria-describedby`.
	async function submit(event: SubmitEvent) {
		event.preventDefault();
		await app.connect();
		if (app.message) document.getElementById('code')?.focus();
	}
</script>

<form class="mx-auto flex w-full max-w-md flex-col gap-6 px-4 py-10" onsubmit={submit} novalidate>
	<h1 class="text-2xl font-extrabold">{text.connect.heading}</h1>
	<Notice kind="warn" message={app.notice} />
	<Field
		id="code"
		label={text.connect.label}
		bind:value={app.code}
		mono
		hint={text.connect.hint}
		status={app.message ? 'error' : undefined}
		message={app.message}
		autocomplete="off"
		autocapitalize="off"
		spellcheck={false}
	/>
	<Button type="submit" busy={app.connecting} busyLabel={text.connect.busy}>{text.connect.button}</Button>
</form>
