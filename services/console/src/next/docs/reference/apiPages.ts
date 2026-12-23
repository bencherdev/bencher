import { getEntry } from "astro:content";
import { type Language, defaultLang } from "../../../i18n/ui";
import { apiGroups } from "./api";

/** A group's written page in the reader's locale, or in English. */
export const groupEntry = async (tag: string, lang: Language) =>
	(await getEntry("docs_api", `${lang}/${tag}`)) ??
	(await getEntry("docs_api", `${defaultLang}/${tag}`));

/** A group's title in the reader's locale, from its written intro. */
export const groupTitle = async (tag: string, lang: Language) =>
	(await groupEntry(tag, lang))?.data.title ??
	apiGroups().find((group) => group.tag === tag)?.title ??
	tag;
