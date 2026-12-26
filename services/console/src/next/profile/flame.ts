import { type Limits, Refused } from "./limits";
import { shown } from "./name";
import { NONE, type Profile, type ValueType } from "./pprof";

/**
 * The samples of one profile, or of a profile and its base, as one tree: a
 * node is a function under its callers, and node 0 is every sample. Nodes are
 * in the order of a walk from the root, each one's children widest first, so
 * `node + 1` to `end[node]` is all that `node` called.
 */
export interface Flame {
	/** What the time is of, such as `cpu`. */
	clock: string;
	/** What the profile counted, such as `samples`. */
	counted: string;
	/** Every name, once, as it may be shown: those that `functions` points into, and each program's. */
	strings: readonly string[];
	/** The functions, one for each name in each program. */
	functions: Readonly<Record<Text, Uint32Array>>;
	/** Each node's function; -1 for the root. */
	frame: Int32Array;
	/** A number for each node's functions from the root to it, the same in every graph that has them. */
	path: Float64Array;
	parent: Int32Array;
	end: Uint32Array;
	depth: Uint16Array;
	/** The first and the last line that ran in the node, 0 when unknown. */
	firstLine: Uint32Array;
	lastLine: Uint32Array;
	own: Side;
	base: Side | undefined;
}

/** What a function is shown by: its name, its binary's file name, and its source file. */
export type Text = "name" | "binary" | "file";

/** What a node's function is shown by; empty for the root, and for what the file leaves out. */
export const textOf = (flame: Flame, node: number, text: Text): string =>
	flame.strings[
		flame.functions[text][flame.frame[node] as number] ?? EMPTY
	] as string;

/** The row of the empty string. */
const EMPTY = 0;

/** One profile's part of every node. */
export interface Side {
	/** Nanoseconds in the node and all it called. */
	time: Float64Array;
	/** How far chance moves `time`: the square of each sample's nanoseconds, added up. */
	squares: Float64Array;
	/** What was counted in the whole profile. */
	count: number;
	/** Nanoseconds a count stands for, on average. */
	step: number;
	/** The samples the profiler lost. */
	lost: number;
}

/** Folds a profile, and its base when it has one, into one tree. */
export const fold = (
	own: Profile,
	base: Profile | undefined,
	limits: Limits,
): Flame => {
	const clock = clockOf(own);
	const baseClock = base && clockOf(base);
	if (baseClock && baseClock.type !== clock.type) {
		throw new Refused("other-clock");
	}
	const frames = new Frames();
	const tree = new Tree(limits);
	const sides = [addSamples(tree, frames, own, clock, 0, limits)];
	if (base && baseClock) {
		sides.push(addSamples(tree, frames, base, baseClock, 1, limits));
	}
	return walk(tree, frames, limits, clock, sides);
};

/** Which value of a sample is its time, and which its count. */
interface Clock {
	type: string;
	time: (sample: number) => number;
	count: (sample: number) => number;
	/** What the count counts. */
	counted: string;
	/** Whether a timer took what is counted, so each holds about as much time as the next. */
	timer: boolean;
}

/** One side as its samples add up, before its nodes are in order. */
type Sum = Pick<Side, "count" | "step" | "lost">;

const NANOSECONDS: ReadonlyMap<string, number> = new Map([
	["nanoseconds", 1],
	["microseconds", 1e3],
	["milliseconds", 1e6],
	["seconds", 1e9],
]);

