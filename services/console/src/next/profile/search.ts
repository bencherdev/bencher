import type { View } from "./changes";
import type { Flame } from "./flame";
import { holds, widthOf } from "./layout";

/** What a search by name found. */
export interface Found {
	/** How many matching nodes come before each node, and after the last, in all. */
	before: Uint32Array;
	nodes: number;
	/** The matching nodes under no other, which together hold every match's time once. */
	tops: readonly number[];
}

/** The nodes whose name holds what is typed, in any case; nothing while nothing is typed. */
export const searchFor = (flame: Flame, typed: string): Found | undefined => {
	const wanted = typed.trim().toLowerCase();
	if (wanted === "") {
		return undefined;
	}
	const matches = flame.strings.map((string) =>
		string.toLowerCase().includes(wanted),
	);
	const { length } = flame.frame;
	const before = new Uint32Array(length + 1);
	const tops: number[] = [];
	let [nodes, inside] = [0, 0];
	for (let node = 0; node < length; node++) {
		const name = flame.functions.name[flame.frame[node] as number];
		if (name !== undefined && matches[name]) {
			nodes++;
			if (node >= inside) {
				tops.push(node);
				inside = flame.end[node] as number;
			}
		}
		before[node + 1] = nodes;
	}
	return { before, nodes, tops };
};

/** The match that takes the most among those inside the zoom; where it has none inside, a caller that it draws, else the widest of all. */
export const widestMatch = (
	flame: Flame,
	view: View,
	{ before, tops }: Found,
	zoom: number,
): number | undefined => {
	const inside: number[] = [];
	const end = flame.end[zoom] as number;
	for (let node = zoom; node < end; ) {
		const next = flame.end[node] as number;
		const matches = before[node] !== before[node + 1];
		if (matches) {
			inside.push(node);
		}
		// Past all it holds, when it is a match or holds none.
		node = matches || before[node] === before[next] ? next : node + 1;
	}
	const caller = tops.find((top) => holds(flame, top, zoom));
	const among =
		inside.length > 0 ? inside : caller === undefined ? tops : [caller];
	const width = (node: number) => widthOf(flame, view, node);
	return among.reduce<number | undefined>(
		(best, node) =>
			best === undefined || width(node) > width(best) ? node : best,
		undefined,
	);
};
