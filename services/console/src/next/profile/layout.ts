import { amountOf, isClear, movedOf, type Part, type View } from "./changes";
import type { Flame, Side } from "./flame";

/** The boxes of one row, left to right. */
export interface Row {
	nodes: number[];
	/** What a box stands for when it is not its node alone. */
	many: (Many | undefined)[];
	lefts: number[];
	widths: number[];
	/** Pixels in one unit of a node's width. */
	scale: number;
}

/** Neighbors under one caller that are drawn as one box. */
export interface Many {
	/** How many there are, without what they called. */
	frames: number;
	/** Where the last of them ends. */
	end: number;
	own: Part;
	base: Part | undefined;
	/** How far the one that changed most did, by either sign. */
	moved: number;
}

/** The narrowest frame drawn as a box of its own, in CSS pixels: one for it, and one for the gap that tells it from the next. */
const NARROWEST = 2;

/** Whether any one of them changed, whatever they do together. */
export const holdsChange = ({ frames, moved }: Many): boolean =>
	isClear(moved, frames);

/** How wide a node is: both sides of a comparison together, so a frame that one side lacks is still seen. */
export const widthOf = (flame: Flame, view: View, node: number): number =>
	amountOf(flame.own, node, view) +
	(flame.base ? amountOf(flame.base, node, view) : 0);

/**
 * The rows of the graph from the root down, `width` wide. The zoomed node and
 * its callers fill the width. Neighbors too narrow to see are one box with
 * nothing under it, so a row never has more boxes than pixels.
 */
export const layoutOf = (
	flame: Flame,
	view: View,
	zoom: number,
	width: number,
): Row[] => {
	const scale = width / widthOf(flame, view, zoom);
	const rows: Row[] = callersOf(flame, zoom).map((node) => ({
		nodes: [node],
		many: [undefined],
		lefts: [0],
		widths: [width],
		scale,
	}));
	for (let above = rows.at(-1); above; ) {
		const row: Row = { nodes: [], many: [], lefts: [], widths: [], scale };
		// Above the zoom there are only its callers, so this starts at the zoom itself.
		above.nodes.forEach((parent, index) => {
			if ((above as Row).many[index]) {
				return;
			}
			const end = flame.end[parent] as number;
			let left = (above as Row).lefts[index] as number;
			let many: Many | undefined;
			for (let node = parent + 1; node < end; ) {
				const next = flame.end[node] as number;
				const wide = widthOf(flame, view, node) * scale;
				if (wide >= NARROWEST) {
					many = undefined;
				} else if (many) {
					(row.widths[row.widths.length - 1] as number) += wide;
				}
				if (!many) {
					many = wide < NARROWEST ? noneOf(flame) : undefined;
					row.nodes.push(node);
					row.many.push(many);
					row.lefts.push(left);
					row.widths.push(wide);
				}
				if (many) {
					many.frames++;
					many.end = next;
					addTo(many.own, flame.own, node);
					if (many.base && flame.base) {
						addTo(many.base, flame.base, node);
					}
					many.moved = Math.max(
						many.moved,
						Math.abs(movedOf(flame, node, view)),
					);
				}
				left += wide;
				node = next;
			}
		});
		above = row.nodes.length > 0 ? row : undefined;
		if (above) {
			rows.push(above);
		}
	}
	return rows;
};

const noneOf = (flame: Flame): Many => ({
	frames: 0,
	end: 0,
	own: { time: 0, squares: 0 },
	base: flame.base && { time: 0, squares: 0 },
	moved: 0,
});

const addTo = (part: Part, side: Side, node: number) => {
	part.time += side.time[node] as number;
	part.squares += side.squares[node] as number;
};

/** The node and its callers, from the root down. */
export const callersOf = (flame: Flame, node: number): number[] => {
	const callers: number[] = [];
	for (let at = node; at >= 0; at = flame.parent[at] as number) {
		callers.push(at);
	}
	return callers.reverse();
};

/** The node at `x` in a row. */
export const nodeUnder = (
	flame: Flame,
	view: View,
	row: Row,
	x: number,
): number | undefined => {
	let [low, high] = [0, row.lefts.length];
	while (low < high) {
		const middle = (low + high) >> 1;
		if ((row.lefts[middle] as number) <= x) {
			low = middle + 1;
		} else {
			high = middle;
		}
	}
	const box = low - 1;
	let left = row.lefts[box] ?? 0;
	if (x >= left + (row.widths[box] ?? 0)) {
		return undefined;
	}
	let node = row.nodes[box] as number;
	for (const many = row.many[box]; many; ) {
		const next = flame.end[node] as number;
		left += widthOf(flame, view, node) * row.scale;
		if (x < left || next >= many.end) {
			break;
		}
		node = next;
	}
	return node;
};

/** Where a node is in the graph, or nothing when the zoom leaves it out. */
export const boxOf = (
	flame: Flame,
	view: View,
	zoom: number,
	width: number,
	node: number,
): { left: number; width: number } | undefined => {
	if (holds(flame, node, zoom)) {
		return { left: 0, width };
	}
	if (!holds(flame, zoom, node)) {
		return undefined;
	}
	const scale = width / widthOf(flame, view, zoom);
	let left = 0;
	for (let at = node; at !== zoom; at = flame.parent[at] as number) {
		let before = (flame.parent[at] as number) + 1;
		while (before < at) {
			left += widthOf(flame, view, before) * scale;
			before = flame.end[before] as number;
		}
	}
	return { left, width: widthOf(flame, view, node) * scale };
};

/** Whether `node` is `inner` or one of its callers. */
export const holds = (flame: Flame, node: number, inner: number): boolean =>
	node <= inner && inner < (flame.end[node] as number);
