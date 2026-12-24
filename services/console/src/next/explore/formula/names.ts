import type { JsonNewFormula } from "../../../types/bencher";
import { canonicalJson } from "../../query/formula";
import type { Parameters } from "../../query/query";
import { shownValue } from "../../tag";
import type { Parser } from "./parser";

/** What a variable reads. */
export type Binding = NonNullable<JsonNewFormula["variables"]>[string];
export type Bindings = Readonly<Record<string, Binding>>;

/** What `variables` bind a name to. A name may be one that every object inherits, such as `constructor`. */
export const boundTo = (
	variables: Bindings,
	name: string,
): Binding | undefined =>
	Object.hasOwn(variables, name) ? variables[name] : undefined;

/** A measure of the project. */
export interface Measure {
	uuid: string;
	name: string;
	slug: string;
	units: string;
	/** An archived one still draws, and is never offered. */
	archived?: boolean;
}

/** What the variables of a formula can read. */
export interface Sources {
	measures: readonly Measure[];
	/** The parameters of each variant the query selects. */
	variants: readonly Parameters[];
	/** The metric names of each measure the plot or the formula reads, by its UUID. */
	metrics: ReadonlyMap<string, readonly string[]>;
}

const MAX_NAME = 32;

/** How the API spells `text` where a formula leaves a variable unbound. */
const spelling = (text: string): string =>
	text.replace(/[^a-z0-9]/gu, "_").replace(/^[0-9]/, "_");

/** `text` as the name of a variable, which holds only `a` to `z`, digits, and `_`. */
export const nameFor = (text: string): string =>
	spelling(text.toLowerCase().replace(/^(?=[0-9])/, "_")).slice(0, MAX_NAME);

/** The item a variable spells: as it is, as the API reads it, or as the menu would name it. */
const spelled = <T>(
	items: readonly T[],
	text: (item: T) => string,
	name: string,
): T | undefined => {
	for (const read of [(of: string) => of, spelling, nameFor]) {
		const item = items.find((each) => read(text(each)) === name);
		if (item !== undefined) {
			return item;
		}
	}
	return undefined;
};

/** What a name binds to by itself: a measure by its slug, or else a parameter by its key. */
export const bindingOf = (
	name: string,
	{ measures, variants }: Sources,
): Binding | undefined => {
	const measure = spelled(measures, ({ slug }) => slug, name);
	if (measure) {
		return { measure: measure.uuid };
	}
	const keys = new Set(variants.flatMap(Object.keys));
	const parameter = spelled([...keys], (key) => key, name);
	return parameter === undefined ? undefined : { parameter };
};

/** Whether a binding reads something: a measure the project no longer has reads nothing. */
export const isBound = (
	binding: Binding | undefined,
	{ measures }: Sources,
): boolean =>
	binding !== undefined &&
	(!("measure" in binding) ||
		measures.some(({ uuid }) => uuid === binding.measure));

/** Something a variable can read, as a menu offers it. */
export interface Source {
	label: string;
	detail: string;
	/** What a search finds it by. */
	find: string;
	/** What a variable that reads it is named after. */
	name: string;
	binding: Binding;
	kind: "measure" | "parameter" | "metric";
	/** The measure of a metric. */
	of?: string;
}

const VALUES = 3;

/** Every measure, then every parameter key, then the metric names of the measures read. */
export const sourcesOf = ({
	measures,
	variants,
	metrics,
}: Sources): Source[] => {
	const samples = new Map<string, Set<string>>();
	for (const variant of variants) {
		for (const [key, value] of Object.entries(variant)) {
			samples.set(key, (samples.get(key) ?? new Set()).add(shownValue(value)));
		}
	}
	const offered = measures.filter(({ archived }) => !archived);
	return [
		...offered.map(
			({ uuid, name, slug, units }): Source => ({
				label: name,
				detail: units,
				find: `${name} ${nameFor(slug)}`,
				name: slug,
				binding: { measure: uuid },
				kind: "measure",
			}),
		),
		...[...samples].map(
			([key, values]): Source => ({
				label: `${key}=`,
				detail:
					[...values].slice(0, VALUES).join(", ") +
					(values.size > VALUES ? ", …" : ""),
				find: `${key} ${nameFor(key)}`,
				name: key,
				binding: { parameter: key },
				kind: "parameter",
			}),
		),
		...offered.flatMap(({ uuid, name, slug }) =>
			(metrics.get(uuid) ?? []).map(
				(metric): Source => ({
					label: metric,
					detail: name,
					find: `${metric} ${nameFor(metric)}`,
					name: metric,
					binding: { measure: uuid, metric },
					kind: "metric",
					of: slug,
				}),
			),
		),
	];
};

/** The word the caret is in or at the end of, unless it starts as a number does. */
export const wordAt = (text: string, caret: number) => {
	for (const { 0: word, index } of text.matchAll(/[\p{L}\p{M}\p{N}_]+/gu)) {
		const end = index + word.length;
		if (index < caret && caret <= end) {
			return /^\p{N}/u.test(word)
				? undefined
				: { start: index, end, word, typed: text.slice(index, caret) };
		}
	}
	return undefined;
};

const SUGGESTIONS = 8;

/** What the word at the caret may become: those that start with it first, and metric names last. */
export const suggestionsAt = (
	{ expression, variables }: { expression: string; variables: Bindings },
	caret: number,
	all: readonly Source[],
): Source[] => {
	const at = wordAt(expression, caret);
	if (!at) {
		return [];
	}
	const typed = at.typed.toLowerCase();
	const whole = all.some(
		({ name, kind }) =>
			nameFor(name) === at.word &&
			(kind !== "metric" || boundTo(variables, at.word)),
	);
	if (whole) {
		return [];
	}
	const starts = ({ name }: Source) => nameFor(name).startsWith(typed);
	const rank = (source: Source) =>
		(source.kind === "metric" ? 2 : 0) + (starts(source) ? 0 : 1);
	return all
		.filter(({ find }) => find.toLowerCase().includes(typed))
		.sort((a, b) => rank(a) - rank(b))
		.slice(0, SUGGESTIONS);
};

/** The suggestion Enter takes until the arrows move it: the first that starts with the word. */
export const firstSuggestion = (
	choices: readonly Source[],
	typed: string,
): number =>
	Math.max(
		0,
		choices.findIndex(({ name }) =>
			nameFor(name).startsWith(typed.toLowerCase()),
		),
	);

/** The draft with `source` in place of the word at the caret, under a name that nothing else in it reads by. */
export const withSource = (
	{ expression, variables }: { expression: string; variables: Bindings },
	caret: number,
	source: Source,
	parser: Parser,
) => {
	const { start, end } = wordAt(expression, caret) ?? {
		start: caret,
		end: caret,
	};
	const before = expression.slice(0, start);
	const after = expression.slice(end);
	const rest = parser.read(`${before} ${after}`).names;
	const read = canonicalJson(source.binding);
	const free = (name: string) =>
		!rest.includes(name) || canonicalJson(boundTo(variables, name)) === read;
	const plain = nameFor(source.name);
	const names = [
		plain,
		...(source.of === undefined
			? []
			: [nameFor(`${source.of}_${source.name}`)]),
	];
	let name = names.find(free);
	for (let count = 2; name === undefined; count++) {
		const suffix = `_${count}`;
		const next = `${plain.slice(0, MAX_NAME - suffix.length)}${suffix}`;
		name = free(next) ? next : undefined;
	}
	return {
		expression: before + name + after,
		caret: start + name.length,
		variables: { ...variables, [name]: source.binding },
	};
};
