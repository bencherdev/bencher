import { useIsRouting, useLocation } from "@solidjs/router";
import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Heading from "@bencherdev/ui/Heading";
import Skeleton from "@bencherdev/ui/Skeleton";
import {
	type QueryObserverResult,
	useQueryClient,
} from "@tanstack/solid-query";
import {
	type Accessor,
	type Component,
	For,
	Match,
	Show,
	Switch,
	createComputed,
	createEffect,
	createMemo,
	createSignal,
	mapArray,
	on,
} from "solid-js";
import type { JsonConsoleRunSummary } from "../../types/bencher";
import ContentSkeleton from "../ContentSkeleton";
import { PROJECTS_PATH } from "../paths";
import { useProject, useProjectNavigate } from "../project";
import { useQueryResult } from "../query";
import Controls, { nameKey } from "../reports/Controls";
import { type Range, hasMore, loadMore } from "../list/rows";
import { screenBatch } from "../list/rows";
import { type RunsBatch, batchQuery } from "../runs/query";
import { runReportsQuery } from "../runs/status";

export { prefetchRuns as prefetch } from "../runs/query";
import RunsTable, { ChildRow } from "../runs/RunsTable";
import {
	type FilterNames,
	type ReportsSearch,
	decodeSearch,
	encodeSearch,
} from "../reports/search";
import { formatCount } from "../plot/count";

/** Skeleton rows for a list never fetched, which show only once the wait is noticeable. */
const SKELETON_ROWS = 8;

type Batch = QueryObserverResult<RunsBatch>;

