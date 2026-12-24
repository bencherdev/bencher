import type { TestCase } from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import type { ReportsWindow } from "./reports/search";

/** The largest time a link holds: 15 digits. */
export const MAX_TIME = 10 ** 15 - 1;
/** The longest rolling window the Runs list reads, in days. */
export const MAX_DAYS = 3_650;

/** The times a link holds, none before 1970. */
export const times = gs.integers({ minValue: 0, maxValue: MAX_TIME });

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
