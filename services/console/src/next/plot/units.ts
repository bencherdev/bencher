import type { Scale } from "../../types/bencher";

/** What a measure's values print in. With no scale, the default for its units. */
export interface MeasureUnits {
	units: string;
	scale?: Scale;
}

/** What a value prints in when its measure is unknown. */
export const NO_UNITS: MeasureUnits = { units: "" };

/** Units that values print in: one of them is `factor` of the measure's own, which are the step at 1. */
export interface Step {
	factor: number;
	symbol: string;
}

/** The text in a unit's first parentheses, else the whole unit, and nothing for a value that has none. */
export const symbolOf = (units: string): string =>
	units === "unitless" ? "" : /\(([^)]*)\)/.exec(units)?.[1]?.trim() || units;

/** Every step of a measure, its own units among them, from the smallest. */
export const stepsOf = ({
	units,
	scale = defaultScale(units),
}: MeasureUnits): Step[] =>
	[{ factor: 1, units }, ...scale]
		.map(({ factor, units }) => ({ factor, symbol: symbolOf(units) }))
		.sort((a, b) => a.factor - b.factor);

/** The place in `steps` of the largest that `size` holds at least 1 of, else the smallest; 0 takes the measure's own units. */
export const stepAt = (steps: readonly Step[], size: number): number =>
	size === 0
		? steps.findIndex(({ factor }) => factor === 1)
		: Math.max(
				0,
				steps.findLastIndex(({ factor }) => factor <= size),
			);

/** The scale a new measure in `units` takes, by their exact text, which bencher_valid holds too. */
export const defaultScale = (units: string): Scale =>
	(DEFAULT_SCALES.get(units) ?? []).map(([factor, units]) => ({
		factor,
		units,
	}));

const DEFAULT_SCALES = new Map<
	string,
	readonly (readonly [factor: number, units: string])[]
>([
	[
		"nanoseconds (ns)",
		[
			[1e3, "microseconds (µs)"],
			[1e6, "milliseconds (ms)"],
			[1e9, "seconds (s)"],
			[60e9, "minutes (m)"],
			[3_600e9, "hours (h)"],
		],
	],
	[
		"seconds (s)",
		[
			[1e-9, "nanoseconds (ns)"],
			[1e-6, "microseconds (µs)"],
			[1e-3, "milliseconds (ms)"],
			[60, "minutes (m)"],
			[3_600, "hours (h)"],
		],
	],
	[
		"bytes (B)",
		[
			[1e3, "kilobytes (KB)"],
			[1e6, "megabytes (MB)"],
			[1e9, "gigabytes (GB)"],
			[1e12, "terabytes (TB)"],
			[1e15, "petabytes (PB)"],
		],
	],
	[
		"bytes / second (B/s)",
		[
			[1e3, "kilobytes / second (KB/s)"],
			[1e6, "megabytes / second (MB/s)"],
			[1e9, "gigabytes / second (GB/s)"],
			[1e12, "terabytes / second (TB/s)"],
			[1e15, "petabytes / second (PB/s)"],
		],
	],
	[
		"bits / second (b/s)",
		[
			[1e3, "kilobits / second (Kb/s)"],
			[1e6, "megabits / second (Mb/s)"],
			[1e9, "gigabits / second (Gb/s)"],
			[1e12, "terabits / second (Tb/s)"],
		],
	],
	[
		"operations / second (ops/s)",
		[
			[1e3, "thousand operations / second (Kops/s)"],
			[1e6, "million operations / second (Mops/s)"],
			[1e9, "billion operations / second (Gops/s)"],
		],
	],
	[
		"characters / second (char/s)",
		[
			[1e3, "thousand characters / second (Kchar/s)"],
			[1e6, "million characters / second (Mchar/s)"],
			[1e9, "billion characters / second (Gchar/s)"],
		],
	],
	[
		"cycles / second (Hz)",
		[
			[1e3, "kilohertz (kHz)"],
			[1e6, "megahertz (MHz)"],
			[1e9, "gigahertz (GHz)"],
		],
	],
]);
