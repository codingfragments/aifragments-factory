import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import {
	AVAILABLE_THEMES,
	getThemeDefinition,
	isValidThemeId,
	nextThemeId,
	resolveInitialTheme
} from './theme.svelte';

function parseHex(hex: string): [number, number, number] {
	const clean = hex.replace('#', '');
	return [
		Number.parseInt(clean.slice(0, 2), 16),
		Number.parseInt(clean.slice(2, 4), 16),
		Number.parseInt(clean.slice(4, 6), 16)
	];
}

function compositeOver(fgHex: string, alpha: number, bgHex: string): [number, number, number] {
	const [fr, fg, fb] = parseHex(fgHex);
	const [br, bg, bb] = parseHex(bgHex);
	return [
		Math.round(fr * alpha + br * (1 - alpha)),
		Math.round(fg * alpha + bg * (1 - alpha)),
		Math.round(fb * alpha + bb * (1 - alpha))
	];
}

function relativeLuminance([r, g, b]: [number, number, number]): number {
	const chan = [r, g, b].map((c) => {
		const s = c / 255;
		return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
	});
	return 0.2126 * chan[0] + 0.7152 * chan[1] + 0.0722 * chan[2];
}

function contrastRatio(rgbA: [number, number, number], rgbB: [number, number, number]): number {
	const l1 = relativeLuminance(rgbA);
	const l2 = relativeLuminance(rgbB);
	return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
}

function extractCssThemeTokens(css: string, themeId: string): Record<string, string> {
	const pattern = new RegExp(`\\[data-theme="${themeId}"\\]\\s*\\{([^}]+)\\}`, 'm');
	const match = css.match(pattern);
	if (!match) throw new Error(`Theme block [data-theme="${themeId}"] not found in app.css`);
	const tokens: Record<string, string> = {};
	for (const line of match[1].split('\n')) {
		const m = line.match(/(--ctp-[a-z0-9-]+)\s*:\s*(#[0-9a-fA-F]{6})\s*;/);
		if (m) tokens[m[1]] = m[2];
	}
	return tokens;
}

describe('Catppuccin theme registry, storage fallback & WCAG AA contrast', () => {
	it('exposes Macchiato (dark) and Latte (light) palettes via registry', () => {
		expect(AVAILABLE_THEMES.map((t) => t.id)).toEqual(['macchiato', 'latte']);
		expect(getThemeDefinition('macchiato').scheme).toBe('dark');
		expect(getThemeDefinition('latte').scheme).toBe('light');
		expect(nextThemeId('macchiato')).toBe('latte');
		expect(nextThemeId('latte')).toBe('macchiato');
	});

	it('resolves OS light preference cleanly even when localStorage is unavailable', () => {
		expect(resolveInitialTheme('latte', false)).toBe('latte');
		expect(resolveInitialTheme('macchiato', true)).toBe('macchiato');
		expect(resolveInitialTheme(null, true)).toBe('latte');
		expect(resolveInitialTheme(null, false)).toBe('macchiato');
		expect(resolveInitialTheme('invalid', true)).toBe('latte');
		expect(isValidThemeId('macchiato')).toBe(true);
		expect(isValidThemeId('mocha')).toBe(false);
	});

	it('enforces WCAG AA (>= 4.5:1) contrast on all action buttons and composited status badges in BOTH Macchiato and Latte', () => {
		const css = readFileSync(new URL('../app.css', import.meta.url), 'utf8');
		for (const themeId of ['macchiato', 'latte'] as const) {
			const t = extractCssThemeTokens(css, themeId);

			// Primary text & subtext over base & mantle
			for (const bgKey of ['--ctp-base', '--ctp-mantle']) {
				expect(
					contrastRatio(parseHex(t['--ctp-text']), parseHex(t[bgKey])),
					`${themeId} text on ${bgKey}`
				).toBeGreaterThanOrEqual(4.5);
				expect(
					contrastRatio(parseHex(t['--ctp-subtext0']), parseHex(t[bgKey])),
					`${themeId} subtext0 on ${bgKey}`
				).toBeGreaterThanOrEqual(4.5);
			}

			// Solid action buttons (default AND opaque hover states — never opacity-washed!)
			const buttonPairs: Array<[string, string]> = [
				['--ctp-action-primary-text', '--ctp-action-primary'],
				['--ctp-action-primary-text', '--ctp-action-primary-hover'],
				['--ctp-action-success-text', '--ctp-action-success'],
				['--ctp-action-success-text', '--ctp-action-success-hover'],
				['--ctp-action-warn-text', '--ctp-action-warn'],
				['--ctp-action-warn-text', '--ctp-action-warn-hover'],
				['--ctp-action-mauve-text', '--ctp-action-mauve'],
				['--ctp-action-mauve-text', '--ctp-action-mauve-hover']
			];
			for (const [fg, bg] of buttonPairs) {
				const ratio = contrastRatio(parseHex(t[fg]), parseHex(t[bg]));
				expect(ratio, `${themeId} button ${fg} on ${bg}`).toBeGreaterThanOrEqual(4.5);
			}

			// Composited translucent status badges (20% tint over base)
			const badgePairs: Array<[string, string]> = [
				['--ctp-status-yellow', '--ctp-yellow'],
				['--ctp-status-green', '--ctp-green'],
				['--ctp-status-blue', '--ctp-blue'],
				['--ctp-status-mauve', '--ctp-mauve'],
				['--ctp-status-red', '--ctp-red'],
				['--ctp-status-lavender', '--ctp-lavender']
			];
			for (const [ink, tint] of badgePairs) {
				const compositedBg = compositeOver(t[tint], 0.18, t['--ctp-base']);
				const ratio = contrastRatio(parseHex(t[ink]), compositedBg);
				expect(ratio, `${themeId} badge ${ink} on 18% ${tint}/base`).toBeGreaterThanOrEqual(4.5);
			}
		}
	});
});
