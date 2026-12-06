import { describe, expect, test } from 'vitest';
import { AppState, type Backend, type Status, type ToolsView, type View } from './app.svelte';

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
	toolsMissing: false,
	drives: [],
	searchingDrives: false,
	stats: {
		images: { count: 0, originalBytes: 0, variantBytes: 0 },
		videos: { count: 0, originalBytes: 0, variantBytes: 0 }
	}
};

const OWN_SCRATCH = { dir: null, root: 'C:\\data', unusable: false };
const connectView: View = { screen: 'connect', status: null, version: '0.1.0', notice: null, tools: READY, scratch: OWN_SCRATCH };
const workView: View = { screen: 'work', status, version: '0.1.0', notice: null, tools: READY, scratch: OWN_SCRATCH };

/** A backend that records the calls and lets the test send the events. */
function fake(
	first: View,
	connectAnswer: string | null = null,
	update: (again: boolean) => Promise<string | null> = async () => null,
	dirsAnswer: string | null = null,
	chosen: string | null = null,
	fetchAnswer: string | null = null,
	fetchEnds: Promise<void> = Promise.resolve(),
	checkedAgain: string[] = [],
	driveAnswer: string | null = null
) {
	const calls: string[] = [];
	/** The `again` of each update check, in order. */
	const checks: boolean[] = [];
	let installs = 0;
	let sendView: (view: View) => void = () => {};
	let askClose: () => void = () => {};
	const backend: Backend = {
		updateCheck: (again) => {
			checks.push(again);
			return update(again);
		},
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
		openLightkeeper: async () => {
			calls.push('openLightkeeper');
			return true;
		},
		checkInAgain: async () => {
			calls.push('checkInAgain');
			return checkedAgain.shift() ?? 'unreachable';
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
		fetchTools: async () => {
			calls.push('fetchTools');
			await fetchEnds;
			return fetchAnswer;
		},
		cancelFetchTools: async () => {
			calls.push('cancelFetchTools');
			return true;
		},
		setToolsDirs: async (ffmpegDir, vipsDir) => {
			calls.push(`setToolsDirs ${ffmpegDir} ${vipsDir}`);
			return dirsAnswer;
		},
		chooseFolder: async () => {
			calls.push('chooseFolder');
			return chosen;
		},
		setScratchDir: async (dir) => {
			calls.push(`setScratchDir ${dir}`);
			return dirsAnswer;
		},
		retryScratch: async () => {
			calls.push('retryScratch');
			return dirsAnswer;
		},
		searchDrives: async () => {
			calls.push('searchDrives');
			return true;
		},
		setDriveFolder: async (locationId, folder) => {
			calls.push(`setDriveFolder ${locationId} ${folder}`);
			return driveAnswer;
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
	return { backend, calls, checks, sendView: (v: View) => sendView(v), askClose: () => askClose() };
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
			'this code is not valid or has been used. get a new code under queue in lightkeeper.'
		);
	});

	test('a notice of the view is said on Connect', async () => {
		const app = new AppState(fake({ ...connectView, notice: 'unauthorized' }).backend);
		await app.init();
		expect(app.notice).toBe(
			'this transcoder is no longer connected. get a new code under queue in lightkeeper.'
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

	test('a newer version shows only update required, and the view is never asked for', async () => {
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
		expect(app.updateMessage).toBe('the update could not be installed. try again.');
		await app.installUpdate();
		expect(f.calls).toEqual(['updateInstall', 'updateInstall']);
		expect(app.updateMessage).toBe('');
	});
});

/** Lets the promises that are due run. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

const requiredView: View = { ...workView, status: { ...status, connection: 'update_required' } };

describe('update_required', () => {
	test('update_required from the server shows update required and looks again', async () => {
		const asked: boolean[] = [];
		let answer: (version: string | null) => void = () => {};
		const f = fake(workView, null, (again) => {
			asked.push(again);
			return again ? new Promise((resolve) => (answer = resolve)) : Promise.resolve(null);
		});
		const app = new AppState(f.backend);
		await app.init();
		expect(asked).toEqual([false]);
		expect(app.page).toBe('work');
		f.sendView(requiredView);
		expect(app.page).toBe('update');
		expect(app.required).toBeNull();
		expect(asked).toEqual([false, true]);
		expect(app.looking).toBe(true);
		f.sendView(requiredView);
		await app.lookForUpdate();
		expect(asked).toEqual([false, true]);
		answer('0.2.1');
		await settle();
		expect(app.looking).toBe(false);
		expect(app.required).toBe('0.2.1');
		expect(app.page).toBe('update');
	});

	test('a look that finds nothing leaves update required with nothing to install', async () => {
		const answers: Array<(again: boolean) => Promise<string | null>> = [
			async () => null,
			(again) => (again ? Promise.reject(new Error('offline')) : Promise.resolve(null))
		];
		for (const update of answers) {
			const f = fake(workView, null, update);
			const app = new AppState(f.backend);
			await app.init();
			expect(app.lookedAgain).toBe(false);
			f.sendView(requiredView);
			await settle();
			expect(app.page).toBe('update');
			expect(app.required).toBeNull();
			expect(app.lookedAgain).toBe(true);
			expect(app.looking).toBe(false);
		}
	});

	test('check again, when no newer version is out, checks in once more: refused again, the screen stays', async () => {
		const asked: boolean[] = [];
		const f = fake(workView, null, async (again) => {
			asked.push(again);
			return null;
		}, null, null, null, Promise.resolve(), ['update_required', 'unreachable']);
		const app = new AppState(f.backend);
		await app.init();
		f.sendView(requiredView);
		await settle();
		expect(app.lookedAgain).toBe(true);
		expect(f.calls).not.toContain('checkInAgain');
		await app.checkAgain();
		expect(asked).toEqual([false, true, true]);
		expect(f.calls.filter((c) => c === 'checkInAgain')).toHaveLength(1);
		expect(app.checkedAgain).toBe('update_required');
		expect(app.page).toBe('update');
		await app.checkAgain();
		expect(app.checkedAgain).toBe('unreachable');
		expect(app.page).toBe('update');
	});

	test('check again taken by the server: the work goes on and the screen goes away', async () => {
		const f = fake(workView, null, async () => null, null, null, null, Promise.resolve(), ['working']);
		const app = new AppState(f.backend);
		await app.init();
		f.sendView(requiredView);
		await settle();
		await app.checkAgain();
		expect(app.checkedAgain).toBe('working');
		f.sendView(workView);
		expect(app.page).toBe('work');
		f.sendView(requiredView);
		expect(app.checkedAgain).toBeNull();
		expect(app.page).toBe('update');
	});

	test('check again that finds a newer version does not check in', async () => {
		let n = 0;
		const f = fake(workView, null, async () => (n++ < 2 ? null : '0.2.1'));
		const app = new AppState(f.backend);
		await app.init();
		f.sendView(requiredView);
		await settle();
		await app.checkAgain();
		expect(app.required).toBe('0.2.1');
		expect(f.calls).not.toContain('checkInAgain');
	});

	test('a version offered by check for updates is required only once the server answers update_required', async () => {
		const f = fake(workView, null, async (again) => (again ? '0.2.1' : null));
		const app = new AppState(f.backend);
		await app.init();
		await app.checkForUpdates();
		expect(app.newer).toBe('0.2.1');
		expect(app.required).toBeNull();
		expect(app.page).toBe('work');
		f.sendView(requiredView);
		await settle();
		expect(app.required).toBe('0.2.1');
		expect(app.page).toBe('update');
		expect(f.checks).toEqual([false, true, true]);
	});

	test('the start looks once, not again', async () => {
		const asked: boolean[] = [];
		const f = fake(workView, null, async (again) => {
			asked.push(again);
			return null;
		});
		await new AppState(f.backend).init();
		expect(asked).toEqual([false]);
	});
});

const PINS = [
	{ name: 'ffmpeg', version: '9.1', licence: 'GNU GPL, version 3 or later', from: 'github.com/a/ffmpeg.zip' },
	{ name: 'libvips', version: '8.18.8', licence: 'GNU LGPL, version 2.1 or later', from: 'github.com/b/vips.zip' }
];

function toolsView(state: object, dirs: Partial<ToolsView> = {}): View {
	const tools = { pins: PINS, ffmpegDir: null, vipsDir: null, downloadFailed: false, ...state, ...dirs } as ToolsView;
	return { ...connectView, tools };
}

describe('screen_order', () => {
	test('checking for updates, update required, tools, then connect or work', async () => {
		let answer: (version: string | null) => void = () => {};
		const f = fake(toolsView({ state: 'checking' }), null, () => new Promise((resolve) => (answer = resolve)));
		const app = new AppState(f.backend);
		const started = app.init();
		expect(app.page).toBe('checking');
		answer(null);
		await started;
		expect(app.page).toBe('tools');
		for (const state of [
			{ state: 'missing', reason: null, name: null, bytes: 1 },
			{ state: 'downloading', done: 0, total: 1 },
			{ state: 'failed', reason: 'unpack' }
		]) {
			f.sendView(toolsView(state));
			expect(app.page, state.state).toBe('tools');
		}
		f.sendView(toolsView({ state: 'ready' }));
		expect(app.page).toBe('connect');
		f.sendView({ ...workView, tools: { ...READY, pins: PINS } });
		expect(app.page).toBe('work');
		f.sendView({ ...workView, tools: { ...READY, state: 'missing', reason: null, name: null, bytes: 1 } as ToolsView });
		expect(app.page).toBe('tools');
	});

	test('an update required comes before the tools', async () => {
		const app = new AppState(fake(toolsView({ state: 'missing', reason: null, name: null, bytes: 1 }), null, async () => '0.2.0').backend);
		await app.init();
		expect(app.page).toBe('update');
	});
});

describe('tools_state', () => {
	test('the percent is whole, never above 100 and never goes back', () => {
		const app = new AppState(fake(connectView).backend);
		const at = (done: number, total: number) => {
			app.view = toolsView({ state: 'downloading', done, total });
			return app.toolsPercent;
		};
		expect(at(0, 1000)).toBe(0);
		expect(at(129, 1000)).toBe(12);
		expect(at(999, 1000)).toBe(99);
		expect(at(500, 1000)).toBe(99);
		expect(at(2000, 1000)).toBe(100);
		expect(at(1000, 0)).toBe(100);
		app.view = toolsView({ state: 'missing', reason: null, name: null, bytes: 1 });
		expect(app.toolsPercent).toBe(0);
		expect(at(10, 1000)).toBe(1);
	});

	test('the megabytes are decimal and whole', () => {
		const app = new AppState(fake(connectView).backend);
		app.view = toolsView({ state: 'missing', reason: null, name: null, bytes: 130_939_305 });
		expect(app.toolsMegabytes).toBe(131);
		app.view = toolsView({ state: 'missing', reason: null, name: null, bytes: 1_499_999 });
		expect(app.toolsMegabytes).toBe(1);
	});

	test('each failure and each folder that does not pass has its sentence', () => {
		const app = new AppState(fake(connectView).backend);
		const said = (state: object) => {
			app.view = toolsView(state);
			return app.toolsMessage;
		};
		expect(said({ state: 'failed', reason: 'unreachable' })).toBe(
			'the download failed. check the connection and try again.'
		);
		expect(said({ state: 'failed', reason: 'refused', name: 'libvips' })).toBe(
			"libvips could not be downloaded from its maker's address. use a copy of your own, or look for a newer version of this app."
		);
		expect(said({ state: 'failed', reason: 'refused', name: 'ffmpeg' })).toBe(
			"FFmpeg could not be downloaded from its maker's address. use a copy of your own, or look for a newer version of this app."
		);
		expect(said({ state: 'missing', reason: 'removed', name: 'ffprobe.exe', bytes: 1 })).toBe(
			'ffprobe.exe was removed after the download, perhaps by an antivirus program. allow it there, or use a copy of your own.'
		);
		expect(said({ state: 'failed', reason: 'notTheFile' })).toBe(
			'the file was not the one expected. try again later, or use a copy of your own.'
		);
		expect(said({ state: 'failed', reason: 'noSpace', needs: 262_011_421 })).toBe(
			'needs 262 MB free on this disk.'
		);
		expect(said({ state: 'failed', reason: 'unpack' })).toBe('the files could not be unpacked.');
		expect(said({ state: 'missing', reason: 'file', name: 'ffprobe.exe', bytes: 0 })).toBe(
			'ffprobe.exe is not in that folder.'
		);
		expect(said({ state: 'missing', reason: 'tool', name: 'vips', bytes: 0 })).toBe('vips did not start.');
		expect(said({ state: 'missing', reason: 'encoder', name: 'libx265', bytes: 0 })).toBe(
			'that FFmpeg has no libx265 encoder.'
		);
		expect(said({ state: 'missing', reason: null, name: null, bytes: 1 })).toBe('');
		expect(said({ state: 'downloading', done: 0, total: 1 })).toBe('');
	});

	test('Download, Cancel and the folders are sent to the back end', async () => {
		const f = fake(toolsView({ state: 'missing', reason: null, name: null, bytes: 1 }, { vipsDir: 'D:\\vips' }), null, async () => null, null, 'C:\\ffmpeg');
		const app = new AppState(f.backend);
		await app.init();
		app.fetchTools();
		app.cancelFetchTools();
		// A folder is set: the fields are open.
		expect(app.foldersOpen).toBe(true);
		app.editDir('ffmpegDir', '  C:\\Tools\\ffmpeg  ');
		expect(app.dirText('ffmpegDir')).toBe('  C:\\Tools\\ffmpeg  ');
		await app.commitDir('ffmpegDir');
		await app.chooseFolder('ffmpegDir');
		await app.useDownload('vipsDir');
		expect(f.calls).toEqual([
			'view',
			'fetchTools',
			'cancelFetchTools',
			'setToolsDirs C:\\Tools\\ffmpeg D:\\vips',
			'chooseFolder',
			'setToolsDirs C:\\ffmpeg D:\\vips',
			'setToolsDirs null null'
		]);
		expect(app.dirsMessage).toBe('');
	});

	test('no folder set: the fields are closed until asked for', async () => {
		const app = new AppState(fake(toolsView({ state: 'missing', reason: null, name: null, bytes: 1 })).backend);
		await app.init();
		expect(app.foldersOpen).toBe(false);
		app.toggleFolders();
		expect(app.foldersOpen).toBe(true);
	});

	test('a folder refused puts the field back and says why', async () => {
		for (const [word, sentence] of [
			['folder', 'enter the whole path of a folder, or leave it empty.'],
			['settings', 'the setting could not be saved. try again.']
		]) {
			const f = fake(toolsView({ state: 'missing', reason: null, name: null, bytes: 1 }), null, async () => null, word);
			const app = new AppState(f.backend);
			await app.init();
			app.editDir('vipsDir', 'vips');
			await app.commitDir('vipsDir');
			expect(app.dirText('vipsDir')).toBe('');
			expect(app.dirsMessage).toBe(sentence);
		}
	});

	test('a command that fails unexpectedly says the download failed, until it is asked again', async () => {
		const MISSING = { state: 'missing', reason: null, name: null, bytes: 1 };
		const f = fake(toolsView(MISSING), null, async () => null, null, null, 'failed');
		const app = new AppState(f.backend);
		await app.init();
		expect(app.toolsMessage).toBe('');
		await app.fetchTools();
		expect(app.toolsMessage).toBe('the download failed. check the connection and try again.');
		expect(app.toolsBusy).toBe(false);
		f.sendView(toolsView({ state: 'downloading', done: 0, total: 1 }));
		expect(app.toolsMessage).toBe('');

		f.sendView(toolsView(MISSING));
		await app.fetchTools();
		expect(app.toolsMessage).toBe('the download failed. check the connection and try again.');
		await app.useDownload('vipsDir');
		expect(app.toolsMessage).toBe('');
		expect(app.toolsDownloadFailed).toBe(false);

		await app.fetchTools();
		f.sendView(toolsView({ state: 'missing', reason: 'file', name: 'vips.exe', bytes: 0 }));
		expect(app.toolsMessage).toBe('vips.exe is not in that folder.');
	});

	test('a cancel that fails says nothing: the download goes on and shows its progress', async () => {
		const cancelling = fake(toolsView({ state: 'downloading', done: 1, total: 4 }));
		cancelling.backend.cancelFetchTools = async () => false;
		const app = new AppState(cancelling.backend);
		await app.init();
		await app.cancelFetchTools();
		expect(app.toolsMessage).toBe('');
		expect(app.toolsDownloadFailed).toBe(false);
		cancelling.sendView(toolsView({ state: 'downloading', done: 2, total: 4 }));
		expect(app.toolsMessage).toBe('');
		expect(app.toolsPercent).toBe(50);
	});

	test('a folder picker that fails says the setting could not be saved', async () => {
		const f = fake(toolsView({ state: 'missing', reason: null, name: null, bytes: 1 }));
		f.backend.chooseFolder = async () => {
			throw 'Command choose_folder not allowed';
		};
		const app = new AppState(f.backend);
		await app.init();
		await app.chooseFolder('vipsDir');
		expect(app.dirsMessage).toBe('the setting could not be saved. try again.');
	});

	test('a folder picker closed without a choice saves nothing', async () => {
		const f = fake(toolsView({ state: 'missing', reason: null, name: null, bytes: 1 }));
		const app = new AppState(f.backend);
		await app.init();
		await app.chooseFolder('vipsDir');
		expect(f.calls).toEqual(['view', 'chooseFolder']);
	});
});

describe('tools_held_and_busy', () => {
	const MISSING = { state: 'missing', reason: null, name: null, bytes: 1 };

	test('while a download is asked for, Download does nothing more', async () => {
		let end: () => void = () => {};
		const ends = new Promise<void>((resolve) => (end = resolve));
		const f = fake(toolsView(MISSING), null, async () => null, null, null, null, ends);
		const app = new AppState(f.backend);
		await app.init();
		expect(app.toolsBusy).toBe(false);
		const first = app.fetchTools();
		expect(app.toolsBusy).toBe(true);
		void app.fetchTools();
		end();
		await first;
		expect(app.toolsBusy).toBe(false);
		expect(f.calls).toEqual(['view', 'fetchTools']);
	});

	test('a look under way (checking, downloading, a folder being saved) is busy too', async () => {
		const app = new AppState(fake(connectView).backend);
		app.view = toolsView({ state: 'checking' });
		expect(app.toolsBusy).toBe(true);
		app.view = toolsView({ state: 'downloading', done: 0, total: 1 });
		expect(app.toolsBusy).toBe(true);
		app.view = toolsView(MISSING);
		expect(app.toolsBusy).toBe(false);
		app.editDir('vipsDir', '/v');
		const saving = app.commitDir('vipsDir');
		expect(app.toolsBusy).toBe(true);
		await saving;
		expect(app.toolsBusy).toBe(false);
	});

	test('a job in hand holds the tools, and says so', () => {
		const app = new AppState(fake(connectView).backend);
		app.view = { ...workView, tools: { ...READY, pins: PINS } };
		expect(app.toolsHeld).toBe(false);
		expect(app.toolsHeldMessage).toBe('');
		const job = { id: 'j', file: 'a.jpg', recipe: 'web', stage: 'encoding' as const, percent: 40 };
		app.view = { ...workView, status: { ...status, job }, tools: { ...READY, pins: PINS } };
		expect(app.toolsHeld).toBe(true);
		expect(app.toolsHeldMessage).toBe('the tools can be changed when the job in hand has finished.');
	});

	test('a command refused for a job in hand says so too', async () => {
		const f = fake({ ...workView, tools: { ...READY, pins: PINS } }, null, async () => null, 'job', null, 'job');
		const app = new AppState(f.backend);
		await app.init();
		await app.fetchTools();
		expect(app.toolsHeldMessage).toBe('the tools can be changed when the job in hand has finished.');
		app.editDir('vipsDir', 'C:\\v');
		await app.commitDir('vipsDir');
		expect(app.dirText('vipsDir')).toBe('');
		expect(app.dirsMessage).toBe('');
		f.sendView({ ...workView, tools: { ...READY, pins: PINS } });
		expect(app.toolsHeld).toBe(false);
	});
});

describe('drives', () => {
	const PHOTOS = { locationId: 'a1', name: 'photos', path: null };
	const withDrives = (drives: Status['drives']): View => ({ ...workView, status: { ...status, drives } });
	const pick = (chosen: string | null, answer: string | null) =>
		fake(withDrives([PHOTOS]), null, async () => null, null, chosen, null, Promise.resolve(), [], answer);

	test('a folder chosen for a drive is given with its id', async () => {
		const f = pick('E:\\photos', null);
		const app = new AppState(f.backend);
		await app.init();
		await app.chooseDriveFolder(PHOTOS);
		expect(f.calls).toEqual(['view', 'chooseFolder', 'setDriveFolder a1 E:\\photos']);
		expect(app.driveMessage(PHOTOS)).toBe('');
	});

	test('a folder of another store is said to be not that drive, until it is found', async () => {
		const f = pick('E:\\theirs', 'other');
		const app = new AppState(f.backend);
		await app.init();
		await app.chooseDriveFolder(PHOTOS);
		expect(app.driveMessage(PHOTOS)).toBe('that folder is not photos.');
		expect(app.driveMessage({ ...PHOTOS, locationId: 'b2', name: 'videos' })).toBe('');
		expect(app.driveMessage({ ...PHOTOS, path: 'E:\\photos' })).toBe('');
	});

	test('a folder not saved, or a picker that failed, is said', async () => {
		const f = pick('E:\\photos', 'settings');
		const app = new AppState(f.backend);
		await app.init();
		await app.chooseDriveFolder(PHOTOS);
		expect(app.driveMessage(PHOTOS)).toBe('the setting could not be saved. try again.');
		const broken = fake(withDrives([PHOTOS]));
		broken.backend.chooseFolder = async () => {
			throw new Error('no picker');
		};
		const again = new AppState(broken.backend);
		await again.init();
		await again.chooseDriveFolder(PHOTOS);
		expect(again.driveMessage(PHOTOS)).toBe('the setting could not be saved. try again.');
	});

	test('a picker closed without a folder changes nothing', async () => {
		const f = pick(null, null);
		const app = new AppState(f.backend);
		await app.init();
		await app.chooseDriveFolder(PHOTOS);
		expect(f.calls).toEqual(['view', 'chooseFolder']);
	});

	test('search again asks the back end', async () => {
		const f = pick(null, null);
		const app = new AppState(f.backend);
		await app.init();
		await app.searchDrives();
		expect(f.calls).toEqual(['view', 'searchDrives']);
	});
});

describe('scratch', () => {
	const UNUSABLE = { dir: 'E:\\scratch', root: 'E:\\scratch\\lightkeeper-transcoder', unusable: true };

	test('a scratch folder that cannot be used is shown instead of work, after the tools, never over connect', async () => {
		const f = fake({ ...workView, status: null, scratch: UNUSABLE });
		const app = new AppState(f.backend);
		await app.init();
		expect(app.page).toBe('scratch');
		f.sendView({ ...connectView, scratch: UNUSABLE });
		expect(app.page).toBe('connect');
		f.sendView({ ...workView, status: null, scratch: UNUSABLE, tools: { ...READY, state: 'checking' } as ToolsView });
		expect(app.page).toBe('tools');
		f.sendView(workView);
		expect(app.page).toBe('work');
	});

	test('an update required comes before it', async () => {
		const app = new AppState(fake({ ...workView, status: null, scratch: UNUSABLE }, null, async () => '0.2.0').backend);
		await app.init();
		expect(app.page).toBe('update');
	});

	test('the scratch screen\'s three buttons', async () => {
		const f = fake({ ...workView, status: null, scratch: UNUSABLE }, null, async () => null, null, 'F:\\other');
		const app = new AppState(f.backend);
		await app.init();
		await app.retryScratch();
		await app.chooseScratch();
		await app.useOwnScratch();
		expect(f.calls).toEqual(['view', 'retryScratch', 'chooseFolder', 'setScratchDir F:\\other', 'setScratchDir null']);
		expect(app.scratchMessage).toBe('');
	});

	test('each word has its sentence, after a folder chosen and after a try again', async () => {
		for (const [word, sentence] of [
			['folder', 'that is not the whole path of a folder.'],
			['unusable', 'that folder cannot be used: it cannot be made or written to, or another copy of the app is using it.'],
			['job', 'the folder was not changed: a job is in hand. change it when the job has finished.'],
			['settings', 'the setting could not be saved. try again.']
		]) {
			const f = fake(workView, null, async () => null, word, 'F:\\other');
			const app = new AppState(f.backend);
			await app.init();
			await app.chooseScratch();
			expect(f.calls, word).toEqual(['view', 'chooseFolder', 'setScratchDir F:\\other']);
			expect(app.scratchMessage, word).toBe(sentence);
			await app.retryScratch();
			expect(app.scratchMessage, word).toBe(sentence);
		}
	});

	test('nothing is typed: the folder is chosen in the system\'s picker or given back', () => {
		const app = new AppState(fake(workView).backend);
		for (const gone of ['scratchText', 'editScratch', 'commitScratch']) {
			expect(gone in app, gone).toBe(false);
		}
	});

	test('a folder picker that fails says the setting could not be saved; one closed saves nothing', async () => {
		const f = fake(workView);
		const app = new AppState(f.backend);
		await app.init();
		await app.chooseScratch();
		expect(f.calls).toEqual(['view', 'chooseFolder']);
		f.backend.chooseFolder = async () => {
			throw 'Command choose_folder not allowed';
		};
		await app.chooseScratch();
		expect(app.scratchMessage).toBe('the setting could not be saved. try again.');
	});

	test('a job in hand holds the scratch folder, and says so', () => {
		const app = new AppState(fake(connectView).backend);
		app.view = workView;
		expect(app.scratchHeld).toBe(false);
		expect(app.scratchHeldMessage).toBe('');
		const job = { id: 'j', file: 'a.jpg', recipe: 'web', stage: 'encoding' as const, percent: 40 };
		app.view = { ...workView, status: { ...status, job } };
		expect(app.scratchHeld).toBe(true);
		expect(app.scratchHeldMessage).toBe('the scratch disk can be changed when the job in hand has finished.');
	});

	test('while a change is saved, the buttons wait', async () => {
		let end: (word: string | null) => void = () => {};
		const f = fake(workView);
		f.backend.setScratchDir = () => new Promise((resolve) => (end = resolve));
		const app = new AppState(f.backend);
		await app.init();
		const saving = app.useOwnScratch();
		expect(app.scratchBusy).toBe(true);
		end(null);
		await saving;
		expect(app.scratchBusy).toBe(false);
	});
});

describe('update_from_work', () => {
	const JOB = { id: 'j', file: 'a.jpg', recipe: 'web', stage: 'encoding' as const, percent: 40 };

	test('the start looks once, the button looks again', async () => {
		const f = fake(workView);
		const app = new AppState(f.backend);
		await app.init();
		expect(f.checks).toEqual([false]);
		await app.checkForUpdates();
		expect(f.checks).toEqual([false, true]);
	});

	test('looking, then nothing newer found', async () => {
		let answer: (version: string | null) => void = () => {};
		let first = true;
		const f = fake(workView, null, () => {
			if (first) {
				first = false;
				return Promise.resolve(null);
			}
			return new Promise((resolve) => (answer = resolve));
		});
		const app = new AppState(f.backend);
		await app.init();
		expect(app.updatesMessage).toBe('');
		const looking = app.checkForUpdates();
		expect(app.lookingForUpdates).toBe(true);
		expect(app.updatesMessage).toBe('');
		void app.checkForUpdates();
		expect(f.checks).toEqual([false, true]);
		answer(null);
		await looking;
		expect(app.lookingForUpdates).toBe(false);
		expect(app.newer).toBeNull();
		expect(app.updatesMessage).toBe('no newer version was found.');
	});

	test('a look that fails is nothing found too', async () => {
		let n = 0;
		const f = fake(workView, null, () => (n++ === 0 ? Promise.resolve(null) : Promise.reject(new Error('offline'))));
		const app = new AppState(f.backend);
		await app.init();
		await app.checkForUpdates();
		expect(app.newer).toBeNull();
		expect(app.updatesMessage).toBe('no newer version was found.');
	});

	test('a newer version found from the button is offered, and the app works on', async () => {
		let n = 0;
		const f = fake(workView, null, async () => (n++ === 0 ? null : '0.2.0'));
		const app = new AppState(f.backend);
		await app.init();
		await app.checkForUpdates();
		expect(app.newer).toBe('0.2.0');
		expect(app.updatesMessage).toBe('version 0.2.0 is out.');
		expect(app.required).toBeNull();
		expect(app.page).toBe('work');
		f.sendView({ ...workView, status: { ...status, paused: true } });
		expect(app.status?.paused).toBe(true);
		expect(app.page).toBe('work');
	});

	test('update and restart installs; one that fails says so, and can be pressed again', async () => {
		let n = 0;
		const f = fake(workView, null, async () => (n++ === 0 ? null : '0.2.0'));
		const app = new AppState(f.backend);
		await app.init();
		await app.checkForUpdates();
		const installing = app.installUpdate();
		expect(app.installing).toBe(true);
		await installing;
		expect(app.installing).toBe(false);
		expect(app.updateMessage).toBe('the update could not be installed. try again.');
		await app.installUpdate();
		expect(f.calls).toEqual(['view', 'updateInstall', 'updateInstall']);
		expect(app.updateMessage).toBe('');
	});

	test('with a job in hand, it says the job is started again after the update', async () => {
		let n = 0;
		const f = fake({ ...workView, status: { ...status, job: JOB } }, null, async () => (n++ === 0 ? null : '0.2.0'));
		const app = new AppState(f.backend);
		await app.init();
		expect(app.updateJobMessage).toBe('');
		await app.checkForUpdates();
		expect(app.updateJobMessage).toBe('the job in hand is started again after the update.');
		f.sendView(workView);
		expect(app.updateJobMessage).toBe('');
	});
});

describe('sentences_that_stop_being_true', () => {
	const JOB = { id: 'j', file: 'a.jpg', recipe: 'web', stage: 'encoding' as const, percent: 40 };
	const JOB_SENTENCE = 'the folder was not changed: a job is in hand. change it when the job has finished.';

	test('the job word goes when the job in hand ends', async () => {
		const f = fake({ ...workView, status: { ...status, job: JOB } }, null, async () => null, 'job');
		const app = new AppState(f.backend);
		await app.init();
		await app.useOwnScratch();
		expect(app.scratchMessage).toBe(JOB_SENTENCE);
		f.sendView({ ...workView, status: { ...status, job: JOB, percent: 50 } as typeof status });
		expect(app.scratchMessage).toBe(JOB_SENTENCE);
		f.sendView(workView);
		expect(app.scratchMessage).toBe('');
	});

	test('a failed install is not said after a later look', async () => {
		let n = 0;
		const f = fake(workView, null, async () => (n++ === 0 ? null : n === 2 ? '0.2.0' : null));
		const app = new AppState(f.backend);
		await app.init();
		await app.checkForUpdates();
		await app.installUpdate();
		expect(app.updateMessage).toBe('the update could not be installed. try again.');
		await app.checkForUpdates();
		expect(app.updateMessage).toBe('');
		expect(app.updatesMessage).toBe('no newer version was found.');
	});
});
