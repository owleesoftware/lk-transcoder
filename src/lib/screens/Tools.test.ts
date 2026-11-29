import { render } from 'svelte/server';
import { describe, expect, test, vi } from 'vitest';
import { AppState, type Backend, type ToolsView, type View } from '$lib/app.svelte';
import Tools from './Tools.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const PINS = [
	{
		name: 'ffmpeg',
		version: '9.1',
		licence: 'GNU GPL, version 3 or later',
		from: 'github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip'
	},
	{
		name: 'libvips',
		version: '8.18.8',
		licence: 'GNU LGPL, version 2.1 or later',
		from: 'github.com/libvips/build-win64-mxe/releases/download/v8.18.8/vips-dev-x64-web-8.18.8.zip'
	}
];

function page(state: object, dirs: Partial<ToolsView> = {}): string {
	const app = new AppState({} as Backend);
	const tools = { pins: PINS, ffmpegDir: null, vipsDir: null, downloadFailed: false, ...state, ...dirs } as ToolsView;
	const view: View = { screen: 'connect', status: null, version: '0.1.0', notice: null, tools };
	app.view = view;
	const { body } = render(Tools, { props: { app } });
	return body.replace(/<!--.*?-->/g, '');
}

/** The text of the live region, which is in the page whatever the state. */
function alert(body: string): string {
	const found = body.match(/<p[^>]*id="tools-message"[^>]*>([^<]*)<\/p>/);
	expect(found, 'the live region is rendered').not.toBeNull();
	expect(found![0]).toContain('role="alert"');
	return found![1].trim();
}

const MISSING = { state: 'missing', reason: null, name: null, bytes: 130_939_305 };

