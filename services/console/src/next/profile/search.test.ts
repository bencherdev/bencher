import { expect, test } from "vitest";
import { searchFor, widestMatch } from "./search";
import { flameOf, nodeAt, PERIOD } from "./testing";

const flame = flameOf(
	{ "main;Parse;read": 5, "main;Parse;parse_int": 3, "main;draw": 2 },
	{ "main;Parse": 4 },
);

test("finds names in any case, and counts nested matches' time once", () => {
	const found = searchFor(flame, "parse");
	expect(found?.nodes).toBe(2);
	expect(found?.tops).toHaveLength(1);
	expect(flame.own.time[found?.tops[0] ?? 0]).toBe(8 * PERIOD);
});

test("reads what is typed as text, not as a pattern", () => {
	expect(searchFor(flame, ".*")?.nodes).toBe(0);
});

test("is off while nothing is typed", () => {
	expect(searchFor(flame, "  ")).toBeUndefined();
});

test.each([
	["the widest of all", "", "b;hit"],
	["the widest inside the zoom, where it holds one", "a", "a;hit"],
	["one inside the zoom, though a match calls it", "a;hit;c", "a;hit;c;hit"],
	["the caller that a zoom with none inside draws", "a;hit;d", "a;hit"],
	["the widest of all, where the zoom draws none", "e", "b;hit"],
])("goes to %s", (_, zoom, match) => {
	const hits = flameOf({
		"a;hit;c;hit": 10,
		"a;hit;d": 2,
		"b;hit": 30,
		e: 5,
	});
	const found = searchFor(hits, "hit");
	expect(found && widestMatch(hits, "time", found, nodeAt(hits, zoom))).toBe(
		nodeAt(hits, match),
	);
});

test("goes nowhere when it found nothing", () => {
	const found = searchFor(flame, "zzz");
	expect(found && widestMatch(flame, "time", found, 0)).toBeUndefined();
});
