<script lang="ts">
	import type { AppState } from '$lib/app.svelte';
	import Button from '$lib/components/Button.svelte';
	import Field from '$lib/components/Field.svelte';
	import Notice from '$lib/components/Notice.svelte';
	import { text } from '$lib/text';

	let { app }: { app: AppState } = $props();

	function submit(event: SubmitEvent) {
		event.preventDefault();
		void app.connect();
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
