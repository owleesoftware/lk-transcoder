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
