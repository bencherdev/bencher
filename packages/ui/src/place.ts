/** What a menu keeps clear at each edge of the screen. */
const EDGE = 8;

/**
 * Where to start a box of this size, along a screen this long, so that it is
 * wholly on it: at `at` when it fits there, else as near to it as it does. A
 * box longer than the screen starts at the screen's edge.
 */
export const onScreen = (at: number, size: number, screen: number) => {
	const edge = Math.max(0, Math.min(EDGE, (screen - size) / 2));
	return Math.max(edge, Math.min(at, screen - edge - size));
};
