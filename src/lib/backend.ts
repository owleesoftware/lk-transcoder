// The one module that talks to Tauri: the six commands and the two events,
// as plain functions.

import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { Backend, View } from './app.svelte';

export const backend: Backend = {
	view: () => invoke<View>('view'),
	connect: async (code) => {
		try {
			await invoke('connect', { code });
			return null;
		} catch (word) {
			return typeof word === 'string' ? word : 'unreachable';
		}
	},
	setPaused: (paused) => invoke('set_paused', { paused }),
	clearCache: () => invoke<number>('clear_cache'),
	disconnect: () => invoke('disconnect'),
	quit: () => invoke('quit'),
	onView: (handler) => listen<View>('view', (event) => handler(event.payload)),
	onCloseAsked: (handler) => listen('close-asked', () => handler())
};
