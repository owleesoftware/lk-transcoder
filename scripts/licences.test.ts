import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { licenceFiles, linkedCrates, writeLicences } from './licences.mjs';

let root: string;

beforeEach(() => {
	root = mkdtempSync(join(tmpdir(), 'licences-'));
});

afterEach(() => {
	rmSync(root, { recursive: true, force: true });
});

/** Writes `files` (path to contents) under the fake tree. */
function tree(files: Record<string, string>) {
	for (const [path, contents] of Object.entries(files)) {
		mkdirSync(join(root, path, '..'), { recursive: true });
		writeFileSync(join(root, path), contents);
	}
}

const registry = 'registry+https://github.com/rust-lang/crates.io-index';

/** A package of `cargo metadata`, its sources under `crates/<name>`. */
function crate(name: string, license: string | null, opts: { procMacro?: boolean; path?: boolean } = {}) {
	return {
		id: `${name}-id`,
		name,
		version: '1.0.0',
		license,
		license_file: license ? null : 'COPYING.txt',
		repository: `https://example.org/${name}`,
		source: opts.path ? null : registry,
		manifest_path: join(root, 'crates', name, 'Cargo.toml'),
		targets: [{ kind: [opts.procMacro ? 'proc-macro' : 'lib'] }]
	};
}

const dep = (name: string, kinds: (string | null)[]) => ({
	pkg: `${name}-id`,
	dep_kinds: kinds.map((kind) => ({ kind, target: null }))
});

/** The app, which links `linked` (and `deep` through it), but only tests with
 * `dev`, builds with `build` and expands macros with `macros`. */
function metadata() {
	return {
		packages: [
			crate('app', 'GPL-3.0-or-later', { path: true }),
			crate('engine', 'GPL-3.0-or-later', { path: true }),
			crate('linked', 'MIT OR Apache-2.0'),
			crate('deep', null),
			crate('dev', 'MIT'),
			crate('build', 'MIT'),
			crate('macros', 'MIT', { procMacro: true }),
			crate('both', 'Zlib')
		],
		resolve: {
			nodes: [
				{
					id: 'app-id',
					deps: [
						dep('engine', [null]),
						dep('linked', [null]),
						dep('dev', ['dev']),
						dep('build', ['build']),
						dep('macros', [null]),
						dep('both', ['build', null])
					]
				},
				{ id: 'engine-id', deps: [dep('linked', [null])] },
				{ id: 'linked-id', deps: [dep('deep', [null])] },
				...['deep', 'dev', 'build', 'macros', 'both'].map((n) => ({ id: `${n}-id`, deps: [] }))
			]
		}
	};
}

