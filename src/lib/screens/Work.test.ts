import { render } from 'svelte/server';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import { AppState, type Backend, type Finished, type Status, type ToolsView, type View } from '$lib/app.svelte';
import Work from './Work.svelte';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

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
	toolsMissing: false,
	stats: {
		images: { count: 0, originalBytes: 0, variantBytes: 0 },
		videos: { count: 0, originalBytes: 0, variantBytes: 0 }
	}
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

/** The attribute `disabled`, not a class that names it. */
const DISABLED = /\sdisabled(=""|\s|>|\/)/;

/** The app showing a view of work with this status. */
function appWith(backend: Backend, shown: Status): AppState {
	const app = new AppState(backend);
	app.view = { screen: 'work', status: shown, version: '0.1.0', notice: null, tools: READY, scratch: { dir: null, unusable: false } };
	return app;
}

/** Work as `app` shows it. */
function pageOf(app: AppState): string {
	const { body } = render(Work, { props: { app, status: app.status! } });
	return body.replace(/<!--.*?-->/g, '');
}

describe('work_screen_scratch', () => {
	beforeEach(() => invoke.mockReset());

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
		const body = pageOf(withScratch({ ...status, cacheBytes: 1_500_000_000, scratchFreeBytes: 2_340_000_000_000 }, 'D:\\scratch').app);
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
		// The lines of its errors and of a job in hand are in the page, empty.
		expect(body).toMatch(/<p id="scratch-message"[^>]*role="alert"[^>]*>\s*<\/p>/);
		expect(body).toMatch(/<p id="scratch-held"[^>]*role="status"[^>]*>\s*<\/p>/);
	});

	test("the app's own folder: the field is empty and its button cannot be pressed", () => {
		const body = pageOf(withScratch(status, null).app);
		expect(field(body)).toContain('value=""');
		expect(button(body, "use the app's own folder")).toMatch(DISABLED);
		expect(button(body, 'choose folder…')).not.toMatch(DISABLED);
	});

	test('no free space said when the system cannot be asked', () => {
		const body = pageOf(withScratch({ ...status, cacheBytes: 0, scratchFreeBytes: null }, null).app);
		expect(body).toContain('0 B used');
		expect(body).not.toContain('free on this disk');
	});

	test('a job in hand: the folder cannot be changed, and the line says why', () => {
		const body = pageOf(withScratch({ ...status, job: JOB }, 'D:\\scratch').app);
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
			const body = pageOf(app);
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

describe('work_screen_processed', () => {
	/** The lines of the part "processed". */
	function lines(body: string): string[] {
		const part = /<section[^>]*aria-labelledby="processed-heading"[^>]*>([\s\S]*?)<\/section>/.exec(body);
		expect(part, 'the part "processed"').not.toBeNull();
		expect(part![1]).toMatch(/<h2[^>]*id="processed-heading"[^>]*>processed<\/h2>/);
		return [...part![1].matchAll(/<p[^>]*>([^<]*)<\/p>/g)].map((p) => p[1].trim());
	}

	test('a fresh install shows zeros', () => {
		expect(lines(page(status))).toEqual([
			'0 images · 0 B of originals · 0 B of variants',
			'0 videos · 0 B of originals · 0 B of variants'
		]);
	});

	test('one of each is said in the singular', () => {
		const body = page({
			...status,
			stats: {
				images: { count: 1, originalBytes: 3_200_000, variantBytes: 410_000 },
				videos: { count: 1, originalBytes: 52_000_000, variantBytes: 9_000_000 }
			}
		});
		expect(lines(body)).toEqual([
			'1 image · 3.2 MB of originals · 410 kB of variants',
			'1 video · 52 MB of originals · 9 MB of variants'
		]);
	});

	test('many: the counts grouped in thousands, the sizes in decimal units', () => {
		const body = page({
			...status,
			stats: {
				images: { count: 1204, originalBytes: 3_200_000_000, variantBytes: 410_000_000 },
				videos: { count: 2_500_000, originalBytes: 1_500_000_000_000, variantBytes: 999 }
			}
		});
		expect(lines(body)).toEqual([
			'1,204 images · 3.2 GB of originals · 410 MB of variants',
			'2,500,000 videos · 1.5 TB of originals · 999 B of variants'
		]);
	});
});

describe('work_screen_order', () => {
	test('the header, enabled, the job in hand, processed, last results, scratch disk, then the version', () => {
		const body = page({ ...status, recent: [done('c.jpg')] });
		const at = [
			'>Studio PC<',
			'role="switch"',
			'nothing to do. waiting for work.',
			'>processed<',
			'>last results<',
			'>scratch disk<',
			'version 0.1.0',
			'id="updates-message"'
		].map((words) => {
			const n = body.indexOf(words);
			expect(n, words).toBeGreaterThanOrEqual(0);
			return n;
		});
		expect(at).toEqual([...at].sort((a, b) => a - b));
	});

	test('without last results, processed is followed by the scratch disk', () => {
		const body = page(status);
		expect(body).not.toContain('last results');
		expect(body.indexOf('>processed<')).toBeLessThan(body.indexOf('>scratch disk<'));
		expect(body.indexOf('>scratch disk<')).toBeLessThan(body.indexOf('version 0.1.0'));
	});
});
