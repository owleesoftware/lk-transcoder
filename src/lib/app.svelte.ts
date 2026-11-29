// The state of the window: the view the back end sends, and what the screens
// hold between calls (the code being typed, the tab, the question on close).
// The back end comes in as an argument, so tests pass a fake.

import { connectMessage } from './text';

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
}

export interface View {
	screen: 'connect' | 'work';
	status: Status | null;
	version: string;
	/** Why Connect is shown, as a word. */
	notice: string | null;
}

/** The back end's seven commands and two events. */
export interface Backend {
	view(): Promise<View>;
	/** `null` once connected, else the word that says why not. */
	connect(code: string): Promise<string | null>;
	setPaused(paused: boolean): Promise<void>;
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
	view = $state<View | null>(null);
	tab = $state<Tab>('work');
	code = $state('');
	connecting = $state(false);
	/** The word the last `connect` answered. */
	connectError = $state<string | null>(null);
	closeAsked = $state(false);
	clearing = $state(false);
	disconnecting = $state(false);

	#backend: Backend;
	#heard = false;

	constructor(backend: Backend) {
		this.#backend = backend;
	}

	/** Listens to the back end, then asks for the view; answers the way to stop listening. */
	async init(): Promise<() => void> {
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
