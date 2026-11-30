// @vitest-environment jsdom
// The Work screen in a document: the switch "enabled" pressed as a person
// presses it.

import { flushSync, mount, unmount } from 'svelte';
import { afterEach, describe, expect, test } from 'vitest';
import { AppState, type Backend, type Status, type ToolsView, type View } from '$lib/app.svelte';
import Work from './Work.svelte';

const READY: ToolsView = { state: 'ready', pins: [], ffmpegDir: null, vipsDir: null, downloadFailed: false };

const status: Status = {
	name: 'Studio PC',
	server: 'api.example.org',
	account: 'ana',
	connection: 'online',
	paused: false,
	job: null,
	recent: [],
	cacheBytes: 0,
	scratchFreeBytes: null,
	scratchMissing: false,
	gpu: null,
	lookingForGpu: false,
	gpuGivenUp: false,
	gpuSkipped: [],
	forceSoftware: false,
	limits: {},
	toolsMissing: false
};

let shown: ReturnType<typeof mount> | null = null;

afterEach(() => {
	if (shown) unmount(shown);
	shown = null;
	document.body.innerHTML = '';
});

/** Work in the document showing `paused`, with a back end that records each `setPaused`. */
function open(paused: boolean) {
	const calls: boolean[] = [];
	const backend = {
		setPaused: async (value: boolean) => {
			calls.push(value);
		}
	} as Backend;
	const app = new AppState(backend);
	const shownStatus = { ...status, paused };
	const view: View = { screen: 'work', status: shownStatus, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, unusable: false } };
	app.view = view;
	shown = mount(Work, { target: document.body, props: { app, status: shownStatus } });
	flushSync();
	const button = document.querySelector<HTMLButtonElement>('button[role="switch"]')!;
	return { calls, button };
}

describe('work_screen_enabled_pressed', () => {
	test('turned off, the app is paused', () => {
		const { calls, button } = open(false);
		expect(button.getAttribute('aria-label')).toBe('enabled');
		button.click();
		flushSync();
		expect(calls).toEqual([true]);
	});

	test('turned on, the app takes work again', () => {
		const { calls, button } = open(true);
		button.click();
		flushSync();
		expect(calls).toEqual([false]);
	});
});
