import {
	BENCHER_WORDMARK,
	BENCHER_WORDMARK_DARK,
	BENCHER_WORDMARK_LIGHT,
} from "../../../util/ext";

// https://bulma.io/documentation/features/dark-mode/
export const DATA_THEME = "data-theme";

export const BENCHER_THEME_KEY = "BENCHER_THEME";
const LIGHT_THEME = "light";
const DARK_THEME = "dark";

export enum Theme {
	// biome-ignore lint/style/useLiteralEnumMembers: const reuse
	Light = LIGHT_THEME,
	// biome-ignore lint/style/useLiteralEnumMembers: const reuse
	Dark = DARK_THEME,
}

const getColorScheme = () => {
	if (window.matchMedia("(prefers-color-scheme: light)").matches) {
		return Theme.Light;
	}
	if (window.matchMedia("(prefers-color-scheme: dark)").matches) {
		return Theme.Dark;
	}
	return;
};

export const getTheme = () => getCachedTheme() ?? getColorScheme();

const getCachedTheme = () => {
	try {
		const theme = localStorage.getItem(BENCHER_THEME_KEY);
		switch (theme) {
			case Theme.Light:
			case Theme.Dark:
				return theme;
			case null:
				return null;
			default:
				removeTheme();
		}
	} catch {
		// Blocked storage keeps no theme.
	}
	return null;
};

export const removeTheme = () => localStorage.removeItem(BENCHER_THEME_KEY);

export const themeWordmark = (theme: undefined | Theme) => {
	switch (theme) {
		case Theme.Light:
			return BENCHER_WORDMARK_LIGHT;
		case Theme.Dark:
			return BENCHER_WORDMARK_DARK;
		default:
			return BENCHER_WORDMARK;
	}
};
