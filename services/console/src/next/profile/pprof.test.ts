import { readFileSync } from "node:fs";
import { gunzipSync } from "node:zlib";
import {
	emptyTableToken,
	Function as PprofFunction,
	Label,
	Line,
	Location,
	Mapping,
	Profile as PprofProfile,
	Sample,
	StringTable,
	ValueType,
} from "pprof-format";
import { describe, expect, test } from "vitest";
import { fold } from "./flame";
import { LIMITS, type Limits, type Refusal, Refused } from "./limits";
import { NONE, type Profile, readPprof } from "./pprof";
import { nodeAt, randomOf } from "./testing";

const read = (bytes: Uint8Array, limits: Partial<Limits> = {}) =>
	readPprof(bytes, { ...LIMITS, ...limits });

/** What a read refuses for; any other error is a fault of the reader and fails the test. */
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

/** The profile's samples with every id followed: each stack leaf first, a location with its inlined lines as one. */
const samplesOf = (profile: Profile) =>
	Array.from({ length: profile.stackStarts.length - 1 }, (_, sample) => ({
		values: [
			...profile.values.subarray(
				sample * profile.types.length,
				(sample + 1) * profile.types.length,
			),
		],
		stack: [
			...profile.stacks.subarray(
				profile.stackStarts[sample],
				profile.stackStarts[sample + 1],
			),
		].map((location) => ({
			binary: profile.binaries[location],
			lines: Array.from(
				{
					length:
						(profile.lineStarts[location + 1] ?? 0) -
						(profile.lineStarts[location] ?? 0),
				},
				(_, line) => {
					const at = (profile.lineStarts[location] ?? 0) + line;
					const called = profile.lineFunctions[at] ?? NONE;
					return {
						name: profile.functions[called]?.name,
						file: profile.functions[called]?.file,
						line: profile.lineNumbers[at],
					};
				},
			),
		})),
	}));

interface Written {
	/** The ids, far past what a JavaScript number holds. */
	id?: (row: number) => bigint;
	stacks?: {
		locations: number[];
		values: (number | bigint)[];
		/** What the samples were taken for, as a request's name, which no graph shows. */
		labels?: Record<string, string>;
	}[];
	comments?: string[];
	/** The first string of the table. */
	first?: string;
	over?: Record<string, unknown>;
}

/** A small profile as pprof-format writes it: `work` runs `step`, which `inner` is inlined into, in one binary, and an address no function names is in another. */
const written = ({
	id = (row) => BigInt(row + 1),
	stacks = [
		{ locations: [0, 1], values: [3, 30] },
		{ locations: [2, 1], values: [1, 10] },
	],
	comments = [],
	first = "",
	over = {},
}: Written = {}): Uint8Array => {
	const stringTable = new StringTable(emptyTableToken);
	stringTable.dedup(first);
	const text = (value: string) => stringTable.dedup(value);
	return new PprofProfile({
		sampleType: [
			new ValueType({ type: text("samples"), unit: text("count") }),
			new ValueType({ type: text("cpu"), unit: text("nanoseconds") }),
		],
		sample: stacks.map(
			({ locations, values, labels = {} }) =>
				new Sample({
					locationId: locations.map(id),
					value: values,
					label: Object.entries(labels).map(
						([key, value]) => new Label({ key: text(key), str: text(value) }),
					),
				}),
		),
		mapping: [
			new Mapping({ id: id(0), filename: text("/bin/app") }),
			new Mapping({ id: id(1), filename: text("/lib/libc.so") }),
		],
		location: [
			new Location({
				id: id(0),
				mappingId: id(0),
				line: [
					new Line({ functionId: id(0), line: 7 }),
					new Line({ functionId: id(1), line: 21 }),
				],
			}),
			new Location({
				id: id(1),
				mappingId: id(0),
				line: [new Line({ functionId: id(2), line: 90 })],
			}),
			new Location({
				id: id(2),
				mappingId: id(1),
				address: 0xffffffff81000000n,
			}),
		],
		function: ["inner", "step", "work"].map(
			(name, row) =>
				new PprofFunction({
					id: id(row),
					name: text(name),
					systemName: text(`_${name}`),
					filename: text("src/app.rs"),
				}),
		),
		stringTable,
		durationNanos: 5_000_000_000,
		periodType: new ValueType({ type: text("cpu"), unit: text("nanoseconds") }),
		period: 10,
		comment: comments.map(text),
		...over,
	}).encode();
};

