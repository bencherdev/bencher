import * as hegel from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import { expect, test } from "vitest";
import type { JsonNewFormula } from "../../types/bencher";
import { MAX_TIME, optionally, times } from "../generators";
import { type Column, calculationOf, columnOf } from "./column";
import {
	DEFAULT_WINDOW,
	type ExploreQuery,
	MAX_ENTRIES,
	MAX_METRICS,
	type ParameterValue,
	type Parameters,
	type QueryWindow,
	blankQuery,
	decodeQuery,
	encodeQuery,
} from "./query";

const DAY = 24 * 60 * 60;
const MAX_WINDOW = 2 ** 32 - 1;
const MAX_TAGS = 16;
const MAX_EXPRESSION = 256;
const MAX_VARIABLES = 8;

const trimmed = (text: string) => text === text.trim();
// At most 64 bytes: 64 characters of 1 byte, or 16 of up to 4.
const names = gs.oneOf(
	gs.text({ codec: "ascii", minSize: 1, maxSize: 64 }).filter(trimmed),
	gs.text({ codec: "utf-8", minSize: 1, maxSize: 16 }).filter(trimmed),
);
const boxes = gs.arrays(gs.uuids(), { unique: true, maxSize: MAX_ENTRIES });
const lineKeys = gs.text({
	alphabet: "0123456789abcdefghijklmnopqrstuvwxyz",
	minSize: 1,
	maxSize: 11,
});

const values = gs.oneOf<ParameterValue>(
	gs.just(""),
	names,
	gs.booleans(),
	gs.integers(),
	// JSON writes -0 as 0.
	gs.floats({ allowNan: false, allowInfinity: false }).map((n) => n + 0),
);
const sets = gs
	.maps(names, values, { minSize: 1, maxSize: MAX_TAGS })
	.map((tags): Parameters => Object.fromEntries(tags));

const variables = gs.fromRegex("[a-z_][a-z0-9_]{0,31}");
type Binding = NonNullable<JsonNewFormula["variables"]>[string];
const bindings = gs.composite(
	(tc): Binding =>
		tc.draw(gs.booleans())
			? { measure: tc.draw(gs.uuids()), ...optionally(tc, "metric", names) }
			: { parameter: tc.draw(names) },
);
const formulas = gs.composite((tc): JsonNewFormula => {
	const bound = tc.draw(
		gs.maps(variables, bindings, { maxSize: MAX_VARIABLES }),
	);
	const expression = tc.draw(
		gs.oneOf(
			// The link leaves the grammar to the API, so any text rides in it.
			gs.text({ codec: "ascii", minSize: 1, maxSize: MAX_EXPRESSION }),
			gs.sampledFrom([...bound.keys(), "1"]),
		),
	);
	return {
		expression,
		...optionally(tc, "name", names),
		...optionally(tc, "units", names),
		...(tc.draw(gs.booleans()) ? { variables: Object.fromEntries(bound) } : {}),
	};
});
// A formula that is a whole measure is that measure, and a box holds each calculation once.
const columns = gs.arrays(
	gs.oneOf<Column>(gs.uuids(), formulas.map(columnOf)),
	{ uniqueBy: calculationOf, maxSize: MAX_ENTRIES },
);

const windows = gs.composite(
	(tc): QueryWindow => ({
		...tc.draw(
			gs.oneOf<QueryWindow>(
				gs
					.integers({ minValue: 1, maxValue: MAX_WINDOW })
					.map((seconds) => ({ seconds })),
				gs
					.integers({ minValue: 1, maxValue: Math.floor(MAX_WINDOW / DAY) })
					.map((days) => ({ seconds: days * DAY })),
				times.map((start) => ({ start })),
			),
		),
		...optionally(tc, "end", times),
	}),
);

const queries = gs.composite(
	(tc): ExploreQuery => ({
		branches: tc
			.draw(boxes)
			.map((uuid) => ({ uuid, ...optionally(tc, "head", gs.uuids()) })),
		testbeds: tc
			.draw(boxes)
			.map((uuid) => ({ uuid, ...optionally(tc, "spec", gs.uuids()) })),
		benchmarks: tc.draw(boxes),
		sets: tc.draw(gs.arrays(sets, { maxSize: MAX_ENTRIES })),
		measures: tc.draw(columns),
		metrics: tc.draw(gs.arrays(names, { unique: true, maxSize: MAX_METRICS })),
		xAxis: tc.draw(gs.sampledFrom(["date", "version"] as const)),
		yScale: tc.draw(gs.sampledFrom(["auto", "linear", "log"] as const)),
		points: tc.draw(gs.sampledFrom(["reports", "median"] as const)),
		window: tc.draw(windows),
		layout: tc.draw(gs.sampledFrom(["dual", "stacked"] as const)),
		...optionally(
			tc,
			"iteration",
			gs.integers({ minValue: 1, maxValue: 9_999 }),
		),
		hide: tc.draw(gs.arrays(lineKeys, { unique: true })),
		...optionally(
			tc,
			"only",
			gs.arrays(lineKeys, { unique: true, minSize: 1 }),
		),
		...optionally(tc, "focus", lineKeys),
		...optionally(tc, "report", gs.uuids()),
		...optionally(tc, "plot", gs.uuids()),
	}),
);

