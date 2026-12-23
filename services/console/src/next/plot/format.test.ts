import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { MeasureBetter } from "../../types/bencher";
import {
	axisTier,
	changeOf,
	formatChange,
	formatDate,
	formatMeasure,
	formatTicks,
	formatWhen,
	formatWhenSeconds,
	NUMBER_MAX,
} from "./format";
import { type MeasureUnits, stepsOf } from "./units";
import { formatCount } from "./count";

const NS = { units: "nanoseconds (ns)" };
const SECONDS = { units: "seconds (s)" };
const BYTES = { units: "bytes (B)" };
const REQUESTS = { units: "requests per second (req/s)" };
const OPERATIONS = { units: "operations / second (ops/s)" };
const CHARACTERS = { units: "characters / second (char/s)" };
const BITS_AS_BYTES = {
	units: "bits / second (b/s)",
	scale: [
		{ factor: 8, units: "bytes / second (B/s)" },
		{ factor: 8e3, units: "kilobytes / second (KB/s)" },
		{ factor: 8e6, units: "megabytes / second (MB/s)" },
	],
};
const KIBIBYTES = {
	units: "bytes (B)",
	scale: [
		{ factor: 1024, units: "kibibytes (KiB)" },
		{ factor: 1024 ** 2, units: "mebibytes (MiB)" },
	],
};
const WIDE_GAP = {
	units: "bytes (B)",
	scale: [{ factor: 1e15, units: "petabytes (PB)" }],
};
const JUST_WIDE_GAP = {
	units: "bytes (B)",
	scale: [{ factor: 1025, units: "blocks (blk)" }],
};
const CLOSE_STEPS = {
	units: "furlongs (fur)",
	scale: [
		{ factor: 0.004, units: "yards (yd)" },
		{ factor: 1.504, units: "versts (verst)" },
	],
};

/** The value `text` stands for: its number, times the step its symbol names, whole or cut. */
const readBack = (text: string, measure: MeasureUnits) => {
	const [number = "", symbol = ""] = text.split(" ");
	const step = stepsOf(measure).find(
		(each) =>
			symbol &&
			(symbol.endsWith("…")
				? each.symbol.startsWith(symbol.slice(0, -1))
				: each.symbol === symbol),
	);
	return Number(number) * (step?.factor ?? 1);
};

