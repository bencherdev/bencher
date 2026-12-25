import type { QueryClient } from "@tanstack/solid-query";
import {
	type Accessor,
	type Owner,
	createEffect,
	createMemo,
	createRoot,
	createSignal,
	mapArray,
	on,
	onCleanup,
} from "solid-js";
import type { JsonConsolePerf, JsonNewFormula } from "../../../types/bencher";
import { useProject } from "../../project";
import { useQueryResult } from "../../query";
import { type Column, calculationOf, columnOf } from "../../query/column";
import { type ExploreQuery, MAX_ENTRIES } from "../../query/query";
import type { Shared } from "../formula";
import { lineCapWarning } from "../layout";
import { drawable } from "../request";
import {
	type Draft,
	type Field,
	bound,
	columnKey,
	draftOf,
	formulaFrom,
	judge,
	newDraft,
} from "./draft";
import { type Sources, sourcesOf } from "./names";
import { type Parser, loadParser } from "./parser";
import { measuresQuery } from "./queries";

/** What the page that holds the editor gives it. */
export interface Host {
	query: Accessor<ExploreQuery>;
	/** The answer to the query shown, or the last one while it is `busy`. */
	answer: Accessor<JsonConsolePerf | undefined>;
	busy: Accessor<boolean>;
	/** The line cap shows. */
	capped: Accessor<boolean>;
	/** Shows a query, in a history entry of its own unless it replaces the last. */
	show: (query: ExploreQuery, replace: boolean) => void;
	/** The formula closed. */
	onClose: () => void;
}

/** The one menu that is open: under a field, or a variable's. One that is `passive` opened by itself, and left the focus in the field. */
export type OpenMenu =
	| { at: "expression"; caret: number; active?: number }
	| { at: "units"; text?: string; active?: number }
	| { at: "variable" | "metric"; name: string; passive?: boolean };

/** Where the focus goes. The field keeps its selection, unless all of it is selected or the caret moves. */
export interface Focus {
	field: Field;
	selects?: "all" | { caret: number };
}

/** What Escape and Undo go back to. */
interface Saved {
	/** A formula the plot did not have. */
	fresh: boolean;
	column: Column | undefined;
	/** The key of the formula as it opened. */
	start: string;
}

/** How long a draft waits for the reader to stop typing. */
const APPLY = 200;

export type Session = ReturnType<typeof createSession>;

/** Where a session reads the project: in the page that holds it. */
export interface Context {
	owner: Owner | null;
	client: QueryClient;
	project: ReturnType<typeof useProject>;
	shared: Shared;
}

/** Opens the formula of `column`, or a new one, of `text`, past the last, unless its place has gone. */
export const openSession = async (
	host: Host,
	{ owner, client, project: { api, slug }, shared }: Context,
	{ column, text }: { column: Column | undefined; text: string },
): Promise<Session | undefined> => {
	const query = measuresQuery(api, slug());
	const [parser] = await Promise.all([
		loadParser(),
		client.getQueryData(query.queryKey) ?? client.query(query),
	]);
	// The plot may have changed while these loaded.
	const { measures } = host.query();
	const at =
		column === undefined
			? measures.length
			: measures.findIndex((other) => same(other, column));
	if (at < 0 || at >= MAX_ENTRIES) {
		return undefined;
	}
	return createRoot(
		(dispose) => createSession(host, shared, parser, { at, text }, dispose),
		owner,
	);
};

