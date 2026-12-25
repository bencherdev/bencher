import type { JsonNewFormula } from "../../../types/bencher";
import { type Column, formulaOf } from "../../query/column";
import { canonicalJson, onlyMeasure } from "../../query/formula";
import { MAX_ENTRIES } from "../../query/query";
import {
	type Binding,
	type Bindings,
	type Measure,
	type Sources,
	bindingOf,
	boundTo,
	isBound,
	nameFor,
} from "./names";
import type { Parser } from "./parser";

/** A formula as its fields hold it. */
export interface Draft {
	expression: string;
	name: string;
	units: string;
	variables: Bindings;
}

export type Field = "expression" | "name" | "units";

export const UNITLESS = "unitless";

/** A column as its formula's fields open. */
export const draftOf = (column: Column): Draft => {
	const { expression, name, units, variables } = formulaOf(column);
	return {
		expression,
		name: name ?? "",
		units: units ?? UNITLESS,
		variables: variables ?? {},
	};
};

/** A new formula as it opens: the first measure on the plot, or else the project's first. */
export const newDraft = (
	columns: readonly Column[],
	measures: readonly Measure[],
): Draft => {
	const plotted = columns
		.map((column) => onlyMeasure(formulaOf(column))?.measure)
		.find((uuid) => uuid !== undefined);
	const measure =
		measures.find(({ uuid }) => uuid === plotted) ??
		measures.find(({ archived }) => !archived);
	const name = measure && nameFor(measure.slug);
	return {
		expression: name ?? "",
		name: "",
		units: UNITLESS,
		variables: measure && name ? { [name]: { measure: measure.uuid } } : {},
	};
};

/** The draft with each name it spells bound, where the project has something of that name. A binding stays, one to a deleted measure too, so nothing takes its place unasked. */
export const bound = (
	draft: Draft,
	sources: Sources,
	parser: Parser,
): Draft => {
	const found = bindingsOf(
		parser.read(draft.expression).names,
		(name) => boundTo(draft.variables, name) ?? bindingOf(name, sources),
	);
	return { ...draft, variables: { ...draft.variables, ...found } };
};

/** Each name that `read` finds a binding for, with it. */
const bindingsOf = (
	names: readonly string[],
	read: (name: string) => Binding | undefined,
): Bindings =>
	Object.fromEntries(
		names.flatMap((name) => {
			const binding = read(name);
			return binding ? [[name, binding]] : [];
		}),
	);

/** The draft as a formula to send. A space at an end is no edit, and a formula that is only 1 variable has its measure's units. */
export const formulaFrom = (draft: Draft, parser: Parser): JsonNewFormula => {
	const expression = draft.expression.trim();
	const { names, identity } = parser.read(expression);
	const name = draft.name.trim();
	const units = draft.units.trim();
	return {
		...(name && { name }),
		expression,
		variables: bindingsOf(names, (variable) =>
			boundTo(draft.variables, variable),
		),
		...(units && identity === undefined && { units }),
	};
};

/** What tells a column from any other, its name and units among it. */
export const columnKey = (column: Column): string => canonicalJson(column);

const encoder = new TextEncoder();
/** What the API takes of a name and of units, in bytes. */
const MAX_BYTES = 64;

/** What a formula calculates, compared as the API does. */
const sameCalculation = (
	a: JsonNewFormula,
	b: JsonNewFormula,
	parser: Parser,
): boolean => {
	const [only, other] = [onlyMeasure(a), onlyMeasure(b)];
	return only || other
		? canonicalJson(only) === canonicalJson(other)
		: canonicalJson(a.variables) === canonicalJson(b.variables) &&
				parser.read(a.expression).calculation ===
					parser.read(b.expression).calculation;
};

const measuresOf = (formula: JsonNewFormula): string[] =>
	Object.values(formula.variables ?? {}).flatMap((binding) =>
		"measure" in binding ? [binding.measure] : [],
	);

export interface Judged {
	/** The variables the expression spells. */
	names: string[];
	formula: JsonNewFormula;
	/** The one measure the formula is, when it reads one. */
	measure: Measure | undefined;
	/** A new formula that is only a whole measure draws nothing until Done. */
	waiting: boolean;
	/** It differs from what it opened as. */
	edited: boolean;
	/** What keeps it from the plot, and the field that has it. */
	fault: { text: string; field: Field } | undefined;
}

/** The draft as it stands, among the plot's `others`. */
export const judge = (
	draft: Draft,
	{
		fresh,
		start,
		others,
		sources,
		parser,
	}: {
		/** It is a new formula. */
		fresh: boolean;
		/** The key of the formula it opened as. */
		start: string;
		others: readonly Column[];
		sources: Sources;
		parser: Parser;
	},
): Judged => {
	const formula = formulaFrom(draft, parser);
	const { names, identity, fault: broken } = parser.read(draft.expression);
	const binding =
		identity === undefined ? undefined : boundTo(draft.variables, identity);
	const only =
		binding && "measure" in binding && isBound(binding, sources)
			? binding
			: undefined;
	const waiting = fresh && only !== undefined && only.metric === undefined;
	const edited = columnKey(formula) !== start;
	const fault = (): Judged["fault"] => {
		const at = (field: Field, text: string) => ({ field, text });
		if (broken !== undefined) {
			return at("expression", broken);
		}
		const loose = names.find(
			(name) => !isBound(boundTo(draft.variables, name), sources),
		);
		if (loose !== undefined) {
			return at("expression", `${loose} is not bound`);
		}
		if (measuresOf(formula).length === 0) {
			return at("expression", "no measure");
		}
		const units = draft.units.trim();
		if (identity === undefined && units === "") {
			return at("units", "no units");
		}
		const formulas = others.map(formulaOf);
		if (
			(edited || !waiting) &&
			formulas.some((other) => sameCalculation(other, formula, parser))
		) {
			return at("expression", "already plotted");
		}
		const measures = new Set([...formulas, formula].flatMap(measuresOf));
		if (measures.size > MAX_ENTRIES) {
			return at("expression", `${measures.size} of ${MAX_ENTRIES} measures`);
		}
		const name = encoder.encode(draft.name.trim()).length;
		if (name > MAX_BYTES) {
			return at("name", `name ${name} of ${MAX_BYTES}`);
		}
		const long = encoder.encode(units).length;
		return identity === undefined && long > MAX_BYTES
			? at("units", `units ${long} of ${MAX_BYTES}`)
			: undefined;
	};
	return {
		names,
		formula,
		measure: sources.measures.find(({ uuid }) => uuid === only?.measure),
		waiting,
		edited,
		fault: fault(),
	};
};
