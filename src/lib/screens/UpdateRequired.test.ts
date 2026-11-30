import { render } from 'svelte/server';
import { describe, expect, test, vi } from 'vitest';
import { AppState, type Backend } from '$lib/app.svelte';
import UpdateRequired from './UpdateRequired.svelte';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const backend = {} as Backend;

/** The screen's text, its tags taken out. */
function shown(app: AppState, version: string | null): string {
	const { body } = render(UpdateRequired, { props: { app, version } });
	return body
		.replace(/<!--.*?-->/g, '')
		.replace(/<[^>]+>/g, ' ')
		.replace(/\s+/g, ' ')
		.trim();
}

describe('update_required_screen', () => {
	test('with a version, it is installed', () => {
		const words = shown(new AppState(backend), '0.2.1');
		expect(words).toContain('update required');
		expect(words).toContain('version 0.2.1 is needed to go on.');
		expect(words).toContain('update and restart');
		expect(words).not.toContain('look again');
	});

	test('without one, the server asked and the look can be made again', () => {
		const app = new AppState(backend);
		const words = shown(app, null);
		expect(words).toContain('the server asks for a newer version of this app.');
		expect(words).toContain('check again');
		expect(words).not.toContain('no newer version');
		expect(words).not.toContain('update and restart');
	});

	test('a look that found nothing says so', () => {
		const app = new AppState(backend);
		app.lookedAgain = true;
		const words = shown(app, null);
		expect(words).toContain('the server asks for a newer version of this app.');
		expect(words).toContain('no newer version of this app is out yet. check again to ask the server once more.');
		expect(words).toContain('check again');
	});

	test('a check-in refused again, or not answered, says to try later', () => {
		const app = new AppState(backend);
		app.lookedAgain = true;
		app.checkedAgain = 'update_required';
		expect(shown(app, null)).toContain(
			'the server still asks for a newer version, and none is out yet. try again later.'
		);
		app.checkedAgain = 'unreachable';
		expect(shown(app, null)).toContain('the server could not be reached. try again later.');
	});

	test('while looking, the button says so', () => {
		const app = new AppState(backend);
		app.looking = true;
		const { body } = render(UpdateRequired, { props: { app, version: null } });
		expect(body.replace(/<!--.*?-->/g, '')).toMatch(/<button[^>]*aria-busy="true"[^>]*>\s*looking for updates…\s*<\/button>/);
	});
});
