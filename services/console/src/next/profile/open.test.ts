import { readFileSync } from "node:fs";
import { gzipSync } from "node:zlib";
import { describe, expect, test } from "vitest";
import { LIMITS, type Limits } from "./limits";
import { openProfile } from "./open";

const GO = readFileSync(new URL("./fixtures/go.pprof", import.meta.url));
const go = new Blob([GO]);

const blob = (bytes: Uint8Array | string) =>
	new Blob([gzipSync(bytes, { level: 9 })]);

const outcome = async (...args: Parameters<typeof openProfile>) => {
	const opened = await openProfile(...args);
	return "flame" in opened
		? { drawn: opened.flame.base ? "diff" : "alone", base: opened.base }
		: opened;
};

describe("a file", () => {
	test("is drawn alone, and against its base", async () => {
		expect(await outcome(go, undefined, LIMITS)).toEqual({ drawn: "alone" });
		expect(await outcome(go, go, LIMITS)).toEqual({ drawn: "diff" });
	});

	test.each([
		["is not gzipped", new Blob(["hello"]), "not-pprof"],
		["is empty", new Blob([]), "not-pprof"],
		["is cut short", new Blob([GO.subarray(0, 200)]), "damaged"],
		["holds something else", blob("hello"), "damaged"],
	])("is refused when it %s", async (_, file, refusal) => {
		expect(await outcome(file, undefined, LIMITS)).toEqual({ refusal });
	});

	test("is refused over the compressed limit without being unzipped", async () => {
		const limits = { ...LIMITS, compressed: 4 };
		expect(await outcome(new Blob(["hello"]), undefined, limits)).toEqual({
			refusal: "too-large",
		});
	});

	// A thousandth of its size when zipped.
	test("is refused as soon as it inflates past the limit", async () => {
		const bomb = blob(new Uint8Array(50_000_000));
		expect(bomb.size).toBeLessThan(60_000);
		const limits = { ...LIMITS, inflated: 1_000_000 };
		expect(await outcome(bomb, undefined, limits)).toEqual({
			refusal: "too-large",
		});
	});
});

test("a base that is refused leaves the profile drawn alone, with the reason", async () => {
	expect(await outcome(go, new Blob(["hello"]), LIMITS)).toEqual({
		drawn: "alone",
		base: "not-pprof",
	});
});

// Both are in memory at once.
test.each<keyof Limits>([
	"samples",
	"values",
	"locations",
	"lines",
	"functions",
	"text",
	"frames",
])("a base may hold only the %s that the profile left", async (limit) => {
	const drawn = async (most: number, base?: Blob) =>
		outcome(go, base, { ...LIMITS, [limit]: most });
	let alone = 1;
	while ("refusal" in (await drawn(alone))) {
		alone++;
	}
	expect(await drawn(2 * alone, go)).toEqual({ drawn: "diff" });
	expect(await drawn(2 * alone - 1, go)).toEqual({
		drawn: "alone",
		base: "too-large",
	});
});

test("a profile that is refused is refused with its base too", async () => {
	expect(await outcome(new Blob(["hello"]), go, LIMITS)).toEqual({
		refusal: "not-pprof",
	});
});
