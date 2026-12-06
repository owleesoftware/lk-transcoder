import { describe, expect, test } from 'vitest';
import { CONNECT_WORDS, REASONS, STAGES, bytes, connectMessage, connectionText, reasonText, stageText, text } from './text';

describe('text_table', () => {
	test('the update screen says why it is shown', () => {
		expect(text.update.server).toBe('the server asks for a newer version of this app.');
		expect(text.update.notFound).toBe(
			'no newer version of this app is out yet. check again to ask the server once more.'
		);
		expect(text.update.notYet).toBe(
			'the server still asks for a newer version, and none is out yet. try again later.'
		);
		expect(text.update.away).toBe('the server could not be reached. try again later.');
		expect(text.update.again).toBe('check again');
		expect(text.update.looking).toBe('looking for updates…');
	});

	test('each connect word has its sentence', () => {
		expect(CONNECT_WORDS).toEqual([
			'empty',
			'no_token',
			'bad_address',
			'not_secure',
			'invalid_code',
			'unreachable',
			'store',
			'data_dir',
			'connected'
		]);
		for (const word of CONNECT_WORDS) {
			const sentence = connectMessage(word);
			expect(sentence, word).toMatch(/^[a-z].*\.$/);
			expect(sentence).not.toContain('_');
		}
		expect(connectMessage('data_dir')).toBe(
			'the app cannot use its data folder. check that the disk has room and that the folder can be written to, then start the app again.'
		);
		expect(connectMessage('store')).toBe(
			"the key could not be kept on this PC. ask for a new code on the transcoder's page under queue, and try again."
		);
		expect(connectMessage('unreadable')).toBe(
			"the saved key cannot be read. ask for a new code on the transcoder's page under queue."
		);
		expect(connectMessage('connected')).toBe('this transcoder is already connected.');
		expect(connectMessage('unauthorized')).toBe(
			'this transcoder is no longer connected. get a new code under queue in lightkeeper.'
		);
	});

	test('each reason has its sentence', () => {
		expect(REASONS).toEqual([
			'unsupported_input',
			'encoder_error',
			'download_failed',
			'upload_failed',
			'no_space',
			'quota_exceeded',
			'location_full',
			'location_disabled',
			'object_too_large'
		]);
		for (const reason of REASONS) {
			expect(reasonText(reason), reason).toMatch(/^[a-z].*\.$/);
		}
		expect(reasonText('quota_exceeded')).toBe(
			"the owner of the directory has no room left at the variant's location."
		);
	});

	test('a word that is not one of the app\'s is never shown as it is', () => {
		expect(connectMessage('permission denied: allow-connect')).toBe(connectMessage('unreachable'));
	});

	test('an unknown reason comes back unchanged', () => {
		expect(reasonText('something_new')).toBe('something_new');
	});

	test('the drives are said by name, found or not', () => {
		expect(text.drives.heading).toBe('drives');
		expect(text.drives.found('photos', '\\\\nas\\photos')).toBe('photos · found · \\\\nas\\photos');
		expect(text.drives.notFound('photos')).toBe('photos · not found');
		expect(text.drives.choose).toBe('choose folder');
		expect(text.drives.searchAgain).toBe('search again');
		expect(text.drives.searching).toBe('searching…');
		expect(text.drives.notThat('photos')).toBe('that folder is not photos.');
	});

	test('each stage has its word', () => {
		expect(STAGES.map(stageText)).toEqual(['downloading', 'encoding', 'uploading']);
	});

	test('sizes are in decimal units', () => {
		expect(bytes(1_500_000)).toBe('1.5 MB');
		expect(bytes(0)).toBe('0 B');
		expect(bytes(999)).toBe('999 B');
		expect(bytes(1_000)).toBe('1 kB');
		expect(bytes(999_960)).toBe('1 MB');
		expect(bytes(2_340_000_000)).toBe('2.3 GB');
		expect(bytes(5_000_000_000_000)).toBe('5 TB');
	});
});

describe('lowercase', () => {
	/**
	 * What keeps its capitals on purpose: units and abbreviations, other
	 * makers' names as they write them, and the names in the legal line.
	 */
	const KEPT = ['FFmpeg', 'GPU', 'PC', 'MB', '(C)', 'Owlee Software Ltd', 'GNU General Public License'];

	/** Every string under `value`; a function is called with a lowercase word for each argument. */
	function strings(value: unknown): string[] {
		if (typeof value === 'string') return [value];
		if (typeof value === 'function') return strings(value(...Array(value.length).fill('x')));
		if (value && typeof value === 'object') return Object.values(value).flatMap(strings);
		return [];
	}

	test('every word the screens show is in lowercase, sentence starts and the product\'s name included', () => {
		const shown = [
			...strings(text),
			text.tools.body(null),
			...[...CONNECT_WORDS, 'unauthorized', 'unreadable'].map(connectMessage),
			...REASONS.map(reasonText),
			...STAGES.map(stageText),
			...['online', 'connecting', 'unreachable'].map(connectionText)
		];
		expect(shown.length).toBeGreaterThan(100);
		const capitals = shown.filter((sentence) => /[A-Z]/.test(KEPT.reduce((rest, kept) => rest.replaceAll(kept, ''), sentence)));
		expect(capitals).toEqual([]);
	});
});

describe('one_word_once', () => {
	test("the scratch screen takes the settings' own words, not copies of them", () => {
		expect(Object.keys(text.scratch)).not.toContain('useOwnFolder');
		expect(Object.keys(text.scratch.errors)).not.toContain('settings');
	});
});
