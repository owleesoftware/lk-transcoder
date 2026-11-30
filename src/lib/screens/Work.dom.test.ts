// @vitest-environment jsdom
// The Work screen in a document: the switch "enabled" pressed as a person
// presses it, and the scratch disk's folder typed into one character at a
// time, then left (blur) or confirmed with Enter.

import { flushSync, mount, tick, unmount } from 'svelte';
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
	toolsMissing: false,
	stats: {
		images: { count: 0, originalBytes: 0, variantBytes: 0 },
		videos: { count: 0, originalBytes: 0, variantBytes: 0 }
	}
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

/** Empties the field, then types `text` into it a character at a time. */
function typeInto(field: HTMLInputElement, text: string) {
	field.focus();
	field.value = '';
	field.dispatchEvent(new Event('input', { bubbles: true }));
	flushSync();
	for (const character of text) {
		field.value = field.value + character;
		field.dispatchEvent(new Event('input', { bubbles: true }));
		flushSync();
	}
}

async function leave(field: HTMLInputElement, how: 'blur' | 'enter') {
	if (how === 'blur') field.dispatchEvent(new FocusEvent('blur'));
	else field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
	await tick();
	await Promise.resolve();
	flushSync();
}

describe('work_scratch_typed', () => {
	/** Work in the document, with a back end that records each folder saved and answers `word`. */
	function openScratch(word: string | null = null) {
		const saved: (string | null)[] = [];
		const backend = {
			setScratchDir: async (dir: string | null) => {
				saved.push(dir);
				return word;
			}
		} as Backend;
		const app = new AppState(backend);
		const view: View = { screen: 'work', status, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, unusable: false } };
		app.view = view;
		shown = mount(Work, { target: document.body, props: { app, status } });
		flushSync();
		const field = document.querySelector<HTMLInputElement>('#scratch-dir')!;
		return { saved, field };
	}

	for (const how of ['blur', 'enter'] as const) {
		test(`a folder typed, then ${how}: saved once, trimmed`, async () => {
			const { saved, field } = openScratch();
			typeInto(field, ' E:\\big ');
			expect(saved).toEqual([]);
			await leave(field, how);
			expect(saved).toEqual(['E:\\big']);
		});
	}

	test('a folder refused: the field goes back and says why', async () => {
		const { saved, field } = openScratch('unusable');
		typeInto(field, 'E:\\big');
		await leave(field, 'blur');
		await tick();
		flushSync();
		expect(saved).toEqual(['E:\\big']);
		expect(field.value).toBe('');
		expect(document.getElementById('scratch-message')!.textContent!.trim()).toBe(
			'that folder cannot be used: it cannot be made or written to, or another copy of the app is using it.'
		);
		expect(field.getAttribute('aria-invalid')).toBe('true');
	});
});
