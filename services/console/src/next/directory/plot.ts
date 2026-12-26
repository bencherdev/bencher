import { transform, yRange, yScale } from "../plot/scale";
import type { Point, Read } from "./document";

/** The plot's own units, which stretch to the card: 2 to a pixel down, and about 2 across. */
export const WIDTH = 800;
export const HEIGHT = 216;

/** Room for half a line's width, so a line along an edge is whole. */
const INSET = 2;

/** A wait of more than this share of the plot's time, and this many of the line's usual waits, is a time with no runs. */
const QUIET_SHARE = 0.15;
const QUIET_WAITS = 6;

/** Where a point draws. */
type Place = readonly [x: number, y: number];

export interface Drawn {
	slot: number;
	line: string;
	/** Across each time with no runs. */
	gap: string;
}

/** Each line's paths, every line on 1 scale, the console's automatic one, over time. */
export const drawnLines = (
	lines: Pick<Read["plot"]["lines"][number], "slot" | "points">[],
): Drawn[] => {
	const points = lines.flatMap((line) => line.points);
	const times = points.map(([time]) => time);
	const values = points.map(([, value]) => value);
	const from = Math.min(...times);
	const span = Math.max(...times) - from;
	const min = Math.min(...values);
	const max = Math.max(...values);
	const scale = yScale("auto", min, max);
	const { fwd } = transform(scale);
	const [low, high] = yRange(scale, min, max);
	const bottom = fwd(low);
	const rise = fwd(high) - bottom;
	const place = ([time, value]: Point): Place => [
		INSET + Math.round(((time - from) / (span || 1)) * (WIDTH - 2 * INSET)),
		HEIGHT -
			INSET -
			Math.round(((fwd(value) - bottom) / rise) * (HEIGHT - 2 * INSET)),
	];
	return lines.map(({ slot, points }) => ({
		slot,
		...paths(points, span * QUIET_SHARE, place),
	}));
};

/** A line's paths, in steps from point to point, which take the fewest bytes. */
const paths = (
	points: readonly Point[],
	longest: number,
	place: (point: Point) => Place,
): Pick<Drawn, "line" | "gap"> => {
	const waits = points.slice(1).map(([time], index) => {
		const [before] = points[index] as Point;
		return time - before;
	});
	const usual = waits.toSorted((a, b) => a - b)[waits.length >> 1] ?? 0;
	const quiet = waits.map(
		(wait) => wait > longest && wait > usual * QUIET_WAITS,
	);
	let line = "";
	let gap = "";
	let [x, y] = [0, 0];
	points.forEach((point, index) => {
		const [toX, toY] = place(point);
		if (index > 0 && !quiet[index - 1]) {
			line += `l${toX - x} ${toY - y}`;
		} else {
			line += `M${toX} ${toY}`;
			// A run alone between 2 such times is a dot.
			if (quiet[index] ?? index === points.length - 1) {
				line += "h0";
			}
			if (index > 0) {
				gap += `M${x} ${y}L${toX} ${toY}`;
			}
		}
		[x, y] = [toX, toY];
	});
	return { line, gap };
};
