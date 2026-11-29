import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, test } from 'vitest';

const root = join(import.meta.dirname, '..');
const read = (path: string) => readFileSync(join(root, path), 'utf8');

// The window's policy (`app.security.csp` in src-tauri/tauri.conf.json)
// takes styles and images from the app's own files only: an inline style or
// a `data:` image is blocked, so the page must hold none.
describe('the page under the policy', () => {
	test('the policy takes styles and images from the app only', () => {
		const csp: string = JSON.parse(read('src-tauri/tauri.conf.json')).app.security.csp;
		expect(csp).toContain("style-src 'self';");
		expect(csp).toContain("img-src 'self';");
	});

	test('the template holds no inline style', () => {
		const html = read('src/app.html');
		expect(html).not.toMatch(/\sstyle\s*=/i);
		expect(html).not.toMatch(/<style/i);
	});

	test('the stylesheet holds no data: address', () => {
		expect(read('src/app.css')).not.toMatch(/url\(\s*["']?data:/i);
	});
});
