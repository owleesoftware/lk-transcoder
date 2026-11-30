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
	const view: View = { screen: 'connect', status: null, version: '0.1.0', notice: null, tools, scratch: { dir: null, root: 'C:\\data', unusable: false } };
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
		expect(body).toContain('checking…');
		expect(body).toMatch(/role="status"[^>]*>\s*checking…/);
		expect(body).not.toMatch(/<button[^>]*>\s*download\s*<\/button>/);
		expect(alert(body)).toBe('');
	});

	test('missing: what, from whom, under which licence, how large, and one button', () => {
		const body = page(MISSING);
		expect(body).toContain('<h1');
		expect(body).toContain('two tools to download');
		expect(body).toContain(
			'lightkeeper transcoder converts pictures with libvips and videos with FFmpeg. they are free software made by others. this app downloads them from their makers, once: 131 MB.'
		);
		expect(body).toContain(
			'FFmpeg 9.1 · GNU GPL, version 3 or later · github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip'
		);
		expect(body).toContain(
			'libvips 8.18.8 · GNU LGPL, version 2.1 or later · github.com/libvips/build-win64-mxe/releases/download/v8.18.8/vips-dev-x64-web-8.18.8.zip'
		);
		expect(body).toMatch(/<button[^>]*>\s*download\s*<\/button>/);
		expect(body).not.toContain('try again');
		expect(body).not.toContain('cancel');
		expect(alert(body)).toBe('');
		// "use my own copies" is a button that says it opens the fields, closed.
		expect(body).toMatch(/<button[^>]*aria-expanded="false"[^>]*>\s*use my own copies/);
		expect(body).not.toContain('folder with ffmpeg.exe and ffprobe.exe');
	});

	test('downloading: the percent, a progress bar with its label, and Cancel', () => {
		const body = page({ state: 'downloading', done: 65_469_652, total: 130_939_305 });
		expect(body).toContain('downloading… 49%');
		const bar = body.match(/<progress[^>]*>/);
		expect(bar, 'a progress bar').not.toBeNull();
		expect(bar![0]).toContain('max="100"');
		expect(bar![0]).toContain('value="49"');
		const label = bar![0].match(/aria-labelledby="([^"]+)"/)![1];
		expect(body).toMatch(new RegExp(`id="${label}"[^>]*>\\s*downloading… 49%`));
		expect(body).toMatch(/<button[^>]*>\s*cancel\s*<\/button>/);
		expect(body).not.toMatch(/>\s*download\s*</);
		expect(body).not.toContain('use my own copies');
		expect(alert(body)).toBe('');
	});

	test('failed: why, and Try again', () => {
		for (const [state, sentence] of [
			[{ state: 'failed', reason: 'unreachable' }, 'the download failed. check the connection and try again.'],
			[
				{ state: 'failed', reason: 'notTheFile' },
				'the file was not the one expected. try again later, or use a copy of your own.'
			],
			[{ state: 'failed', reason: 'noSpace', needs: 262_011_421 }, 'needs 262 MB free on this disk.'],
			[{ state: 'failed', reason: 'unpack' }, 'the files could not be unpacked.'],
			[{ state: 'failed', reason: 'busy' }, 'another copy of the app is using its data folder.']
		] as const) {
			const body = page(state);
			expect(alert(body), state.reason).toBe(sentence);
			expect(body).toMatch(/<button[^>]*>\s*try again\s*<\/button>/);
			expect(body).toContain('two tools to download');
			expect(body).toContain('use my own copies');
		}
	});

	test('a folder of one\'s own that does not pass: the fields open, and why', () => {
		const body = page(
			{ state: 'missing', reason: 'file', name: 'ffprobe.exe', bytes: 11_472_086 },
			{ ffmpegDir: 'C:\\Tools\\ffmpeg' }
		);
		expect(alert(body)).toBe('ffprobe.exe is not in that folder.');
		expect(body).toMatch(/aria-expanded="true"/);
		expect(body).toContain('folder with ffmpeg.exe and ffprobe.exe');
		expect(body).toContain('folder with vips.exe and vipsheader.exe');
		expect(body).toContain('value="C:\\Tools\\ffmpeg"');
		expect(body.match(/choose folder…/g)).toHaveLength(2);
		expect(body.match(/use the downloaded copy/g)).toHaveLength(2);
		expect(body).toContain('leave empty to use the copies this app downloads.');
		expect(body).toContain('once: 11 MB.');
	});

	test('both tools in folders of one\'s own: nothing to download, and no Download', () => {
		const body = page(
			{ state: 'missing', reason: 'encoder', name: 'libx265', bytes: 0 },
			{ ffmpegDir: 'C:\\Tools\\ffmpeg', vipsDir: 'C:\\Tools\\vips' }
		);
		expect(body).toContain(
			'lightkeeper transcoder converts pictures with libvips and videos with FFmpeg. they are free software made by others.'
		);
		expect(body).not.toContain('once:');
		expect(body).not.toMatch(/<button[^>]*>\s*(download|try again)\s*<\/button>/);
		expect(alert(body)).toBe('that FFmpeg has no libx265 encoder.');
		expect(body).toContain('folder with ffmpeg.exe and ffprobe.exe');
	});

	test('checking a folder of one\'s own: the fields stay, so that it can be changed', () => {
		const body = page({ state: 'checking' }, { vipsDir: 'C:\\Tools\\vips' });
		expect(body).toMatch(/role="status"[^>]*>\s*checking…/);
		expect(body).toContain('folder with vips.exe and vipsheader.exe');
		expect(body).toContain('value="C:\\Tools\\vips"');
		expect(body).not.toMatch(/<button[^>]*>\s*download\s*<\/button>/);
		// With no folder of one's own, checking shows only that.
		expect(page({ state: 'checking' })).not.toContain('Folder with');
	});

	test('a file removed after the download, and an address refused, are named', () => {
		const removed = page({ state: 'missing', reason: 'removed', name: 'ffprobe.exe', bytes: 119_467_219 });
		expect(alert(removed)).toBe(
			'ffprobe.exe was removed after the download, perhaps by an antivirus program. allow it there, or use a copy of your own.'
		);
		expect(removed).toMatch(/<button[^>]*>\s*download\s*<\/button>/);
		const refused = page({ state: 'failed', reason: 'refused', name: 'ffmpeg' });
		expect(alert(refused)).toBe(
			"FFmpeg could not be downloaded from its maker's address. use a copy of your own, or look for a newer version of this app."
		);
	});
});
