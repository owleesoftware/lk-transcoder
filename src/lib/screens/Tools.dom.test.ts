// @vitest-environment jsdom
// The Tools screen in a document: the folder fields opened and used by
// keyboard, and the live region in the page before its sentence comes.

import { flushSync, mount, tick, unmount } from 'svelte';
import { afterEach, describe, expect, test } from 'vitest';
import { AppState, type Backend, type ToolsView, type View } from '$lib/app.svelte';
import Tools from './Tools.svelte';

const PINS = [
	{ name: 'ffmpeg', version: '9.1', licence: 'GNU GPL, version 3 or later', from: 'github.com/a/ffmpeg.zip' },
	{ name: 'libvips', version: '8.18.8', licence: 'GNU LGPL, version 2.1 or later', from: 'github.com/b/vips.zip' }
];

let shown: ReturnType<typeof mount> | null = null;

afterEach(() => {
	if (shown) unmount(shown);
	shown = null;
	document.body.innerHTML = '';
});

function viewOf(state: object): View {
	const tools = { pins: PINS, ffmpegDir: null, vipsDir: null, downloadFailed: false, ...state } as ToolsView;
	return { screen: 'connect', status: null, version: '0.1.0', notice: null, tools };
}

function open(state: object) {
	const calls: string[] = [];
	const backend = {
		fetchTools: async () => {
			calls.push('fetchTools');
			return null;
		},
		cancelFetchTools: async () => {
			calls.push('cancelFetchTools');
		},
		setToolsDirs: async (ffmpegDir: string | null, vipsDir: string | null) => {
			calls.push(`setToolsDirs ${ffmpegDir} ${vipsDir}`);
			return null;
		},
		chooseFolder: async () => {
			calls.push('chooseFolder');
			return null;
		}
	} as Backend;
	const app = new AppState(backend);
	app.view = viewOf(state);
	shown = mount(Tools, { target: document.body, props: { app } });
	flushSync();
	return { app, calls };
}

function button(name: string): HTMLButtonElement {
	const found = [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === name);
	expect(found, name).toBeDefined();
	return found!;
}

const MISSING = { state: 'missing', reason: null, name: null, bytes: 1_000_000 };

describe('tools_screen_in_a_document', () => {
	test('Download is a button pressed by keyboard', () => {
		const { calls } = open(MISSING);
		const download = button('Download');
		download.focus();
		expect(document.activeElement).toBe(download);
		download.click();
		expect(calls).toEqual(['fetchTools']);
	});

	test('"I have them already" opens the fields, and a folder typed is saved on Enter', async () => {
		const { calls } = open(MISSING);
		const toggle = button('I have them already');
		expect(toggle.getAttribute('aria-expanded')).toBe('false');
		toggle.click();
		flushSync();
		expect(toggle.getAttribute('aria-expanded')).toBe('true');
		const field = document.querySelector<HTMLInputElement>('#tools-ffmpegDir')!;
		expect(field.labels![0].textContent).toBe('Folder with ffmpeg.exe and ffprobe.exe');
		expect(toggle.getAttribute('aria-controls')).toBe(document.getElementById('tools-folders')!.id);
		field.value = 'C:\\ffmpeg';
		field.dispatchEvent(new Event('input', { bubbles: true }));
		field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
		await tick();
		await Promise.resolve();
		expect(calls).toEqual(['setToolsDirs C:\\ffmpeg null']);
		button('Choose folder…').click();
		await tick();
		expect(calls).toContain('chooseFolder');
	});

	test('the live region is in the page before its sentence', async () => {
		const { app } = open({ state: 'downloading', done: 0, total: 1 });
		const region = document.getElementById('tools-message')!;
		expect(region.getAttribute('role')).toBe('alert');
		expect(region.textContent!.trim()).toBe('');
		button('Cancel').click();
		app.view = viewOf({ state: 'failed', reason: 'unreachable' });
		flushSync();
		expect(document.getElementById('tools-message')).toBe(region);
		expect(region.textContent!.trim()).toBe('The download failed. Check the connection and try again.');
		const progress = document.querySelector('progress');
		expect(progress).toBeNull();
	});

	test('the progress bar is a progress bar with a label', () => {
		open({ state: 'downloading', done: 1, total: 4 });
		const progress = document.querySelector('progress')!;
		expect(progress.value).toBe(25);
		const label = document.getElementById(progress.getAttribute('aria-labelledby')!)!;
		expect(label.textContent!.trim()).toBe('Downloading… 25%');
	});
});

describe('tools_screen_busy', () => {
	test('Download is disabled while a download is asked for', async () => {
		const { app } = open(MISSING);
		const download = button('Download');
		expect(download.disabled).toBe(false);
		const asked = app.fetchTools();
		flushSync();
		expect(download.disabled).toBe(true);
		await asked;
		flushSync();
		expect(download.disabled).toBe(false);
	});
});
