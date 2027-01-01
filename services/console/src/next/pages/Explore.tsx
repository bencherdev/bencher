import { useLocation } from "@solidjs/router";
import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Chip from "@bencherdev/ui/Chip";
import Sheet from "@bencherdev/ui/Sheet";
import Truncate from "@bencherdev/ui/Truncate";
import { useQueryClient } from "@tanstack/solid-query";
import {
	For,
	Show,
	createEffect,
	createMemo,
	createSignal,
	on,
	onCleanup,
	onMount,
} from "solid-js";
import { Dynamic } from "solid-js/web";
import type { JsonConsolePerf, JsonPlot } from "../../types/bencher";
import { ApiError } from "../api";
import ContentSkeleton from "../ContentSkeleton";
import Controls from "../explore/Controls";
import { plotData } from "../explore/data";
import { BOXES, clearable, settleFocus } from "../explore/edit";
import Editor from "../explore/Editor";
import { embedCode } from "../embed/code";
import { useFormulaEditor } from "../explore/formula";
import Header, { type Confirmation } from "../explore/Header";
import type { Copied } from "../explore/Share";
import { lineCapWarning, measuresLayout } from "../explore/layout";
import Leave from "../explore/Leave";
import { useAlertChange } from "../alerts/change";
import { changepointLinks } from "../changepoints/links";
import PlotFrame from "../explore/PlotFrame";
import {
	newPlot,
	pinPlot,
	pinTitle,
	plotPatch,
	queryFromPlot,
	shownAmong,
	unpinPlot,
	unsaved,
} from "../explore/pinned";
import {
	perfQuery,
	plotKey,
	plotQuery,
	variantsQuery,
} from "../explore/queries";
import {
	TOO_LONG,
	drawable,
	drawsPlot,
	refusalOf,
	requestKey,
} from "../explore/request";
import { useRequested } from "../explore/requested";
import Start from "../explore/Start";
import { chipSummary, chipTail } from "../explore/summary";
import { rollingName } from "../explore/window";
import {
	PROJECTS_PATH,
	parseConsolePath,
	alertPath,
	projectPath,
	reportPath,
	tabOf,
} from "../paths";
import IterationSelect from "../plot/IterationSelect";
import { loadPlot, loadedPlot } from "../plot/lazy";
import { useNarrow } from "../plot/narrow";
import EditPin from "../plots/EditPin";
import { PLOTS_LIMIT, countPins } from "../plots/pins";
import { useEntityTitle, useProject, useProjectNavigate } from "../project";
import { publicPlotPath, publicUrl } from "../public/query";
import { consoleGitHub } from "../github";
import { consoleProjectQuery } from "../queries";
import { useQueryResult } from "../query";
import { exploreSearchFromClassic } from "../query/classic";
import { chosenDrawn, lineVisible, settleVisibility } from "../query/line";
import {
	type ExploreQuery,
	type Parameters,
	blankQuery,
	decodeQuery,
	encodeQuery,
} from "../query/query";

const DIMENSIONS = BOXES.map(
	(box) => [box, box === "sets" ? "parameters" : box] as const,
);

