#!/usr/bin/env node
// The release workflow's first check: the pushed tag is `v` and the version of
// src-tauri/tauri.conf.json, and the updater's public key is not the
// placeholder, so no release is built that no installed app could verify.
//
//   node scripts/check-release.mjs <tag>

import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

export const PLACEHOLDER = 'REPLACE_WITH_THE_UPDATERS_PUBLIC_KEY';

/** Why `tag` cannot be released with `config` (tauri.conf.json), or null. */
export function releaseProblem(tag, config) {
	const pubkey = config.plugins?.updater?.pubkey;
	if (!pubkey || pubkey === PLACEHOLDER) {
		return "The updater's public key in src-tauri/tauri.conf.json is still the placeholder. Put the real public key there before a release is built (AGENTS.md says how).";
	}
	const wanted = `v${config.version}`;
	if (tag !== wanted) {
		return `The tag ${tag} is not ${wanted}, the version in src-tauri/tauri.conf.json. Raise the version there, in the workspace's Cargo.toml and in package.json, or tag ${wanted}.`;
	}
	return null;
}

function main() {
	const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..');
	const tag = process.argv[2] ?? '';
	const config = JSON.parse(readFileSync(join(repo, 'src-tauri', 'tauri.conf.json'), 'utf8'));
	const problem = releaseProblem(tag, config);
	if (problem) {
		console.error(problem);
		process.exitCode = 1;
	} else {
		console.log(`Releasing ${tag}.`);
	}
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
