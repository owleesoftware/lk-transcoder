// @vitest-environment jsdom
// The fields of Limits in a document, typed into one character at a time as a
// person types, then left (blur) or confirmed with Enter.

import { flushSync, mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, test } from 'vitest';
import { AppState, type Backend, type Limits, type Status, type ToolsView, type View } from '$lib/app.svelte';
import Settings from './Settings.svelte';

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
	limits: { maxMegapixels: 50 },
	toolsMissing: false
};

let shown: ReturnType<typeof mount> | null = null;

afterEach(() => {
	if (shown) unmount(shown);
	shown = null;
	document.body.innerHTML = '';
});

/** Settings in the document, with a back end that records each save. */
function open() {
	const saves: Limits[] = [];
	const backend = {
		setLimits: async (limits: Limits) => {
			saves.push(limits);
			return true;
		}
	} as Backend;
	const app = new AppState(backend);
	const view: View = { screen: 'work', status, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, unusable: false } };
	app.view = view;
	shown = mount(Settings, { target: document.body, props: { app, status, version: '0.1.0' } });
	flushSync();
	const field = document.querySelector<HTMLInputElement>('#limit-maxMegapixels')!;
	return { saves, field };
}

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

function lineUnder(field: HTMLInputElement): string {
	return document.getElementById(`${field.id}-error`)!.textContent!.trim();
}

describe('settings_limits_typed', () => {
	test('a field is text, read by a keypad of numbers, never filled in by the browser', () => {
		const { field } = open();
		expect(field.type).toBe('text');
		expect(field.getAttribute('inputmode')).toBe('numeric');
		expect(field.getAttribute('autocomplete')).toBe('off');
		expect(field.labels![0].textContent).toBe('largest picture (megapixels)');
	});

	for (const bad of ['-3', '2.5', '1e3', '0', '1000001', 'twelve']) {
		for (const how of ['blur', 'enter'] as const) {
			test(`"${bad}" then ${how}: nothing is saved, the field goes back and says why`, async () => {
				const { saves, field } = open();
				typeInto(field, bad);
				expect(field.value).toBe(bad);
				await leave(field, how);
				expect(saves).toEqual([]);
				expect(field.value).toBe('50');
				expect(lineUnder(field)).toBe('enter a whole number, or leave it empty.');
				expect(field.getAttribute('aria-invalid')).toBe('true');
			});
		}
	}

	test('spaces around a whole number are trimmed, and it is saved', async () => {
		const { saves, field } = open();
		typeInto(field, ' 12 ');
		await leave(field, 'blur');
		expect(saves).toHaveLength(1);
		expect(saves[0].maxMegapixels).toBe(12);
		expect(field.value).toBe('12');
		expect(lineUnder(field)).toBe('');
	});

	test('an emptied field is saved as no limit', async () => {
		const { saves, field } = open();
		typeInto(field, '');
		await leave(field, 'enter');
		expect(saves).toHaveLength(1);
		expect(saves[0].maxMegapixels).toBeNull();
		expect(field.value).toBe('');
		expect(field.placeholder).toBe('no limit');
		expect(lineUnder(field)).toBe('');
	});
});

describe('settings_scratch_typed', () => {
	/** Settings in the document, with a back end that records each folder saved and answers `word`. */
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
		shown = mount(Settings, { target: document.body, props: { app, status, version: '0.1.0' } });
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
