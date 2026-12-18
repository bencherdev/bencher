import { otherLanguages } from "../../../i18n/ui";
import { groupSlug, harnessSlug, orderedHarnesses } from "./harnesses";

/** A page for each harness, in English alone or in each other locale. */
export const harnessPaths = (english: boolean) => {
	const pages = orderedHarnesses().map((harness) => ({
		params: {
			group: groupSlug(harness.family),
			harness: harnessSlug(harness),
		},
		props: { harness },
	}));
	return english
		? pages
		: otherLanguages.flatMap((lang) =>
				pages.map(({ params, props }) => ({
					params: { lang, ...params },
					props,
				})),
			);
};
