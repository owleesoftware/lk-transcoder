import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { describe, expect, test } from 'vitest';
import Toggle from './Toggle.svelte';

/**
 * The colours of the switch, as tokens of `app.css`: the track and the knob
 * on it, off and on. The knob has no icon here, so its colour alone has to
 * tell it from the track.
 */
const PARTS = {
	off: { track: 'field', knob: 'muted' },
	on: { track: 'main', knob: 'on-fill' }
};

const css = readFileSync('src/app.css', 'utf8');

/** A token's colour in one theme, as its three channels from 0 to 255. */
function colour(token: string, theme: 'light' | 'dark'): number[] {
	const found = new RegExp(`--color-${token}:\\s*light-dark\\(\\s*#([0-9a-f]{6})\\s*,\\s*#([0-9a-f]{6})`).exec(css);
	if (!found) throw new Error(`app.css has no colour token "${token}"`);
	const hex = found[theme === 'light' ? 1 : 2];
	return [0, 2, 4].map((at) => parseInt(hex.slice(at, at + 2), 16));
}

/** How bright a colour is, as WCAG counts it. */
function luminance(channels: number[]): number {
	const [r, g, b] = channels.map((channel) => {
		const part = channel / 255;
		return part <= 0.03928 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
	});
	return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrast(a: number[], b: number[]): number {
	const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
	return (light + 0.05) / (dark + 0.05);
}

describe('toggle', () => {
	const { body } = render(Toggle, { props: { checked: false, label: 'pause' } });
	const track = /<button[^>]*class="([^"]*)"/.exec(body)![1].split(/\s+/);
	const knob = /<span[^>]*class="([^"]*)"/.exec(body)![1].split(/\s+/);

	test('the track and the knob take the colours the test below holds to a contrast', () => {
		expect(track).toContain(`bg-${PARTS.off.track}`);
		expect(track).toContain(`aria-checked:bg-${PARTS.on.track}`);
		expect(knob).toContain(`bg-${PARTS.off.knob}`);
		expect(knob).toContain(`group-aria-checked:bg-${PARTS.on.knob}`);
	});

	test.each([
		['off', 'light'],
		['off', 'dark'],
		['on', 'light'],
		['on', 'dark']
	] as const)('the knob stands out from the track when %s, in the %s theme: 3 to 1 at least', (state, theme) => {
		const { track: ground, knob: dot } = PARTS[state];
		expect(contrast(colour(dot, theme), colour(ground, theme))).toBeGreaterThanOrEqual(3);
	});
});
