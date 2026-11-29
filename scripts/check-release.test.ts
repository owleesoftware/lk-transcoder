import { describe, expect, test } from 'vitest';
import { PLACEHOLDER, assetsProblem, cargoVersion, releaseProblem } from './check-release.mjs';

const key = 'dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDEyMzQK';

/** The three places of the version, all at `version`, the key, and on main. */
function repo(version: string, pubkey = key, onMain = true) {
	return {
		config: { version, plugins: { updater: { pubkey } } },
		cargoVersion: version,
		packageVersion: version,
		onMain
	};
}

describe('check_release', () => {
	test('a tag of v and the version, with the real key, on main, is a release', () => {
		expect(releaseProblem('v0.1.0', repo('0.1.0'))).toBeNull();
	});

	test('a tag that is not v and the version is refused, with both named', () => {
		for (const tag of ['v0.1.1', '0.1.0', 'v0.1.0-rc1', 'refs/tags/v0.1.0']) {
			expect(releaseProblem(tag, repo('0.1.0')), tag).toBe(
				`The tag ${tag} is not v0.1.0, the version in src-tauri/tauri.conf.json. Raise the version there, in the workspace's Cargo.toml and in package.json, or tag v0.1.0.`
			);
		}
	});

	test('a version that differs in Cargo.toml or package.json is refused, naming the file', () => {
		expect(releaseProblem('v0.2.0', { ...repo('0.2.0'), cargoVersion: '0.1.0' })).toBe(
			"The version in the workspace's Cargo.toml is 0.1.0, not 0.2.0 as in src-tauri/tauri.conf.json. The three places of the version must agree."
		);
		expect(releaseProblem('v0.2.0', { ...repo('0.2.0'), packageVersion: '0.1.0' })).toBe(
			'The version in package.json is 0.1.0, not 0.2.0 as in src-tauri/tauri.conf.json. The three places of the version must agree.'
		);
		expect(releaseProblem('v0.2.0', { ...repo('0.2.0'), cargoVersion: null })).toContain(
			"The version in the workspace's Cargo.toml is missing"
		);
	});

	test('a tag whose commit is not on main is refused', () => {
		expect(releaseProblem('v0.1.0', repo('0.1.0', key, false))).toBe(
			"The tag's commit is not on main. A release is cut only from a commit merged into main."
		);
	});

	test('the placeholder of the public key is refused', () => {
		expect(releaseProblem('v0.1.0', repo('0.1.0', PLACEHOLDER))).toBe(
			"The updater's public key in src-tauri/tauri.conf.json is still the placeholder. Put the real public key there before a release is built (AGENTS.md says how)."
		);
		const noKey = { ...repo('0.1.0'), config: { version: '0.1.0' } };
		expect(releaseProblem('v0.1.0', noKey)).toContain('still the placeholder');
	});

	test("the workspace's version is read from its own section of Cargo.toml", () => {
		const toml = [
			'[workspace]',
			'members = ["a"]',
			'',
			'[workspace.dependencies]',
			'version = "9.9.9"',
			'',
			'[workspace.package]',
			'edition = "2024"',
			'version = "0.3.1"',
			'license = "GPL-3.0-or-later"',
			''
		].join('\n');
		expect(cargoVersion(toml)).toBe('0.3.1');
		expect(cargoVersion('[workspace.package]\r\nversion = "1.2.3"\r\n')).toBe('1.2.3');
		expect(cargoVersion('[package]\nversion = "1.0.0"\n')).toBeNull();
	});
});

describe('check_assets', () => {
	const whole = [
		'Lightkeeper.Transcoder_0.1.0_x64-setup.exe',
		'Lightkeeper.Transcoder_0.1.0_x64-setup.exe.sig',
		'latest.json'
	];

	test('a release with the installer, its signature and latest.json is whole', () => {
		expect(assetsProblem(whole, '0.1.0')).toBeNull();
	});

	test('a release that lacks one of them is not, and says which', () => {
		expect(assetsProblem(whole.slice(1), '0.1.0')).toBe(
			'The release lacks the installer (_0.1.0_x64-setup.exe). It stays a draft.'
		);
		expect(assetsProblem([whole[0], whole[2]], '0.1.0')).toBe(
			"The release lacks the installer's signature (_0.1.0_x64-setup.exe.sig). It stays a draft."
		);
		expect(assetsProblem(whole.slice(0, 2), '0.1.0')).toBe(
			'The release lacks latest.json. It stays a draft.'
		);
		// An installer of another version is not this release's.
		expect(assetsProblem(whole, '0.2.0')).toContain('lacks the installer');
	});
});
