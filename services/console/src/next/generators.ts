import type { TestCase } from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import type { ReportsWindow } from "./reports/search";

/** The largest time a link holds: 15 digits. */
export const MAX_TIME = 10 ** 15 - 1;
/** The longest rolling window the Runs list reads, in days. */
export const MAX_DAYS = 3_650;

/** The times a link holds, before 1970 and after. */
export const times = gs.integers({ minValue: -MAX_TIME, maxValue: MAX_TIME });

/** Every date a date input can hold, as it gives them. */
const dates = gs.temporal
	.dates({
		minValue: { year: 1, month: 1, day: 1 },
		maxValue: { year: 9_999, month: 12, day: 31 },
	})
	.map(({ year, month, day }) =>
		[
			String(year).padStart(4, "0"),
			String(month).padStart(2, "0"),
			String(day).padStart(2, "0"),
		].join("-"),
	);

/** The first and the last date of a custom range. */
export const dateRanges = gs
	.tuples(dates, dates)
	.map(([a, b]): [string, string] => (a <= b ? [a, b] : [b, a]));

/** The first dates and the last, a year under 100, and the days around 1970. */
export const DATE_RANGES: readonly [string, string][] = [
	["0001-01-01", "9999-12-31"],
	["0002-07-04", "0099-12-31"],
	["1969-12-31", "1969-12-31"],
	["1970-01-01", "2026-08-31"],
];

/** The key with a drawn value, or no key at all. */
export const optionally = <K extends string, T>(
	tc: TestCase,
	key: K,
	generator: gs.PrintableGenerator<T>,
): Partial<Record<K, T>> =>
	tc.draw(gs.booleans()) ? ({ [key]: tc.draw(generator) } as Record<K, T>) : {};

/** A UUID for some of a list's filters. */
export const filters = <K extends string>(
	names: readonly K[],
): gs.PrintableGenerator<Partial<Record<K, string>>> =>
	gs.composite((tc) =>
		Object.assign({}, ...names.map((name) => optionally(tc, name, gs.uuids()))),
	);

/** A custom range, which never starts after its end. */
export const ranges = gs.tuples(times, times).map((pair) => ({
	kind: "custom" as const,
	start: Math.min(...pair),
	end: Math.max(...pair),
}));

/** A window of the Runs list, which the Alerts list shares. */
export const windows = gs.oneOf<ReportsWindow>(
	gs
		.integers({ minValue: 1, maxValue: MAX_DAYS })
		.map((days) => ({ kind: "rolling", days })),
	ranges,
	gs.just({ kind: "all" }),
);
