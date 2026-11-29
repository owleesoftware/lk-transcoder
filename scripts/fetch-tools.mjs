#!/usr/bin/env node
// Fetches the tools of tools.lock.json for the tests and the workflows (the
// installer carries none: the app downloads them itself): each archive is
// downloaded to a temporary directory and its SHA-256 and size compared with
// the lock's. The app reads the same lock (its `size` and `unpacked` for the
// free space and the progress, its `licence` for the words it shows), so the
// size must be the archive's own and `unpacked` the bytes of the files the
// lock names, which are counted as they are unpacked.
// Only when every archive matches are the files the lock names unpacked, into
// a directory beside the target that then takes its place. With every file in
// place and a stamp of the lock's hash beside them, nothing is downloaded.
//
// Node's standard library only: the archives are .zip files, read here with
// node:zlib (stored and deflated entries; no Zip64, no encryption).
//
//   node scripts/fetch-tools.mjs [--lock tools.lock.json] [--out target/tools]

import { createHash } from 'node:crypto';
import {
	createWriteStream,
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	renameSync,
	rmSync,
	writeFileSync
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { Readable } from 'node:stream';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';
import { crc32, inflateRawSync } from 'node:zlib';

const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const STAMP = '.stamp.json';
/** How long one archive's download may take, all of it. */
const DOWNLOAD_LIMIT_MS = 10 * 60 * 1000;
/** Names Windows reserves for devices, with any extension. */
const RESERVED = /^(con|prn|aux|nul|conin\$|conout\$|clock\$|com[0-9¹²³]|lpt[0-9¹²³])(\..*)?$/i;

class Refusal extends Error {}

function options(argv) {
	const named = { lock: join(repo, 'tools.lock.json'), out: join(repo, 'target', 'tools') };
	for (let i = 0; i < argv.length; i += 2) {
		const key = argv[i]?.replace(/^--/, '');
		if (!(key in named) || argv[i + 1] === undefined) {
			throw new Refusal(`Unknown argument ${argv[i]}. Use --lock <file> and --out <directory>.`);
		}
		named[key] = resolve(argv[i + 1]);
	}
	return named;
}

/**
 * A relative path with `/` that stays inside the directory it is relative to
 * and names a file Windows can make: no component is `..`, holds `:`, ends in
 * a dot or a space, or is a reserved device name (`CON`, `NUL`, `COM1`…).
 * A directory's path may end in `/`.
 */
function isInside(path) {
	if (path === '' || path.includes('\\') || path.includes('\0')) return false;
	if (isAbsolute(path) || path.startsWith('/')) return false;
	return path
		.replace(/\/$/, '')
		.split('/')
		.every(
			(part) =>
				part !== '' &&
				part !== '.' &&
				part !== '..' &&
				!part.includes(':') &&
				!/[. ]$/.test(part) &&
				!RESERVED.test(part)
		);
}

function readLock(file) {
	const text = readFileSync(file, 'utf8');
	const lock = JSON.parse(text);
	for (const archive of lock.archives ?? []) {
		const url = new URL(archive.url);
		const local = url.hostname === '127.0.0.1' || url.hostname === 'localhost';
		if (url.protocol !== 'https:' && !(local && url.protocol === 'http:')) {
			throw new Refusal(`The archive ${archive.name} is not fetched over https: ${archive.url}`);
		}
		if (!/^[0-9a-f]{64}$/.test(archive.sha256)) {
			throw new Refusal(`The archive ${archive.name} has no SHA-256 of 64 hex digits in the lock.`);
		}
		if (archive.size !== undefined && !(Number.isSafeInteger(archive.size) && archive.size > 0)) {
			throw new Refusal(`The archive ${archive.name} has a size in the lock that is not a whole number of bytes.`);
		}
		if (archive.unpacked !== undefined && !(Number.isSafeInteger(archive.unpacked) && archive.unpacked > 0)) {
			throw new Refusal(`The archive ${archive.name} has an unpacked size in the lock that is not a whole number of bytes.`);
		}
		if (archive.licence !== undefined && !(typeof archive.licence === 'string' && archive.licence !== '')) {
			throw new Refusal(`The archive ${archive.name} has a licence in the lock that is not words.`);
		}
		for (const [from, to] of Object.entries(archive.files ?? {})) {
			if (!isInside(from) || !isInside(to) || from.endsWith('/') !== to.endsWith('/')) {
				throw new Refusal(`The lock maps ${from} of ${archive.name} to ${to}, which is not a path inside the tools.`);
			}
		}
	}
	return { lock, hash: createHash('sha256').update(text).digest('hex') };
}

/** Whether a stamp of this lock is beside the files, and every file it names is there. */
function inPlace(out, hash) {
	try {
		const stamp = JSON.parse(readFileSync(join(out, STAMP), 'utf8'));
		return stamp.lock === hash && stamp.files.every((file) => isInside(file) && existsSync(join(out, file)));
	} catch {
		return false;
	}
}

/** Downloads `url` to `file`, answering the SHA-256 and the size of what was written. */
async function download(url, file) {
	const response = await fetch(url, {
		redirect: 'follow',
		signal: AbortSignal.timeout(DOWNLOAD_LIMIT_MS)
	});
	if (!response.ok || !response.body) {
		throw new Refusal(`${url} answered ${response.status}.`);
	}
	const hash = createHash('sha256');
	let size = 0;
	const body = Readable.fromWeb(response.body);
	body.on('data', (chunk) => {
		hash.update(chunk);
		size += chunk.length;
	});
	await pipeline(body, createWriteStream(file));
	return { sha256: hash.digest('hex'), size };
}

/** The entries of a zip archive: name, method, sizes, CRC and where its data is. */
function entries(zip, name) {
	const refuse = (why) => {
		throw new Refusal(`The archive ${name} cannot be read: ${why}.`);
	};
	let end = -1;
	for (let at = zip.length - 22; at >= Math.max(0, zip.length - 22 - 0xffff); at -= 1) {
		if (zip.readUInt32LE(at) === 0x06054b50) {
			end = at;
			break;
		}
	}
	if (end < 0) refuse('it has no end of central directory');
	const count = zip.readUInt16LE(end + 10);
	const size = zip.readUInt32LE(end + 12);
	let at = zip.readUInt32LE(end + 16);
	if (count === 0xffff || size === 0xffffffff || at === 0xffffffff) refuse('it is a Zip64 archive');
	const list = [];
	for (let i = 0; i < count; i += 1) {
		if (at + 46 > zip.length || zip.readUInt32LE(at) !== 0x02014b50) refuse('its central directory is broken');
		const flags = zip.readUInt16LE(at + 8);
		const entry = {
			method: zip.readUInt16LE(at + 10),
			crc: zip.readUInt32LE(at + 16),
			packed: zip.readUInt32LE(at + 20),
			size: zip.readUInt32LE(at + 24),
			offset: zip.readUInt32LE(at + 42),
			name: zip.toString('utf8', at + 46, at + 46 + zip.readUInt16LE(at + 28))
		};
		if (flags & 1) refuse(`${entry.name} is encrypted`);
		if (!isInside(entry.name)) {
			refuse(`the entry ${entry.name} is a path that leaves its directory`);
		}
		list.push(entry);
		at += 46 + zip.readUInt16LE(at + 28) + zip.readUInt16LE(at + 30) + zip.readUInt16LE(at + 32);
	}
	return list;
}

/** The contents of one entry, checked against its CRC. */
function contents(zip, entry, name) {
	const at = entry.offset;
	if (zip.readUInt32LE(at) !== 0x04034b50) {
		throw new Refusal(`The archive ${name} cannot be read: ${entry.name} has no local header.`);
	}
	const start = at + 30 + zip.readUInt16LE(at + 26) + zip.readUInt16LE(at + 28);
	const packed = zip.subarray(start, start + entry.packed);
	let data;
	if (entry.method === 0) data = packed;
	else if (entry.method === 8) data = inflateRawSync(packed);
	else throw new Refusal(`The archive ${name} cannot be read: ${entry.name} uses compression ${entry.method}.`);
	if (data.length !== entry.size || crc32(data) !== entry.crc) {
		throw new Refusal(`The archive ${name} cannot be read: ${entry.name} does not match its CRC.`);
	}
	return data;
}

/** Writes `data` at `to` inside `dir`, refusing a path that would leave it. */
function put(dir, to, data) {
	const target = resolve(dir, to);
	if (!target.startsWith(dir + sep)) throw new Refusal(`${to} is not inside the tools.`);
	mkdirSync(dirname(target), { recursive: true });
	writeFileSync(target, data);
}

/** Unpacks the files the lock names from one archive into `dir`; answers the paths written and their bytes. */
function unpack(file, archive, dir) {
	const zip = readFileSync(file);
	const list = entries(zip, archive.name);
	const written = [];
	let bytes = 0;
	for (const [from, to] of Object.entries(archive.files)) {
		const chosen = from.endsWith('/')
			? list.filter((entry) => entry.name.startsWith(from) && !entry.name.endsWith('/'))
			: list.filter((entry) => entry.name === from);
		if (chosen.length === 0) {
			throw new Refusal(`The archive ${archive.name} has no ${from}, which the lock names.`);
		}
		for (const entry of chosen) {
			const path = from.endsWith('/') ? to + entry.name.slice(from.length) : to;
			if (!isInside(path)) throw new Refusal(`${path} of ${archive.name} is not inside the tools.`);
			const data = contents(zip, entry, archive.name);
			put(dir, path, data);
			written.push(path);
			bytes += data.length;
		}
	}
	return { written, bytes };
}

async function main() {
	const { lock: lockFile, out } = options(process.argv.slice(2));
	const { lock, hash } = readLock(lockFile);

	if (inPlace(out, hash)) {
		console.log(`The tools are in place in ${relative(process.cwd(), out) || '.'}.`);
	} else {
		const temp = mkdtempSync(join(tmpdir(), 'lk-tools-'));
		const next = `${out}.next`;
		try {
			// Every archive is downloaded and checked before any is unpacked.
			const downloaded = [];
			for (const archive of lock.archives) {
				const file = join(temp, `${archive.name}.zip`);
				console.log(`Downloading ${archive.name} ${archive.version} from ${archive.url}`);
				const { sha256, size } = await download(archive.url, file);
				if (sha256 !== archive.sha256) {
					throw new Refusal(
						`The archive ${archive.name} (${archive.url}) has the SHA-256 ${sha256}, not ${archive.sha256} as the lock says. Nothing was copied.`
					);
				}
				if (archive.size !== undefined && size !== archive.size) {
					throw new Refusal(
						`The archive ${archive.name} (${archive.url}) is ${size} bytes, not ${archive.size} as the lock says. Nothing was copied.`
					);
				}
				downloaded.push([file, archive]);
			}
			rmSync(next, { recursive: true, force: true });
			mkdirSync(next, { recursive: true });
			const files = [];
			for (const [file, archive] of downloaded) {
				const { written, bytes } = unpack(file, archive, next);
				if (archive.unpacked !== undefined && bytes !== archive.unpacked) {
					throw new Refusal(
						`The files of ${archive.name} that the lock names are ${bytes} bytes unpacked, not ${archive.unpacked} as the lock says. Nothing was copied.`
					);
				}
				files.push(...written);
			}
			writeFileSync(join(next, STAMP), `${JSON.stringify({ lock: hash, files }, null, '\t')}\n`);
			rmSync(out, { recursive: true, force: true });
			renameSync(next, out);
		} finally {
			rmSync(temp, { recursive: true, force: true });
			rmSync(next, { recursive: true, force: true });
		}
		console.log(`The tools are in ${relative(process.cwd(), out) || '.'}.`);
	}
}

main().catch((error) => {
	console.error(error instanceof Refusal ? error.message : `fetch-tools failed: ${error.message}`);
	process.exitCode = 1;
});
