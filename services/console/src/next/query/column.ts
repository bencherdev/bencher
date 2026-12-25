import type { JsonNewFormula } from "../../types/bencher";
import { canonicalJson, formulaKey, isObject, onlyMeasure } from "./formula";

/** A column of a plot: a whole measure by its UUID, or any other formula. */
export type Column = string | JsonNewFormula;

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export const isUuid = (text: string): boolean => UUID.test(text);

/** A formula as a column: its measure when it is a whole measure with no name of its own. */
export const columnOf = (formula: JsonNewFormula): Column => {
	const { expression: _expression, variables: _variables, ...own } = formula;
	const only = onlyMeasure(formula);
	return only &&
		isUuid(only.measure) &&
		Object.keys({ ...own, ...only }).length === 1
		? only.measure
		: formula;
};

/** A column as the formula it is. */
export const formulaOf = (column: Column): JsonNewFormula =>
	typeof column === "string"
		? { expression: "m", variables: { m: { measure: column } } }
		: column;

/** What a column draws, which its name and units do not change. */
export const calculationOf = (column: Column): string => {
	const formula = formulaOf(column);
	const only = onlyMeasure(formula);
	return only ? canonicalJson(only) : formulaKey(formula);
};

/** The columns as a link and the API list them: the measures that come first, then every other column as a formula. */
export const columnLists = (columns: readonly Column[]) => {
	const at = columns.findIndex((column) => typeof column !== "string");
	const first = at < 0 ? columns.length : at;
	return {
		measures: columns.slice(0, first) as string[],
		formulas: columns
			.slice(first)
			.map((column) => canonicalJson(formulaOf(column))),
	};
};

/** The column a link spells as JSON, or none when that is not a formula's shape. */
export const readFormula = (text: string): Column[] => {
	let value: unknown;
	try {
		// The API reads a null as nothing given.
		value = JSON.parse(text, (_, entry) => entry ?? undefined);
	} catch {
		return [];
	}
	return isFormula(value) ? [columnOf(value)] : [];
};

const isText = (value: unknown): boolean =>
	value === undefined || typeof value === "string";

const isFormula = (value: unknown): value is JsonNewFormula =>
	isObject(value) &&
	typeof value.expression === "string" &&
	isText(value.name) &&
	isText(value.units) &&
	(value.variables === undefined ||
		(isObject(value.variables) &&
			Object.values(value.variables).every(isObject)));
