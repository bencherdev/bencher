import { describe, expect, test } from "vitest";
import { type Flame, fold, type Side, textOf } from "./flame";
import { LIMITS, type Limits, type Refusal, Refused } from "./limits";
import { NONE, type Profile } from "./pprof";
import { flameOf, nodeAt, PERIOD, profileOf } from "./testing";

const samplesOf = ({ time }: Side, node: number) =>
	(time[node] ?? Number.NaN) / PERIOD;

/** Each node as its path of names, with its samples in the profile and in the base. */
const nodes = (flame: Flame) => {
	const path = (node: number): string => {
		const parent = flame.parent[node] ?? -1;
		const name = textOf(flame, node, "name");
		return parent > 0 ? `${path(parent)};${name}` : name;
	};
	return Array.from(flame.parent, (_, node) => [
		path(node),
		samplesOf(flame.own, node),
		...(flame.base ? [samplesOf(flame.base, node)] : []),
	]);
};

const refusal = (run: () => unknown): Refusal | undefined => {
	try {
		run();
		return undefined;
	} catch (error) {
		if (error instanceof Refused) {
			return error.reason;
		}
		throw error;
	}
};

const foldAlone = (profile: Profile, limits: Partial<Limits> = {}) =>
	fold(profile, undefined, { ...LIMITS, ...limits });

describe("one profile", () => {
	test("has its root over the callers, and the widest child first", () => {
		expect(
			nodes(flameOf({ "main;a": 2, "main;b;c": 5, "main;b": 1, other: 1 })),
		).toEqual([
			["", 9],
			["main", 8],
			["main;b", 6],
			["main;b;c", 5],
			["main;a", 2],
			["other", 1],
		]);
	});

	test("ends each node where the last thing it called ends", () => {
		const flame = flameOf({ "main;a": 2, "main;b;c": 5, other: 1 });
		expect([...flame.end]).toEqual([6, 5, 4, 4, 5, 6]);
		expect([...flame.depth]).toEqual([0, 1, 2, 3, 2, 1]);
	});

	test("keeps recursion as a frame in itself", () => {
		expect(nodes(flameOf({ "main;f;f;f": 1, "main;f": 1 }))).toEqual([
			["", 2],
			["main", 2],
			["main;f", 2],
			["main;f;f", 1],
			["main;f;f;f", 1],
		]);
	});

	test("joins one function's lines, and says the first and the last", () => {
		const flame = flameOf({ "main:3;f:20": 1, "main:9;f:12": 1, "main;f": 1 });
		expect(nodes(flame)).toEqual([
			["", 3],
			["main", 3],
			["main;f", 3],
		]);
		expect([...flame.firstLine]).toEqual([0, 3, 12]);
		expect([...flame.lastLine]).toEqual([0, 9, 20]);
	});

	test("keeps functions of one name in two binaries apart", () => {
		const flame = flameOf({ "libc.so!read": 2, "app!read": 1 });
		expect([1, 2].map((node) => textOf(flame, node, "binary"))).toEqual([
			"libc.so",
			"app",
		]);
	});

	test("draws a location's inlined lines as frames, the innermost as the leaf", () => {
		const profile = profileOf({ "outer;x": 4 });
		// Row 0 of the locations is `x`: it now holds `callee` inlined into `middle`.
		const inlined: Profile = {
			...profile,
			lineStarts: Uint32Array.of(0, 2, 3),
			lineFunctions: Uint32Array.of(0, 1, 2),
			lineNumbers: Uint32Array.of(1, 2, 3),
			functions: ["callee", "middle", "outer"].map((name) => ({
				name,
				file: "",
			})),
		};
		expect(nodes(foldAlone(inlined)).map(([path]) => path)).toEqual([
			"",
			"outer",
			"outer;middle",
			"outer;middle;callee",
		]);
	});

	test("joins every address of a binary that no function names", () => {
		const profile = profileOf({ "main;x": 1, "main;y": 2 });
		const [x, main] = [0, 1];
		const stripped: Profile = {
			...profile,
			lineStarts: Uint32Array.of(0, 0, 1, 2),
			lineFunctions: Uint32Array.of(main, NONE),
			lineNumbers: Uint32Array.of(0, 0),
		};
		expect(profile.functions[x]?.name).toBe("x");
		expect(nodes(foldAlone(stripped))).toEqual([
			["", 3],
			["main", 3],
			["main;", 3],
		]);
	});

	test("shows no name that would reorder the text beside it", () => {
		const types = [
			{ type: "wait\u202es", unit: "count" },
			{ type: "wall\u202e", unit: "nanoseconds" },
		];
		const flame = foldAlone(profileOf({ "a\u202eb": 1 }, { types }));
		expect(textOf(flame, 1, "name")).toBe("a\\u{202e}b");
		expect(flame.clock).toBe("wall\\u{202e}");
		expect(flame.counted).toBe("wait\\u{202e}s");
	});

	// They share a frame, which can name only one of the files.
	test("takes no line from another file's function of the same name", () => {
		const profile = profileOf({ "f:10": 1, "g:90": 1 });
		const flame = foldAlone({
			...profile,
			functions: ["a.rs", "b.rs"].map((file) => ({ name: "f", file })),
		});
		expect(nodes(flame)).toEqual([
			["", 2],
			["f", 2],
		]);
		expect(textOf(flame, 1, "file")).toBe("a.rs");
		expect([flame.firstLine[1], flame.lastLine[1]]).toEqual([10, 10]);
	});
});

