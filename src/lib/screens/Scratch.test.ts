import { render } from 'svelte/server';
import { describe, expect, test, vi } from 'vitest';
import { AppState, type Backend, type ToolsView, type View } from '$lib/app.svelte';
import Scratch from './Scratch.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const READY: ToolsView = { state: 'ready', pins: [], ffmpegDir: null, vipsDir: null, downloadFailed: false };
const DIR = 'E:\\Scratch';

/** The app on the scratch screen, with a back end that records each call and answers `word`. */
function onScratch(word: string | null = null) {
	const calls: string[] = [];
	const backend = {
		retryScratch: async () => {
			calls.push('retryScratch');
			return word;
		},
		chooseFolder: async () => {
			calls.push('chooseFolder');
			return 'F:\\other';
		},
		setScratchDir: async (dir: string | null) => {
			calls.push(`setScratchDir ${dir}`);
			return word;
		}
	} as Backend;
	const app = new AppState(backend);
	const view: View = {
		screen: 'work',
		status: null,
		version: '0.1.0',
		notice: null,
		tools: READY,
		scratch: { dir: DIR, root: `${DIR}\\lightkeeper-transcoder`, unusable: true }
	};
	app.view = view;
	return { app, calls };
}

function page(app: AppState): string {
	const { body } = render(Scratch, { props: { app } });
	return body.replace(/<!--.*?-->/g, '');
}

/** The text of the live region, which is in the page whatever the state. */
function alert(body: string): string {
	const found = body.match(/<p[^>]*id="scratch-screen-message"[^>]*>([^<]*)<\/p>/);
	expect(found, 'the live region is rendered').not.toBeNull();
	expect(found![0]).toContain('role="alert"');
	return found![1].trim();
}

const BUTTONS = ['try again', 'choose another folder', "use the app's own folder"];

describe('scratch_screen', () => {
	test('it says which folder cannot be used, and offers three ways on', () => {
		const body = page(onScratch().app);
		expect(body).toMatch(/<h1[^>]*>the scratch folder cannot be used<\/h1>/);
		expect(body).toContain(
			`the folder ${DIR} cannot be used: it cannot be made or written to, or another copy of the app is using it. if its drive is unplugged, plug it back in and try again, or choose another folder.`
		);
		const names = [...body.matchAll(/<button[^>]*>([^<]*)<\/button>/g)].map((b) => b[1].trim());
		expect(names).toEqual(BUTTONS);
		expect(alert(body)).toBe('');
	});

	test('the three buttons: try again, another folder chosen, and the app\'s own', async () => {
		const { app, calls } = onScratch();
		await app.retryScratch();
		await app.chooseScratch();
		await app.useOwnScratch();
		expect(calls).toEqual(['retryScratch', 'chooseFolder', 'setScratchDir F:\\other', 'setScratchDir null']);
	});

	test('a failure says its sentence', async () => {
		const { app } = onScratch('unusable');
		await app.retryScratch();
		expect(alert(page(app))).toBe('that folder cannot be used: it cannot be made or written to, or another copy of the app is using it.');
	});

	test('while one is under way, the buttons wait', () => {
		const { app } = onScratch();
		void app.useOwnScratch();
		const body = page(app);
		for (const b of body.matchAll(/<button[^>]*>([^<]*)<\/button>/g)) {
			expect(b[0], b[1]).toMatch(/\sdisabled(=""|\s|>|\/)/);
		}
	});
});
