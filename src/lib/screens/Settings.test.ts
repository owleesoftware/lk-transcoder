import { render } from 'svelte/server';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { AppState, type Backend, type Limits, type Status, type ToolsView, type View } from '$lib/app.svelte';
import Settings from './Settings.svelte';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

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

/** A back end whose saves answer `saved`, and records each call. */
function fake(saved: boolean) {
	const calls: boolean[] = [];
	const limits: Limits[] = [];
	const backend = {
		setForceSoftware: async (on: boolean) => {
			calls.push(on);
			return saved;
		},
		setLimits: async (set: Limits) => {
			limits.push(set);
			return saved;
		}
	} as Backend;
	return { backend, calls, limits };
}

const LABELS = [
	'largest picture (megapixels)',
	'longest a picture may take (minutes)',
	'longest a video may take (hours)',
	'end an encode that makes no progress for (minutes)',
	'stop using the GPU after this many failures in a row'
];

/** Each number field of Limits, with its label and its line under it. */
function limitFields(body: string) {
	const inputs = [...body.matchAll(/<input[^>]*>/g)].map((m) => m[0]);
	return inputs.filter((i) => /id="limit-/.test(i));
}

/** The app showing a view of work with this status. */
function appWith(backend: Backend, shown: Status): AppState {
	const app = new AppState(backend);
	const view: View = { screen: 'work', status: shown, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, unusable: false } };
	app.view = view;
	return app;
}

function page(app: AppState): string {
	const { body } = render(Settings, { props: { app, status: app.status!, version: '0.1.0' } });
	return body.replace(/<!--.*?-->/g, '');
}

function theSwitch(body: string): string {
	const found = body.match(/<button[^>]*role="switch"[^>]*>/);
	expect(found, 'the switch is rendered').not.toBeNull();
	return found![0];
}

