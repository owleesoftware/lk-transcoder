// The state of the window: the view the back end sends, and what the screens
// hold between calls (the code being typed, the tab, the question on close).
// The back end comes in as an argument, so tests pass a fake.

import { connectMessage, text } from './text';

export type Stage = 'downloading' | 'encoding' | 'uploading';
export type Connection = 'connecting' | 'online' | 'unreachable' | 'unauthorized';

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
	/** The GPU encoder found at start (`NVENC`, `QSV`, `AMF`), or `null`. */
	gpu: string | null;
	/** The GPU is still looked for: `gpu` says nothing yet. */
	lookingForGpu: boolean;
	/** The GPU failed three encodes in a row: videos are made in software until the app starts again. */
	gpuGivenUp: boolean;
	/** The switch "Always encode in software". */
	forceSoftware: boolean;
}

export interface View {
	screen: 'connect' | 'work';
	status: Status | null;
	version: string;
	/** Why Connect is shown, as a word. */
	notice: string | null;
}

/** The back end's commands and two events. */
export interface Backend {
	/** The newer version this one must update to, or `null`. */
	updateCheck(): Promise<string | null>;
	/** Installs it and restarts; rejects when it could not. */
	updateInstall(): Promise<void>;
	view(): Promise<View>;
	/** `null` once connected, else the word that says why not. */
	connect(code: string): Promise<string | null>;
	setPaused(paused: boolean): Promise<void>;
	/** Whether the switch was saved. */
	setForceSoftware(on: boolean): Promise<boolean>;
	clearCache(): Promise<number>;
	disconnect(): Promise<void>;
	quit(): Promise<void>;
	/** The question on close was answered "Keep working". */
	keepWorking(): Promise<void>;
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
	view = $state<View | null>(null);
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
			this.required = await this.#backend.updateCheck();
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
		if (view.screen === 'work' && this.view?.screen !== 'work') {
			this.tab = 'work';
			this.code = '';
			this.connectError = null;
		}
		if (view.status?.forceSoftware === this.#forceSoftware) this.#forceSoftware = null;
		this.view = view;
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

	/** The sentence under the software switch. */
	get forceSoftwareMessage(): string {
		return this.forceSoftwareFailed ? text.settings.softwareFailed : '';
	}

	/** The sentence under the update's button. */
	get updateMessage(): string {
		return this.installFailed ? text.update.failed : '';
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
