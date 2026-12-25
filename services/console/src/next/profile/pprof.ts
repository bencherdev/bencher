import { type Limits, Refused } from "./limits";

/** A pprof file as its writer left it, its ids already followed. */
export interface Profile {
	/** What each value of a sample counts. */
	types: readonly ValueType[];
	/** `types.length` values a sample, one sample after another. */
	values: Float64Array;
	/** Where each sample's stack starts in `stacks`, and after the last sample, its end. */
	stackStarts: Uint32Array;
	/** The samples' stacks as rows of the location table, each leaf first. */
	stacks: Uint32Array;
	/** Where each location's lines start, and after the last location, their end. */
	lineStarts: Uint32Array;
	/** Each line's row of the function table, or `NONE`; in one location the callee inlined last is first. */
	lineFunctions: Uint32Array;
	/** Each line's number in its file, 0 when the file has none. */
	lineNumbers: Uint32Array;
	/** Each location's binary, empty when unknown. */
	binaries: readonly string[];
	functions: readonly PprofFunction[];
	/** How much of `periodType` passes between two samples, 0 when the file has none. */
	period: number;
	periodType: ValueType | undefined;
	/** Nanoseconds from the first sample to the last, 0 when the file has none. */
	duration: number;
	/** The samples the profiler could not keep, when the file says. */
	lost: number | undefined;
	/** What the profiled command ended with, when the file says: 128 more than its number for a signal. */
	exitCode: number | undefined;
	/** Characters of the strings read from the file. */
	text: number;
}

export interface ValueType {
	type: string;
	unit: string;
}

export interface PprofFunction {
	name: string;
	file: string;
}

/** A line whose function the file does not name. */
export const NONE = 0xffffffff;

/** The comments that carry the count of lost samples and the command's exit code, since pprof has no field for them. */
const LOST = /^lost_samples: (\d{1,15})$/;
const EXIT_CODE = /^exit_code: (\d{1,15})$/;

const VARINT = 0;
const FIXED64 = 1;
const BYTES = 2;
const FIXED32 = 5;

/**
 * Reads an inflated pprof message (`perftools.profiles.Profile`). Whatever is
 * not a whole and consistent profile is refused, as Go's reader refuses it.
 */
