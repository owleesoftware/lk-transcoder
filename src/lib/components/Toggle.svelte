<script lang="ts">
	// A switch between two states. The knob slides across the track as it
	// goes. `label` says what is on when the switch is on.
	interface Props {
		checked: boolean;
		label: string;
		/** The id of the text that says more about the switch. */
		describedby?: string;
		onchange?: (checked: boolean) => void;
	}

	let { checked = $bindable(), label, describedby, onchange }: Props = $props();

	function flip() {
		checked = !checked;
		onchange?.(checked);
	}
</script>

<button
	type="button"
	role="switch"
	aria-checked={checked}
	aria-label={label}
	aria-describedby={describedby}
	onclick={flip}
	class="group relative inline-block h-10 w-[4.5rem] shrink-0 cursor-pointer rounded-full border-[3px] border-line bg-field transition-colors duration-300 hover:border-muted focus-visible:border-focus focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-checked:bg-main-soft"
>
	<span
		class="absolute top-0 left-0 block size-[2.125rem] rounded-full bg-neutral-soft text-field-ink transition-[translate] duration-500 ease-[cubic-bezier(0.34,1.4,0.64,1)] group-aria-checked:translate-x-8 group-aria-checked:bg-main motion-reduce:transition-none"
	></span>
</button>
