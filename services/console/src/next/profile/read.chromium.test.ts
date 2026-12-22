import { afterEach, describe, expect, test, vi } from "vitest";
import go from "./fixtures/go.pprof?url";
import { readProfile } from "./read";

afterEach(() => {
	vi.restoreAllMocks();
});

const goFile = async () => (await fetch(go)).blob();

const gzip = (bytes: BlobPart) =>
	new Response(
		new Blob([bytes]).stream().pipeThrough(new CompressionStream("gzip")),
	).blob();

/** Calls to stop a worker, each still made. */
const watchStops = () => vi.spyOn(Worker.prototype, "terminate");

describe("a read in a worker", () => {
	test("answers with the graph, and stops the worker", async () => {
		const stops = watchStops();
		const opened = await readProfile({
			profile: await goFile(),
			base: undefined,
		});
		if (!("flame" in opened)) {
			throw new Error(opened.refusal);
		}
		expect(opened.flame.strings).toContain("main.main");
		expect(opened.flame.own.time).toBeInstanceOf(Float64Array);
		expect(stops).toHaveBeenCalledOnce();
	});

	test("leaves the caller its file, to read again", async () => {
		const profile = await goFile();
		await readProfile({ profile, base: profile });
		expect(await readProfile({ profile, base: undefined })).toHaveProperty(
			"flame",
		);
	});

	test("answers why it drew nothing", async () => {
		const profile = await gzip("hello");
		expect(await readProfile({ profile, base: undefined })).toEqual({
			refusal: "damaged",
		});
	});

	test("answers when its worker breaks", async () => {
		const stops = watchStops();
		const profile = {} as Blob;
		expect(await readProfile({ profile, base: undefined })).toEqual({
			refusal: "failed",
		});
		expect(stops).toHaveBeenCalledOnce();
	});

	test("is stopped when its time is up", async () => {
		const stops = watchStops();
		const profile = await goFile();
		expect(
			await readProfile({ profile, base: undefined }, undefined, 0),
		).toEqual({ refusal: "too-slow" });
		expect(stops).toHaveBeenCalledOnce();
	});

	test("is stopped when the reader leaves", async () => {
		const stops = watchStops();
		const left = new AbortController();
		const reading = readProfile(
			{ profile: await goFile(), base: undefined },
			left.signal,
		);
		left.abort(new Error("left"));
		await expect(reading).rejects.toThrow("left");
		expect(stops).toHaveBeenCalledOnce();
	});
});

// Real limits, in the real worker.
describe("a hostile file", () => {
	/** Fields of a protobuf message whose number is under 16, each of bytes. */
	const field = (number: number, bytes: Uint8Array | number[]) => {
		const length = [];
		for (let rest = bytes.length; ; rest >>>= 7) {
			length.push(rest > 127 ? (rest & 127) | 128 : rest);
			if (rest < 128) {
				break;
			}
		}
		return Uint8Array.from([(number << 3) | 2, ...length, ...bytes]);
	};
	const join = (parts: Uint8Array[]) => {
		const joined = new Uint8Array(
			parts.reduce((length, part) => length + part.length, 0),
		);
		let at = 0;
		for (const part of parts) {
			joined.set(part, at);
			at += part.length;
		}
		return joined;
	};
	/** `count` copies of `part` in a row. */
	const repeat = (part: Uint8Array, count: number) => {
		const repeated = new Uint8Array(part.length * count);
		for (let at = 0; at < repeated.length; at += part.length) {
			repeated.set(part, at);
		}
		return repeated;
	};
	const text = new TextEncoder();
	const HEAD = join([
		field(1, [0x08, 1, 0x10, 2]),
		...["", "cpu", "nanoseconds"].map((each) => field(6, text.encode(each))),
	]);

	test.each<[string, Uint8Array, string]>([
		["200 megabytes of nothing", new Uint8Array(200_000_000), "too-large"],
		[
			"more samples than the limit",
			join([HEAD, repeat(field(2, [0x10, 1]), 1_000_001)]),
			"too-large",
		],
		[
			"a stack of a million frames",
			join([
				HEAD,
				field(4, [0x08, 1]),
				field(
					2,
					join([Uint8Array.of(0x10, 1), field(1, new Uint8Array(1e6).fill(1))]),
				),
			]),
			"too-deep",
		],
		[
			"a name of a megabyte",
			join([
				HEAD,
				field(6, new Uint8Array(1e6).fill(65)),
				field(5, [0x08, 1, 0x10, 3]),
				field(4, [0x08, 1, 0x22, 2, 0x08, 1]),
				field(2, [0x08, 1, 0x10, 1]),
			]),
			"long-name",
		],
	])("is refused for %s", async (_, bytes, refusal) => {
		const profile = await gzip(bytes as BlobPart);
		expect(profile.size).toBeLessThan(1_000_000);
		expect(await readProfile({ profile, base: undefined })).toEqual({
			refusal,
		});
	});
});