describe('settings_screen_words', () => {
	beforeEach(() => invoke.mockReset());

	test('the encoder found, above the scratch disk', () => {
		const body = page(appWith(fake(true).backend, { ...status, gpu: 'NVENC' }));
		expect(body).toContain('video encoder');
		expect(body).toContain('NVENC found on this PC');
		expect(body).not.toContain('No GPU encoder found.');
		expect(body).not.toContain('Looking for a GPU encoder');
		expect(body.indexOf('video encoder')).toBeLessThan(body.indexOf('scratch disk'));
	});

	test('no encoder found', () => {
		const body = page(appWith(fake(true).backend, status));
		expect(body).toContain('no GPU encoder found. videos are encoded in software.');
		expect(body).not.toContain('found on this PC');
		expect(body).not.toContain('Looking for a GPU encoder');
	});

	test('still looking', () => {
		const body = page(appWith(fake(true).backend, { ...status, lookingForGpu: true }));
		expect(body).toContain('looking for a GPU encoder…');
		expect(body).not.toContain('No GPU encoder found.');
		expect(body).not.toContain('found on this PC');
	});

	test('a GPU that failed the number of times set, in a row', () => {
		const body = page(
			appWith(fake(true).backend, {
				...status,
				gpu: 'QSV',
				gpuGivenUp: true,
				limits: { gpuFailures: 5 }
			})
		);
		expect(body).toContain(
			'QSV found on this PC, but it failed 5 times in a row. videos are encoded in software until the app is started again.'
		);
		expect(body).not.toContain('No GPU encoder found.');
	});

	test('a GPU given up says no count the app does not have', () => {
		const body = page(appWith(fake(true).backend, { ...status, gpu: 'QSV', gpuGivenUp: true }));
		expect(body).toContain('QSV found on this PC');
		expect(body).not.toContain('failed');
		expect(body).not.toContain('times in a row');
	});

	const NVENC_REASON =
		'Driver does not support the required nvenc API version. Required: 13.1 Found: 13.0 The minimum required Nvidia driver for nvenc is 610.00 or newer';
	const SKIPPED = [
		{ name: 'NVENC', reason: NVENC_REASON },
		{ name: 'Quick Sync', reason: 'Error creating a MFX session: -9.' }
	];

	/** Each line under the encoder line that says why a kind is not used, whole. */
	function skippedLines(body: string): string[] {
		return [...body.matchAll(/<p[^>]*>[^<]* is not used: [^<]*<\/p>/g)].map((m) => m[0]);
	}

	test('why each GPU encoder before the one found is not used, under the encoder line', () => {
		const body = page(appWith(fake(true).backend, { ...status, gpu: 'AMF', gpuSkipped: SKIPPED }));
		const lines = skippedLines(body);
		expect(lines).toHaveLength(2);
		expect(lines[0]).toContain(`NVENC is not used: ${NVENC_REASON}`);
		expect(lines[1]).toContain('Quick Sync is not used: Error creating a MFX session: -9.');
		for (const line of lines) {
			// Quieter than the encoder line, and wrapped at any width.
			expect(line).toContain('text-muted');
			expect(line).toContain('[overflow-wrap:anywhere]');
		}
		const found = body.indexOf('AMF found on this PC');
		expect(found).toBeGreaterThan(-1);
		expect(body.indexOf('NVENC is not used')).toBeGreaterThan(found);
		expect(body.indexOf('Quick Sync is not used')).toBeGreaterThan(body.indexOf('NVENC is not used'));
		expect(body.indexOf('Quick Sync is not used')).toBeLessThan(body.indexOf('role="switch"'));
	});

	test('no GPU encoder found: the line stays and the reasons follow it', () => {
		const body = page(
			appWith(fake(true).backend, {
				...status,
				gpuSkipped: [...SKIPPED, { name: 'AMF', reason: 'DLL amfrt64.dll failed to open' }]
			})
		);
		const none = body.indexOf('no GPU encoder found. videos are encoded in software.');
		expect(none).toBeGreaterThan(-1);
		const lines = skippedLines(body);
		expect(lines).toHaveLength(3);
		expect(lines[2]).toContain('AMF is not used: DLL amfrt64.dll failed to open');
		expect(body.indexOf('NVENC is not used')).toBeGreaterThan(none);
	});

	test('no line when nothing failed before the choice', () => {
		const body = page(appWith(fake(true).backend, { ...status, gpu: 'NVENC' }));
		expect(body).not.toContain('is not used');
	});

	test('the reasons stay with the switch on', () => {
		const body = page(
			appWith(fake(true).backend, { ...status, gpu: 'AMF', gpuSkipped: SKIPPED, forceSoftware: true })
		);
		expect(theSwitch(body)).toContain('aria-checked="true"');
		expect(skippedLines(body)).toHaveLength(2);
		expect(body).toContain(`NVENC is not used: ${NVENC_REASON}`);
	});

	test('the switch is named and says its state', () => {
		for (const on of [false, true]) {
			const button = theSwitch(page(appWith(fake(true).backend, { ...status, forceSoftware: on })));
			expect(button).toContain('aria-label="always encode in software"');
			expect(button).toContain(`aria-checked="${on}"`);
		}
	});

	test('the switch calls set_force_software', async () => {
		const { backend } = await import('$lib/backend');
		invoke.mockResolvedValueOnce(null);
		expect(await backend.setForceSoftware(true)).toBe(true);
		expect(invoke).toHaveBeenCalledWith('set_force_software', { on: true });
		invoke.mockRejectedValueOnce('settings');
		expect(await backend.setForceSoftware(false)).toBe(false);
		expect(invoke).toHaveBeenLastCalledWith('set_force_software', { on: false });
	});

	test('a switch that is saved shows the new state until the view says it', async () => {
		const f = fake(true);
		const app = appWith(f.backend, status);
		const saving = app.setForceSoftware(true);
		expect(app.forceSoftware).toBe(true);
		await saving;
		expect(f.calls).toEqual([true]);
		expect(app.forceSoftwareMessage).toBe('');
		expect(theSwitch(page(app))).toContain('aria-checked="true"');
	});

	test('a save that fails is said, and the switch goes back', async () => {
		const f = fake(false);
		const app = appWith(f.backend, status);
		await app.setForceSoftware(true);
		expect(f.calls).toEqual([true]);
		expect(app.forceSoftware).toBe(false);
		expect(app.forceSoftwareMessage).toBe('the setting could not be saved. try again.');
		const body = page(app);
		expect(theSwitch(body)).toContain('aria-checked="false"');
		expect(body).toContain('the setting could not be saved. try again.');
	});
});

