import { render } from 'svelte/server';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { AppState, type Backend, type Status, type View } from '$lib/app.svelte';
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
	forceSoftware: false
};

/** A back end whose `setForceSoftware` answers `saved`, and records each call. */
function fake(saved: boolean) {
	const calls: boolean[] = [];
	const backend = {
		setForceSoftware: async (on: boolean) => {
			calls.push(on);
			return saved;
		}
	} as Backend;
	return { backend, calls };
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

	test('a GPU that failed three times in a row', () => {
		const body = page(appWith(fake(true).backend, { ...status, gpu: 'QSV', gpuGivenUp: true }));
		expect(body).toContain(
			'QSV found on this PC, but it failed three times in a row. Videos are encoded in software until the app is started again.'
		);
		expect(body).not.toContain('No GPU encoder found.');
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