/** Explore: the editor for an unsaved plot, and for a pinned one; the query is the URL. */
const Explore = (props: { readOnly?: boolean | undefined }) => {
	const { api, slug } = useProject();
	const client = useQueryClient();
	const location = useLocation();
	const navigate = useProjectNavigate();
	const narrow = useNarrow();
	// A query the page shows is the query at once, though the router takes a moment to spell it.
	const [ahead, setAhead] = createSignal<ExploreQuery>();
	const query = createMemo(
		() => ahead() ?? decodeQuery(location.search),
		undefined,
		{ equals: (a, b) => encodeQuery(a) === encodeQuery(b) },
	);
	// Router paths are relative to the console's base.
	const here = () => location.pathname.slice(PROJECTS_PATH.length);
	// A view change keeps where the query came from; an edit makes it the reader's own.
	/** Where a move of the page's own goes, until it is there. */
	let going: string | undefined;
	// A browser spells some characters its own way.
	const spelled = (search: string) => encodeQuery(decodeQuery(search));
	const go = (next: ExploreQuery, replace = false) => {
		const search = encodeQuery(next);
		going =
			spelled(search) === spelled(location.search)
				? undefined
				: spelled(search);
		navigate(`${here()}${search}`, {
			replace,
			scroll: false,
			...(replace ? { state: location.state } : {}),
		});
		setAhead(decodeQuery(search));
	};
	createEffect(
		on(
			[() => location.search, slug],
			([search]) => {
				setAhead(undefined);
				// A move this page did not make, such as Back, takes the open formula's place on the plot away.
				if (spelled(search) !== going) {
					formula.drop();
				}
				going = undefined;
			},
			{ defer: true },
		),
	);
	const project = () => `/v0/projects/${encodeURIComponent(slug())}`;

	// A classic perf link, or one edited by hand, settles into Explore's spelling.
	onMount(() => {
		const canonical = exploreSearchFromClassic(location.search);
		if (canonical !== location.search) {
			navigate(`${here()}${canonical}`, {
				replace: true,
				scroll: false,
			});
		}
	});

	const bootstrap = useQueryResult(() => consoleProjectQuery(api, slug()));
	const github = consoleGitHub(() => bootstrap().data);
	const canPin = () =>
		!props.readOnly && bootstrap().data?.permissions.create === true;
	const alerts = useAlertChange().readout(
		() => !props.readOnly && bootstrap().data?.permissions.edit === true,
	);
	const changepoints = changepointLinks(slug);
	const full = () => (bootstrap().data?.plots ?? 0) >= PLOTS_LIMIT;
	// Plots and the start lists show pins, so a change here is theirs to read again.
	const pinsChanged = () => {
		client.invalidateQueries({ queryKey: ["console", "start", slug()] });
		client.invalidateQueries({ queryKey: ["console", "plots", slug()] });
	};

	/** What a formula's draft asks for, which has waited for the reader to stop typing. */
	let typed: string | undefined;
	const { requested, pending } = useRequested(
		query,
		requestKey,
		(next) =>
			requestKey(next) === typed ||
			client.getQueryData(perfQuery(api, slug(), next).queryKey) !== undefined,
	);
	const perf = useQueryResult(() => ({
		...perfQuery(api, slug(), requested()),
		enabled: drawable(requested()),
		// The lines drawn stay, dimmed, until the next answer replaces them.
		placeholderData: (
			previous: JsonConsolePerf | undefined,
			last: { queryKey: readonly unknown[] } | undefined,
		) => (last?.queryKey[2] === slug() ? previous : undefined),
	}));
	// The last answer drawn stays until another arrives, through a failed one too.
	let kept: { slug: string; perf: JsonConsolePerf } | undefined;
	// The same answer keeps its identity, so a change to the view alone redraws nothing new.
	const answer = createMemo(() => {
		if (!drawable(query())) {
			return undefined;
		}
		const { data } = perf();
		if (data !== undefined) {
			kept = { slug: slug(), perf: data };
			return data;
		}
		return kept?.slug === slug() ? kept.perf : undefined;
	});
	const data = createMemo(() => {
		const current = answer();
		return current && plotData(current);
	});
	const busy = () =>
		answer() !== undefined &&
		(perf().isPlaceholderData ||
			pending() ||
			(perf().data === undefined && perf().isFetching));
	const refused = () => {
		const { isLoadingError, error } = perf();
		if (!isLoadingError) {
			return undefined;
		}
		return (
			refusalOf(error instanceof ApiError ? error.status : undefined) ??
			"The plot did not load"
		);
	};
	const [PlotView, setPlotView] = createSignal(loadedPlot());
	const [plotMissing, setPlotMissing] = createSignal(false);
	const wantPlot = (retry = false) => {
		if (!PlotView()) {
			setPlotMissing(false);
			loadPlot()
				.then((view) => setPlotView(() => view))
				.catch(() => {
					// A retry that fails too reads the page again, which replaces a chunk a newer deploy took away.
					if (retry) {
						window.location.reload();
					} else {
						setPlotMissing(true);
					}
				});
		}
	};
	const plotFailure = () =>
		refused() ?? (plotMissing() ? "The plot did not load" : undefined);
	createEffect(() => {
		if (drawsPlot(query())) {
			wantPlot();
		}
	});
	const drawn = createMemo(() => data()?.lines.map(({ id }) => id) ?? []);
	// Iterations count from 0, so a report ran one more than its highest.
	const iterations = createMemo(() =>
		(data()?.iteration ?? []).reduce(
			(most, each) => Math.max(most, each + 1),
			1,
		),
	);
	// The plot redraws only for what changed: a key toggle leaves the axes alone.
	const xAxis = createMemo(() => query().xAxis);
	const yScale = createMemo(() => query().yScale);
	const points = createMemo(() => query().points);
	const focused = createMemo(() => query().focus ?? null);
	const layout = createMemo(
		() => measuresLayout(query().measures.length, query().layout).layout,
	);
	const reserve = createMemo(
		() => ({
			lines: query().only?.length ?? 1,
			measures: Math.max(1, query().measures.length),
		}),
		undefined,
		{ equals: (a, b) => a.lines === b.lines && a.measures === b.measures },
	);
	const hidden = () => drawn().filter((id) => !lineVisible(query(), id));
	/** How many of the lines a link chose the answer drew, while it drew fewer. */
	const chosen = createMemo(() =>
		busy() || answer() === undefined
			? undefined
			: chosenDrawn(query().only, drawn()),
	);
	const settled = () => settleVisibility(query(), drawn());

	const [confirmation, setConfirmation] = createSignal<{
		shown: Confirmation;
		undo: () => Promise<void>;
	}>();
	const [copied, setCopied] = createSignal<Copied>();
	const [working, setWorking] = createSignal(false);
	const [failure, setFailure] = createSignal<{
		text: string;
		idle?: boolean;
	}>();
	/** The reader changed the query. */
	const edit = (next: ExploreQuery, replace = false) => {
		setConfirmation((pin) =>
			pin && steady()
				? { ...pin, shown: { ...pin.shown, idle: true } }
				: undefined,
		);
		setCopied(undefined);
		setFailure((failed) =>
			failed && steady() ? { ...failed, idle: true } : undefined,
		);
		go(settleVisibility(next, drawn()), replace);
	};

	/** The controls show how many of the lines are drawn. */
	const capped = () =>
		chosen() !== undefined ||
		lineCapWarning(answer()?.total ?? 0) !== undefined;
	const [sheet, setSheet] = createSignal(false);
	const formula = useFormulaEditor({
		query,
		answer,
		busy,
		capped,
		show: (next, replace) => {
			typed = requestKey(next);
			edit(next, replace);
		},
		onAsk: () => setFailure(undefined),
		onMissing: () => {
			setSheet(false);
			setFailure({ text: "The formula editor did not load" });
		},
	});
	/** A formula is typed under the controls, so nothing over it may move it. A phone's is in a sheet of its own. */
	const steady = () => formula.session() !== undefined && !narrow();
	createEffect(() => {
		if (!steady()) {
			setConfirmation((pin) => (pin?.shown.idle ? undefined : pin));
			setFailure((failed) => (failed?.idle ? undefined : failed));
		}
	});
	/** The sheet's Done is the formula's, so a fault that holds one holds both. */
	const closeSheet = () => {
		if (formula.session()?.finish() !== false) {
			// One still on its way has no sheet to open in.
			formula.drop();
			setSheet(false);
			return;
		}
		// A phone's Back closes a dialog whatever the page says when it is pressed again.
		document
			.querySelector<HTMLDialogElement>("dialog.ui-sheet:not([open])")
			?.showModal();
	};

	const plotResult = useQueryResult(() => ({
		...plotQuery(api, slug(), query().plot ?? ""),
		enabled: query().plot !== undefined,
	}));
	const pinned = () =>
		query().plot === undefined ? undefined : plotResult().data;
	useEntityTitle("Plot", () => pinned()?.title ?? undefined);
	// A bare link to a pin opens its query; a pin gone since is an unsaved plot.
	createEffect(() => {
		const plot = pinned();
		if (plot && !drawable(query())) {
			go(queryFromPlot(plot), true);
		}
		const { error } = plotResult();
		if (
			query().plot !== undefined &&
			error instanceof ApiError &&
			error.kind === "not_found"
		) {
			const { plot: _plot, ...rest } = query();
			go(rest, true);
		}
	});
	// A link to a pin shows the page's skeleton until the pin has answered, and
	// the shell has said what the reader may do with it, so neither moves the
	// page as it arrives. A page once drawn stays.
	const [drawnPin, setDrawnPin] = createSignal<string>();
	const holding = createMemo<boolean>(
		(held) =>
			query().plot !== undefined &&
			query().plot !== drawnPin() &&
			!plotResult().isError &&
			(!drawable(query()) || (held && !(pinned() && bootstrap().data))),
		true,
	);
	createEffect(() => {
		if (drawable(query()) && !holding()) {
			setDrawnPin(query().plot);
		}
	});
	const dirty = () => {
		const plot = pinned();
		return (
			plot !== undefined &&
			(unsaved(query(), plot, drawn()) || formula.session()?.undrawn() === true)
		);
	};
	const blank = () =>
		query().plot === undefined && query().benchmarks.length === 0;

	const variantsOf = async (benchmarks: string[]) =>
		new Map<string, readonly Parameters[]>(
			await Promise.all(
				benchmarks.map(
					async (benchmark) =>
						[
							benchmark,
							await client.query(variantsQuery(api, slug(), benchmark)),
						] as const,
				),
			),
		);
	const titleOf = async (current: ExploreQuery) => {
		// An edit just made names what it draws once that has answered.
		const response = busy()
			? await client.query(perfQuery(api, slug(), current))
			: answer();
		if (!response) {
			return "";
		}
		const shown = shownAmong(
			current,
			plotData(response).lines.map(({ id }) => id),
		);
		const benchmarks = response.lines
			.filter(shown)
			.map(({ benchmark }) => response.benchmarks[benchmark]?.uuid)
			.filter((uuid): uuid is string => uuid !== undefined);
		return pinTitle(
			response,
			shown,
			await variantsOf([...new Set(benchmarks)]),
		);
	};
	/** The link holds the pin as the API keeps it, or an edit made since it was sent. */
	const settle = (
		sent: ExploreQuery,
		plot: JsonPlot,
		landed: (() => void) | undefined,
	) => {
		const now = query();
		go(now === sent ? queryFromPlot(plot) : { ...now, plot: plot.uuid }, true);
		landed?.();
	};
	/** Pin the query as a new plot at the top of Plots, and edit that pin. */
	const create = async (text: string) => {
		const landed = formula.session()?.send();
		const before = query();
		setWorking(true);
		setFailure(undefined);
		try {
			const title = await titleOf(before);
			const plot = await pinPlot(
				api,
				slug(),
				newPlot(before, title, drawn(), Date.now()),
			);
			client.setQueryData(plotKey(slug(), plot.uuid), plot);
			countPins(client, api, slug(), 1);
			pinsChanged();
			settle(before, plot, landed);
			setConfirmation({
				shown: {
					text,
					title: plot.title ?? title,
					window: rollingName(plot.window),
				},
				undo: async () => {
					await unpinPlot(api, slug(), plot.uuid);
					client.removeQueries({ queryKey: plotKey(slug(), plot.uuid) });
					countPins(client, api, slug(), -1);
					pinsChanged();
					go(before, true);
				},
			});
		} catch {
			setFailure({ text: "Bencher did not pin the plot" });
		} finally {
			setWorking(false);
		}
	};
	const undo = async () => {
		const pin = confirmation();
		if (!pin) {
			return;
		}
		setWorking(true);
		try {
			await pin.undo();
			setConfirmation(undefined);
		} catch {
			setFailure({ text: "Bencher did not remove the pin" });
		} finally {
			setWorking(false);
		}
	};
	/** Write the query over the pin. */
	const save = async () => {
		const plot = pinned();
		if (!plot) {
			return false;
		}
		const landed = formula.session()?.send();
		const sent = query();
		setWorking(true);
		setFailure(undefined);
		try {
			const { data: saved } = await api.send<JsonPlot>(
				"PATCH",
				`${project()}/plots/${plot.uuid}`,
				plotPatch(sent, drawn(), Date.now()),
			);
			client.setQueryData(plotKey(slug(), saved.uuid), saved);
			pinsChanged();
			setConfirmation(undefined);
			settle(sent, saved, landed);
			return true;
		} catch {
			setFailure({ text: "Bencher did not save the plot" });
			return false;
		} finally {
			setWorking(false);
		}
	};

	const [editing, setEditing] = createSignal<JsonPlot>();
	/** The pin dialog saved the pin just made: the link and the confirmation follow it. */
	const edited = (plot: JsonPlot) => {
		client.setQueryData(plotKey(slug(), plot.uuid), plot);
		pinsChanged();
		setEditing(undefined);
		setConfirmation(
			(pin) =>
				pin && {
					...pin,
					shown: {
						...pin.shown,
						title: plot.title ?? pin.shown.title,
						window: rollingName(plot.window),
					},
				},
		);
		go(queryFromPlot(plot), true);
	};

	const shared = (what: Copied) => {
		switch (what) {
			case "link":
				return window.location.href;
			case "public":
				return publicUrl(
					window.location.origin,
					publicPlotPath(slug()),
					query(),
				);
			case "embed":
				return embedCode({
					origin: window.location.origin,
					slug: slug(),
					query: query(),
					name: bootstrap().data?.project.name ?? slug(),
					title: pinned()?.title ?? undefined,
				});
		}
	};
	const copy = (what: Copied) =>
		navigator.clipboard
			.writeText(shared(what))
			.then(() => setCopied(what))
			.catch(() => {});

	// Leaving a pin with unsaved changes for another page asks first; a link
	// press is held before the router takes it.
	const [leaving, setLeaving] = createSignal<string>();
	let discarded = false;
	const destination = (path: string) => {
		const place = parseConsolePath(path);
		const tab = place ? tabOf(place.rest) : undefined;
		return { explore: place?.slug === slug() && tab === "explore", tab };
	};
	const hold = (event: MouseEvent) => {
		if (
			!dirty() ||
			event.defaultPrevented ||
			event.button !== 0 ||
			event.metaKey ||
			event.ctrlKey ||
			event.shiftKey ||
			event.altKey
		) {
			return;
		}
		const link =
			event.target instanceof Element ? event.target.closest("a[href]") : null;
		if (
			!(link instanceof HTMLAnchorElement) ||
			link.target === "_blank" ||
			link.origin !== window.location.origin ||
			destination(link.pathname).explore
		) {
			return;
		}
		event.preventDefault();
		setLeaving(`${link.pathname}${link.search}${link.hash}`);
	};
	document.addEventListener("click", hold, true);
	onCleanup(() => document.removeEventListener("click", hold, true));
	const unload = (event: BeforeUnloadEvent) => {
		if (dirty() && !discarded) {
			event.preventDefault();
		}
	};
	window.addEventListener("beforeunload", unload);
	onCleanup(() => window.removeEventListener("beforeunload", unload));
	const leave = () => {
		const to = leaving();
		setLeaving(undefined);
		if (to === undefined) {
			return;
		}
		discarded = true;
		if (to.startsWith(`${PROJECTS_PATH}/`)) {
			navigate(to.slice(PROJECTS_PATH.length));
		} else {
			window.location.assign(to);
		}
	};

	const source = () => {
		if (blank()) {
			return "No lines";
		}
		const { branch, testbed, uuid } =
			(location.state as
				| { branch?: string; testbed?: string; uuid?: string }
				| undefined) ?? {};
		if (branch !== undefined && testbed !== undefined) {
			return (
				<span class="ui-parts ex-from">
					<span data-fixed>
						from an{" "}
						<a
							href={
								uuid === undefined
									? projectPath(slug(), "alerts")
									: alertPath(slug(), uuid)
							}
						>
							alert
						</a>{" "}
						on
					</span>
					<Truncate text={branch} tail />
					<span data-fixed>·</span>
					<Truncate text={testbed} tail />
				</span>
			);
		}
		const report = query().report;
		if (report === undefined) {
			return undefined;
		}
		const hash = answer()?.reports.find(({ uuid }) => uuid === report)?.hash;
		const link = (
			<a href={reportPath(slug(), report)}>
				{hash ? hash.slice(0, 7) : "report"}
			</a>
		);
		return hash ? <>from report {link}</> : <>from a {link}</>;
	};

	// Clear's place is held while it has nothing to clear, so its arrival moves nothing.
	const clear = () => (
		<Show when={!props.readOnly}>
			<button
				type="button"
				class="lnk rp-clear ex-clear"
				classList={{ "ex-idle": !clearable(query()) }}
				onClick={(event) => {
					// The focus moves first to the first box, so it never falls with Clear.
					event.currentTarget
						.closest(".ex-qp")
						?.querySelector<HTMLElement>(".ui-chip, .ex-add")
						?.focus();
					formula.drop();
					formula.takeKept();
					edit(blankQuery());
				}}
			>
				Clear
			</button>
		</Show>
	);

	// A query that cannot draw asks for its names at once; one that can waits for its answer.
	const editor = () => (
		<Editor
			query={query()}
			perf={answer()}
			last={perf().data}
			settled={
				!drawable(query()) || (!busy() && (perf().isSuccess || perf().isError))
			}
			readOnly={props.readOnly}
			versionZero={bootstrap().data?.project.bmf_version === 0}
			upgrade={
				!props.readOnly && bootstrap().data?.permissions.edit === true
					? `${PROJECTS_PATH}/${slug()}/settings#bmf-version`
					: undefined
			}
			onQuery={(next) => {
				formula.session()?.keepFocus();
				edit(settleFocus(query(), next));
			}}
			formula={formula}
			steady={steady()}
			onBenchmarks={() => wantPlot()}
		/>
	);
	const row = () => (
		<Show when={formula.session()} keyed>
			{(session) => (
				<Dynamic
					component={formula.Row()}
					session={session}
					sheet={narrow()}
					onDone={() => formula.leave()}
					onUndo={() => formula.leave(true)}
				/>
			)}
		</Show>
	);

	const page = () => (
		<main class="page ex">
			<section class="ex-qp" aria-label="Query">
				<Header
					pinned={
						query().plot === undefined
							? undefined
							: (pinned()?.title ?? "Pinned plot")
					}
					plotsHref={projectPath(slug(), "plots")}
					dirty={dirty()}
					steady={steady()}
					source={source()}
					ready={bootstrap().data !== undefined}
					canPin={canPin()}
					full={full()}
					hasLines={(data()?.lines.length ?? 0) > 0}
					working={working()}
					embeddable={bootstrap().data?.project.visibility === "public"}
					copied={copied()}
					confirmation={confirmation()?.shown}
					onCopy={copy}
					onPin={() => create("Pinned")}
					onUndo={undo}
					onEdit={() => setEditing(pinned())}
					onDiscard={() => {
						const plot = pinned();
						if (plot) {
							formula.drop();
							edit(queryFromPlot(plot));
						}
					}}
					onSave={save}
					onSaveNew={() => create("Saved as new")}
				/>
				<Show when={failure()}>
					{(failed) => (
						<p
							class="ferror"
							classList={{ "ex-idle": failed().idle }}
							role="alert"
						>
							{failed().text}
						</p>
					)}
				</Show>
				<Show when={narrow()}>
					<div class="chips ex-chips">
						<For each={DIMENSIONS}>
							{([dimension, label]) => (
								<Chip
									label={label}
									aria-haspopup="dialog"
									onClick={() => setSheet(true)}
								>
									<Truncate
										text={chipSummary(query(), dimension, answer())}
										tail={chipTail(query(), dimension)}
									/>
								</Chip>
							)}
						</For>
					</div>
					<Sheet
						open={sheet()}
						onClose={closeSheet}
						// Escape and a phone's Back close the menu, then the formula, then the sheet.
						onCancel={(event) => {
							const session = formula.session();
							if (session && event.target === event.currentTarget) {
								event.preventDefault();
								if (session.menu()) {
									session.setMenu(undefined);
								} else {
									formula.leave(true);
								}
							}
						}}
						title="Query"
					>
						{editor()}
						{row()}
					</Sheet>
				</Show>
				<Controls
					query={query()}
					total={answer()?.total}
					more={answer()?.more}
					chosen={chosen()}
					steady={steady()}
					now={Date.now}
					onQuery={(next) => edit(next)}
				>
					<Show when={drawable(query())}>
						<IterationSelect
							count={iterations()}
							value={query().iteration}
							onChange={(iteration) => {
								const { iteration: _iteration, ...rest } = query();
								edit(iteration === undefined ? rest : { ...rest, iteration });
							}}
						/>
					</Show>
					{clear()}
				</Controls>
				<Show
					when={steady() && !capped() && formula.session()?.holdsCap() === true}
				>
					<p class="ex-cap ex-idle">
						<b>{"\u00a0"}</b>
					</p>
				</Show>
				<Show when={!narrow()}>
					{editor()}
					{row()}
				</Show>
			</section>
			<Show when={drawable(query())}>
				<section class="ex-plot" aria-label="Plot" aria-busy={busy()}>
					<Show when={plotFailure()}>
						{(text) => (
							<div class="ex-failed">
								<Banner status="error" role="alert" class="load-error">
									<span class="grow">{text()}</span>
									<Show when={text() !== TOO_LONG}>
										<Button
											size="lg"
											disabled={refused() !== undefined && perf().isFetching}
											onClick={() => {
												if (plotMissing()) {
													wantPlot(true);
												} else {
													void perf().refetch();
												}
											}}
										>
											Retry
										</Button>
									</Show>
								</Banner>
							</div>
						)}
					</Show>
					<Show
						when={(answer() !== undefined || !refused()) && PlotView()}
						fallback={
							<PlotFrame
								reserve={reserve()}
								layout={layout()}
								loading={!plotFailure()}
							/>
						}
					>
						{(View) => {
							const Loaded = View();
							return (
								<Loaded
									data={data()}
									hidden={hidden()}
									focused={focused()}
									onHiddenChange={(hide) => edit({ ...settled(), hide }, true)}
									onFocusChange={(focus) => {
										formula.session()?.keepFocus();
										const { focus: _focus, ...rest } = settled();
										edit(focus === null ? rest : { ...rest, focus }, true);
									}}
									xAxis={xAxis()}
									scale={yScale()}
									points={points()}
									layout={layout()}
									iteration={query().iteration}
									reportHref={(uuid) => reportPath(slug(), uuid)}
									github={github}
									reserve={reserve()}
									alerts={alerts}
									changepoints={changepoints}
								/>
							);
						}}
					</Show>
				</section>
			</Show>
			<Show when={blank() && !props.readOnly}>
				<Start
					onQuery={(next) => {
						// The start lists go with the pick, so the focus moves to the box it filled.
						document
							.querySelector<HTMLElement>(
								'.ex-qp [aria-label="Benchmarks"] .ex-add, .ex-chips > :nth-child(3)',
							)
							?.focus();
						formula.drop();
						edit(next);
					}}
				/>
			</Show>
			<EditPin
				plot={editing()}
				onClose={() => setEditing(undefined)}
				onSaved={edited}
			/>
			<Show when={leaving()}>
				<Leave
					saving={working()}
					onStay={() => setLeaving(undefined)}
					onLeave={leave}
					onSave={async () => {
						if (await save()) {
							leave();
						}
					}}
				/>
			</Show>
		</main>
	);
	return (
		<Show when={!holding()} fallback={<ContentSkeleton />}>
			{page()}
		</Show>
	);
};

export default Explore;
