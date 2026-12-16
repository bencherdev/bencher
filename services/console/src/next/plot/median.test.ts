import { describe, expect, test } from "vitest";
import { medianView, versionPoints } from "./median";
import { DAY, START, testData, testLine } from "./testing";
import type { PlotData } from "./types";

/** Reports at one a day, each on the version given, with the line's value at each. */
const onVersions = (
	versions: readonly number[],
	y: readonly (number | null)[],
): PlotData => ({
	x: versions.map((_, index) => START + index * DAY),
	report: versions.map((_, index) => index),
	reports: versions.map((version, index) => ({
		uuid: `report-${index}`,
		version,
	})),
	measures: [{ name: "Latency", units: "nanoseconds (ns)" }],
	lines: [testLine({ id: "line", y })],
});

/** The one line's points by version. */
const pointsOf = (versions: readonly number[], y: readonly (number | null)[]) =>
	versionPoints(onVersions(versions, y), y);

describe("versionPoints", () => {
	// Kills a mean, the first or last value, or the middle value before sorting.
	test("a version with an odd count of values is its middle value", () => {
		expect(pointsOf([100, 100, 100], [30, 10, 20])).toEqual([
			{ version: 100, index: 0, median: 20 },
		]);
	});

	// Kills the lower or upper middle value alone for an even count.
	test("a version with an even count of values is the mean of its two middle values", () => {
		expect(pointsOf([100, 100, 100, 100], [10, 2, 3, 1])).toEqual([
			{ version: 100, index: 0, median: 2.5 },
		]);
	});

	// Kills a version with one value that is dropped or counted twice.
	test("a version with one value is that value", () => {
		expect(pointsOf([100, 101], [7, 9])).toEqual([
			{ version: 100, index: 0, median: 7 },
			{ version: 101, index: 1, median: 9 },
		]);
	});

	// Kills a null counted as a value, and a version with no value given a point.
	test("a version skips the reports with no value, and one with none has no point", () => {
		expect(pointsOf([100, 100, 100, 101, 102], [5, null, 7, null, 4])).toEqual([
			{ version: 100, index: 0, median: 6 },
			{ version: 102, index: 4, median: 4 },
		]);
	});

	// Kills a version placed at its last or its median report, which puts the
	// versions out of order on a Date axis.
	test("a version sits at its first report, so the versions run in date order", () => {
		expect(pointsOf([101, 100, 101, 100], [null, 1, 3, 5])).toEqual([
			{ version: 100, index: 1, median: 3 },
			{ version: 101, index: 2, median: 3 },
		]);
	});
});

describe("medianView", () => {
	// Kills raw values left on the line, a median at another point, raw values
	// dropped from behind it, and the line's alerts lost.
	test("each line runs through its versions' medians, its values faint behind it", () => {
		const data: PlotData = {
			...onVersions([100, 100, 101, 101, 101], [10, 30, 1, 2, 9]),
		};
		const line = {
			...(data.lines[0] as PlotData["lines"][number]),
			alerts: [4],
			raised: [{ index: 4, uuid: "alert", status: "active" as const }],
		};
		const [viewed] = medianView({ ...data, lines: [line] }).lines;
		expect(viewed?.y).toEqual([20, null, 2, null, null]);
		expect(viewed?.faint).toEqual([10, 30, 1, 2, 9]);
		expect(viewed?.alerts).toEqual([4]);
		expect(viewed?.raised).toEqual(line.raised);
	});

	// Kills a view that changes the shared x or its reports.
	test("keeps every point of the shared x", () => {
		const data = testData([testLine({ id: "a", y: [1, 2, 3] })]);
		const viewed = medianView(data);
		expect(viewed.x).toEqual(data.x);
		expect(viewed.report).toEqual(data.report);
	});
});
