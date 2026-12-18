import { Language, reference } from "../../i18n/ui";
import Collection from "../../util/collection";
import { agents, concepts, getStarted, guides, harnessesTab } from "./labels";

/** A docs section: one tab in the row under the bar, and the sidebar it opens. */
export type SectionId =
	| "start"
	| "guides"
	| "concepts"
	| "harnesses"
	| "reference"
	| "api"
	| "agents";

export interface Section {
	id: SectionId;
	/** Its tab's label in the reader's locale. */
	label: (lang: Language) => string;
	/** The collections its pages come from, in the sidebar's order. */
	collections: readonly Collection[];
}

/** The sections in the tab row's order. */
export const SECTIONS: readonly Section[] = [
	{
		id: "start",
		label: getStarted,
		collections: [Collection.docs_start],
	},
	{
		id: "guides",
		label: guides,
		collections: [Collection.docs_guides],
	},
	{
		id: "concepts",
		label: concepts,
		collections: [Collection.docs_concepts],
	},
	{
		id: "harnesses",
		label: harnessesTab,
		collections: [Collection.docs_harnesses],
	},
	{
		id: "reference",
		label: reference,
		collections: [Collection.docs_reference],
	},
	{
		id: "api",
		label: () => "API",
		collections: [Collection.docs_api],
	},
	{
		id: "agents",
		label: agents,
		collections: [Collection.docs_agents],
	},
];

/** The section a collection's pages belong to. */
export const sectionOf = (collection: Collection): SectionId | undefined =>
	SECTIONS.find((section) => section.collections.includes(collection))?.id;

/** The locale of a docs path, from its first segment. */
export const localeOf = (path: string): Language => {
	const [first] = path.split("/").filter(Boolean);
	return Object.values(Language).find((lang) => lang === first) ?? Language.en;
};

/** The same docs path in another locale: English has no prefix. */
export const inLocale = (path: string, lang: Language): string => {
	const rest = path.replace(
		new RegExp(`^/(?:${Object.values(Language).join("|")})(?=/)`),
		"",
	);
	return lang === Language.en ? rest : `/${lang}${rest}`;
};

/** The docs home in a locale, or none in English, where the bar's Docs link already leads. */
export const docsHome = (lang: Language): string | undefined =>
	lang === Language.en ? undefined : inLocale("/docs/", lang);