/** A field of a message by hand, for what pprof-format does not write. */
const field = (number: number, content: bigint | Uint8Array): Uint8Array =>
	typeof content === "bigint"
		? join(varint(BigInt(number << 3)), varint(content))
		: join(
				varint(BigInt((number << 3) | 2)),
				varint(BigInt(content.length)),
				content,
			);

const varint = (value: bigint): Uint8Array => {
	const bytes: number[] = [];
	for (let rest = BigInt.asUintN(64, value); ; rest >>= 7n) {
		if (rest < 128n) {
			return Uint8Array.from([...bytes, Number(rest)]);
		}
		bytes.push(Number(rest & 127n) | 128);
	}
};

const join = (...parts: Uint8Array[]): Uint8Array =>
	Uint8Array.from(parts.flatMap((part) => [...part]));

/** Fields that no profile has, one of each kind of field there is. */
const UNKNOWN = join(
	field(99, 2n ** 64n - 1n),
	field(99, new Uint8Array(300).fill(0xff)),
	varint(BigInt((99 << 3) | 1)),
	new Uint8Array(8).fill(0xff),
	varint(BigInt((99 << 3) | 5)),
	new Uint8Array(4).fill(0xff),
);

const SAMPLES = [
	{
		values: [3, 30],
		stack: [
			{
				binary: "/bin/app",
				lines: [
					{ name: "inner", file: "src/app.rs", line: 7 },
					{ name: "step", file: "src/app.rs", line: 21 },
				],
			},
			{
				binary: "/bin/app",
				lines: [{ name: "work", file: "src/app.rs", line: 90 }],
			},
		],
	},
	{
		values: [1, 10],
		stack: [
			{ binary: "/lib/libc.so", lines: [] },
			{
				binary: "/bin/app",
				lines: [{ name: "work", file: "src/app.rs", line: 90 }],
			},
		],
	},
];

describe("a file pprof-format wrote", () => {
	test("keeps its stacks, inlined frames, functions, files, and lines", () => {
		const profile = read(written());
		expect(samplesOf(profile)).toEqual(SAMPLES);
		expect(profile.types).toEqual([
			{ type: "samples", unit: "count" },
			{ type: "cpu", unit: "nanoseconds" },
		]);
		expect(profile.period).toBe(10);
		expect(profile.periodType).toEqual({ type: "cpu", unit: "nanoseconds" });
		expect(profile.duration).toBe(5_000_000_000);
		expect(profile.lost).toBeUndefined();
	});

	// As doubles, all of these ids are one number.
	test("tells apart ids that differ only in their last bit of 64", () => {
		const id = (row: number) => 0xffff_ffff_ffff_fff0n + BigInt(row);
		expect(samplesOf(read(written({ id })))).toEqual(SAMPLES);
	});

	test("tells an id from another 2^32 above it", () => {
		const id = (row: number) => (BigInt(row) << 32n) + 1n;
		expect(samplesOf(read(written({ id })))).toEqual(SAMPLES);
	});

	test("is read past its labels, and past any field it does not know", () => {
		const stacks = [
			{
				locations: [0, 1],
				values: [3, 30],
				labels: { request: "/v0/projects", thread: "worker-7" },
			},
			{ locations: [2, 1], values: [1, 10], labels: { request: "/" } },
		];
		const bytes = join(UNKNOWN, written({ stacks }), UNKNOWN);
		expect(samplesOf(read(bytes))).toEqual(SAMPLES);
	});

	test("names a function without a name as its binary does", () => {
		const over = {
			function: [0, 1, 2].map(
				(row) => new PprofFunction({ id: BigInt(row + 1), systemName: 1 }),
			),
		};
		const { functions } = read(written({ over }));
		expect(functions.map(({ name }) => name)).toEqual(Array(3).fill("samples"));
	});

	test("reads a negative value as one, and a negative line as none", () => {
		const bytes = join(
			written({ stacks: [] }),
			field(4, join(field(1, 9n), field(4, join(field(1, 1n), field(2, -7n))))),
			field(2, join(field(1, 9n), field(2, -5n), field(2, -50n))),
		);
		const [sample] = samplesOf(read(bytes));
		expect(sample?.values).toEqual([-5, -50]);
		expect(sample?.stack[0]?.lines[0]?.line).toBe(0);
	});

	test("tells apart two names that differ by a byte order mark", () => {
		const bytes = join(
			field(6, new Uint8Array()),
			field(6, new TextEncoder().encode("\ufefffoo")),
			field(6, new TextEncoder().encode("foo")),
			field(5, join(field(1, 1n), field(2, 1n))),
			field(5, join(field(1, 2n), field(2, 2n))),
		);
		expect(read(bytes).functions.map(({ name }) => name)).toEqual([
			"\ufefffoo",
			"foo",
		]);
	});

	// Kills a count past what a JavaScript number holds exactly, which would be read as another one.
	test.each([
		[["built by hand", "lost_samples: 12"], 12],
		[["lost_samples: 9007199254740993"], undefined],
	])("reads the lost samples of %j as %s", (comments, expected) => {
		expect(read(written({ comments })).lost).toBe(expected);
	});

	// Kills a file whose failed command goes unread, and one said to have failed
	// by a comment of something else.
	test.each([
		[["lost_samples: 0", "exit_code: 139"], 139],
		[["exit_code: 0"], 0],
		[["built with exit_code: 3"], undefined],
		[["exit_code: 3 of 4"], undefined],
		[[], undefined],
	])("reads how the command ended from %j", (comments, expected) => {
		expect(read(written({ comments })).exitCode).toBe(expected);
	});

	test("refuses a value no JavaScript number holds exactly", () => {
		const values = [1, 2n ** 53n + 1n];
		expect(
			refusal(() => read(written({ stacks: [{ locations: [0], values }] }))),
		).toBe("too-large");
	});
});

