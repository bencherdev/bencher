import { describe, expect, test } from "vitest";
import {
	type JsonPlot,
	PlotLayout,
	PlotPoints,
	XAxis,
	YAxis,
} from "../../types/bencher";
import {
	type ExploreQuery,
	blankQuery,
	decodeQuery,
	encodeQuery,
} from "../query/query";
import {
	newPlot,
	pinTitle,
	plotPatch,
	plotSearch,
	queryFromPlot,
	shownAmong,
	unsaved,
} from "./pinned";
import { ofMeasures, throughputOf, withThroughput } from "./testing";

const uuid = (n: number) =>
	`00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;

const DAY = 24 * 60 * 60;
const NOW = 1_789_344_000_000;

const PLOT: JsonPlot = {
	uuid: uuid(50),
	project: uuid(51),
	title: "blake3 size=64, Latency on main",
	lower_value: false,
	upper_value: false,
	lower_boundary: false,
	upper_boundary: false,
	x_axis: XAxis.Version,
	y_axis: YAxis.Log,
	points: PlotPoints.Median,
	layout: PlotLayout.Stacked,
	window: 7 * DAY,
	branches: [uuid(1)],
	testbeds: [uuid(3)],
	benchmarks: [uuid(5), uuid(6)],
	parameters: [{ size: 64 }],
	measures: [uuid(7), uuid(8)],
	formulas: [7, 8].map((measure) => ({
		expression: "m",
		variables: { m: { measure: uuid(measure) } },
	})),
	metrics: ["value"],
	hidden: ["k1"],
	focus: "k2",
	created: "2026-09-01T00:00:00Z",
	modified: "2026-09-01T00:00:00Z",
};

const QUERY: ExploreQuery = {
	...blankQuery(),
	branches: [{ uuid: uuid(1), head: uuid(11) }],
	testbeds: [{ uuid: uuid(3), spec: uuid(13) }],
	benchmarks: [uuid(5)],
	sets: [{ size: 64 }],
	measures: [uuid(7)],
	metrics: ["value"],
	window: { start: NOW - 3 * DAY * 1000, end: NOW },
	hide: ["k1", "gone"],
	focus: "k2",
};

describe("queryFromPlot", () => {
	// Kills dropping or misreading any field a pin saves.
	test("read every field a pin saves", () => {
		expect(queryFromPlot(PLOT)).toEqual({
			...blankQuery(),
			branches: [{ uuid: uuid(1) }],
			testbeds: [{ uuid: uuid(3) }],
			benchmarks: [uuid(5), uuid(6)],
			sets: [{ size: 64 }],
			measures: [uuid(7), uuid(8)],
			metrics: ["value"],
			xAxis: "version",
			yScale: "log",
			points: "median",
			window: { seconds: 7 * DAY },
			layout: "stacked",
			hide: ["k1"],
			focus: "k2",
			plot: uuid(50),
		});
	});

	// Kills a formula of a pin left out or moved, one whose name reads as its
	// measure's, and a measure deleted since drawn as a column with no name.
	test("read a pin's formulas in order, without a measure deleted since", () => {
		const [latency, gone] = PLOT.formulas;
		if (!(latency && gone)) {
			throw new Error("No formulas");
		}
		const clock = { ...latency, name: "Clock" };
		const rate = throughputOf(uuid(8));
		expect(
			queryFromPlot({
				...PLOT,
				measures: [uuid(7)],
				formulas: [rate, latency, gone, clock],
			}).measures,
		).toEqual([rate, uuid(7), clock]);
	});

	// Kills reading an absent filter, list, or layout as something narrower.
	test("read what a pin leaves out as the defaults", () => {
		const {
			parameters: _parameters,
			metrics: _metrics,
			hidden: _hidden,
			focus: _focus,
			layout: _layout,
			points: _points,
			...bare
		} = PLOT;
		const query = queryFromPlot({
			...bare,
			x_axis: XAxis.DateTime,
			y_axis: YAxis.Auto,
		});
		expect(query).toMatchObject({
			sets: [],
			metrics: [],
			hide: [],
			layout: "dual",
			xAxis: "date",
			yScale: "auto",
			points: "reports",
		});
		expect(query.focus).toBeUndefined();
	});
});

describe("plotSearch", () => {
	// Kills opening a pin without its query or without naming the pin it edits.
	test("open a pin as its query, editing that pin", () => {
		expect(decodeQuery(plotSearch(PLOT))).toEqual(queryFromPlot(PLOT));
	});

	// Kills a pin that loses metric names once it is opened, edited, and saved.
	test("keep a pin's twelve metric names through an open, an edit, and a save", () => {
		const metrics = Array.from({ length: 12 }, (_, n) => `m${n}`);
		const opened = decodeQuery(plotSearch({ ...PLOT, metrics }));
		const edited = decodeQuery(encodeQuery({ ...opened, yScale: "linear" }));
		expect(plotPatch(edited, [], NOW)).toMatchObject({
			y_axis: YAxis.Linear,
			metrics,
		});
	});
});

describe("newPlot", () => {
	// Kills a pin that loses the view, saves a stale or `only` key, or a window that is not rolling.
	test("pin the query with its view, its hidden lines among those drawn, and a rolling window", () => {
		const drawn = ["k1", "k2", "k3"];
		expect(
			newPlot(
				{
					...QUERY,
					only: ["k2"],
					xAxis: "version",
					yScale: "log",
					points: "median",
					layout: "stacked",
				},
				"Title",
				drawn,
				NOW,
			),
		).toEqual({
			title: "Title",
			lower_value: false,
			upper_value: false,
			lower_boundary: false,
			upper_boundary: false,
			x_axis: XAxis.Version,
			y_axis: YAxis.Log,
			points: PlotPoints.Median,
			layout: PlotLayout.Stacked,
			window: 3 * DAY,
			branches: [uuid(1)],
			testbeds: [uuid(3)],
			benchmarks: [uuid(5)],
			parameters: [{ size: 64 }],
			formulas: [{ expression: "m", variables: { m: { measure: uuid(7) } } }],
			metrics: ["value"],
			hidden: ["k1", "k3"],
			focus: "k2",
		});
	});

	// Kills sending a focus the query does not have.
	test("leave the focus out when there is none", () => {
		const { focus: _focus, ...unfocused } = QUERY;
		expect(newPlot(unfocused, "Title", [], NOW)).not.toHaveProperty("focus");
	});
});

describe("plotPatch", () => {
	// Kills a save of the measures alone, which keeps a formula the reader removed and the pin's old order.
	test("save every column in order, as formulas", () => {
		const rate = throughputOf(uuid(7));
		const patch = plotPatch({ ...QUERY, measures: [rate, uuid(7)] }, [], NOW);
		expect(patch.formulas).toEqual([
			rate,
			{ expression: "m", variables: { m: { measure: uuid(7) } } },
		]);
		expect(patch).not.toHaveProperty("measures");
	});

	// Kills a save that cannot put a Median pin back to Reports.
	test("save Reports over a Median pin", () => {
		expect(plotPatch(QUERY, [], NOW)).toMatchObject({
			points: PlotPoints.Reports,
		});
	});

	// Kills a save that cannot clear the filter, the metrics, the hidden lines, or the focus.
	test("save an empty box or no focus as a clear", () => {
		const { focus: _focus, ...unfocused } = QUERY;
		expect(
			plotPatch({ ...unfocused, sets: [], metrics: [], hide: [] }, ["k1"], NOW),
		).toMatchObject({
			parameters: [],
			metrics: [],
			hidden: [],
			focus: null,
			window: 3 * DAY,
		});
	});
});

describe("unsaved", () => {
	const opened = queryFromPlot(PLOT);
	const drawn = ["k1", "k2", "k3"];

	// Kills a pin marked changed the moment it opens, or by a key it never drew.
	test("match the pin as it opens, whatever order or stale keys its hidden lines hold", () => {
		expect(unsaved(opened, PLOT, drawn)).toBe(false);
		expect(unsaved({ ...opened, hide: ["k1", "gone"] }, PLOT, drawn)).toBe(
			false,
		);
		expect(unsaved({ ...opened, report: uuid(9) }, PLOT, drawn)).toBe(false);
		// A pin keeps no iteration, so picking one leaves it as saved.
		expect(unsaved({ ...opened, iteration: 2 }, PLOT, drawn)).toBe(false);
	});

	// Kills an edit that leaves the mark off.
	test("differ once a box, the view, or the key changes", () => {
		for (const change of [
			{ benchmarks: [uuid(5)] },
			{ sets: [] },
			{ measures: [uuid(7)] },
			{ measures: [uuid(8), uuid(7)] },
			{ measures: [uuid(7), uuid(8), throughputOf(uuid(7))] },
			{ metrics: [] },
			{ window: { seconds: DAY } },
			{ xAxis: "date" },
			{ yScale: "auto" },
			{ points: "reports" },
			{ layout: "dual" },
			{ hide: [] },
			{ hide: ["k1", "k3"] },
			{ focus: "k3" },
		] as const) {
			expect(unsaved({ ...opened, ...change }, PLOT, drawn)).toBe(true);
		}
	});

	// Kills a comparison that stops at the eighth metric name.
	test("differ once the last of twelve metric names is dropped", () => {
		const metrics = Array.from({ length: 12 }, (_, n) => `m${n}`);
		const plot = { ...PLOT, metrics };
		const query = { ...opened, metrics: metrics.slice(0, 11) };
		expect(unsaved(query, plot, drawn)).toBe(true);
	});
});

describe("pinTitle", () => {
	const PERF = ofMeasures({
		window: { start_time: 0, end_time: 1, clamped: false },
		total: 2,
		points: { x: [1], report: [0] },
		reports: [{ uuid: uuid(20), version: 1 }],
		branches: [{ uuid: uuid(1), name: "main", slug: "main", head: uuid(11) }],
		testbeds: [{ uuid: uuid(3), name: "linux", slug: "linux" }],
		benchmarks: [{ uuid: uuid(5), name: "blake3", slug: "blake3" }],
		variants: [{ uuid: uuid(30), benchmark: 0, parameters: { size: 64 } }],
		measures: [
			{ uuid: uuid(7), name: "Latency", slug: "latency", units: "ns" },
		],
		models: [],
		lines: ["value", "p99"].map((metric) => ({
			branch: 0,
			testbed: 0,
			benchmark: 0,
			variant: 0,
			measure: 0,
			metric,
			series: { y: [1], alerts: [] },
		})),
	});

	// Kills naming the parameters from the drawn variants alone, which hides what varies.
	test("name the parameters that vary across the benchmark's variants", () => {
		const variants = new Map([[uuid(5), [{ size: 64 }, { size: 1024 }]]]);
		expect(pinTitle(PERF, ({ metric }) => metric === "value", variants)).toBe(
			"blake3 size=64, Latency on main",
		);
	});

	// Kills a title that names a formula's measure, or whose expression leaves no room for the branch.
	test("name a formula by its name, or by 32 characters of its expression", () => {
		const perf = withThroughput(PERF);
		const derived = ({ formula }: { formula: number }) => formula === 1;
		expect(pinTitle(perf, derived, new Map())).toBe(
			"blake3, value and p99 Throughput on main",
		);
		const titled = (expression: string) =>
			pinTitle(
				{
					...perf,
					formulas: perf.formulas.map(({ name: _name, ...formula }, at) =>
						at === 1 ? { ...formula, expression } : formula,
					),
					lines: perf.lines.filter(derived).slice(0, 1),
				},
				() => true,
				new Map(),
			);
		expect(titled("1e9 * input_bytes / latency")).toBe(
			"blake3, 1e9 * input_bytes / latency on main",
		);
		expect(titled("(instructions + cycles + cache_misses) / allocated")).toBe(
			"blake3, (instructions + cycles + cache_m… on main",
		);
	});

	// Kills a title that says a metric for a line that reads several.
	test("name no metric for a derived line that reads several", () => {
		const perf = withThroughput(PERF);
		const lines = perf.lines.map(({ metric, ...line }) =>
			line.formula === 1 ? line : { ...line, ...(metric && { metric }) },
		);
		expect(pinTitle({ ...perf, lines }, () => true, new Map())).toBe(
			"blake3, value and p99 Latency and Throughput on main",
		);
	});

	// Kills a title naming a line the query hides.
	test("show the drawn lines the query does not hide", () => {
		const shown = shownAmong({ ...QUERY, hide: ["p99-key"] }, [
			"value-key",
			"p99-key",
		]);
		expect(PERF.lines.map(shown)).toEqual([true, false]);
	});

	// Kills naming hidden lines, or leaving out the metric when the shown lines differ in it.
	test("name the shown lines, with the metric when they differ in it", () => {
		const shown =
			(metrics: string[]) =>
			({ metric = "" }: { metric?: string }) =>
				metrics.includes(metric);
		const variants = new Map([[uuid(5), [{ size: 64 }]]]);
		expect(pinTitle(PERF, shown(["p99"]), variants)).toBe(
			"blake3, Latency on main",
		);
		expect(pinTitle(PERF, shown(["value", "p99"]), variants)).toBe(
			"blake3, value and p99 Latency on main",
		);
	});
});
