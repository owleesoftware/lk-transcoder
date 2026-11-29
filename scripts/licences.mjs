#!/usr/bin/env node
// Writes the `licences` folder the installer carries beside the app
// (src-tauri/licences/, a resource in tauri.conf.json):
//
// - LICENSE, the app's own, LICENSE-EXCEPTION.md, the additional permission
//   to link Microsoft's WebView2 loader, and THIRD-PARTY.md, from the top of
//   the repository, so that a build never installs a stale copy;
// - the licence files of the bundled programs, as fetched with them into
//   src-tauri/tools/licences/;
// - for each of the two builds the app carries, FFmpeg's and libvips's,
//   <build>/libraries/<name>/... with the licence texts of every library built
//   into it (and, for libvips, libraries/crates/... for the Rust crates inside
//   librsvg), and <build>/LIBRARIES.txt, which lists each library with its
//   version, licence, how it is linked, where its source is at that version,
//   a note and its texts. Both come from third-party/<build>/libraries.json and
//   the texts beside it, each checked against the SHA-256 the JSON gives;
// - typefaces/<name>.txt, the licence of each typeface the page bundles;
// - THIRD-PARTY-NOTICES.txt: every Rust crate linked into the Windows app and
//   every npm package bundled into its page, each with its version, its
//   licence expression, where its source is, and the licence and notice files
//   it ships, as it ships them; then the Rust standard library.
//   third-party/app/extra.json adds what a package's own files miss: licence
//   files in subfolders, texts for crates that ship none, packages the page's
//   build does not record (tailwindcss, whose CSS is in the page), and the
//   standard library's texts. A package with no licence expression, or no
//   licence text from any of these, stops the script, named; so does an entry
//   of extra.json for something the app does not link at that version.
//
// The same input gives the same bytes: everything is sorted, nothing is dated.
//
// The crates are those `cargo metadata` resolves for Windows, reached from the
// app through normal dependencies: not the app's own two crates, not those
// only for tests (dev), for build scripts (build), or procedural macros, which
// run while compiling and are not linked. The npm packages are the
// dependencies of package.json with theirs, and those the page's build
// bundled (written by the plugin in vite.config.ts to
// target/front-end-packages.json): Svelte's and SvelteKit's runtime are
// development dependencies whose code ends up in the page.
//
// Run by `bun run tauri build` (beforeBuildCommand, after `bun run build`)
// and so by both workflows. Node's standard library only.
//
//   node scripts/licences.mjs

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
	copyFileSync,
	cpSync,
	existsSync,
	mkdirSync,
	readFileSync,
	readdirSync,
	rmSync,
	statSync,
	writeFileSync
} from 'node:fs';
import { basename, dirname, isAbsolute, join, normalize, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

/** The top-level files of a package that hold its licence or its notices. */
const LICENCE_FILE = /^(licen[cs]e|copying|notice|copyright|unlicense)([-._].*)?$/i;

/** The Windows target the app is built for. */
const TARGET = 'x86_64-pc-windows-msvc';

const RULE = '='.repeat(78);

const HEADER = `Third-party notices of Lightkeeper Transcoder

Copyright (C) 2026 Owlee Software Ltd

Lightkeeper Transcoder is free software: you can redistribute it and/or modify
it under the terms of the GNU General Public License as published by the Free
Software Foundation, either version 3 of the License, or (at your option) any
later version. It comes with ABSOLUTELY NO WARRANTY. The licence is LICENSE in
this folder, with an additional permission to link Microsoft's Edge WebView2
Loader in LICENSE-EXCEPTION.md; the source of the app is
https://github.com/owleesoftware/lk-transcoder, where the tag of each release
holds the source it was built from.

This file lists the Rust crates compiled into the app and the npm packages
bundled into its page, each with its version, its licence (the expression its
authors give), where its source is, and the licence and notice files it ships,
as it ships them. The programs the installer carries beside the app (FFmpeg
and libvips) and the libraries built into them are described in THIRD-PARTY.md
in this folder, with their licences in ffmpeg/ and libvips/; the typefaces'
licences are in typefaces/.
`;

/** The two builds the installer carries, as folders of third-party/ and of the licences folder. */
const BUILDS = {
	ffmpeg: {
		title: 'Libraries of the FFmpeg build',
		about: [
			'Each block below is a library built into ffmpeg.exe and ffprobe.exe: its name and version, its',
			'licence, how it is linked, where its source is at that version, a note, and its licence texts,',
			'which are in the libraries folder beside this file. The whole build is under the GNU General',
			'Public License, version 3 or later.',
			'',
			'Some versions are not known: the build does not record them. The note of each such library says',
			'VERSION NOT PINNED and names the release its texts were taken from. The scripts its builder ran',
			'to make this build are not published. libpng and zstd may be in the build and are not listed:',
			'the programs do not show either way.'
		]
	},
	libvips: {
		title: 'Libraries of the libvips build',
		about: [
			'Each block below is a library of the libvips build, whose programs and libraries are its bin',
			'folder: its name and version, its licence, how it is linked, where its source is at that',
			'version, a note, and its licence texts, which are in the libraries folder beside this file.',
			'After them come the Rust crates built into librsvg-2-2.dll, their texts in libraries/crates.',
			'',
			"The list of those crates was worked out from librsvg's own Cargo.lock at this version, not read",
			'from the build, so a crate may be wrongly in or out. The crates and libraries the Rust standard',
			"library itself depends on have no texts here. The build's base, MXE (kleisauke/mxe), is pinned",
			'by a branch, llvm-mingw-20261105; the commit named here, ed10e008aa5926ab4aa9fb1226aee9e889f1aa1f,',
			"is that branch's head on the day it was read (2026-11-29)."
		]
	}
};

/** The app's own files at the top of the folder, from the repository's top. */
const OWN = ['LICENSE', 'LICENSE-EXCEPTION.md', 'THIRD-PARTY.md'];

/** The longest line of LIBRARIES.txt, but for a word (an address) longer than that. */
const WIDTH = 100;

/** The names of the licence and notice files at the top of `dir`, sorted. */
export function licenceFiles(dir) {
	if (!existsSync(dir)) return [];
	return readdirSync(dir)
		.filter((name) => LICENCE_FILE.test(name) && statSync(join(dir, name)).isFile())
		.sort();
}

/**
 * The crates linked into `rootName`, sorted by name and version: each with
 * `name`, `version`, `license` (or null), `licenseFile` (or null),
 * `repository` (or null) and `dir`, where its sources are.
 */
export function linkedCrates(metadata, rootName) {
	const packages = new Map(metadata.packages.map((p) => [p.id, p]));
	const nodes = new Map(metadata.resolve.nodes.map((n) => [n.id, n]));
	const root = metadata.packages.find((p) => p.name === rootName && p.source == null);
	if (!root) throw new Error(`The crate ${rootName} is not in the metadata.`);
	const seen = new Set();
	const stack = [root.id];
	while (stack.length > 0) {
		const id = stack.pop();
		if (seen.has(id)) continue;
		seen.add(id);
		for (const dep of nodes.get(id)?.deps ?? []) {
			const normal = dep.dep_kinds.some((k) => k.kind == null);
			const macro = packages.get(dep.pkg)?.targets.some((t) => t.kind.includes('proc-macro'));
			if (normal && !macro) stack.push(dep.pkg);
		}
	}
	return [...seen]
		.map((id) => packages.get(id))
		.filter((p) => p.source != null)
		.map((p) => ({
			name: p.name,
			version: p.version,
			license: p.license ?? null,
			licenseFile: p.license_file ?? null,
			repository: p.repository ?? null,
			dir: dirname(p.manifest_path)
		}))
		.sort(byName);
}

function byName(a, b) {
	return a.name.localeCompare(b.name, 'en') || a.version.localeCompare(b.version, 'en');
}

function readJson(path) {
	return JSON.parse(readFileSync(path, 'utf8'));
}

/** The folder of package `name` as Node resolves it from the package in `from`. */
function resolvePackage(name, from, web) {
	for (let dir = from; ; dir = dirname(dir)) {
		const candidate = join(dir, 'node_modules', name);
		if (existsSync(join(candidate, 'package.json'))) return candidate;
		if (dir === web || dirname(dir) === dir) break;
	}
	throw new Error(`The npm package ${name} is not installed: run bun install.`);
}

function repositoryOf(manifest) {
	const repository = typeof manifest.repository === 'string' ? manifest.repository : manifest.repository?.url;
	return repository ? repository.replace(/^git\+/, '') : null;
}

/**
 * The npm packages of the page, sorted: the dependencies of `web`'s
 * package.json with their own, and the package folders `bundled` names
 * (relative to `web`).
 */
export function frontEndPackages(web, bundled) {
	const found = new Map();
	const add = (dir, follow) => {
		const manifest = readJson(join(dir, 'package.json'));
		const key = `${manifest.name}@${manifest.version}`;
		if (found.has(key)) return;
		found.set(key, {
			name: manifest.name,
			version: manifest.version,
			license: manifest.license ?? null,
			licenseFile: null,
			repository: repositoryOf(manifest),
			dir
		});
		if (follow) {
			for (const name of Object.keys(manifest.dependencies ?? {})) {
				add(resolvePackage(name, dir, web), true);
			}
		}
	};
	for (const name of Object.keys(readJson(join(web, 'package.json')).dependencies ?? {})) {
		add(resolvePackage(name, web, web), true);
	}
	for (const dir of bundled) add(join(web, dir), false);
	return [...found.values()].sort(byName);
}

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

/**
 * The bytes of a text of third-party/ (`text` an entry of its JSON, `dir` the
 * texts folder), refused unless it is there, not empty, and has the SHA-256
 * the JSON gives.
 */
function thirdPartyText(dir, text, whose) {
	const file = normalize(text.file ?? '');
	if (!text.file || isAbsolute(file) || file.startsWith('..') || file.includes(':')) {
		throw new Error(`${whose}: the text ${text.file} is not a path inside its folder.`);
	}
	const path = join(dir, file);
	if (!existsSync(path)) throw new Error(`${whose}: the text ${text.file} is missing.`);
	const bytes = readFileSync(path);
	if (bytes.length === 0 || sha256(bytes) !== text.sha256) {
		throw new Error(`${whose}: the text ${text.file} is not the one its JSON names (SHA-256).`);
	}
	return bytes;
}

/** `text` as lines of at most WIDTH characters, the first indented by `first`, the rest by `rest`. */
function wrap(text, first, rest) {
	const lines = [];
	let line = first;
	for (const word of String(text).split(/\s+/).filter(Boolean)) {
		if (line.trim() !== '' && line.length + 1 + word.length > WIDTH) {
			lines.push(line);
			line = rest + word;
		} else {
			line += line.trim() === '' ? word : ` ${word}`;
		}
	}
	lines.push(line);
	return lines;
}

/** `label: value`, indented by two spaces, its further lines by four. */
const field = (label, value) => wrap(`${label}: ${value}`, '  ', '    ');

/** The block of LIBRARIES.txt of one library. */
function libraryBlock(library) {
	return [
		...wrap(`${library.name} ${library.version}`, '', '  '),
		...field('Licence', library.licence),
		...field('Linked', library.linked),
		...field('Source', library.source),
		...(library.note ? field('Note', library.note) : []),
		'  Texts:',
		...library.texts.map((t) => `    libraries/${t.file}`)
	].join('\n');
}

/** The text of <build>/LIBRARIES.txt. */
function librariesText(about, json) {
	const { build } = json;
	const parts = [
		[about.title, '='.repeat(about.title.length)].join('\n'),
		[
			...wrap(`Build: ${build.name}`, '', '  '),
			`Archive: ${build.archive}`,
			`SHA-256: ${build.sha256}`
		].join('\n'),
		about.about.join('\n'),
		`Libraries (${json.libraries.length})`,
		...[...json.libraries].sort(byName).map(libraryBlock)
	];
	if (json.crates?.length) {
		parts.push(`Rust crates built into librsvg-2-2.dll (${json.crates.length})`);
		parts.push(...[...json.crates].sort(byName).map(libraryBlock));
	}
	return `${parts.join('\n\n')}\n`;
}

/** The text of LIBRARIES.txt of `build` (`ffmpeg` or `libvips`), from its libraries.json. */
export function librariesFile(build, json) {
	return librariesText(BUILDS[build], json);
}

/** Writes <build>/libraries/ and <build>/LIBRARIES.txt into `out`; answers how many libraries. */
function writeBuild(name, dir, out) {
	const json = readJson(join(dir, 'libraries.json'));
	const all = [...json.libraries, ...(json.crates ?? [])];
	for (const library of all) {
		const whose = `The library ${library.name} ${library.version} of the ${name} build`;
		if (!library.licence) throw new Error(`${whose} has no licence expression.`);
		if (!library.texts?.length) throw new Error(`${whose} has no licence text.`);
		for (const text of library.texts) {
			const bytes = thirdPartyText(join(dir, 'texts'), text, whose);
			const target = join(out, name, 'libraries', text.file);
			mkdirSync(dirname(target), { recursive: true });
			writeFileSync(target, bytes);
		}
	}
	writeFileSync(join(out, name, 'LIBRARIES.txt'), librariesText(BUILDS[name], json));
	return all.length;
}

const key = (name, version) => `${name} ${version}`;

/**
 * What third-party/app/extra.json adds to the packages' own files, by
 * `name version`: `paths` of licence files in subfolders, `texts` from
 * app/texts with their `note` and `licence`; and the npm packages and the
 * standard library it describes. An entry for anything the app does not
 * link, at that version, is refused.
 */
function extraFor(thirdParty, crates, web, rustVersion) {
	const extra = readJson(join(thirdParty, 'app', 'extra.json'));
	const linked = new Set(crates.map((c) => key(c.name, c.version)));
	const more = new Map();
	const stale = (name, version) =>
		new Error(`third-party/app/extra.json names ${key(name, version)}, which the app does not link.`);
	for (const entry of extra.licence_files_in_subfolders ?? []) {
		if (!linked.has(key(entry.crate, entry.version))) throw stale(entry.crate, entry.version);
		more.set(key(entry.crate, entry.version), { paths: entry.paths });
	}
	for (const entry of extra.crates_without_licence_file ?? []) {
		if (!linked.has(key(entry.crate, entry.version))) throw stale(entry.crate, entry.version);
		const known = more.get(key(entry.crate, entry.version)) ?? {};
		more.set(key(entry.crate, entry.version), { ...known, ...entry });
	}
	const packages = [];
	for (const entry of extra.npm_not_recorded_by_the_page_build ?? []) {
		const dir = resolvePackage(entry.package, web, web);
		const manifest = readJson(join(dir, 'package.json'));
		if (manifest.version !== entry.version) {
			throw new Error(
				`third-party/app/extra.json names the npm package ${key(entry.package, entry.version)}, but ${manifest.version} is installed.`
			);
		}
		packages.push({
			name: entry.package,
			version: entry.version,
			license: manifest.license ?? null,
			licenseFile: null,
			repository: repositoryOf(manifest),
			dir
		});
		more.set(key(entry.package, entry.version), entry);
	}
	const std = extra.rust_standard_library;
	if (std?.version !== rustVersion) {
		throw new Error(
			`third-party/app/extra.json has the texts of the Rust standard library ${std?.version}, but rust-toolchain.toml names ${rustVersion}.`
		);
	}
	return { more, packages, std };
}

/**
 * The licence and notice files of a package: those at its top, the one its
 * manifest names, and what extra.json adds. None at all, or no licence
 * expression, is refused.
 */
function filesOf(kind, entry, more, appTexts) {
	const whose = `The ${kind} ${key(entry.name, entry.version)}`;
	const names = entry.dir ? licenceFiles(entry.dir) : [];
	if (entry.licenseFile && !names.includes(entry.licenseFile) && existsSync(join(entry.dir, entry.licenseFile))) {
		names.push(entry.licenseFile);
	}
	for (const path of more?.paths ?? []) {
		if (!existsSync(join(entry.dir, path))) {
			throw new Error(`${whose} has no ${path}, which third-party/app/extra.json names.`);
		}
		names.push(path);
	}
	const files = names.map((name) => ({ name, text: readFileSync(join(entry.dir, name), 'utf8') }));
	for (const text of more?.texts ?? []) {
		files.push({
			name: `${basename(text.file)} (from ${text.from})`,
			text: thirdPartyText(appTexts, text, whose).toString('utf8')
		});
	}
	const license = entry.license ?? more?.licence ?? null;
	if (!license) throw new Error(`${whose} has no licence expression.`);
	if (files.length === 0) {
		throw new Error(`${whose} has no licence text: add one to third-party/app/extra.json.`);
	}
	return { license, files, note: more?.note ?? null };
}

function section(entry, source, { license, files, note }) {
	const lines = [
		RULE,
		`${entry.name} ${entry.version}`,
		`Licence: ${license}`,
		`Source: ${source}${entry.repository ? ` (repository: ${entry.repository})` : ''}`
	];
	if (note) lines.push(`Note: ${note}`);
	for (const file of files) {
		lines.push('', `--- ${file.name} ---`, file.text.replace(/\r\n/g, '\n').trimEnd());
	}
	return `${lines.join('\n')}\n`;
}

/** The text of THIRD-PARTY-NOTICES.txt; each entry's files are read once, in `found`. */
function notices(crates, packages, std, found, stdFiles) {
	const parts = [HEADER, `\nRust crates (${crates.length})\n`];
	for (const c of crates) {
		parts.push(section(c, `https://crates.io/crates/${c.name}/${c.version}`, found.get(c)));
	}
	parts.push(`\nnpm packages (${packages.length})\n`);
	for (const p of packages) {
		parts.push(section(p, `https://www.npmjs.com/package/${p.name}/v/${p.version}`, found.get(p)));
	}
	parts.push('\nThe Rust standard library\n');
	parts.push(
		section(
			{ name: 'Rust standard library', version: std.version, repository: null },
			`https://github.com/rust-lang/rust/tree/${std.version}/library`,
			stdFiles
		)
	);
	return parts.join('\n');
}

/** Writes the folder `out` anew; see the top of this file. */
export function writeLicences({ metadata, rootCrate, web, bundled, toolsLicences, thirdParty, app, rustVersion, out }) {
	if (!existsSync(toolsLicences)) {
		throw new Error("The bundled tools' licences are missing: run node scripts/fetch-tools.mjs first.");
	}
	for (const file of OWN) {
		if (!existsSync(join(app, file))) throw new Error(`The app's ${file} is missing.`);
	}
	const crates = linkedCrates(metadata, rootCrate);
	const { more, packages: extraPackages, std } = extraFor(thirdParty, crates, web, rustVersion);
	const packages = frontEndPackages(web, bundled);
	for (const p of extraPackages) {
		if (!packages.some((q) => q.name === p.name && q.version === p.version)) packages.push(p);
	}
	packages.sort(byName);
	const appTexts = join(thirdParty, 'app', 'texts');
	// Every package's texts are found before anything is written.
	const found = new Map();
	for (const c of crates) found.set(c, filesOf('crate', c, more.get(key(c.name, c.version)), appTexts));
	for (const p of packages) found.set(p, filesOf('npm package', p, more.get(key(p.name, p.version)), appTexts));
	const stdFiles = filesOf(
		'Rust library',
		{ name: 'standard library', version: std.version, license: null, dir: null },
		std,
		appTexts
	);

	rmSync(out, { recursive: true, force: true });
	mkdirSync(out, { recursive: true });
	cpSync(toolsLicences, out, { recursive: true });
	for (const file of OWN) copyFileSync(join(app, file), join(out, file));
	let libraries = 0;
	for (const build of Object.keys(BUILDS)) libraries += writeBuild(build, join(thirdParty, build), out);
	const typefaces = packages.filter((p) => /^@fontsource(-variable)?\//.test(p.name));
	if (typefaces.length > 0) mkdirSync(join(out, 'typefaces'));
	for (const typeface of typefaces) {
		const [licence] = found.get(typeface).files;
		writeFileSync(join(out, 'typefaces', `${basename(typeface.name)}.txt`), licence.text);
	}
	writeFileSync(join(out, 'THIRD-PARTY-NOTICES.txt'), notices(crates, packages, std, found, stdFiles));
	return { crates: crates.length, packages: packages.length, libraries };
}

function main() {
	const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..');
	const metadata = JSON.parse(
		execFileSync('cargo', ['metadata', '--format-version', '1', '--locked', '--filter-platform', TARGET], {
			cwd: repo,
			encoding: 'utf8',
			maxBuffer: 1 << 30
		})
	);
	const list = join(repo, 'target', 'front-end-packages.json');
	if (!existsSync(list)) {
		throw new Error('target/front-end-packages.json is missing: run bun run build first.');
	}
	const toolchain = readFileSync(join(repo, 'rust-toolchain.toml'), 'utf8').match(/^channel\s*=\s*"([^"]+)"/m);
	if (!toolchain) throw new Error('rust-toolchain.toml names no channel.');
	const written = writeLicences({
		metadata,
		rootCrate: 'lk-transcoder',
		web: repo,
		bundled: readJson(list),
		toolsLicences: join(repo, 'src-tauri', 'tools', 'licences'),
		thirdParty: join(repo, 'third-party'),
		app: repo,
		rustVersion: toolchain[1],
		out: join(repo, 'src-tauri', 'licences')
	});
	console.log(
		`Wrote src-tauri/licences/ (${written.crates} crates, ${written.packages} npm packages, ${written.libraries} libraries of the two builds).`
	);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
