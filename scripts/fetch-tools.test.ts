import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { crc32, deflateRawSync } from 'node:zlib';
import { afterEach, beforeEach, describe, expect, test } from 'vitest';

const script = join(import.meta.dirname, 'fetch-tools.mjs');

/** A zip archive of `files` (name to contents), deflated. */
function zip(files: Record<string, string>): Buffer {
	const locals: Buffer[] = [];
	const centrals: Buffer[] = [];
	let offset = 0;
	for (const [name, contents] of Object.entries(files)) {
		const data = Buffer.from(contents);
		const packed = deflateRawSync(data);
		const nameBytes = Buffer.from(name);
		const local = Buffer.alloc(30);
		local.writeUInt32LE(0x04034b50, 0);
		local.writeUInt16LE(20, 4);
		local.writeUInt16LE(8, 8);
		local.writeUInt32LE(crc32(data), 14);
		local.writeUInt32LE(packed.length, 18);
		local.writeUInt32LE(data.length, 22);
		local.writeUInt16LE(nameBytes.length, 26);
		const central = Buffer.alloc(46);
		central.writeUInt32LE(0x02014b50, 0);
		central.writeUInt16LE(20, 4);
		central.writeUInt16LE(20, 6);
		central.writeUInt16LE(8, 10);
		central.writeUInt32LE(crc32(data), 16);
		central.writeUInt32LE(packed.length, 20);
		central.writeUInt32LE(data.length, 24);
		central.writeUInt16LE(nameBytes.length, 28);
		central.writeUInt32LE(offset, 42);
		locals.push(local, nameBytes, packed);
		centrals.push(central, nameBytes);
		offset += local.length + nameBytes.length + packed.length;
	}
	const directory = Buffer.concat(centrals);
	const end = Buffer.alloc(22);
	end.writeUInt32LE(0x06054b50, 0);
	end.writeUInt16LE(Object.keys(files).length, 8);
	end.writeUInt16LE(Object.keys(files).length, 10);
	end.writeUInt32LE(directory.length, 12);
	end.writeUInt32LE(offset, 16);
	return Buffer.concat([...locals, directory, end]);
}

const sha256 = (data: Buffer) => createHash('sha256').update(data).digest('hex');

/** Every file under `dir`, as paths relative to it with `/`. */
function tree(dir: string): string[] {
	if (!existsSync(dir)) return [];
	return readdirSync(dir, { recursive: true, withFileTypes: true })
		.filter((entry) => entry.isFile())
		.map((entry) => join(entry.parentPath, entry.name).slice(dir.length + 1).replaceAll('\\', '/'))
		.sort();
}

function run(args: string[]): Promise<{ code: number; stdout: string; stderr: string }> {
	return new Promise((resolve) => {
		execFile(process.execPath, [script, ...args], (error, stdout, stderr) => {
			resolve({ code: error ? (typeof error.code === 'number' ? error.code : 1) : 0, stdout, stderr });
		});
	});
}

let root: string;
let server: Server;
let base: string;
let requests: string[];

