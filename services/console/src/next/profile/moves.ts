import type { Flame } from "./flame";
import { callersOf, holds } from "./layout";

export type Arrow = "ArrowUp" | "ArrowDown" | "ArrowLeft" | "ArrowRight";

/** Where an arrow key goes from a node: its caller, its widest child, or the sibling beside it, among what `zoom` draws. */
export const moveFrom = (
	flame: Flame,
	node: number,
	arrow: Arrow,
	zoom: number,
): number => {
	const parent = flame.parent[node] as number;
	if (arrow === "ArrowUp") {
		return Math.max(parent, 0);
	}
	// A caller of the zoom has nothing drawn beside it, and one child under it.
	const above = holds(flame, node, zoom);
	if (arrow === "ArrowDown") {
		if (above && node !== zoom) {
			return callersOf(flame, zoom)[
				(flame.depth[node] as number) + 1
			] as number;
		}
		return node + 1 < (flame.end[node] as number) ? node + 1 : node;
	}
	if (above) {
		return node;
	}
	if (arrow === "ArrowRight") {
		const next = flame.end[node] as number;
		return next < (flame.end[parent] as number) ? next : node;
	}
	let before = parent + 1;
	while (before < node && (flame.end[before] as number) < node) {
		before = flame.end[before] as number;
	}
	return before;
};