/** A formula being edited: its draft, and what the plot has of it. */
const createSession = (
	host: Host,
	shared: Shared,
	parser: Parser,
	place: { at: number; text: string },
	dispose: () => void,
) => {
	const { api, slug } = useProject();
	const {
		matchedVariants,
		metricNames,
		perfQuery,
		settleFocus,
		variantsQuery,
	} = shared;
	const columns = () => host.query().measures;

	const listed = useQueryResult(() => measuresQuery(api, slug()));
	const measures = createMemo(() => listed().data ?? []);
	const reported = createMemo(
		mapArray(
			() => host.query().benchmarks,
			(benchmark) =>
				useQueryResult(() => variantsQuery(api, slug(), benchmark)),
		),
	);
	/** The variants the query selects. The empty one each benchmark is born with is one only once the plot draws it. */
	const variants = createMemo(() => {
		const drawn = (host.answer()?.variants ?? []).map(
			({ parameters }) => parameters,
		);
		const blank = drawn.some((each) => Object.keys(each).length === 0);
		const lists = reported().map((result) => result().data);
		const all = lists.every((list) => list !== undefined)
			? lists.flat()
			: drawn;
		return matchedVariants(host.query().sets, all).filter(
			(each) => blank || Object.keys(each).length > 0,
		);
	});

	const [at, setAt] = createSignal(place.at);
	const first = columns()[place.at];
	const [draft, setDraft] = createSignal<Draft>(
		first === undefined ? newDraft(columns(), measures()) : draftOf(first),
	);

	/** The measures the plot and the draft read, whose metric names a variable may take. */
	const read = createMemo(
		() => {
			const uuids = [...columns(), formulaFrom(draft(), parser)].flatMap(
				(column) =>
					typeof column === "string"
						? [column]
						: Object.values(column.variables ?? {}).flatMap((binding) =>
								"measure" in binding ? [binding.measure] : [],
							),
			);
			return measures()
				.map(({ uuid }) => uuid)
				.filter((uuid) => uuids.includes(uuid));
		},
		[],
		{ equals: (a, b) => a.join() === b.join() },
	);
	// The plot's own answer has only the names in the Metrics box.
	const every = useQueryResult(() => {
		const query = { ...host.query(), measures: read(), metrics: [] };
		return {
			...perfQuery(api, slug(), query),
			enabled: drawable(query),
			placeholderData: (previous: JsonConsolePerf | undefined) => previous,
		};
	});
	const metrics = createMemo(() => {
		const names = new Map<string, string[]>();
		const perf = every().data;
		perf?.measures.forEach(({ uuid }, index) => {
			names.set(
				uuid,
				metricNames({
					points: perf.points,
					lines: perf.lines.filter(({ measure }) => measure === index),
				}),
			);
		});
		return names;
	});
	const sources = createMemo(
		(): Sources => ({
			measures: measures(),
			variants: variants(),
			metrics: new Map(read().map((uuid) => [uuid, metrics().get(uuid) ?? []])),
		}),
	);
	const offered = createMemo(() => sourcesOf(sources()));

	/** The draft with what its names bind to, and the key that an edit is told by. */
	const settled = (draft: Draft) => {
		const next = bound(draft, sources(), parser);
		return { next, key: columnKey(formulaFrom(next, parser)) };
	};
	const opened = settled(draft());
	setDraft(opened.next);
	const [saved, setSaved] = createSignal<Saved>({
		fresh: first === undefined,
		column: first,
		start: opened.key,
	});
	const judged = createMemo(() =>
		judge(draft(), {
			fresh: saved().fresh,
			start: saved().start,
			others: columns().filter((_, index) => index !== at()),
			sources: sources(),
			parser,
		}),
	);
	/** The draft holds an edit that the plot does not, which a save leaves behind. */
	const undrawn = createMemo(() => {
		const { edited, formula } = judged();
		const column = columns()[at()];
		return edited && !same(column, columnOf(formula));
	});

	/** The columns with the draft among them, if it draws. Done adds one that waits. */
	const withDraft = (done = false): readonly Column[] => {
		const { edited, fault, waiting, formula } = judged();
		// An edit taken back leaves the column exactly as it was.
		const column = edited ? columnOf(formula) : saved().column;
		return column === undefined ||
			fault ||
			(waiting && !done) ||
			same(columns()[at()], column)
			? columns()
			: columns().toSpliced(at(), 1, column);
	};
	let timer: ReturnType<typeof setTimeout> | undefined;
	let pushed = false;
	/** The focused line that the draft's edits cleared. */
	let cleared: string | undefined;
	const draw = (done = false) => {
		clearTimeout(timer);
		const before = host.query();
		const measures = withDraft(done);
		if (measures === before.measures) {
			return;
		}
		const next = settleFocus(before, { ...before, measures });
		if (next.focus === undefined) {
			cleared = before.focus ?? cleared;
		}
		// The whole session is 1 entry of the history.
		host.show(next, pushed);
		pushed = true;
	};
	const close = () => {
		host.onClose();
		dispose();
	};

	const [menu, setMenu] = createSignal<OpenMenu>();
	const [focus, setFocus] = createSignal<Focus>(
		{ field: "expression", selects: "all" },
		{ equals: false },
	);
	const edit = (changes: Partial<Draft>) => {
		setDraft(bound({ ...draft(), ...changes }, sources(), parser));
		clearTimeout(timer);
		timer = setTimeout(() => draw(), APPLY);
	};

	/** Escape and Undo: the formula goes back to what it was, and a new one goes. */
	const revert = () => {
		clearTimeout(timer);
		const before = host.query();
		const column = saved().column;
		if (!same(before.measures[at()], column)) {
			const measures = before.measures.toSpliced(
				at(),
				1,
				...(column === undefined ? [] : [column]),
			);
			const focus = before.focus ?? cleared;
			host.show({ ...before, measures, ...(focus && { focus }) }, pushed);
		}
		close();
	};
	/** Done: keeps an edit, unless a fault holds it. A draft without one goes back. */
	const finish = (): boolean => {
		setMenu(undefined);
		const { edited, fault } = judged();
		if (!edited) {
			revert();
			return true;
		}
		if (fault) {
			setFocus({ field: fault.field });
			return false;
		}
		draw(true);
		close();
		return true;
	};

	if (place.text) {
		edit({ expression: place.text });
		setFocus({
			field: "expression",
			selects: { caret: place.text.length },
		});
	}
	// A name typed before the variants arrived binds once they do.
	createEffect(
		on(
			sources,
			() => {
				const { next, key } = settled(draft());
				if (key === columnKey(judged().formula)) {
					return;
				}
				if (judged().edited) {
					edit(next);
				} else {
					setDraft(next);
					setSaved((before) => ({ ...before, start: key }));
				}
			},
			{ defer: true },
		),
	);
	onCleanup(() => clearTimeout(timer));

	const lines = createMemo<number | undefined>((before) => {
		const { fault, waiting, formula } = judged();
		if (fault || waiting) {
			return undefined;
		}
		const answer = host.answer();
		const index = host.busy() ? -1 : indexOf(answer, formula);
		return answer === undefined || index < 0
			? before
			: linesOf(answer, index).length;
	});

	/** Whether the line cap can show while the formula is typed: it does or did, or the other columns' lines and all that a column can draw near it. */
	const holdsCap = createMemo<boolean>((held) => {
		if (held || host.capped()) {
			return true;
		}
		const answer = host.answer();
		const { branches, testbeds, metrics: box } = host.query();
		const names = new Set([
			...(answer ? metricNames(answer) : []),
			...[...metrics().values()].flat(),
		]);
		const others = new Set(
			columns()
				.filter((_, index) => index !== at())
				.map(calculationOf),
		);
		const own = (answer?.formulas ?? []).flatMap((formula, index) =>
			answer && !others.has(calculationOf(columnOf(formula)))
				? linesOf(answer, index)
				: [],
		);
		const most =
			(answer?.total ?? 0) -
			own.length +
			branches.length *
				testbeds.length *
				variants().length *
				(box.length || names.size);
		return lineCapWarning(most) !== undefined;
	}, false);

	return {
		at,
		draft,
		edit,
		judged,
		undrawn,
		sources,
		offered,
		parser,
		shared,
		metricsBox: () => host.query().metrics,
		menu,
		setMenu,
		focus,
		setFocus,
		/** The lines the formula draws, once the plot has answered for it. */
		lines,
		holdsCap,
		/** Draws the draft now, if it can be, for a save. What was sent is what Escape goes back to once the returned call says it is saved. */
		send: () => {
			draw();
			const column = columns()[at()];
			const before = cleared;
			return () => {
				// A focus that an edit cleared since then was saved with the plot.
				if (cleared === before) {
					cleared = undefined;
				}
				setSaved(({ start }) => ({
					fresh: column === undefined,
					column,
					start: column === undefined ? start : settled(draftOf(column)).key,
				}));
			};
		},
		finish,
		revert,
		/** The reader changed what the plot shows besides the formula, so its focus is theirs. */
		keepFocus: () => {
			cleared = undefined;
		},
		/** Adds a column after the draft's, or before it while it is not drawn. */
		add: (column: Column) => {
			clearTimeout(timer);
			cleared = undefined;
			const before = host.query();
			const list = withDraft();
			if (at() >= list.length) {
				setAt(list.length + 1);
			}
			host.show(
				settleFocus(before, { ...before, measures: [...list, column] }),
				false,
			);
		},
		/** Removes the column at `index`, and the draft with its own. */
		remove: (index: number) => {
			if (index === at() && saved().fresh) {
				revert();
				return;
			}
			clearTimeout(timer);
			cleared = undefined;
			const before = host.query();
			const list = index === at() ? before.measures : withDraft();
			const own = index === at();
			if (index < at()) {
				setAt(at() - 1);
			}
			host.show(
				settleFocus(before, { ...before, measures: list.toSpliced(index, 1) }),
				false,
			);
			if (own) {
				close();
			}
		},
		dispose,
	};
};

const same = (a: Column | undefined, b: Column | undefined): boolean =>
	a === b ||
	(a !== undefined && b !== undefined && columnKey(a) === columnKey(b));

/** The place of a formula among those the answer drew, or -1. */
const indexOf = (
	answer: JsonConsolePerf | undefined,
	formula: JsonNewFormula,
): number => {
	const calculation = calculationOf(columnOf(formula));
	return (answer?.formulas ?? []).findIndex(
		(each) => calculationOf(columnOf(each)) === calculation,
	);
};

const linesOf = ({ lines }: JsonConsolePerf, formula: number) =>
	lines.filter((line) => line.formula === formula);