describe("formatMeasure", () => {
	// Kills an unbounded string, a lost sign or magnitude, a sub-second tier left out of seconds, or a tier taken past the fixed range.
	test.each([
		[1e300, NS, "1.00e300 ns"],
		[1.5e300, NS, "1.50e300 ns"],
		[1e-300, NS, "1.00e-300 ns"],
		[-1e-300, NS, "-1.0e-300 ns"],
		[0, NS, "0"],
		[-0, NS, "0"],
		[-5, NS, "-5.00 ns"],
		[-123456789.123, { units: "" }, "-123.46e6"],
		[-123456789.123, { units: "counts (cnt)" }, "-123.5e6 cnt"],
		[1234567890123, NS, "20.58 m"],
		[123456.78, NS, "123.46 µs"],
		[0.003, SECONDS, "3.00 ms"],
		[0.001, SECONDS, "1.00 ms"],
		[5e9, NS, "5.00 s"],
		[Number.NaN, NS, "n/a"],
		[Number.POSITIVE_INFINITY, NS, "n/a"],
		[5.1e6, { units: "operations (ops)" }, "5.10e6 ops"],
		[1262.3, REQUESTS, "1.26e3 req/s"],
		[-1.5e300, REQUESTS, "-1.5e300"],
		[0.012, REQUESTS, "12e-3 req/s"],
	] as const)("%d in %o reads %s", (value, measure, text) => {
		const printed = formatMeasure(value, measure);
		expect(printed).toBe(text);
		expect(printed.length).toBeLessThanOrEqual(NUMBER_MAX);
	});

	// Kills a scale that changes how times or bytes print: format.tsv holds what they printed
	// before a measure had one.
	test("times and bytes print as they did before scales", () => {
		const lines = readFileSync(
			new URL("format.tsv", import.meta.url),
			"utf8",
		).trimEnd();
		const printed = lines.split("\n").map((line) => {
			const [units = "", value = ""] = line.split("\t");
			return [
				units,
				value,
				formatMeasure(Number(value), { units }),
				formatMeasure(-Number(value), { units }),
			].join("\t");
		});
		expect(printed.join("\n")).toBe(lines);
	});

	// Kills a value printed in the default of its units where its measure has steps of its own
	// or none, a power of ten where a step fits, a value past the last step or in a wide gap
	// that prints in hundreds of digits, and a step past the last that takes the step's symbol.
	test.each([
		[5_242_880_000, { units: "bytes / second (B/s)" }, "5.24 GB/s"],
		[5e7, { ...NS, scale: [] }, "5.00e7 ns"],
		[4, BITS_AS_BYTES, "4.00 b/s"],
		[8, BITS_AS_BYTES, "1.00 B/s"],
		[0.05, BITS_AS_BYTES, "50.00e-3 b/s"],
		[41.9e9, BITS_AS_BYTES, "41.90e9 b/s"],
		[1018, KIBIBYTES, "1018.00 B"],
		[1010 * 1024, KIBIBYTES, "1010.00 KiB"],
		[-1023.4 * 1024, KIBIBYTES, "-1023.40 KiB"],
		[1000 * 1024 ** 2, KIBIBYTES, "1.05e9 B"],
		[1010, JUST_WIDE_GAP, "1.01e3 B"],
		[12_345_678_901, WIDE_GAP, "1.23e10 B"],
		[1e15, WIDE_GAP, "1.00 PB"],
	] as const)("%d in the scale of %o reads %s", (value, measure, text) => {
		expect(formatMeasure(value, measure as MeasureUnits)).toBe(text);
	});

	// Kills an edge where a double is not exact: a power of ten at a tenth of a nanosecond, and
	// 1000.00 of a step whose next is 1,000 times larger.
	test.each([
		[1e-10, SECONDS, "0.10 ns"],
		[9.99999999e-7, SECONDS, "1.00 µs"],
		[0.999995, SECONDS, "999.99 ms"],
		[1.4951, CLOSE_STEPS, "1.50 fur"],
	])("%d in %o reads %s", (value, measure, text) => {
		expect(formatMeasure(value, measure)).toBe(text);
	});

	// Kills a symbol cut where it fits, a digit lost to make room for one, 999.87 of a step read
	// as 1000 of it, and a step's symbol dropped, which reads 1,000 times off.
	test.each([
		[5.24e6, OPERATIONS, "5.24 Mops/s"],
		[250e6, OPERATIONS, "250.0 Mops/s"],
		[-999_960, OPERATIONS, "-1000 Kops/s"],
		[-250e3, CHARACTERS, "-250 Kchar/s"],
		[999_870, CHARACTERS, "999.87 Kcha…"],
		[-999_870, CHARACTERS, "-999.9 Kcha…"],
		[-999_960, CHARACTERS, "-1000 Kcha…"],
		[0.5, { units: "misses" }, "0.50 misses"],
		[1351, { units: "misses" }, "1.35e3 miss…"],
		[524_000, { units: "misses" }, "524e3 misses"],
		[500, { units: "hertzian" }, "500.00 hert…"],
		[5240, { units: "instructions" }, "5.24e3 inst…"],
	])("%d in %o reads %s", (value, measure, text) => {
		const printed = formatMeasure(value, measure);
		expect(printed).toBe(text);
		expect([...printed].length).toBeLessThanOrEqual(NUMBER_MAX);
	});

	// Kills a rounding carry to the next power of ten that leaves one significant digit.
	test("keeps two significant digits when rounding carries to the next power", () => {
		expect(formatMeasure(-9.9951e-304, REQUESTS)).toBe("-1.0e-303");
	});

	// Kills a mantissa rounded to one digit that a carry dresses as two, as 9.6 read as 10.
	test.each([
		[9.6e-12, REQUESTS, "9.6e-12"],
		[-9.6e-12, REQUESTS, "-9.6e-12"],
		[9.504e-156, { units: "ops/sec" }, "9.5e-156"],
	])("%d in %o reads %s", (value, measure, text) => {
		expect(formatMeasure(value, measure)).toBe(text);
	});

	// Kills any output that reads back more than 5% off, as one in a step with no symbol does, or past twelve characters.
	test("every value reads back within 5% in at most twelve characters", () => {
		const MANTISSAS = [1, 1.234, 2.5, 4.999, 5, 9.5, 9.504, 9.6, 9.95, 9.996];
		const MEASURES = [
			NS,
			SECONDS,
			BYTES,
			REQUESTS,
			CHARACTERS,
			BITS_AS_BYTES,
			KIBIBYTES,
			WIDE_GAP,
			CLOSE_STEPS,
			{ units: "ops/sec" },
			{ units: "misses" },
			{ units: "" },
			{ units: `(${"u".repeat(62)})` },
		];
		// Collected in plain code: a matcher for every value would run tens of thousands of times.
		const bad: string[] = [];
		for (const measure of MEASURES) {
			for (let exponent = -307; exponent <= 307; exponent++) {
				for (const mantissa of MANTISSAS) {
					for (const value of [
						mantissa * 10 ** exponent,
						-mantissa * 10 ** exponent,
					]) {
						const text = formatMeasure(value, measure);
						const off = Math.abs(readBack(text, measure) - value);
						if (!(text.length <= NUMBER_MAX && off <= Math.abs(value) * 0.05)) {
							bad.push(`${value} ${measure.units}: ${text}`);
						}
					}
				}
			}
		}
		expect(bad).toEqual([]);
	});

	// Kills a value printed in the step it rounds out of, as 1000.00 ns.
	test("takes the next step when rounding reaches it", () => {
		expect(formatMeasure(999.999, NS)).toBe("1.00 µs");
		expect(formatMeasure(59.999, SECONDS)).toBe("1.00 m");
	});

	// Kills a unit with no symbol in parentheses printed with none, or one past seven characters printed whole.
	test("names a unit by its first parenthesized symbol, else by all of it, past seven characters by its start", () => {
		expect(formatMeasure(1, { units: "a (b) (c)" })).toBe("1.00 b");
		expect(formatMeasure(1, { units: "hits ()" })).toBe("1.00 hits ()");
		expect(formatMeasure(1, { units: "ops/sec" })).toBe("1.00 ops/sec");
		expect(formatMeasure(1, { units: "constructor" })).toBe("1.00 cons…");
	});
});

