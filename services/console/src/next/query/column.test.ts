import { describe, expect, test } from "vitest";
import type { JsonNewFormula } from "../../types/bencher";
import {
	calculationOf,
	columnLists,
	columnOf,
	formulaOf,
	readFormula,
} from "./column";
import { formulaKey } from "./formula";
import { type LineIdentity, lineKey } from "./line";

const LATENCY = "00000000-0000-4000-8000-000000000007";
const latency = { latency: { measure: LATENCY } };

describe("columnOf", () => {
	// Kills a whole measure kept as a formula, whatever its variable is called,
	// which would drop it from the `measures` of a link.
	test("reads a formula that is a whole measure as the measure", () => {
		for (const expression of [
			"latency",
			" latency ",
			"(latency)",
			"( (latency))",
		]) {
			expect(columnOf({ expression, variables: latency })).toBe(LATENCY);
		}
		expect(columnOf(formulaOf(LATENCY))).toBe(LATENCY);
	});

	// Kills a formula turned into the measure it reads, which draws other lines
	// or another name, or hides from the API what it would refuse.
	test("keeps every other formula as it is", () => {
		for (const formula of [
			{ expression: "1 * latency", variables: latency },
			{ expression: "-latency", variables: latency },
			{ expression: "(latency", variables: latency },
			{ expression: "Latency", variables: { Latency: { measure: LATENCY } } },
			{ expression: "latency", variables: latency, name: "Clock" },
			{ expression: "latency", variables: latency, units: "ms" },
			{ expression: "latency", variables: latency, newer: true },
			{
				expression: "latency",
				variables: { latency: { measure: LATENCY, metric: "p99" } },
			},
			{
				expression: "latency",
				variables: { latency: { measure: LATENCY, parameters: {} } },
			},
			{ expression: "latency", variables: { latency: { measure: "latency" } } },
			{ expression: "latency", variables: { latency: { parameter: "n" } } },
			{ expression: "latency", variables: {} },
			{ expression: "latency" },
		]) {
			expect(columnOf(formula)).toBe(formula);
		}
	});
});

describe("a variable named as what every object inherits", () => {
	// Kills a binding lost on its way through a link, or read where there is none.
	test.each(["constructor", "__proto__"])("%s", (name) => {
		const variables = { [name]: { measure: LATENCY } };
		const twice = { expression: `${name} * 2`, variables };
		const [text = ""] = columnLists([twice]).formulas;
		expect(text).toBe(
			`{"expression":"${name} * 2","variables":{"${name}":{"measure":"${LATENCY}"}}}`,
		);
		const [read = ""] = readFormula(text);
		expect(calculationOf(read)).toBe(calculationOf(twice));
		expect(calculationOf(twice)).toBe(formulaKey(twice));
		expect(formulaKey(twice)).toBe(text);

		expect(columnOf({ expression: name, variables })).toBe(LATENCY);
		const loose = { expression: name, variables: {} };
		expect(columnOf(loose)).toBe(loose);
	});
});

describe("calculationOf", () => {
	const rate = { expression: "1e9 / latency", variables: latency };

	// Kills the same lines drawn twice under 2 names, and 2 formulas taken for one.
	test("tells columns apart by what they draw, not by name or units", () => {
		expect(
			calculationOf({ ...rate, name: "Rate", units: "operations (ops)" }),
		).toBe(calculationOf(rate));
		expect(
			calculationOf({
				expression: "t",
				variables: { t: { measure: LATENCY } },
				name: "Clock",
			}),
		).toBe(calculationOf(LATENCY));
		expect(
			new Set(
				[
					rate,
					{ ...rate, expression: "1e6 / latency" },
					{
						...rate,
						variables: { latency: { measure: LATENCY, metric: "p99" } },
					},
					{
						expression: "latency",
						variables: { latency: { measure: LATENCY, metric: "p99" } },
					},
					LATENCY,
				].map(calculationOf),
			).size,
		).toBe(5);
	});
});

describe("formulaKey", () => {
	const RATE = {
		expression: "1e9 * n / t",
		variables: { n: { parameter: "input_bytes" }, t: { measure: LATENCY } },
	};
	const LINE: LineIdentity = {
		branch: "00000000-0000-4000-8000-000000000001",
		testbed: "00000000-0000-4000-8000-000000000002",
		benchmark: "00000000-0000-4000-8000-000000000003",
		parameters: { input_bytes: 65536, simd: "avx2" },
		measure: LATENCY,
		metric: "value",
	};
	const derived = (formula: JsonNewFormula, metric?: string) =>
		lineKey({ ...LINE, measure: formulaKey(formula), metric });

	// Kills a change to a derived line's recipe, which would orphan every one hidden in a link or a pin.
	test("keeps a derived line's key the same across releases", () => {
		expect(derived(RATE, "value")).toBe("1xs27cvx2tg");
		expect(derived(RATE)).toBe("2awmur0lmvh");
	});

	// Kills a rename that shows a hidden line again, and a key that hangs on the order a server lists the variables in.
	test("does not depend on a formula's name, units, or order", () => {
		const { n, t } = RATE.variables;
		for (const formula of [
			{ ...RATE, name: "Throughput", units: "bytes / second (B/s)" },
			{ variables: { t, n }, expression: RATE.expression },
		]) {
			expect(derived(formula)).toBe(derived(RATE));
		}
	});

	// Kills 2 lines of one key, which hides both with either.
	test("differs in a formula's expression and bindings, and a line's metric", () => {
		const { n, t } = RATE.variables;
		const keys = [
			lineKey(LINE),
			derived(RATE),
			derived(RATE, "value"),
			derived(RATE, "p99"),
			derived({ ...RATE, expression: "n / t" }),
			derived({ ...RATE, variables: { n, t: { ...t, metric: "p99" } } }),
			derived({ ...RATE, variables: { t, n: { parameter: "threads" } } }),
		];
		expect(new Set(keys).size).toBe(keys.length);
	});
});
