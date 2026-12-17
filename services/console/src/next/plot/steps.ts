import { changeOf, formatMeasure } from "./format";
import { versionPoints } from "./median";
import type { MeasureBetter } from "../../types/bencher";
import type { PlotChangepoint, PlotData, PlotLine } from "./types";

/** Where a changepoint's glyph sits: on the median of its version, at the version's first report. */
export interface PlotStep {
	/** An index into `x`. */
	index: number;
	y: number;
	changepoint: PlotChangepoint;
}

/** The line's changepoints where it has a value on their version. */
export const stepsOf = (data: PlotData, line: PlotLine): PlotStep[] => {
	const changepoints = line.changepoints ?? [];
	if (changepoints.length === 0) {
		return [];
	}
	const points = new Map(
		versionPoints(data, line.faint ?? line.y).map((point) => [
			point.version,
			point,
		]),
	);
	return changepoints.flatMap((changepoint) => {
		const point = points.get(changepoint.version);
		return point ? [{ index: point.index, y: point.median, changepoint }] : [];
	});
};

/** What a pinned readout says of a changepoint. */
export const stepFacts = (
	changepoint: PlotChangepoint,
	units: string,
	better?: MeasureBetter,
) => ({
	version: `v${changepoint.version}`,
	before: formatMeasure(changepoint.before, units),
	after: formatMeasure(changepoint.after, units),
	// Only a side its model guards records a changepoint, so without a direction a fall is as much a regression as a rise.
	change: changeOf(changepoint.after, changepoint.before, "both", better),
	status: changepoint.status === "active" ? "Active" : "Dismissed",
});
