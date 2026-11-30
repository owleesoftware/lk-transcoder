// Every word and sentence the screens show. A screen names a key here and
// never writes its own text.

export const text = {
	busy: 'working…',
	update: {
		checking: 'checking for updates…',
		heading: 'update required',
		needed: (version: string) => `version ${version} is needed to go on.`,
		button: 'update and restart',
		busy: 'downloading…',
		failed: 'the update could not be installed. try again.',
		server: 'the server asks for a newer version of this app.',
		notFound: 'no newer version of this app is out yet. check again to ask the server once more.',
		notYet: 'the server still asks for a newer version, and none is out yet. try again later.',
		away: 'the server could not be reached. try again later.',
		again: 'check again',
		check: 'check for updates',
		looking: 'looking for updates…',
		noneFound: 'no newer version was found.',
		found: (version: string) => `version ${version} is out.`,
		jobStartsAgain: 'the job in hand is started again after the update.'
	},
	connect: {
		heading: 'connect this transcoder',
		label: 'code',
		hint: 'paste the code shown under queue in lightkeeper.',
		button: 'connect',
		busy: 'connecting…',
		lightkeeper: 'get a code in lightkeeper',
		lightkeeperFailed: 'the browser could not be opened. go to app.lkpr.site and open queue.'
	},
	tools: {
		heading: 'two tools to download',
		/** With `null` (both are folders of one's own), nothing is said of a download. */
		body: (megabytes: number | null) =>
			'lightkeeper transcoder converts pictures with libvips and videos with FFmpeg. they are free software made by others.' +
			(megabytes === null ? '' : ` this app downloads them from their makers, once: ${megabytes} MB.`),
		/** The name a tool is shown by, for the name of its pin. */
		names: { ffmpeg: 'FFmpeg', libvips: 'libvips' } as Record<string, string>,
		pin: (name: string, version: string, licence: string, from: string) =>
			`${name} ${version} · ${licence} · ${from}`,
		download: 'download',
		cancel: 'cancel',
		tryAgain: 'try again',
		downloading: (percent: number) => `downloading… ${percent}%`,
		checking: 'checking…',
		failed: {
			unreachable: 'the download failed. check the connection and try again.',
			notTheFile: 'the file was not the one expected. try again later, or use a copy of your own.',
			unpack: 'the files could not be unpacked.',
			busy: 'another copy of the app is using its data folder.'
		} as Record<string, string>,
		noSpace: (megabytes: number) => `needs ${megabytes} MB free on this disk.`,
		refused: (name: string) =>
			`${name} could not be downloaded from its maker's address. use a copy of your own, or look for a newer version of this app.`,
		removed: (file: string) =>
			`${file} was removed after the download, perhaps by an antivirus program. allow it there, or use a copy of your own.`,
		haveThem: 'use my own copies',
		ffmpegDir: 'folder with ffmpeg.exe and ffprobe.exe',
		vipsDir: 'folder with vips.exe and vipsheader.exe',
		choose: 'choose folder…',
		useDownload: 'use the downloaded copy',
		dirsHint: 'leave empty to use the copies this app downloads.',
		notThere: (file: string) => `${file} is not in that folder.`,
		didNotStart: (tool: string) => `${tool} did not start.`,
		noEncoder: (encoder: string) => `that FFmpeg has no ${encoder} encoder.`,
		notWhole: 'enter the whole path of a folder, or leave it empty.'
	},
	tabs: { work: 'work', settings: 'settings' },
	work: {
		connectedTo: (server: string, account: string) => `connected to ${server} as ${account}`,
		enabled: 'enabled',
		enabledHint: 'takes new work as it comes.',
		pausedHint: 'finishes the job in hand and takes no new one.',
		nothing: 'nothing to do. waiting for work.',
		progress: (file: string) => `progress of ${file}`,
		percent: (n: number) => `${n}%`,
		recent: 'last results',
		done: 'done',
		doneBy: (encoder: string) => `done (${encoder})`,
		software: 'software',
		cancelled: 'cancelled',
		failed: (sentence: string) => `failed: ${sentence}`,
		processed: 'processed',
		/** `count` already grouped, the sizes already in units. */
		images: (count: string, one: boolean, originals: string, variants: string) =>
			`${count} ${one ? 'image' : 'images'} · ${originals} of originals · ${variants} of variants`,
		videos: (count: string, one: boolean, originals: string, variants: string) =>
			`${count} ${one ? 'video' : 'videos'} · ${originals} of originals · ${variants} of variants`
	},
	settings: {
		tools: 'tools',
		downloaded: (name: string, version: string) => `${name} ${version}, downloaded`,
		fromFolder: (name: string, folder: string) => `${name} from ${folder}`,
		downloadAgain: 'download again',
		toolsHeld: 'the tools can be changed when the job in hand has finished.',
		downloadFailed: 'the download failed. the copies already here are still used.',
		encoder: 'video encoder',
		gpuFound: (name: string) => `${name} found on this PC`,
		gpuGivenUp: (name: string, times: number) =>
			`${name} found on this PC, but it failed ${times} times in a row. videos are encoded in software until the app is started again.`,
		noGpu: 'no GPU encoder found. videos are encoded in software.',
		gpuSkipped: (name: string, reason: string) => `${name} is not used: ${reason}`,
		lookingForGpu: 'looking for a GPU encoder…',
		forceSoftware: 'always encode in software',
		softwareFailed: 'the setting could not be saved. try again.',
		limits: 'limits',
		limitsHint: 'leave a field empty for no limit. a change applies from the next job.',
		limitLabels: {
			maxMegapixels: 'largest picture (megapixels)',
			imageMinutes: 'longest a picture may take (minutes)',
			videoHours: 'longest a video may take (hours)',
			quietMinutes: 'end an encode that makes no progress for (minutes)',
			gpuFailures: 'stop using the GPU after this many failures in a row'
		},
		noLimit: 'no limit',
		badLimit: 'enter a whole number, or leave it empty.',
		scratch: 'scratch disk',
		scratchHint:
			'the originals downloaded are kept here for 7 days after their last use, with the files of the job in hand.',
		scratchDir: 'folder for the large working files',
		scratchDirHint: "leave empty to use the app's own folder.",
		scratchChange: 'a change removes the originals kept in the folder before.',
		useOwnFolder: "use the app's own folder",
		scratchHeld: 'the scratch disk can be changed when the job in hand has finished.',
		used: (size: string) => `${size} used`,
		free: (size: string) => `${size} free on this disk`,
		clear: 'clear cache',
		clearing: 'clearing…',
		version: (version: string) => `version ${version}`,
		licence:
			'copyright (C) 2026 Owlee Software Ltd. this app is free software: you may share and change it under the GNU General Public License, version 3 or later. it comes with no warranty. the licence, and those of the parts it includes, are in the licences folder. FFmpeg and libvips are separate programs that this app downloads from their makers; their licences come with them.',
		showLicences: 'show licences',
		licencesFailed: 'the folder could not be opened.',
		disconnect: 'disconnect',
		disconnecting: 'disconnecting…',
		disconnectHint: "forgets this PC's key. to use it again, get a new code under queue."
	},
	scratch: {
		heading: 'the scratch folder cannot be used',
		body: (dir: string) =>
			`the folder ${dir} cannot be used: it cannot be made or written to, or another copy of the app is using it. if its drive is unplugged, plug it back in and try again, or choose another folder.`,
		tryAgain: 'try again',
		chooseAnother: 'choose another folder',
		/** What a change or a try of the scratch folder answered; anything else is `settings.softwareFailed`. */
		errors: {
			folder: 'enter the whole path of a folder, or leave it empty.',
			unusable: 'that folder cannot be used: it cannot be made or written to, or another copy of the app is using it.',
			job: 'the folder was not changed: a job is in hand. change it when the job has finished.'
		} as Record<string, string>
	},
	close: {
		heading: 'quit while a job is running?',
		body: 'the job in hand stops and is not finished by this PC.',
		quit: 'quit',
		stay: 'keep working'
	}
} as const;

