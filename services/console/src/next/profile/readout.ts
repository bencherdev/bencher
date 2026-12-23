import { formatCount } from "../plot/count";
import { formatChange, formatMeasure } from "../plot/format";
import { amountOf, type Change, changeOf, type View } from "./changes";
import { type Flame, type Side, textOf } from "./flame";
import { holds } from "./layout";
import type { Ended, Undrawn } from "./open";
import type { Found } from "./search";

/** What the status line says of a node. */
export interface Readout {
	name: string;
	/** Its file, lines, and binary; for the whole, its samples and the ones lost. */
	place: string | undefined;
	time: string;
	share: string;
	/** Against the base, in words. */
	change: { kind: Change; text: string } | undefined;
}

export const readoutOf = (flame: Flame, node: number, view: View): Readout => ({
	name: nameOf(flame, node),
	place: placeOf(flame, node),
	time: bothSides(flame, (side) => formatTime(side.time[node] as number)),
	share: bothSides(flame, (side) => formatShare(amountOf(side, node, "share"))),
	change: flame.base && {
		kind: changeOf(flame, node, view),
		text: changeText(
			flame.own,
			flame.base,
			node,
			view,
			changeOf(flame, node, view),
		),
	},
});

/** A node's name as the graph and the status line write it. */
export const nameOf = (flame: Flame, node: number): string => {
	if (node === 0) {
		const clock = flame.clock === "cpu" ? "CPU" : flame.clock;
		return `All ${clock} time`;
	}
	return (
		textOf(flame, node, "name") ||
		`[${textOf(flame, node, "binary") || "unknown"}]`
	);
};

/** How many frames a search found, and the time they hold; or that `zoom` draws none of them. */
export const foundText = (
	flame: Flame,
	view: View,
	{ before, nodes, tops }: Found,
	zoom: number,
): string => {
	if (nodes === 0) {
		return "No frame";
	}
	const frames = countText(nodes, "frames");
	const inside = before[zoom] !== before[flame.end[zoom] as number];
	if (!inside && !tops.some((top) => holds(flame, top, zoom))) {
		return `${frames}, none in this zoom`;
	}
	const sum = (side: Side, of: View) =>
		tops.reduce((total, node) => total + amountOf(side, node, of), 0);
	const time = bothSides(flame, (side) => formatTime(sum(side, "time")));
	const share = bothSides(flame, (side) => formatShare(sum(side, "share")));
	const held = flame.base
		? view === "time"
			? time
			: share
		: `${time}, ${share}`;
	return `${frames}, ${held}`;
};

/** A count of what `many` names. */
export const countText = (count: number, many: string): string =>
	`${formatCount(count)} ${count === 1 ? many.replace(/s$/, "") : many}`;

/** Why a profile is not drawn, in one line. */
export const refusalText = (reason: Undrawn, profile: string): string =>
	`${profile} ${REFUSALS[reason]}`;

const REFUSALS: Readonly<Record<Undrawn, string>> = {
	evicted: "was evicted",
	gone: "is gone",
	"not-pprof": "is not a gzipped pprof file",
	damaged: "is damaged",
	empty: "has no samples",
	"no-time": "does not measure time",
	"other-clock": "measures another kind of time",
	"too-large": "is too large to draw",
	"too-deep": "has stacks too deep to draw",
	"long-name": "has a name too long to draw",
	"too-slow": "takes too long to draw",
	failed: "did not load",
};

/** Which of the profiled commands failed, and how, in one line; undefined for none. */
export const failedText = (
	{ exitCode, baseExitCode }: Ended,
	{ command, baseCommand }: CommandNames = COMMANDS,
): string | undefined => {
	if (exitCode && baseExitCode) {
		const was =
			exitCode === baseExitCode ? "" : `, was ${endText(baseExitCode)}`;
		return `Both commands failed while they were profiled: exit code ${endText(exitCode)}${was}`;
	}
	const failed = exitCode || baseExitCode;
	return failed
		? `${exitCode ? command : baseCommand} failed while it was profiled: exit code ${endText(failed)}`
		: undefined;
};

/** What it calls the command of a profile, and that of its base. */
export interface CommandNames {
	command: string;
	baseCommand: string;
}

const COMMANDS: CommandNames = {
	command: "The command",
	baseCommand: "The command of the base",
};

/** An exit code, with the signal that it stands for, if it does. */
const endText = (exitCode: number) => {
	const signal = exitCode - 128;
	return signal >= 1 && signal <= 64
		? `${exitCode} (signal ${signal})`
		: `${exitCode}`;
};

const bothSides = (flame: Flame, text: (side: Side) => string): string =>
	flame.base ? `${text(flame.own)}, was ${text(flame.base)}` : text(flame.own);

const placeOf = (flame: Flame, node: number): string | undefined => {
	if (node === 0) {
		const { own, base } = flame;
		const counted = countText(own.count, flame.counted);
		const was = base ? `, was ${formatCount(base.count)}` : "";
		const lost = bothSides(flame, (side) => formatCount(side.lost));
		return own.lost + (base?.lost ?? 0) > 0
			? `${counted}${was} (${lost} lost)`
			: `${counted}${was}`;
	}
	const [first, last] = [flame.firstLine[node], flame.lastLine[node]];
	const lines = first ? (first === last ? `${first}` : `${first}-${last}`) : "";
	const file = [textOf(flame, node, "file"), lines].filter(Boolean).join(":");
	const binary = textOf(flame, node, "binary");
	return (
		[file, binary && textOf(flame, node, "name") ? `in ${binary}` : ""]
			.filter(Boolean)
			.join(" ") || undefined
	);
};

const changeText = (
	own: Side,
	base: Side,
	node: number,
	view: View,
	kind: Change,
): string => {
	if (kind === "same") {
		return "no clear change";
	}
	const [is, was] = [amountOf(own, node, view), amountOf(base, node, view)];
	const by = Math.abs(is - was);
	const size =
		view === "time" ? formatTime(by) : `${(100 * by).toFixed(1)} points`;
	const how =
		was === 0
			? ", new"
			: is === 0
				? ", removed"
				: view === "time"
					? ` (${formatChange(is, was)})`
					: "";
	return `${size} ${kind}${how}`;
};

const formatTime = (nanoseconds: number) =>
	formatMeasure(nanoseconds, { units: "nanoseconds (ns)" });

const formatShare = (share: number): string => {
	const percent = (100 * share).toFixed(1);
	return share > 0 && percent === "0.0" ? "<0.1%" : `${percent}%`;
};
