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
	cacheBytes: 0,
	gpu: null,
	lookingForGpu: false,
	gpuGivenUp: false,
	forceSoftware: false,
	limits: {}
};

const connectView: View = { screen: 'connect', status: null, version: '0.1.0', notice: null };
const workView: View = { screen: 'work', status, version: '0.1.0', notice: null };

/** A backend that records the calls and lets the test send the events. */
function fake(
	first: View,
	connectAnswer: string | null = null,
	update: () => Promise<string | null> = async () => null
) {
	const calls: string[] = [];
	let installs = 0;
	let sendView: (view: View) => void = () => {};
	let askClose: () => void = () => {};
	const backend: Backend = {
		updateCheck: update,
		updateInstall: async () => {
			calls.push('updateInstall');
			installs += 1;
			if (installs === 1) throw new Error('the download stopped');
		},
		view: async () => {
			calls.push('view');
			return first;
		},
		connect: async (code) => {
			calls.push(`connect ${code}`);
			return connectAnswer;
		},
		setPaused: async (paused) => {
			calls.push(`setPaused ${paused}`);
		},
		setForceSoftware: async (on) => {
			calls.push(`setForceSoftware ${on}`);
			return true;
		},
		setLimits: async () => {
			calls.push('setLimits');
			return true;
		},
		showLicences: async () => {
			calls.push('showLicences');
			return true;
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
		expect(f.calls).toEqual(['view', 'keepWorking', 'quit']);
	});

	test('a failed connect keeps the typed code and shows its sentence', async () => {
		const f = fake(connectView, 'invalid_code');
		const app = new AppState(f.backend);
		await app.init();
		app.code = 'https://api.example.org#spent';
		await app.connect();
		expect(f.calls).toEqual(['view', 'connect https://api.example.org#spent']);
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

describe('update_gate', () => {
	test('until the check answers, nothing but the check is shown', async () => {
		let answer: (version: string | null) => void = () => {};
		const f = fake(workView, null, () => new Promise((resolve) => (answer = resolve)));
		const app = new AppState(f.backend);
		const started = app.init();
		expect(app.checking).toBe(true);
		expect(app.screen).toBeNull();
		answer(null);
		await started;
		expect(app.checking).toBe(false);
		expect(app.screen).toBe('work');
	});

	test('a newer version shows only Update required, and the view is never asked for', async () => {
		const f = fake(workView, null, async () => '0.2.0');
		const app = new AppState(f.backend);
		await app.init();
		expect(app.checking).toBe(false);
		expect(app.required).toBe('0.2.0');
		expect(app.screen).toBeNull();
		expect(f.calls).toEqual([]);
		f.sendView(workView);
		expect(app.screen).toBeNull();
	});

	test('no newer version, or a check that fails, shows the app', async () => {
		for (const update of [async () => null, () => Promise.reject(new Error('offline'))]) {
			const f = fake(workView, null, update);
			const app = new AppState(f.backend);
			await app.init();
			expect(app.required).toBeNull();
			expect(app.screen).toBe('work');
			expect(f.calls).toEqual(['view']);
		}
	});

	test('an install that fails says so and offers the button again', async () => {
		const f = fake(workView, null, async () => '0.2.0');
		const app = new AppState(f.backend);
		await app.init();
		const installing = app.installUpdate();
		expect(app.installing).toBe(true);
		await installing;
		expect(app.installing).toBe(false);
		expect(app.updateMessage).toBe('The update could not be installed. Try again.');
		await app.installUpdate();
		expect(f.calls).toEqual(['updateInstall', 'updateInstall']);
		expect(app.updateMessage).toBe('');
	});
});