const clockOf = (profile: Profile): Clock => {
	const { types, values, period, periodType } = profile;
	if (values.length === 0) {
		throw new Refused("empty");
	}
	const value = (index: number) => (sample: number) =>
		values[sample * types.length + index] as number;
	const sampled = types.findIndex(
		({ type, unit }) =>
			unit === "count" && (type === "samples" || type === "sample"),
	);
	const step = period * (NANOSECONDS.get(periodType?.unit ?? "") ?? 0);
	const timed = timeType(types);
	const factor = NANOSECONDS.get(types[timed]?.unit ?? "") ?? 0;
	if (factor > 0) {
		const valued = value(timed);
		const time = (sample: number) => valued(sample) * factor;
		const other = types.findIndex(({ unit }) => unit === "count");
		const clock = { type: types[timed]?.type ?? "", time };
		if (sampled === -1 && other !== -1) {
			const counted = types[other]?.type ?? "";
			return { ...clock, count: value(other), counted, timer: false };
		}
		return {
			...clock,
			// With no count and no period, a sample stands for one.
			count:
				sampled !== -1
					? value(sampled)
					: (sample) => (step > 0 ? Math.round(time(sample) / step) : 1),
			counted: SAMPLES,
			timer: sampled !== -1 || step > 0,
		};
	}
	if (sampled !== -1 && step > 0) {
		const count = value(sampled);
		return {
			type: periodType?.type ?? "",
			time: (sample) => count(sample) * step,
			count,
			counted: SAMPLES,
			timer: true,
		};
	}
	throw new Refused("no-time");
};

const SAMPLES = "samples";

/** The CPU's time when the samples hold it, else the last time they hold, which is pprof's own default. */
const timeType = (types: readonly ValueType[]): number => {
	const timed = types.map(({ unit }) => NANOSECONDS.has(unit));
	const cpu = types.findIndex(
		({ type }, index) => type === "cpu" && timed[index],
	);
	return cpu === -1 ? timed.lastIndexOf(true) : cpu;
};

const addSamples = (
	tree: Tree,
	frames: Frames,
	profile: Profile,
	clock: Clock,
	side: 0 | 1,
	limits: Limits,
): Sum => {
	const { stackStarts, stacks } = profile;
	const { count, step } = wholeOf(profile, clock);
	const lines = readLines(profile, frames);
	const { starts } = lines;
	// Only the base's own nodes take its lines, since the profile's are the ones to open.
	const taken = tree.length;
	for (let sample = 0; sample + 1 < stackStarts.length; sample++) {
		const first = stackStarts[sample] as number;
		const last = stackStarts[sample + 1] as number;
		const time = clock.time(sample);
		if (time === 0) {
			continue;
		}
		// A row that a timer did not fill evenly may be one long wait.
		const behind = countOf(clock, sample);
		const each = time / behind / step;
		const square =
			clock.timer && each > 1 / UNEVEN && each < UNEVEN
				? time ** 2 / behind
				: time ** 2;
		let depth = 0;
		for (let at = first; at < last; at++) {
			const location = stacks[at] as number;
			depth += (starts[location + 1] as number) - (starts[location] as number);
		}
		if (depth > limits.depth) {
			throw new Refused("too-deep");
		}
		tree.spend(depth);
		let node = 0;
		tree.add(node, side, time, square);
		for (let at = last - 1; at >= first; at--) {
			const location = stacks[at] as number;
			const callee = starts[location] as number;
			for (
				let line = (starts[location + 1] as number) - 1;
				line >= callee;
				line--
			) {
				node = tree.child(node, lines.frames[line] as number);
				tree.add(node, side, time, square);
				if (side === 0 || node >= taken) {
					tree.see(node, lines.numbers[line] as number);
				}
			}
		}
	}
	return { count, step, lost: profile.lost ?? 0 };
};

/** How many times its share a count may hold, up or down, and still be a timer's. */
const UNEVEN = 2;

/** Time that nothing counted is behind is still one count's at most. */
const countOf = (clock: Clock, sample: number): number =>
	Math.max(clock.count(sample), 1);

/** What a profile counted, and the time each stands for. */
const wholeOf = ({ stackStarts }: Profile, clock: Clock) => {
	let [whole, count] = [0, 0];
	for (let sample = 0; sample + 1 < stackStarts.length; sample++) {
		const time = clock.time(sample);
		if (time < 0) {
			throw new Refused("no-time");
		}
		if (time > 0) {
			whole += time;
			count += countOf(clock, sample);
		}
	}
	if (whole === 0) {
		throw new Refused("empty");
	}
	if (whole > Number.MAX_SAFE_INTEGER) {
		throw new Refused("too-large");
	}
	return { count, step: whole / count };
};

