import { describe, expect, test } from 'vitest';
import { ENCODERS, missingEncoders } from './check-tools.mjs';

/** The shape of `ffmpeg -encoders`: a legend, a rule, then one encoder a line. */
function listing(names: string[]): string {
	const legend = [
		'Encoders:',
		' V..... = Video',
		' A..... = Audio',
		' S..... = Subtitle',
		' .F.... = Frame-level multithreading',
		' ------'
	];
	return [...legend, ...names.map((name) => ` V....D ${name.padEnd(20)} the ${name} encoder`), ''].join(
		'\n'
	);
}

describe('check_tools', () => {
	test('the eight encoders the app needs', () => {
		expect(ENCODERS).toEqual([
			'libx264',
			'libx265',
			'h264_nvenc',
			'hevc_nvenc',
			'h264_qsv',
			'hevc_qsv',
			'h264_amf',
			'hevc_amf'
		]);
	});

	test('a build with all of them lacks nothing', () => {
		expect(missingEncoders(listing(['mjpeg', ...ENCODERS, 'libwebp']))).toEqual([]);
	});

	test('what is missing is named, and a name in a description does not count', () => {
		const output = listing(['libx264', 'h264_nvenc', 'hevc_nvenc', 'h264_qsv', 'hevc_qsv', 'h264_amf'])
			.concat(' V....D libx264rgb           libx264 H.264 RGB (also libx265 hevc_amf)\n');
		expect(missingEncoders(output)).toEqual(['libx265', 'hevc_amf']);
	});

	test('an answer that is not a listing lacks everything', () => {
		expect(missingEncoders('')).toEqual(ENCODERS);
	});
});
