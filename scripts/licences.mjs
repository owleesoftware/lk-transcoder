#!/usr/bin/env node
// Writes the `licences` folder the installer carries beside the app
// (src-tauri/licences/, a resource in tauri.conf.json):
//
// - the licence files of the bundled programs, as fetched with them into
//   src-tauri/tools/licences/ (with THIRD-PARTY.md);
// - typefaces/<name>.txt, the licence of each typeface the page bundles;
// - THIRD-PARTY-NOTICES.txt: every Rust crate linked into the Windows app and
//   every npm package bundled into its page, each with its version, its
//   licence expression, where its source is, and the licence and notice files
//   it ships, as it ships them.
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
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

/** The top-level files of a package that hold its licence or its notices. */
const LICENCE_FILE = /^(licen[cs]e|copying|notice|copyright|unlicense)([-._].*)?$/i;

/** The Windows target the app is built for. */
const TARGET = 'x86_64-pc-windows-msvc';

const RULE = '='.repeat(78);

const HEADER = `Third-party notices of Lightkeeper Transcoder

Lightkeeper Transcoder is free software under the GNU General Public License,
version 3 or later; its source is https://github.com/owleesoftware/lk-transcoder.

This file lists the Rust crates compiled into the app and the npm packages
bundled into its page, each with its version, its licence (the expression its
authors give), where its source is, and the licence and notice files it ships,
as it ships them. The programs the installer carries beside the app (FFmpeg
and libvips) are described in THIRD-PARTY.md in this folder, with their
licences; the typefaces' licences are in the typefaces folder.
`;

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

/** The licence files of an entry: those at its top, and the one its manifest names. */
function filesOf(entry) {
	const names = licenceFiles(entry.dir);
	if (entry.licenseFile && !names.includes(entry.licenseFile) && existsSync(join(entry.dir, entry.licenseFile))) {
		names.push(entry.licenseFile);
	}
	return names.map((name) => ({ name, text: readFileSync(join(entry.dir, name), 'utf8') }));
}

function section(entry, source, files) {
	const licence = entry.license ?? (entry.licenseFile ? `see ${entry.licenseFile}` : 'not stated; see the files below');
	const lines = [
		RULE,
		`${entry.name} ${entry.version}`,
		`Licence: ${licence}`,
		`Source: ${source}${entry.repository ? ` (repository: ${entry.repository})` : ''}`
	];
	if (files.length === 0) lines.push('', 'It ships no licence or notice file.');
	for (const file of files) {
		lines.push('', `--- ${file.name} ---`, file.text.replace(/\r\n/g, '\n').trimEnd());
	}
	return `${lines.join('\n')}\n`;
}

/** The text of THIRD-PARTY-NOTICES.txt. */
function notices(crates, packages) {
	const parts = [HEADER, `\nRust crates (${crates.length})\n`];
	for (const c of crates) {
		parts.push(section(c, `https://crates.io/crates/${c.name}/${c.version}`, filesOf(c)));
	}
	parts.push(`\nnpm packages (${packages.length})\n`);
	for (const p of packages) {
		parts.push(section(p, `https://www.npmjs.com/package/${p.name}/v/${p.version}`, filesOf(p)));
	}
	return parts.join('\n');
}

/** Writes the folder `out` anew; see the top of this file. */
export function writeLicences({ metadata, rootCrate, web, bundled, toolsLicences, out }) {
	if (!existsSync(toolsLicences)) {
		throw new Error("The bundled tools' licences are missing: run node scripts/fetch-tools.mjs first.");
	}
	const crates = linkedCrates(metadata, rootCrate);
	const packages = frontEndPackages(web, bundled);
	rmSync(out, { recursive: true, force: true });
	mkdirSync(out, { recursive: true });
	cpSync(toolsLicences, out, { recursive: true });
	const typefaces = packages.filter((p) => /^@fontsource(-variable)?\//.test(p.name));
	if (typefaces.length > 0) mkdirSync(join(out, 'typefaces'));
	for (const typeface of typefaces) {
		const [licence] = filesOf(typeface);
		if (!licence) throw new Error(`The typeface ${typeface.name} ships no licence file.`);
		writeFileSync(join(out, 'typefaces', `${basename(typeface.name)}.txt`), licence.text);
	}
	writeFileSync(join(out, 'THIRD-PARTY-NOTICES.txt'), notices(crates, packages));
	return { crates: crates.length, packages: packages.length };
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
	const written = writeLicences({
		metadata,
		rootCrate: 'lk-transcoder',
		web: repo,
		bundled: readJson(list),
		toolsLicences: join(repo, 'src-tauri', 'tools', 'licences'),
		out: join(repo, 'src-tauri', 'licences')
	});
	console.log(`Wrote src-tauri/licences/ (${written.crates} crates, ${written.packages} npm packages).`);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
