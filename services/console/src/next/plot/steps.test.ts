import { describe, expect, test } from "vitest";
import { medianView } from "./median";
import { stepFacts, stepsOf } from "./steps";
import { DAY, START, testLine } from "./testing";
import type { PlotChangepoint, PlotData } from "./types";

const step = (
	version: number,
	status: PlotChangepoint["status"] = "active",
): PlotChangepoint => ({
	uuid: `changepoint-${version}`,
	version,
	before: 100,
	after: 125,
	status,
});

// Version 100 at the first and third report, 101 at the second and fourth, 102 at none.
const DATA: PlotData = {
	x: [0, 1, 2, 3].map((index) => START + index * DAY),
	report: [0, 1, 2, 3],
	reports: [100, 101, 100, 101].map((version, index) => ({
		uuid: `report-${index}`,
		version,
	})),
	measures: [{ name: "Latency", units: "nanoseconds (ns)" }],
	lines: [
		testLine({
			id: "line",
			y: [10, 40, 20, 60],
			changepoints: [step(101), step(100, "dismissed"), step(102)],
		}),
	],
};

describe("stepsOf", () => {
	// Kills a glyph at the version's last report, at a raw value rather than the
	// median, one on a version the line has no value at, and a status lost.
	test("marks each changepoint at its version's first report and median", () => {
		expect(stepsOf(DATA, DATA.lines[0] as PlotData["lines"][number])).toEqual([
			{ index: 1, y: 50, changepoint: step(101) },
			{ index: 0, y: 15, changepoint: step(100, "dismissed") },
		]);
	});

	// Kills a median view whose glyph leaves the line it draws.
	test("in the median view a glyph sits on the line's point", () => {
		const viewed = medianView(DATA);
		const line = viewed.lines[0] as PlotData["lines"][number];
		const steps = stepsOf(viewed, line);
		expect(steps).toHaveLength(2);
		for (const { index, y } of steps) {
			expect(line.y[index]).toBe(y);
		}
	});

	// Kills a line with no changepoints, as a server without Plus sends it, that marks anything.
	test("a line with no changepoints has no glyph", () => {
		expect(
			stepsOf(DATA, testLine({ id: "plain", y: [10, 40, 20, 60] })),
		).toEqual([]);
	});
});

describe("stepFacts", () => {
	const NS = { units: "nanoseconds (ns)" };

	// Kills a version, a mean, or a status read from the wrong field, means in
	// another unit, and a change measured the wrong way round.
	test("reads out the version, the means in the measure's units, the change, and the status", () => {
		expect(stepFacts(step(101), NS)).toEqual({
			version: "v101",
			before: "100.00 ns",
			after: "125.00 ns",
			change: { text: "+25.0%", arrow: "↑", tone: "worse" },
			status: "Active",
		});
		expect(stepFacts(step(100, "dismissed"), NS).status).toBe("Dismissed");
	});

	// Kills means in the default of their units where the measure has steps of its own.
	test("reads the means in their measure's scale", () => {
		expect(
			stepFacts(step(101), {
				...NS,
				scale: [{ factor: 10, units: "shakes (sh)" }],
			}),
		).toMatchObject({ before: "10.00 sh", after: "12.50 sh" });
	});

	// Kills a fall read as better: a changepoint is recorded only on a side its model guards.
	test("a fall is a regression too", () => {
		expect(
			stepFacts({ ...step(101), before: 100, after: 80 }, NS).change,
		).toEqual({ text: "-20.0%", arrow: "↓", tone: "worse" });
	});
});
