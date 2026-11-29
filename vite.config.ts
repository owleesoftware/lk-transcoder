import { sveltekit } from '@sveltejs/kit/vite';
import tailwindcss from '@tailwindcss/vite';
import { defineConfig } from 'vitest/config';

export default defineConfig({
	plugins: [tailwindcss(), sveltekit()],
	// This repository is public and its build must never read a workspace's
	// `.env`: the env directory is one that holds none. Keep this in step with
	// `kit.env.dir` in svelte.config.js.
	envDir: 'env',
	// Tauri opens this address in its window (devUrl in src-tauri/tauri.conf.json).
	server: { host: 'localhost', port: 1420, strictPort: true },
	test: {
		include: ['src/**/*.test.ts', 'scripts/**/*.test.ts'],
		environment: 'node'
	}
});
