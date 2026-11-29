import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { sveltekit } from '@sveltejs/kit/vite';
import tailwindcss from '@tailwindcss/vite';
import type { Plugin } from 'vite';
import { defineConfig } from 'vitest/config';

const repo = dirname(fileURLToPath(import.meta.url));

/**
 * Writes target/front-end-packages.json: the folders (relative to the
 * repository) of the npm packages whose modules the page's build bundled, for
 * scripts/licences.mjs. Only the client's build counts: it is what the app
 * carries.
 */
function bundledPackages(): Plugin {
	return {
		name: 'lk-bundled-packages',
		apply: 'build',
		generateBundle() {
			if (this.environment.name !== 'client') return;
			const folders = new Set<string>();
			for (const id of this.getModuleIds()) {
				const path = relative(repo, id.split('?')[0]).replaceAll('\\', '/');
				const at = path.lastIndexOf('node_modules/');
				if (at < 0 || path.startsWith('..')) continue;
				const [scope, name] = path.slice(at + 'node_modules/'.length).split('/');
				const folder = scope.startsWith('@') ? `${scope}/${name}` : scope;
				folders.add(path.slice(0, at) + `node_modules/${folder}`);
			}
			mkdirSync(join(repo, 'target'), { recursive: true });
			writeFileSync(
				join(repo, 'target', 'front-end-packages.json'),
				`${JSON.stringify([...folders].sort(), null, '\t')}\n`
			);
		}
	};
}

export default defineConfig({
	plugins: [tailwindcss(), sveltekit(), bundledPackages()],
	// This repository is public and its build must never read a workspace's
	// `.env`: the env directory is one that holds none. Keep this in step with
	// `kit.env.dir` in svelte.config.js.
	envDir: 'env',
	// Tauri opens this address in its window (devUrl in src-tauri/tauri.conf.json).
	server: { host: 'localhost', port: 1420, strictPort: true },
	test: {
		projects: [
			{
				extends: true,
				test: {
					name: 'node',
					include: ['src/**/*.test.ts', 'scripts/**/*.test.ts'],
					exclude: ['src/**/*.dom.test.ts'],
					environment: 'node'
				}
			},
			{
				// Components mounted in a document, typed into as a person types:
				// Svelte's browser build, in jsdom.
				extends: true,
				resolve: { conditions: ['browser'] },
				test: {
					name: 'dom',
					include: ['src/**/*.dom.test.ts'],
					environment: 'jsdom'
				}
			}
		]
	}
});