const uuid = (n: number) =>
	`00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
const box = (from: number) =>
	Array.from({ length: MAX_ENTRIES }, (_, n) => uuid(from + n));
const tags = (count: number): Parameters =>
	Object.fromEntries(Array.from({ length: count }, (_, n) => [`k${n}`, n]));

const LONGEST = [
	"m".repeat(64),
	"é".repeat(32),
	`${"漢".repeat(21)}m`,
	"🦀".repeat(16),
];
const ESCAPED = ["100%", "%2C", "p99, tail & more", "a=b+c#d?e"];

const LONG_VARIABLE = "v".repeat(32);
const WIDEST: JsonNewFormula = {
	name: "é".repeat(32),
	expression: [LONG_VARIABLE, ...Object.keys(tags(MAX_VARIABLES - 1))]
		.join("*")
		.padEnd(MAX_EXPRESSION, " - 1e-9"),
	units: "🦀".repeat(16),
	variables: {
		[LONG_VARIABLE]: { measure: uuid(0x400), metric: "m".repeat(64) },
		k0: { measure: uuid(0x400) },
		k1: { measure: uuid(0x401), metric: "p99, tail & more" },
		k2: { parameter: "100%, a=b&c+d" },
		...Object.fromEntries(
			LONGEST.map((parameter, n) => [`k${n + 3}`, { parameter }]),
		),
	},
};

// Every box full, and every value at its limit.
const FULL: ExploreQuery = {
	branches: box(0x100).map((uuid) => ({ uuid, head: uuid })),
	testbeds: box(0x200).map((uuid) => ({ uuid, spec: uuid })),
	benchmarks: box(0x300),
	sets: [
		tags(MAX_TAGS),
		{ n: 1, b: true, x: 1.5 },
		{ n: "1", b: "true", x: "1.5" },
		{ chosen: "twice" },
		{ chosen: "twice" },
		Object.fromEntries(LONGEST.map((name) => [name, name])),
		Object.fromEntries(ESCAPED.map((name) => [name, name])),
		{ empty: "" },
	],
	measures: [
		uuid(0x400),
		WIDEST,
		uuid(0x401),
		{
			expression: "t",
			variables: { t: { measure: uuid(0x400), metric: "p99" } },
		},
		{
			name: "Clock",
			expression: "t",
			variables: { t: { measure: uuid(0x402) } },
		},
		{ expression: "n", units: "a", variables: { n: { parameter: "n" } } },
		{ expression: "1e9 / latency" },
		uuid(0x403),
	],
	metrics: [
		...LONGEST,
		...ESCAPED,
		...Array.from({ length: MAX_METRICS - 8 }, (_, n) => `m${n}`),
	],
	xAxis: "version",
	yScale: "log",
	points: "median",
	window: { seconds: MAX_WINDOW, end: MAX_TIME },
	layout: "stacked",
	iteration: 9_999,
	hide: ["0", "z".repeat(11)],
	only: ["0", "z".repeat(11)],
	focus: "z".repeat(11),
	report: uuid(1),
	plot: uuid(2),
};

// Kills a field lost between Explore and its link, and a limit that the link's
// writer and its reader do not share.
test("property_an_explore_link_gives_back_its_query", () =>
	new hegel.Hegel((tc) => {
		const query = tc.draw(queries, "query");
		expect(decodeQuery(encodeQuery(query))).toEqual(query);
	})
		.example(FULL)
		.example({ ...blankQuery(), measures: box(0x400) })
		.example({ ...blankQuery(), window: { start: MAX_TIME, end: MAX_TIME } })
		.example({ ...blankQuery(), window: { start: -MAX_TIME, end: -1 } })
		.example({ ...blankQuery(), window: { start: 0 } })
		.example({ ...blankQuery(), window: { seconds: 1 } })
		.example({ ...blankQuery(), window: { seconds: DEFAULT_WINDOW, end: 0 } })
		.example({
			...blankQuery(),
			branches: [{ uuid: uuid(1) }, { uuid: uuid(2), head: uuid(3) }],
			testbeds: [{ uuid: uuid(4), spec: uuid(5) }, { uuid: uuid(6) }],
			iteration: 1,
		})
		.runSync());
