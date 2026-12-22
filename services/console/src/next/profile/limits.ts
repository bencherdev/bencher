/** Why a profile is not drawn. */
export type Refusal =
	| "not-pprof"
	| "damaged"
	| "empty"
	| "no-time"
	| "other-clock"
	| "too-large"
	| "too-deep"
	| "long-name"
	| "too-slow"
	| "failed";

/** What a graph may cost the reader's browser, since anyone may have written its files. */
export interface Limits {
	/** Bytes of the gzipped file. */
	compressed: number;
	/** Bytes it inflates to. */
	inflated: number;
	/** Kinds of value a sample holds. */
	kinds: number;
	/** From here to `frames`, a profile and its base may hold only this much together. */
	samples: number;
	/** Values of every sample, one for each kind. */
	values: number;
	locations: number;
	lines: number;
	functions: number;
	/** Characters of every name, as the file has them and as they are shown. */
	text: number;
	/** Frames in every stack, inlined ones included. */
	frames: number;
	mappings: number;
	/** Rows of a file's table of strings, most of which may be labels that are never read. */
	strings: number;
	/** Bytes of one string. */
	name: number;
	/** Frames in one stack, inlined ones included. */
	depth: number;
	/** Frames of the tree, once equal stacks are one. */
	nodes: number;
	/** Milliseconds from the worker's start to its answer. */
	ms: number;
}

/** Set so that two files that share nothing, and press every limit at once, take a page under 600 MB at the peak of their read. */
export const LIMITS: Limits = {
	compressed: 10_000_000,
	inflated: 64_000_000,
	kinds: 16,
	samples: 1_000_000,
	values: 2_000_000,
	locations: 500_000,
	lines: 1_000_000,
	functions: 150_000,
	text: 16_000_000,
	frames: 16_000_000,
	mappings: 10_000,
	strings: 1_000_000,
	name: 65_536,
	depth: 4_096,
	nodes: 1_000_000,
	ms: 10_000,
};

/** Stops a read at the reason it cannot go on. */
export class Refused extends Error {
	constructor(readonly reason: Refusal) {
		super(reason);
	}
}
