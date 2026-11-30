import { createRawSnippet } from 'svelte';
import { render } from 'svelte/server';
import { describe, expect, test } from 'vitest';
import Button from './Button.svelte';

const children = createRawSnippet(() => ({ render: () => '<span>save</span>' }));
const classesOf = (variant: 'primary' | 'secondary' | 'danger') =>
	/<button[^>]*class="([^"]*)"/.exec(render(Button, { props: { variant, children } }).body)![1].split(/\s+/);

describe('button', () => {
	test('the main button is the main colour, lit at its ends, with black words', () => {
		expect(classesOf('primary')).toEqual(expect.arrayContaining(['lit', 'bg-main', 'text-on-fill']));
	});

	test('the button for what cannot be taken back is the deep red, lit at its ends, with white words', () => {
		expect(classesOf('danger')).toEqual(expect.arrayContaining(['lit', 'bg-error', 'text-on-deep']));
	});

	test('the second button has no fill', () => {
		expect(classesOf('secondary')).not.toContain('lit');
	});
});