// Kills `unitless` printed as a symbol after a value or on an axis, and the steps of such a measure lost with it.
test("a value in no units prints none", () => {
	const RATIO = { units: "unitless" };
	expect(formatMeasure(0.8312, RATIO)).toBe("0.83");
	expect(formatMeasure(2.5e9, RATIO)).toBe("2.50e9");
	expect(axisTier(2, RATIO).symbol).toBe("");
	const percent = { ...RATIO, scale: [{ factor: 0.01, units: "percent (%)" }] };
	expect(formatMeasure(0.25, percent)).toBe("25.00 %");
	expect(formatMeasure(1.25, percent)).toBe("1.25");
});

describe("axisTier", () => {
	// Kills an axis in a step its ticks overflow, past its measure's steps with no power of ten, in the default of units whose measure has none, or a title symbol cut as a value's is.
	test.each([
		[2.5e6, NS, { factor: 1e6, symbol: "ms", exponent: 0 }],
		[0.003, SECONDS, { factor: 1e-3, symbol: "ms", exponent: 0 }],
		[1e300, NS, { factor: 1, symbol: "ns", exponent: 300 }],
		[0.012, REQUESTS, { factor: 1, symbol: "req/s", exponent: -3 }],
		[0, NS, { factor: 1, symbol: "ns", exponent: 0 }],
		[0, SECONDS, { factor: 1, symbol: "s", exponent: 0 }],
		[2.5e6, { ...NS, scale: [] }, { factor: 1, symbol: "ns", exponent: 6 }],
		[16e3, BITS_AS_BYTES, { factor: 8e3, symbol: "KB/s", exponent: 0 }],
		[
			1,
			{ units: "requests/second" },
			{ factor: 1, symbol: "requests/second", exponent: 0 },
		],
	])("an axis to %d in %o", (largest, measure, tier) => {
		expect(axisTier(largest, measure)).toEqual(tier);
	});
});

