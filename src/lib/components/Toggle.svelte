<script lang="ts">
	// A switch between two states. The knob slides across the track as it
	// goes. `label` says what is on when the switch is on. The knob carries
	// no icon here, so its colour alone tells it from the track: grey on the
	// field's ground when off, dark on the main colour when on, both held to
	// 3 to 1 by `Toggle.test.ts`.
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
	class="group relative inline-block h-10 w-[4.5rem] shrink-0 cursor-pointer rounded-full border-[3px] border-line bg-field transition-colors duration-300 hover:border-muted focus-visible:border-focus focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-checked:border-main aria-checked:bg-main aria-checked:hover:border-main-ink aria-checked:focus-visible:border-focus"
>
	<span
		class="absolute top-0 left-0 block size-[2.125rem] rounded-full bg-muted transition-[translate,background-color] duration-500 ease-[cubic-bezier(0.34,1.4,0.64,1)] group-aria-checked:translate-x-8 group-aria-checked:bg-on-fill motion-reduce:transition-none"
	></span>
</button>
