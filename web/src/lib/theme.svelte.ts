export const AVAILABLE_THEMES = [
	{ id: 'macchiato', shortLabel: '☾ Macchiato', label: 'Catppuccin Macchiato', scheme: 'dark' },
	{ id: 'latte', shortLabel: '☀ Latte', label: 'Catppuccin Latte', scheme: 'light' }
] as const;

export type ThemeDefinition = (typeof AVAILABLE_THEMES)[number];
export type ThemeId = ThemeDefinition['id'];

export const THEME_STORAGE_KEY = 'factory.theme';

export function isValidThemeId(value: string | null | undefined): value is ThemeId {
	return AVAILABLE_THEMES.some((t) => t.id === value);
}

export function getThemeDefinition(id: ThemeId): ThemeDefinition {
	return AVAILABLE_THEMES.find((t) => t.id === id) ?? AVAILABLE_THEMES[0];
}

export function resolveInitialTheme(
	stored: string | null | undefined,
	prefersLight: boolean
): ThemeId {
	if (isValidThemeId(stored)) {
		return stored;
	}
	const targetScheme = prefersLight ? 'light' : 'dark';
	return AVAILABLE_THEMES.find((t) => t.scheme === targetScheme)?.id ?? AVAILABLE_THEMES[0].id;
}

/** Registry-driven theme cycling across all registered palettes in `AVAILABLE_THEMES`. */
export function nextThemeId(current: ThemeId): ThemeId {
	const idx = AVAILABLE_THEMES.findIndex((t) => t.id === current);
	return AVAILABLE_THEMES[(idx + 1) % AVAILABLE_THEMES.length].id;
}

class ThemeStore {
	current = $state<ThemeId>('macchiato');

	get definition(): ThemeDefinition {
		return getThemeDefinition(this.current);
	}

	init(): void {
		if (typeof window === 'undefined') return;
		let stored: string | null = null;
		try {
			stored = window.localStorage.getItem(THEME_STORAGE_KEY);
		} catch {
			stored = null;
		}
		const prefersLight = Boolean(
			window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches
		);
		this.apply(resolveInitialTheme(stored, prefersLight), false);
	}

	setTheme(id: ThemeId): void {
		this.apply(id, true);
	}

	toggle(): void {
		this.apply(nextThemeId(this.current), true);
	}

	private apply(id: ThemeId, persist: boolean): void {
		this.current = id;
		if (typeof document !== 'undefined') {
			document.documentElement.dataset.theme = id;
		}
		if (persist && typeof window !== 'undefined') {
			try {
				window.localStorage.setItem(THEME_STORAGE_KEY, id);
			} catch {
				// ignore storage quota / privacy mode errors
			}
		}
	}
}

export const themeStore = new ThemeStore();