describe("the time of a sample", () => {
	const samples = { type: "samples", unit: "count" };
	const cpu = { type: "cpu", unit: "nanoseconds" };
	const timed = (over: Partial<Profile>) => {
		const flame = foldAlone(profileOf({ a: 1 }, over));
		return [flame.clock, flame.own.time[0], flame.own.count];
	};

	test.each<[string, Partial<Profile>, [string, number, number]]>([
		["the CPU value", {}, ["cpu", PERIOD, 1]],
		[
			"the count times the period, when it is counted alone",
			{ types: [samples], values: Float64Array.of(3), period: 100 },
			["cpu", 300, 3],
		],
		[
			"the CPU value, and as many samples as it holds periods",
			{ types: [cpu], values: Float64Array.of(300), period: 100 },
			["cpu", 300, 3],
		],
		[
			"the CPU's before the wall's",
			{
				types: [samples, cpu, { type: "wall", unit: "nanoseconds" }],
				values: Float64Array.of(1, 40, 90),
			},
			["cpu", 40, 1],
		],
		[
			"the wall's when it is the only one, in its unit",
			{
				types: [samples, { type: "wall", unit: "microseconds" }],
				values: Float64Array.of(2, 90),
			},
			["wall", 90_000, 2],
		],
		[
			"in a unit, and not in one that only an object has",
			{
				types: [
					{ type: "wall", unit: "nanoseconds" },
					{ type: "cost", unit: "toString" },
				],
				values: Float64Array.of(70, 5),
				period: 0,
			},
			["wall", 70, 1],
		],
		[
			"a wait's, which the file counts as something else than samples",
			{
				types: [
					{ type: "contentions", unit: "count" },
					{ type: "delay", unit: "nanoseconds" },
				],
				values: Float64Array.of(900, 5_000),
			},
			["delay", 5_000, 900],
		],
	])("is %s", (_, over, expected) => {
		expect(timed(over)).toEqual(expected);
	});

	test.each<[string, Partial<Profile>, Refusal]>([
		[
			"counts only bytes",
			{
				types: [{ type: "inuse_space", unit: "bytes" }],
				values: Float64Array.of(1),
				periodType: { type: "space", unit: "bytes" },
			},
			"no-time",
		],
		["has negative times", { values: Float64Array.of(1, -1) }, "no-time"],
		["has no samples", { values: new Float64Array() }, "empty"],
		["has only samples of no time", { values: new Float64Array(2) }, "empty"],
		[
			"holds more time than a number does exactly",
			{ values: Float64Array.of(1, 2 ** 53) },
			"too-large",
		],
	])("is refused when the profile %s", (_, over, reason) => {
		expect(refusal(() => foldAlone(profileOf({ a: 1 }, over)))).toBe(reason);
	});
});

