import { expect, test } from "vitest";
import { type Arrow, moveFrom } from "./moves";
import { flameOf, nodeAt } from "./testing";

const flame = flameOf({ "main;a": 60, "main;b;c": 30, "main;d": 5, other: 10 });
const at = (path: string) => nodeAt(flame, path);

test.each<[string, Arrow, string, string]>([
	["up to the caller", "ArrowUp", "main;b;c", "main;b"],
	["up no further than the whole", "ArrowUp", "", ""],
	["down to the widest child", "ArrowDown", "main", "main;a"],
	["down nowhere from a leaf", "ArrowDown", "main;a", "main;a"],
	["right to the next sibling", "ArrowRight", "main;a", "main;b"],
	["right nowhere from the last", "ArrowRight", "main;d", "main;d"],
	["left to the sibling before", "ArrowLeft", "main;d", "main;b"],
	["left nowhere from the first", "ArrowLeft", "main;a", "main;a"],
])("moves %s", (_, arrow, from, to) => {
	expect(moveFrom(flame, at(from), arrow, 0)).toBe(at(to));
});

test("stays among what the zoom draws", () => {
	const zoom = at("main;b");
	expect(moveFrom(flame, zoom, "ArrowLeft", zoom)).toBe(zoom);
	expect(moveFrom(flame, at("main"), "ArrowRight", zoom)).toBe(at("main"));
	expect(moveFrom(flame, at("main"), "ArrowDown", zoom)).toBe(zoom);
	expect(moveFrom(flame, zoom, "ArrowDown", zoom)).toBe(at("main;b;c"));
});
