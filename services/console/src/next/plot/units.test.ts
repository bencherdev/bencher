import { describe, expect, test } from "vitest";
import vectors from "../../../../../lib/bencher_valid/src/scale.json";
import { defaultScale, stepAt, stepsOf } from "./units";

// bencher_valid runs the same vectors, so a comment and the console take the same step.
describe("the vectors bencher_valid shares", () => {
	// Kills a default step whose factor or units drift, and a default guessed for units near one that has it.
	test.each(vectors.defaults)(
		"$units has its default scale",
		({ units, scale }) => {
			expect(defaultScale(units)).toEqual(scale);
		},
	);

	// Kills a step taken before 1 of it or after, one past the last, and a 0 in the smallest step.
	test.each(vectors.steps)(
		"$name take the step of each size",
		({ units, scale, sizes }) => {
			const steps = stepsOf({ units, scale });
			expect(
				sizes.map(({ size }) => ({
					size,
					factor: steps[stepAt(steps, size)]?.factor,
				})),
			).toEqual(sizes);
		},
	);
});
