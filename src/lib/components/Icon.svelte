<script lang="ts">
	// The app's few small pictures, drawn here: a picture, a strip of film
	// and a folder, each a line drawing in a square of 24. One takes the
	// colour of the text around it, and is decoration beside words that
	// already say it, so a screen reader passes over it.
	interface Props {
		name: 'images' | 'videos' | 'folder';
		class?: string;
	}

	let { name, class: classes = '' }: Props = $props();
</script>

<svg
	viewBox="0 0 24 24"
	fill="none"
	stroke="currentColor"
	stroke-width="1.75"
	stroke-linecap="round"
	stroke-linejoin="round"
	aria-hidden="true"
	class="size-[1.375rem] shrink-0 {classes}"
>
	{#if name === 'images'}
		<rect x="3" y="4" width="18" height="16" rx="3" />
		<circle cx="9" cy="10" r="1.75" />
		<path d="m4 18 5.5-5.5 3.5 3.5 2.5-2.5L20 18" />
	{:else if name === 'videos'}
		<rect x="3" y="4" width="18" height="16" rx="3" />
		<path d="M7.5 4v16M16.5 4v16M3 9.5h4.5M3 14.5h4.5M16.5 9.5H21M16.5 14.5H21" />
	{:else}
		<path
			d="M3 7.5A2.5 2.5 0 0 1 5.5 5h3.6a2 2 0 0 1 1.5.7l1 1.1a2 2 0 0 0 1.5.7h5.4A2.5 2.5 0 0 1 21 10v6.5a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 3 16.5z"
		/>
	{/if}
</svg>
