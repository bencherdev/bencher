import { describe, expect, test } from "vitest";
import {
	type StepRow,
	factorOf,
	factorText,
	faultsOf,
	scaleOf,
	withoutCommas,
} from "./scale";

const row = (id: number, factor: string, units: string, edit = 0): StepRow => ({
	id,
	factor,
	units,
	saved: undefined,
	edit,
	left: true,
});

// Kills a factor with no commas, one whose zeros would have to be counted, and one that loses a digit.
test.each([
	[8, "8"],
	[1_000, "1,000"],
	[3_600e9, "3,600,000,000,000"],
	[1e15, "1,000,000,000,000,000"],
	[8e15, "8e15"],
	[1.5e21, "1.5e21"],
	[0.001, "0.001"],
	[1e-9, "1e-9"],
	[1609.344, "1,609.344"],
	[1234.56789012345, "1,234.56789012345"],
	[1_000_000.25, "1,000,000.25"],
])("%d reads %s", (factor, text) => {
	expect(factorText(factor)).toBe(text);
	expect(factorOf(text)).toBe(factor);
});

// Kills a comma read as nothing where it is a decimal point, which would save a factor 10 or 1,000 times too large.
test.each([
	["8000", 8_000],
	[" 8,000 ", 8_000],
	["1e4", 10_000],
	[".5", 0.5],
	["1,024.5", 1_024.5],
	["-5", -5],
	["1,5", undefined],
	["1,6093", undefined],
	["0,001", undefined],
	["1,0000", undefined],
	["10,00", undefined],
	["1,000,00", undefined],
	["8k", undefined],
	["", undefined],
	["0x10", undefined],
	["Infinity", undefined],
	["1e999", undefined],
])("%j is %s", (text, factor) => {
	expect(factorOf(text)).toBe(factor);
});

// Kills commas taken from text that is no number, which could make it one.
test("a factor is typed in without its commas, and other text keeps its own", () => {
	expect(withoutCommas("60,000,000,000")).toBe("60000000000");
	expect(withoutCommas("1,5")).toBe("1,5");
});

describe("a row's fault", () => {
	const faults = (rows: StepRow[], units = "bits / second (b/s)") =>
		[...faultsOf(units, rows)].map(([id, { key, text }]) => [id, key, text]);

	// Kills a scale the API would refuse sent to it, and one it takes held back.
	test.each([
		["8k", "bytes (B)", ["factor", "not a number"]],
		["", "bytes (B)", ["factor", "not a number"]],
		["0", "bytes (B)", ["factor", "not over 0"]],
		["-8", "bytes (B)", ["factor", "not over 0"]],
		["1", "bytes (B)", ["factor", "twice"]],
		["1.0", "bytes (B)", ["factor", "twice"]],
		["8", " ", ["units", "no units"]],
		["8", "n".repeat(65), ["units", "65 of 64"]],
		["8", "µ".repeat(33), ["units", "66 of 64"]],
		["8", "other bits (b/s)", ["units", "twice"]],
		["8k", "", ["factor", "not a number"]],
		["8", ` ${"n".repeat(64)} `, undefined],
		["8", "bytes (B)", undefined],
	])("%j of %j", (factor, units, fault) => {
		expect(faults([row(1, factor, units)])).toEqual(
			fault ? [[1, ...fault]] : [],
		);
	});

	// Kills a clash blamed on a step that was there before, and one blamed on both.
	test("what two rows hold is the fault of the one typed in last", () => {
		const other = "kilobytes (KB)";
		expect(faults([row(1, "8", "a", 1), row(2, "8.0", other)])).toEqual([
			[1, "factor", "twice"],
		]);
		expect(faults([row(1, "8", "a", 1), row(2, "8", other, 2)])).toEqual([
			[2, "factor", "twice"],
		]);
		expect(faults([row(1, "8", other), row(2, "9", "x (KB)")])).toEqual([
			[2, "units", "twice"],
		]);
	});

	// Kills two symbols that differ only past where a value cuts them.
	test("symbols that print the same cut are one", () => {
		expect(
			faults([row(1, "8", "instructions"), row(2, "9", "instances")]),
		).toEqual([[2, "units", "twice"]]);
		expect(faults([row(1, "8", "insts"), row(2, "9", "instances")])).toEqual(
			[],
		);
	});
});

// Kills a scale sent in the order it was typed, with its commas, or with the spaces around its units.
test("rows are the scale in the order of their factors", () => {
	expect(
		scaleOf([row(1, "8,000", " kilobytes (KB) "), row(2, "8", "bytes (B)")]),
	).toEqual([
		{ factor: 8, units: "bytes (B)" },
		{ factor: 8_000, units: "kilobytes (KB)" },
	]);
});
