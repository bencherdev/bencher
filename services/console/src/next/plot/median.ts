import type { PlotData, PlotLine } from "./types";

/** One version of a line as the median view draws it. */
export interface VersionPoint {
	version: number;
	/** The point of the version's first report that the line has a value at. */
	index: number;
	median: number;
}

/** Each version the line has a value at, in the order of their first reports. */
export const versionPoints = (
	data: Pick<PlotData, "report" | "reports">,
	y: readonly (number | null)[],
): VersionPoint[] => {
	const versions = new Map<number, { index: number; values: number[] }>();
	y.forEach((value, index) => {
		const version = data.reports[data.report[index] ?? -1]?.version;
		if (value == null || version === undefined) {
			return;
		}
		const entry = versions.get(version);
		if (entry) {
			entry.values.push(value);
		} else {
			versions.set(version, { index, values: [value] });
		}
	});
	return [...versions].map(([version, { index, values }]) => ({
		version,
		index,
		median: median(values),
	}));
};

const median = (values: readonly number[]): number => {
	const sorted = [...values].sort((a, b) => a - b);
	const middle = sorted.length >> 1;
	const upper = sorted[middle] ?? 0;
	return sorted.length % 2 === 1
		? upper
		: ((sorted[middle - 1] ?? upper) + upper) / 2;
};

/** Each line through its versions' medians, with its values faint behind it. */
export const medianView = (data: PlotData): PlotData => ({
	...data,
	lines: data.lines.map((line): PlotLine => {
		const y: (number | null)[] = line.y.map(() => null);
		for (const { index, median } of versionPoints(data, line.y)) {
			y[index] = median;
		}
		return { ...line, y, faint: line.y };
	}),
});