/** What `connect` answers, and the notices of Connect. */
const connectSentences: Record<string, string> = {
	empty: 'paste the code first.',
	no_token: 'the code is not complete. copy the whole code and paste it again.',
	bad_address: "the code does not start with a server's address. copy the whole code and paste it again.",
	not_secure: "the server's address in the code must start with https.",
	invalid_code: 'this code is not valid or has been used. get a new code under queue in lightkeeper.',
	unreachable: 'the server cannot be reached. check the connection and try again.',
	store: "the key could not be kept on this PC. ask for a new code on the transcoder's page under queue, and try again.",
	data_dir:
		'the app cannot use its data folder. check that the disk has room and that the folder can be written to, then start the app again.',
	connected: 'this transcoder is already connected.',
	unauthorized: 'this transcoder is no longer connected. get a new code under queue in lightkeeper.',
	unreadable: "the saved key cannot be read. ask for a new code on the transcoder's page under queue."
};

/** The words `connect` answers. */
export const CONNECT_WORDS = [
	'empty',
	'no_token',
	'bad_address',
	'not_secure',
	'invalid_code',
	'unreachable',
	'store',
	'data_dir',
	'connected'
] as const;

/** The sentence of a word; anything else (a bridge's own error, say) is never shown as it is. */
export function connectMessage(word: string): string {
	return connectSentences[word] ?? connectSentences.unreachable;
}

