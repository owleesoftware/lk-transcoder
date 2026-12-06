// The back end comes in as an argument, so tests pass a fake.

import { connectMessage, text } from './text';

export type Stage = 'downloading' | 'encoding' | 'uploading';
export type Connection = 'connecting' | 'online' | 'unreachable' | 'unauthorized' | 'update_required';

export interface JobStatus {
	id: string;
	file: string;
	recipe: string;
	stage: Stage;
	percent: number;
}

export interface Finished {
	file: string;
	recipe: string;
	result: 'done' | 'failed' | 'cancelled';
	reason: string | null;
	detail: string | null;
	/** What made a video that is done: `NVENC`, `QSV`, `AMF` or `software`; absent for an image. */
	encoder?: string;
	at: string;
}

/** The five limits of the device, in the order the screen shows them. */
export const LIMIT_KEYS = [
	'maxMegapixels',
	'imageMinutes',
	'videoHours',
	'quietMinutes',
	'gpuFailures'
] as const;
export type LimitKey = (typeof LIMIT_KEYS)[number];
/** Each limit, `null` for no limit: what `set_limits` takes. */
export type Limits = Record<LimitKey, number | null>;
/** The largest value of a limit; the smallest is 1. */
export const MAX_LIMIT = 1_000_000;

/** Every limit, absent ones as `null`. */
function allLimits(kept: Partial<Limits> | undefined): Limits {
	return Object.fromEntries(LIMIT_KEYS.map((key) => [key, kept?.[key] ?? null])) as Limits;
}

function sameLimits(a: Limits, b: Limits | null): boolean {
	return b !== null && LIMIT_KEYS.every((key) => a[key] === b[key]);
}

/**
 * What a field of Limits holds: `null` when empty, the number when it is a
 * whole number from 1 to 1,000,000, else `undefined`.
 */
export function parseLimit(typed: string): number | null | undefined {
	const trimmed = typed.trim();
	if (trimmed === '') return null;
	if (!/^[0-9]+$/.test(trimmed)) return undefined;
	const n = Number(trimmed);
	return n >= 1 && n <= MAX_LIMIT ? n : undefined;
}

/** A GPU encoder whose trial failed: `name` is `NVENC`, `Quick Sync` or `AMF`; `reason` the tool's own words. */
export interface GpuSkipped {
	name: string;
	reason: string;
}

/** A drive the server wants found: `path` is where this app found it, `null` while it is not found. */
export interface DriveStatus {
	locationId: string;
	name: string;
	path: string | null;
}

/** The engine's status, as it sends it. */
export interface Status {
	name: string | null;
	server: string;
	account: string;
	connection: Connection;
	paused: boolean;
	job: JobStatus | null;
	/** Newest first. */
	recent: Finished[];
	cacheBytes: number;
	/** The bytes free on the scratch folder's disk, or `null` when the system cannot be asked. */
	scratchFreeBytes: number | null;
	/** The scratch folder could not be used before the last check-in due: no job is taken. */
	scratchMissing: boolean;
	/** The GPU encoder found at start (`NVENC`, `QSV`, `AMF`), or `null`. */
	gpu: string | null;
	/** The GPU is still looked for: `gpu` says nothing yet. */
	lookingForGpu: boolean;
	/** The GPU failed `limits.gpuFailures` encodes in a row: videos are made in software until the app starts again. */
	gpuGivenUp: boolean;
	/** Each GPU encoder tried before the one found (all three when none works) and why it is not used, in the order tried; empty while it is looked for. */
	gpuSkipped: GpuSkipped[];
	/** The switch "Always encode in software". */
	forceSoftware: boolean;
	/** The limits of the device; one that is absent is no limit. */
	limits: Partial<Limits>;
	/** The tools were not all there before the last check-in due, which was not made. */
	toolsMissing: boolean;
	/** What this PC has processed, kept in the data folder's `stats.json`. */
	stats: Stats;
	/** The drives the server wants found, in its order. */
	drives: DriveStatus[];
	/** The drives not found are being looked for. */
	searchingDrives: boolean;
}