describe("formatChange", () => {
	// Kills an unbounded percent, a ratio that overflows to Infinity, or a blank at a zero baseline.
	test.each([
		[150, 100, "+50.0%"],
		[86.2, 100, "-13.8%"],
		[5000, 100, "×50.0"],
		[247_000, 1, "×2.47e5"],
		[1e300, 1e-300, "×1e600"],
		[5, 0, "from 0"],
	])("%d against %d reads %s", (value, baseline, text) => {
		const printed = formatChange(value, baseline);
		expect(printed).toBe(text);
		expect(printed.length).toBeLessThanOrEqual(NUMBER_MAX);
	});

	// Kills a negative ratio, which has no reading, or a percent across a sign that is not bounded.
	test.each([
		[-100, 100, "-200.0%"],
		[100, -100, "+200.0%"],
		[-1e6, 100, "-1.0e6%"],
		[1e6, -1, "+1.0e8%"],
		[1e300, -1e-300, "+1e602%"],
	])("%d against %d, across a sign, reads %s", (value, baseline, text) => {
		const printed = formatChange(value, baseline);
		expect(printed).toBe(text);
		expect(printed.length).toBeLessThanOrEqual(NUMBER_MAX);
	});

	// Kills dividing by a negative baseline's sign, which flips the move, so a row and the readout disagree.
	test("keeps the sign of the move over a negative baseline", () => {
		expect(formatChange(-110, -100)).toBe("-10.0%");
		expect(formatChange(-80, -100)).toBe("+20.0%");
	});

	// Kills a difference taken first, which overflows to Infinity between two values near the largest double.
	test("reads a change between the largest doubles", () => {
		expect(formatChange(1e308, -1e308)).toBe("+200.0%");
	});
});

describe("changeOf", () => {
	// Kills the sign, the arrow, or the side the threshold guards.
	test.each([
		[113.8, 100, "upper", "+13.8%", "↑", "worse"],
		[86.2, 100, "upper", "-13.8%", "↓", "better"],
		[86.2, 100, "lower", "-13.8%", "↓", "worse"],
		[113.8, 100, "lower", "+13.8%", "↑", "better"],
		[86.2, 100, "both", "-13.8%", "↓", "worse"],
		[113.8, 100, "both", "+13.8%", "↑", "worse"],
		[-120, -100, "lower", "-20.0%", "↓", "worse"],
	] as const)(
		"%d against %d guarded %s reads %s %s %s",
		(value, baseline, guard, text, arrow, tone) => {
			expect(changeOf(value, baseline, guard)).toEqual({ text, arrow, tone });
		},
	);

	// Kills a direction the tone ignores, which leaves a rise on a measure where higher is
	// better worse, or both limits calling every move worse, and a direction that flips the arrow.
	test.each([
		[113.8, 100, "upper", MeasureBetter.Higher, "↑", "better"],
		[86.2, 100, "upper", MeasureBetter.Higher, "↓", "worse"],
		[86.2, 100, "lower", MeasureBetter.Lower, "↓", "better"],
		[113.8, 100, "lower", MeasureBetter.Lower, "↑", "worse"],
		[86.2, 100, "both", MeasureBetter.Lower, "↓", "better"],
		[113.8, 100, "both", MeasureBetter.Lower, "↑", "worse"],
		[113.8, 100, "both", MeasureBetter.Higher, "↑", "better"],
		[-120, -100, "upper", MeasureBetter.Higher, "↓", "worse"],
	] as const)(
		"%d against %d guarded %s where %s is better points %s and reads %s",
		(value, baseline, guard, better, arrow, tone) => {
			expect(changeOf(value, baseline, guard, better)).toMatchObject({
				arrow,
				tone,
			});
		},
	);

	// Kills naming a direction for noise, or a cutoff other than one percent.
	test("names no direction under one percent", () => {
		expect(changeOf(100.9, 100, "upper")).toEqual({
			text: "+0.9%",
			arrow: null,
			tone: null,
		});
		expect(changeOf(101, 100, "upper")).toEqual({
			text: "+1.0%",
			arrow: "↑",
			tone: "worse",
		});
		expect(changeOf(99.96, 100, "upper")).toEqual({
			text: "+0.0%",
			arrow: null,
			tone: null,
		});
	});

	// Kills a rise from nothing that names no direction.
	test("a rise from a zero baseline is worse above it", () => {
		expect(changeOf(5, 0, "upper")).toEqual({
			text: "from 0",
			arrow: "↑",
			tone: "worse",
		});
	});
});

