import { type Flame, fold, textOf } from "./flame";
import { LIMITS } from "./limits";
import type { Profile } from "./pprof";

/** 997 samples a second, as nanoseconds between two. */
export const PERIOD = 1_003_009;

/**
 * A CPU profile from its stacks: `{ "main;parse": 40 }` is 40 samples in
 * `parse` under `main`. A frame may say its binary, `libc.so!read`, and its
 * line, `parse:12`.
 */
export const profileOf = (
	stacks: Readonly<Record<string, number>>,
	over: Partial<Profile> = {},
): Profile => {
	const { period = PERIOD } = over;
	const names: string[] = [];
	const rows = new Map<string, number>();
	const row = (frame: string) => {
		const known = rows.get(frame);
		if (known !== undefined) {
			return known;
		}
		rows.set(frame, names.length);
		return names.push(frame) - 1;
	};
	const samples = Object.entries(stacks).map(([stack, count]) => ({
		// Leaf first, as pprof has it.
		stack: stack === "" ? [] : stack.split(";").reverse().map(row),
		count,
	}));
	const parts = names.map((frame) => {
		const [, binary = "app", name = "", line = "0"] =
			/^(?:(.*)!)?(.*?)(?::(\d+))?$/s.exec(frame) ?? [];
		return { binary, name, line: Number(line) };
	});
	const starts = [0];
	for (const { stack } of samples) {
		starts.push((starts.at(-1) ?? 0) + stack.length);
	}
	return {
		types: [
			{ type: "samples", unit: "count" },
			{ type: "cpu", unit: "nanoseconds" },
		],
		values: Float64Array.from(
			samples.flatMap(({ count }) => [count, count * period]),
		),
		stackStarts: Uint32Array.from(starts),
		stacks: Uint32Array.from(samples.flatMap(({ stack }) => stack)),
		lineStarts: Uint32Array.from({ length: names.length + 1 }, (_, at) => at),
		lineFunctions: Uint32Array.from(names, (_, at) => at),
		lineNumbers: Uint32Array.from(parts, ({ line }) => line),
		binaries: parts.map(({ binary }) => `/usr/bin/${binary}`),
		functions: parts.map(({ name }) => ({ name, file: "src/main.rs" })),
		period,
		periodType: { type: "cpu", unit: "nanoseconds" },
		duration: 10e9,
		lost: undefined,
		exitCode: undefined,
		text: 0,
		...over,
	};
};

export const flameOf = (
	own: Readonly<Record<string, number>>,
	base?: Readonly<Record<string, number>>,
): Flame => fold(profileOf(own), base && profileOf(base), LIMITS);

/** A gzipped pprof whose writer also says how its command ended. */
export const endedWith = async (
	file: Blob,
	exitCode: number,
): Promise<Blob> => {
	const bytes = await inflated(file);
	const strings = fieldsOf(bytes).filter(({ field }) => field === STRING);
	const text = new TextEncoder().encode(`exit_code: ${exitCode}`);
	// A message takes more fields at its end: 1 more string, and a comment that is it.
	const more = Uint8Array.of(
		(STRING << 3) | 2,
		text.length,
		...text,
		COMMENT << 3,
		...varint(strings.length),
	);
	return gzipped([bytes, more]);
};

/** A gzipped pprof less its samples, as a command that ends at once leaves it. */
export const withoutSamples = async (file: Blob): Promise<Blob> => {
	const bytes = await inflated(file);
	return gzipped(
		fieldsOf(bytes)
			.filter(({ field }) => field !== SAMPLE)
			.map(({ start, end }) => bytes.subarray(start, end)),
	);
};

const inflated = async (file: Blob) => {
	const stream = file.stream().pipeThrough(new DecompressionStream("gzip"));
	return new Uint8Array(await new Response(stream).arrayBuffer());
};

const gzipped = (parts: Uint8Array<ArrayBuffer>[]) =>
	new Response(
		new Blob(parts).stream().pipeThrough(new CompressionStream("gzip")),
	).blob();

const SAMPLE = 2;
const STRING = 6;
const COMMENT = 13;

const varint = (value: number): number[] =>
	value < 0x80 ? [value] : [(value & 0x7f) | 0x80, ...varint(value >>> 7)];

/** A message's fields, and where each lies in it. */
const fieldsOf = (bytes: Uint8Array) => {
	const fields: { field: number; start: number; end: number }[] = [];
	let at = 0;
	const next = () => {
		let [value, shift, byte] = [0, 0, 0];
		do {
			byte = bytes[at++] as number;
			value += (byte & 0x7f) * 2 ** shift;
			shift += 7;
		} while (byte >= 0x80);
		return value;
	};
	while (at < bytes.length) {
		const start = at;
		const tag = next();
		const value = next();
		at += (tag & 7) === 2 ? value : 0;
		fields.push({ field: tag >>> 3, start, end: at });
	}
	return fields;
};

/** The node at the end of a path of names from the root, `main;parse`. */
export const nodeAt = (flame: Flame, path: string): number => {
	let node = 0;
	for (const name of path === "" ? [] : path.split(";")) {
		const end = flame.end[node] as number;
		let child = node + 1;
		while (child < end && textOf(flame, child, "name") !== name) {
			child = flame.end[child] as number;
		}
		if (child >= end) {
			throw new Error(`No node at ${path}`);
		}
		node = child;
	}
	return node;
};

/** Numbers in [0, 1) that are the same in every run. */
export const randomOf = (seed: number) => {
	let state = seed;
	return () => {
		state = (state + 0x6d2b79f5) | 0;
		let mixed = Math.imul(state ^ (state >>> 15), state | 1);
		mixed ^= mixed + Math.imul(mixed ^ (mixed >>> 7), mixed | 61);
		return ((mixed ^ (mixed >>> 14)) >>> 0) / 2 ** 32;
	};
};