describe('settings_screen_limits', () => {
	test('five fields under the encoder, above the scratch disk, with their labels and the hint', () => {
		const body = page(appWith(fake(true).backend, status));
		expect(body).toContain('>limits<');
		expect(body).toContain('leave a field empty for no limit. a change applies from the next job.');
		const at = (words: string) => body.indexOf(words);
		expect(at('video encoder')).toBeLessThan(at('>limits<'));
		expect(at('>limits<')).toBeLessThan(at('scratch disk'));
		const fields = limitFields(body);
		expect(fields).toHaveLength(5);
		LABELS.forEach((label, n) => {
			const id = fields[n].match(/id="([^"]+)"/)![1];
			expect(body).toContain(`<label for="${id}" class="block text-base font-bold">${label}</label>`);
			expect(fields[n]).toContain('type="text"');
			expect(fields[n]).toContain('inputmode="numeric"');
			expect(fields[n]).toContain('autocomplete="off"');
			// The line under it is in the page, empty, before anything is said.
			const described = fields[n].match(/aria-describedby="([^"]+)"/)![1].split(' ');
			const line = new RegExp(`<p id="${id}-error"[^>]*role="alert"[^>]*>\\s*</p>`);
			expect(described).toContain(`${id}-error`);
			expect(body).toMatch(line);
		});
	});

	test('an empty field says "No limit"', () => {
		const fields = limitFields(page(appWith(fake(true).backend, status)));
		for (const field of fields) {
			expect(field).toContain('placeholder="no limit"');
			expect(field).toContain('value=""');
		}
		const set = limitFields(page(appWith(fake(true).backend, { ...status, limits: { videoHours: 12 } })));
		expect(set[2]).toContain('value="12"');
		expect(set[0]).toContain('value=""');
	});

	test('a bad entry puts the field back, says why, and saves nothing', async () => {
		for (const bad of ['0', '-3', '2.5', '1e3', 'twelve', '1000001']) {
			const f = fake(true);
			const app = appWith(f.backend, { ...status, limits: { maxMegapixels: 50 } });
			app.editLimit('maxMegapixels', bad);
			await app.commitLimit('maxMegapixels');
			expect(f.limits, bad).toEqual([]);
			expect(app.limitText('maxMegapixels')).toBe('50');
			expect(app.limitMessage('maxMegapixels')).toBe('enter a whole number, or leave it empty.');
			const body = page(app);
			expect(limitFields(body)[0]).toContain('value="50"');
			expect(limitFields(body)[0]).toContain('aria-invalid="true"');
			expect(body).toContain('enter a whole number, or leave it empty.');
			// The other fields say nothing.
			expect(app.limitMessage('videoHours')).toBe('');
		}
	});

	test('a whole number is saved with the other four, and emptying a field is no limit', async () => {
		const f = fake(true);
		const app = appWith(f.backend, { ...status, limits: { quietMinutes: 10 } });
		app.editLimit('maxMegapixels', ' 1000000 ');
		await app.commitLimit('maxMegapixels');
		expect(f.limits).toEqual([
			{ maxMegapixels: 1_000_000, imageMinutes: null, videoHours: null, quietMinutes: 10, gpuFailures: null }
		]);
		expect(app.limitText('maxMegapixels')).toBe('1000000');
		expect(app.limitMessage('maxMegapixels')).toBe('');
		app.editLimit('quietMinutes', '');
		await app.commitLimit('quietMinutes');
		expect(f.limits[1]).toEqual({
			maxMegapixels: 1_000_000,
			imageMinutes: null,
			videoHours: null,
			quietMinutes: null,
			gpuFailures: null
		});
		// The same value again is not sent again.
		app.editLimit('quietMinutes', '');
		await app.commitLimit('quietMinutes');
		expect(f.limits).toHaveLength(2);
	});

	test('a save that fails is said, and the fields go back', async () => {
		const f = fake(false);
		const app = appWith(f.backend, { ...status, limits: { imageMinutes: 10 } });
		app.editLimit('imageMinutes', '20');
		await app.commitLimit('imageMinutes');
		expect(f.limits).toHaveLength(1);
		expect(app.limitText('imageMinutes')).toBe('10');
		expect(app.limitsMessage).toBe('the setting could not be saved. try again.');
		const body = page(app);
		expect(body).toContain('the setting could not be saved. try again.');
		expect(limitFields(body)[1]).toContain('value="10"');
	});

	test('set_limits takes all five', async () => {
		const { backend } = await import('$lib/backend');
		const limits = { maxMegapixels: 1, imageMinutes: null, videoHours: 2, quietMinutes: null, gpuFailures: 3 };
		invoke.mockResolvedValueOnce(null);
		expect(await backend.setLimits(limits)).toBe(true);
		expect(invoke).toHaveBeenLastCalledWith('set_limits', { limits });
		invoke.mockRejectedValueOnce('settings');
		expect(await backend.setLimits(limits)).toBe(false);
	});
});

