import { expect, test } from "vitest";
import type { JsonConsolePerf } from "../../types/bencher";
import { type ExploreQuery, blankQuery } from "../query/query";
import { chipSummary, chipTail } from "./summary";
import { throughputOf } from "./testing";

const uuid = (n: number) =>
	`00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;

const QUERY: ExploreQuery = {
	...blankQuery(),
	branches: [{ uuid: uuid(1) }, { uuid: uuid(2) }],
	testbeds: [{ uuid: uuid(3) }],
	benchmarks: [uuid(5)],
	measures: [uuid(7)],
};

const PERF = {
	branches: [
		{ uuid: uuid(1), name: "main", slug: "main", head: uuid(11) },
		{ uuid: uuid(2), name: "feature", slug: "feature", head: uuid(12) },
	],
	testbeds: [],
	benchmarks: [],
	measures: [],
} as unknown as JsonConsolePerf;

// Kills a chip that names a parameter set by a stand-in rather than its tags.
test("the parameters chip names a lone set by its tags, and counts several", () => {
	const sets = (query: Partial<ExploreQuery>) =>
		chipSummary({ ...QUERY, ...query }, "sets", PERF);
	expect(sets({ sets: [{ input_bytes: 65536, threads: 1 }] })).toBe(
		"input_bytes=65536 threads=1",
	);
	expect(sets({ sets: [{ simd: "avx2" }, { threads: 1 }] })).toBe("2 sets");
	expect(sets({ sets: [] })).toBe("every variant");
});

// Kills an empty value shown bare on the chip, which reads as no value.
test("the parameters chip shows an empty value as quotes", () => {
	expect(chipSummary({ ...QUERY, sets: [{ env: "" }] }, "sets", PERF)).toBe(
		'env=""',
	);
});

// Kills a chip that counts values the plot has named, and one that names a
// value the plot has not, by its UUID.
test("a chip names its values once the plot has named them all, and counts them until then", () => {
	expect(chipSummary(QUERY, "branches", PERF)).toBe("main, feature");
	expect(chipSummary(QUERY, "testbeds", PERF)).toBe("1 chosen");
	expect(chipSummary(QUERY, "benchmarks", undefined)).toBe("1 chosen");
});

const { name: _name, ...unnamed } = throughputOf(uuid(7));
const P99 = {
	expression: "t",
	variables: { t: { measure: uuid(7), metric: "p99" } },
};

// Kills a chip that counts its formulas, or names one by its measure or a measure by its variable.
test("the measures chip names each formula by its title", () => {
	const measures = [
		{ uuid: uuid(7), name: "Latency", slug: "latency", units: "ns" },
	];
	expect(
		chipSummary(
			{
				...QUERY,
				measures: [uuid(7), P99, { ...P99, name: "Tail" }, unnamed],
			},
			"measures",
			{ ...PERF, measures },
		),
	).toBe("Latency, Latency, Tail, 1e9 * input_bytes / latency");
});

// Kills an expression cut short that keeps what follows its last division, and a list of names that loses its end.
test("only a chip with an expression is cut at its end", () => {
	const tail = (measures: ExploreQuery["measures"]) =>
		chipTail({ ...QUERY, measures }, "measures");
	expect(tail([uuid(7), throughputOf(uuid(7)), P99])).toBe(true);
	expect(tail([uuid(7), unnamed])).toBe(false);
	expect(chipTail({ ...QUERY, measures: [unnamed] }, "benchmarks")).toBe(true);
});
