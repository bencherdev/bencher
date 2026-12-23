import type { Flame, Side } from "./flame";

/** What a comparison compares: the time in each frame, or each frame's share of its own profile. */
export type View = "time" | "share";

export type Change = "more" | "less" | "same";

/** One side of a frame, or of many frames together. */
export interface Part {
	time: number;
	squares: number;
}

/**
 * How many standard deviations a frame must be from no change for the
 * difference to be a change. A graph asks this of every frame, over a thousand
 * of them, so a factor of 3 colors one by chance in half the graphs of a
 * program that did not change, and 4 in fewer than one in twenty.
 */
const CLEAR = 4;

/**
 * Whether `moved`, the most of any one of `frames`, is past what chance alone
 * gives. The more frames there are, the more it asks, so that all of them
 * together are as rarely wrong as one is.
 */
export const isClear = (moved: number, frames = 1): boolean =>
	Math.abs(moved) > CLEAR ** 2 + 2 * Math.log(frames);

/** Whether a frame takes more or less than in the base, past what chance alone gives its samples. */
export const changeOf = (flame: Flame, node: number, view: View): Change =>
	changeIn(movedOf(flame, node, view));

/** `movedBetween` a frame and itself in the base. */
export const movedOf = (flame: Flame, node: number, view: View): number =>
	flame.base
		? movedBetween(
				[flame.own, partOf(flame.own, node)],
				[flame.base, partOf(flame.base, node)],
				view,
			)
		: 0;

const partOf = (side: Side, node: number): Part => ({
	time: side.time[node] as number,
	squares: side.squares[node] as number,
});

export const changeBetween = (
	...sides: Parameters<typeof movedBetween>
): Change => changeIn(movedBetween(...sides));

const changeIn = (moved: number): Change =>
	!isClear(moved) ? "same" : moved > 0 ? "more" : "less";

/**
 * Had nothing changed, both sides' samples would be of one rate, and each side
 * would hold its share of them by how much it sampled. This is how far they
 * fall from that, squared and under zero for less: a likelihood ratio, half a
 * sample nearer for counts being whole, which holds where a side has few
 * samples or none.
 */
const movedBetween = (
	[own, is]: readonly [Side, Part],
	[base, was]: readonly [Side, Part],
	view: View,
): number => {
	const lump = Math.max(1, lumpOf(own, is), lumpOf(base, was));
	const samples = is.time / (own.step * lump);
	const baseSamples = was.time / (base.step * lump);
	const whole = (own.time[0] as number) / (own.step * lump);
	const baseWhole = (base.time[0] as number) / (base.step * lump);
	const part =
		view === "time"
			? base.step / (own.step + base.step)
			: whole / (whole + baseWhole);
	const expected = part * (samples + baseSamples);
	const baseExpected = samples + baseSamples - expected;
	const moved = samples - expected;
	if (Math.abs(moved) <= 0.5) {
		return 0;
	}
	const half = Math.sign(moved) / 2;
	const ratio =
		surprise(samples - half, expected) +
		surprise(baseSamples + half, baseExpected) +
		// A share of nearly everything is as sure as the little that is left.
		(view === "time"
			? 0
			: surprise(whole - samples + half, whole - expected) +
				surprise(baseWhole - baseSamples - half, baseWhole - baseExpected));
	return Math.sign(moved) * 2 * ratio;
};

const surprise = (count: number, expected: number): number =>
	count * Math.log(count / expected);

/** How many of a side's samples fell as one, as the time of one long wait does. */
const lumpOf = ({ step }: Side, { time, squares }: Part): number =>
	time === 0 ? 1 : squares / (time * step);

/** A side's part of a node, in nanoseconds or as a share of the side's whole. */
export const amountOf = ({ time }: Side, node: number, view: View): number =>
	view === "time"
		? (time[node] as number)
		: (time[node] as number) / (time[0] as number);
