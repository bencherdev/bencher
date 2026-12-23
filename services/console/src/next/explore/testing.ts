import type { JsonConsolePerf, JsonConsolePerfLine } from "../../types/bencher";
import { defaultScale } from "../plot/units";

/** An answer to a query of measures alone, as the API gives it: each measure as a formula, in the same places. */
export const ofMeasures = ({
	lines,
	...perf
}: Omit<JsonConsolePerf, "formulas" | "lines"> & {
	lines: (Omit<JsonConsolePerfLine, "formula"> & { measure: number })[];
}): JsonConsolePerf => ({
	...perf,
	formulas: perf.measures.map(({ uuid, units, scale }) => ({
		expression: "m",
		variables: { m: { measure: uuid } },
		units,
		scale: scale ?? defaultScale(units),
	})),
	lines: lines.map((line) => ({ ...line, formula: line.measure })),
});

/** Bytes per second from a latency in nanoseconds, as a link or a pin holds it. */
export const throughputOf = (latency: string) => ({
	expression: "1e9 * input_bytes / latency",
	name: "Throughput",
	units: "bytes / second (B/s)",
	variables: {
		input_bytes: { parameter: "input_bytes" },
		latency: { measure: latency },
	},
});

/** The answer to `perf`'s query with a throughput of its first measure after its other columns: a derived line for each of the measure's. */
export const withThroughput = (perf: JsonConsolePerf): JsonConsolePerf => {
	const formula = {
		...throughputOf(perf.measures[0]?.uuid ?? ""),
		scale: defaultScale("bytes / second (B/s)"),
	};
	const derived = perf.lines
		.filter(({ measure }) => measure === 0)
		.map(
			({ measure: _measure, model: _model, series, ...line }) =>
				({
					...line,
					formula: perf.formulas.length,
					series: {
						y: series.y.map((latency) =>
							latency === null ? null : (1e9 * 65_536) / latency,
						),
						alerts: [],
					},
				}) satisfies JsonConsolePerfLine,
		);
	return {
		...perf,
		total: perf.total + derived.length,
		formulas: [...perf.formulas, formula],
		lines: [...perf.lines, ...derived],
	};
};
