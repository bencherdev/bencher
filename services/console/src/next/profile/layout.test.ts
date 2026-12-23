import { describe, expect, test } from "vitest";
import { boxOf, holdsChange, layoutOf, nodeUnder } from "./layout";
import type { View } from "./changes";
import { type Flame, textOf } from "./flame";
import { flameOf, nodeAt, PERIOD } from "./testing";

const flame = flameOf({ "main;a": 60, "main;b;c": 30, other: 10 });
const at = (path: string) => nodeAt(flame, path);

const boxes = (...args: Parameters<typeof layoutOf>) =>
	layoutOf(...args).map(({ nodes, lefts, widths }) =>
		nodes.map((node, index) => [
			node,
			Math.round((lefts[index] ?? 0) * 100) / 100,
			Math.round((widths[index] ?? 0) * 100) / 100,
		]),
	);

describe("a graph", () => {
	test("is as wide as its page, each child under its caller", () => {
		expect(boxes(flame, "time", 0, 1000)).toEqual([
			[[0, 0, 1000]],
			[
				[at("main"), 0, 900],
				[at("other"), 900, 100],
			],
			[
				[at("main;a"), 0, 600],
				[at("main;b"), 600, 300],
			],
			[[at("main;b;c"), 600, 300]],
		]);
	});

	test("zoomed, has the frame and its callers as wide as the page, and nothing beside them", () => {
		expect(boxes(flame, "time", at("main;b"), 1000)).toEqual([
			[[0, 0, 1000]],
			[[at("main"), 0, 1000]],
			[[at("main;b"), 0, 1000]],
			[[at("main;b;c"), 0, 1000]],
		]);
	});

	test("draws frames too narrow to see as one, with nothing under them", () => {
		const tail = Object.fromEntries(
			Array.from({ length: 100 }, (_, row) => [`main;t${row};under`, 1]),
		);
		const wide = flameOf({ "main;a": 900, ...tail });
		expect(boxes(wide, "time", 0, 100)).toEqual([
			[[0, 0, 100]],
			[[1, 0, 100]],
			[
				[2, 0, 90],
				[3, 90, 10],
			],
		]);
		const [, many] = layoutOf(wide, "time", 0, 100)[2]?.many ?? [];
		expect(many).toEqual({
			frames: 100,
			end: wide.parent.length,
			own: { time: 100 * PERIOD, squares: 100 * PERIOD ** 2 },
			base: undefined,
			moved: 0,
		});
	});
});

describe("a box of many holds a change", () => {
	const marked = (flame: Flame, view: View) => {
		const [, , row] = layoutOf(flame, view, 0, 40);
		return row?.many.map((many) => many && holdsChange(many));
	};

	test.each(["a", "b", "c"])("whichever of its frames has it: %s", (name) => {
		const small = { "main;a": 60, "main;b": 60, "main;c": 60 };
		const both = flameOf(
			{ "main;same": 90_000, ...small, [`main;${name}`]: 90 },
			{ "main;same": 90_000, ...small, [`main;${name}`]: 30 },
		);
		expect(marked(both, "time")).toEqual([undefined, true]);
	});

	// Alone in a program that takes twice as long, it takes as long as it did.
	test("in the view that shows it", () => {
		const both = flameOf(
			{ "main;twice": 100_000, "main;as_was": 2_000 },
			{ "main;twice": 50_000, "main;as_was": 2_000 },
		);
		expect(marked(both, "time")).toEqual([undefined, false]);
		expect(marked(both, "share")).toEqual([undefined, true]);
	});
});

// So every frame with a box of its own has a gap beside it.
test("a frame is a box of its own from 2 pixels up", () => {
	const three = flameOf({ a: 96, b: 2, c: 1.9 });
	const [, row] = layoutOf(three, "time", 0, 99.9);
	expect(row?.many.map((many) => many?.frames)).toEqual([
		undefined,
		undefined,
		1,
	]);
});

describe("a comparison", () => {
	const both = flameOf({ kept: 30, added: 30 }, { kept: 30, removed: 10 });
	const widths = (view: "time" | "share") =>
		Object.fromEntries(
			(boxes(both, view, 0, 100)[1] ?? []).map(([node = 0, , width]) => [
				textOf(both, node, "name"),
				width,
			]),
		);

	test("has a frame as wide as both sides added, so a removed one is seen", () => {
		expect(widths("time")).toEqual({ kept: 60, added: 30, removed: 10 });
	});

	test("by share, divides each side by its own total first", () => {
		expect(widths("share")).toEqual({ kept: 62.5, added: 25, removed: 12.5 });
	});
});

describe("a point of the graph", () => {
	const under = (graph: Flame, width: number, depth: number, x: number) => {
		const row = layoutOf(graph, "time", 0, width)[depth];
		return row && nodeUnder(graph, "time", row, x);
	};

	test("is in the frame drawn there", () => {
		expect(under(flame, 1000, 1, 0)).toBe(at("main"));
		expect(under(flame, 1000, 1, 899)).toBe(at("main"));
		expect(under(flame, 1000, 1, 901)).toBe(at("other"));
	});

	test("past the last frame is in none", () => {
		expect(under(flame, 1000, 2, 950)).toBeUndefined();
	});

	test("is in its own frame where many are drawn as one", () => {
		const names = Array.from({ length: 100 }, (_, row) => `t${100 + row}`);
		const many = flameOf(
			Object.fromEntries([["a", 900], ...names.map((name) => [name, 1])]),
		);
		expect(under(many, 100, 1, 90.05)).toBe(nodeAt(many, "t100"));
		expect(under(many, 100, 1, 94.25)).toBe(nodeAt(many, "t142"));
		expect(under(many, 100, 1, 99.99)).toBe(nodeAt(many, "t199"));
	});
});

describe("the box of a frame", () => {
	test("is where the layout draws it", () => {
		expect(boxOf(flame, "time", 0, 1000, at("main;b"))).toEqual({
			left: 600,
			width: 300,
		});
		expect(boxOf(flame, "time", at("main;b"), 1000, at("main"))).toEqual({
			left: 0,
			width: 1000,
		});
	});

	test("is none beside the zoom", () => {
		expect(boxOf(flame, "time", at("main;b"), 1000, at("main;a"))).toBe(
			undefined,
		);
	});
});
