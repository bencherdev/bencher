import {
	AlertStatus,
	type JsonConsoleModel,
	type JsonConsolePerf,
	ModelTest,
} from "../../types/bencher";
import { plotChangepoints } from "../plot/changepoints";
import type { PlotData, PlotLine } from "../plot/types";
import { formulaKey } from "../query/formula";
import { lineKey } from "../query/line";
import { plotMeasures } from "./columns";

/** The plot query's answer as the plot draws it, each line named by its key. */
export const plotData = (perf: JsonConsolePerf): PlotData => ({
	x: perf.points.x,
	report: perf.points.report,
	...(perf.points.iteration && { iteration: perf.points.iteration }),
	reports: perf.reports,
	measures: plotMeasures(perf),
	lines: perf.lines.flatMap((line): PlotLine[] => {
		const branch = perf.branches[line.branch];
		const testbed = perf.testbeds[line.testbed];
		const benchmark = perf.benchmarks[line.benchmark];
		const variant = perf.variants[line.variant];
		const formula = perf.formulas[line.formula];
		if (!(branch && testbed && benchmark && variant && formula)) {
			return [];
		}
		// A line with no measure is calculated.
		const measure =
			line.measure === undefined ? undefined : perf.measures[line.measure];
		const { series } = line;
		const model =
			line.model === undefined ? undefined : perf.models[line.model];
		return [
			{
				id: lineKey({
					branch: branch.uuid,
					testbed: testbed.uuid,
					benchmark: benchmark.uuid,
					parameters: variant.parameters,
					measure: measure?.uuid ?? formulaKey(formula),
					metric: line.metric,
				}),
				benchmark: benchmark.name,
				parameters: variant.parameters,
				measure: line.formula,
				metric: line.metric,
				...(!measure && { derived: true }),
				branch: branch.name,
				testbed: testbed.name,
				alerting: series.alerts.some(
					({ status }) => status === AlertStatus.Active,
				),
				...(model && { model: modelText(model) }),
				watched: line.changepoint_model !== undefined,
				y: series.y,
				...(series.baseline && { baseline: series.baseline }),
				...(series.lower && { lower: series.lower }),
				...(series.upper && { upper: series.upper }),
				alerts: series.alerts.map(({ index }) => index),
				raised: series.alerts.map(({ index, uuid, status }) => ({
					index,
					uuid,
					status,
				})),
				...(line.changepoints && {
					changepoints: plotChangepoints(line.changepoints),
				}),
			},
		];
	}),
});

const modelText = (model: JsonConsoleModel): string => {
	const sides = [
		model.lower_boundary == null ? undefined : "lower",
		model.upper_boundary == null ? undefined : "upper",
	].filter((side) => side !== undefined);
	return [TESTS[model.test], sides.join(" and ")].join(" ").trim();
};

const TESTS: Record<ModelTest, string> = {
	[ModelTest.Static]: "static",
	[ModelTest.Percentage]: "percentage",
	[ModelTest.ZScore]: "z-score",
	[ModelTest.TTest]: "t-test",
	[ModelTest.LogNormal]: "log normal",
	[ModelTest.Iqr]: "IQR",
	[ModelTest.DeltaIqr]: "delta IQR",
};
