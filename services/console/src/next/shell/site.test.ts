import { expect, test } from "vitest";
import { isSite, siteOf } from "./site";

// Kills a Docs link that is not current on a docs page in some locale, or a
// site link current on a page outside its section, such as a learn post.
test.each([
	["/docs/", "docs"],
	["/docs", "docs"],
	["/docs/explanation/thresholds/", "docs"],
	["/de/docs/how-to/claim/", "docs"],
	["/zh/docs/", "docs"],
	["/explore/", "explore"],
	["/explore", "explore"],
	["/pricing/", "pricing"],
	["/", undefined],
	["/learn/benchmarking/rust/criterion/", undefined],
	["/ja/learn/", undefined],
	["/legal/privacy/", undefined],
	["/docsify/", undefined],
	["/pricing-old/", undefined],
	["/download/", undefined],
])("%s is under %s", (path, site) => {
	expect(siteOf(path)).toBe(site);
});

// Kills a page attribute read as a site link it does not name.
test.each([
	["docs", true],
	["explore", true],
	["pricing", true],
	["learn", false],
	["", false],
	[undefined, false],
])("%s is a site link: %s", (value, is) => {
	expect(isSite(value)).toBe(is);
});