const Runs = () => {
	const { api, slug, bootstrap } = useProject();
	const location = useLocation();
	const navigate = useProjectNavigate();
	const search = createMemo(() =>
		decodeSearch(new URLSearchParams(location.search)),
	);
	const setSearch = (next: ReportsSearch) => {
		const query = encodeSearch(next);
		// Router paths are relative to the console's base, and the project root is Runs too.
		navigate(
			`${location.pathname.slice(PROJECTS_PATH.length)}${query ? `?${query}` : ""}`,
			{ scroll: false },
		);
	};
	const names = useNames(search);

	const perPage = screenBatch();
	const [count, setCount] = createSignal(1);
	createComputed(on(search, () => setCount(1), { defer: true }));
	const queries = createMemo(
		mapArray(
			() => Array.from({ length: count() }, (_, index) => index + 1),
			(page) =>
				useQueryResult(() =>
					batchQuery(api, slug(), search(), { page, perPage }),
				),
		),
	);
	const batches = () => queries().map((batch) => batch());
	/** The batches loaded so far, up to the first one still loading or failed. */
	const loaded = createMemo(() => {
		const ready: Batch[] = [];
		for (const batch of batches()) {
			if (batch.data === undefined) {
				break;
			}
			ready.push(batch);
		}
		return ready;
	});
	/** The batch after the loaded ones, while it loads or once it failed. */
	const next = () => batches()[loaded().length];

	const runs = createMemo(() => {
		const seen = new Set<string>();
		const all: JsonConsoleRunSummary[] = [];
		// A run that arrives between batches shifts them by one.
		for (const batch of loaded()) {
			for (const run of batch.data?.runs ?? []) {
				if (!seen.has(run.uuid)) {
					seen.add(run.uuid);
					all.push(run);
				}
			}
		}
		return all;
	});
	const first = () => loaded()[0]?.data;
	/** The rows on screen are the last search's, until the new one answers. */
	const busy = () => batches()[0]?.isPlaceholderData === true;
	const total = () => first()?.total;

	// A project that never ran gets the setup page, which polls the first batch
	// until a run lands; only the unfiltered list asks whether it ever ran.
	const quiet = () => !busy() && total() === 0 && encodeSearch(search()) === "";
	const ever = useQueryResult(() => ({
		...batchQuery(
			api,
			slug(),
			{ ...search(), window: { kind: "all" } },
			{ page: 1, perPage },
		),
		enabled: quiet(),
	}));
	const deciding = () =>
		quiet() && ever().data === undefined && ever().errorUpdatedAt === 0;
	const empty = () => quiet() && ever().data?.total === 0;
	// Its code waits for the answer: a project whose runs are older than the window keeps the list.
	const Setup = createView(empty, () => import("./Setup"), true);
	/** The project whose setup shows a key that only it has, so no run takes its place. */
	const [holder, setHolder] = createSignal<string>();
	/** The project, while the steps of its setup stand above its runs. */
	const project = () => {
		const data = bootstrap?.();
		return data?.setup_open || shown.has(slug()) ? data : undefined;
	};
	const Strip = createView(project, () => import("../setup/Strip"));
	const client = useQueryClient();
	const routing = useIsRouting();
	// Opened runs come back from the history entry before the first draw, and read their reports and load their rows' code beside the list.
	const restore = (state: unknown) => {
		const runs = new Set(keptOpen(state));
		if (runs.size > 0) {
			ChildRow.preload();
		}
		return runs;
	};
	// A page a move opens reads the entry the move goes to, which the browser reaches only once the move ends.
	const [open, setOpen] = createSignal<ReadonlySet<string>>(
		restore(routing() ? location.state : window.history.state),
	);
	const toggle = (run: string) =>
		setOpen((was) => {
			const next = new Set(was);
			if (!next.delete(run)) {
				next.add(run);
			}
			return next;
		});
	// Another project's list opens the runs its own entry kept.
	let opened = slug();
	createComputed(() => {
		if (!routing() && slug() !== opened) {
			opened = slug();
			setOpen(restore(window.history.state));
		}
	});
	// Kept on the history entry, once a move has reached it, so Back reopens them and a new visit starts closed.
	createEffect(
		on([open, routing], ([runs, moving]) => {
			if (!moving) {
				keepOpen(runs);
			}
		}),
	);
	/** Whether more runs follow the loaded ones, unknown while a batch loads or once it failed. */
	const more = () => {
		const last = loaded().at(-1)?.data;
		return last && next() === undefined
			? hasMore({ ...last, rows: last.runs }, runs().length)
			: undefined;
	};
	// Once the whole list of a new search is loaded, the runs it lacks close.
	const [searched, setSearched] = createSignal(false);
	createComputed(on(search, () => setSearched(true), { defer: true }));
	createEffect(() => {
		if (searched() && !busy() && more() === false) {
			setSearched(false);
			const listed = new Set(runs().map((run) => run.uuid));
			const kept = [...open()].filter((run) => listed.has(run));
			if (kept.length < open().size) {
				setOpen(new Set(kept));
			}
		}
	});
	const reads = createMemo(
		mapArray(
			() => [...open()],
			(run) => {
				// Read in the project it was opened in: a move to another project keeps the opened runs until it ends.
				const project = slug();
				return [
					run,
					useQueryResult(() => runReportsQuery(api, project, run)),
				] as const;
			},
		),
	);
	const readOf = createMemo(() => new Map(reads()));
	const intendRun = (run: string) =>
		client.query(runReportsQuery(api, slug(), run)).catch(() => {});
	// A run that raised alerts draws them on its page with code of their own.
	const intendRunPage = (run: JsonConsoleRunSummary) => {
		if (run.alerts.total > 0) {
			import("../runs/RunAlerts").catch(() => {});
		}
	};
	// The report page's first batch comes with its code, which the move needs anyway.
	const intendReport = (report: string) =>
		import("./Report")
			.then(({ prefetch }) => prefetch(client, api, slug(), report))
			.catch(() => {});

	const [now, setNow] = createSignal(Date.now());
	// Every answer, a poll's too, moves the times the rows count from now.
	createComputed(
		on(
			() => [
				...batches().map((batch) => batch.dataUpdatedAt),
				...reads().map(([, read]) => read().dataUpdatedAt),
			],
			() => setNow(Date.now()),
		),
	);

	const [range, setRange] = createSignal<Range>();
	createEffect(() => {
		const shown = range();
		if (
			shown &&
			more() &&
			loadMore({ end: shown.end, loaded: runs().length, batch: perPage })
		) {
			setCount(batches().length + 1);
		}
	});

	return (
		<Show
			when={!empty() && holder() !== slug()}
			fallback={
				<Show when={Setup()} fallback={<ContentSkeleton />} keyed>
					{(View) => (
						<View
							poll={() =>
								batchQuery(api, slug(), search(), { page: 1, perPage })
							}
							onHold={(holds) => setHolder(holds ? slug() : undefined)}
						/>
					)}
				</Show>
			}
		>
			<main class="page reports">
				<Show when={project()}>
					<div class="reports-setup">
						<Show when={Strip()} keyed>
							{(View) => <View project={project()} shown={shown} />}
						</Show>
					</div>
				</Show>
				<div class="pagehead">
					<div class="crumb-line">Runs</div>
					<Heading level={1} size="xl" class="reports-count">
						<Show
							when={total() !== undefined && !deciding()}
							fallback={
								<>
									<Skeleton size="text" class="reports-count-skel" />
									<span class="sr-only">Runs</span>
								</>
							}
						>
							{total() === 1 ? "1 run" : `${formatCount(total())} runs`}
						</Show>
					</Heading>
				</div>
				<Controls
					search={search()}
					names={names()}
					onSearch={setSearch}
					now={now()}
				/>
				<Switch>
					<Match
						when={first() && runs().length === 0 && !busy() && !deciding()}
					>
						<NothingFound search={search()} onSearch={setSearch} />
					</Match>
					<Match when={runs().length > 0}>
						<RunsTable
							slug={slug()}
							runs={runs()}
							total={total() ?? runs().length}
							now={now()}
							onRange={setRange}
							busy={busy()}
							loading={next()?.isFetching ?? false}
							onRetry={
								next()?.isLoadingError ? () => next()?.refetch() : undefined
							}
							open={open()}
							onToggle={toggle}
							reports={(run) => readOf().get(run)?.()}
							onRetryReports={(run) => readOf().get(run)?.().refetch()}
							onRunIntent={intendRun}
							onReportIntent={intendReport}
							onRunPageIntent={intendRunPage}
						/>
					</Match>
					<Match when={batches()[0]?.isLoadingError}>
						<NotLoaded what="Runs" onRetry={() => batches()[0]?.refetch()} />
					</Match>
					<Match when={true}>
						<div class="ui-table-scroll reports-skeleton" aria-busy="true">
							<span class="sr-only">Loading runs</span>
							<For each={Array.from({ length: SKELETON_ROWS })}>
								{() => <Skeleton size="text" class="reports-skeleton-row" />}
							</For>
						</div>
					</Match>
				</Switch>
			</main>
		</Show>
	);
};