/** Each location's lines as frames; a location without a line has one, with no name. */
const readLines = (profile: Profile, frames: Frames) => {
	const { lineStarts, lineFunctions, lineNumbers, binaries, functions } =
		profile;
	const starts = new Uint32Array(lineStarts.length);
	const bare = binaries.reduce(
		(count, _, location) =>
			count + (lineStarts[location] === lineStarts[location + 1] ? 1 : 0),
		0,
	);
	const found = new Uint32Array(lineFunctions.length + bare);
	const numbers = new Uint32Array(found.length);
	let next = 0;
	binaries.forEach((binary, location) => {
		const first = lineStarts[location] as number;
		const last = lineStarts[location + 1] as number;
		if (first === last) {
			found[next++] = frames.row("", binary, "");
		}
		for (let line = first; line < last; line++) {
			const row = lineFunctions[line] as number;
			const called = row === NONE ? undefined : functions[row];
			const file = called?.file ?? "";
			const frame = frames.row(called?.name ?? "", binary, file);
			found[next] = frame;
			// Two functions of one name in two files share a frame, whose lines are of its own file.
			numbers[next] = frames.isOf(frame, file)
				? (lineNumbers[line] as number)
				: 0;
			next++;
		}
		starts[location + 1] = next;
	});
	return { starts, frames: found, numbers };
};

/** The functions of both profiles, one for each name in each program. */
class Frames {
	readonly strings: string[] = [""];
	readonly functions: Record<Text, number[]> = {
		name: [],
		binary: [],
		file: [],
	};
	/** Each function's program, which its binary is a build of. */
	readonly programs: number[] = [];
	private readonly texts = new Map<string, number>([["", EMPTY]]);
	private readonly rows = new Map<number, number>();

	row(name: string, binary: string, file: string): number {
		const { functions } = this;
		// Two builds of a binary rarely share a directory, so its file name stands for it.
		const fileName = binary.slice(binary.lastIndexOf("/") + 1);
		const program = this.text(programOf(fileName));
		const named = this.text(name);
		const key = named * 2 ** 26 + program;
		const known = this.rows.get(key);
		if (known !== undefined) {
			return known;
		}
		this.rows.set(key, functions.name.length);
		functions.name.push(named);
		functions.binary.push(this.text(fileName));
		this.programs.push(program);
		return functions.file.push(this.text(file)) - 1;
	}

	/** Whether `file` is the one the function was first seen in. */
	isOf(row: number, file: string): boolean {
		return this.strings[this.functions.file[row] as number] === file;
	}

	private text(text: string): number {
		const known = this.texts.get(text);
		if (known !== undefined) {
			return known;
		}
		this.texts.set(text, this.strings.length);
		return this.strings.push(text) - 1;
	}
}

/** A binary's file name less the hash that Cargo ends a benchmark's with, which changes with a dependency's version. */
const programOf = (fileName: string): string =>
	CARGO_HASH.test(fileName.slice(-18)) ? fileName.slice(0, -17) : fileName;

/** The hash at the end of a name, and the character before it, since a hash alone names no program. */
const CARGO_HASH = /^.-[0-9a-f]{16}$/s;

/** The tree while samples are added, its nodes in the order they were first seen. */
class Tree {
	length = 1;
	parent = new Int32Array(ROOM);
	frame = new Int32Array(ROOM);
	firstLine = new Uint32Array(ROOM);
	lastLine = new Uint32Array(ROOM);
	time = [new Float64Array(ROOM), new Float64Array(ROOM)];
	squares = [new Float64Array(ROOM), new Float64Array(ROOM)];
	/** Finds a node by its parent and frame: open addressing, never over half full. */
	private slots = new Uint32Array(2 * ROOM);

	/** Frames of the stacks walked so far, in the profile and its base. */
	private walked = 0;

	constructor(private readonly limits: Limits) {
		this.parent[0] = -1;
		this.frame[0] = -1;
	}

