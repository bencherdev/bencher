import type { Language } from "../../i18n/ui";
import { unixLike } from "./labels";

export const UNIX = (lang: Language) => ({
	label: unixLike(lang),
	match: "linux macos other",
});
export const WINDOWS = { label: "Windows", match: "windows" };