describe('settings_screen_licences', () => {
	/** A back end whose `showLicences` answers `opened`, and counts its calls. */
	function opener(opened: boolean) {
		const calls: number[] = [];
		const backend = {
			showLicences: async () => {
				calls.push(1);
				return opened;
			}
		} as Backend;
		return { backend, calls };
	}

	test('the copyright, the licence and no warranty are said, with a button to the licences', () => {
		const body = page(appWith(opener(true).backend, status));
		expect(body).toContain(
			'copyright (C) 2026 Owlee Software Ltd. this app is free software: you may share and change it under the GNU General Public License, version 3 or later. it comes with no warranty. the licence, and those of the parts it includes, are in the licences folder. FFmpeg and libvips are separate programs that this app downloads from their makers; their licences come with them.'
		);
		const button = body.match(/<button[^>]*>[^<]*show licences[^<]*<\/button>/);
		expect(button, 'the button is rendered').not.toBeNull();
		expect(body).not.toContain('the folder could not be opened.');
	});

	test('the button opens the folder; a folder that cannot be opened is said', async () => {
		const shown = opener(true);
		const app = appWith(shown.backend, status);
		await app.showLicences();
		expect(shown.calls).toEqual([1]);
		expect(app.licencesMessage).toBe('');

		let opens = false;
		const other = appWith({ showLicences: async () => opens } as Backend, status);
		await other.showLicences();
		expect(other.licencesMessage).toBe('the folder could not be opened.');
		expect(page(other)).toContain('the folder could not be opened.');
		// A later try that opens it takes the sentence away.
		opens = true;
		await other.showLicences();
		expect(other.licencesMessage).toBe('');
	});

	test('show_licences is called with nothing from the page', async () => {
		const { backend } = await import('$lib/backend');
		invoke.mockResolvedValueOnce(null);
		expect(await backend.showLicences()).toBe(true);
		expect(invoke).toHaveBeenLastCalledWith('show_licences');
		invoke.mockRejectedValueOnce('licences');
		expect(await backend.showLicences()).toBe(false);
	});
});

/** The attribute `disabled`, not a class that names it. */
const DISABLED = /\sdisabled(=""|\s|>|\/)/;