/** The jobs of one kind that ended done: how many, and the bytes of their originals and of their variants. */
export interface Counts {
	count: number;
	originalBytes: number;
	variantBytes: number;
}

export interface Stats {
	images: Counts;
	videos: Counts;
}

export type ToolsState =
	| { state: 'checking' }
	/**
	 * `reason`: a file of a folder of one's own is not there (`name` is the
	 * file's name), a tool did not start (`name` is the tool), FFmpeg lacks
	 * an encoder (`name` is the encoder), or a file of the download was gone
	 * right after a download that went well (`removed`, `name` is the file's
	 * name); `null` when the download is simply not there. `bytes`: what
	 * Download would fetch.
	 */
	| {
			state: 'missing';
			reason: 'file' | 'tool' | 'encoder' | 'removed' | null;
			name: string | null;
			bytes: number;
	  }
	| { state: 'downloading'; done: number; total: number }
	/**
	 * `needs`, with `noSpace`: the bytes the disk must have free; `name`, with
	 * `refused`: the pin whose address the server refused; `busy`: another
	 * copy of the app holds the data folder.
	 */
	| {
			state: 'failed';
			reason: 'unreachable' | 'refused' | 'notTheFile' | 'noSpace' | 'unpack' | 'busy';
			needs?: number;
			name?: string;
	  };

export interface Pin {
	/** `ffmpeg` or `libvips`. */
	name: string;
	version: string;
	licence: string;
	/** The host and path of its address. */
	from: string;
}

/** The two folders of one's own, in the order the screens show them. */
export const DIR_KEYS = ['ffmpegDir', 'vipsDir'] as const;
export type DirKey = (typeof DIR_KEYS)[number];

/** The tools: the gate's state, the pins (none with tools the app does not download) and the folders of one's own (`null`: the download). */
export type ToolsView = (ToolsState | { state: 'ready' }) & {
	pins: Pin[];
	ffmpegDir: string | null;
	vipsDir: string | null;
	/** The last download, asked for with working tools in place, failed: those are still used. */
	downloadFailed: boolean;
};

export function dirOf(pin: Pin): DirKey {
	return pin.name === 'ffmpeg' ? 'ffmpegDir' : 'vipsDir';
}

/** Bytes in decimal megabytes, whole. */
export function megabytes(n: number): number {
	return Math.round(n / 1_000_000);
}

/** The scratch folder, which keeps the originals downloaded and the job's files. */
export interface ScratchView {
	/** As the person gave it; `null` is the app's own data folder. */
	dir: string | null;
	/** The folder in use, which Work shows: the data folder, or the app's own folder inside the one chosen. */
	root: string;
	/** It cannot be made or written to: no engine runs, and the scratch screen is shown in place of Work. */
	unusable: boolean;
}

export interface View {
	screen: 'connect' | 'work';
	status: Status | null;
	version: string;
	/** Why Connect is shown, as a word. */
	notice: string | null;
	/** Anything but `ready` is shown before Connect or Work. */
	tools: ToolsView;
	scratch: ScratchView;
}

/** What the window shows, in this order of precedence. */
export type Page = 'checking' | 'update' | 'tools' | 'connect' | 'scratch' | 'work';

