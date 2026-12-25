import type { Scale } from "../../types/bencher";
import { formatCount } from "../plot/count";
import { cut } from "../plot/format";
import { symbolOf } from "../plot/units";

export const MAX_STEPS = 8;

/** A step as its row holds it. */
export interface StepRow {
	/** Over 0. */
	id: number;
	factor: string;
	units: string;
	/** What Escape goes back to; a new row has none. */
	saved: { factor: string; units: string } | undefined;
	/** When the row was last typed in: the higher the later, and 0 not since it was saved. */
	edit: number;
	/** The focus has left it, so its fault shows. */
	left: boolean;
}

/** What keeps a row from being saved, and in which of its fields. */
export interface Fault {
	key: "factor" | "units";
	text: string;
}

/** A factor with commas, or as a power of ten where its zeros would have to be counted. */
export const factorText = (factor: number): string => {
	if (factor < 1e-3 || factor > 1e15) {
		return factor.toExponential().replace("e+", "e");
	}
	const [whole, fraction] = String(factor).split(".");
	const grouped = formatCount(Number(whole));
	return fraction === undefined ? grouped : `${grouped}.${fraction}`;
};

const GROUPED = /^[+-]?[1-9]\d{0,2}(,\d{3})+(\.\d*)?(e[+-]?\d+)?$/i;
const NUMBER = /^[+-]?(\d+\.?\d*|\.\d+)(e[+-]?\d+)?$/i;

/** The number that `text` is. Commas count only where they group by 3: that of `1,5` or `0,001` is a decimal point. */
export const factorOf = (text: string): number | undefined => {
	const typed = text.trim();
	const plain = GROUPED.test(typed) ? typed.replaceAll(",", "") : typed;
	const factor = NUMBER.test(plain) ? Number(plain) : Number.NaN;
	return Number.isFinite(factor) ? factor : undefined;
};

/** A factor with no commas to type around; text that is no number keeps its own. */
export const withoutCommas = (text: string): string =>
	factorOf(text) === undefined ? text : text.replaceAll(",", "");

/** A new row with nothing typed in it. */
export const isBlank = ({ saved, factor, units }: StepRow): boolean =>
	saved === undefined && factor.trim() === "" && units.trim() === "";

/** The API's 64 bytes for units. */
const MAX_BYTES = 64;
const bytes = (text: string) => new TextEncoder().encode(text).length;

/**
 * The fault of each row that has one, by its id, for a measure in `units`.
 * What two rows hold is the fault of the one typed in last, and never of the
 * measure's own. Symbols are compared cut, as no two may print the same.
 */
export const faultsOf = (
	units: string,
	rows: readonly StepRow[],
): Map<number, Fault> => {
	const held = [
		{ edit: -1, factor: 1, symbol: cut(symbolOf(units)) },
		...rows.map(({ edit, factor, units }) => ({
			edit,
			factor: factorOf(factor),
			symbol: cut(symbolOf(units.trim())),
		})),
	];
	const twice = (at: number, key: "factor" | "symbol") =>
		held.some(
			(other, place) =>
				place !== at &&
				other[key] === held[at]?.[key] &&
				(other.edit - (held[at]?.edit ?? 0) || place - at) < 0,
		);
	const factorFault = (at: number) => {
		const factor = held[at]?.factor;
		return factor === undefined
			? "not a number"
			: factor <= 0
				? "not over 0"
				: twice(at, "factor")
					? "twice"
					: undefined;
	};
	const unitsFault = (at: number, text: string) => {
		const size = bytes(text);
		return size === 0
			? "no units"
			: size > MAX_BYTES
				? `${size} of ${MAX_BYTES}`
				: twice(at, "symbol")
					? "twice"
					: undefined;
	};
	const faults = new Map<number, Fault>();
	for (const [index, { id, units }] of rows.entries()) {
		const inFactor = factorFault(index + 1);
		const inUnits = unitsFault(index + 1, units.trim());
		if (inFactor) {
			faults.set(id, { key: "factor", text: inFactor });
		} else if (inUnits) {
			faults.set(id, { key: "units", text: inUnits });
		}
	}
	return faults;
};

/** The rows in the order of their factors. */
export const sorted = (rows: readonly StepRow[]): StepRow[] =>
	[...rows].sort(
		(a, b) => (factorOf(a.factor) ?? 0) - (factorOf(b.factor) ?? 0),
	);

/** The scale that rows with no fault hold. */
export const scaleOf = (rows: readonly StepRow[]): Scale =>
	sorted(rows).map(({ factor, units }) => ({
		factor: factorOf(factor) ?? 0,
		units: units.trim(),
	}));

export const sameScale = (a: Scale, b: Scale): boolean =>
	a.length === b.length &&
	a.every(
		({ factor, units }, index) =>
			factor === b[index]?.factor && units === b[index]?.units,
	);
