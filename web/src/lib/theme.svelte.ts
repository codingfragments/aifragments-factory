export type ThemeId = 'macchiato' | 'latte';

export interface ThemeDefinition {
	id: ThemeId;
	label: string;
	scheme: 'dark' | 'light';
}

export const THEME_STORAGE_KEY = 'factory.theme';

export const AVAILABLE_THEMES: readonly ThemeDefinition[] = [
	{ id: 'macchiato', label: 'Catppuccin Macchiato', scheme: 'dark' },
	{ id: 'latte', label: 'Catppuccin Latte', scheme: 'light' }
] as const;

export function isValidThemeId(value: string | null | undefined): value is ThemeId {
	return AVAILABLE_THEMES.some((t) => t.id === value);
}

export function resolveInitialTheme(
	stored: string | null | undefined,
	prefersLight: boolean
): ThemeId {
	if (isValidThemeId(stored)) {
		return stored;
	}
	return prefersLight ? 'latte' : 'macchiato';
}

export function nextThemeId(current: ThemeId): ThemeId {
	return current === 'macchiato' ? 'latte' : 'macchiato';
}

class ThemeStore {
	current = $state<ThemeId>('macchiato');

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
