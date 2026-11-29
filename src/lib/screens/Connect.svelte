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
	<div>
		<Field
			id="code"
			label={text.connect.label}
			bind:value={app.code}
			mono
			hint={text.connect.hint}
			status={app.message ? 'error' : undefined}
			aria-describedby="code-message"
			autocomplete="off"
			autocapitalize="off"
			spellcheck={false}
		/>
		<!-- Why connecting failed. The region is always in the page (empty, it
		     takes no room) and only its text changes, so it is read out however
		     the code was sent, Enter in the field included. -->
		<p id="code-message" role="alert" class="text-sm font-medium text-error-ink {app.message ? 'mt-2' : ''}">{app.message}</p>
	</div>
	<Button type="submit" busy={app.connecting} busyLabel={text.connect.busy}>{text.connect.button}</Button>
	<!-- Where a code is made: Lightkeeper's web client, in the browser. Not a
	     submit button: the code typed is left as it is. Its region is always in
	     the page and takes no room until it has a sentence. -->
	<div class="-mt-3 flex flex-col">
		<Button variant="secondary" onclick={() => app.openLightkeeper()}>{text.connect.lightkeeper}</Button>
		<p id="lightkeeper-message" role="alert" class="text-sm font-medium text-error-ink not-empty:mt-2">{app.lightkeeperMessage}</p>
	</div>
</form>