export interface Backend {
	/**
	 * The newer version, or `null`. The first check of the run is kept;
	 * `again` checks anew: "check for updates" on Work, or Update required
	 * after the server answered `update_required`.
	 */
	updateCheck(again: boolean): Promise<string | null>;
	/** Installs it and restarts; rejects when it could not. */
	updateInstall(): Promise<void>;
	view(): Promise<View>;
	/** `null` once connected, else the word that says why not. */
	connect(code: string): Promise<string | null>;
	setPaused(paused: boolean): Promise<void>;
	/** Whether the switch was saved. */
	setForceSoftware(on: boolean): Promise<boolean>;
	/** Whether the five limits were saved. */
	setLimits(limits: Limits): Promise<boolean>;
	/** Whether the licences folder beside the app was opened in the file manager. */
	showLicences(): Promise<boolean>;
	/** Whether Lightkeeper's web client was opened in the browser, where a transcoder is added. */
	openLightkeeper(): Promise<boolean>;
	/**
	 * After `update_required`, one check-in more: `working` (taken, the work
	 * goes on), `update_required`, `unreachable`, `unauthorized`, or
	 * `tools_missing` or `scratch_missing` (nothing was sent).
	 */
	checkInAgain(): Promise<string>;
	clearCache(): Promise<number>;
	disconnect(): Promise<void>;
	quit(): Promise<void>;
	/** The question on close was answered "Keep working". */
	keepWorking(): Promise<void>;
	/**
	 * Downloads the tools; resolves when the download has ended: `null`, `job`
	 * when it was refused for a job in hand, or `failed` when the command
	 * itself failed (a refused permission, a broken bridge).
	 */
	fetchTools(): Promise<string | null>;
	/** Whether the cancel reached the back end. */
	cancelFetchTools(): Promise<boolean>;
	/** Keeps both folders (`null`: the download); `null` once kept, else the word `folder`, `settings` or `job`. */
	setToolsDirs(ffmpegDir: string | null, vipsDir: string | null): Promise<string | null>;
	/** The system's folder picker: the folder chosen, or `null`; rejects when the picker failed. */
	chooseFolder(): Promise<string | null>;
	/** Keeps the scratch folder (`null`: the app's own); `null` once kept, else the word `folder`, `job`, `unusable` or `settings`. */
	setScratchDir(dir: string | null): Promise<string | null>;
	/** Tries the scratch folder kept again; `null` once the engine runs there, else `unusable` (or `settings` for a failed command). */
	retryScratch(): Promise<string | null>;
	/** Looks for the drives not found, at once; whether it reached the back end. */
	searchDrives(): Promise<boolean>;
	/** Keeps a folder chosen in the picker as a drive's; `null` once kept, else `other` (not that drive), `folder` or `settings`. */
	setDriveFolder(locationId: string, folder: string): Promise<string | null>;
	onView(handler: (view: View) => void): Promise<() => void>;
	onCloseAsked(handler: () => void): Promise<() => void>;
}

export type Tab = 'work' | 'settings';

export class AppState {
	/** Until the update check answers, nothing else is shown. */
	checking = $state(true);
	/** The newer version this one must update to: then only Update required is shown. */
	required = $state<string | null>(null);
	installing = $state(false);
	installFailed = $state(false);
	/** A look for the update, asked after the server's `update_required`, has not answered. */
	looking = $state(false);
	/** Such a look has answered at least once. */
	lookedAgain = $state(false);
	/** What the last check-in asked again answered, since the server last asked for a newer version. */
	checkedAgain = $state<string | null>(null);
	/** A newer version found by "check for updates" on Work: offered, never required. */
	newer = $state<string | null>(null);
	/** "check for updates" is out. */
	lookingForUpdates = $state(false);
	/** "check for updates" has answered at least once. */
	#looked = $state(false);
	#view = $state<View | null>(null);
	tab = $state<Tab>('work');
	code = $state('');
	connecting = $state(false);
	/** The word the last `connect` answered. */
	connectError = $state<string | null>(null);
	closeAsked = $state(false);
	clearing = $state(false);
	disconnecting = $state(false);
	/** The last change of the software switch could not be saved. */
	forceSoftwareFailed = $state(false);
	/** The state the switch was set to, shown until the view says it. */
	#forceSoftware = $state<boolean | null>(null);
	/** The licences folder could not be opened, the last time it was asked for. */
	licencesFailed = $state(false);
	/** The browser could not be opened at Lightkeeper, the last time it was asked for. */
	lightkeeperFailed = $state(false);
	/** The last change of the limits could not be saved. */
	limitsFailed = $state(false);
	/** The limits last set, shown until the view says them. */
	#limits = $state<Limits | null>(null);
	/** What is typed in a field of Limits and not yet saved. */
	#limitDrafts = $state<Partial<Record<LimitKey, string>>>({});
	/** The fields whose last entry was not a whole number from 1 to 1,000,000. */
	#limitErrors = $state<Partial<Record<LimitKey, boolean>>>({});