beforeEach(async () => {
	root = mkdtempSync(join(tmpdir(), 'fetch-tools-'));
	requests = [];
	server = createServer((request, response) => {
		requests.push(request.url ?? '');
		try {
			response.end(readFileSync(join(root, 'served', (request.url ?? '').slice(1))));
		} catch {
			response.statusCode = 404;
			response.end();
		}
	});
	await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
	base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

afterEach(async () => {
	await new Promise((resolve) => server.close(resolve));
	rmSync(root, { recursive: true, force: true });
});

/**
 * Serves the two archives and writes a lock naming them, with `wrong` given a
 * wrong checksum; `keys` are added to each archive of the lock.
 */
function setUp(
	wrong?: 'vips' | 'ffmpeg',
	extra: Record<string, string> = {},
	keys: (archive: Buffer, name: 'ffmpeg' | 'libvips') => Record<string, unknown> = () => ({})
) {
	const ffmpeg = zip({
		'ffmpeg-1.0/bin/ffmpeg.exe': 'ffmpeg',
		'ffmpeg-1.0/bin/ffprobe.exe': 'ffprobe',
		'ffmpeg-1.0/bin/ffplay.exe': 'ffplay',
		'ffmpeg-1.0/LICENSE': 'GPL',
		...extra
	});
	const vips = zip({
		'vips-dev/bin/vips.exe': 'vips',
		'vips-dev/bin/libvips-42.dll': 'libvips',
		'vips-dev/include/vips.h': 'header',
		'vips-dev/LICENSE': 'LGPL'
	});
	const served = join(root, 'served');
	rmSync(served, { recursive: true, force: true });
	mkdirSync(served);
	writeFileSync(join(served, 'ffmpeg.zip'), ffmpeg);
	writeFileSync(join(served, 'vips.zip'), vips);
	const zero = '0'.repeat(64);
	const lock = {
		archives: [
			{
				name: 'ffmpeg',
				version: '1.0',
				url: `${base}/ffmpeg.zip`,
				sha256: wrong === 'ffmpeg' ? zero : sha256(ffmpeg),
				...keys(ffmpeg, 'ffmpeg'),
				files: {
					'ffmpeg-1.0/bin/ffmpeg.exe': 'ffmpeg/ffmpeg.exe',
					'ffmpeg-1.0/bin/ffprobe.exe': 'ffmpeg/ffprobe.exe',
					'ffmpeg-1.0/LICENSE': 'licences/ffmpeg/LICENSE'
				}
			},
			{
				name: 'libvips',
				version: '1.0',
				url: `${base}/vips.zip`,
				sha256: wrong === 'vips' ? zero : sha256(vips),
				...keys(vips, 'libvips'),
				files: { 'vips-dev/bin/': 'vips/bin/', 'vips-dev/LICENSE': 'licences/libvips/LICENSE' }
			}
		]
	};
	writeFileSync(join(root, 'tools.lock.json'), JSON.stringify(lock));
	return ['--lock', join(root, 'tools.lock.json'), '--out', join(root, 'tools')];
}

describe('fetch_tools_checks_before_copying', () => {
	test('a right checksum puts the listed files in place, and only those', async () => {
		const args = setUp();
		const { code, stderr } = await run(args);
		expect(stderr).toBe('');
		expect(code).toBe(0);
		const out = join(root, 'tools');
		expect(tree(out)).toEqual([
			'.stamp.json',
			'ffmpeg/ffmpeg.exe',
			'ffmpeg/ffprobe.exe',
			'licences/ffmpeg/LICENSE',
			'licences/libvips/LICENSE',
			'vips/bin/libvips-42.dll',
			'vips/bin/vips.exe'
		]);
		expect(readFileSync(join(out, 'ffmpeg/ffmpeg.exe'), 'utf8')).toBe('ffmpeg');
		expect(readFileSync(join(out, 'vips/bin/libvips-42.dll'), 'utf8')).toBe('libvips');
	});

	test('a wrong checksum fails, naming the archive, and copies nothing', async () => {
		const args = setUp('vips');
		const { code, stderr } = await run(args);
		expect(code).toBe(1);
		expect(stderr).toContain('libvips');
		expect(stderr).toContain('SHA-256');
		expect(tree(join(root, 'tools'))).toEqual([]);
	});

	test('a second run with everything in place downloads nothing', async () => {
		const args = setUp();
		expect((await run(args)).code).toBe(0);
		expect(requests).toEqual(['/ffmpeg.zip', '/vips.zip']);
		const second = await run(args);
		expect(second.code).toBe(0);
		expect(requests).toEqual(['/ffmpeg.zip', '/vips.zip']);
	});

	test('a file missing from its place is fetched again', async () => {
		const args = setUp();
		expect((await run(args)).code).toBe(0);
		rmSync(join(root, 'tools', 'vips', 'bin', 'vips.exe'));
		expect((await run(args)).code).toBe(0);
		expect(requests).toHaveLength(4);
		expect(existsSync(join(root, 'tools', 'vips', 'bin', 'vips.exe'))).toBe(true);
	});

	test('an archive with a path that leaves its directory is refused', async () => {
		const names = [
			'ffmpeg-1.0/../../evil.exe',
			'/etc/evil',
			'C:/evil.exe',
			'ffmpeg-1.0/bin/evil.',
			'ffmpeg-1.0/bin/evil ',
			'ffmpeg-1.0/bin/a:stream',
			'ffmpeg-1.0/CON',
			'ffmpeg-1.0/bin/nul.txt',
			'ffmpeg-1.0/COM1/x.exe',
			'ffmpeg-1.0/lpt9',
			'ffmpeg-1.0/CONIN$',
			'ffmpeg-1.0/bin/clock$.txt'
		];
		for (const name of names) {
			const args = setUp(undefined, { [name]: 'evil' });
			const { code, stderr } = await run(args);
			expect(code, name).toBe(1);
			expect(stderr).toContain('ffmpeg');
			expect(tree(join(root, 'tools'))).toEqual([]);
			expect(existsSync(join(root, 'evil.exe'))).toBe(false);
		}
	});

	test('the first archive refused, the second is never asked for', async () => {
		const args = setUp('ffmpeg');
		const { code, stderr } = await run(args);
		expect(code).toBe(1);
		expect(stderr).toContain('ffmpeg');
		expect(requests).toEqual(['/ffmpeg.zip']);
	});

	test('the size, the unpacked size and the licence are taken, and a wrong size is refused', async () => {
		// The bytes of the files each lock names: ffmpeg, ffprobe and GPL; vips, libvips and LGPL.
		const unpacked = { ffmpeg: 6 + 7 + 3, libvips: 4 + 7 + 4 };
		const right = setUp(undefined, {}, (archive, name) => ({
			size: archive.length,
			unpacked: unpacked[name],
			licence: 'GNU GPL'
		}));
		const taken = await run(right);
		expect(taken.stderr).toBe('');
		expect(taken.code).toBe(0);

		rmSync(join(root, 'tools'), { recursive: true, force: true });
		const wrong = setUp(undefined, {}, (archive) => ({ size: archive.length + 1, licence: 'GNU GPL' }));
		const refused = await run(wrong);
		expect(refused.code).toBe(1);
		expect(refused.stderr).toContain('ffmpeg');
		expect(refused.stderr).toContain('bytes');
		expect(tree(join(root, 'tools'))).toEqual([]);

		rmSync(join(root, 'tools'), { recursive: true, force: true });
		const more = setUp(undefined, {}, (archive, name) => ({ size: archive.length, unpacked: unpacked[name] + 1 }));
		const counted = await run(more);
		expect(counted.code).toBe(1);
		expect(counted.stderr).toContain('ffmpeg');
		expect(counted.stderr).toContain('unpacked');
		expect(tree(join(root, 'tools'))).toEqual([]);

		for (const bad of [
			{ size: 0 },
			{ size: 1.5 },
			{ size: '12' },
			{ unpacked: 0 },
			{ unpacked: -1 },
			{ unpacked: '16' },
			{ licence: '' },
			{ licence: 3 }
		]) {
			const { code, stderr } = await run(setUp(undefined, {}, () => bad));
			expect(code, JSON.stringify(bad)).toBe(1);
			expect(stderr).toContain('ffmpeg');
		}
	});

	test('a refusal leaves the tools already in place as they were', async () => {
		const args = setUp();
		expect((await run(args)).code).toBe(0);
		const out = join(root, 'tools');
		const before = tree(out).map((file) => [file, readFileSync(join(out, file), 'utf8')]);
		const refused = await run(setUp('vips'));
		expect(refused.code).toBe(1);
		expect(tree(out).map((file) => [file, readFileSync(join(out, file), 'utf8')])).toEqual(before);
		expect(existsSync(`${out}.next`)).toBe(false);
	});
});
