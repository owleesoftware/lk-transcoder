import { render } from 'svelte/server';
import { describe, expect, test } from 'vitest';
import { AppState, type Backend } from '$lib/app.svelte';
import Connect from './Connect.svelte';

const backend = {} as Backend;

/** The region that says why connecting failed, and the code field. */
function parts(app: AppState) {
	const { body } = render(Connect, { props: { app } });
	const region = body.match(/<[a-z]+[^>]*id="code-message"[^>]*>([\s\S]*?)<\/[a-z]+>/);
	const input = body.match(/<input[^>]*id="code"[^>]*>/);
	return { region, input: input?.[0] ?? '' };
}

describe('connect_screen', () => {
	test('the live region is in the page before any message', () => {
		const { region, input } = parts(new AppState(backend));
		expect(region, 'the region is rendered').not.toBeNull();
		expect(region![0]).toContain('role="alert"');
		expect(region![1].replace(/<!--.*?-->/g, '').trim()).toBe('');
		expect(input).toMatch(/aria-describedby="[^"]*code-message/);
	});

	test('the message is said in that region, tied to the field', () => {
		const app = new AppState(backend);
		app.connectError = 'invalid_code';
		const { region, input } = parts(app);
		expect(region![1]).toContain('This code is not valid or has been used.');
		expect(input).toMatch(/aria-describedby="[^"]*code-message/);
		expect(input).toContain('aria-invalid="true"');
	});
});
