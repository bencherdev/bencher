import * as hegel from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import { expect, test } from "vitest";
import { yRange, yScale, yTicks } from "./scale";

const fractions = gs.floats({ minValue: 0, maxValue: 1 });
const powers = (minValue: number, maxValue: number) =>
	gs.integers({ minValue, maxValue }).map((exponent) => 10 ** exponent);
// Within what a double holds, so the distance between the ends is finite too.
const doubles = gs.floats({ minValue: -1e300, maxValue: 1e300 });

/** The least and the greatest value of a plot: as benchmarks measure them, or any 2 numbers. */
const extents = gs.oneOf<[number, number]>(
	gs.composite((tc) => {
		const magnitude = tc.draw(powers(-6, 9));
		const min = tc.draw(fractions) * magnitude;
		return [min, min + tc.draw(fractions) * magnitude * tc.draw(powers(0, 3))];
	}),
	gs
		.tuples(doubles, doubles)
		.map((pair) => [Math.min(...pair), Math.max(...pair)]),
);

// Kills ticks that fall outside the axis, as nice values past either end would.
test("property_every_tick_is_inside_the_range", () =>
	new hegel.Hegel((tc) => {
		const [min, max] = tc.draw(extents, "extent");
		for (const mode of ["auto", "linear", "log"] as const) {
			const scale = yScale(mode, min, max);
			const [lo, hi] = yRange(scale, min, max);
			// A linear tick may pass the top by a millionth of a step, and a step is less than the range.
			const slack = (hi - lo) * 1e-6;
			for (const count of [3, 4, 5]) {
				expect(
					yTicks(scale, lo, hi, count).ticks.filter(
						(tick) => !(tick >= lo - slack && tick <= hi + slack),
					),
					`${mode}, ${count} ticks from ${lo} to ${hi}`,
				).toEqual([]);
			}
		}
	})
		.example([0, 0])
		.example([1, 10])
		.example([1, 1_000])
		// 2 is just below the log axis, and the nice value nearest its first tick.
		.example([3.07, 40])
		// The top is just under a round number, which is still a tick.
		.example([0, 0.06779660951208577])
		.example([0.8466796875, 847.5864745727414])
		.example([1e-300, 1e300])
		.runSync());
