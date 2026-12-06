// The one module that talks to Tauri.

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { Backend, View } from './app.svelte';
import { isConnectWord } from './text';

export const backend: Backend = {
	updateCheck: (again) => invoke<string | null>('update_check', { again }),
	updateInstall: () => invoke('update_install'),
	view: () => invoke<View>('view'),
	connect: async (code) => {
		try {
			await invoke('connect', { code });
			return null;
		} catch (word) {
			// A refused permission or a broken bridge is not the app's word.
			return isConnectWord(word) ? word : 'unreachable';
		}
	},
	setPaused: (paused) => invoke('set_paused', { paused }),
	setForceSoftware: async (on) => {
		try {
			await invoke('set_force_software', { on });
			return true;
		} catch {
			return false;
		}
	},
	setLimits: async (limits) => {
		try {
			await invoke('set_limits', { limits });
			return true;
		} catch {
			return false;
		}
	},
	showLicences: async () => {
		try {
			await invoke('show_licences');
			return true;
		} catch {
			return false;
		}
	},
	// The page gives no address: the back end opens its own.
	openLightkeeper: async () => {
		try {
			await invoke('open_lightkeeper');
			return true;
		} catch {
			return false;
		}
	},
	// A command that fails as a command is a server not reached: the screen stays.
	checkInAgain: async () => {
		try {
			return await invoke<string>('check_in_again');
		} catch {
			return 'unreachable';
		}
	},
	clearCache: () => invoke<number>('clear_cache'),
	disconnect: () => invoke('disconnect'),
	quit: () => invoke('quit'),
	keepWorking: () => invoke('keep_working'),
	fetchTools: async () => {
		try {
			await invoke('fetch_tools');
			return null;
		} catch (word) {
			// The app's one word is `job`; its download's own failures are in
			// the view. Anything else (a refused permission, a broken bridge)
			// is said as a failed download, never swallowed.
			return word === 'job' ? 'job' : 'failed';
		}
	},
	cancelFetchTools: async () => {
		try {
			await invoke('cancel_fetch_tools');
			return true;
		} catch {
			return false;
		}
	},
	setToolsDirs: async (ffmpegDir, vipsDir) => {
		try {
			await invoke('set_tools_dirs', { ffmpegDir, vipsDir });
			return null;
		} catch (word) {
			return word === 'folder' || word === 'job' ? word : 'settings';
		}
	},
	// The page gives no path: the folder comes back from the system's picker.
	// A picker that fails rejects, and the page says so.
	chooseFolder: () => invoke<string | null>('choose_folder'),
	setScratchDir: async (dir) => {
		try {
			await invoke('set_scratch_dir', { dir });
			return null;
		} catch (word) {
			// A refused permission or a broken bridge is said as not saved.
			return word === 'folder' || word === 'job' || word === 'unusable' ? word : 'settings';
		}
	},
	retryScratch: async () => {
		try {
			await invoke('retry_scratch');
			return null;
		} catch (word) {
			return word === 'unusable' ? word : 'settings';
		}
	},
	searchDrives: async () => {
		try {
			await invoke('search_drives');
			return true;
		} catch {
			return false;
		}
	},
	// The folder comes from the system's picker (`chooseFolder`).
	setDriveFolder: async (locationId, folder) => {
		try {
			await invoke('set_drive_folder', { locationId, folder });
			return null;
		} catch (word) {
			// A refused permission or a broken bridge is said as not saved.
			return word === 'other' || word === 'folder' ? word : 'settings';
		}
	},
	onView: (handler) => listen<View>('view', (event) => handler(event.payload)),
	onCloseAsked: (handler) => listen('close-asked', () => handler())
};
