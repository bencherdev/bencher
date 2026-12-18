import { describe, expect, test } from "vitest";
import { currentHeading } from "./reading";

describe("currentHeading", () => {
	// Kills a table of contents that marks a heading the reader has not reached,
	// or none once the reader is past the first.
	test("is the last heading above the top third of the screen", () => {
		expect(currentHeading([400, 900], 900)).toBeUndefined();
		expect(currentHeading([200, 900], 900)).toBe(0);
		expect(currentHeading([-800, -100, 250, 2000], 900)).toBe(2);
		expect(currentHeading([-800, 1200, 250, 2000], 900)).toBe(2);
	});
});