describe('settings_screen_tools', () => {
	const PINS = [
		{ name: 'ffmpeg', version: '9.1', licence: 'GNU GPL, version 3 or later', from: 'github.com/a/ffmpeg.zip' },
		{ name: 'libvips', version: '8.18.8', licence: 'GNU LGPL, version 2.1 or later', from: 'github.com/b/vips.zip' }
	];

	function withTools(backend: Backend, tools: Partial<ToolsView>): AppState {
		const app = appWith(backend, status);
		app.view = { ...app.view!, tools: { ...READY, pins: PINS, ...tools } as ToolsView };
		return app;
	}

	test('each tool, downloaded, above the encoder, with the fields and download again', () => {
		const body = page(withTools(fake(true).backend, {}));
		expect(body).toMatch(/<h2[^>]*>tools<\/h2>/);
		expect(body).toContain('FFmpeg 9.1, downloaded');
		expect(body).toContain('libvips 8.18.8, downloaded');
		expect(body).toContain('folder with ffmpeg.exe and ffprobe.exe');
		expect(body).toContain('folder with vips.exe and vipsheader.exe');
		// Two in the tools' part, above the encoder (the scratch disk has its own).
		expect(body.slice(0, body.indexOf('video encoder')).match(/choose folder…/g)).toHaveLength(2);
		expect(body).toContain('leave empty to use the copies this app downloads.');
		expect(body).toMatch(/<button[^>]*>\s*download again\s*<\/button>/);
		expect(body.indexOf('>tools<')).toBeLessThan(body.indexOf('video encoder'));
	});

	test('a tool from a folder of one\'s own names the folder as given', () => {
		const body = page(withTools(fake(true).backend, { ffmpegDir: 'C:\\Tools\\ffmpeg' }));
		expect(body).toContain('FFmpeg from C:\\Tools\\ffmpeg');
		expect(body).not.toContain('FFmpeg 9.1, downloaded');
		expect(body).toContain('libvips 8.18.8, downloaded');
		expect(body).toContain('value="C:\\Tools\\ffmpeg"');
		expect(body).toContain('download again');
	});

	test('both from folders of one\'s own: nothing to download again', () => {
		const body = page(withTools(fake(true).backend, { ffmpegDir: 'C:\\f', vipsDir: 'C:\\v' }));
		expect(body).toContain('libvips from C:\\v');
		expect(body).not.toContain('download again');
	});

	test('a job in hand: nothing of the tools can be changed, and the line says why', () => {
		const job = { id: 'j', file: 'a.jpg', recipe: 'web', stage: 'encoding' as const, percent: 40 };
		const app = withTools(fake(true).backend, {});
		app.view = { ...app.view!, status: { ...status, job } };
		const body = page(app);
		expect(body).toMatch(/role="status"[^>]*>\s*the tools can be changed when the job in hand has finished\./);
		for (const id of ['tools-ffmpegDir', 'tools-vipsDir']) {
			expect(body.match(new RegExp(`<input[^>]*id="${id}"[^>]*>`))![0]).toMatch(DISABLED);
		}
		for (const name of ['choose folder…', 'use the downloaded copy', 'download again']) {
			const buttons = [...body.matchAll(/<button[^>]*>([^<]*)<\/button>/g)].filter((b) => b[1].trim() === name);
			expect(buttons.length, name).toBeGreaterThan(0);
			for (const button of buttons) expect(button[0], name).toMatch(DISABLED);
		}
	});

	test('no job in hand: the line is empty and download again can be pressed', () => {
		const body = page(withTools(fake(true).backend, {}));
		expect(body).not.toContain('the tools can be changed');
		const again = body.match(/<button[^>]*>\s*download again\s*<\/button>/)![0];
		expect(again).not.toMatch(DISABLED);
	});

	test('a download again that failed, with the copies in place used', () => {
		const body = page(withTools(fake(true).backend, { downloadFailed: true }));
		expect(body).toContain('the download failed. the copies already here are still used.');
		expect(page(withTools(fake(true).backend, {}))).not.toContain('The download failed.');
	});

	test('download again downloads', () => {
		const calls: string[] = [];
		const app = withTools(
			{
				fetchTools: async () => {
					calls.push('fetchTools');
					return null;
				}
			} as Backend,
			{}
		);
		app.fetchTools();
		expect(calls).toEqual(['fetchTools']);
	});

	test('tools the app does not download (a debug build): no part', () => {
		const body = page(appWith(fake(true).backend, status));
		expect(body).not.toMatch(/<h2[^>]*>tools<\/h2>/);
		expect(body).not.toContain('download again');
	});

	test('the tools\' commands, with nothing from the page but the folders typed or chosen', async () => {
		const { backend } = await import('$lib/backend');
		invoke.mockResolvedValueOnce(null);
		expect(await backend.fetchTools()).toBeNull();
		expect(invoke).toHaveBeenLastCalledWith('fetch_tools');
		invoke.mockRejectedValueOnce('job');
		expect(await backend.fetchTools()).toBe('job');
		invoke.mockRejectedValueOnce('job');
		expect(await backend.setToolsDirs('C:\\f', null)).toBe('job');
		invoke.mockResolvedValueOnce(null);
		await backend.cancelFetchTools();
		expect(invoke).toHaveBeenLastCalledWith('cancel_fetch_tools');
		invoke.mockResolvedValueOnce(null);
		expect(await backend.setToolsDirs('C:\\f', null)).toBeNull();
		expect(invoke).toHaveBeenLastCalledWith('set_tools_dirs', { ffmpegDir: 'C:\\f', vipsDir: null });
		invoke.mockRejectedValueOnce('folder');
		expect(await backend.setToolsDirs('f', null)).toBe('folder');
		invoke.mockRejectedValueOnce('permission denied');
		expect(await backend.setToolsDirs('C:\\f', null)).toBe('settings');
		invoke.mockResolvedValueOnce('C:\\chosen');
		expect(await backend.chooseFolder()).toBe('C:\\chosen');
		expect(invoke).toHaveBeenLastCalledWith('choose_folder');
		invoke.mockRejectedValueOnce('no');
		await expect(backend.chooseFolder()).rejects.toBe('no');
	});

	test('a command that fails unexpectedly is never swallowed', async () => {
		const { backend } = await import('$lib/backend');
		// A refused permission or a broken bridge: not one of the app's words.
		invoke.mockRejectedValueOnce('Command fetch_tools not allowed');
		expect(await backend.fetchTools()).toBe('failed');
		invoke.mockRejectedValueOnce(new Error('the bridge is gone'));
		expect(await backend.fetchTools()).toBe('failed');
		invoke.mockRejectedValueOnce('no');
		expect(await backend.cancelFetchTools()).toBe(false);
		invoke.mockResolvedValueOnce(null);
		expect(await backend.cancelFetchTools()).toBe(true);
	});

	test('download again that fails unexpectedly says the download failed', async () => {
		const app = withTools({ fetchTools: async () => 'failed' } as Backend, {});
		expect(page(app)).not.toContain('The download failed.');
		await app.fetchTools();
		expect(page(app)).toContain('the download failed. the copies already here are still used.');
	});
});