	/** "I have them already" was pressed, open or closed; `null` until then. */
	#foldersOpen = $state<boolean | null>(null);
	/** What is typed in a folder field and not yet saved. */
	#dirDrafts = $state<Partial<Record<DirKey, string>>>({});
	/** The word the last save of the folders answered. */
	dirsError = $state<string | null>(null);
	/** The percent of the download shown: it never goes back. */
	#percent = $state(0);
	/** The bytes the last view said a download fetches. */
	#toolsBytes = $state(0);
	/** A download asked for has not answered yet. */
	#fetching = $state(false);
	/** A change of the folders has not answered yet (the gate looks meanwhile). */
	#savingDirs = $state(false);
	/** A change of the tools was refused for a job in hand. */
	#refused = $state(false);
	/** The last download failed as a command: the view could not say how it ended. */
	#fetchFailed = $state(false);

	/** The word the last change or try of the scratch folder answered. */
	scratchError = $state<string | null>(null);
	/** A change or a try of the scratch folder has not answered yet. */
	#scratchPending = $state(false);

	/** The word the last folder chosen for a drive answered, by the drive's location id. */
	#driveErrors = $state<Record<string, string>>({});
	/** The drive whose folder chosen is being kept. */
	#drivePending = $state<string | null>(null);

	#backend: Backend;
	#heard = false;

	constructor(backend: Backend) {
		this.#backend = backend;
	}

