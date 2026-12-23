import { type Language, architecture, schema } from "../../i18n/ui";
import { getLangCollection, langPath } from "../../i18n/utils";
import type Collection from "../../util/collection";
import { collectionPath, fmtPageId } from "../../util/collection";
import {
	groupHref as harnessGroupHref,
	harnessGroups,
	harnessHref,
	harnessesHref,
} from "./harnesses/harnesses";
import { benchmarkHarnesses, cliLabel, errorsLabel, registry } from "./labels";
import {
	REGISTRY,
	apiGroups,
	groupHref,
	openapiOperation,
	operationAnchor,
} from "./reference/api";
import { groupTitle } from "./reference/apiPages";
import { cliIndexHref, commandHref, topCommands } from "./reference/cli";
import { errorHref, errorKinds, errorsHref } from "./reference/errors";
import { translate } from "./reference/source";
import { type Section, type SectionId, SECTIONS } from "./sections";

export interface NavLink {
	href: string;
	label: string;
	/** An API operation's HTTP method, drawn as its badge. */
	method?: string | undefined;
	/** The pages that have no link of their own, which this one stands for. */
	holds?: readonly string[] | undefined;
}

/** A run of the sidebar's links, under a label when the section has groups. */
export interface NavGroup {
	label?: string | undefined;
	/** The group's own page, which its label links to. */
	href?: string | undefined;
	/** Folds in place, open while the page on screen is in it. */
	fold?: boolean | undefined;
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

/** The written pages of a section, in the reader's locale, in their order. */
const writtenLinks = async (section: Section, lang: Language) =>
	(
		await Promise.all(
			section.collections.map(async (collection) => {
				const pages = (
					(await getLangCollection(collection)) as Record<string, Page[]>
				)[lang];
				return (pages ?? []).map(pageLink(lang, "docs", collection));
			}),
		)
	).flat();

/** The API's groups, each with its operations, from list to delete, and the registry. */
const apiSidebar = async (lang: Language): Promise<NavGroup[]> => {
	const t = translate(lang, "api");
	const groups = await Promise.all(
		apiGroups().map(async (group) => ({
			label: await groupTitle(group.tag, lang),
			href: groupHref(group.tag, lang),
			fold: true,
			links: group.operations.map((operation) => {
				const summary = openapiOperation(operation)?.summary;
				return {
					href: `${groupHref(group.tag, lang)}#${operationAnchor(operation)}`,
					label:
						typeof summary === "string" ? t(summary) : operation.operation_id,
					method: operation.method,
				};
			}),
		})),
	);
	return [
		...groups,
		{ links: [{ href: groupHref(REGISTRY, lang), label: registry(lang) }] },
	];
};

/** The harnesses: their index, then each group, folded, the current one open. */
const harnessSidebar = (lang: Language): NavGroup[] => {
	const t = translate(lang, "harnesses");
	return [
		{
			links: [{ href: harnessesHref(lang), label: benchmarkHarnesses(lang) }],
		},
		...harnessGroups().map((group) => ({
			label: t(group.name),
			href: harnessGroupHref(group.family, lang),
			fold: true,
			links: group.harnesses.map((harness) => ({
				href: harnessHref(harness, lang),
				label: harness.name,
			})),
		})),
	];
};

/** The reference: the CLI's commands and the error codes, each folded, then the written pages. */
const referenceSidebar = async (
	section: Section,
	lang: Language,
): Promise<NavGroup[]> => [
	{
		label: cliLabel(lang),
		href: cliIndexHref(lang),
		fold: true,
		links: topCommands().map((command) => ({
			href: commandHref(command, lang),
			label: command.path.join(" "),
		})),
	},
	{
		label: errorsLabel(lang),
		href: errorsHref(lang),
		fold: true,
		links: errorKinds().map((kind) => ({
			href: `${errorsHref(lang)}#${kind.id}`,
			label: kind.label(lang),
			holds: kind.codes.map(({ code }) => errorHref(code, lang)),
		})),
	},
	{
		links: [
			...(await writtenLinks(section, lang)),
			{
				href: `/${langPath(lang)}docs/reference/architecture/`,
				label: architecture(lang),
			},
			{
				href: `/${langPath(lang)}docs/reference/schema/`,
				label: schema(lang),
			},
		],
	},
];

/** The sidebar of one section in the reader's locale, as the build reads it. */
export const sidebarOf = async (
	id: SectionId,
	lang: Language,
): Promise<NavGroup[]> => {
	const section = SECTIONS.find((section) => section.id === id) as Section;
	switch (id) {
		case "api":
			return apiSidebar(lang);
		case "reference":
			return referenceSidebar(section, lang);
		case "harnesses":
			return harnessSidebar(lang);
		default:
			return [{ links: await writtenLinks(section, lang) }];
	}
};

/** Where a section's tab leads: the API's contents, or a section's first page. */
export const tabHref = (
	id: SectionId,
	lang: Language,
	groups: readonly NavGroup[],
) =>
	id === "api"
		? `/${langPath(lang)}docs/api/`
		: (groups[0]?.href ??
			groups[0]?.links[0]?.href ??
			`/${langPath(lang)}docs/`);

const withSlash = (path: string) => (path.endsWith("/") ? path : `${path}/`);

/** The link of the page on screen, or the one that stands for it, or of its nearest page above. */
export const currentLink = (
	groups: readonly NavGroup[],
	path: string,
): NavLink | undefined => {
	const here = withSlash(path);
	const links = groups.flatMap((group) => [
		...(group.href && group.label
			? [{ href: group.href, label: group.label }]
			: []),
		...group.links,
	]);
	return (
		links.find((link) => link.href === here) ??
		links.find((link) => link.holds?.includes(here)) ??
		links
			.filter((link) => !link.href.includes("#") && here.startsWith(link.href))
			.sort((a, b) => b.href.length - a.href.length)[0]
	);
};

/** Whether a folded group holds the page on screen, so it opens. */
export const holdsPage = (group: NavGroup, path: string) => {
	const here = withSlash(path);
	return (
		group.href !== undefined &&
		((!group.href.includes("#") && here.startsWith(group.href)) ||
			group.links.some((link) => link.href.split("#")[0] === here))
	);
};
