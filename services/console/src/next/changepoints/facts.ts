import type { JsonChangepoint } from "../../types/bencher";
import { type Guard, changeOf, formatMeasure } from "../plot/format";
import { fullName, tagsOf } from "../plot/readout";
import { shortHash } from "../reports/format";

// A threshold with no metric checks the conventional name.
const VALUE = "value";

/** What a changepoint's row and page name and state, from the changepoint alone. */
export const factsOf = (changepoint: JsonChangepoint) => {
	const { threshold, benchmark, variant, metric } = changepoint;
	const model = threshold.changepoint_model;
	const lower = model?.lower_boundary != null;
	const upper = model?.upper_boundary != null;
	const guard: Guard = lower && upper ? "both" : lower ? "lower" : "upper";
	const units = threshold.measure.units;
	const version = threshold.branch.head.version;
	return {
		benchmark: benchmark.name,
		tags: tagsOf(variant.parameters),
		metric: metric === VALUE ? undefined : metric,
		measure: threshold.measure.name,
		branch: threshold.branch.name,
		testbed: threshold.testbed.name,
		name: fullName(
			benchmark.name,
			variant.parameters,
			threshold.measure.name,
			metric,
		),
		version: versionText(version),
		before: formatMeasure(changepoint.mean_before, units),
		after: formatMeasure(changepoint.mean_after, units),
		change: changeOf(
			changepoint.mean_after,
			changepoint.mean_before,
			guard,
			threshold.measure.better,
		),
		pvalue: String(Number(changepoint.pvalue.toPrecision(2))),
		model,
		threshold: threshold.uuid,
	};
};

export type ChangepointFacts = ReturnType<typeof factsOf>;

/** A version as a run's link shows it: its short hash beside its number. */
export const versionText = (
	version: { number: number; hash?: string } | undefined,
) =>
	version === undefined
		? ""
		: [`v${version.number}`, shortHash(version.hash)]
				.filter(Boolean)
				.join(" · ");

/** When a changepoint last changed status, or was confirmed, in milliseconds. */
export const modifiedOf = (changepoint: JsonChangepoint) =>
	Date.parse(changepoint.modified);