	/**
	 * Checks for an update; with nothing newer, listens to the back end and
	 * asks for the view. Answers the way to stop listening.
	 */
	async init(): Promise<() => void> {
		try {
			this.required = await this.#backend.updateCheck(false);
		} catch {
			// A check that fails is no answer: the app goes on.
			this.required = null;
		}
		this.checking = false;
		if (this.required) return () => {};
		const offView = await this.#backend.onView((view) => {
			this.#heard = true;
			this.#show(view);
		});
		const offClose = await this.#backend.onCloseAsked(() => {
			this.closeAsked = true;
		});
		const view = await this.#backend.view();
		// An event that came meanwhile is newer than this answer.
		if (!this.#heard) this.#show(view);
		return () => {
			offView();
			offClose();
		};
	}

	#show(view: View) {
		// The server asks for a newer version: the update screen, and one look
		// by itself, the first time the connection says so.
		const turned =
			view.status?.connection === 'update_required' && this.view?.status?.connection !== 'update_required';
		if (view.screen === 'work' && this.view?.screen !== 'work') {
			this.tab = 'work';
			this.code = '';
			this.connectError = null;
		}
		if (view.status?.forceSoftware === this.#forceSoftware) this.#forceSoftware = null;
		if (view.status && sameLimits(allLimits(view.status.limits), this.#limits)) this.#limits = null;
		this.view = view;
		if (turned) {
			this.checkedAgain = null;
			void this.lookForUpdate();
		}
	}

	/**
	 * Looks for the update again, after the server asked for a newer version;
	 * a version found is kept in `required`, and nothing (or a look that
	 * fails) leaves it `null`. Nothing is done while a look is out.
	 */
	async lookForUpdate() {
		if (this.looking) return;
		this.looking = true;
		try {
			this.required = await this.#backend.updateCheck(true);
		} catch {
			this.required = null;
		} finally {
			this.lookedAgain = true;
			this.looking = false;
		}
	}

	/**
	 * The button of Update required with no version to install: a look for
	 * the update, and when none is out, one check-in more, so that a server
	 * that asked by mistake, or was put right, lets the work go on without a
	 * restart. Nothing is done while a look is out.
	 */
	async checkAgain() {
		if (this.looking) return;
		await this.lookForUpdate();
		if (this.required) return;
		this.looking = true;
		try {
			this.checkedAgain = await this.#backend.checkInAgain();
		} catch {
			this.checkedAgain = 'unreachable';
		} finally {
			this.looking = false;
		}
	}

	/** What Update required says under its button, with no version to install. */
	get updateNote(): string {
		if (this.looking) return '';
		if (this.checkedAgain === 'update_required') return text.update.notYet;
		if (this.checkedAgain === 'unreachable') return text.update.away;
		return this.lookedAgain ? text.update.notFound : '';
	}

	get view(): View | null {
		return this.#view;
	}

	/** Takes a view in, with what the Tools screen keeps of it. */
	set view(view: View | null) {
		const tools = view?.tools;
		if (tools?.state === 'downloading') {
			const now = tools.total > 0 ? Math.min(100, Math.floor((tools.done * 100) / tools.total)) : 100;
			const before = this.#view?.tools.state === 'downloading' ? this.#percent : 0;
			this.#percent = Math.max(before, now);
			this.#toolsBytes = tools.total;
		} else {
			this.#percent = 0;
		}
		if (tools?.state === 'missing') this.#toolsBytes = tools.bytes;
		// A download that shows its progress after all was not lost.
		if (tools?.state === 'downloading') this.#fetchFailed = false;
		if (!view?.status?.job) {
			this.#refused = false;
			// Refused for a job in hand: no longer true once it has ended.
			if (this.scratchError === 'job') this.scratchError = null;
		}
		this.#view = view;
	}

	/**
	 * What the window shows: the update check, then Update required (a newer
	 * version found, or the server asking for one), then the tools, then
	 * Connect or Work.
	 */
	get page(): Page | null {
		if (this.checking) return 'checking';
		if (this.required) return 'update';
		if (!this.view) return null;
		if (this.view.status?.connection === 'update_required') return 'update';
		if (this.view.tools.state !== 'ready') return 'tools';
		if (this.view.screen === 'work') {
			if (this.view.scratch?.unusable) return 'scratch';
			return this.view.status ? 'work' : null;
		}
		return 'connect';
	}

	get tools(): ToolsView | null {
		return this.view?.tools ?? null;
	}

	/** The whole percent of the download, at most 100, never less than shown before. */
	get toolsPercent(): number {
		return this.#percent;
	}

	/** A download or a look is under way: Download, Try again and Download again wait. */
	get toolsBusy(): boolean {
		const state = this.tools?.state;
		return this.#fetching || this.#savingDirs || state === 'checking' || state === 'downloading';
	}

	/** A job is in hand: the tools are left as they are until it has finished. */
	get toolsHeld(): boolean {
		return Boolean(this.status?.job) || this.#refused;
	}

	get toolsHeldMessage(): string {
		return this.toolsHeld ? text.settings.toolsHeld : '';
	}

	/** Some tool is the app's download: there is something to download. */
	get toolsToDownload(): boolean {
		const tools = this.tools;
		return Boolean(tools?.pins.some((pin) => !tools[dirOf(pin)]));
	}

	/** What Download fetches, in decimal megabytes; after a failure, what the last download was to fetch. */
	get toolsMegabytes(): number {
		const tools = this.tools;
		if (tools?.state === 'missing') return megabytes(tools.bytes);
		if (tools?.state === 'downloading') return megabytes(tools.total);
		return megabytes(this.#toolsBytes);
	}

	/** The sentence of the live region of the Tools screen. */
	get toolsMessage(): string {
		const tools = this.tools;
		if (tools?.state === 'failed') {
			if (tools.reason === 'noSpace') return text.tools.noSpace(megabytes(tools.needs ?? 0));
			if (tools.reason === 'refused' && tools.name) {
				return text.tools.refused(text.tools.names[tools.name] ?? tools.name);
			}
			return text.tools.failed[tools.reason] ?? text.tools.failed.unreachable;
		}
		// What is missing is said over a failed command: it is what the gate found since.
		if (tools?.state === 'missing' && tools.reason && tools.name) {
			const sentences = {
				file: text.tools.notThere,
				tool: text.tools.didNotStart,
				encoder: text.tools.noEncoder,
				removed: text.tools.removed
			};
			return sentences[tools.reason](tools.name);
		}
		if (this.#fetchFailed) return text.tools.failed.unreachable;
		return '';
	}

	/** Whether the folder fields are open: once pressed, as pressed; before, when a folder is set. */
	get foldersOpen(): boolean {
		return this.#foldersOpen ?? Boolean(this.tools?.ffmpegDir || this.tools?.vipsDir);
	}

	toggleFolders() {
		this.#foldersOpen = !this.foldersOpen;
	}

	/** What a folder field shows: what is typed, else the folder kept. */
	dirText(key: DirKey): string {
		return this.#dirDrafts[key] ?? this.tools?.[key] ?? '';
	}

	editDir(key: DirKey, typed: string) {
		this.#dirDrafts[key] = typed;
	}

	/** Saves what is typed in a folder field (when it loses focus, or on Enter), with the other folder. */
	async commitDir(key: DirKey) {
		const typed = this.#dirDrafts[key];
		if (typed === undefined) return;
		const folder = typed.trim() || null;
		if (folder === (this.tools?.[key] ?? null)) {
			delete this.#dirDrafts[key];
			return;
		}
		await this.#saveDirs(key, folder);
	}

	/** The system's folder picker for `key`; the folder chosen is saved. A picker that fails is said. */
	async chooseFolder(key: DirKey) {
		let chosen: string | null;
		try {
			chosen = await this.#backend.chooseFolder();
		} catch {
			this.dirsError = 'settings';
			return;
		}
		if (chosen) await this.#saveDirs(key, chosen);
	}

	/** Empties `key`'s folder: the download is used. */
	async useDownload(key: DirKey) {
		await this.#saveDirs(key, null);
	}

	async #saveDirs(key: DirKey, folder: string | null) {
		const next = { ffmpegDir: this.tools?.ffmpegDir ?? null, vipsDir: this.tools?.vipsDir ?? null, [key]: folder };
		this.dirsError = null;
		// A change of folders is a new look: a failed download is no longer the news.
		this.#fetchFailed = false;
		this.#savingDirs = true;
		try {
			const word = await this.#backend.setToolsDirs(next.ffmpegDir, next.vipsDir);
			// Saved, the view says the folder; refused, the field goes back.
			delete this.#dirDrafts[key];
			if (word === 'job') this.#refused = true;
			else this.dirsError = word;
		} finally {
			this.#savingDirs = false;
		}
	}

	get dirsMessage(): string {
		if (!this.dirsError) return '';
		return this.dirsError === 'folder' ? text.tools.notWhole : text.settings.softwareFailed;
	}

	/** Download, Try again or Download again; once at a time. */
	async fetchTools() {
		if (this.toolsBusy) return;
		this.#fetching = true;
		this.#fetchFailed = false;
		try {
			const word = await this.#backend.fetchTools();
			if (word === 'job') this.#refused = true;
			else if (word !== null) this.#fetchFailed = true;
		} finally {
			this.#fetching = false;
		}
	}

	/**
	 * Cancel. One that fails as a command says nothing: the download goes on
	 * and shows its progress, so "The download failed" would be untrue, and
	 * Cancel can be pressed again.
	 */
	async cancelFetchTools() {
		await this.#backend.cancelFetchTools();
	}

	/** Settings' sentence: a download again failed, and the copies in place are used. */
	get toolsDownloadFailed(): boolean {
		return Boolean(this.tools?.downloadFailed) || this.#fetchFailed;
	}

	get scratch(): ScratchView | null {
		return this.view?.scratch ?? null;
	}

	/** The system's folder picker; the folder chosen is saved at once. A picker that fails is said. */
	async chooseScratch() {
		let chosen: string | null;
		try {
			chosen = await this.#backend.chooseFolder();
		} catch {
			this.scratchError = 'settings';
			return;
		}
		if (chosen) await this.#saveScratch(chosen);
	}

	/** Back to the app's own data folder. */
	async useOwnScratch() {
		await this.#saveScratch(null);
	}

	async retryScratch() {
		if (this.#scratchPending) return;
		this.scratchError = null;
		this.#scratchPending = true;
		try {
			this.scratchError = await this.#backend.retryScratch();
		} finally {
			this.#scratchPending = false;
		}
	}

	async #saveScratch(folder: string | null) {
		if (this.#scratchPending) return;
		this.scratchError = null;
		this.#scratchPending = true;
		try {
			// Saved, the view says the new folder; refused, it says the one it was.
			this.scratchError = await this.#backend.setScratchDir(folder);
		} finally {
			this.#scratchPending = false;
		}
	}

	/** A change or a try of the scratch folder is under way: its buttons wait. */
	get scratchBusy(): boolean {
		return this.#scratchPending;
	}

	/** A job in hand: the scratch folder is left as it is until it has finished. */
	get scratchHeld(): boolean {
		return Boolean(this.status?.job);
	}

	get scratchHeldMessage(): string {
		return this.scratchHeld ? text.settings.scratchHeld : '';
	}

	/** The sentence of the last word a change or a try of the scratch folder answered. */
	get scratchMessage(): string {
		if (!this.scratchError) return '';
		return text.scratch.errors[this.scratchError] ?? text.settings.softwareFailed;
	}

	/** The system's folder picker for `drive`; the folder chosen is kept when its marker is that drive's. */
	async chooseDriveFolder(drive: DriveStatus) {
		if (this.#drivePending) return;
		let chosen: string | null;
		try {
			chosen = await this.#backend.chooseFolder();
		} catch {
			this.#driveErrors = { ...this.#driveErrors, [drive.locationId]: 'settings' };
			return;
		}
		if (!chosen) return;
		this.#drivePending = drive.locationId;
		try {
			const word = await this.#backend.setDriveFolder(drive.locationId, chosen);
			const { [drive.locationId]: _, ...others } = this.#driveErrors;
			this.#driveErrors = word ? { ...others, [drive.locationId]: word } : others;
		} finally {
			this.#drivePending = null;
		}
	}

	/** A folder chosen for a drive is being kept: the buttons wait. */
	get driveBusy(): boolean {
		return this.#drivePending !== null;
	}

	/** The sentence under a drive not found, after a folder chosen for it was refused. */
	driveMessage(drive: DriveStatus): string {
		const word = drive.path ? undefined : this.#driveErrors[drive.locationId];
		if (!word) return '';
		return word === 'other' ? text.drives.notThat(drive.name) : text.settings.softwareFailed;
	}

	/** "search again". */
	async searchDrives() {
		await this.#backend.searchDrives();
	}

	get screen(): View['screen'] | null {
		return this.view?.screen ?? null;
	}

	get tabs(): Tab[] {
		return this.screen === 'work' ? ['work', 'settings'] : [];
	}

	get status(): Status | null {
		return this.view?.status ?? null;
	}

	/** The sentence under the code field. */
	get message(): string {
		return this.connectError ? connectMessage(this.connectError) : '';
	}

	/** The sentence that says why Connect is shown. */
	get notice(): string {
		const word = this.view?.screen === 'connect' ? this.view.notice : null;
		return word ? connectMessage(word) : '';
	}

	/** What the software switch shows. */
	get forceSoftware(): boolean {
		return this.#forceSoftware ?? this.status?.forceSoftware ?? false;
	}

	get forceSoftwareMessage(): string {
		return this.forceSoftwareFailed ? text.settings.softwareFailed : '';
	}

	/** What the limits are, as the fields show them when nothing is typed. */
	get limits(): Limits {
		return this.#limits ?? allLimits(this.status?.limits);
	}

	/** What a field of Limits shows: what is typed, else the limit, else nothing. */
	limitText(key: LimitKey): string {
		return this.#limitDrafts[key] ?? String(this.limits[key] ?? '');
	}

	limitMessage(key: LimitKey): string {
		return this.#limitErrors[key] ? text.settings.badLimit : '';
	}

	/** The sentence under Limits when a change could not be saved. */
	get limitsMessage(): string {
		return this.limitsFailed ? text.settings.softwareFailed : '';
	}

	editLimit(key: LimitKey, typed: string) {
		this.#limitDrafts[key] = typed;
	}

	/**
	 * Saves what is typed in a field (when it loses focus, or on Enter), with
	 * the other four. What is not a whole number from 1 to 1,000,000 puts the
	 * field back and says so; a save that fails puts every field back.
	 */
	async commitLimit(key: LimitKey) {
		const typed = this.#limitDrafts[key];
		if (typed === undefined) return;
		delete this.#limitDrafts[key];
		const value = parseLimit(typed);
		this.#limitErrors[key] = value === undefined;
		if (value === undefined || value === this.limits[key]) return;
		const next = { ...this.limits, [key]: value };
		this.#limits = next;
		this.limitsFailed = false;
		const saved = await this.#backend.setLimits(next);
		if (!saved) {
			this.#limits = null;
			this.#limitDrafts = {};
			this.limitsFailed = true;
		} else if (this.status && sameLimits(allLimits(this.status.limits), this.#limits)) {
			this.#limits = null;
		}
	}

	get licencesMessage(): string {
		return this.licencesFailed ? text.settings.licencesFailed : '';
	}

	/** Opens the licences folder; one that cannot be opened is said. */
	async showLicences() {
		this.licencesFailed = !(await this.#backend.showLicences());
	}

	get lightkeeperMessage(): string {
		return this.lightkeeperFailed ? text.connect.lightkeeperFailed : '';
	}

	/** Opens Lightkeeper where a transcoder is added; a browser that cannot be opened is said. */
	async openLightkeeper() {
		this.lightkeeperFailed = !(await this.#backend.openLightkeeper());
	}

	get updateMessage(): string {
		return this.installFailed ? text.update.failed : '';
	}

	/**
	 * "check for updates" on Work: looks again (within the back end's 10
	 * seconds). A version found is offered; the app works on, and nothing
	 * else changes until "update and restart" is pressed.
	 */
	async checkForUpdates() {
		if (this.lookingForUpdates) return;
		this.lookingForUpdates = true;
		// A failed install is about the version found before.
		this.installFailed = false;
		try {
			this.newer = await this.#backend.updateCheck(true);
		} catch {
			// A check that fails cannot be told from one that found nothing.
			this.newer = null;
		} finally {
			this.#looked = true;
			this.lookingForUpdates = false;
		}
	}

	/** The sentence of the last "check for updates". */
	get updatesMessage(): string {
		if (this.lookingForUpdates) return '';
		if (this.newer) return text.update.found(this.newer);
		return this.#looked ? text.update.noneFound : '';
	}

	/** Under "update and restart" while a job is in hand. */
	get updateJobMessage(): string {
		return this.newer && this.status?.job ? text.update.jobStartsAgain : '';
	}

	async installUpdate() {
		if (this.installing) return;
		this.installing = true;
		this.installFailed = false;
		try {
			// On success the app restarts on the new version.
			await this.#backend.updateInstall();
		} catch {
			this.installFailed = true;
		} finally {
			this.installing = false;
		}
	}

	async connect() {
		if (this.connecting) return;
		this.connecting = true;
		this.connectError = null;
		try {
			this.connectError = await this.#backend.connect(this.code);
		} finally {
			this.connecting = false;
		}
	}

	setPaused(paused: boolean) {
		void this.#backend.setPaused(paused);
	}

	/** Saves the switch; one that is not saved goes back, and says so. */
	async setForceSoftware(on: boolean) {
		this.#forceSoftware = on;
		this.forceSoftwareFailed = false;
		const saved = await this.#backend.setForceSoftware(on);
		if (!saved) {
			this.#forceSoftware = null;
			this.forceSoftwareFailed = true;
		} else if (this.status?.forceSoftware === on) {
			this.#forceSoftware = null;
		}
	}

	async clearCache() {
		this.clearing = true;
		try {
			await this.#backend.clearCache();
		} finally {
			this.clearing = false;
		}
	}

	async disconnect() {
		this.disconnecting = true;
		try {
			await this.#backend.disconnect();
		} finally {
			this.disconnecting = false;
		}
	}

	keepWorking() {
		this.closeAsked = false;
		void this.#backend.keepWorking();
	}

	async quit() {
		await this.#backend.quit();
	}
}