	/** The node of `frame` under `parent`, made when it is new. */
	child(parent: number, frame: number): number {
		const mask = this.slots.length - 1;
		let slot = slotOf(parent, frame) & mask;
		for (;;) {
			const node = this.slots[slot] as number;
			if (node === 0) {
				break;
			}
			if (this.parent[node] === parent && this.frame[node] === frame) {
				return node;
			}
			slot = (slot + 1) & mask;
		}
		const node = this.length;
		if (node > this.limits.nodes) {
			throw new Refused("too-large");
		}
		this.length++;
		if (node === this.parent.length) {
			this.grow();
			this.parent[node] = parent;
			this.frame[node] = frame;
			this.place(node);
		} else {
			this.parent[node] = parent;
			this.frame[node] = frame;
			this.slots[slot] = node;
		}
		return node;
	}

	/** Counts a stack that is about to be walked. */
	spend(frames: number): void {
		this.walked += frames;
		if (this.walked > this.limits.frames) {
			throw new Refused("too-large");
		}
	}

	add(node: number, side: 0 | 1, time: number, square: number): void {
		((this.time[side] as Float64Array)[node] as number) += time;
		((this.squares[side] as Float64Array)[node] as number) += square;
	}

	/** Widens the node's lines to hold `line`. */
	see(node: number, line: number): void {
		if (line === 0) {
			return;
		}
		const first = this.firstLine[node] as number;
		if (first === 0 || line < first) {
			this.firstLine[node] = line;
		}
		if (line > (this.lastLine[node] as number)) {
			this.lastLine[node] = line;
		}
	}

	private grow(): void {
		const length = 2 * this.parent.length;
		const floats = (rows: Float64Array) => {
			const wider = new Float64Array(length);
			wider.set(rows);
			return wider;
		};
		const parent = new Int32Array(length);
		parent.set(this.parent);
		this.parent = parent;
		const frame = new Int32Array(length);
		frame.set(this.frame);
		this.frame = frame;
		const firstLine = new Uint32Array(length);
		firstLine.set(this.firstLine);
		this.firstLine = firstLine;
		const lastLine = new Uint32Array(length);
		lastLine.set(this.lastLine);
		this.lastLine = lastLine;
		this.time = this.time.map(floats);
		this.squares = this.squares.map(floats);
		this.slots = new Uint32Array(2 * length);
		for (let node = 1; node < length / 2; node++) {
			this.place(node);
		}
	}

	private place(node: number): void {
		const mask = this.slots.length - 1;
		let slot =
			slotOf(this.parent[node] as number, this.frame[node] as number) & mask;
		while (this.slots[slot] !== 0) {
			slot = (slot + 1) & mask;
		}
		this.slots[slot] = node;
	}
}

/** Nodes a tree has room for before it first grows, a power of two. */
const ROOM = 4096;

const slotOf = (parent: number, frame: number): number => {
	const mixed = Math.imul(Math.imul(parent, 0x9e3779b1) ^ frame, 0x85ebca6b);
	return mixed ^ (mixed >>> 15);
};

