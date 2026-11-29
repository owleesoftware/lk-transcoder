import adapter from '@sveltejs/adapter-static';
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';

/** @type {import('@sveltejs/kit').Config} */
const config = {
	preprocess: vitePreprocess(),
	kit: {
		// A single-page application inside the window: every path is served by the
		// fallback page. The content-security policy is in src-tauri/tauri.conf.json.
		adapter: adapter({ fallback: 'index.html' })
	}
};

export default config;