// Two seconds of a program that hashes a text with `mix` inlined into `hash`, counts words in it, and calls `fib` on itself.
describe("a file Go's pprof wrote", () => {
	const FILE = new URL("./fixtures/go.pprof", import.meta.url);

	// The numbers are what `go tool pprof -top` and `-raw` say of the same file.
	test("holds what Go's own reader finds in it", () => {
		const profile = read(gunzipSync(readFileSync(FILE)));
		expect(profile.types).toEqual([
			{ type: "samples", unit: "count" },
			{ type: "cpu", unit: "nanoseconds" },
		]);
		expect(profile.period).toBe(10_000_000);

		const flame = fold(profile, undefined, LIMITS);
		const main = "runtime.main;main.main";
		const seconds = (path: string) =>
			(flame.own.time[nodeAt(flame, path)] ?? 0) / 1e9;
		expect(
			["", main, `${main};main.hash`, `${main};main.hash;main.mix`].map(
				seconds,
			),
		).toEqual([2, 2, 1.94, 0.24]);
		expect(seconds(`${main};main.fib`)).toBe(0.04);
		expect(seconds(`${main};main.count;strings.Count;strings.Index`)).toBe(
			0.01,
		);
		expect([
			flame.firstLine[nodeAt(flame, main)],
			flame.lastLine[nodeAt(flame, main)],
		]).toEqual([48, 51]);
	});
});

// A second of the same work under `pprof.Do` with 2 labels, and half a second with none.
test("a file Go's pprof wrote with labels holds what its own reader finds", () => {
	const bytes = readFileSync(
		new URL("./fixtures/go-labels.pprof", import.meta.url),
	);
	const flame = fold(read(gunzipSync(bytes)), undefined, LIMITS);
	const main = "runtime.main;main.main";
	const labeled = `${main};runtime/pprof.Do;main.main.func2;main.main.func1`;
	expect(
		[
			"",
			`${main};main.main.func1`,
			labeled,
			`${labeled};main.hash;main.mix`,
		].map((path) => (flame.own.time[nodeAt(flame, path)] ?? 0) / 1e9),
	).toEqual([1.5, 0.5, 1, 0.08]);
});

