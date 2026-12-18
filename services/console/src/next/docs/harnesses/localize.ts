import { type Language, defaultLang } from "../../../i18n/ui";

/** A label's text with its `{name}` holes filled and its docs links in the reader's locale. */
export const fill = (
	text: string,
	lang: Language,
	values: Readonly<Record<string, string>> = {},
) =>
	Object.entries(values)
		.reduce(
			(filled, [key, value]) => filled.replaceAll(`{${key}}`, value),
			text,
		)
		.replaceAll(
			"](/docs/",
			lang === defaultLang ? "](/docs/" : `](/${lang}/docs/`,
		);
