import { readFileSync } from 'node:fs';
import { describe, expect, test } from 'vitest';

// The theme is the web client's, copied by hand (`src/app.css`). What the
// fills look like is held here too (Seb, 2026-11-30).
const css = readFileSync('src/app.css', 'utf8');

/** A colour token's two values, light then dark, as `#rrggbb,#rrggbb`. */
function token(name: string): string | undefined {
	return new RegExp(`--color-${name}:\\s*light-dark\\(([^)]*)\\)`).exec(css)?.[1].replace(/\s/g, '');
}

describe('the fills', () => {
	test('words are solid black on a bright fill and white on a deep one', () => {
		expect(token('on-fill')).toBe('#000000,#000000');
		expect(token('on-deep')).toBe('#ffffff,#ffffff');
	});

	test('the four deep colours are dark enough for white to read on them', () => {
		expect(token('notification')).toBe('#009ae6,#009ae6');
		expect(token('neutral')).toBe('#929292,#8c8c8c');
		expect(token('warning')).toBe('#e57300,#e57300');
		expect(token('error')).toBe('#fe002a,#fe002a');
	});

	test('a fill can carry the grain and a faint light at its two ends', () => {
		const lit = /@utility lit \{([^}]*)\}/.exec(css)?.[1] ?? '';
		expect(lit).toContain("url('/grain.png')");
		expect(lit).toMatch(/linear-gradient\(\s*90deg,\s*rgb\(var\(--lit, 255 229 0\) \/ var\(--lit-strength, 0\.22\)\) 0%/);
	});
});

describe('the field', () => {
	// Not the web client's: its field is 58 pixels tall, drawn for a sign-in
	// form, and far too large beside this app's text and buttons (Seb,
	// 2026-11-30).
	test('a field is 40 pixels tall, with the corner of a button', () => {
		const field = (/@utility field \{\s*@apply ([^;]*);/.exec(css)?.[1] ?? '').split(/\s+/);
		// 24 of line, 6 above and below, an edge of 2 around.
		expect(field).toEqual(expect.arrayContaining(['text-base', 'py-1.5', 'border-2', 'px-3', 'rounded-xl']));
		expect(field).not.toEqual(expect.arrayContaining(['py-3.5']));
		expect(field).not.toEqual(expect.arrayContaining(['border-[3px]']));
		expect(field).not.toEqual(expect.arrayContaining(['rounded-2xl']));
	});
});