export const readPprof = (bytes: Uint8Array, limits: Limits): Profile => {
	const { messages, period, duration } = readTop(bytes, limits);
	const strings = new Strings(bytes, messages.strings, limits);
	const text = (row: number) => strings.row(row);
	if (messages.strings.length === 0 || text(0) !== "") {
		throw new Refused("damaged");
	}
	const valueTypes = (at: Extents) => readValueTypes(bytes, at, text);

	const binaryNames: string[] = [];
	const mappings = new Ids(messages.mappings.length / 2);
	each(bytes, messages.mappings, (cursor) => {
		let file = 0;
		while (cursor.next()) {
			if (cursor.field === 1) {
				cursor.varint();
				mappings.add(cursor);
			} else if (cursor.field === 5) {
				file = cursor.index();
			} else {
				cursor.skip();
			}
		}
		mappings.finish();
		binaryNames.push(text(file));
	});

	const functions: PprofFunction[] = [];
	const functionIds = new Ids(messages.functions.length / 2);
	each(bytes, messages.functions, (cursor) => {
		let [name, systemName, file] = [0, 0, 0];
		while (cursor.next()) {
			switch (cursor.field) {
				case 1:
					cursor.varint();
					functionIds.add(cursor);
					break;
				case 2:
					name = cursor.index();
					break;
				case 3:
					systemName = cursor.index();
					break;
				case 4:
					file = cursor.index();
					break;
				default:
					cursor.skip();
			}
		}
		functionIds.finish();
		functions.push({ name: text(name) || text(systemName), file: text(file) });
	});

	const locationCount = messages.locations.length / 2;
	const locations = new Ids(locationCount);
	const lineStarts = new Uint32Array(locationCount + 1);
	const lineFunctions = new Rows(limits.lines);
	const lineNumbers = new Rows(limits.lines);
	const binaries: string[] = [];
	each(bytes, messages.locations, (cursor) => {
		let binary = "";
		while (cursor.next()) {
			switch (cursor.field) {
				case 1:
					cursor.varint();
					locations.add(cursor);
					break;
				case 2:
					cursor.varint();
					binary = cursor.zero()
						? ""
						: (binaryNames[mappings.row(cursor)] as string);
					break;
				case 4: {
					const line = cursor.message();
					let [called, number] = [NONE, 0];
					while (line.next()) {
						if (line.field === 1) {
							line.varint();
							called = line.zero() ? NONE : functionIds.row(line);
						} else if (line.field === 2) {
							line.varint();
							// A negative line is a writer's word for none.
							number = line.hi === 0 ? line.lo : 0;
						} else {
							line.skip();
						}
					}
					lineFunctions.push(called);
					lineNumbers.push(number);
					break;
				}
				default:
					cursor.skip();
			}
		}
		locations.finish();
		binaries.push(binary);
		lineStarts[binaries.length] = lineFunctions.length;
	});

	const types = valueTypes(messages.types);
	const sampleCount = messages.samples.length / 2;
	if (sampleCount * types.length > limits.values) {
		throw new Refused("too-large");
	}
	const values = new Float64Array(sampleCount * types.length);
	const stackStarts = new Uint32Array(sampleCount + 1);
	const stacks = new Rows(limits.frames);
	let sample = 0;
	each(bytes, messages.samples, (cursor) => {
		const first = sample * types.length;
		let value = 0;
		const addValue = (from: Cursor) => {
			values[first + value++] = from.number();
		};
		const addLocation = (from: Cursor) => stacks.push(locations.row(from));
		while (cursor.next()) {
			if (cursor.field === 1) {
				cursor.varints(addLocation);
			} else if (cursor.field === 2) {
				cursor.varints(addValue);
			} else {
				cursor.skip();
			}
		}
		if (value !== types.length) {
			throw new Refused("damaged");
		}
		sample++;
		stackStarts[sample] = stacks.length;
	});

	const comments = messages.comments.map(text);
	const numberIn = (comment: RegExp) =>
		comments
			.map((each) => comment.exec(each)?.[1])
			.map((number) => (number === undefined ? undefined : Number(number)))
			.find((number) => number !== undefined);

	return {
		types,
		values,
		stackStarts,
		stacks: stacks.whole(),
		lineStarts,
		lineFunctions: lineFunctions.whole(),
		lineNumbers: lineNumbers.whole(),
		binaries,
		functions,
		period,
		periodType: valueTypes(messages.periodType).at(-1),
		duration,
		lost: numberIn(LOST),
		exitCode: numberIn(EXIT_CODE),
		text: strings.length,
	};
};

/** Where messages lie in the file: each one's start, then its end. */
type Extents = number[];

/** The profile's own fields: where each table's rows lie, and its scalars. */
const readTop = (bytes: Uint8Array, limits: Limits) => {
	const messages = {
		types: [] as Extents,
		samples: [] as Extents,
		mappings: [] as Extents,
		locations: [] as Extents,
		functions: [] as Extents,
		strings: [] as Extents,
		periodType: [] as Extents,
		comments: [] as number[],
	};
	let [period, duration] = [0, 0];
	const cursor = new Cursor(bytes, 0, bytes.length);
	const row = (extents: Extents, limit: number) => {
		const length = cursor.length();
		if (extents.length === 2 * limit) {
			throw new Refused("too-large");
		}
		extents.push(cursor.at, cursor.at + length);
		cursor.at += length;
	};
	while (cursor.next()) {
		switch (cursor.field) {
			case 1:
				row(messages.types, limits.kinds);
				break;
			case 2:
				row(messages.samples, limits.samples);
				break;
			case 3:
				row(messages.mappings, limits.mappings);
				break;
			case 4:
				row(messages.locations, limits.locations);
				break;
			case 5:
				row(messages.functions, limits.functions);
				break;
			case 6:
				row(messages.strings, limits.strings);
				break;
			case 10:
				cursor.varint();
				duration = cursor.number();
				break;
			case 11:
				row(messages.periodType, limits.kinds);
				break;
			case 12:
				cursor.varint();
				period = cursor.number();
				break;
			case 13:
				cursor.varints((from) => {
					if (messages.comments.length < COMMENTS) {
						messages.comments.push(from.whole());
					}
				});
				break;
			default:
				cursor.skip();
		}
	}
	return { messages, period, duration };
};

