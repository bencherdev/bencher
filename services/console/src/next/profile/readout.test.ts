import { describe, expect, test } from "vitest";
import { fold } from "./flame";
import { LIMITS } from "./limits";
import { failedText, foundText, readoutOf } from "./readout";
import { searchFor } from "./search";
import { flameOf, nodeAt, profileOf } from "./testing";

// A millisecond a sample, so the numbers read easily.
const MS = { type: "cpu", unit: "milliseconds" };
const inMs = (stacks: Record<string, number>, lost?: number) =>
	profileOf(stacks, {
		types: [MS],
		values: Float64Array.from(Object.values(stacks)),
		period: 1e6,
		periodType: { type: "cpu", unit: "nanoseconds" },
		lost,
	});

describe("one profile", () => {
	const flame = fold(
		inMs({ "main:3;f:20": 250, "main:9;f:12": 500, main: 250 }, 12),
		undefined,
		LIMITS,
	);

	test("says a frame's name, place, time, and share", () => {
		expect(readoutOf(flame, nodeAt(flame, "main;f"), "time")).toEqual({
			name: "f",
			place: "src/main.rs:12-20 in app",
			time: "750.00 ms",
			share: "75.0%",
			change: undefined,
		});
	});

	test.each([
		["samples", 1, "1 sample"],
		["samples", 2, "2 samples"],
		["contentions", 900, "900 contentions"],
	])("says how many %s it counted, %s", (type, count, text) => {
		const waits = profileOf(
			{ a: 1 },
			{
				types: [{ type, unit: "count" }, MS],
				values: Float64Array.of(count, 5),
			},
		);
		expect(readoutOf(fold(waits, undefined, LIMITS), 0, "time").place).toBe(
			text,
		);
	});

	test("says the whole's time, its samples, and the ones lost", () => {
		expect(readoutOf(flame, 0, "time")).toEqual({
			name: "All CPU time",
			place: "1,000 samples (12 lost)",
			time: "1.00 s",
			share: "100.0%",
			change: undefined,
		});
	});
});

test("names a frame with no function by its binary", () => {
	const flame = flameOf({ "libc.so!": 2, "!": 1 });
	const names = [1, 2].map((node) => readoutOf(flame, node, "time").name);
	expect(names).toEqual(["[libc.so]", "[unknown]"]);
});

describe("a comparison", () => {
	const flame = fold(
		inMs({ up: 600, near: 101, added: 299 }),
		inMs({ up: 400, near: 100, removed: 1500 }),
		LIMITS,
	);
	const change = (name: string, view: "time" | "share" = "time") =>
		readoutOf(flame, nodeAt(flame, name), view).change?.text;

	test("says both sides", () => {
		const { time, share } = readoutOf(flame, nodeAt(flame, "up"), "time");
		expect(time).toBe("600.00 ms, was 400.00 ms");
		expect(share).toBe("60.0%, was 20.0%");
	});

	test("says how many samples each side is of", () => {
		expect(readoutOf(flame, 0, "time").place).toBe("1,000 samples, was 2,000");
	});

	test("says the change and its sign in words", () => {
		expect(change("up")).toBe("200.00 ms more (+50.0%)");
		expect(change("removed")).toBe("1.50 s less, removed");
		expect(change("added")).toBe("299.00 ms more, new");
		expect(change("near")).toBe("no clear change");
	});

	test("says the change of a share in points", () => {
		expect(change("up", "share")).toBe("40.0 points more");
		expect(change("removed", "share")).toBe("75.0 points less, removed");
	});
});

test("says how many frames a search found, and their time", () => {
	const flame = fold(inMs({ "a;b": 300, c: 700 }), undefined, LIMITS);
	const text = (typed: string, zoom = 0) => {
		const found = searchFor(flame, typed);
		return found && foundText(flame, "time", found, zoom);
	};
	expect(text("b")).toBe("1 frame, 300.00 ms, 30.0%");
	expect(text("zzz")).toBe("No frame");
	expect(text("c", nodeAt(flame, "a"))).toBe("1 frame, none in this zoom");
	expect(text("a", nodeAt(flame, "a;b"))).toBe("1 frame, 300.00 ms, 30.0%");
	expect(text("b", nodeAt(flame, "a"))).toBe("1 frame, 300.00 ms, 30.0%");
});

// Kills a command that failed in silence, one said of the wrong side, and the exit
// code of one side given for both.
test.each<[string, [number?, number?], string | undefined]>([
	["neither", [0, 0], undefined],
	["files that do not say", [], undefined],
	[
		"the profile's own",
		[3, 0],
		"The command failed while it was profiled: exit code 3",
	],
	[
		"the base's, by a signal",
		[0, 139],
		"The command of the base failed while it was profiled: exit code 139 (signal 11)",
	],
	[
		"both",
		[3, 3],
		"Both commands failed while they were profiled: exit code 3",
	],
	[
		"both, in 2 ways",
		[137, 255],
		"Both commands failed while they were profiled: exit code 137 (signal 9), was 255",
	],
])("says that a command failed for %s", (_, [exitCode, baseExitCode], text) => {
	expect(failedText({ exitCode, baseExitCode })).toBe(text);
});

// Kills a signal that no system has, and the first or the last one left out.
test.each([
	[128, "128"],
	[129, "129 (signal 1)"],
	[192, "192 (signal 64)"],
	[193, "193"],
])("says exit code %i as %s", (exitCode, text) => {
	expect(failedText({ exitCode })).toBe(
		`The command failed while it was profiled: exit code ${text}`,
	);
});
