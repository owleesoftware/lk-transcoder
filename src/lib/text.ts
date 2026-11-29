// Every word and sentence the screens show. A screen names a key here and
// never writes its own text.

export const text = {
	busy: 'Working…',
	update: {
		checking: 'Checking for updates…',
		heading: 'Update required',
		needed: (version: string) => `Version ${version} is needed to go on.`,
		button: 'Update and restart',
		busy: 'Downloading…',
		failed: 'The update could not be installed. Try again.'
	},
	connect: {
		heading: 'Connect this transcoder',
		label: 'Code',
		hint: 'Paste the code shown under Queue in Lightkeeper.',
		button: 'Connect',
		busy: 'Connecting…',
		lightkeeper: 'Get a code in Lightkeeper',
		lightkeeperFailed: 'The browser could not be opened. Go to app.lkpr.site and open Queue.'
	},
	tools: {
		heading: 'Two tools to download',
		/** With `null` (both are folders of one's own), nothing is said of a download. */
		body: (megabytes: number | null) =>
			'Lightkeeper Transcoder converts pictures with libvips and videos with FFmpeg. They are free software made by others.' +
			(megabytes === null ? '' : ` This app downloads them from their makers, once: ${megabytes} MB.`),
		/** The name a tool is shown by, for the name of its pin. */
		names: { ffmpeg: 'FFmpeg', libvips: 'libvips' } as Record<string, string>,
		pin: (name: string, version: string, licence: string, from: string) =>
			`${name} ${version} · ${licence} · ${from}`,
		download: 'Download',
		cancel: 'Cancel',
		tryAgain: 'Try again',
		downloading: (percent: number) => `Downloading… ${percent}%`,
		checking: 'Checking…',
		failed: {
			unreachable: 'The download failed. Check the connection and try again.',
			notTheFile: 'The file was not the one expected. Try again later, or use a copy of your own.',
			unpack: 'The files could not be unpacked.',
			busy: 'Another copy of the app is using its data folder.'
		} as Record<string, string>,
		noSpace: (megabytes: number) => `Needs ${megabytes} MB free on this disk.`,
		refused: (name: string) =>
			`${name} could not be downloaded from its maker's address. Use a copy of your own, or look for a newer version of this app.`,
		removed: (file: string) =>
			`${file} was removed after the download, perhaps by an antivirus program. Allow it there, or use a copy of your own.`,
		haveThem: 'I have them already',
		ffmpegDir: 'Folder with ffmpeg.exe and ffprobe.exe',
		vipsDir: 'Folder with vips.exe and vipsheader.exe',
		choose: 'Choose folder…',
		useDownload: 'Use the downloaded copy',
		dirsHint: 'Leave empty to use the copies this app downloads.',
		notThere: (file: string) => `${file} is not in that folder.`,
		didNotStart: (tool: string) => `${tool} did not start.`,
		noEncoder: (encoder: string) => `That FFmpeg has no ${encoder} encoder.`,
		notWhole: 'Enter the whole path of a folder, or leave it empty.'
	},
	tabs: { work: 'Work', settings: 'Settings' },
	work: {
		connectedTo: (server: string, account: string) => `Connected to ${server} as ${account}`,
		pause: 'Pause',
		pauseHint: 'Finishes the job in hand and takes no new one.',
		nothing: 'Nothing to do. Waiting for work.',
		progress: (file: string) => `Progress of ${file}`,
		percent: (n: number) => `${n}%`,
		recent: 'Last results',
		done: 'Done',
		doneBy: (encoder: string) => `Done (${encoder})`,
		software: 'software',
		cancelled: 'Cancelled',
		failed: (sentence: string) => `Failed: ${sentence}`
	},
	settings: {
		tools: 'Tools',
		downloaded: (name: string, version: string) => `${name} ${version}, downloaded`,
		fromFolder: (name: string, folder: string) => `${name} from ${folder}`,
		downloadAgain: 'Download again',
		toolsHeld: 'The tools can be changed when the job in hand has finished.',
		downloadFailed: 'The download failed. The copies already here are still used.',
		encoder: 'Video encoder',
		gpuFound: (name: string) => `${name} found on this PC`,
		gpuGivenUp: (name: string, times: number) =>
			`${name} found on this PC, but it failed ${times} times in a row. Videos are encoded in software until the app is started again.`,
		noGpu: 'No GPU encoder found. Videos are encoded in software.',
		gpuSkipped: (name: string, reason: string) => `${name} is not used: ${reason}`,
		lookingForGpu: 'Looking for a GPU encoder…',
		forceSoftware: 'Always encode in software',
		softwareFailed: 'The setting could not be saved. Try again.',
		limits: 'Limits',
		limitsHint: 'Leave a field empty for no limit. A change applies from the next job.',
		limitLabels: {
			maxMegapixels: 'Largest picture (megapixels)',
			imageMinutes: 'Longest a picture may take (minutes)',
			videoHours: 'Longest a video may take (hours)',
			quietMinutes: 'End an encode that makes no progress for (minutes)',
			gpuFailures: 'Stop using the GPU after this many failures in a row'
		},
		noLimit: 'No limit',
		badLimit: 'Enter a whole number, or leave it empty.',
		cache: 'Downloaded originals',
		cacheHint: 'Kept for 7 days after their last use.',
		clear: 'Clear cache',
		clearing: 'Clearing…',
		version: (version: string) => `Version ${version}`,
		licence:
			'Copyright (C) 2026 Owlee Software Ltd. This app is free software: you may share and change it under the GNU General Public License, version 3 or later. It comes with no warranty. The licence, and those of the parts it includes, are in the licences folder. FFmpeg and libvips are separate programs that this app downloads from their makers; their licences come with them.',
		showLicences: 'Show licences',
		licencesFailed: 'The folder could not be opened.',
		disconnect: 'Disconnect',
		disconnecting: 'Disconnecting…',
		disconnectHint: "Forgets this PC's key. To use it again, get a new code under Queue."
	},
	close: {
		heading: 'Quit while a job is running?',
		body: 'The job in hand stops and is not finished by this PC.',
		quit: 'Quit',
		stay: 'Keep working'
	}
} as const;