/** How many comments are read. */
const COMMENTS = 64;

const each = (
	bytes: Uint8Array,
	extents: Extents,
	visit: (cursor: Cursor) => void,
) => {
	const cursor = new Cursor(bytes, 0, 0);
	for (let index = 0; index < extents.length; index += 2) {
		cursor.at = extents[index] as number;
		cursor.end = extents[index + 1] as number;
		visit(cursor);
	}
};

const readValueTypes = (
	bytes: Uint8Array,
	extents: Extents,
	text: (index: number) => string,
): ValueType[] => {
	const types: ValueType[] = [];
	each(bytes, extents, (cursor) => {
		let [type, unit] = [0, 0];
		while (cursor.next()) {
			if (cursor.field === 1) {
				type = cursor.index();
			} else if (cursor.field === 2) {
				unit = cursor.index();
			} else {
				cursor.skip();
			}
		}
		types.push({ type: text(type), unit: text(unit) });
	});
	return types;
};

/** The table of strings, each decoded when it is first asked for, so one that nothing names costs nothing. */
class Strings {
	/** Characters decoded so far. */
	length = 0;
	// A byte order mark is a character of a name here, and shown as one.
	private readonly decoder = new TextDecoder("utf-8", { ignoreBOM: true });
	private readonly read: string[] = [];

	constructor(
		private readonly bytes: Uint8Array,
		private readonly extents: Extents,
		private readonly limits: Limits,
	) {}

	row(index: number): string {
		const known = this.read[index];
		if (known !== undefined) {
			return known;
		}
		const start = this.extents[2 * index];
		const end = this.extents[2 * index + 1];
		if (start === undefined || end === undefined) {
			throw new Refused("damaged");
		}
		if (end - start > this.limits.name) {
			throw new Refused("long-name");
		}
		const text = this.decoder.decode(this.bytes.subarray(start, end));
		this.length += text.length;
		if (this.length > this.limits.text) {
			throw new Refused("too-large");
		}
		this.read[index] = text;
		return text;
	}
}

/** Walks a message's fields. A varint is read into `lo` and `hi`, its 32-bit halves, since no JavaScript number holds all 64 bits. */
class Cursor {
	field = 0;
	lo = 0;
	hi = 0;
	private wire = 0;

	constructor(
		private readonly bytes: Uint8Array,
		public at: number,
		public end: number,
	) {}

	/** Moves to the next field, or says the message is over. */
	next(): boolean {
		if (this.at === this.end) {
			return false;
		}
		this.raw();
		this.field = this.lo >>> 3;
		this.wire = this.lo & 7;
		if (this.field === 0 || this.hi !== 0) {
			throw new Refused("damaged");
		}
		return true;
	}

	/** Reads the field as one varint. */
	varint(): void {
		if (this.wire !== VARINT) {
			throw new Refused("damaged");
		}
		this.raw();
	}

	/** Reads the field as repeated varints, packed or one at a time. */
	varints(visit: (from: Cursor) => void): void {
		if (this.wire !== BYTES) {
			this.varint();
			visit(this);
			return;
		}
		const { end } = this;
		const length = this.length();
		this.end = this.at + length;
		while (this.at < this.end) {
			this.raw();
			visit(this);
		}
		this.end = end;
	}

	/** Reads the field as bytes: how many, with the cursor at the first. */
	length(): number {
		if (this.wire !== BYTES) {
			throw new Refused("damaged");
		}
		this.raw();
		if (this.hi !== 0 || this.lo > this.end - this.at) {
			throw new Refused("damaged");
		}
		return this.lo;
	}

	/** Reads the field as a message of its own, and moves past it. */
	message(): Cursor {
		const length = this.length();
		const start = this.at;
		this.at += length;
		return new Cursor(this.bytes, start, this.at);
	}

