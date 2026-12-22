import { expect, test } from "vitest";
import { nodeOf, pathOf } from "./path";
import { flameOf, nodeAt } from "./testing";

const flame = flameOf({ "main;f;f": 3, "main;g;f": 2, "libc.so!main;f": 1 });

test("names every node by a path of its own", () => {
	const paths = Array.from(flame.parent, (_, node) => pathOf(flame, node));
	expect(new Set(paths).size).toBe(flame.parent.length);
	expect(paths.map((path) => nodeOf(flame, path))).toEqual(
		paths.map((_, node) => node),
	);
	expect(Math.max(...paths.map((path) => path.length))).toBeLessThanOrEqual(11);
});

// So a link to a frame outlives the base, and one more run.
test("names a node the same in another graph that holds it", () => {
	const other = flameOf({ "main;g;f": 9, "main;h": 90 }, { "main;f": 1 });
	expect(pathOf(other, nodeAt(other, "main;g;f"))).toBe(
		pathOf(flame, nodeAt(flame, "main;g;f")),
	);
});

test("finds no node for a path the graph does not hold", () => {
	expect(nodeOf(flame, "nowhere")).toBeUndefined();
});
