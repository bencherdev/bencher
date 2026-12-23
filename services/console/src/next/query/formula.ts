import type { JsonNewFormula } from "../../types/bencher";

// Apart from the columns of a query, so a page that draws a plot and has no query loads only what names its lines.

type Calculation = Pick<JsonNewFormula, "expression" | "variables">;

export const isObject = (value: unknown): value is Record<string, unknown> =>
	typeof value === "object" && value !== null && !Array.isArray(value);

/** JSON whose objects list their keys in one order, and leave out those with no value. */
export const canonicalJson = (value: unknown): string =>
	JSON.stringify(value, (_, entry) =>
		isObject(entry)
			? Object.fromEntries(
					Object.entries(entry).sort(([a], [b]) => (a < b ? -1 : 1)),
				)
			: entry,
	);

/** What a formula calculates, for the keys of its lines: a rename or other units leave them as they are. */
export const formulaKey = ({ expression, variables }: Calculation): string =>
	canonicalJson({ expression, variables });

const VARIABLE = /^[a-z_][a-z0-9_]{0,31}$/;

/** What a formula reads when that is all of it, which draws the measure's own lines. */
export const onlyMeasure = ({ expression, variables }: Calculation) => {
	let text = expression.trim();
	while (text.startsWith("(") && text.endsWith(")")) {
		text = text.slice(1, -1).trim();
	}
	const binding = VARIABLE.test(text) ? variables?.[text] : undefined;
	return binding && "measure" in binding ? binding : undefined;
};
