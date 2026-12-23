import { describe, expect, test } from "vitest";
import {
	AlertStatus,
	BoundaryLimit,
	type MeasureBetter,
	ModelTest,
} from "../../types/bencher";
import { formulaKey } from "../query/formula";
import { lineKey } from "../query/line";
import { plotData } from "./data";
import { ofMeasures, throughputOf, withThroughput } from "./testing";

const uuid = (n: number) =>
	`00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;

const alert = (index: number, status: AlertStatus) => ({
	index,
	uuid: uuid(100 + index),
	limit: BoundaryLimit.Upper,
	status,
});

const PERF = ofMeasures({
	window: { start_time: 0, end_time: 3, clamped: false },
	total: 3,
	points: { x: [1000, 2000, 3000], report: [0, 1, 1] },
	reports: [
		{ uuid: uuid(20), version: 7, hash: "abc" },
		{ uuid: uuid(21), version: 8 },
	],
	branches: [{ uuid: uuid(1), name: "main", slug: "main", head: uuid(11) }],
	testbeds: [{ uuid: uuid(3), name: "linux", slug: "linux" }],
	benchmarks: [{ uuid: uuid(5), name: "blake3", slug: "blake3" }],
	variants: [
		{ uuid: uuid(30), benchmark: 0, parameters: { simd: "avx2", size: 64 } },
		{ uuid: uuid(31), benchmark: 0, parameters: { simd: "sse", size: 64 } },
	],
	measures: [
		{ uuid: uuid(7), name: "Latency", slug: "latency", units: "ns" },
		{ uuid: uuid(8), name: "Throughput", slug: "throughput", units: "B/s" },
	],
	models: [
		{
			uuid: uuid(40),
			threshold: uuid(41),
			test: ModelTest.TTest,
			upper_boundary: 0.99,
		},
		{
			uuid: uuid(42),
			threshold: uuid(43),
			test: ModelTest.Percentage,
			lower_boundary: 0.1,
			upper_boundary: 0.1,
		},
	],
	lines: [
		{
			branch: 0,
			testbed: 0,
			benchmark: 0,
			variant: 0,
			measure: 0,
			metric: "value",
			model: 0,
			series: {
				y: [1, null, 3],
				baseline: [null, 1, 1],
				upper: [null, 2, 2],
				alerts: [alert(2, AlertStatus.Active)],
			},
		},
		{
			branch: 0,
			testbed: 0,
			benchmark: 0,
			variant: 1,
			measure: 1,
			metric: "p99",
			model: 1,
			series: {
				y: [4, 5, 6],
				lower: [1, 1, 1],
				alerts: [alert(0, AlertStatus.Dismissed)],
			},
		},
		{
			branch: 0,
			testbed: 0,
			benchmark: 0,
			variant: 1,
			measure: 0,
			metric: "value",
			series: { y: [null, null, null], alerts: [] },
		},
	],
});

describe("plotData", () => {
	// Kills a plot that drops the direction a measure says is better, which leaves its readout
	// toned by the guarded side alone, and one that gives a direction to a measure without one.
	test("keeps the direction a measure says is better", () => {
		const [latency, throughput] = PERF.measures;
		if (!(latency && throughput)) {
			throw new Error("No measures");
		}
		const data = plotData({
			...PERF,
			measures: [{ ...latency, better: "lower" as MeasureBetter }, throughput],
		});
		expect(data.measures).toEqual([
			{ name: "Latency", units: "ns", scale: [], better: "lower" },
			{ name: "Throughput", units: "B/s", scale: [] },
		]);
	});

	// Kills a plot that prints in the default of its measures' units, not in their scales, or that reads no steps as none sent.
	test("keeps each measure's scale", () => {
		const [latency, throughput] = PERF.formulas;
		if (!(latency && throughput)) {
			throw new Error("No formulas");
		}
		const scale = [{ factor: 10, units: "shakes (sh)" }];
		const data = plotData({
			...PERF,
			formulas: [
				{ ...latency, scale },
				{ ...throughput, scale: [] },
			],
		});
		expect(data.measures.map((measure) => measure.scale)).toEqual([scale, []]);
	});

	// Kills a column, a report, or an axis read from the wrong place.
	test("keep the points, the reports, and each line's columns", () => {
		const data = plotData(PERF);
		expect(data.x).toEqual([1000, 2000, 3000]);
		expect(data.report).toEqual([0, 1, 1]);
		expect(data.reports).toEqual(PERF.reports);
		expect(data.measures).toEqual([
			{ name: "Latency", units: "ns", scale: [] },
			{ name: "Throughput", units: "B/s", scale: [] },
		]);
		const [first, second] = data.lines;
		expect(first).toMatchObject({
			benchmark: "blake3",
			parameters: { simd: "avx2", size: 64 },
			measure: 0,
			metric: "value",
			branch: "main",
			testbed: "linux",
			y: [1, null, 3],
			baseline: [null, 1, 1],
			upper: [null, 2, 2],
			alerts: [2],
		});
		expect(first?.lower).toBeUndefined();
		expect(second).toMatchObject({ measure: 1, lower: [1, 1, 1], alerts: [0] });
	});

	// Kills an answer whose iterations never reach the plot, which then draws them as one report's zigzag.
	test("keep each point's iteration", () => {
		expect(plotData(PERF).iteration).toBeUndefined();
		expect(
			plotData({ ...PERF, points: { ...PERF.points, iteration: [0, 0, 1] } })
				.iteration,
		).toEqual([0, 0, 1]);
	});

	// Kills a line id from names or positions, which would not match the key in a link.
	test("name each line by its key", () => {
		const [first, second] = plotData(PERF).lines;
		expect(first?.id).toBe(
			lineKey({
				branch: uuid(1),
				testbed: uuid(3),
				benchmark: uuid(5),
				parameters: { simd: "avx2", size: 64 },
				measure: uuid(7),
				metric: "value",
			}),
		);
		expect(second?.id).toBe(
			lineKey({
				branch: uuid(1),
				testbed: uuid(3),
				benchmark: uuid(5),
				parameters: { simd: "sse", size: 64 },
				measure: uuid(8),
				metric: "p99",
			}),
		);
	});

	// Kills a derived line dropped, on its measure's axis, under its measure's
	// key, or with a threshold's or an alert's state it cannot have.
	test("draw a derived line on its formula's axis, under a key of its own", () => {
		const data = plotData(withThroughput(PERF));
		const [stored, , , derived, last] = data.lines;
		expect(data.lines).toHaveLength(5);
		expect(data.lines.slice(0, 3)).toEqual(plotData(PERF).lines);
		expect(data.measures[2]?.name).toBe("Throughput");
		expect(derived).toEqual({
			id: lineKey({
				branch: uuid(1),
				testbed: uuid(3),
				benchmark: uuid(5),
				parameters: { simd: "avx2", size: 64 },
				measure: formulaKey(throughputOf(uuid(7))),
				metric: "value",
			}),
			benchmark: "blake3",
			parameters: { simd: "avx2", size: 64 },
			measure: 2,
			metric: "value",
			branch: "main",
			testbed: "linux",
			derived: true,
			alerting: false,
			watched: false,
			y: [65_536e9, null, 65_536e9 / 3],
			alerts: [],
			raised: [],
		});
		expect(stored?.derived).toBeUndefined();
		expect(new Set([stored?.id, derived?.id, last?.id]).size).toBe(3);
	});

	// Kills a derived line that names a metric it does not read alone.
	test("leave the metric out of a derived line that reads several", () => {
		const perf = withThroughput(PERF);
		const lines = perf.lines
			.slice(3)
			.map(({ metric: _metric, ...line }) => line);
		expect(plotData({ ...perf, lines }).lines[0]?.metric).toBeUndefined();
	});

	// Kills a cut that is not said, one of the two said as the other, and a note on whole lines.
	test("say what their points leave out of the window", () => {
		const note = (window: { clamped: boolean; cut?: boolean }) =>
			plotData({ ...PERF, window: { ...PERF.window, ...window } }).note;
		expect(note({ clamped: false })).toBe("");
		expect(note({ clamped: true })).toBe("Cut to 3 months");
		expect(note({ clamped: false, cut: true })).toBe("Newest points");
		expect(note({ clamped: true, cut: true })).toBe(
			"Cut to 3 months · Newest points",
		);
	});

	// Kills counting a dismissed alert as alerting now, or missing an active one.
	test("call a line alerting only while one of its alerts is active", () => {
		expect(plotData(PERF).lines.map(({ alerting }) => alerting)).toEqual([
			true,
			false,
			false,
		]);
	});

	// Kills markers that lose the alert behind them, its status, or its point.
	test("carry the alert behind each marker", () => {
		expect(plotData(PERF).lines.map(({ raised }) => raised)).toEqual([
			[{ index: 2, uuid: uuid(102), status: AlertStatus.Active }],
			[{ index: 0, uuid: uuid(100), status: AlertStatus.Dismissed }],
			[],
		]);
	});

	// Kills naming the wrong test or side, or a model for a line no threshold checked.
	test("name the threshold model behind each line", () => {
		expect(plotData(PERF).lines.map(({ model }) => model)).toEqual([
			"t-test upper",
			"percentage lower and upper",
			undefined,
		]);
	});

	// Kills a plotted line that loses its changepoint model, or one marked watched without it.
	test("say when a changepoint model watches a line", () => {
		const [first, ...rest] = PERF.lines;
		const lines = [{ ...first, changepoint_model: 0 }, ...rest] as never;
		expect(
			plotData({ ...PERF, lines }).lines.map(({ watched }) => watched),
		).toEqual([true, false, false]);
	});
});
