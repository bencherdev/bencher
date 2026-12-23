import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { axisTicks } from "./axis";
import { formatTicks, NUMBER_MAX } from "./format";
import type { PlotScale } from "./types";

const SIZES = [
	0,
	1e-300,
	1e-150,
	1e-12,
	0.003,
	1,
	999.999,
	1234.5,
	5e9,
	1e12,
	1e150,
	1e300,
	Number.MAX_VALUE,
];
const VALUES = [
	...SIZES,
	...SIZES.filter((size) => size > 0).map((size) => -size),
];
const PAIRS: [number, number][] = [
	...VALUES.flatMap((min) =>
		VALUES.filter((max) => max >= min).map((max): [number, number] => [
			min,
			max,
		]),
	),
	// A range so narrow that its step takes every decimal a label shows.
	[-1000.000001, -1000],
];
/** A tick in its own power of ten, as an axis that needs one writes every tick. */
const powerOf = (tick: number) =>
	Number(tick.toPrecision(3)).toExponential().replace("e+", "e");

const UNITS = [
	"nanoseconds (ns)",
	"seconds (s)",
	"bytes (B)",
	"characters / second (char/s)",
	"requests per second (req/s)",
	"",
];

describe("axisTicks", () => {
	// Kills a scale that changes how an axis of times or bytes prints: axis.tsv holds each axis's
	// symbol and labels from before a measure had one.
	test("axes of times and bytes print as they did before scales", () => {
		const lines = readFileSync(
			new URL("axis.tsv", import.meta.url),
			"utf8",
		).trimEnd();
		const printed = lines.split("\n").map((line) => {
			const [units = "", mode, min, max] = line.split("\t");
			const drawn = axisTicks(
				[{ y: [Number(min), Number(max)] }],
				{ units },
				mode as PlotScale,
			);
			return [
				units,
				mode,
				min,
				max,
				drawn?.tier.symbol,
				drawn && formatTicks(drawn.ticks, drawn.step, drawn.tier).join(" "),
			].join("\t");
		});
		expect(printed.join("\n")).toBe(lines);
	});

	// Kills ticks spaced in the measure's own units rather than in the step they print in, as 0.13 B/s for each 1 b/s.
	test("an axis in a step of its own takes even ticks of it", () => {
		const drawn = axisTicks(
			[{ y: [0, 32_000_000] }],
			{
				units: "bits / second (b/s)",
				scale: [{ factor: 8_000_000, units: "megabytes / second (MB/s)" }],
			},
			"linear",
		);
		expect(drawn?.tier.symbol).toBe("MB/s");
		expect(drawn?.ticks).toEqual([0, 1, 2, 3, 4]);
	});

	// Kills a tick label past twelve characters at any magnitude, scale, or unit, an axis in two notations, or a range that spins or fails.
	test.each(["auto", "linear", "log"] as const)(
		"every %s axis labels its ticks in twelve characters and one notation",
		(mode) => {
			// Collected in plain code: a matcher for every label would run tens of thousands of times.
			const bad: string[] = [];
			for (const [min, max] of PAIRS) {
				for (const units of UNITS) {
					for (const count of [3, 4, 5]) {
						const drawn = axisTicks(
							[{ y: [min, max] }],
							{ units },
							mode,
							count,
						);
						if (!drawn) {
							continue;
						}
						const labels = formatTicks(drawn.ticks, drawn.step, drawn.tier);
						const readable = labels.every(
							(label) =>
								label.length <= NUMBER_MAX && !/NaN|Infinity/.test(label),
						);
						// One notation per axis: no tick in a power of ten, every tick in its own, or every one over a shared one.
						const nonzero = drawn.ticks.flatMap((tick, index) => {
							const label = labels[index] ?? "";
							return Number(label.replaceAll(",", "").split("e")[0]) === 0
								? []
								: [{ tick, label }];
						});
						const suffixes = new Set(
							nonzero.map(({ label }) => /e-?\d+$/.exec(label)?.[0]),
						);
						const own = nonzero.every(
							({ tick, label }) => label === powerOf(tick),
						);
						if (!(readable && (own || suffixes.size <= 1))) {
							bad.push(
								`${min} to ${max} ${units} ${count}: ${labels.join(" | ")}`,
							);
						}
					}
				}
			}
			expect(bad).toEqual([]);
		},
	);
});