describe('settings_screen_scratch', () => {
	const JOB = { id: 'j', file: 'a.jpg', recipe: 'web', stage: 'encoding' as const, percent: 40 };

	/** The app showing work with `shown`, the scratch folder `dir`, and a back end answering `word`. */
	function withScratch(shown: Status, dir: string | null, word: string | null = null) {
		const calls: (string | null)[] = [];
		const backend = {
			setScratchDir: async (folder: string | null) => {
				calls.push(folder);
				return word;
			},
			chooseFolder: async () => 'F:\\chosen'
		} as Backend;
		const app = appWith(backend, shown);
		app.view = { ...app.view!, scratch: { dir, unusable: false } };
		return { app, calls };
	}

	function button(body: string, name: string): string {
		const found = [...body.matchAll(/<button[^>]*>([^<]*)<\/button>/g)].find((b) => b[1].trim() === name);
		expect(found, name).toBeDefined();
		return found![0];
	}

	function field(body: string): string {
		return body.match(/<input[^>]*id="scratch-dir"[^>]*>/)![0];
	}

	test('the section: what is kept there, the folder, its two buttons, the size used and free', () => {
		const body = page(withScratch({ ...status, cacheBytes: 1_500_000_000, scratchFreeBytes: 2_340_000_000_000 }, 'D:\\scratch').app);
		expect(body).toMatch(/<h2[^>]*>scratch disk<\/h2>/);
		expect(body).toContain(
			'the originals downloaded are kept here for 7 days after their last use, with the files of the job in hand.'
		);
		expect(body).toContain('folder for the large working files');
		expect(field(body)).toContain('value="D:\\scratch"');
		expect(field(body)).not.toMatch(DISABLED);
		expect(button(body, 'choose folder…')).not.toMatch(DISABLED);
		expect(button(body, "use the app's own folder")).not.toMatch(DISABLED);
		expect(body).toContain("leave empty to use the app's own folder.");
		expect(body).toContain('a change removes the originals kept in the folder before.');
		expect(body).toContain('1.5 GB used');
		expect(body).toContain('2.3 TB free on this disk');
		expect(button(body, 'clear cache')).not.toMatch(DISABLED);
		expect(body.indexOf('>limits<')).toBeLessThan(body.indexOf('scratch disk'));
		// The lines of its errors and of a job in hand are in the page, empty.
		expect(body).toMatch(/<p id="scratch-message"[^>]*role="alert"[^>]*>\s*<\/p>/);
		expect(body).toMatch(/<p id="scratch-held"[^>]*role="status"[^>]*>\s*<\/p>/);
	});

	test("the app's own folder: the field is empty and its button cannot be pressed", () => {
		const body = page(withScratch(status, null).app);
		expect(field(body)).toContain('value=""');
		expect(button(body, "use the app's own folder")).toMatch(DISABLED);
		expect(button(body, 'choose folder…')).not.toMatch(DISABLED);
	});

	test('no free space said when the system cannot be asked', () => {
		const body = page(withScratch({ ...status, cacheBytes: 0, scratchFreeBytes: null }, null).app);
		expect(body).toContain('0 B used');
		expect(body).not.toContain('free on this disk');
	});

	test('a job in hand: the folder cannot be changed, and the line says why', () => {
		const body = page(withScratch({ ...status, job: JOB }, 'D:\\scratch').app);
		expect(body).toMatch(/role="status"[^>]*>\s*the scratch disk can be changed when the job in hand has finished\./);
		expect(field(body)).toMatch(DISABLED);
		expect(button(body, 'choose folder…')).toMatch(DISABLED);
		expect(button(body, "use the app's own folder")).toMatch(DISABLED);
	});

	test('each word has its sentence under the field', async () => {
		for (const [word, sentence] of [
			['folder', 'enter the whole path of a folder, or leave it empty.'],
			['unusable', 'that folder cannot be used: it cannot be made or written to, or another copy of the app is using it.'],
			['job', 'the folder was not changed: a job is in hand. change it when the job has finished.'],
			['settings', 'the setting could not be saved. try again.']
		]) {
			const { app, calls } = withScratch(status, null, word);
			app.editScratch('E:\\big');
			await app.commitScratch();
			expect(calls).toEqual(['E:\\big']);
			const body = page(app);
			expect(body, word).toMatch(new RegExp(`<p id="scratch-message"[^>]*role="alert"[^>]*>\\s*${sentence.replace('.', '\\.')}`));
			expect(field(body), word).toContain('aria-invalid="true"');
			expect(field(body), word).toContain('value=""');
		}
	});

	test('choose folder saves the folder chosen; the own folder saves none', async () => {
		const { app, calls } = withScratch(status, 'D:\\scratch');
		await app.chooseScratch();
		await app.useOwnScratch();
		expect(calls).toEqual(['F:\\chosen', null]);
	});

	test('set_scratch_dir and retry_scratch, with nothing from the page but the folder', async () => {
		const { backend } = await import('$lib/backend');
		invoke.mockResolvedValueOnce(null);
		expect(await backend.setScratchDir('D:\\scratch')).toBeNull();
		expect(invoke).toHaveBeenLastCalledWith('set_scratch_dir', { dir: 'D:\\scratch' });
		invoke.mockResolvedValueOnce(null);
		expect(await backend.setScratchDir(null)).toBeNull();
		expect(invoke).toHaveBeenLastCalledWith('set_scratch_dir', { dir: null });
		for (const word of ['folder', 'job', 'unusable', 'settings']) {
			invoke.mockRejectedValueOnce(word);
			expect(await backend.setScratchDir('x')).toBe(word);
		}
		// A refused permission or a broken bridge: said as not saved, never swallowed.
		invoke.mockRejectedValueOnce('Command set_scratch_dir not allowed');
		expect(await backend.setScratchDir('D:\\scratch')).toBe('settings');
		invoke.mockResolvedValueOnce(null);
		expect(await backend.retryScratch()).toBeNull();
		expect(invoke).toHaveBeenLastCalledWith('retry_scratch');
		invoke.mockRejectedValueOnce('unusable');
		expect(await backend.retryScratch()).toBe('unusable');
		invoke.mockRejectedValueOnce('Command retry_scratch not allowed');
		expect(await backend.retryScratch()).toBe('settings');
	});
});
