import { type Change, changeBetween, changeOf, type View } from "./changes";
import type { Flame } from "./flame";
import { holdsChange, type Many, type Row, widthOf } from "./layout";
import { countText, nameOf } from "./readout";
import type { Found } from "./search";

/** The tokens the graph draws with, read once per theme. */
export interface Palette {
	fill: Readonly<Record<Change, string>>;
	text: Readonly<Record<Change, string>>;
	/** The line around a frame with no clear change, whose fill is near the ground. */
	edge: string;
	/** The ground a quiet frame fades into, and its text. */
	ground: string;
	faded: string;
	code: string;
}

export const readPalette = (): Palette => {
	const style = getComputedStyle(document.documentElement);
	const token = (name: string) => style.getPropertyValue(name).trim();
	const onChange = token("--color-on-accent");
	return {
		fill: {
			more: token("--color-more"),
			less: token("--color-less"),
			same: token("--color-same"),
		},
		text: {
			more: onChange,
			less: onChange,
			same: token("--color-text-primary"),
		},
		edge: token("--color-same-edge"),
		ground: token("--color-background-plot"),
		faded: token("--color-text-muted"),
		code: token("--font-family-code"),
	};
};

export interface Drawing {
	flame: Flame;
	view: View;
	rows: readonly Row[];
	/** How deep the zoomed frame is, under its callers. */
	zoomed: number;
	found: Found | undefined;
	palette: Palette;
	/** The canvas and how far down the graph it is, in CSS pixels. */
	width: number;
	height: number;
	top: number;
	rowHeight: number;
	ratio: number;
}

const FONT_SIZE = 12;
/** Between two boxes, taken from the right and the bottom of each. */
const GAP = 1;
const PAD = 5;
const EDGE = 1;
/** The narrowest box with a sign in it, and the fewest letters worth a label. */
const SIGN_ROOM = 12;
const LETTERS = 3;
/** On a box of many with no clear change of its own, some of whose frames changed; and its size where a sign has no room. */
export const MIXED = "±";
const DOT = 3;
/** From one tooth to the next of a box of many, which is drawn as a comb of the narrowest frames there are. */
const TOOTH = 3;
/** How wide a match is lit in a box of many, however narrow it is. */
const LIT = 2;
/** How much of its fill a frame keeps that a search passes over, or that called the zoomed one. */
export const FADED = 0.25;

const SIGNS: Readonly<Record<Change, string>> = {
	more: "+",
	less: "-",
	same: "",
};

/** Draws the rows in view. A changed frame has its sign before its name, so its color says nothing alone. */
export const draw = (ctx: CanvasRenderingContext2D, drawing: Drawing): void => {
	const { flame, view, rows, found, palette, rowHeight, top } = drawing;
	const { own, base } = flame;
	ctx.setTransform(drawing.ratio, 0, 0, drawing.ratio, 0, 0);
	ctx.fillStyle = palette.ground;
	ctx.fillRect(0, 0, drawing.width, drawing.height);
	ctx.font = `${FONT_SIZE}px ${palette.code}`;
	ctx.textBaseline = "middle";
	// A name is drawn left to right whatever its letters, so it never moves its sign.
	ctx.direction = "ltr";
	const letter = ctx.measureText("0").width;
	const snap = (x: number) => snapTo(x, drawing.ratio);
	const edge = snap(EDGE);
	const gap = gapAt(drawing.ratio);
	const lit = snap(LIT);
	ctx.strokeStyle = palette.edge;
	ctx.lineWidth = edge;
	/** The color of a box with no room for a line around its fill. */
	const narrow = (change: Change) =>
		change === "same" ? palette.edge : palette.fill[change];
	const drawBox = (
		change: Change,
		x: number,
		y: number,
		width: number,
		height: number,
	) => {
		const lined = change === "same" && width > 2 * edge;
		ctx.fillStyle = lined ? palette.fill.same : narrow(change);
		ctx.fillRect(x, y, width, height);
		if (lined) {
			// One stroke, so no corner of a faded frame is drawn twice.
			ctx.strokeRect(x + edge / 2, y + edge / 2, width - edge, height - edge);
		}
	};
	const holdsMatch = (node: number, end: number) =>
		found !== undefined && found.before[node] !== found.before[end];

	/** Lights what a search found in a box of many, each frame where it is. */
	const lightMatches = (
		row: Row,
		index: number,
		y: number,
		right: number,
		height: number,
	) => {
		let x = row.lefts[index] as number;
		let done = snap(x);
		const { end } = row.many[index] as Many;
		for (let node = row.nodes[index] as number; node < end; ) {
			const next = flame.end[node] as number;
			const after = x + widthOf(flame, view, node) * row.scale;
			if (holdsMatch(node, next)) {
				const from = Math.max(Math.min(snap(x), right - lit), done);
				const to = Math.min(Math.max(snap(after), from + lit), right);
				ctx.fillStyle = narrow(changeOf(flame, node, view));
				ctx.fillRect(from, y, to - from, height);
				done = to;
			}
			x = after;
			node = next;
		}
	};

	const last = Math.min(
		rows.length,
		Math.ceil((top + drawing.height) / rowHeight),
	);
	for (let depth = Math.floor(top / rowHeight); depth < last; depth++) {
		const row = rows[depth] as Row;
		const y = snap(depth * rowHeight - top);
		const height = snap((depth + 1) * rowHeight - top) - gap - y;
		const middle = y + height / 2 + 0.5;
		row.nodes.forEach((node, index) => {
			const many = row.many[index];
			const left = snap(row.lefts[index] as number);
			const whole =
				snap((row.lefts[index] as number) + (row.widths[index] as number)) -
				left;
			const width = whole > gap ? whole - gap : whole;
			const change = many
				? base && many.base
					? changeBetween([own, many.own], [base, many.base], view)
					: "same"
				: changeOf(flame, node, view);
			const quiet =
				found === undefined
					? depth < drawing.zoomed
					: !holdsMatch(node, many?.end ?? node + 1);
			ctx.globalAlpha = quiet || (many && found) ? FADED : 1;
			if (many) {
				// Each tooth of the comb is as narrow as a frame gets.
				ctx.fillStyle = narrow(change);
				ctx.fillRect(left, y, width, height);
			} else {
				drawBox(change, left, y, width, height);
			}
			ctx.globalAlpha = 1;
			if (many) {
				ctx.fillStyle = palette.ground;
				for (let x = left + TOOTH - gap; x < left + width; x += TOOTH) {
					ctx.fillRect(snap(x), y, gap, height);
				}
				if (found) {
					if (!quiet) {
						lightMatches(row, index, y, left + width, height);
					}
					return;
				}
			}
			const mixed = change === "same" && many && holdsChange(many);
			if (width < SIGN_ROOM) {
				if (mixed) {
					const size = Math.min(snap(DOT), width);
					ctx.fillStyle = palette.text.same;
					ctx.fillRect(
						snap(left + (width - size) / 2),
						snap(y + (height - size) / 2),
						size,
						size,
					);
				}
				return;
			}
			const sign = mixed ? MIXED : SIGNS[change];
			const pad = Math.min(PAD, (width - letter) / 2);
			const indent = pad + (sign ? 2 * letter : 0);
			const room = width - indent - pad;
			const letters = Math.floor(room / letter);
			const count = many && countText(many.frames, "frames");
			const label =
				count === undefined
					? labelOf(nameOf(flame, node), letters)
					: count.length <= letters
						? count
						: "";
			if (many && (sign || label)) {
				// What is written on a comb needs a whole ground.
				const written = label ? indent + label.length * letter : pad + letter;
				drawBox(change, left, y, snap(written + pad), height);
			}
			ctx.fillStyle = quiet ? palette.faded : palette.text[change];
			if (sign) {
				ctx.fillText(sign, left + pad, middle);
			}
			if (label) {
				// Wider letters than the font's own are pressed into the room.
				ctx.fillText(label, left + indent, middle, room);
			}
		});
	}
};

