import { describe, expect, test } from 'vitest';
import { PLACEHOLDER, releaseProblem } from './check-release.mjs';

const config = (version: string, pubkey: string) => ({ version, plugins: { updater: { pubkey } } });
const key = 'dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDEyMzQK';

describe('check_release', () => {
	test('a tag of v and the version, with the real key, is a release', () => {
		expect(releaseProblem('v0.1.0', config('0.1.0', key))).toBeNull();
	});

	test('a tag that is not v and the version is refused, with both named', () => {
		for (const tag of ['v0.1.1', '0.1.0', 'v0.1.0-rc1', 'refs/tags/v0.1.0']) {
			expect(releaseProblem(tag, config('0.1.0', key)), tag).toBe(
				`The tag ${tag} is not v0.1.0, the version in src-tauri/tauri.conf.json. Raise the version there, in the workspace's Cargo.toml and in package.json, or tag v0.1.0.`
			);
		}
	});

	test('the placeholder of the public key is refused', () => {
		expect(releaseProblem('v0.1.0', config('0.1.0', PLACEHOLDER))).toBe(
			"The updater's public key in src-tauri/tauri.conf.json is still the placeholder. Put the real public key there before a release is built (AGENTS.md says how)."
		);
		expect(releaseProblem('v0.1.0', { version: '0.1.0' })).toContain('still the placeholder');
	});
});