describe('licences', () => {
	test('only the crates linked into the app, not its own, its tests, its build or its macros', () => {
		const names = linkedCrates(metadata(), 'app').map((c) => c.name);
		expect(names).toEqual(['both', 'deep', 'linked']);
	});

	test('the licence and notice files a package ships are found, and nothing else', () => {
		tree({
			'p/LICENSE-MIT': 'm',
			'p/LICENSE-APACHE': 'a',
			'p/COPYING': 'c',
			'p/NOTICE.md': 'n',
			'p/UNLICENSE': 'u',
			'p/COPYRIGHT': 'r',
			'p/README.md': 'no',
			'p/src/LICENSE': 'no',
			'p/licenses/LICENSE': 'no'
		});
		expect(licenceFiles(join(root, 'p'))).toEqual([
			'COPYING',
			'COPYRIGHT',
			'LICENSE-APACHE',
			'LICENSE-MIT',
			'NOTICE.md',
			'UNLICENSE'
		]);
	});

	test('the folder holds the tools’ licences, the typefaces’ and the notices of every package', () => {
		tree({
			'crates/linked/Cargo.toml': '',
			'crates/linked/LICENSE-MIT': 'the MIT text of linked',
			'crates/linked/LICENSE-APACHE': 'the Apache text of linked',
			'crates/deep/Cargo.toml': '',
			'crates/deep/COPYING.txt': 'the text of deep',
			'crates/both/Cargo.toml': '',
			'crates/both/LICENSE': 'the Zlib text of both',
			'crates/dev/LICENSE': 'the text of dev',
			'web/package.json': JSON.stringify({
				dependencies: { '@fontsource-variable/nunito': '5.3.0', '@scope/api': '2.0.0' },
				devDependencies: { compiler: '1.0.0' }
			}),
			'web/node_modules/@fontsource-variable/nunito/package.json': JSON.stringify({
				name: '@fontsource-variable/nunito',
				version: '5.3.0',
				license: 'OFL-1.1'
			}),
			'web/node_modules/@fontsource-variable/nunito/LICENSE': 'the OFL text of Nunito',
			'web/node_modules/@scope/api/package.json': JSON.stringify({
				name: '@scope/api',
				version: '2.0.0',
				license: 'Apache-2.0 OR MIT',
				repository: { type: 'git', url: 'git+https://example.org/api.git' },
				dependencies: { tiny: '^3.0.0' }
			}),
			'web/node_modules/@scope/api/LICENSE': 'the text of api',
			'web/node_modules/tiny/package.json': JSON.stringify({
				name: 'tiny',
				version: '3.1.0',
				license: 'ISC'
			}),
			'web/node_modules/tiny/LICENSE': 'the text of tiny',
			'web/node_modules/runtime/package.json': JSON.stringify({
				name: 'runtime',
				version: '5.0.0',
				license: 'MIT',
				repository: 'https://example.org/runtime'
			}),
			'web/node_modules/runtime/LICENSE.md': 'the text of runtime',
			'web/node_modules/compiler/package.json': JSON.stringify({
				name: 'compiler',
				version: '1.0.0',
				license: 'MIT'
			}),
			'web/node_modules/compiler/LICENSE': 'the text of compiler',
			'tools/licences/ffmpeg/LICENSE': 'the GPL',
			'tools/licences/THIRD-PARTY.md': '# Third-party programs'
		});
		const out = join(root, 'out');
		writeLicences({
			metadata: metadata(),
			rootCrate: 'app',
			web: join(root, 'web'),
			// What the front end's build bundled: a dev dependency's runtime, by its folder.
			bundled: ['node_modules/runtime'],
			toolsLicences: join(root, 'tools', 'licences'),
			out
		});

		expect(readFileSync(join(out, 'ffmpeg', 'LICENSE'), 'utf8')).toBe('the GPL');
		expect(readFileSync(join(out, 'THIRD-PARTY.md'), 'utf8')).toBe('# Third-party programs');
		expect(readdirSync(join(out, 'typefaces'))).toEqual(['nunito.txt']);
		expect(readFileSync(join(out, 'typefaces', 'nunito.txt'), 'utf8')).toBe('the OFL text of Nunito');

		const notices = readFileSync(join(out, 'THIRD-PARTY-NOTICES.txt'), 'utf8');
		for (const text of [
			'linked 1.0.0',
			'Licence: MIT OR Apache-2.0',
			'Source: https://crates.io/crates/linked/1.0.0 (repository: https://example.org/linked)',
			'the MIT text of linked',
			'the Apache text of linked',
			'deep 1.0.0',
			'Licence: see COPYING.txt',
			'the text of deep',
			'the Zlib text of both',
			'@scope/api 2.0.0',
			'Licence: Apache-2.0 OR MIT',
			'Source: https://www.npmjs.com/package/@scope/api/v/2.0.0 (repository: https://example.org/api.git)',
			'tiny 3.1.0',
			'the text of tiny',
			'runtime 5.0.0',
			'the text of runtime',
			'@fontsource-variable/nunito 5.3.0',
			'the OFL text of Nunito'
		]) {
			expect(notices, text).toContain(text);
		}
		for (const text of ['dev 1.0.0', 'the text of dev', 'compiler', 'macros', 'build 1.0.0', 'app 1.0.0']) {
			expect(notices, text).not.toContain(text);
		}
		// Nothing of the machine that built it.
		expect(notices).not.toContain(root);
		// Written again, the folder is the same: nothing stale is left.
		writeFileSync(join(out, 'stale.txt'), 'old');
		writeLicences({
			metadata: metadata(),
			rootCrate: 'app',
			web: join(root, 'web'),
			bundled: ['node_modules/runtime'],
			toolsLicences: join(root, 'tools', 'licences'),
			out
		});
		expect(existsSync(join(out, 'stale.txt'))).toBe(false);
		expect(readFileSync(join(out, 'THIRD-PARTY-NOTICES.txt'), 'utf8')).toBe(notices);
	});

	test('without the tools’ licences the folder is not written', () => {
		expect(() =>
			writeLicences({
				metadata: metadata(),
				rootCrate: 'app',
				web: join(root, 'web'),
				bundled: [],
				toolsLicences: join(root, 'nowhere'),
				out: join(root, 'out')
			})
		).toThrow('node scripts/fetch-tools.mjs');
	});
});
