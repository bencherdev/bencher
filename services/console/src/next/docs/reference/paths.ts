import { otherLanguages } from "../../../i18n/ui";
import { REGISTRY, apiGroups } from "./api";
import { commandSlug, commands } from "./cli";
import { errorCodes } from "./errors";

/** Each page's params, in English alone or in each other locale. */
const inLocales = <T extends Record<string, string>, P>(
	english: boolean,
	pages: readonly { params: T; props: P }[],
) =>
	english
		? pages
		: otherLanguages.flatMap((lang) =>
				pages.map(({ params, props }) => ({
					params: { lang, ...params },
					props,
				})),
			);

/** A page for each command below `bencher`, at its path of words. */
export const commandPaths = (english: boolean) =>
	inLocales(
		english,
		commands().map((command) => ({
			params: { command: commandSlug(command) },
			props: { command },
		})),
	);

/** A page for each group of the API, and the registry's. */
export const groupPaths = (english: boolean) =>
	inLocales(english, [
		...apiGroups().map((group) => ({
			params: { group: group.tag },
			props: { group },
		})),
		{ params: { group: REGISTRY }, props: { group: undefined } },
	]);

/** A page for each error code. */
export const errorPaths = (english: boolean) =>
	inLocales(
		english,
		errorCodes().map((entry) => ({
			params: { code: entry.code },
			props: { entry },
		})),
	);
