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
	return { screen: 'connect', status: null, version: '0.1.0', notice: null, tools, scratch: { dir: null, root: 'C:\\data', unusable: false } };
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
			return true;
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
		const download = button('download');
		download.focus();
		expect(document.activeElement).toBe(download);
		download.click();
		expect(calls).toEqual(['fetchTools']);
	});

	test('"use my own copies" opens the fields, and a folder typed is saved on Enter', async () => {
		const { calls } = open(MISSING);
		const toggle = button('use my own copies');
		expect(toggle.getAttribute('aria-expanded')).toBe('false');
		toggle.click();
		flushSync();
		expect(toggle.getAttribute('aria-expanded')).toBe('true');
		const field = document.querySelector<HTMLInputElement>('#tools-ffmpegDir')!;
		expect(field.labels![0].textContent).toBe('folder with ffmpeg.exe and ffprobe.exe');
		expect(toggle.getAttribute('aria-controls')).toBe(document.getElementById('tools-folders')!.id);
		field.value = 'C:\\ffmpeg';
		field.dispatchEvent(new Event('input', { bubbles: true }));
		field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
		await tick();
		await Promise.resolve();
		expect(calls).toEqual(['setToolsDirs C:\\ffmpeg null']);
		button('choose folder…').click();
		await tick();
		expect(calls).toContain('chooseFolder');
	});

	test('the live region is in the page before its sentence', async () => {
		const { app } = open({ state: 'downloading', done: 0, total: 1 });
		const region = document.getElementById('tools-message')!;
		expect(region.getAttribute('role')).toBe('alert');
		expect(region.textContent!.trim()).toBe('');
		button('cancel').click();
		app.view = viewOf({ state: 'failed', reason: 'unreachable' });
		flushSync();
		expect(document.getElementById('tools-message')).toBe(region);
		expect(region.textContent!.trim()).toBe('the download failed. check the connection and try again.');
		const progress = document.querySelector('progress');
		expect(progress).toBeNull();
	});

	test('the two live regions are one group that adds no gap while empty', () => {
		open(MISSING);
		const section = document.querySelector('section')!;
		const group = document.getElementById('tools-live')!;
		expect(group.parentElement).toBe(section);
		// Both regions are in the group, in the page and empty.
		for (const id of ['tools-message', 'tools-held']) {
			const region = document.getElementById(id)!;
			expect(region.parentElement, id).toBe(group);
			expect(region.textContent, id).toBe('');
			expect(region.matches(':empty'), id).toBe(true);
		}
		// One item of the section's column between Download and "I have them
		// already", not two: the group cancels the section's gap before it,
		// and a region takes a gap back only once it has a sentence.
		const items = [...section.children].map((e) => e.id || e.tagName.toLowerCase());
		expect(items.filter((i) => i === 'tools-message' || i === 'tools-held')).toEqual([]);
		expect(items.indexOf('tools-live')).toBe(items.indexOf('button') + 1);
		expect(group.classList).toContain('-mt-6');
		for (const region of group.children) expect(region.classList).toContain('not-empty:mt-6');
	});

	test('the progress bar is a progress bar with a label', () => {
		open({ state: 'downloading', done: 1, total: 4 });
		const progress = document.querySelector('progress')!;
		expect(progress.value).toBe(25);
		const label = document.getElementById(progress.getAttribute('aria-labelledby')!)!;
		expect(label.textContent!.trim()).toBe('downloading… 25%');
	});
});

describe('tools_screen_busy', () => {
	test('Download is disabled while a download is asked for', async () => {
		const { app } = open(MISSING);
		const download = button('download');
		expect(download.disabled).toBe(false);
		const asked = app.fetchTools();
		flushSync();
		expect(download.disabled).toBe(true);
		await asked;
		flushSync();
		expect(download.disabled).toBe(false);
	});
});
