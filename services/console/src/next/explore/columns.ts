import type { JsonConsolePerf, JsonNewFormula } from "../../types/bencher";
import type { PlotMeasure } from "../plot/types";
import { onlyMeasure } from "../query/formula";

/** A formula's name, else that of `measure`, the one it is, else its expression, with the units it has or else its measure's. */
export const namedFormula = (
	formula: JsonNewFormula,
	measure: { name: string; units?: string | undefined } | undefined,
) => {
	const name = formula.name ?? measure?.name;
	return {
		name: name ?? formula.expression,
		units: formula.units ?? measure?.units,
		...(name === undefined && { expression: true }),
	};
};

/** What each formula of the answer draws, as the plot titles it. */
export const plotMeasures = (
	perf: Pick<JsonConsolePerf, "formulas" | "measures">,
): PlotMeasure[] =>
	perf.formulas.map((formula) => {
		const only = onlyMeasure(formula)?.measure;
		const measure = perf.measures.find(({ uuid }) => uuid === only);
		return {
			...namedFormula(formula, measure),
			units: formula.units,
			scale: formula.scale,
			...(measure?.better && { better: measure.better }),
		};
	});
