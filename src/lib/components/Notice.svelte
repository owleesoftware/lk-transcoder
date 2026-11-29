<script lang="ts">
	// A message that is not an error: something done, or a warning. The
	// region is always in the page and only its text changes, so a screen
	// reader announces a message when it appears.
	let { kind, message }: { kind: 'ok' | 'warn'; message: string } = $props();

	const looks = {
		ok: 'grain border-positive bg-positive-soft text-positive-ink',
		warn: 'grain border-warning bg-warning-soft text-warning-ink'
	};
</script>

<div role="status">
	{#if message}
		<p class="rounded-md border px-3 py-2 text-sm {looks[kind]}">{message}</p>
	{/if}
</div>
