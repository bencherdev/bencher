import { otherLanguages } from "../../i18n/ui";
import { getEnPaths, getLangPaths } from "../../i18n/utils";
import type Collection from "../../util/collection";
import { SECTIONS, type SectionId } from "./sections";

/** The sections whose pages are written by hand: one MDX file a page, in each locale. */
export const WRITTEN: readonly SectionId[] = [
	"start",
	"guides",
	"concepts",
	"reference",
	"agents",
];

/** The collections of a section, in its sidebar's order. */
const collectionsOf = (id: SectionId): readonly Collection[] =>
	SECTIONS.find((section) => section.id === id)?.collections ?? [];

/** Every written page, in English or in the other locales, with its section. */
export const writtenPaths = async (english: boolean) =>
	(
		await Promise.all(
			WRITTEN.flatMap((section) =>
				collectionsOf(section).map(async (collection) =>
					(english
						? await getEnPaths(collection)
						: await getLangPaths(collection)
					).map(({ params, props }) => ({
						params: english
							? { section, slug: params.slug }
							: { lang: params.lang, section, slug: params.slug },
						props: { page: props, collection },
					})),
				),
			),
		)
	).flat();

/** Each written section's own page, which maps its pages: in English, or in the other locales. */
export const sectionPaths = (english: boolean) =>
	english
		? WRITTEN.map((section) => ({ params: { section } }))
		: otherLanguages.flatMap((lang) =>
				WRITTEN.map((section) => ({ params: { lang, section } })),
			);
