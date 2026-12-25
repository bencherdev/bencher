import type { JsonConsolePerf } from "../../types/bencher";
import { type Column, calculationOf, columnOf } from "../query/column";
import { canonicalParameters } from "../query/parameters";
import {
	type ExploreQuery,
	MAX_ENTRIES,
	MAX_METRICS,
	type Parameters,
	blankQuery,
	encodeQuery,
} from "../query/query";

/** What each box adds: a UUID, a parameter set, a column, or a metric name. */
interface BoxValues {
	branches: string;
	testbeds: string;
	benchmarks: string;
	sets: Parameters;
	measures: Column;
	metrics: string;
}

export type Box = keyof BoxValues;

type Entry = Column | Parameters | { uuid: string };

/** The query with `value` added to the end of `box`, unless the box has it or is full. */
export const withValue = <B extends Box>(
	query: ExploreQuery,
	box: B,
	value: BoxValues[B],
): ExploreQuery => {
	const entries: readonly Entry[] = query[box];
	const entry: Entry =
		box === "branches" || box === "testbeds"
			? { uuid: value as string }
			: (value as Column | Parameters);
	if (
		entries.length >= capOf(box) ||
		entries.some((other) => identity(box, other) === identity(box, entry))
	) {
		return query;
	}
	return { ...query, [box]: [...entries, entry] };
};

const capOf = (box: Box): number =>
	box === "metrics" ? MAX_METRICS : MAX_ENTRIES;

const identity = (box: Box, entry: Entry): string => {
	if (box === "branches" || box === "testbeds") {
		return (entry as { uuid: string }).uuid;
	}
	if (box === "measures") {
		return calculationOf(entry as Column);
	}
	return box === "sets"
		? canonicalParameters(entry as Parameters)
		: (entry as string);
};

export const withoutValue = (
	query: ExploreQuery,
	box: Box,
	index: number,
): ExploreQuery => ({
	...query,
	[box]: (query[box] as readonly Entry[]).filter((_, at) => at !== index),
});

/** The six boxes, in the ruled order. */
export const BOXES = [
	"branches",
	"testbeds",
	"benchmarks",
	"sets",
	"measures",
	"metrics",
] as const satisfies readonly Box[];

export const hasValues = (query: ExploreQuery): boolean =>
	BOXES.some((box) => query[box].length > 0);

/** Whether Explore's Clear has something to undo: a value in a box, or an x axis, y scale, window, layout, Points, or iteration off its default. */
export const clearable = (query: ExploreQuery): boolean => {
	const { xAxis, yScale, window, layout, points, iteration } = query;
	const blank = blankQuery();
	return (
		hasValues(query) ||
		encodeQuery({
			...blank,
			xAxis,
			yScale,
			window,
			layout,
			points,
			...(iteration === undefined ? {} : { iteration }),
		}) !== encodeQuery(blank)
	);
};

/** The next query, without its focus when a box changed. */
export const settleFocus = (
	current: ExploreQuery,
	next: ExploreQuery,
): ExploreQuery => {
	if (next.focus === undefined || boxesKey(next) === boxesKey(current)) {
		return next;
	}
	const { focus: _focus, ...rest } = next;
	return rest;
};

const boxesKey = (query: ExploreQuery): string =>
	encodeQuery({
		...blankQuery(),
		branches: query.branches,
		testbeds: query.testbeds,
		benchmarks: query.benchmarks,
		sets: query.sets,
		measures: query.measures.map(unnamed),
		metrics: query.metrics,
	});

/** A column without its name and units, whose change draws the same lines. */
const unnamed = (column: Column): Column => {
	if (typeof column === "string") {
		return column;
	}
	const { name: _name, units: _units, ...calculation } = column;
	return columnOf(calculation);
};

/** The metric names the answer drew, each once, the one with the newest point first and those with none last. */
export const metricNames = (
	perf: Pick<JsonConsolePerf, "lines" | "points">,
): string[] => {
	const newest = new Map<string, number>();
	for (const { metric, series } of perf.lines) {
		if (metric === undefined) {
			continue;
		}
		newest.set(
			metric,
			series.y.reduce<number>(
				(at, y, i) =>
					y === null
						? at
						: Math.max(at, perf.points.x[series.index?.[i] ?? i] ?? at),
				newest.get(metric) ?? Number.NEGATIVE_INFINITY,
			),
		);
	}
	return [...newest.entries()]
		.sort(([, a], [, b]) => (a < b ? 1 : a > b ? -1 : 0))
		.map(([metric]) => metric);
};

/** `items` with those named `text`, ignoring case, moved first, and in their order otherwise. */
export const exactFirst = <T>(
	items: readonly T[],
	text: string,
	name: (item: T) => string,
): T[] => {
	const lower = text.toLowerCase();
	const exact = (item: T) => (name(item).toLowerCase() === lower ? 0 : 1);
	return [...items].sort((a, b) => exact(a) - exact(b));
};