	/** Reads the field as a row of a table. */
	index(): number {
		this.varint();
		return this.whole();
	}

	skip(): void {
		switch (this.wire) {
			case VARINT:
				this.raw();
				break;
			case BYTES:
				this.jump(this.length());
				break;
			case FIXED64:
				this.jump(8);
				break;
			case FIXED32:
				this.jump(4);
				break;
			default:
				throw new Refused("damaged");
		}
	}

	zero(): boolean {
		return this.lo === 0 && this.hi === 0;
	}

	/** The last varint as a small number, which every row of a table is. */
	whole(): number {
		if (this.hi !== 0) {
			throw new Refused("damaged");
		}
		return this.lo;
	}

	/** The last varint as a signed number; one that no JavaScript number holds exactly is refused, never rounded. */
	number(): number {
		const number = (this.hi | 0) * 2 ** 32 + this.lo;
		if (!Number.isSafeInteger(number)) {
			throw new Refused("too-large");
		}
		return number;
	}

	private jump(length: number): void {
		if (length > this.end - this.at) {
			throw new Refused("damaged");
		}
		this.at += length;
	}

	private raw(): void {
		const { bytes, end } = this;
		let { at } = this;
		let [lo, hi, shift] = [0, 0, 0];
		let byte = 0;
		do {
			if (at === end || shift === 70) {
				throw new Refused("damaged");
			}
			byte = bytes[at++] as number;
			const bits = byte & 0x7f;
			if (shift < 28) {
				lo |= bits << shift;
			} else if (shift === 28) {
				lo |= bits << 28;
				hi = bits >>> 4;
			} else {
				hi |= bits << (shift - 32);
			}
			shift += 7;
		} while (byte >= 0x80);
		this.at = at;
		this.lo = lo >>> 0;
		this.hi = hi >>> 0;
	}
}

/** Finds a table's rows by their ids. Most writers count ids up from 1, which an array answers; any other id is a key of its own, all 64 bits of it. */
class Ids {
	private readonly dense: Uint32Array;
	private readonly sparse = new Map<number | bigint, number>();
	private rows = 0;
	private named = false;

	constructor(count: number) {
		this.dense = new Uint32Array(count + 1);
	}

	/** Names the row being read by the id just read. */
	add(id: Cursor): void {
		if (this.named || id.zero()) {
			throw new Refused("damaged");
		}
		this.named = true;
		if (id.hi === 0 && id.lo < this.dense.length) {
			if (this.dense[id.lo] !== 0) {
				throw new Refused("damaged");
			}
			this.dense[id.lo] = this.rows + 1;
			return;
		}
		const key = keyOf(id);
		if (this.sparse.has(key)) {
			throw new Refused("damaged");
		}
		this.sparse.set(key, this.rows);
	}

	/** Ends the row being read, which must have an id. */
	finish(): void {
		if (!this.named) {
			throw new Refused("damaged");
		}
		this.named = false;
		this.rows++;
	}

	/** The row of the id just read, which must have one. */
	row(id: Cursor): number {
		const row =
			id.hi === 0 && id.lo < this.dense.length
				? (this.dense[id.lo] as number) - 1
				: this.sparse.get(keyOf(id));
		if (row === undefined || row < 0) {
			throw new Refused("damaged");
		}
		return row;
	}
}

/** An id as a number where one holds it exactly, else as a bigint; no value is both. */
const keyOf = ({ lo, hi }: Cursor): number | bigint =>
	hi < 2 ** 21 ? hi * 2 ** 32 + lo : (BigInt(hi) << 32n) | BigInt(lo);

/** Numbers gathered one at a time, to a limit. */
class Rows {
	length = 0;
	private rows = new Uint32Array(1024);

	constructor(private readonly limit: number) {}

	push(row: number): void {
		if (this.length === this.limit) {
			throw new Refused("too-large");
		}
		if (this.length === this.rows.length) {
			const wider = new Uint32Array(2 * this.length);
			wider.set(this.rows);
			this.rows = wider;
		}
		this.rows[this.length++] = row;
	}

	whole(): Uint32Array {
		return this.rows.subarray(0, this.length);
	}
}
