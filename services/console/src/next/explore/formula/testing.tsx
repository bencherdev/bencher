import {
	MemoryRouter,
	Route,
	createMemoryHistory,
	useLocation,
} from "@solidjs/router";
import { QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { Suspense } from "solid-js";
import { render } from "solid-js/web";
import type {
	JsonConsoleFormula,
	JsonConsolePerf,
	JsonConsolePerfLine,
	JsonNewFormula,
	JsonNewPlot,
	JsonPlot,
} from "../../../types/bencher";
import { AccountContext } from "../../account/context";
import type { Api } from "../../api";
import Explore from "../../pages/Explore";
import { PROJECTS_PATH } from "../../paths";
import { defaultScale } from "../../plot/units";
import { ProjectContext } from "../../project";
import { type Column, columnOf, formulaOf } from "../../query/column";
import { onlyMeasure } from "../../query/formula";
import {
	type ExploreQuery,
	type Parameters,
	blankQuery,
	decodeQuery,
	encodeQuery,
} from "../../query/query";
import { READER, bootstrapOf } from "../../settings/testing";
import { matchedVariants } from "../parameters";

export const uuid = (n: number) =>
	`00000000-0000-4000-8000-${n.toString(16).padStart(12, "0")}`;

const MAIN = { uuid: uuid(1), name: "main", slug: "main", head: uuid(11) };
const LINUX = { uuid: uuid(2), name: "linux", slug: "linux" };

export const LATENCY = uuid(21);
export const CYCLES = uuid(22);
export const INSTRUCTIONS = uuid(23);
const SLUGS = [
	["latency", "Latency", "nanoseconds (ns)"],
	["cycles", "Cycles", "cycles"],
	["instructions", "Instructions", "instructions"],
	["cache-references", "Cache References", "references"],
	["cache-misses", "Cache Misses", "misses"],
	["allocated", "Allocated", "bytes (B)"],
	["allocations", "Allocations", "allocations"],
	["build-time", "Build Time", "seconds (s)"],
	["file-size", "File Size", "bytes (B)"],
] as const;
export const MEASURES = SLUGS.map(([slug, name, units], index) => ({
	uuid: uuid(21 + index),
	slug,
	name,
	units,
}));
const METRICS = ["value", "p99"];

/** Benchmarks and the parameters of their variants: 2 of numbers, and 3 with 1 number among them. */
export const BLAKE3 = uuid(5);
export const ENCODE = uuid(6);
const BENCHMARKS: { uuid: string; name: string; variants: Parameters[] }[] = [
	{
		uuid: BLAKE3,
		name: "blake3",
		variants: [
			{ input_bytes: 65536, simd: "avx2" },
			{ input_bytes: 65536, simd: "sse4.2" },
		],
	},
	{
		uuid: ENCODE,
		name: "encode",
		variants: [{ payload: "4k" }, { payload: 4096 }, { payload: "1m" }],
	},
];

const X = [1, 2, 3].map((day) => Date.UTC(2026, 8, day));

export const OPS = "operations / second (ops/s)";
export const latencyRate = {
	expression: "1e9 / latency",
	units: OPS,
	variables: { latency: { measure: LATENCY } },
} satisfies JsonNewFormula;
export const doubleCycles = {
	expression: "cycles * 2",
	units: "unitless",
	variables: { cycles: { measure: CYCLES } },
} satisfies JsonNewFormula;

/** What the API answers a plot query of these columns: a line for each variant, column, and metric that can have a value. */
const answer = (
	query: ExploreQuery,
	deleted: ReadonlySet<string>,
): JsonConsolePerf => {
	const measures = MEASURES.filter(({ uuid }) => !deleted.has(uuid));
	const formulas = query.measures
		.map(formulaOf)
		.filter((formula) =>
			Object.values(formula.variables ?? {}).every(
				(binding) =>
					!("measure" in binding) ||
					measures.some(({ uuid }) => uuid === binding.measure),
			),
		)
		.map((formula): JsonConsoleFormula => {
			const only = measures.find(
				({ uuid }) => uuid === onlyMeasure(formula)?.measure,
			);
			const units = only?.units ?? formula.units ?? "";
			return {
				...formula,
				variables: formula.variables ?? {},
				units,
				scale: defaultScale(units),
			};
		});
	const benchmarks = BENCHMARKS.filter(({ uuid }) =>
		query.benchmarks.includes(uuid),
	);
	const drawn = benchmarks.flatMap(({ variants }, benchmark) =>
		matchedVariants(query.sets, variants).map((parameters) => ({
			uuid: uuid(
				50 + BENCHMARKS.flatMap((b) => b.variants).indexOf(parameters),
			),
			benchmark,
			parameters,
		})),
	);
	const names = query.metrics.length > 0 ? query.metrics : METRICS;
	const lines = drawn.flatMap(({ benchmark, parameters }, variant) =>
		formulas.flatMap((formula, index): JsonConsolePerfLine[] => {
			const bindings = Object.values(formula.variables);
			const only = onlyMeasure(formula);
			const paired = bindings.some(
				(binding) => "measure" in binding && binding.metric === undefined,
			);
			const numbers = bindings.every(
				(binding) =>
					"measure" in binding ||
					typeof parameters[binding.parameter] === "number",
			);
			const metrics = paired ? names : [only?.metric];
			return (numbers ? metrics : []).map((metric) => ({
				branch: 0,
				testbed: 0,
				benchmark,
				variant,
				formula: index,
				...(only && {
					measure: measures.findIndex(({ uuid }) => uuid === only.measure),
				}),
				...(metric !== undefined && { metric }),
				series: { y: X.map((_, n) => 10 * (index + 1) + n), alerts: [] },
			}));
		}),
	);
	return {
		window: { start_time: X[0] ?? 0, end_time: X[2] ?? 0, clamped: false },
		total: lines.length,
		points: { x: X, report: [0, 1, 2] },
		reports: X.map((_, n) => ({ uuid: uuid(40 + n), version: n })),
		branches: [MAIN],
		testbeds: [LINUX],
		benchmarks: benchmarks.map(({ uuid, name }) => ({
			uuid,
			name,
			slug: name,
		})),
		variants: drawn,
		measures,
		formulas,
		models: [],
		lines: lines.slice(0, 64),
	};
};

/** Explore of a project with 9 measures and 2 benchmarks, whose API answers what it is asked. */
export const mountExplore = (
	{
		measures = [LATENCY],
		plot = false,
		deleted = [],
		...given
	}: Partial<Omit<ExploreQuery, "plot">> & {
		/** The query is of a pin that holds the same. */
		plot?: boolean;
		/** Measures the project no longer has. */
		deleted?: string[];
	} = {},
	{ canEdit = true } = {},
) => {
	const gone = new Set(deleted);
	const plotted: ExploreQuery = {
		...blankQuery(),
		branches: [{ uuid: MAIN.uuid }],
		testbeds: [{ uuid: LINUX.uuid }],
		benchmarks: [BLAKE3],
		metrics: ["value"],
		measures,
		...given,
	};
	const plots: JsonPlot[] = [];
	const holds = new Map<
		string,
		{ asked: () => void; released: Promise<void> }
	>();
	const held = async (path: string) => {
		for (const [part, { asked, released }] of holds) {
			if (path.includes(part)) {
				asked();
				await released;
			}
		}
	};
	/** The plot as the API keeps it. */
	const kept = (
		{ focus, ...sent }: Partial<JsonNewPlot>,
		id: string,
	): JsonPlot =>
		({
			...sent,
			...(focus && { focus }),
			uuid: id,
			hidden: sent.hidden ?? [],
			measures: (sent.formulas ?? [])
				.map(columnOf)
				.filter((column) => typeof column === "string"),
		}) as JsonPlot;
	const pinOf = (query: ExploreQuery) =>
		kept(
			{
				title: "A pin",
				branches: query.branches.map(({ uuid }) => uuid),
				testbeds: query.testbeds.map(({ uuid }) => uuid),
				benchmarks: [...query.benchmarks],
				metrics: [...query.metrics],
				formulas: query.measures.map(formulaOf),
				window: 28 * 24 * 60 * 60,
				x_axis: "date_time" as JsonPlot["x_axis"],
				y_axis: "auto" as JsonPlot["y_axis"],
				...(query.focus && { focus: query.focus }),
			},
			uuid(90),
		);
	const pages = (rows: unknown[], key: string) => ({
		total: rows.length,
		active: rows.length,
		archived: 0,
		[key]: rows,
	});
	const read = (path: string): unknown => {
		const url = new URL(path, "http://api.test");
		const { pathname, searchParams } = url;
		const rest = pathname.split("/hashbrown/")[1] ?? "";
		if (rest === "perf") {
			const list = (name: string) => searchParams.get(name)?.split(",") ?? [];
			const formulas = list("formulas").map(decodeURIComponent);
			const search = new URLSearchParams({
				benchmarks: list("benchmarks").join(","),
				measures: list("measures").join(","),
			});
			for (const formula of formulas) {
				search.append("formulas", formula);
			}
			for (const set of list("parameters")) {
				search.append("parameters", decodeURIComponent(set));
			}
			for (const metric of list("metrics")) {
				search.append("metrics", decodeURIComponent(metric));
			}
			return answer(decodeQuery(`?${search}`), gone);
		}
		if (rest === "measures") {
			const text = searchParams.get("search")?.toLowerCase() ?? "";
			return pages(
				searchParams.get("archived") === "true"
					? []
					: MEASURES.filter(
							({ uuid, name }) =>
								!gone.has(uuid) && name.toLowerCase().includes(text),
						),
				"measures",
			);
		}
		if (rest.endsWith("/variants")) {
			const benchmark = BENCHMARKS.find(({ uuid }) => rest.includes(uuid));
			// The empty one is born with the benchmark, and never reported.
			return [...(benchmark?.variants ?? []), {}].map((parameters) => ({
				parameters,
			}));
		}
		if (rest === "branches" || rest === "testbeds" || rest === "benchmarks") {
			return pages(
				{ branches: [MAIN], testbeds: [LINUX], benchmarks: BENCHMARKS }[rest],
				rest,
			);
		}
		const all = [MAIN, LINUX, ...BENCHMARKS, ...MEASURES];
		const named = all.find(({ uuid }) => rest.endsWith(uuid));
		if (named) {
			return named;
		}
		throw new Error(`Nothing at ${path}`);
	};
	const api: Api = {
		get: async <T,>(path: string) => {
			await held(path);
			return { data: read(path) as T, headers: new Headers() };
		},
		send: async <T,>(_method: string, path: string, body?: unknown) => {
			await held(path);
			const id = path.split("/plots/")[1] ?? uuid(91);
			const before = plots.find((plot) => plot.uuid === id);
			const plot = kept({ ...before, ...(body as JsonNewPlot) }, id);
			plots.splice(0, plots.length, plot);
			return { data: plot as T, headers: new Headers() };
		},
	};
	const client = new QueryClient({
		defaultOptions: {
			queries: { retry: false, staleTime: Number.POSITIVE_INFINITY },
		},
	});
	client.setQueryData(
		["console", "project", "hashbrown"],
		bootstrapOf({ create: canEdit, edit: canEdit }),
	);
	if (plot) {
		const pin = pinOf(plotted);
		plots.push(pin);
		client.setQueryData(["console", "plot", "hashbrown", pin.uuid], pin);
	}
	const history = createMemoryHistory();
	history.set({
		value: `${PROJECTS_PATH}/hashbrown/explore${encodeQuery({
			...plotted,
			...(plot && { plot: uuid(90) }),
		})}`,
		replace: true,
	});
	const shown: string[] = [];
	history.listen((path) => shown.push(path));
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	const dispose = render(
		() => (
			<QueryClientProvider client={client}>
				<AccountContext.Provider
					value={{
						api,
						reader: () => READER,
						keepUser: () => {},
						signOut: () => {},
					}}
				>
					<MemoryRouter base={PROJECTS_PATH} history={history}>
						<Route
							path="*"
							component={() => {
								const location = useLocation();
								const slug = () =>
									location.pathname
										.slice(PROJECTS_PATH.length + 1)
										.split("/")[0] ?? "";
								return (
									<ProjectContext.Provider value={{ api, slug }}>
										<Suspense>
											<Explore readOnly={!canEdit} />
										</Suspense>
									</ProjectContext.Provider>
								);
							}}
						/>
					</MemoryRouter>
				</AccountContext.Provider>
			</QueryClientProvider>
		),
		root,
	);
	const query = () =>
		decodeQuery(new URL(history.get(), "http://c.test").search);
	return {
		plots,
		query,
		back: history.back,
		/** Holds each request with `part` in its path until the returned call, which fails them, once there is one, if it is given an error. */
		hold: (part: string) => {
			const asked = Promise.withResolvers<void>();
			const released = Promise.withResolvers<void>();
			holds.set(part, { asked: asked.resolve, released: released.promise });
			return async (error?: Error) => {
				if (error) {
					await asked.promise;
				}
				holds.delete(part);
				if (error) {
					released.reject(error);
				} else {
					released.resolve();
				}
			};
		},
		/** Each column's expression, or the name of the measure it is. */
		columns: () =>
			query().measures.map((column: Column) =>
				typeof column === "string"
					? (MEASURES.find(({ uuid }) => uuid === column)?.name ?? column)
					: column.expression,
			),
		/** The links the page has shown since it opened. */
		shown,
		dispose: () => {
			dispose();
			root.remove();
		},
	};
};