/** Numbers the nodes again by a walk from the root, each one's children widest first. */
const walk = (
	tree: Tree,
	frames: Frames,
	limits: Limits,
	clock: Clock,
	sums: readonly Sum[],
): Flame => {
	const { length, parent, frame } = tree;
	const [ownTime, baseTime] = tree.time as [Float64Array, Float64Array];
	const { functions } = frames;
	const strings = show(frames.strings, limits);
	const hashes = strings.map(hashOf);
	const text = (row: number, text: Text) =>
		strings[functions[text][row] as number] as string;
	const width = (node: number) =>
		(ownTime[node] as number) + (baseTime[node] as number);
	const byWidth = (a: number, b: number) => {
		const wider = width(b) - width(a);
		if (wider !== 0) {
			return wider;
		}
		const [x, y] = [frame[a] as number, frame[b] as number];
		return (
			compare(text(x, "name"), text(y, "name")) ||
			compare(text(x, "binary"), text(y, "binary")) ||
			x - y
		);
	};

	const children = new Uint32Array(length + 1);
	for (let node = 1; node < length; node++) {
		(children[(parent[node] as number) + 1] as number)++;
	}
	for (let node = 0; node < length; node++) {
		(children[node + 1] as number) += children[node] as number;
	}
	const filled = children.slice();
	const child = new Uint32Array(length);
	for (let node = 1; node < length; node++) {
		const slot = filled[parent[node] as number] as number;
		child[slot] = node;
		filled[parent[node] as number] = slot + 1;
	}
	for (let node = 0; node < length; node++) {
		const [first, last] = [
			children[node] as number,
			children[node + 1] as number,
		];
		if (last - first > 1) {
			child.subarray(first, last).sort(byWidth);
		}
	}

	const [own, base] = sums.map((sum) => ({
		...sum,
		time: new Float64Array(length),
		squares: new Float64Array(length),
	})) as [Side, Side?];
	const flame: Flame = {
		clock: shown(clock.type),
		counted: shown(clock.counted),
		strings,
		functions: {
			name: Uint32Array.from(functions.name),
			binary: Uint32Array.from(functions.binary),
			file: Uint32Array.from(functions.file),
		},
		frame: new Int32Array(length),
		path: new Float64Array(length),
		parent: new Int32Array(length),
		end: new Uint32Array(length),
		depth: new Uint16Array(length),
		firstLine: new Uint32Array(length),
		lastLine: new Uint32Array(length),
		own,
		base,
	};
	const stack: { from: number; next: number; to: number }[] = [];
	let to = 0;
	const enter = (from: number, under: number, depth: number) => {
		const row = frame[from] as number;
		flame.frame[to] = row;
		if (row >= 0) {
			flame.path[to] = mix(
				mix(
					flame.path[under] as number,
					hashes[frames.programs[row] as number] as number,
				),
				hashes[functions.name[row] as number] as number,
			);
		}
		flame.parent[to] = under;
		flame.depth[to] = depth;
		flame.firstLine[to] = tree.firstLine[from] as number;
		flame.lastLine[to] = tree.lastLine[from] as number;
		[flame.own, flame.base].forEach((each, index) => {
			if (each) {
				each.time[to] = tree.time[index]?.[from] as number;
				each.squares[to] = tree.squares[index]?.[from] as number;
			}
		});
		stack.push({ from, next: children[from] as number, to });
		to++;
	};
	enter(0, -1, 0);
	for (let top = stack.at(-1); top; top = stack.at(-1)) {
		if (top.next < (children[top.from + 1] as number)) {
			enter(child[top.next++] as number, top.to, stack.length);
		} else {
			flame.end[top.to] = to;
			stack.pop();
		}
	}
	return flame;
};

/** Every name as it may be shown, to a limit on them all, since a character can take many to write. */
const show = (strings: readonly string[], limits: Limits): string[] => {
	let left = limits.text;
	return strings.map((string) => {
		const text = shown(string);
		left -= text.length;
		if (left < 0) {
			throw new Refused("too-large");
		}
		return text;
	});
};

const hashOf = (text: string): number => {
	let hash = 0x811c9dc5;
	for (let index = 0; index < text.length; index++) {
		hash = Math.imul(hash ^ text.charCodeAt(index), 0x01000193);
	}
	return hash >>> 0;
};

/** Mixes 32 bits into a hash of 53, the most a number holds. */
const mix = (hash: number, bits: number): number => {
	let low = Math.imul((hash | 0) ^ bits, 0x9e3779b1);
	let high = Math.imul(Math.floor(hash / 2 ** 32) ^ bits, 0x5f356495);
	low = Math.imul(low ^ (low >>> 16), 0x85ebca6b) ^ (high >>> 13);
	high = Math.imul(high ^ (high >>> 16), 0xc2b2ae35) ^ (low >>> 16);
	return (high & 0x1fffff) * 2 ** 32 + (low >>> 0);
};

const compare = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);
