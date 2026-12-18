import { type Language, architecture, schema } from "../../i18n/ui";
import {
	getEnOnlyCollection,
	getLangCollection,
	langPath,
} from "../../i18n/utils";
import type Collection from "../../util/collection";
import { collectionPath, fmtPageId } from "../../util/collection";
import { API_GROUPS, type Section, type SectionId, SECTIONS } from "./sections";

export interface NavLink {
	href: string;
	label: string;
}

/** A run of the sidebar's links, under a label when the section has groups. */
export interface NavGroup {
	label?: string | undefined;
	links: NavLink[];
}

interface Page {
	id: string;
	data: { title: string };
}

const pageLink =
	(lang: Language, prefix: string, collection: Collection) =>
	(page: Page): NavLink => ({
		href: `/${langPath(lang)}${prefix}/${collectionPath(collection)}/${fmtPageId(page.id)}/`,
		label: page.data.title,
	});

/** The sidebar of one section in the reader's locale, as the build reads it. */
export const sidebarOf = async (
	id: SectionId,
	lang: Language,
): Promise<NavGroup[]> => {
	const section = SECTIONS.find((section) => section.id === id) as Section;
	if (id === "api") {
		return Promise.all(
			section.collections.map(async (collection) => ({
				label: API_GROUPS[collection]?.(lang),
				links: ((await getEnOnlyCollection(collection)) as Page[]).map(
					pageLink(lang, "docs/api", collection),
				),
			})),
		);
	}
	const links = await Promise.all(
		section.collections.map(async (collection) => {
			const pages = (
				(await getLangCollection(collection)) as Record<string, Page[]>
			)[lang];
			return (pages ?? []).map(pageLink(lang, "docs", collection));
		}),
	);
	const reference =
		id === "reference"
			? [
					{
						href: `/${langPath(lang)}docs/reference/architecture/`,
						label: architecture(lang),
					},
					{
						href: `/${langPath(lang)}docs/reference/schema/`,
						label: schema(lang),
					},
				]
			: [];
	return [{ links: [...links.flat(), ...reference] }];
};

/** Where a section's tab leads: the API's contents, or a section's first page. */
export const tabHref = (
	id: SectionId,
	lang: Language,
	groups: readonly NavGroup[],
) =>
	id === "api"
		? `/${langPath(lang)}docs/api/`
		: (groups[0]?.links[0]?.href ?? `/${langPath(lang)}docs/`);

/** The link of the page on screen, when the sidebar lists it. */
export const currentLink = (
	groups: readonly NavGroup[],
	path: string,
): NavLink | undefined => {
	const here = path.endsWith("/") ? path : `${path}/`;
	return groups
		.flatMap((group) => group.links)
		.find((link) => link.href === here);
};
