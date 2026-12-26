import { MAX_POINTS, type Point } from "./document";

/**
 * At most `MAX_POINTS` of a line's points: its first, its last, its lowest, its
 * highest, and the rest evenly apart, so a card never hides the line's spike.
 */
export const thinned = (points: readonly Point[]): Point[] => {
	if (points.length <= MAX_POINTS) {
		return [...points];
	}
	let low = 0;
	let high = 0;
	points.forEach(([, value], index) => {
		if (value < (points[low]?.[1] ?? value)) {
			low = index;
		}
		if (value > (points[high]?.[1] ?? value)) {
			high = index;
		}
	});
	const even = MAX_POINTS - 2;
	const kept = new Set([low, high]);
	for (let step = 0; step < even; step++) {
		kept.add(Math.round((step * (points.length - 1)) / (even - 1)));
	}
	return points.filter((_, index) => kept.has(index));
};
