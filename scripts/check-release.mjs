#!/usr/bin/env node
// The release workflow's checks.
//
//   node scripts/check-release.mjs <tag>
//     Before anything is built: the pushed tag is `v` and the version, the
//     version is the same in src-tauri/tauri.conf.json, the workspace's
//     Cargo.toml and package.json, the tag's commit is on main (origin/main,
//     fetched by the workflow's checkout), and the updater's public key is not
//     the placeholder, so no release is built that no installed app could
//     verify.
//
//   node scripts/check-release.mjs assets <tag> < names.json
//     After the build, before the draft is made public: the release's assets
//     (a JSON array of their names) hold the installer, its signature and
//     latest.json.

import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const PLACEHOLDER = 'REPLACE_WITH_THE_UPDATERS_PUBLIC_KEY';

const AGREE = 'The three places of the version must agree.';

/**
 * Why `tag` cannot be released, or null. `repo` holds `config`
 * (tauri.conf.json), `cargoVersion` and `packageVersion` (null when missing)
 * and `onMain`, whether the tag's commit is on main.
 */
export function releaseProblem(tag, repo) {
	const { config, cargoVersion, packageVersion, onMain } = repo;
	const pubkey = config.plugins?.updater?.pubkey;
	if (!pubkey || pubkey === PLACEHOLDER) {
		return "The updater's public key in src-tauri/tauri.conf.json is still the placeholder. Put the real public key there before a release is built (AGENTS.md says how).";
	}
	const wanted = `v${config.version}`;
	if (tag !== wanted) {
		return `The tag ${tag} is not ${wanted}, the version in src-tauri/tauri.conf.json. Raise the version there, in the workspace's Cargo.toml and in package.json, or tag ${wanted}.`;
	}
	for (const [where, version] of [
		["the workspace's Cargo.toml", cargoVersion],
		['package.json', packageVersion]
	]) {
		if (version == null) {
			return `The version in ${where} is missing. ${AGREE}`;
		}
		if (version !== config.version) {
			return `The version in ${where} is ${version}, not ${config.version} as in src-tauri/tauri.conf.json. ${AGREE}`;
		}
	}
	if (!onMain) {
		return "The tag's commit is not on main. A release is cut only from a commit merged into main.";
	}
	return null;
}

/** The `version` of the `[workspace.package]` section of a Cargo.toml, or null. */
export function cargoVersion(toml) {
	let inSection = false;
	for (const raw of toml.split(/\r?\n/)) {
		const line = raw.trim();
		if (line.startsWith('[')) {
			inSection = line === '[workspace.package]';
			continue;
		}
		const match = inSection && /^version\s*=\s*"([^"]*)"$/.exec(line);
		if (match) return match[1];
	}
	return null;
}

/** What the release of `version` lacks among `names`, its assets, or null. */
export function assetsProblem(names, version) {
	const installer = `_${version}_x64-setup.exe`;
	const needed = [
		['the installer', installer, (n) => n.endsWith(installer)],
		["the installer's signature", `${installer}.sig`, (n) => n.endsWith(`${installer}.sig`)],
		['latest.json', null, (n) => n === 'latest.json']
	];
	for (const [what, pattern, found] of needed) {
		if (!names.some(found)) {
			return `The release lacks ${what}${pattern ? ` (${pattern})` : ''}. It stays a draft.`;
		}
	}
	return null;
}

/** Whether HEAD is on origin/main. */
function headOnMain(repo) {
	try {
		execFileSync('git', ['merge-base', '--is-ancestor', 'HEAD', 'origin/main'], {
			cwd: repo,
			stdio: 'ignore'
		});
		return true;
	} catch (error) {
		// 1: not an ancestor. Anything else (no origin/main): a fault of the run.
		if (error.status === 1) return false;
		throw new Error('Cannot tell whether the commit is on main: is origin/main fetched?');
	}
}

function main() {
	const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..');
	const read = (...path) => readFileSync(join(repo, ...path), 'utf8');
	const config = JSON.parse(read('src-tauri', 'tauri.conf.json'));
	let problem;
	if (process.argv[2] === 'assets') {
		const tag = process.argv[3] ?? '';
		const names = JSON.parse(readFileSync(0, 'utf8'));
		problem =
			tag === `v${config.version}`
				? assetsProblem(names, config.version)
				: `The tag ${tag} is not v${config.version}.`;
		if (!problem) console.log(`The release ${tag} is whole.`);
	} else {
		const tag = process.argv[2] ?? '';
		problem = releaseProblem(tag, {
			config,
			cargoVersion: cargoVersion(read('Cargo.toml')),
			packageVersion: JSON.parse(read('package.json')).version ?? null,
			onMain: headOnMain(repo)
		});
		if (!problem) console.log(`Releasing ${tag}.`);
	}
	if (problem) {
		console.error(problem);
		process.exitCode = 1;
	}
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
