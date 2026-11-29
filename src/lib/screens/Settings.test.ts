import { render } from 'svelte/server';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { AppState, type Backend, type Limits, type Status, type View } from '$lib/app.svelte';
import Settings from './Settings.svelte';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const status: Status = {
	name: 'Studio PC',
	server: 'api.example.org',
	account: 'ana',
	connection: 'online',
	paused: false,
	job: null,
	recent: [],
	cacheBytes: 0,
	gpu: null,
	lookingForGpu: false,
	gpuGivenUp: false,
	forceSoftware: false,
	limits: {}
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
	'Largest picture (megapixels)',
	'Longest a picture may take (minutes)',
	'Longest a video may take (hours)',
	'End an encode that makes no progress for (minutes)',
	'Stop using the GPU after this many failures in a row'
];

/** Each number field of Limits, with its label and its line under it. */
function limitFields(body: string) {
	const inputs = [...body.matchAll(/<input[^>]*>/g)].map((m) => m[0]);
	return inputs.filter((i) => /id="limit-/.test(i));
}

/** The app showing a view of work with this status. */
function appWith(backend: Backend, shown: Status): AppState {
	const app = new AppState(backend);
	const view: View = { screen: 'work', status: shown, version: '0.1.0', notice: null };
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

	test('the encoder found, above the cache', () => {
		const body = page(appWith(fake(true).backend, { ...status, gpu: 'NVENC' }));
		expect(body).toContain('Video encoder');
		expect(body).toContain('NVENC found on this PC');
		expect(body).not.toContain('No GPU encoder found.');
		expect(body).not.toContain('Looking for a GPU encoder');
		expect(body.indexOf('Video encoder')).toBeLessThan(body.indexOf('Downloaded originals'));
	});

	test('no encoder found', () => {
		const body = page(appWith(fake(true).backend, status));
		expect(body).toContain('No GPU encoder found. Videos are encoded in software.');
		expect(body).not.toContain('found on this PC');
		expect(body).not.toContain('Looking for a GPU encoder');
	});

	test('still looking', () => {
		const body = page(appWith(fake(true).backend, { ...status, lookingForGpu: true }));
		expect(body).toContain('Looking for a GPU encoder…');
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
			'QSV found on this PC, but it failed 5 times in a row. Videos are encoded in software until the app is started again.'
		);
		expect(body).not.toContain('No GPU encoder found.');
	});

	test('a GPU given up says no count the app does not have', () => {
		const body = page(appWith(fake(true).backend, { ...status, gpu: 'QSV', gpuGivenUp: true }));
		expect(body).toContain('QSV found on this PC');
		expect(body).not.toContain('failed');
		expect(body).not.toContain('times in a row');
	});

	test('the switch is named and says its state', () => {
		for (const on of [false, true]) {
			const button = theSwitch(page(appWith(fake(true).backend, { ...status, forceSoftware: on })));
			expect(button).toContain('aria-label="Always encode in software"');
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
		expect(app.forceSoftwareMessage).toBe('The setting could not be saved. Try again.');
		const body = page(app);
		expect(theSwitch(body)).toContain('aria-checked="false"');
		expect(body).toContain('The setting could not be saved. Try again.');
	});
});

describe('settings_screen_limits', () => {
	test('five fields under the encoder, above the cache, with their labels and the hint', () => {
		const body = page(appWith(fake(true).backend, status));
		expect(body).toContain('Limits');
		expect(body).toContain('Leave a field empty for no limit. A change applies from the next job.');
		const at = (words: string) => body.indexOf(words);
		expect(at('Video encoder')).toBeLessThan(at('>Limits<'));
		expect(at('>Limits<')).toBeLessThan(at('Downloaded originals'));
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
			expect(field).toContain('placeholder="No limit"');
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
			expect(app.limitMessage('maxMegapixels')).toBe('Enter a whole number, or leave it empty.');
			const body = page(app);
			expect(limitFields(body)[0]).toContain('value="50"');
			expect(limitFields(body)[0]).toContain('aria-invalid="true"');
			expect(body).toContain('Enter a whole number, or leave it empty.');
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
		expect(app.limitsMessage).toBe('The setting could not be saved. Try again.');
		const body = page(app);
		expect(body).toContain('The setting could not be saved. Try again.');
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
			'Copyright (C) 2026 Owlee Software Ltd. This app is free software: you may share and change it under the GNU General Public License, version 3 or later. It comes with no warranty. The licence, and those of FFmpeg, libvips and the other parts it includes, are in the licences folder.'
		);
		const button = body.match(/<button[^>]*>[^<]*Show licences[^<]*<\/button>/);
		expect(button, 'the button is rendered').not.toBeNull();
		expect(body).not.toContain('The folder could not be opened.');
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
		expect(other.licencesMessage).toBe('The folder could not be opened.');
		expect(page(other)).toContain('The folder could not be opened.');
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