describe("a file that is not whole", () => {
	test.each<[string, Record<string, unknown>]>([
		["has a sample of a location it does not have", { location: [] }],
		["has a line of a function it does not have", { function: [] }],
		["has a location in a binary it does not have", { mapping: [] }],
	])("is refused when it %s", (_, over) => {
		expect(refusal(() => read(written({ over })))).toBe("damaged");
	});

	test.each<[string, Uint8Array]>([
		["a location with the id 0", field(4, field(1, 0n))],
		["a location with no id", field(4, field(3, 1n))],
		[
			"a number of more than 10 bytes",
			join(varint(99n << 3n), new Uint8Array(10).fill(0x80), Uint8Array.of(1)),
		],
	])("is refused when it has %s", (_, bytes) => {
		expect(refusal(() => read(join(written(), bytes)))).toBe("damaged");
	});

	test.each([
		["fewer", [1]],
		["more", [1, 10, 100]],
	])("is refused when a sample has %s values than kinds", (_, values) => {
		const stacks = [{ locations: [0], values }];
		expect(refusal(() => read(written({ stacks })))).toBe("damaged");
	});

	test("is refused when its strings do not start with the empty one", () => {
		expect(refusal(() => read(written({ first: "main" })))).toBe("damaged");
	});

	test.each([2n, 5n])("is refused when every location has the id %s", (id) => {
		expect(refusal(() => read(written({ id: () => id })))).toBe("damaged");
	});

	test("is refused wherever it is cut, or reads as whole messages", () => {
		const bytes = written();
		const ends = new Set<string | undefined>();
		for (let end = 0; end < bytes.length; end++) {
			ends.add(refusal(() => read(bytes.subarray(0, end))));
		}
		// A cut between two fields leaves a file that is well formed; most still miss a table.
		expect([...ends].filter((each) => each !== undefined)).toEqual(["damaged"]);
	});

	// A changed byte can still leave a profile, so what is read must hold together.
	test("never breaks the reader or the tree when its bytes are changed", () => {
		const random = randomOf(7);
		const bytes = written({
			stacks: Array.from({ length: 40 }, (_, row) => ({
				locations: [row % 3, 1, 1],
				values: [row, 10 * row],
			})),
		});
		const reasons = new Map<string, number>();
		for (let run = 0; run < 20_000; run++) {
			const changed = bytes.slice(0, bytes.length - Math.floor(random() * 3));
			for (let change = 0; change <= run % 4; change++) {
				changed[Math.floor(random() * changed.length)] = Math.floor(
					random() * 256,
				);
			}
			const reason = refusal(() => {
				const flame = fold(read(changed), undefined, LIMITS);
				const { parent, own } = flame;
				for (let node = 1; node < parent.length; node++) {
					const above = parent[node] ?? -1;
					expect(above).toBeLessThan(node);
					expect(own.time[node]).toBeLessThanOrEqual(own.time[above] ?? 0);
				}
			});
			reasons.set(reason ?? "drawn", (reasons.get(reason ?? "drawn") ?? 0) + 1);
		}
		expect(reasons.get("damaged")).toBeGreaterThan(1_000);
		expect(reasons.get("drawn")).toBeGreaterThan(500);
	});
});

describe("a file over a limit", () => {
	test.each<[keyof Limits, number, Refusal]>([
		["samples", 2, "too-large"],
		["locations", 3, "too-large"],
		["lines", 3, "too-large"],
		["functions", 3, "too-large"],
		["mappings", 2, "too-large"],
		["frames", 4, "too-large"],
		["kinds", 2, "too-large"],
		["values", 4, "too-large"],
		["strings", 14, "too-large"],
		// The strings it uses, without the functions' other names.
		["text", 69, "too-large"],
		["name", 12, "long-name"],
	])("is read at its last %s and refused past it", (limit, last, reason) => {
		const bytes = written();
		expect(refusal(() => read(bytes, { [limit]: last }))).toBeUndefined();
		expect(refusal(() => read(bytes, { [limit]: last - 1 }))).toBe(reason);
	});
});

test("reads every random profile as pprof-format wrote it", () => {
	const random = randomOf(11);
	const below = (count: number) => Math.floor(random() * count);
	for (let run = 0; run < 300; run++) {
		const high = BigInt(below(2 ** 31)) << 33n;
		const stacks = Array.from({ length: 1 + below(30) }, () => ({
			locations: Array.from({ length: below(6) }, () => below(3)),
			values: [below(1000), below(2 ** 31) * 2 ** 21],
			labels: Object.fromEntries(
				Array.from({ length: below(4) }, (_, label) => [
					`label ${label}`,
					"x".repeat(below(300)),
				]),
			),
		}));
		const profile = read(
			join(
				UNKNOWN.subarray(0, below(2) * UNKNOWN.length),
				written({ id: (row) => high + BigInt(row + 1), stacks }),
			),
		);
		expect(
			samplesOf(profile).map(({ values, stack }) => ({
				values,
				stack: stack.map(({ lines }) => lines[0]?.name),
			})),
		).toEqual(
			stacks.map(({ locations, values }) => ({
				values,
				stack: locations.map((row) => ["inner", "work", undefined][row]),
			})),
		);
	}
});