describe("formatCount", () => {
	// Kills an ungrouped count, or a badge that grows past its two digits.
	test.each([
		[4096, undefined, "4,096"],
		[1_000_000, undefined, "1,000,000"],
		[1_000_000, 99, "99+"],
		[99, 99, "99"],
	])("%d with a badge of %s reads %s", (count, max, text) => {
		const printed = formatCount(count, max);
		expect(printed).toBe(text);
		expect(printed.length).toBeLessThanOrEqual(NUMBER_MAX);
	});
});

describe("formatWhen", () => {
	// Kills a twelve hour clock or a dropped minute.
	test("reads month, day, and a 24 hour time", () => {
		expect(formatWhen(Date.UTC(2026, 8, 13, 21, 6), "UTC")).toBe(
			"Sep 13, 21:06",
		);
	});
});

describe("formatWhenSeconds", () => {
	// Kills a dropped second or a twelve hour clock.
	test("reads month, day, and a 24 hour time to the second", () => {
		expect(formatWhenSeconds(Date.UTC(2026, 9, 18, 17, 8, 5), "UTC")).toBe(
			"Oct 18, 17:08:05",
		);
	});
});

describe("formatDate", () => {
	test("reads month and day", () => {
		expect(formatDate(Date.UTC(2026, 0, 2, 23, 59), "UTC")).toBe("Jan 2");
	});
});

describe("formatTicks", () => {
	const BASE = axisTier(1, { units: "" });
	const one = (value: number, step: number, tier = BASE) =>
		formatTicks([value], step, tier)[0];

	// Kills decimals that ignore the tick step.
	test.each([
		[20, 5, "20"],
		[2.5, 0.5, "2.5"],
		[0.25, 0.05, "0.25"],
		[12_500, 2500, "12,500"],
	])("labels %d at step %d as %s", (value, step, label) => {
		expect(one(value, step)).toBe(label);
	});

	// A power or log scale's ticks have no common step, so each keeps its own precision.
	test("labels a tick with no common step by its own precision", () => {
		expect(one(0.02, 0)).toBe("0.02");
		expect(one(5000, 0)).toBe("5,000");
		expect(one(123_456, 0)).toBe("123,000");
	});

	// Kills a label past twelve characters for a tick no tier bounds: it sheds decimals, then takes its power of ten.
	test("bounds any tick to twelve characters", () => {
		expect(one(-1000.000001, 1e-6)).toBe("-1,000.00000");
		expect(one(1e12, 1)).toBe("1e12");
	});

	// Kills ticks past the steps printed in hundreds of digits, or every tiny tick printed as 0.
	test("labels ticks past the steps by their power of ten", () => {
		const huge = axisTier(1e300, NS);
		expect(formatTicks([0, 0.5e300], 0.25e300, huge)).toEqual([
			"0.00",
			"0.50e300",
		]);
		expect(one(1e-300, 0, huge)).toBe("1e-300");
		expect(one(1.2e-300, 0.2e-300, axisTier(1.2e-300, NS))).toBe("1.2e-300");
		expect(one(1e-6, 0, axisTier(1e6, NS))).toBe("1e-6");
	});

	// Kills an axis that mixes notations, as 1e-97 beside 10,000.
	test("gives every label its power of ten when one needs it", () => {
		expect(formatTicks([1e-97, 1e4, 1e105], 0, BASE)).toEqual([
			"1e-97",
			"1e4",
			"1e105",
		]);
	});
});
