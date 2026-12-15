import { describe, expect, it } from 'vitest';
import {
	AVAILABLE_THEMES,
	isValidThemeId,
	nextThemeId,
	resolveInitialTheme
} from './theme.svelte';

describe('Catppuccin theme registry & resolution', () => {
	it('exposes Macchiato (dark) and Latte (light) palettes', () => {
		expect(AVAILABLE_THEMES.map((t) => t.id)).toEqual(['macchiato', 'latte']);
		expect(AVAILABLE_THEMES[0].scheme).toBe('dark');
		expect(AVAILABLE_THEMES[1].scheme).toBe('light');
	});

	it('prefers valid stored theme over OS scheme and falls back cleanly on unknown values', () => {
		expect(resolveInitialTheme('latte', false)).toBe('latte');
		expect(resolveInitialTheme('macchiato', true)).toBe('macchiato');
		expect(resolveInitialTheme('unknown-theme', true)).toBe('latte');
		expect(resolveInitialTheme(null, false)).toBe('macchiato');
		expect(isValidThemeId('macchiato')).toBe(true);
		expect(isValidThemeId('mocha')).toBe(false);
	});

	it('toggles cleanly between Macchiato and Latte', () => {
		expect(nextThemeId('macchiato')).toBe('latte');
		expect(nextThemeId('latte')).toBe('macchiato');
	});
});
