#!/usr/bin/env node
// Checks the fetched tools on Windows, where they run: `ffmpeg -encoders` must
// list every encoder the app needs, and `ffprobe -version` and `vips --version`
// must answer. It fails with what is missing. The workflows run it; on a Mac
// the programs,
// which are Windows ones, cannot run, and only the parsing is tested.
//
//   node scripts/check-tools.mjs [--out target/tools]

import { execFileSync } from 'node:child_process';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

/** The encoders the app needs: software H.264 and H.265, then NVENC, Quick Sync and AMF. */
export const ENCODERS = [
	'libx264',
	'libx265',
	'h264_nvenc',
	'hevc_nvenc',
	'h264_qsv',
	'hevc_qsv',
	'h264_amf',
	'hevc_amf'
];

/**
 * The encoders of `ENCODERS` that the output of `ffmpeg -encoders` does not
 * list. After the legend's rule, each line is the flags, then the name.
 */
export function missingEncoders(output) {
	const lines = output.split(/\r?\n/);
	const rule = lines.findIndex((line) => /^\s*-+\s*$/.test(line));
	const listed = new Set(
		lines
			.slice(rule + 1)
			.map((line) => line.trim().split(/\s+/))
			.filter((words) => rule >= 0 && words.length >= 2)
			.map((words) => words[1])
	);
	return ENCODERS.filter((name) => !listed.has(name));
}

/** The output of a program, or the reason it did not answer. Never through a shell. */
function answer(program, args) {
	try {
		return { output: execFileSync(program, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }) };
	} catch (error) {
		return { failure: error.code === 'ENOENT' ? `${program} is not there` : `${program} failed: ${error.message}` };
	}
}

function main() {
	const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..');
	const at = process.argv.indexOf('--out');
	const out = at >= 0 ? resolve(process.argv[at + 1]) : join(repo, 'target', 'tools');
	const problems = [];

	const ffmpeg = answer(join(out, 'ffmpeg', 'ffmpeg.exe'), ['-hide_banner', '-encoders']);
	if (ffmpeg.failure) problems.push(ffmpeg.failure);
	else {
		const missing = missingEncoders(ffmpeg.output);
		if (missing.length > 0) problems.push(`ffmpeg lacks the encoders ${missing.join(', ')}`);
	}

	const ffprobe = answer(join(out, 'ffmpeg', 'ffprobe.exe'), ['-hide_banner', '-version']);
	if (ffprobe.failure) problems.push(ffprobe.failure);
	else if (!/^ffprobe version /.test(ffprobe.output)) {
		problems.push(`ffprobe -version answered ${ffprobe.output.split(/\r?\n/)[0]}`);
	}

	const vips = answer(join(out, 'vips', 'bin', 'vips.exe'), ['--version']);
	if (vips.failure) problems.push(vips.failure);
	else if (!/^vips-\d/.test(vips.output.trim())) problems.push(`vips --version answered ${vips.output.trim()}`);

	if (problems.length > 0) {
		console.error(`The pinned tools are not what the app needs: ${problems.join('; ')}.`);
		process.exitCode = 1;
	} else {
		console.log(
			`ffmpeg has the ${ENCODERS.length} encoders; ${ffprobe.output.split(/\r?\n/)[0]}; ${vips.output.trim()}.`
		);
	}
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
