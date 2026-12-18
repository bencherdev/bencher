import { Language } from "../../../i18n/ui";

/** The generated text a page shows, by where it comes from. */
export type Source = "cli" | "api" | "harnesses" | "errors";

/** Each locale's translations of one source's English strings, keyed by the English. */
const FILES = import.meta.glob<Readonly<Record<string, string>>>(
	"../../../i18n/source/*/*.json",
	{ eager: true, import: "default" },
);

export const sourceFile = (lang: Language, source: Source) =>
	FILES[`../../../i18n/source/${lang}/${source}.json`];

/** A generated string in the reader's locale: its translation, or the English. */
export const translate =
	(lang: Language, source: Source) =>
	(english: string): string =>
		lang === Language.en
			? english
			: (sourceFile(lang, source)?.[english] ?? english);
