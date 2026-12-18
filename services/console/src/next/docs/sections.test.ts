import { describe, expect, test } from "vitest";
import { Language } from "../../i18n/ui";
import Collection from "../../util/collection";
import {
	docsHome,
	inLocale,
	localeOf,
	sectionOf,
	servedSections,
} from "./sections";

describe("the sections", () => {
	// Kills a tab row that drops one of today's sections, or reorders them.
	test("are today's sections, in order", () => {
		expect(servedSections(true).map((section) => section.id)).toEqual([
			"tutorial",
			"how-to",
			"explanation",
			"reference",
			"api",
		]);
	});

	// Kills a self-hosted tab row that offers pages it redirects away from.
	test("on Bencher Self-Hosted are the API alone", () => {
		expect(servedSections(false).map((section) => section.id)).toEqual(["api"]);
	});

	// Kills an API page that marks no tab current.
	test("place each collection under its tab", () => {
		expect(sectionOf(Collection.docs_how_to)).toBe("how-to");
		expect(sectionOf(Collection.api_projects)).toBe("api");
		expect(sectionOf(Collection.engineering)).toBeUndefined();
	});
});

describe("locales", () => {
	// Kills a path in another locale read as English, or a locale switch that stacks prefixes.
	test("read and switch a docs path's locale", () => {
		expect(localeOf("/docs/explanation/branches/")).toBe(Language.en);
		expect(localeOf("/ja/docs/explanation/branches/")).toBe(Language.ja);
		expect(inLocale("/docs/explanation/branches/", Language.de)).toBe(
			"/de/docs/explanation/branches/",
		);
		expect(inLocale("/ja/docs/explanation/branches/", Language.ko)).toBe(
			"/ko/docs/explanation/branches/",
		);
		expect(inLocale("/ja/docs/explanation/branches/", Language.en)).toBe(
			"/docs/explanation/branches/",
		);
	});

	// Kills a Docs link that leaves a translated page for English, and one that
	// gives a page in no other locale a locale of its own.
	test("name the docs home of a page's locale", () => {
		expect(docsHome(localeOf("/de/learn/"))).toBe("/de/docs/");
		expect(docsHome(localeOf("/zh/docs/how-to/claim/"))).toBe("/zh/docs/");
		expect(docsHome(localeOf("/docs/how-to/claim/"))).toBeUndefined();
		expect(docsHome(localeOf("/pricing/"))).toBeUndefined();
	});
});
