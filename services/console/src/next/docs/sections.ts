import { Language, reference } from "../../i18n/ui";
import Collection from "../../util/collection";
import {
	agents,
	apiOrganizations,
	apiProjects,
	apiRun,
	apiServer,
	apiUsers,
	concepts,
	getStarted,
	guides,
} from "./labels";

/** A docs section: one tab in the row under the bar, and the sidebar it opens. */
export type SectionId =
	| "start"
	| "guides"
	| "concepts"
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
		id: "reference",
		label: reference,
		collections: [Collection.docs_reference],
	},
	{
		id: "api",
		label: () => "API",
		collections: [
			Collection.api_run,
			Collection.api_organizations,
			Collection.api_projects,
			Collection.api_users,
			Collection.api_server,
		],
	},
	{
		id: "agents",
		label: agents,
		collections: [Collection.docs_agents],
	},
];

/** A Bencher Self-Hosted build serves the API reference alone. */
export const servedSections = (isBencherCloud: boolean) =>
	isBencherCloud
		? SECTIONS
		: SECTIONS.filter((section) => section.id === "api");

/** The section a collection's pages belong to. */
export const sectionOf = (collection: Collection): SectionId | undefined =>
	SECTIONS.find((section) => section.collections.includes(collection))?.id;

/** The labels of the API's groups in the sidebar, in the reader's locale. */
export const API_GROUPS: Readonly<
	Partial<Record<Collection, (lang: Language) => string>>
> = {
	[Collection.api_run]: apiRun,
	[Collection.api_organizations]: apiOrganizations,
	[Collection.api_projects]: apiProjects,
	[Collection.api_users]: apiUsers,
	[Collection.api_server]: apiServer,
};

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
