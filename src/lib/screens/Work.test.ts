import { render } from 'svelte/server';
import { describe, expect, test, vi } from 'vitest';
import { AppState, type Backend, type Finished, type Status, type ToolsView, type View } from '$lib/app.svelte';
import Work from './Work.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

function done(file: string, encoder?: string): Finished {
	return {
		file,
		recipe: 'web',
		result: 'done',
		reason: null,
		detail: null,
		at: '2026-11-29T10:00:00Z',
		...(encoder ? { encoder } : {})
	};
}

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
	gpu: 'NVENC',
	lookingForGpu: false,
	gpuGivenUp: false,
	gpuSkipped: [],
	forceSoftware: false,
	limits: {},
	toolsMissing: false
};

function page(shown: Status): string {
	const app = new AppState({} as Backend);
	const view: View = { screen: 'work', status: shown, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, unusable: false } };
	app.view = view;
	const { body } = render(Work, { props: { app, status: shown } });
	return body.replace(/<!--.*?-->/g, '');
}

describe('work_screen_last_results', () => {
	test('a video says which encoder made it, an image does not', () => {
		const body = page({
			...status,
			recent: [done('a.mp4', 'NVENC'), done('b.mov', 'software'), done('c.jpg')]
		});
		expect(body).toContain('last results');
		expect(body).toContain('done (NVENC)');
		expect(body).toContain('done (software)');
		const image = body.slice(body.indexOf('c.jpg'));
		expect(image).toMatch(/>\s*done\s*</);
		expect(image).not.toContain('done (');
	});
});

describe('work_screen_enabled', () => {
	/** The switch's button. */
	const theSwitch = (body: string) => /<button[^>]*role="switch"[^>]*>/.exec(body)![0];
	/** The text of the hint the switch is described by. */
	function hint(body: string): string {
		const id = /aria-describedby="([^"]*)"/.exec(theSwitch(body))![1];
		return new RegExp(`<p[^>]*id="${id}"[^>]*>([^<]*)</p>`).exec(body)![1].trim();
	}

	test('the switch is "enabled", on while the app takes new work', () => {
		const body = page({ ...status, paused: false });
		expect(theSwitch(body)).toContain('aria-label="enabled"');
		expect(theSwitch(body)).toContain('aria-checked="true"');
		expect(body).not.toMatch(/>\s*pause\s*</);
		expect(hint(body)).toBe('takes new work as it comes.');
	});

	test('off while paused, with the sentence of a pause', () => {
		const body = page({ ...status, paused: true });
		expect(theSwitch(body)).toContain('aria-label="enabled"');
		expect(theSwitch(body)).toContain('aria-checked="false"');
		expect(hint(body)).toBe('finishes the job in hand and takes no new one.');
	});
});

describe('work_screen_connection', () => {
	/** The paragraph that says how the connection stands. */
	const said = (body: string) => /<p[^>]*role="status"[^>]*>([\s\S]*?)<\/p>/.exec(body)![1];

	test.each(['online', 'connecting', 'unreachable'] as const)('%s is said with a light of its own before the words', (connection) => {
		const line = said(page({ ...status, connection }));
		const light = /<span[^>]*data-light="([^"]*)"[^>]*>/.exec(line);
		expect(light?.[1]).toBe(connection);
		// The light is decoration: the words say it, so a screen reader hears them alone.
		expect(light![0]).toContain('aria-hidden="true"');
		expect(line.indexOf('data-light')).toBeLessThan(line.search(/[a-z]{4,}[^<"=]*$/));
	});

	test('only online glows', () => {
		const glows = (connection: Status['connection']) => said(page({ ...status, connection })).includes('animate-glow');
		expect(glows('online')).toBe(true);
		expect(glows('connecting')).toBe(false);
		expect(glows('unreachable')).toBe(false);
	});
});

describe('work_screen_updates', () => {
	const JOB = { id: 'j', file: 'a.jpg', recipe: 'web', stage: 'encoding' as const, percent: 40 };

	/** The Work screen of an app set up by `set`. */
	function shown(set: (app: AppState) => void, s: Status = status): string {
		const app = new AppState({} as Backend);
		app.view = { screen: 'work', status: s, version: '0.1.5', notice: null, tools: READY, scratch: { dir: null, unusable: false } };
		set(app);
		const { body } = render(Work, { props: { app, status: s } });
		return body.replace(/<!--.*?-->/g, '');
	}

	/** The text of the element whose id is `id`, which must be a live region of `role`. */
	function region(body: string, id: string, role: string): string {
		const found = body.match(new RegExp(`<p[^>]*id="${id}"[^>]*>([^<]*)</p>`));
		expect(found, id).not.toBeNull();
		expect(found![0]).toContain(`role="${role}"`);
		return found![1].trim();
	}

	function buttons(body: string): string[] {
		return [...body.matchAll(/<button[^>]*>([^<]*)<\/button>/g)].map((b) => b[1].trim());
	}

	test('below everything else, the version and a button to check for updates', () => {
		const body = shown(() => {}, { ...status, recent: [done('c.jpg')] });
		expect(body).toContain('version 0.1.5');
		expect(buttons(body)).toContain('check for updates');
		expect(body.indexOf('version 0.1.5')).toBeGreaterThan(body.indexOf('last results'));
		expect(region(body, 'updates-message', 'status')).toBe('');
		expect(region(body, 'updates-job', 'status')).toBe('');
		expect(region(body, 'updates-install-message', 'alert')).toBe('');
		expect(buttons(body)).not.toContain('update and restart');
	});

	test('the button is busy while it looks', () => {
		const body = shown((app) => (app.lookingForUpdates = true));
		expect(buttons(body)).toContain('looking for updates…');
		expect(buttons(body)).not.toContain('check for updates');
	});

	test('nothing newer found', async () => {
		const app = new AppState({ updateCheck: async () => null } as unknown as Backend);
		app.view = { screen: 'work', status, version: '0.1.5', notice: null, tools: READY, scratch: { dir: null, unusable: false } };
		await app.checkForUpdates();
		const { body: after } = render(Work, { props: { app, status } });
		expect(region(after.replace(/<!--.*?-->/g, ''), 'updates-message', 'status')).toBe('no newer version was found.');
	});

	test('a newer version: said, with update and restart, and the check for updates stays', () => {
		const body = shown((app) => (app.newer = '0.2.0'));
		expect(region(body, 'updates-message', 'status')).toBe('version 0.2.0 is out.');
		expect(buttons(body)).toEqual(expect.arrayContaining(['update and restart', 'check for updates']));
		expect(region(body, 'updates-job', 'status')).toBe('');
	});

	test('installing, and an install that failed', () => {
		const busy = shown((app) => {
			app.newer = '0.2.0';
			app.installing = true;
		});
		expect(buttons(busy)).toContain('downloading…');
		const failed = shown((app) => {
			app.newer = '0.2.0';
			app.installFailed = true;
		});
		expect(region(failed, 'updates-install-message', 'alert')).toBe('the update could not be installed. try again.');
	});

	test('with a job in hand, the job is said to start again after the update', () => {
		const body = shown((app) => (app.newer = '0.2.0'), { ...status, job: JOB });
		expect(region(body, 'updates-job', 'status')).toBe('the job in hand is started again after the update.');
	});
});
