import { describe, expect, test } from "vitest";
import { pointsSearch, readPoints } from "./points";

describe("the changepoint page's Points", () => {
	// Kills a page that opens in Reports, and a choice the URL does not keep.
	test("opens in Median, and only Reports rides in the URL", () => {
		expect(readPoints("")).toBe("median");
		expect(readPoints("?points=median")).toBe("median");
		expect(readPoints("?points=reports")).toBe("reports");
		expect(readPoints("?points=bogus")).toBe("median");
		expect(pointsSearch("median")).toBe("");
		expect(pointsSearch("reports")).toBe("?points=reports");
	});
});
