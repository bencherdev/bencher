import { describe, expect, test } from "vitest";
import type { MeasureBetter } from "../../types/bencher";
import { factsOf } from "./facts";
import { changepointOf } from "./testing";

describe("factsOf", () => {
	// Kills a changepoint whose change takes its tone from the guarded side alone, which calls
	// a rise worse on a measure where higher is better.
	test("tones the change by the direction its measure says is better", () => {
		const changepoint = changepointOf(1);
		expect(factsOf(changepoint).change).toEqual({
			text: "+10.0%",
			arrow: "↑",
			tone: "worse",
		});
		changepoint.threshold.measure.better = "higher" as MeasureBetter;
		expect(factsOf(changepoint).change).toEqual({
			text: "+10.0%",
			arrow: "↑",
			tone: "better",
		});
	});
});
