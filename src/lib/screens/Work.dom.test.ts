// @vitest-environment jsdom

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
	drives: [],
	searchingDrives: false,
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
	const view: View = { screen: 'work', status: shownStatus, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, root: 'C:\\data', unusable: false } };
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

function button(name: string): HTMLButtonElement {
	const found = [...document.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent!.trim() === name);
	expect(found, name).toBeDefined();
	return found!;
}

/** Lets a press's answers come and be drawn. */
async function settled() {
	for (let i = 0; i < 4; i += 1) await tick();
	flushSync();
}

describe('work_scratch_changed', () => {
	/** Work in the document, with a picker answering `chosen` and a back end that records each folder saved and answers `word`. */
	function openScratch(chosen: string | null, word: string | null = null) {
		const saved: (string | null)[] = [];
		const backend = {
			chooseFolder: async () => chosen,
			setScratchDir: async (dir: string | null) => {
				saved.push(dir);
				return word;
			}
		} as Backend;
		const app = new AppState(backend);
		const view: View = { screen: 'work', status, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, root: 'C:\\data', unusable: false } };
		app.view = view;
		shown = mount(Work, { target: document.body, props: { app, status } });
		flushSync();
		return { saved };
	}

	test('nothing is typed: the card has no field', () => {
		openScratch(null);
		expect(document.querySelector('input')).toBeNull();
		expect(document.getElementById('scratch-root')!.textContent!.trim()).toBe('C:\\data');
	});

	test('change folder… pressed: the folder chosen is saved, once', async () => {
		const { saved } = openScratch('E:\\big');
		button('change folder…').click();
		await settled();
		expect(saved).toEqual(['E:\\big']);
	});

	test('a picker closed without a folder saves nothing', async () => {
		const { saved } = openScratch(null);
		button('change folder…').click();
		await settled();
		expect(saved).toEqual([]);
		expect(document.getElementById('scratch-message')!.textContent!.trim()).toBe('');
	});

	test('a folder refused: the card says why, and the folder shown stays', async () => {
		const { saved } = openScratch('E:\\big', 'unusable');
		button('change folder…').click();
		await settled();
		expect(saved).toEqual(['E:\\big']);
		expect(document.getElementById('scratch-message')!.textContent!.trim()).toBe(
			'that folder cannot be used: it cannot be made or written to, or another copy of the app is using it.'
		);
		expect(document.getElementById('scratch-root')!.textContent!.trim()).toBe('C:\\data');
	});
});

describe('work_drives_pressed', () => {
	const VIDEOS = { locationId: 'b2', name: 'videos', path: null };

	/** Work with one drive not found, a picker answering `chosen` and a back end that records what is asked and answers `word`. */
	function openDrives(chosen: string | null, word: string | null = null) {
		const asked: string[] = [];
		const backend = {
			chooseFolder: async () => chosen,
			setDriveFolder: async (locationId: string, folder: string) => {
				asked.push(`${locationId} ${folder}`);
				return word;
			},
			searchDrives: async () => {
				asked.push('search');
				return true;
			}
		} as Backend;
		const app = new AppState(backend);
		const withDrive = { ...status, drives: [VIDEOS] };
		app.view = { screen: 'work', status: withDrive, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, root: 'C:\\data', unusable: false } };
		shown = mount(Work, { target: document.body, props: { app, status: withDrive } });
		flushSync();
		return { asked };
	}

	test('choose folder: the folder chosen is given for that drive', async () => {
		const { asked } = openDrives('E:\\videos');
		button('choose folder').click();
		await settled();
		expect(asked).toEqual(['b2 E:\\videos']);
		expect(document.getElementById('drive-message-b2')!.textContent!.trim()).toBe('');
	});

	test('a folder of another store: said under the drive', async () => {
		openDrives('E:\\photos', 'other');
		button('choose folder').click();
		await settled();
		expect(document.getElementById('drive-message-b2')!.textContent!.trim()).toBe('that folder is not videos.');
	});

	test('search again asks for a search', async () => {
		const { asked } = openDrives(null);
		button('search again').click();
		await settled();
		expect(asked).toEqual(['search']);
	});
});
