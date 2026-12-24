import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { initSync } from "bencher_valid";
import { describe, expect, test } from "vitest";
import type { Column } from "../../query/column";
import {
	type Draft,
	type Judged,
	bound,
	columnKey,
	draftOf,
	formulaFrom,
	judge,
	newDraft,
} from "./draft";
import {
	type Source,
	type Sources,
	bindingOf,
	firstSuggestion,
	nameFor,
	sourcesOf,
	suggestionsAt,
	withSource,
	wordAt,
} from "./names";
import { parser } from "./parser";

const WASM = fileURLToPath(
	new URL(
		"../../../../../../lib/bencher_valid/pkg/bencher_valid_bg.wasm",
		import.meta.url,
	),
);
const wasmReady = existsSync(WASM);
if (wasmReady) {
	initSync({ module: readFileSync(WASM) });
}

const uuid = (n: number) =>
	`00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;
const LATENCY = uuid(1);
const CYCLES = uuid(2);
const MISSES = uuid(3);
const OLD = uuid(4);
const GONE = uuid(99);

const SOURCES: Sources = {
	measures: [
		{ uuid: LATENCY, name: "Latency", slug: "latency", units: "ns" },
		{ uuid: CYCLES, name: "Cycles", slug: "cycles", units: "cycles" },
		{
			uuid: MISSES,
			name: "Cache Misses",
			slug: "cache-misses",
			units: "misses",
		},
		{ uuid: OLD, name: "Old", slug: "old", units: "ns", archived: true },
	],
	variants: [
		{ input_bytes: 65536, latency: 3, "Input Size": 1 },
		{ input_bytes: "4k", threads: 4 },
	],
	metrics: new Map([[LATENCY, ["value", "p99"]]]),
};
const latency = { latency: { measure: LATENCY } };
const OPS = "operations / second (ops/s)";
const RATE = {
	expression: "1e9 / latency",
	units: OPS,
	variables: latency,
};

const typed = (changes: Partial<Draft>, from: Draft = draftOf(RATE)): Draft =>
	bound({ ...from, ...changes }, SOURCES, parser());

/** The draft judged as a formula that opened as `opened`, beside `others`. */
const judged = (
	draft: Draft,
	{
		fresh = false,
		opened = draftOf(RATE),
		others = [],
		sources = SOURCES,
	}: {
		fresh?: boolean;
		opened?: Draft;
		others?: Column[];
		sources?: Sources;
	} = {},
): Judged =>
	judge(draft, {
		fresh,
		start: columnKey(formulaFrom(opened, parser())),
		others,
		sources,
		parser: parser(),
	});

describe.skipIf(!wasmReady)("a formula's draft", () => {
	test("opens on the first measure of the plot, or else of the project", () => {
		const opens = (columns: Column[]) =>
			newDraft(columns, SOURCES.measures).expression;
		expect(opens([RATE, MISSES])).toBe("cache_misses");
		// A measure with a name of its own is one too.
		expect(opens([{ ...RATE, expression: "(latency)" }, CYCLES])).toBe(
			"latency",
		);
		expect(opens([RATE])).toBe("latency");
		expect(opens([GONE])).toBe("latency");
		expect(newDraft([], [])).toEqual({
			expression: "",
			name: "",
			units: "unitless",
			variables: {},
		});
	});

	test("sends only what it uses, trimmed, and no units for only a measure", () => {
		const draft = typed({
			expression: " 1e9 / latency ",
			name: " Rate ",
			variables: { ...latency, cycles: { measure: CYCLES } },
		});
		expect(formulaFrom(draft, parser())).toEqual({ ...RATE, name: "Rate" });
		expect(formulaFrom(typed({ expression: "(latency)" }), parser())).toEqual({
			expression: "(latency)",
			variables: latency,
		});
	});

	test.each([
		["1e9 / latency )", "unexpected )"],
		["", "unexpected end"],
		["1e9 / latency / n", "n is not bound"],
		["1e9 * input_bytes", "no measure"],
		["threads", "no measure"],
		[
			`${Array.from({ length: 9 }, (_, n) => `v${n}`).join(" + ")}`,
			"9 of 8 variables",
		],
	])("%j is a fault of the expression", (expression, text) => {
		expect(judged(typed({ expression })).fault).toEqual({
			text,
			field: "expression",
		});
	});

	test("a fault of the units or the name is in its field", () => {
		expect(judged(typed({ units: "  " })).fault).toEqual({
			text: "no units",
			field: "units",
		});
		expect(judged(typed({ units: "u".repeat(65) })).fault).toEqual({
			text: "units 65 of 64",
			field: "units",
		});
		// The API counts bytes.
		expect(judged(typed({ name: "é".repeat(33) })).fault).toEqual({
			text: "name 66 of 64",
			field: "name",
		});
		expect(
			judged(typed({ name: "é".repeat(32), units: "u".repeat(64) })).fault,
		).toBeUndefined();
		// Only a measure has its measure's units, so none are missing.
		expect(
			judged(typed({ expression: "latency", units: "" })).fault,
		).toBeUndefined();
	});

	test("the same calculation twice is a fault, whatever its name, spaces, and parentheses", () => {
		const fault = (draft: Partial<Draft>, other: Column) =>
			judged(typed(draft), { others: [other] }).fault?.text;
		expect(
			fault({ expression: "(1000000000)/latency", name: "Other" }, RATE),
		).toBe("already plotted");
		expect(fault({ expression: "2e9 / latency" }, RATE)).toBeUndefined();
		expect(
			fault({ variables: { latency: { measure: CYCLES } } }, RATE),
		).toBeUndefined();
		expect(fault({ expression: "latency" }, LATENCY)).toBe("already plotted");
		expect(
			fault(
				{
					expression: "latency",
					variables: { latency: { measure: LATENCY, metric: "p99" } },
				},
				LATENCY,
			),
		).toBeUndefined();
	});

	test("a plot reads at most 8 measures", () => {
		const others = Array.from({ length: 7 }, (_, n) => uuid(20 + n));
		const reads = (expression: string) =>
			judged(typed({ expression }), { others }).fault?.text;
		expect(reads("1e9 / latency")).toBeUndefined();
		expect(reads("cycles / latency")).toBe("9 of 8 measures");
	});

	test("a variable of a deleted measure stays bound to it, and is a fault", () => {
		const gone = { latency: { measure: GONE } };
		const draft = bound(
			draftOf({ ...RATE, variables: gone }),
			SOURCES,
			parser(),
		);
		expect(draft.variables).toEqual(gone);
		const { fault, edited } = judged(draft, { opened: draft });
		expect(fault?.text).toBe("latency is not bound");
		expect(edited).toBe(false);
	});

	// Kills a name taken for bound by what every object inherits, which sends the
	// API a name that reads nothing.
	test.each(["constructor", "__proto__"])(
		"a variable named %s is bound only by what the project has",
		(name) => {
			const draft = { ...draftOf(RATE), expression: `latency * ${name}` };
			const loose = bound(draft, SOURCES, parser());
			expect(judged(loose).fault).toEqual({
				text: `${name} is not bound`,
				field: "expression",
			});
			expect(Object.keys(judged(loose).formula.variables ?? {})).toEqual([
				"latency",
			]);

			const sources = { ...SOURCES, variants: [{ [name]: 4 }] };
			const { fault, formula } = judged(bound(draft, sources, parser()), {
				sources,
			});
			expect(fault).toBeUndefined();
			expect(Object.entries(formula.variables ?? {})).toEqual([
				["latency", { measure: LATENCY }],
				[name, { parameter: name }],
			]);
		},
	);

	test("an archived measure still reads", () => {
		const variables = { latency: { measure: OLD } };
		expect(judged(typed({ variables })).fault).toBeUndefined();
	});

	test("only a new formula that is a whole measure waits, and it is no fault until it is edited", () => {
		const opened = newDraft([LATENCY], SOURCES.measures);
		const fresh = { fresh: true, opened, others: [LATENCY] };
		const state = (draft: Draft, more = {}) => {
			const { waiting, edited, fault } = judged(draft, { ...fresh, ...more });
			return { waiting, edited, fault: fault?.text };
		};
		expect(state(opened)).toEqual({
			waiting: true,
			edited: false,
			fault: undefined,
		});
		// A space at the end is no edit.
		expect(state(typed({ expression: "latency " }, opened))).toEqual(
			state(opened),
		);
		expect(state(typed({ expression: "cycles" }, opened))).toEqual({
			waiting: true,
			edited: true,
			fault: undefined,
		});
		expect(state(typed({ name: "Other" }, opened)).fault).toBe(
			"already plotted",
		);
		expect(
			state(typed({ expression: "cycles" }, opened), { fresh: false }).waiting,
		).toBe(false);
		expect(
			state(
				typed(
					{ variables: { latency: { measure: LATENCY, metric: "p99" } } },
					opened,
				),
			),
		).toEqual({ waiting: false, edited: true, fault: undefined });
	});

	test("typed back, it has no edit", () => {
		expect(judged(typed({ name: "Rate" })).edited).toBe(true);
		expect(judged(typed({ expression: " 1e9 / latency" })).edited).toBe(false);
	});
});

describe.skipIf(!wasmReady)("a formula's names", () => {
	test("bind to a measure's slug, or else a parameter's key", () => {
		expect(bindingOf("latency", SOURCES)).toEqual({ measure: LATENCY });
		expect(bindingOf("cache_misses", SOURCES)).toEqual({ measure: MISSES });
		expect(bindingOf("input_bytes", SOURCES)).toEqual({
			parameter: "input_bytes",
		});
		// As the API spells the key, and as the menu does.
		for (const name of ["_nput__ize", "input_size"]) {
			expect(bindingOf(name, SOURCES)).toEqual({ parameter: "Input Size" });
		}
		// A metric's name binds only when it is picked.
		expect(bindingOf("p99", SOURCES)).toBeUndefined();
	});

	test("hold only what a variable's name can", () => {
		expect(nameFor("Input Bytes")).toBe("input_bytes");
		expect(nameFor("99th")).toBe("_99th");
		expect(nameFor("k".repeat(40))).toHaveLength(32);
	});

	test("the word at the caret is the letters it touches, and no number", () => {
		expect(wordAt("1e9 * inp / t", 9)).toMatchObject({
			start: 6,
			end: 9,
			typed: "inp",
		});
		expect(wordAt("1e9 * inp", 7)).toMatchObject({ word: "inp", typed: "i" });
		for (const [text, caret] of [
			["1e", 2],
			["1e9 * ", 6],
			["2n", 2],
			["", 0],
		] as const) {
			expect(wordAt(text, caret)).toBeUndefined();
		}
	});

	const all = sourcesOf(SOURCES);
	const suggested = (expression: string, variables = {}) =>
		suggestionsAt({ expression, variables }, expression.length, all);
	const labels = (sources: Source[]) =>
		sources.map(({ label, detail }) => `${label} ${detail}`);

	test("the menu lists measures, parameters with their values, and metrics, but nothing archived", () => {
		expect(labels(all)).toEqual([
			"Latency ns",
			"Cycles cycles",
			"Cache Misses misses",
			"input_bytes= 65536, 4k",
			"latency= 3",
			"Input Size= 1",
			"threads= 4",
			"value Latency",
			"p99 Latency",
		]);
	});

	test("a word offers what starts with it, then what holds it, and metrics last", () => {
		expect(labels(suggested("1e9 / c"))).toEqual([
			"Cycles cycles",
			"Cache Misses misses",
			"Latency ns",
			"latency= 3",
		]);
		expect(labels(suggested("p"))).toEqual([
			"input_bytes= 65536, 4k",
			"Input Size= 1",
			"p99 Latency",
		]);
		// Enter takes the first that starts with the word, wherever it is.
		expect(firstSuggestion(suggested("p"), "p")).toBe(2);
		expect(labels(suggested("MISS"))).toEqual(["Cache Misses misses"]);
	});

	test("a word that is whole offers nothing, unless it is a metric's name not picked", () => {
		expect(suggested("cycles")).toEqual([]);
		expect(labels(suggested("p99"))).toEqual(["p99 Latency"]);
		expect(
			suggested("p99", { p99: { measure: LATENCY, metric: "p99" } }),
		).toEqual([]);
	});

	// Kills a metric's name taken for picked by what every object inherits.
	test("a metric named constructor is offered until it is picked", () => {
		const metric = { measure: LATENCY, metric: "constructor" };
		const sources = sourcesOf({
			...SOURCES,
			metrics: new Map([[LATENCY, ["constructor"]]]),
		});
		const suggested = (variables: Draft["variables"]) =>
			labels(
				suggestionsAt({ expression: "constructor", variables }, 11, sources),
			);
		expect(suggested({})).toEqual(["constructor Latency"]);
		expect(suggested({ constructor: metric })).toEqual([]);
	});

	const source = (binding: Source["binding"]) =>
		all.find(
			(each) => JSON.stringify(each.binding) === JSON.stringify(binding),
		) as Source;

	test("a pick takes the word's place, and the caret goes after it", () => {
		expect(
			withSource(
				{ expression: "1e9 * mis / t", variables: {} },
				9,
				source({ measure: MISSES }),
				parser(),
			),
		).toEqual({
			expression: "1e9 * cache_misses / t",
			caret: 18,
			variables: { cache_misses: { measure: MISSES } },
		});
	});

	test("a pick whose name reads something else takes a name of its own", () => {
		const pick = (
			expression: string,
			variables: Draft["variables"],
			binding: Source["binding"],
			metrics = SOURCES.metrics,
		) => {
			const next = withSource(
				{ expression, variables },
				expression.length,
				sourcesOf({ ...SOURCES, metrics }).find(
					(each) => JSON.stringify(each.binding) === JSON.stringify(binding),
				) as Source,
				parser(),
			);
			return [next.expression, next.variables];
		};
		const p99 = { p99: { measure: LATENCY, metric: "p99" } };
		const both = new Map([
			[LATENCY, ["p99"]],
			[CYCLES, ["p99"]],
		]);
		expect(
			pick("p99 / p9", p99, { measure: CYCLES, metric: "p99" }, both),
		).toEqual([
			"p99 / cycles_p99",
			{ ...p99, cycles_p99: { measure: CYCLES, metric: "p99" } },
		]);
		// The same thing again is the same variable.
		expect(pick("p99 / p9", p99, p99.p99, both)[0]).toBe("p99 / p99");
		expect(pick("latency / lat", latency, { parameter: "latency" })).toEqual([
			"latency / latency_2",
			{ ...latency, latency_2: { parameter: "latency" } },
		]);
	});
});
