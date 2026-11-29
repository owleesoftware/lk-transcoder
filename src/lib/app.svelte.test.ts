import { describe, expect, test } from 'vitest';
import { AppState, type Backend, type Status, type View } from './app.svelte';

const status: Status = {
	name: 'Studio PC',
	server: 'api.example.org',
	account: 'ana',
	connection: 'online',
	paused: false,
	job: null,
	recent: [],
	cacheBytes: 0
};

const connectView: View = { screen: 'connect', status: null, version: '0.1.0', notice: null };
const workView: View = { screen: 'work', status, version: '0.1.0', notice: null };

/** A backend that records the calls and lets the test send the events. */
function fake(first: View, connectAnswer: string | null = null) {
	const calls: string[] = [];
	let sendView: (view: View) => void = () => {};
	let askClose: () => void = () => {};
	const backend: Backend = {
		view: async () => first,
		connect: async (code) => {
			calls.push(`connect ${code}`);
			return connectAnswer;
		},
		setPaused: async (paused) => {
			calls.push(`setPaused ${paused}`);
		},
		clearCache: async () => {
			calls.push('clearCache');
			return 0;
		},
		disconnect: async () => {
			calls.push('disconnect');
		},
		quit: async () => {
			calls.push('quit');
		},
		keepWorking: async () => {
			calls.push('keepWorking');
		},
		onView: async (handler) => {
			sendView = handler;
			return () => {};
		},
		onCloseAsked: async (handler) => {
			askClose = handler;
			return () => {};
		}
	};
	return { backend, calls, sendView: (v: View) => sendView(v), askClose: () => askClose() };
}

describe('app_state', () => {
	test('a view of connect shows Connect and no tabs', async () => {
		const app = new AppState(fake(connectView).backend);
		await app.init();
		expect(app.screen).toBe('connect');
		expect(app.tabs).toEqual([]);
	});

	test('a view of work shows the tabs, Work first', async () => {
		const f = fake(connectView);
		const app = new AppState(f.backend);
		await app.init();
		app.tab = 'settings';
		f.sendView(workView);
		expect(app.screen).toBe('work');
		expect(app.tabs).toEqual(['work', 'settings']);
		expect(app.tab).toBe('work');
	});

	test('a close-asked event raises the question once, and Quit calls quit', async () => {
		const f = fake(workView);
		const app = new AppState(f.backend);
		await app.init();
		expect(app.closeAsked).toBe(false);
		f.askClose();
		expect(app.closeAsked).toBe(true);
		app.keepWorking();
		expect(app.closeAsked).toBe(false);
		f.askClose();
		f.askClose();
		expect(app.closeAsked).toBe(true);
		await app.quit();
		expect(f.calls).toEqual(['keepWorking', 'quit']);
	});

	test('a failed connect keeps the typed code and shows its sentence', async () => {
		const f = fake(connectView, 'invalid_code');
		const app = new AppState(f.backend);
		await app.init();
		app.code = 'https://api.example.org#spent';
		await app.connect();
		expect(f.calls).toEqual(['connect https://api.example.org#spent']);
		expect(app.code).toBe('https://api.example.org#spent');
		expect(app.connecting).toBe(false);
		expect(app.message).toBe(
			'This code is not valid or has been used. Get a new code under Queue in Lightkeeper.'
		);
	});

	test('a notice of the view is said on Connect', async () => {
		const app = new AppState(fake({ ...connectView, notice: 'unauthorized' }).backend);
		await app.init();
		expect(app.notice).toBe(
			'This transcoder is no longer connected. Get a new code under Queue in Lightkeeper.'
		);
	});
});
