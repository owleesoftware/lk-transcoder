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
	const view: View = { screen: 'work', status: shown, version: '0.1.0', notice: null, tools: READY };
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
		expect(body).toContain('Last results');
		expect(body).toContain('Done (NVENC)');
		expect(body).toContain('Done (software)');
		const image = body.slice(body.indexOf('c.jpg'));
		expect(image).toMatch(/>\s*Done\s*</);
		expect(image).not.toContain('Done (');
	});
});
