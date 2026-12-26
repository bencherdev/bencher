import { describe, expect, test } from "vitest";
import { MAX_POINTS, type Point } from "./document";
import { thinned } from "./points";

const line = (length: number, value: (index: number) => number): Point[] =>
	Array.from({ length }, (_, index) => [index * 60, value(index)]);

describe("thinned", () => {
	// Kills a rule that thins a line which already fits.
	test("keeps every point of a line that fits", () => {
		const points = line(MAX_POINTS, (index) => index % 7);
		expect(thinned(points)).toEqual(points);
	});

	// Kills a rule that steps over a spike or a dip 1 run wide, that cuts the
	// line's start or end, that keeps too many points, or that moves one.
	test.each([
		[91, 45, 46],
		[1_927, 1_000, 1_003],
		[1_927, 1_925, 1],
	])(
		"of %i points, keeps a spike at %i and a dip at %i",
		(length, spike, dip) => {
			const points = line(length, (index) =>
				index === spike ? 900 : index === dip ? 1 : 100 + (index % 5),
			);
			const kept = thinned(points);
			expect(kept.length).toBeLessThanOrEqual(MAX_POINTS);
			expect(kept.length).toBeGreaterThan(MAX_POINTS - 5);
			expect(kept).toContainEqual(points[spike]);
			expect(kept).toContainEqual(points[dip]);
			expect(kept[0]).toEqual(points[0]);
			expect(kept.at(-1)).toEqual(points.at(-1));
			expect(points.filter((point) => kept.includes(point))).toEqual(kept);
		},
	);
});
