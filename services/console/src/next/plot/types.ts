// The plot's input mirrors the console's plot query: columns aligned on one
// shared x, so uPlot takes them as they arrive.

import type { MeasureBetter } from "../../types/bencher";
import type { MeasureUnits } from "./units";

export type PlotParameterValue = string | number | boolean;

interface PlotReport {
	uuid: string;
	version: number;
	hash?: string;
	/** The first line of the hash's commit message. */
	title?: string;
}

/** What an axis draws: a measure, or the values of a formula. */
export interface PlotMeasure extends MeasureUnits {
	name: string;
	/** Its name is a formula's expression, which is cut at its end. */
	expression?: boolean;
	better?: MeasureBetter;
}

export interface PlotLine {
	/** Stable across requests; the query's hidden and focused lines name it. */
	id: string;
	benchmark: string;
	parameters: Readonly<Record<string, PlotParameterValue>>;
	/** An index into `measures`, which picks the line's y axis: the first measure draws on the left axis or the top plot. */
	measure: number;
	/** Absent when a derived line reads more than one. */
	metric?: string | undefined;
	branch: string;
	testbed: string;
	alerting: boolean;
	/** Calculated by a formula, so no threshold checks it. */
	derived?: boolean;
	/** The threshold model behind the line's limits, as the boundary names it. */
	model?: string;
	/** Whether only a changepoint model watches the line. */
	watched?: boolean;
	/** Aligned to `x`, with null where the line has no point. */
	y: readonly (number | null)[];
	/** Where a report ran the line more than once, `y` at the one iteration of each report its line runs through. */
	through?: readonly (number | null)[];
	baseline?: readonly (number | null)[];
	lower?: readonly (number | null)[];
	upper?: readonly (number | null)[];
	/** Indices into `x` of the points that alerted. */
	alerts: readonly number[];
	/** The alert behind each marker, where the page can open it. */
	raised?: readonly PlotAlert[];
	/** In the median view, the values behind the line's medians, drawn faint. */
	faint?: readonly (number | null)[];
	/** Its active and dismissed changepoints, in version order. */
	changepoints?: readonly PlotChangepoint[];
}

/** An alert at a point of a line: a marker no longer active draws muted. */
export interface PlotAlert {
	/** An index into `x`. */
	index: number;
	uuid: string;
	status: "active" | "dismissed" | "silenced";
}

/** A version at which a line stepped: a glyph on the line, muted once dismissed. */
export interface PlotChangepoint {
	uuid: string;
	version: number;
	/** The means before and from the changepoint on. */
	before: number;
	after: number;
	status: "active" | "dismissed";
}

export interface PlotData {
	/** Report start times in milliseconds, ascending. */
	x: readonly number[];
	/** The report of each point, an index into `reports`. */
	report: readonly number[];
	/** The iteration of each point, counting from 0; absent when every point is the first. */
	iteration?: readonly number[];
	reports: readonly PlotReport[];
	/** What the points leave out of their window; empty or absent when they are all there. */
	note?: string;
	measures: readonly PlotMeasure[];
	lines: readonly PlotLine[];
}

export type PlotXAxis = "date" | "version";

export type PlotScale = "auto" | "linear" | "log";

/** Each report's points, or the median of each version's. */
export type PlotPoints = "reports" | "median";

export type PlotLayout = "dual" | "stacked";

/** Explore and the public plot, a Plots tile, or a row expanded in place. */
export type PlotSize = "full" | "tile" | "row";
