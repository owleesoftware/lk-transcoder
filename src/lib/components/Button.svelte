<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLButtonAttributes } from 'svelte/elements';
	import { text } from '$lib/text';

	// A button with a body: something pressed to make a thing happen.
	interface Props extends HTMLButtonAttributes {
		/** A request is running: the button is disabled and shows `busyLabel`. */
		busy?: boolean;
		busyLabel?: string;
		variant?: 'primary' | 'secondary' | 'danger';
		/** `full` spans its container (a form's button); `compact` fits its text (a row's action). */
		size?: 'full' | 'compact';
		/** What a `secondary` button stands on. It takes the other ground, so that it stands off: a card's on the page, the page's on a card. */
		on?: 'page' | 'card';
		children: Snippet;
	}

	let {
		busy = false,
		busyLabel = text.busy,
		variant = 'primary',
		size = 'full',
		on = 'page',
		type = 'button',
		disabled = false,
		children,
		...rest
	}: Props = $props();

	const sizes = {
		full: 'w-full px-5 py-3.5 text-base',
		compact: 'px-4 py-2 text-sm'
	};
	// The hand under the pointer says it can be pressed; a browser gives a button the arrow.
	const shape = $derived(
		`${sizes[size]} cursor-pointer rounded-xl font-bold focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-60`
	);
	const variants = $derived({
		primary: `${shape} lit bg-main text-on-fill hover:brightness-95 disabled:hover:brightness-100`,
		secondary: `${shape} border border-line ${on === 'card' ? 'bg-page' : 'bg-surface'} text-ink hover:border-muted disabled:hover:border-line`,
		danger: `${shape} lit bg-error text-on-deep hover:brightness-95 disabled:hover:brightness-100`
	});
</script>

<button {...rest} {type} disabled={busy || disabled} aria-busy={busy} class={variants[variant]}>
	{#if busy}{busyLabel}{:else}{@render children()}{/if}
</button>