/** The nearest whole device pixel, where every edge is sharp. */
export const snapTo = (x: number, ratio: number): number =>
	Math.round(x * ratio) / ratio;

/** What the graph keeps between 2 boxes, at least 1 device pixel. */
export const gapAt = (ratio: number): number => snapTo(GAP, ratio) || 1 / ratio;

/** The row drawn at `y`, whose top is on a whole device pixel too. */
export const rowAt = (
	y: number,
	{ top, rowHeight, ratio }: Pick<Drawing, "top" | "rowHeight" | "ratio">,
): number => {
	const nearest = Math.round((y + top) / rowHeight);
	const edge = Math.round((nearest * rowHeight - top) * ratio);
	return Math.round(y * ratio) < edge ? nearest - 1 : nearest;
};

/** A name in the letters there are room for: whole, else its last segment, which says the most, else the start of that. */
export const labelOf = (name: string, letters: number): string => {
	if (letters < LETTERS) {
		return "";
	}
	if (name.length <= letters) {
		return name;
	}
	const segment = lastSegment(name);
	if (segment.length < letters) {
		return `…${segment}`;
	}
	return `${segment.slice(0, letters - 1).replace(/[\ud800-\udbff]$/, "")}…`;
};

/** Past this many letters a name is not searched for its last segment, so no name slows a frame. */
const SEARCHED = 1_000;

/** The hash at the end of a Rust symbol, which names nothing. */
const HASH = /::h[0-9a-f]{16}$/;
/** What a compiler puts after a dot for its own copy or closure of a function: `run.func1`, `read.part.0`. */
const COPY =
	/(?:(?:func|gowrap|deferwrap)?\d+|cold|constprop|isra|llvm|lto_priv|part)(?=\.|$)/y;

/** What follows the last `::` or `/` outside any brackets, or in a name with neither, the last dot; with the name before it when it is only a closure's. */
export const lastSegment = (whole: string): string => {
	if (whole.length > SEARCHED) {
		return whole;
	}
	const name = whole.replace(HASH, "");
	let [start, dotted, depth] = [0, 0, 0];
	for (let index = 0; index < name.length; index++) {
		const letter = name[index] as string;
		if ("<([{".includes(letter)) {
			depth++;
		} else if (">)]}".includes(letter)) {
			// The arrow of a return type closes nothing.
			depth -= depth > 0 && name[index - 1] !== "-" ? 1 : 0;
		} else if (depth === 0 && letter === "/") {
			start = index + 1;
		} else if (depth === 0 && letter === ".") {
			COPY.lastIndex = index + 1;
			dotted = COPY.test(name) ? dotted : index + 1;
		} else if (depth === 0 && name.startsWith("::", index)) {
			index++;
			start = name[index + 1] === "{" ? start : index + 1;
		}
	}
	return name.slice(start || dotted);
};