describe('tools_screen', () => {
	test('checking', () => {
		const body = page({ state: 'checking' });
		expect(body).toContain('Checking…');
		expect(body).toMatch(/role="status"[^>]*>\s*Checking…/);
		expect(body).not.toContain('Download');
		expect(alert(body)).toBe('');
	});

	test('missing: what, from whom, under which licence, how large, and one button', () => {
		const body = page(MISSING);
		expect(body).toContain('<h1');
		expect(body).toContain('Two tools to download');
		expect(body).toContain(
			'Lightkeeper Transcoder converts pictures with libvips and videos with FFmpeg. They are free software made by others. This app downloads them from their makers, once: 131 MB.'
		);
		expect(body).toContain(
			'FFmpeg 9.1 · GNU GPL, version 3 or later · github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip'
		);
		expect(body).toContain(
			'libvips 8.18.8 · GNU LGPL, version 2.1 or later · github.com/libvips/build-win64-mxe/releases/download/v8.18.8/vips-dev-x64-web-8.18.8.zip'
		);
		expect(body).toMatch(/<button[^>]*>\s*Download\s*<\/button>/);
		expect(body).not.toContain('Try again');
		expect(body).not.toContain('Cancel');
		expect(alert(body)).toBe('');
		// "I have them already" is a button that says it opens the fields, closed.
		expect(body).toMatch(/<button[^>]*aria-expanded="false"[^>]*>\s*I have them already/);
		expect(body).not.toContain('Folder with ffmpeg.exe and ffprobe.exe');
	});

	test('downloading: the percent, a progress bar with its label, and Cancel', () => {
		const body = page({ state: 'downloading', done: 65_469_652, total: 130_939_305 });
		expect(body).toContain('Downloading… 49%');
		const bar = body.match(/<progress[^>]*>/);
		expect(bar, 'a progress bar').not.toBeNull();
		expect(bar![0]).toContain('max="100"');
		expect(bar![0]).toContain('value="49"');
		const label = bar![0].match(/aria-labelledby="([^"]+)"/)![1];
		expect(body).toMatch(new RegExp(`id="${label}"[^>]*>\\s*Downloading… 49%`));
		expect(body).toMatch(/<button[^>]*>\s*Cancel\s*<\/button>/);
		expect(body).not.toMatch(/>\s*Download\s*</);
		expect(body).not.toContain('I have them already');
		expect(alert(body)).toBe('');
	});

	test('failed: why, and Try again', () => {
		for (const [state, sentence] of [
			[{ state: 'failed', reason: 'unreachable' }, 'The download failed. Check the connection and try again.'],
			[
				{ state: 'failed', reason: 'notTheFile' },
				'The file was not the one expected. Try again later, or use a copy of your own.'
			],
			[{ state: 'failed', reason: 'noSpace', needs: 262_011_421 }, 'Needs 262 MB free on this disk.'],
			[{ state: 'failed', reason: 'unpack' }, 'The files could not be unpacked.'],
			[{ state: 'failed', reason: 'busy' }, 'Another copy of the app is using its data folder.']
		] as const) {
			const body = page(state);
			expect(alert(body), state.reason).toBe(sentence);
			expect(body).toMatch(/<button[^>]*>\s*Try again\s*<\/button>/);
			expect(body).toContain('Two tools to download');
			expect(body).toContain('I have them already');
		}
	});

	test('a folder of one\'s own that does not pass: the fields open, and why', () => {
		const body = page(
			{ state: 'missing', reason: 'file', name: 'ffprobe.exe', bytes: 11_472_086 },
			{ ffmpegDir: 'C:\\Tools\\ffmpeg' }
		);
		expect(alert(body)).toBe('ffprobe.exe is not in that folder.');
		expect(body).toMatch(/aria-expanded="true"/);
		expect(body).toContain('Folder with ffmpeg.exe and ffprobe.exe');
		expect(body).toContain('Folder with vips.exe and vipsheader.exe');
		expect(body).toContain('value="C:\\Tools\\ffmpeg"');
		expect(body.match(/Choose folder…/g)).toHaveLength(2);
		expect(body.match(/Use the downloaded copy/g)).toHaveLength(2);
		expect(body).toContain('Leave empty to use the copies this app downloads.');
		expect(body).toContain('once: 11 MB.');
	});

	test('both tools in folders of one\'s own: nothing to download, and no Download', () => {
		const body = page(
			{ state: 'missing', reason: 'encoder', name: 'libx265', bytes: 0 },
			{ ffmpegDir: 'C:\\Tools\\ffmpeg', vipsDir: 'C:\\Tools\\vips' }
		);
		expect(body).toContain(
			'Lightkeeper Transcoder converts pictures with libvips and videos with FFmpeg. They are free software made by others.'
		);
		expect(body).not.toContain('once:');
		expect(body).not.toMatch(/<button[^>]*>\s*(Download|Try again)\s*<\/button>/);
		expect(alert(body)).toBe('That FFmpeg has no libx265 encoder.');
		expect(body).toContain('Folder with ffmpeg.exe and ffprobe.exe');
	});

	test('checking a folder of one\'s own: the fields stay, so that it can be changed', () => {
		const body = page({ state: 'checking' }, { vipsDir: 'C:\\Tools\\vips' });
		expect(body).toMatch(/role="status"[^>]*>\s*Checking…/);
		expect(body).toContain('Folder with vips.exe and vipsheader.exe');
		expect(body).toContain('value="C:\\Tools\\vips"');
		expect(body).not.toMatch(/<button[^>]*>\s*Download\s*<\/button>/);
		// With no folder of one's own, checking shows only that.
		expect(page({ state: 'checking' })).not.toContain('Folder with');
	});

	test('a file removed after the download, and an address refused, are named', () => {
		const removed = page({ state: 'missing', reason: 'removed', name: 'ffprobe.exe', bytes: 119_467_219 });
		expect(alert(removed)).toBe(
			'ffprobe.exe was removed after the download, perhaps by an antivirus program. Allow it there, or use a copy of your own.'
		);
		expect(removed).toMatch(/<button[^>]*>\s*Download\s*<\/button>/);
		const refused = page({ state: 'failed', reason: 'refused', name: 'ffmpeg' });
		expect(alert(refused)).toBe(
			"FFmpeg could not be downloaded from its maker's address. Use a copy of your own, or look for a newer version of this app."
		);
	});
});
