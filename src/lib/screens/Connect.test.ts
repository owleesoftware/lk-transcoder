import { render } from 'svelte/server';
import { describe, expect, test, vi } from 'vitest';
import { AppState, type Backend } from '$lib/app.svelte';
import Connect from './Connect.svelte';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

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

describe('connect_screen_lightkeeper', () => {
	const SENTENCE = 'The browser could not be opened. Go to app.lkpr.site and open Queue.';

	/** The region under "Get a code in Lightkeeper", and the button. */
	function lightkeeper(app: AppState) {
		const { body } = render(Connect, { props: { app } });
		const region = body.match(/<[a-z]+[^>]*id="lightkeeper-message"[^>]*>([\s\S]*?)<\/[a-z]+>/);
		const button = body.match(/<button[^>]*>(?:(?!<\/button>)[\s\S])*Get a code in Lightkeeper(?:(?!<\/button>)[\s\S])*<\/button>/);
		return { body, region, button: button?.[0] ?? null };
	}

	test('a second button, after Connect, opens Lightkeeper; the hint stays', () => {
		const { body, region, button } = lightkeeper(new AppState(backend));
		expect(button, 'the button is rendered').not.toBeNull();
		expect(button).toContain('type="button"');
		expect(body.indexOf('Get a code in Lightkeeper')).toBeGreaterThan(body.indexOf('type="submit"'));
		expect(body).toContain('Paste the code shown under Queue in Lightkeeper.');
		// The live region is there before it has anything to say.
		expect(region, 'the region is rendered').not.toBeNull();
		expect(region![0]).toContain('role="alert"');
		expect(region![1].replace(/<!--.*?-->/g, '').trim()).toBe('');
	});

	test('a browser that cannot be opened is said; one that opens says nothing', async () => {
		let opens = false;
		const calls: number[] = [];
		const app = new AppState({
			openLightkeeper: async () => {
				calls.push(1);
				return opens;
			}
		} as Backend);
		await app.openLightkeeper();
		expect(calls).toEqual([1]);
		expect(app.lightkeeperMessage).toBe(SENTENCE);
		expect(lightkeeper(app).region![1]).toContain(SENTENCE);
		// A later try that opens it takes the sentence away.
		opens = true;
		await app.openLightkeeper();
		expect(app.lightkeeperMessage).toBe('');
		expect(lightkeeper(app).body).not.toContain(SENTENCE);
	});

	test('open_lightkeeper is called with nothing from the page, and its failure is not swallowed', async () => {
		const { backend } = await import('$lib/backend');
		invoke.mockResolvedValueOnce(null);
		expect(await backend.openLightkeeper()).toBe(true);
		expect(invoke).toHaveBeenLastCalledWith('open_lightkeeper');
		invoke.mockRejectedValueOnce('browser');
		expect(await backend.openLightkeeper()).toBe(false);
		invoke.mockRejectedValueOnce('Command open_lightkeeper not allowed');
		expect(await backend.openLightkeeper()).toBe(false);
	});
});
