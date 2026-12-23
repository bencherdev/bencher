import { type DataEntryMap, getEntry } from "astro:content";
import { type Language, defaultLang } from "../../../i18n/ui";
import { langPath } from "../../../i18n/utils";

/** A harness's written page in the reader's locale, or in English. */
export const harnessEntry = async (path: string, lang: Language) =>
	(await getEntry("docs_harnesses", `${lang}/${path}`)) ??
	(await getEntry("docs_harnesses", `${defaultLang}/${path}`));

/** How the harness's output reads, written in the reader's locale, or in English; none where the page says it all. */
export const readsEntry = async (path: string, lang: Language) =>
	(await getEntry("docs_harness_reads", `${lang}/${path}`)) ??
	(await getEntry("docs_harness_reads", `${defaultLang}/${path}`));

/** The learn post a harness page links, in the reader's locale, with its title. */
export const learnTitle = async (path: string, lang: Language) => {
	// `/learn/benchmarking/rust/criterion/` is the `benchmarking_rust` post `criterion`.
	const [, area, language, slug] = path.split("/").filter(Boolean);
	if (!(area && language && slug)) {
		return undefined;
	}
	const collection = `${area}_${language}` as keyof DataEntryMap;
	const entry =
		(await getEntry(collection, `${lang}/${slug}`)) ??
		(await getEntry(collection, `${defaultLang}/${slug}`));
	const data = entry?.data as { title?: string; heading?: string } | undefined;
	return data
		? {
				href: `/${langPath(lang)}${path.replace(/^\//, "")}`,
				title: data.heading ?? data.title ?? slug,
			}
		: undefined;
};
