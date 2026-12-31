import { describe, expect, test } from "vitest";
import type { Point } from "./document";
import { drawnLines, HEIGHT, WIDTH } from "./plot";

const DAY = 86_400;

/** 1 point a day of the values, with none on the days with no value. */
const daily = (...values: (number | undefined)[]): Point[] =>
	values.flatMap((value, day): Point[] =>
		value === undefined ? [] : [[day * DAY, value]],
	);

const draw = (...lines: Point[][]) =>
	drawnLines(lines.map((points, index) => ({ slot: index + 1, points })));

/** Where each point of a path draws, and whether the pen was down on the way to it. */
const places = (path: string) => {
	let [x, y] = [0, 0];
	return [...path.matchAll(/([Ml])(-?\d+) (-?\d+)/g)].map(([, step, a, b]) => {
		const [across, down] = [Number(a), Number(b)];
		[x, y] = step === "M" ? [across, down] : [x + across, y + down];
		return { x, y, drawn: step === "l" };
	});
};

const NONE = undefined;

describe("drawnLines", () => {
	// Kills a line drawn on a scale of its own, upside down, or past the plot's edges.
	test("draws every line on 1 scale, from edge to edge", () => {
		const [high, low] = draw(daily(10, 30, 20), daily(10, 12, 11));
		const above = places(high?.line ?? "");
		const below = places(low?.line ?? "");
		expect(above[0]).toEqual(below[0]);
		expect(above.map(({ x }) => x)).toEqual(below.map(({ x }) => x));
		const [start, peak, end] = above.map(({ y }) => y) as [
			number,
			number,
			number,
		];
		expect(peak).toBeLessThan(end);
		expect(end).toBeLessThan(start);
		expect(below[1]?.y).toBeGreaterThan(end);
		for (const { x, y } of [...above, ...below]) {
			expect(x).toBeGreaterThanOrEqual(0);
			expect(x).toBeLessThanOrEqual(WIDTH);
			expect(y).toBeGreaterThanOrEqual(0);
			expect(y).toBeLessThanOrEqual(HEIGHT);
		}
	});

	// Kills a scale that stays linear past a tenfold spread, where the public
	// plot's flattens: the small line would draw along the bottom.
	test("draws a wide spread on the console's automatic scale", () => {
		const [, small] = draw(daily(1_000, 1_000), daily(10, 40));
		const [from, to] = places(small?.line ?? "");
		expect((from?.y ?? 0) - (to?.y ?? 0)).toBeGreaterThan(HEIGHT * 0.05);
	});

	// Kills a solid line across weeks with no runs, a dotted one across a
	// project's usual wait, and a run alone between 2 such times that draws nothing.
	test("dots a long time with no runs", () => {
		const quiet = Array<undefined>(20).fill(NONE);
		const [line] = draw(
			daily(1, 2, NONE, 3, 2, ...quiet, 5, ...quiet, 2, 3, 4, 3, 2, 3),
		);
		expect(places(line?.line ?? "").map(({ drawn }) => drawn)).toEqual([
			false,
			true,
			true,
			true,
			false,
			false,
			true,
			true,
			true,
			true,
			true,
		]);
		expect(line?.line.match(/h0/g)).toHaveLength(1);
		expect(line?.gap.match(/M\d+ \d+L\d+ \d+/g)).toHaveLength(2);
	});

	// Kills a scale or a time that divides by nothing.
	test("draws 1 run, and a line that never moves", () => {
		for (const [line] of [draw(daily(5)), draw(daily(5, 5, 5))]) {
			expect(line?.line).toMatch(/^M\d+ \d+(h0|(l\d+ 0)+)$/);
		}
	});
});
