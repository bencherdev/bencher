import { type Flame, fold } from "./flame";
import { type Limits, type Refusal, Refused } from "./limits";
import { type Profile, readPprof } from "./pprof";

/** A profile's graph, with why its base is not in it, or its base's graph, with why the profile is not; or why there is no graph. */
export type Opened = (
	| {
			flame: Flame;
			base?: Undrawn | undefined;
			profile?: Undrawn | undefined;
	  }
	| { refusal: Refusal }
) &
	Ended;

/** What the profiled commands ended with, each where its file was read and says so, whether or not it is drawn. */
export interface Ended {
	exitCode?: number | undefined;
	baseExitCode?: number | undefined;
}

/** Why a stored profile is not drawn, for good. */
export type Undrawn = Refusal | "evicted" | "gone";

/** Reads a gzipped pprof, and the base it is compared with, within the limits. */
export const openProfile = async (
	profile: Blob,
	base: Blob | undefined,
	limits: Limits,
): Promise<Opened> => {
	const ended: Ended = {};
	try {
		const own = readPprof(await inflate(profile, limits), limits);
		ended.exitCode = own.exitCode;
		if (!base) {
			return { flame: fold(own, undefined, limits), ...ended };
		}
		try {
			const other = readPprof(await inflate(base, limits), leftBy(own, limits));
			ended.baseExitCode = other.exitCode;
			return { flame: fold(own, other, limits), ...ended };
		} catch (error) {
			const reason = reasonOf(error);
			// What is wrong with the profile itself is refused again here.
			return { flame: fold(own, undefined, limits), base: reason, ...ended };
		}
	} catch (error) {
		return { refusal: reasonOf(error), ...ended };
	}
};

/** What a profile leaves of the limits for its base, since both are held at once. */
const leftBy = (own: Profile, limits: Limits): Limits => ({
	...limits,
	samples: limits.samples - own.stackStarts.length + 1,
	values: limits.values - own.values.length,
	locations: limits.locations - own.binaries.length,
	lines: limits.lines - own.lineFunctions.length,
	functions: limits.functions - own.functions.length,
	text: limits.text - own.text,
	frames: limits.frames - own.stacks.length,
});

const reasonOf = (error: unknown): Refusal => {
	if (error instanceof Refused) {
		return error.reason;
	}
	throw error;
};

/** Unzips the whole file, counting as it goes, so a small file that holds a huge one stops at the limit. */
const inflate = async (file: Blob, limits: Limits): Promise<Uint8Array> => {
	if (file.size > limits.compressed) {
		throw new Refused("too-large");
	}
	const [first, second] = new Uint8Array(await file.slice(0, 2).arrayBuffer());
	if (first !== 0x1f || second !== 0x8b) {
		throw new Refused("not-pprof");
	}
	const reader = file
		.stream()
		.pipeThrough(new DecompressionStream("gzip"))
		.getReader();
	const chunks: Uint8Array[] = [];
	let length = 0;
	for (;;) {
		const { done, value } = await reader.read().catch(() => {
			throw new Refused("damaged");
		});
		if (done) {
			break;
		}
		length += value.length;
		if (length > limits.inflated) {
			await reader.cancel();
			throw new Refused("too-large");
		}
		chunks.push(value);
	}
	const bytes = new Uint8Array(length);
	let at = 0;
	for (const chunk of chunks) {
		bytes.set(chunk, at);
		at += chunk.length;
	}
	return bytes;
};
