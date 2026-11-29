import { describe, expect, test } from 'vitest';
import { CONNECT_WORDS, REASONS, STAGES, bytes, connectMessage, reasonText, stageText } from './text';

describe('text_table', () => {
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
			expect(sentence, word).toMatch(/^[A-Z].*\.$/);
			expect(sentence).not.toContain('_');
		}
		expect(connectMessage('data_dir')).toBe(
			'The app cannot use its data folder. Check that the disk has room and that the folder can be written to, then start the app again.'
		);
		expect(connectMessage('store')).toBe(
			"The key could not be kept on this PC. Ask for a new code on the transcoder's page under Queue, and try again."
		);
		expect(connectMessage('unreadable')).toBe(
			"The saved key cannot be read. Ask for a new code on the transcoder's page under Queue."
		);
		expect(connectMessage('connected')).toBe('This transcoder is already connected.');
		expect(connectMessage('unauthorized')).toBe(
			'This transcoder is no longer connected. Get a new code under Queue in Lightkeeper.'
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
			expect(reasonText(reason), reason).toMatch(/^[A-Z].*\.$/);
		}
		expect(reasonText('quota_exceeded')).toBe(
			"The owner of the directory has no room left at the variant's location."
		);
	});

	test('a word that is not one of the app\'s is never shown as it is', () => {
		expect(connectMessage('permission denied: allow-connect')).toBe(connectMessage('unreachable'));
	});

	test('an unknown reason comes back unchanged', () => {
		expect(reasonText('something_new')).toBe('something_new');
	});

	test('each stage has its word', () => {
		expect(STAGES.map(stageText)).toEqual(['Downloading', 'Encoding', 'Uploading']);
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
