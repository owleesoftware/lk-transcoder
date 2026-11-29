<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';

	// One line of text with its label: the label above, in bold, then a soft
	// block with room in it. `status` puts
	// a solid edge and a glow of that colour around the block, and `message`
	// says why underneath. Everything else goes to the input as written.
	interface Props extends Omit<HTMLInputAttributes, 'class' | 'value'> {
		label: string;
		/** Keep the label for screen readers only, where the field says what it is by itself. */
		hideLabel?: boolean;
		id: string;
		value?: string;
		/** Text under the field, always there. */
		hint?: string;
		status?: 'error' | 'warning' | 'positive';
		/** Text under the field about its status. */
		message?: string;
		/** Set the text in the monospace face, for keys and addresses of machines. */
		mono?: boolean;
	}

	let {
		label,
		hideLabel = false,
		id,
		value = $bindable(''),
		hint = '',
		status,
		message = '',
		mono = false,
		'aria-describedby': describedBy,
		'aria-invalid': invalid,
		...rest
	}: Props = $props();

	const hintId = $derived(hint ? `${id}-hint` : undefined);
	const messageId = $derived(message ? `${id}-message` : undefined);
	const described = $derived([describedBy, messageId, hintId].filter(Boolean).join(' ') || undefined);

	const inks = { error: 'text-error-ink', warning: 'text-warning-ink', positive: 'text-positive-ink' };
</script>

<div>
	<label for={id} class={hideLabel ? 'sr-only' : 'block text-base font-bold'}>{label}</label>
	<div class="field flex items-center gap-3 {hideLabel ? '' : 'mt-2'}" data-status={status}>
		<input
			{id}
			bind:value
			aria-invalid={invalid ?? (status === 'error' ? true : undefined)}
			aria-describedby={described}
			class="min-w-0 flex-1 bg-transparent text-field-ink outline-none placeholder:text-placeholder {mono ? 'font-mono' : ''}"
			{...rest}
		/>
	</div>
	{#if message}
		<p id={messageId} class="mt-2 flex items-start gap-1.5 text-sm font-medium {status ? inks[status] : 'text-muted'}">
			<span class="min-w-0">{message}</span>
		</p>
	{/if}
	{#if hint}
		<p id={hintId} class="mt-2 text-sm text-muted">{hint}</p>
	{/if}
</div>