describe("a profile and its base", () => {
	test("join by function, and keep what only one of them ran", () => {
		expect(
			nodes(
				flameOf(
					{ "main;kept": 5, "main;added": 2 },
					{ "main;kept": 4, "main;removed": 9 },
				),
			),
		).toEqual([
			["", 7, 13],
			["main", 7, 13],
			["main;kept", 5, 4],
			["main;removed", 0, 9],
			["main;added", 2, 0],
		]);
	});

	test("join a function whose lines and whose binary's directory moved", () => {
		const own = profileOf({ "f:10": 1 });
		const base = profileOf({ "f:90": 1 }, { binaries: ["/tmp/build7/app"] });
		const flame = fold(own, base, LIMITS);
		expect(nodes(flame)).toEqual([
			["", 1, 1],
			["f", 1, 1],
		]);
		expect([flame.firstLine[1], flame.lastLine[1]]).toEqual([10, 10]);
	});

	const ownHash = "sums-e639bd88f495bc0e";
	const baseHash = "sums-fc1339f9ce1d3e3c";
	const binaries = (flame: Flame) =>
		Array.from(flame.parent, (_, node) => textOf(flame, node, "binary"));

	test("join a program that Cargo gave another hash, and show each its own name", () => {
		const flame = flameOf(
			{
				[`${ownHash}!main;${ownHash}!sum`]: 5,
				[`${ownHash}!main;libc.so!`]: 1,
			},
			{
				[`${baseHash}!main;${baseHash}!sum`]: 4,
				[`${baseHash}!main;${baseHash}!gone`]: 1,
			},
		);
		expect(nodes(flame)).toEqual([
			["", 6, 5],
			["main", 6, 5],
			["main;sum", 5, 4],
			["main;", 1, 0],
			["main;gone", 0, 1],
		]);
		expect(binaries(flame)).toEqual([
			"",
			ownHash,
			ownHash,
			"libc.so",
			baseHash,
		]);
	});

	test("join what no function names in a program that Cargo gave another hash", () => {
		const flame = flameOf({ [`${ownHash}!`]: 3 }, { [`${baseHash}!`]: 2 });
		expect(nodes(flame)).toEqual([
			["", 3, 2],
			["", 3, 2],
		]);
		expect(binaries(flame)).toEqual(["", ownHash]);
	});

	test("join a program with a hash from Cargo and the same one without", () => {
		const flame = flameOf({ [`${ownHash}!f`]: 2 }, { "sums!f": 1 });
		expect(nodes(flame)).toEqual([
			["", 2, 1],
			["f", 2, 1],
		]);
	});

	test.each([
		["15 digits", "sums-e639bd88f495bc0", "sums-fc1339f9ce1d3e3"],
		["17 digits", "sums-e639bd88f495bc0e1", "sums-fc1339f9ce1d3e3c1"],
		["upper case", "sums-E639BD88F495BC0E", "sums-FC1339F9CE1D3E3C"],
		["no hyphen", "sumse639bd88f495bc0e", "sumsfc1339f9ce1d3e3c"],
		["a letter past f", "sums-g639bd88f495bc0e", "sums-gc1339f9ce1d3e3c"],
		["a hash in the middle", `${ownHash}-run`, `${baseHash}-run`],
		["another program", ownHash, "means-e639bd88f495bc0e"],
		["nothing before the hash", "-e639bd88f495bc0e", ""],
	])("keep apart programs whose names have %s", (_, own, base) => {
		const flame = flameOf({ [`${own}!f`]: 2 }, { [`${base}!f`]: 1 });
		expect(nodes(flame)).toEqual([
			["", 2, 1],
			["f", 2, 0],
			["f", 0, 1],
		]);
	});

	test("take the lines of the base where only it ran", () => {
		const flame = flameOf({ "a:1": 1 }, { "a:2": 1, "b:3": 1 });
		expect(flame.firstLine[nodeAt(flame, "b")]).toBe(3);
	});

	test("are refused when one is of the CPU and the other of the wall", () => {
		const wall = profileOf(
			{ a: 1 },
			{
				types: [{ type: "wall", unit: "nanoseconds" }],
				values: Float64Array.of(1),
			},
		);
		expect(refusal(() => fold(profileOf({ a: 1 }), wall, LIMITS))).toBe(
			"other-clock",
		);
	});
});

describe("a profile over a limit", () => {
	test("is drawn at the deepest stack allowed and refused past it", () => {
		const profile = profileOf({ "a;b;c": 1 });
		expect(foldAlone(profile, { depth: 3 }).depth.at(-1)).toBe(3);
		expect(refusal(() => foldAlone(profile, { depth: 2 }))).toBe("too-deep");
	});

	test("is drawn with the most nodes allowed and refused past them", () => {
		const profile = profileOf({ "a;b": 1, "a;c": 1 });
		expect(foldAlone(profile, { nodes: 3 }).parent).toHaveLength(4);
		expect(refusal(() => foldAlone(profile, { nodes: 2 }))).toBe("too-large");
	});

	test("counts the inlined frames of every sample", () => {
		const profile = profileOf({ "a;b": 1, "a;c": 1 });
		expect(refusal(() => foldAlone(profile, { frames: 4 }))).toBeUndefined();
		expect(refusal(() => foldAlone(profile, { frames: 3 }))).toBe("too-large");
	});

	test("counts its names as they are shown, each once", () => {
		// `a`, the line break as `\u{a}`, `app`, and `src/main.rs`.
		const profile = profileOf({ "a;\n;a": 1 });
		expect(refusal(() => foldAlone(profile, { text: 20 }))).toBeUndefined();
		expect(refusal(() => foldAlone(profile, { text: 19 }))).toBe("too-large");
	});

	test("grows past its first room with every node in place", () => {
		const stacks = Object.fromEntries(
			Array.from({ length: 9_000 }, (_, row) => [
				`main;f${row % 97};g${row}`,
				1,
			]),
		);
		const flame = flameOf(stacks);
		expect(flame.parent).toHaveLength(1 + 1 + 97 + 9_000);
		expect(samplesOf(flame.own, 1)).toBe(9_000);
	});
});