/** Whether the back end answered one of the app's words. */
export function isConnectWord(word: unknown): word is string {
	return typeof word === 'string' && Object.hasOwn(connectSentences, word);
}

/** Why a job failed: the app's five reasons, then the server's four. */
const reasonSentences: Record<string, string> = {
	unsupported_input: 'this app cannot make a variant of this file.',
	encoder_error: 'the encoder stopped with an error.',
	download_failed: 'the original could not be downloaded.',
	upload_failed: 'the variant could not be uploaded.',
	no_space: 'there is not enough free space on this PC.',
	quota_exceeded: "the owner of the directory has no room left at the variant's location.",
	location_full: "the variant's location is full.",
	location_disabled: "the variant's location is turned off.",
	object_too_large: "the variant is larger than its location takes."
};

export const REASONS = Object.keys(reasonSentences);

/** The sentence of a reason; a reason this version does not know, as it is. */
export function reasonText(reason: string): string {
	return reasonSentences[reason] ?? reason;
}

const stages = { downloading: 'downloading', encoding: 'encoding', uploading: 'uploading' };

export const STAGES = Object.keys(stages) as (keyof typeof stages)[];

export function stageText(stage: string): string {
	return stages[stage as keyof typeof stages] ?? stage;
}

const connections: Record<string, string> = {
	online: 'online',
	connecting: 'connecting…',
	unreachable: 'the server cannot be reached. trying again.'
};

export function connectionText(connection: string): string {
	return connections[connection] ?? '';
}

const UNITS = ['B', 'kB', 'MB', 'GB', 'TB', 'PB'];

/** A size in decimal units, with at most one decimal: 1,500,000 is "1.5 MB". */
export function bytes(n: number): string {
	let unit = 0;
	let value = n;
	while (value >= 1000 && unit < UNITS.length - 1) {
		value /= 1000;
		unit += 1;
	}
	let rounded = Math.round(value * 10) / 10;
	if (rounded >= 1000 && unit < UNITS.length - 1) {
		rounded = Math.round(rounded / 100) / 10;
		unit += 1;
	}
	return `${rounded} ${UNITS[unit]}`;
}

/** A whole number grouped in thousands: 1204 is "1,204". */
export function grouped(n: number): string {
	return String(Math.trunc(n)).replace(/\B(?=(\d{3})+(?!\d))/g, ',');
}
