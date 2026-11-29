import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';
import { licenceFiles, linkedCrates, writeLicences } from './licences.mjs';

const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..');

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

const sha256 = (text: string | Buffer) => createHash('sha256').update(text).digest('hex');

const registry = 'registry+https://github.com/rust-lang/crates.io-index';

/** A package of `cargo metadata`, its sources under `crates/<name>`. */
function crate(
	name: string,
	license: string | null,
	opts: { procMacro?: boolean; path?: boolean; licenseFile?: string } = {}
) {
	return {
		id: `${name}-id`,
		name,
		version: '1.0.0',
		license,
		license_file: opts.licenseFile ?? null,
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

/** The app, which links `linked` (and `deep` and `bare` through it), but only
 * tests with `dev`, builds with `build` and expands macros with `macros`. */
function metadata(deepLicence: string | null = 'MIT') {
	return {
		packages: [
			crate('app', 'GPL-3.0-or-later', { path: true }),
			crate('engine', 'GPL-3.0-or-later', { path: true }),
			crate('linked', 'MIT OR Apache-2.0'),
			crate('deep', deepLicence, { licenseFile: 'COPYING.txt' }),
			crate('bare', 'BSD-3-Clause'),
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
				{ id: 'linked-id', deps: [dep('deep', [null]), dep('bare', [null])] },
				...['deep', 'bare', 'dev', 'build', 'macros', 'both'].map((n) => ({ id: `${n}-id`, deps: [] }))
			]
		}
	};
}

/** A text of `third-party/`, as its JSON names it. */
function text(file: string, contents: string) {
	return { file, from: `https://example.org/${file}`, sha256: sha256(contents) };
}

/** A `third-party/` folder: the app's extra texts. */
function thirdParty(extra: Partial<Record<string, unknown>> = {}) {
	const texts: Record<string, string> = {
		'third-party/app/texts/bare-1.0.0/LICENSE': 'the BSD text of bare',
		'third-party/app/texts/styles-4.0.0/LICENSE': 'the MIT text of styles',
		'third-party/app/texts/rust-std-1.100.1/LICENSE-MIT': 'the MIT text of Rust'
	};
	const of = (path: string) => text(path.split('/texts/')[1], texts[path]);
	tree({
		...texts,
		'third-party/app/extra.json': JSON.stringify({
			licence_files_in_subfolders: [{ crate: 'linked', version: '1.0.0', paths: ['src/tables/LICENSE-UNICODE'] }],
			crates_without_licence_file: [
				{
					crate: 'bare',
					version: '1.0.0',
					licence: 'BSD-3-Clause',
					texts: [of('third-party/app/texts/bare-1.0.0/LICENSE')],
					note: 'The licence file of the repository the crate is published from.'
				}
			],
			npm_not_recorded_by_the_page_build: [
				{
					package: 'styles',
					version: '4.0.0',
					licence: 'MIT',
					texts: [of('third-party/app/texts/styles-4.0.0/LICENSE')],
					note: 'Its CSS is written into the page.'
				}
			],
			rust_standard_library: {
				version: '1.100.1',
				licence: 'MIT OR Apache-2.0',
				texts: [of('third-party/app/texts/rust-std-1.100.1/LICENSE-MIT')],
				note: 'Linked into every Rust program.'
			},
			...extra
		})
	});
}

/** The crates' and packages' own files, and the app's. */
function packages() {
	tree({
		'crates/linked/Cargo.toml': '',
		'crates/linked/LICENSE-MIT': 'the MIT text of linked',
		'crates/linked/LICENSE-APACHE': 'the Apache text of linked',
		'crates/linked/src/tables/LICENSE-UNICODE': 'the Unicode text of linked',
		'crates/deep/Cargo.toml': '',
		'crates/deep/COPYING.txt': 'the text of deep',
		'crates/bare/Cargo.toml': '',
		'crates/both/Cargo.toml': '',
		'crates/both/LICENSE': 'the Zlib text of both',
		'crates/dev/LICENSE': 'the text of dev',
		'web/package.json': JSON.stringify({
			dependencies: { '@fontsource-variable/nunito': '5.3.0', '@scope/api': '2.0.0' },
			devDependencies: { compiler: '1.0.0', styles: '4.0.0' }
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
		'web/node_modules/styles/package.json': JSON.stringify({ name: 'styles', version: '4.0.0', license: 'MIT' }),
		'app/LICENSE': 'the GPL of the app',
		'app/THIRD-PARTY.md': '# Third-party programs',
		'app/LICENSE-EXCEPTION.md': 'the permission to link the WebView2 loader'
	});
}

/** Writes the folder from the fake tree into `out`. */
function write(overrides: Record<string, unknown> = {}) {
	const out = join(root, 'out');
	writeLicences({
		metadata: metadata(),
		rootCrate: 'app',
		web: join(root, 'web'),
		// What the front end's build bundled: a dev dependency's runtime, by its folder.
		bundled: ['node_modules/runtime'],
		thirdParty: join(root, 'third-party'),
		app: join(root, 'app'),
		rustVersion: '1.100.1',
		out,
		...overrides
	});
	return out;
}

/** Every file under `dir`, as paths relative to it with `/`. */
function files(dir: string, at = ''): string[] {
	return readdirSync(join(dir, at))
		.flatMap((name) => {
			const path = at ? `${at}/${name}` : name;
			return statSync(join(dir, path)).isDirectory() ? files(dir, path) : [path];
		})
		.sort();
}

describe('licences', () => {
	test('only the crates linked into the app, not its own, its tests, its build or its macros', () => {
		const names = linkedCrates(metadata(), 'app').map((c) => c.name);
		expect(names).toEqual(['bare', 'both', 'deep', 'linked']);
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

	test('the folder holds the app’s own files, the typefaces’ licences and the notices of every package, and no tool’s', () => {
		packages();
		thirdParty();
		const out = write();

		// The installer carries no tools, so nothing of FFmpeg or libvips: their
		// licences are unpacked with them, under the app's data folder.
		expect(files(out)).toEqual([
			'LICENSE',
			'LICENSE-EXCEPTION.md',
			'THIRD-PARTY-NOTICES.txt',
			'THIRD-PARTY.md',
			'typefaces/nunito.txt'
		]);
		expect(readFileSync(join(out, 'THIRD-PARTY.md'), 'utf8')).toBe('# Third-party programs');
		expect(readdirSync(join(out, 'typefaces'))).toEqual(['nunito.txt']);
		expect(readFileSync(join(out, 'typefaces', 'nunito.txt'), 'utf8')).toBe('the OFL text of Nunito');

		const notices = readFileSync(join(out, 'THIRD-PARTY-NOTICES.txt'), 'utf8');
		// The header says where the typefaces' licences are, and that the app
		// downloads FFmpeg and libvips rather than carrying them.
		const header = notices.slice(0, notices.indexOf('Rust crates ('));
		expect(header).toContain('typefaces');
		expect(header.replace(/\s+/g, ' ')).toContain('The installer does not carry FFmpeg or libvips');
		expect(header).not.toContain('ffmpeg/ and libvips/');
		for (const text of [
			'Copyright (C) 2026 Owlee Software Ltd',
			'linked 1.0.0',
			'Licence: MIT OR Apache-2.0',
			'Source: https://crates.io/crates/linked/1.0.0 (repository: https://example.org/linked)',
			'the MIT text of linked',
			'the Apache text of linked',
			'deep 1.0.0',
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
		write();
		expect(existsSync(join(out, 'stale.txt'))).toBe(false);
		expect(readFileSync(join(out, 'THIRD-PARTY-NOTICES.txt'), 'utf8')).toBe(notices);
	});

	test('the app’s own licence, its exception and THIRD-PARTY.md are at the top of the folder', () => {
		packages();
		thirdParty();
		const out = write();
		expect(readFileSync(join(out, 'THIRD-PARTY.md'), 'utf8')).toBe('# Third-party programs');
		expect(readFileSync(join(out, 'LICENSE'), 'utf8')).toBe('the GPL of the app');
		expect(readFileSync(join(out, 'LICENSE-EXCEPTION.md'), 'utf8')).toBe(
			'the permission to link the WebView2 loader'
		);
		rmSync(join(root, 'app', 'LICENSE-EXCEPTION.md'));
		expect(() => write()).toThrow('LICENSE-EXCEPTION.md');
	});

	test('a crate with a licence in a subfolder, one with none, the Rust library and a CSS package each have their text', () => {
		packages();
		thirdParty();
		const notices = readFileSync(join(write(), 'THIRD-PARTY-NOTICES.txt'), 'utf8');
		const block = (name: string) => notices.slice(notices.indexOf(`\n${name}\n`), notices.indexOf('=====', notices.indexOf(`\n${name}\n`)));
		expect(block('linked 1.0.0')).toContain('--- src/tables/LICENSE-UNICODE ---\nthe Unicode text of linked');
		expect(block('bare 1.0.0')).toContain('Licence: BSD-3-Clause');
		expect(block('bare 1.0.0')).toContain('the BSD text of bare');
		expect(block('bare 1.0.0')).toContain('https://example.org/bare-1.0.0/LICENSE');
		expect(block('bare 1.0.0')).toContain('The licence file of the repository the crate is published from.');
		expect(block('styles 4.0.0')).toContain('Licence: MIT');
		expect(block('styles 4.0.0')).toContain('the MIT text of styles');
		expect(block('Rust standard library 1.100.1')).toContain('Licence: MIT OR Apache-2.0');
		expect(block('Rust standard library 1.100.1')).toContain('the MIT text of Rust');
	});

	test('a package with no licence text from any source fails, by name', () => {
		packages();
		thirdParty({ crates_without_licence_file: [] });
		expect(() => write()).toThrow('bare 1.0.0');
		rmSync(join(root, 'third-party'), { recursive: true });
		thirdParty();
		rmSync(join(root, 'web', 'node_modules', 'tiny', 'LICENSE'));
		expect(() => write()).toThrow('tiny 3.1.0');
	});

	test('a crate with no licence expression fails, by name', () => {
		packages();
		thirdParty();
		expect(() => write({ metadata: metadata(null) })).toThrow('deep 1.0.0');
	});

	test('a text that is not the one its JSON names, or an entry for something not there, fails', () => {
		packages();
		thirdParty();
		writeFileSync(join(root, 'third-party', 'app', 'texts', 'bare-1.0.0', 'LICENSE'), 'changed');
		expect(() => write()).toThrow('bare-1.0.0/LICENSE');
		rmSync(join(root, 'third-party'), { recursive: true });
		thirdParty({ licence_files_in_subfolders: [{ crate: 'linked', version: '0.9.0', paths: ['LICENSE-X'] }] });
		expect(() => write()).toThrow('linked 0.9.0');
		rmSync(join(root, 'third-party'), { recursive: true });
		thirdParty();
		// The Rust library of another toolchain than rust-toolchain.toml's.
		expect(() => write({ rustVersion: '1.101.0' })).toThrow('1.101.0');
	});
});

describe('third_party_lists', () => {
	test('the working notes are not in the app’s list', () => {
		const extra = readFileSync(join(repo, 'third-party', 'app', 'extra.json'), 'utf8');
		for (const phrase of ['my reading', 'my derivation', 'HEAD request', 'User-Agent']) {
			expect(extra, phrase).not.toContain(phrase);
		}
	});

	test('THIRD-PARTY.md names each build the app downloads, as tools.lock.json pins it', () => {
		const md = readFileSync(join(repo, 'THIRD-PARTY.md'), 'utf8');
		const flat = md.replace(/\s+/g, ' ');
		const lock = JSON.parse(readFileSync(join(repo, 'tools.lock.json'), 'utf8'));
		expect(lock.archives.length).toBe(2);
		for (const archive of lock.archives) {
			expect(md, archive.url).toContain(archive.url);
			expect(md, archive.sha256).toContain(archive.sha256);
			expect(flat, archive.licence).toContain(archive.licence);
			expect(flat, archive.version).toContain(`${archive.version}`);
		}
		expect(flat).toContain('does not carry FFmpeg or libvips');
		expect(flat).toContain('checked against the SHA-256');
		expect(md).toContain('tools\\<id>\\licences');
		expect(flat).toContain('FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project.');
		expect(flat).toContain('Copyright (C) 2026 Owlee Software Ltd');
		// Nothing of the two builds is installed with the app any more.
		for (const gone of ['LIBRARIES.txt', 'Bundled:', 'ffmpeg/libraries', 'libvips/libraries']) {
			expect(md, gone).not.toContain(gone);
		}
		expect(flat.toLowerCase()).not.toContain('legal advice');
	});
});

describe('third_party_texts', () => {
	/** Every `texts` entry of the JSON files of third-party/, with the folder it is in. */
	function entries() {
		const found: { dir: string; file: string; sha256: string }[] = [];
		const add = (dir: string, list: { texts?: { file: string; sha256: string }[] }[]) => {
			for (const entry of list) for (const t of entry.texts ?? []) found.push({ dir, ...t });
		};
		const extra = JSON.parse(readFileSync(join(repo, 'third-party', 'app', 'extra.json'), 'utf8'));
		add(join(repo, 'third-party', 'app', 'texts'), [
			...extra.crates_without_licence_file,
			...extra.npm_not_recorded_by_the_page_build,
			extra.rust_standard_library
		]);
		return found;
	}

	test('Microsoft’s notice for the WebView2 loader goes with webview2-com-sys, which links it', () => {
		const extra = JSON.parse(readFileSync(join(repo, 'third-party', 'app', 'extra.json'), 'utf8'));
		const entry = extra.crates_without_licence_file.find(
			(e: { crate: string }) => e.crate === 'webview2-com-sys'
		);
		const loader = entry.texts.filter((t: { from: string }) =>
			t.from.startsWith('https://www.nuget.org/api/v2/package/Microsoft.Web.WebView2/')
		);
		expect(loader.length).toBeGreaterThan(0);
		const texts = loader.map((t: { file: string }) =>
			readFileSync(join(repo, 'third-party', 'app', 'texts', t.file), 'utf8')
		);
		expect(texts.join('\n')).toContain('Copyright (C) Microsoft Corporation. All rights reserved.');
		expect(entry.note).not.toContain('not included');
	});

	test('every text is there, is not empty, and has the SHA-256 its JSON gives', () => {
		const all = entries();
		// Every text kept is named by an entry, and every entry's text is kept.
		expect(all.length).toBe(files(join(repo, 'third-party', 'app', 'texts')).length);
		for (const { dir, file, sha256: expected } of all) {
			const path = join(dir, file);
			expect(existsSync(path), file).toBe(true);
			const bytes = readFileSync(path);
			expect(bytes.length, file).toBeGreaterThan(0);
			expect(sha256(bytes), file).toBe(expected);
		}
	});
});