/** What `connect` answers, and the notices of Connect. */
const connectSentences: Record<string, string> = {
	empty: 'Paste the code first.',
	no_token: 'The code is not complete. Copy the whole code and paste it again.',
	bad_address: "The code does not start with a server's address. Copy the whole code and paste it again.",
	not_secure: "The server's address in the code must start with https.",
	invalid_code: 'This code is not valid or has been used. Get a new code under Queue in Lightkeeper.',
	unreachable: 'The server cannot be reached. Check the connection and try again.',
	store: "The key could not be kept on this PC. Ask for a new code on the transcoder's page under Queue, and try again.",
	data_dir:
		'The app cannot use its data folder. Check that the disk has room and that the folder can be written to, then start the app again.',
	connected: 'This transcoder is already connected.',
	unauthorized: 'This transcoder is no longer connected. Get a new code under Queue in Lightkeeper.',
	unreadable: "The saved key cannot be read. Ask for a new code on the transcoder's page under Queue."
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
	unsupported_input: 'This app cannot make a variant of this file.',
	encoder_error: 'The encoder stopped with an error.',
	download_failed: 'The original could not be downloaded.',
	upload_failed: 'The variant could not be uploaded.',
	no_space: 'There is not enough free space on this PC.',
	quota_exceeded: "The owner of the directory has no room left at the variant's location.",
	location_full: "The variant's location is full.",
	location_disabled: "The variant's location is turned off.",
	object_too_large: "The variant is larger than its location takes."
};

export const REASONS = Object.keys(reasonSentences);

/** The sentence of a reason; a reason this version does not know, as it is. */
export function reasonText(reason: string): string {
	return reasonSentences[reason] ?? reason;
}

const stages = { downloading: 'Downloading', encoding: 'Encoding', uploading: 'Uploading' };

export const STAGES = Object.keys(stages) as (keyof typeof stages)[];

export function stageText(stage: string): string {
	return stages[stage as keyof typeof stages] ?? stage;
}

const connections: Record<string, string> = {
	online: 'Online',
	connecting: 'Connecting…',
	unreachable: 'The server cannot be reached. Trying again.'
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
