import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vitest/config';

export default defineConfig({
	plugins: [
		// SvelteKit 3 is configured here: it has no svelte.config.js.
		sveltekit({
			// A single-page application inside the window: every path is served by
			// the fallback page. The content-security policy is in
			// src-tauri/tauri.conf.json.
			adapter: adapter({ fallback: 'index.html' })
		})
	],
	// Tauri opens this address in its window (devUrl in src-tauri/tauri.conf.json).
	server: { host: 'localhost', port: 1420, strictPort: true },
	test: {
		include: ['src/**/*.test.ts'],
		environment: 'node'
	}
});
