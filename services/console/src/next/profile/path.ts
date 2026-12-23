import type { Flame } from "./flame";

/** A short name for a node, for a URL, by the functions from the root to it: a link opens the frame it was made for, whatever else ran. */
export const pathOf = (flame: Flame, node: number): string =>
	(flame.path[node] as number).toString(36);

/** The node a path names, if the graph has it. */
export const nodeOf = (flame: Flame, path: string): number | undefined => {
	const node = flame.path.indexOf(Number.parseInt(path, 36));
	return node === -1 ? undefined : node;
};
