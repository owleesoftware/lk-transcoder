// @vitest-environment jsdom
// Connect in a document: "get a code in lightkeeper" pressed with a code typed.

import { flushSync, mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, test } from 'vitest';
import { AppState, type Backend, type ToolsView, type View } from '$lib/app.svelte';
import Connect from './Connect.svelte';

const READY: ToolsView = { state: 'ready', pins: [], ffmpegDir: null, vipsDir: null, downloadFailed: false };

let shown: ReturnType<typeof mount> | null = null;

afterEach(() => {
	if (shown) unmount(shown);
	shown = null;
	document.body.innerHTML = '';
});

describe('connect_screen_lightkeeper_dom', () => {
	test('the button opens Lightkeeper and leaves the code alone: nothing is sent or checked', async () => {
		const calls: string[] = [];
		const backend = {
			connect: async (code: string) => {
				calls.push(`connect ${code}`);
				return 'invalid_code';
			},
			openLightkeeper: async () => {
				calls.push('openLightkeeper');
				return true;
			}
		} as Backend;
		const app = new AppState(backend);
		const view: View = { screen: 'connect', status: null, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, root: 'C:\\data', unusable: false } };
		app.view = view;
		app.code = 'half a code';
		shown = mount(Connect, { target: document.body, props: { app } });
		flushSync();
		const buttons = [...document.querySelectorAll('button')];
		const button = buttons.find((b) => b.textContent?.includes('get a code in lightkeeper'))!;
		expect(button, 'the button is in the page').toBeTruthy();
		// After Connect in the order of the keyboard.
		expect(buttons.indexOf(button)).toBeGreaterThan(buttons.findIndex((b) => b.textContent?.trim() === 'connect'));
		expect(button.tabIndex).toBe(0);
		button.click();
		await tick();
		flushSync();
		expect(calls).toEqual(['openLightkeeper']);
		expect(document.querySelector<HTMLInputElement>('#code')!.value).toBe('half a code');
		expect(document.querySelector('#code-message')!.textContent).toBe('');
		expect(document.querySelector('#lightkeeper-message')!.textContent?.trim()).toBe('');
	});
});