/** The projects whose steps this document has shown, where they stay after the pull request is checked. */
const shown = new Set<string>();

/** A view of the setup, whose code loads once `when` holds. If it does not come, the view says so, with Retry. */
const createView = <View extends Component<never>>(
	when: () => unknown,
	load: () => Promise<{ default: View }>,
	isPage = false,
) => {
	const [view, setView] = createSignal<View | Component>();
	const Missed = () => {
		const note = (
			<NotLoaded what="The setup" onRetry={() => setView(undefined)} />
		);
		return isPage ? <main class="page">{note}</main> : note;
	};
	createEffect(() => {
		if (when() && !view()) {
			load().then(
				({ default: loaded }) => setView(() => loaded),
				() => setView(() => Missed),
			);
		}
	});
	return view;
};

/** Where the history entry keeps the runs opened to their reports. */
const OPEN = "runs";

/** The runs the reader opened on a history entry, from its state. */
const keptOpen = (state: unknown): string[] => {
	const kept = (state as Record<string, unknown> | null | undefined)?.[OPEN];
	return Array.isArray(kept)
		? kept.filter((run): run is string => typeof run === "string")
		: [];
};

const keepOpen = (runs: ReadonlySet<string>) =>
	window.history.replaceState(
		{ ...window.history.state, [OPEN]: [...runs] },
		"",
	);

/** The names of the branch and the testbed the search filters by, by slug. */
const useNames = (search: Accessor<ReportsSearch>): Accessor<FilterNames> => {
	const branch = useName("branches", () => search().branch);
	const testbed = useName("testbeds", () => search().testbed);
	return () => ({ branch: branch(), testbed: testbed() });
};

const useName = (
	resource: "branches" | "testbeds",
	value: Accessor<string | undefined>,
) => {
	const { api, slug } = useProject();
	const result = useQueryResult(() => ({
		queryKey: nameKey(resource, slug(), value()),
		queryFn: async ({ signal }: { signal: AbortSignal }) =>
			(
				await api.get<{ name: string }>(
					`/v0/projects/${encodeURIComponent(slug())}/${resource}/${encodeURIComponent(value() ?? "")}`,
					signal,
				)
			).data.name,
		enabled: value() !== undefined,
	}));
	return () => result().data;
};

export default Runs;

const NotLoaded = (props: { what: string; onRetry: () => void }) => (
	<Banner status="error" role="alert" class="load-error">
		<span class="grow">{props.what} did not load</span>
		<Button size="sm" onClick={() => props.onRetry()}>
			Retry
		</Button>
	</Banner>
);

const NothingFound = (props: {
	search: ReportsSearch;
	onSearch: (search: ReportsSearch) => void;
}) => {
	const all = () => props.search.window.kind === "all";
	return (
		<div class="ui-table-scroll reports-empty">
			<Heading level={2} size="lg">
				No runs
			</Heading>
			<Show when={!all()}>
				<div class="btnrow">
					<Button
						onClick={() =>
							props.onSearch({ ...props.search, window: { kind: "all" } })
						}
					>
						Show all time
					</Button>
				</div>
			</Show>
		</div>
	);
};
