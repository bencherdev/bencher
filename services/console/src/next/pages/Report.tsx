import { useLocation, useParams } from "@solidjs/router";
import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Heading from "@bencherdev/ui/Heading";
import Icon from "@bencherdev/ui/Icon";
import Skeleton from "@bencherdev/ui/Skeleton";
import Truncate from "@bencherdev/ui/Truncate";
import {
	type QueryObserverResult,
	useQueryClient,
} from "@tanstack/solid-query";
import {
	For,
	Match,
	Show,
	Suspense,
	Switch,
	createComputed,
	createEffect,
	createMemo,
	createSignal,
	lazy,
	mapArray,
	on,
	onCleanup,
	onMount,
} from "solid-js";
import type {
	JsonArtifact,
	JsonConsoleReport,
	JsonConsoleSpec,
	JsonReportProfile,
} from "../../types/bencher";
import type { Settable } from "../alerts/status";
import { ApiError } from "../api";
import Dot from "../dot";
import { consoleGitHub } from "../github";
import { alertPath, projectPath, reportPath, runPath } from "../paths";
import { useNarrow } from "../plot/narrow";
import {
	INPUTS,
	PROFILE_ID,
	type ProfileView,
	parseProfileView,
	profileViewSearch,
} from "../profile/view";
import { leafOf } from "../leaf";
import { useEntityTitle, useProject, useProjectNavigate } from "../project";
import { consoleProjectQuery } from "../queries";
import { useQueryResult } from "../query";
import Controls from "../report/Controls";
import { FOLD } from "../report/fold";
import LineTable from "../report/LineTable";
import {
	type GroupRow,
	type ReportLine,
	groupsOf,
	lineAt,
	linesOf,
	plotOf,
} from "../report/lines";
import {
	type ReportBatch,
	batchQuery,
	isReportId,
	prefetchReport,
	screenBatch,
} from "../report/query";

export { prefetchLinkedReport as prefetch } from "../report/query";
import { slotsOf } from "../report/slots";
import { declaresThresholdV0 } from "../report/snippetV0";
import ThresholdSheet from "../report/ThresholdSheet";
import { uncheckedCell } from "../report/unchecked";
import { WarningRows, WarningsTable, warningsTotal } from "../report/Warnings";
import {
	type ReportView,
	parseReportView,
	reportViewSearch,
	windowDays,
} from "../report/view";
import { duration, shortHash } from "../reports/format";
import Neighbor, { onMoved } from "../runs/Neighbor";
import { reportStatus } from "../runs/status";
import AlertsPill from "../runs/AlertsPill";
import CopyHash from "../runs/CopyHash";
import PageCommit from "../runs/PageCommit";
import StatusPill from "../runs/StatusPill";
import { formatCount } from "../plot/count";
import { changepointLinks } from "../changepoints/links";

/** Only a report with artifacts draws them, so their code loads with the first such report. */
const Artifacts = lazy(() => import("../report/Artifacts"));
/** And only a report with a profile draws one, or links its rows to it. */
const ReportProfile = lazy(() => import("../report/ReportProfile"));
const RowProfile = lazy(() => import("../report/RowProfile"));

const SKELETON_ROWS = 8;

/** A report as one row per line, each with its history over a window ending at the report. */
const Report = () => {
	const { api, slug, host } = useProject();
	const params = useParams<{ report: string }>();
	const location = useLocation();
	const navigate = useProjectNavigate();
	const client = useQueryClient();
	const narrow = useNarrow();
	const view = createMemo(() =>
		parseReportView(new URLSearchParams(location.search)),
	);
	const profileView = createMemo(() =>
		parseProfileView(new URLSearchParams(location.search)),
	);
	const query = (next: ReportView, profile: ProfileView = {}) => {
		const search = [reportViewSearch(next), profileViewSearch(profile)]
			.filter(Boolean)
			.join("&");
		return search ? `?${search}` : "";
	};
	const setView = (
		next: ReportView,
		replace = false,
		profile = profileView(),
	) =>
		// Router paths are relative to the console's base.
		navigate(`/${slug()}/reports/${params.report}${query(next, profile)}`, {
			scroll: false,
			replace,
		});
	const bootstrap = useQueryResult(() => consoleProjectQuery(api, slug()));
	// The statuses its row plots set, which outlive a row folded and opened again.
	const kept = new Map<string, Settable>();
	const canChange = () => bootstrap().data?.permissions.edit === true;
	const version = () => bootstrap().data?.project.bmf_version;
	const github = consoleGitHub(() => bootstrap().data);
	const changepoints = changepointLinks(slug);

	const perPage = screenBatch();
	const linesKey = createMemo(
		() =>
			`${params.report}${query({ ...view(), expanded: [], iteration: undefined })}`,
	);
	// Later batches belong to the view that asked for them, so a new view drops them before they could ask again.
	const [more, setMore] = createSignal({ key: "", count: 1 });
	createComputed(
		on(linesKey, (key) => setMore({ key, count: 1 }), { defer: true }),
	);
	const queries = createMemo(
		mapArray(
			() =>
				Array.from(
					{ length: more().key === linesKey() ? more().count : 1 },
					(_, index) => index + 1,
				),
			(page) =>
				useQueryResult(() => ({
					...batchQuery(api, slug(), params.report, view(), {
						page,
						perPage,
					}),
					enabled: isReportId(params.report),
				})),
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
	const first = () => loaded()[0]?.data;
	const report = () => first()?.report;
	const commit = () => {
		const shown = report();
		// A version with no hash gives it as null.
		return shown
			? { hash: shown.version.hash ?? undefined, title: shown.title }
			: undefined;
	};
	useEntityTitle("Report", () => {
		const shown = report();
		return (
			shown &&
			`${leafOf(shown.branch.name)} ${shortHash(shown.version.hash) ?? `v${shown.version.number}`}`
		);
	});
	/** The rows on screen are the last view's, until the new one answers. */
	const busy = () => batches()[0]?.isPlaceholderData === true;
	const [now, setNow] = createSignal(Date.now());
	// Every answer, a poll's too, moves the time a running job counts from now.
	createComputed(
		on(
			() => batches()[0]?.dataUpdatedAt,
			() => setNow(Date.now()),
		),
	);

	const lines = createMemo(() =>
		loaded().flatMap((batch) =>
			batch.data ? linesOfBatch(batch.data.report) : [],
		),
	);
	// Each row keeps its object while only the batches change, so its open plot stays.
	const rows = createMemo(
		mapArray(lines, (line) =>
			createMemo(() => lineAt(line, report()?.uuid ?? "", view().iteration)),
		),
	);
	const shown = () => rows().map((row) => row());
	const groups = createMemo<GroupRow[]>(() => {
		const batch = first();
		return batch ? groupsOfBatch(batch) : [];
	});
	const slots = createMemo(() => slotsOf(groups(), shown()));
	const nearEnd = () => {
		const last = loaded().at(-1)?.data?.report;
		if (
			last &&
			!below() &&
			next() === undefined &&
			lines().length < (report()?.total ?? 0) &&
			last.lines.length === perPage
		) {
			setMore({ key: linesKey(), count: batches().length + 1 });
		}
	};

	const expanded = createMemo(() => new Set(view().expanded));
	const expand = (line: ReportLine, open: boolean) => {
		// The reader is at the row now, so the page neither goes on to a section nor follows one that later lines push down.
		leave();
		setView(
			{
				...view(),
				expanded: open
					? [...view().expanded, line.key]
					: view().expanded.filter((key) => key !== line.key),
			},
			true,
		);
	};
	const [selection, setSelection] = createSignal<
		ReadonlyMap<string, ReportLine>
	>(new Map());
	// Explore's query codec loads with the first selection or once the lines want their links, not with the page.
	const [explorer, setExplorer] =
		createSignal<typeof import("../report/explore")>();
	const loadExplorer = () => {
		if (!explorer()) {
			import("../report/explore")
				.then((codec) => setExplorer(() => codec))
				.catch(() => {});
		}
	};
	const select = (line: ReportLine, selected: boolean) => {
		loadExplorer();
		const chosen = new Map(selection());
		if (selected) {
			chosen.set(line.key, line);
		} else {
			chosen.delete(line.key);
		}
		setSelection(chosen);
	};
	const selectedKeys = createMemo(() => new Set(selection().keys()));
	const [sheet, setSheet] = createSignal<ReportLine>();
	// Another report starts with nothing chosen.
	createComputed(
		on(
			() => params.report,
			() => {
				setSelection(new Map());
				setSheet();
			},
			{ defer: true },
		),
	);

	// Data already seen keeps the page up; only a report never loaded shows a failure.
	const failure = () => {
		const error = batches()[0]?.error;
		return report() || !error
			? undefined
			: error instanceof ApiError
				? error.kind
				: "network";
	};
	const missing = () => !isReportId(params.report) || failure() === "not_found";
	const windowLabel = () => {
		const window = view().window;
		return typeof window === "number" ? `${windowDays(window)}d` : window;
	};
	const hash = () => shortHash(report()?.version.hash);
	const warnings = () => {
		const all = report()?.warnings;
		return all && all.length > 0 ? all : undefined;
	};
	/** The profile the page draws: the file the URL names, with no artifact if the report has none by it, or the profile of the whole run. */
	const drawn = createMemo((): Drawn | undefined => {
		const shown = report();
		const { file } = profileView();
		if (!shown || !file || file === shown.profile?.artifact.uuid) {
			return shown?.profile;
		}
		return {
			artifact: shown.artifacts?.find(
				(artifact) => artifact.uuid === file && artifact.kind === "pprof",
			),
		};
	});
	const stored = (artifact: JsonArtifact | undefined) =>
		artifact && { report: report()?.uuid ?? params.report, artifact };
	const profileHref = (file?: string) =>
		`${reportPath(slug(), params.report)}${query(view(), { ...profileView(), file })}#${PROFILE_ID}`;
	/** Each row's way to the profile of the whole run, as an icon after its others or in words. */
	const rowProfile = (words: boolean) => () => (
		<Suspense>
			<RowProfile
				href={profileHref()}
				words={words}
				onFollow={follow(PROFILE_ID)}
			/>
		</Suspense>
	);
	const isProfiled = createMemo(() => report()?.profile !== undefined);
	const profileIcons = createMemo(() =>
		isProfiled() ? { cell: rowProfile(false), narrow: () => false } : undefined,
	);
	/** The sections below the lines that a link names, while they are drawn. */
	const [sections, setSections] = createSignal<
		Record<string, HTMLElement | undefined>
	>({});
	const section = (id: string) => (element: HTMLElement) => {
		const put = (drawn?: HTMLElement) =>
			setSections((all) => ({ ...all, [id]: drawn }));
		put(element);
		onCleanup(put);
	};
	// The section a link leads to, until the page goes there, and whether the reader followed the link on this page.
	const [asked, setAsked] = createSignal<{ id: string; followed: boolean }>();
	// A later batch of lines would push a section down from under the reader, so none loads until the reader scrolls back up past it, or opens or closes a row.
	const [at, setAt] = createSignal("");
	const below = () =>
		(at() === WARNINGS_ID && warnings() !== undefined) ||
		(at() === PROFILE_ID && drawn() !== undefined);
	/** Whether the page has yet to reach the section, so a scroll is not the reader's unless they use an input. */
	let going = false;
	/** Where the section's top landed on the screen, until the reader uses an input. */
	let landed: number | undefined;
	const ask = (id: string, followed: boolean) => {
		going = true;
		setAt(id);
		setAsked({ id, followed });
	};
	const leave = () => {
		setAt("");
		setAsked();
	};
	const follow = (id: string) => (event: MouseEvent) => {
		// One of these opens the link elsewhere.
		if (!(event.metaKey || event.ctrlKey || event.shiftKey || event.altKey)) {
			ask(id, true);
		}
	};
	/** Goes to the section, unless the reader has left it since. */
	const goThere = () => {
		setAsked();
		const section = sections()[at()];
		if (section) {
			going = isBelowScreen(section);
			// During a smooth scroll the browser drops a turn of the wheel, and can undo any other scroll.
			section.scrollIntoView({ behavior: "instant" });
			landed = section.getBoundingClientRect().top;
		}
		return section;
	};
	// A report opens at the section its URL names, and Back within it leaves the page where it is. A link copied from a zoomed profile has no fragment, which would scroll the page at each zoom, so how it is drawn names it.
	createComputed(
		on([() => params.report, linesKey], ([report], last) =>
			report === last?.[0]
				? leave()
				: ask(
						location.hash.slice(1) ||
							(profileViewSearch(profileView()) ? PROFILE_ID : ""),
						false,
					),
		),
	);
	createEffect(() => {
		const link = asked();
		if (link && sections()[link.id]) {
			if (link.followed) {
				goThere()?.focus({ preventScroll: true });
			} else {
				// On Back the browser first scrolls to where the report was left, which would end this scroll.
				requestAnimationFrame(goThere);
			}
		}
	});
	// A batch already on its way when the reader went to a section lands above it, so the section stays where they have it on the screen.
	createComputed(
		on(
			// Only their number: an opened row changes the batches too, and stays where the reader has it.
			createMemo(() => lines().length),
			() => {
				const section = sections()[at()];
				if (section?.isConnected) {
					const { top } = section.getBoundingClientRect();
					createEffect(() =>
						window.scrollBy({
							top: section.getBoundingClientRect().top - top,
							behavior: "instant",
						}),
					);
				}
			},
		),
	);
	onMount(() => {
		let last = window.scrollY;
		const onScroll = () => {
			const isUp = window.scrollY < last;
			last = window.scrollY;
			const section = sections()[at()];
			const isBelow = !section || isBelowScreen(section);
			// Before the page goes there, the browser may scroll it, on Back for one, and any scroll by the reader keeps it where they are.
			const isAsked = asked() !== undefined;
			going &&= isBelow || isAsked;
			if (!going && (isAsked || (isUp && (isBelow || last <= 0)))) {
				leave();
			}
		};
		const onInput = () => {
			going = false;
			landed = undefined;
		};
		// A section near the end of the page stops short of the screen's top until what loads below it, such as the profile, makes the page longer.
		const resized = new ResizeObserver(() => {
			const section = sections()[at()];
			if (section && section.getBoundingClientRect().top === landed) {
				goThere();
			}
		});
		resized.observe(document.body);
		window.addEventListener("scroll", onScroll, { passive: true });
		for (const type of INPUTS) {
			window.addEventListener(type, onInput, { passive: true });
		}
		onCleanup(() => {
			resized.disconnect();
			window.removeEventListener("scroll", onScroll);
			for (const type of INPUTS) {
				window.removeEventListener(type, onInput);
			}
		});
	});
	/** Explore's link for some of the report's lines, once the codec has arrived. */
	const explore = () => {
		const current = report();
		const codec = explorer();
		return current && codec
			? (lines: readonly ReportLine[]) =>
					`${projectPath(slug(), "explore")}${codec.exploreSearchOf(
						lines,
						{ uuid: current.uuid, end: current.window.end_time },
						windowDays(view().window),
					)}`
			: undefined;
	};
	const step = (side: "previous" | "next") => {
		const current = report();
		const link = current?.run?.[side];
		if (!(current?.run && link)) {
			return undefined;
		}
		const shown = narrow()
			? `#${link.order}`
			: `#${link.order} · ${link.testbed}`;
		return {
			href: reportPath(slug(), link.uuid) + query(view()),
			shown,
			detail: `report ${formatCount(link.order)} of ${formatCount(current.run.total)}${narrow() ? `, ${link.testbed}` : ""}`,
		};
	};
	const intent = (side: "previous" | "next") => {
		const link = report()?.run?.[side];
		if (link) {
			prefetchReport(client, api, slug(), link.uuid, view(), perPage);
		}
	};
	// The run page's first batch comes with its code, which the move needs anyway, and the code
	// that draws its alerts when this report raised some.
	const intendRun = (version: string) => {
		if ((report()?.counts.alerts.total ?? 0) > 0) {
			import("../runs/RunAlerts").catch(() => {});
		}
		import("./Run")
			.then(({ prefetch }) => prefetch(client, api, slug(), version))
			.catch(() => {});
	};

	return (
		<Show when={!missing()} fallback={<NotFound slug={slug()} />}>
			<main
				class="page"
				style={{ "--lr-act": isProfiled() ? "36px" : undefined }}
			>
				<div class="pagehead rp-head">
					<div class="ph-title">
						<Crumb
							slug={slug()}
							report={report()}
							readOnly={bootstrap().data?.permissions.edit === false}
							onRunIntent={intendRun}
						/>
						<Title report={report()} now={now()} />
						<PageCommit
							commit={commit()}
							pending={bootstrap().isPending}
							github={github}
						/>
					</div>
					<div class="ph-actions rp-actions">
						<Neighbor
							side="previous"
							link={step("previous")}
							onIntent={() => intent("previous")}
						/>
						<Neighbor
							side="next"
							link={step("next")}
							onIntent={() => intent("next")}
						/>
					</div>
					<p class="ph-sub rp-sub ui-parts">
						<Show
							when={report()}
							fallback={<Skeleton size="text" class="rp-sub-skel" />}
						>
							{(report) => (
								<For
									each={subtitle(
										report(),
										// The run's crumb names the hash when there is one; a version with no hash gives it as null.
										report().run
											? undefined
											: (report().version.hash ?? undefined),
										view().search ? undefined : report().total,
										narrow(),
									)}
								>
									{(part, index) => (
										<>
											<Show when={index() > 0}>
												<Dot />
											</Show>
											{part.kind === "reveal" ? (
												<Truncate text={part.text} reveal />
											) : part.kind === "warnings" ? (
												<a
													data-fixed
													href={`${reportPath(slug(), params.report)}${query(view(), profileView())}#${WARNINGS_ID}`}
													// The router ignores a link to the fragment the page is already at.
													onClick={follow(WARNINGS_ID)}
													noScroll
												>
													{part.text}
												</a>
											) : part.kind === "hash" && part.hash ? (
												<span data-fixed>
													{part.text}
													<CopyHash hash={part.hash} />
												</span>
											) : (
												<span data-fixed>{part.text}</span>
											)}
										</>
									)}
								</For>
							)}
						</Show>
					</p>
				</div>
				<Controls
					view={view()}
					iterations={report()?.counts.iterations ?? 0}
					narrow={narrow()}
					onView={setView}
				/>
				<Selection
					count={selection().size}
					opens={
						explorer()?.openedOf([...selection().values()]) ?? selection().size
					}
					narrow={narrow()}
					explore={explore()?.([...selection().values()])}
					onClear={() => setSelection(new Map())}
				/>
				<Switch>
					{/* Until a runner job's report is finished, its heading says why it has no lines. */}
					<Match when={report()?.total === 0 && report()?.job !== undefined}>
						{null}
					</Match>
					<Match when={report()?.total === 0 && !busy()}>
						<div class="card soft rp-empty">
							<Heading level={2} size="lg">
								No lines
							</Heading>
							<Show when={view().search}>
								<Button onClick={() => setView({ ...view(), search: "" })}>
									Clear the filter
								</Button>
							</Show>
						</div>
					</Match>
					<Match when={report()}>
						{(report) => (
							<LineTable
								label={`Lines in report ${hash() ?? report().uuid}, grouped by ${first()?.group}`}
								slots={slots()}
								rows={groups().length + report().total}
								fold={isProfiled() ? FOLD.profiled : FOLD.report}
								metrics={report().counts.metrics > 1}
								history={`History, ${windowLabel()}`}
								expanded={expanded()}
								onExpand={expand}
								selected={selectedKeys()}
								onSelect={select}
								unchecked={(line, name) =>
									uncheckedCell({
										name,
										watchedHref:
											line.watchedBy &&
											`${projectPath(slug(), "thresholds")}/${line.watchedBy}`,
										onDeclare:
											version() !== 0 || declaresThresholdV0(line)
												? () => setSheet(line)
												: undefined,
									})
								}
								explore={explore()}
								onExploreIntent={loadExplorer}
								href={(line) =>
									line.alert && alertPath(slug(), line.alert.uuid)
								}
								actions={profileIcons()}
								under={isProfiled() ? rowProfile(true) : undefined}
								plot={(line) => ({
									data: plotOf(
										line,
										report().branch.name,
										report().testbed.name,
									),
									note: `${windowLabel()}, ending at this report`,
									reportHref: (uuid) => reportPath(slug(), uuid),
									github,
									iteration: line.chosen,
									kept,
									canChange,
									changepoints,
								})}
								onNearEnd={nearEnd}
								busy={busy()}
								loading={next()?.isFetching ?? false}
								onRetry={
									next()?.isLoadingError ? () => next()?.refetch() : undefined
								}
							/>
						)}
					</Match>
					<Match when={failure()}>
						<Banner status="error" role="alert" class="load-error">
							<span class="grow">This report did not load</span>
							<Button size="sm" onClick={() => batches()[0]?.refetch()}>
								Retry
							</Button>
						</Banner>
					</Match>
					<Match when={true}>
						<div class="lr-table rp-skeleton" aria-busy="true">
							<span class="sr-only">Loading the report's lines</span>
							<For each={Array.from({ length: SKELETON_ROWS })}>
								{() => <Skeleton size="text" class="rp-skeleton-row" />}
							</For>
						</div>
					</Match>
				</Switch>
				<Show when={warnings()}>
					{(warnings) => (
						<section
							ref={section(WARNINGS_ID)}
							id={WARNINGS_ID}
							tabindex="-1"
							class="dm-section"
							aria-label="Warnings"
						>
							<div class="dm-section-head">
								<h2 class="seclabel">Warnings</h2>
								<span class="count">
									{formatCount(warningsTotal(warnings()))}
								</span>
							</div>
							<WarningsTable label="Warnings in this report">
								<WarningRows warnings={warnings()} />
							</WarningsTable>
						</section>
					)}
				</Show>
				<Show when={drawn()}>
					{(drawn) => (
						<Suspense>
							<ReportProfile
								ref={section(PROFILE_ID)}
								profile={stored(drawn().artifact)}
								iterations={(report()?.counts.iterations ?? 0) > 1}
								base={drawn().base}
								missingBase={drawn().missing_base}
								zoom={profileView().frame}
								onZoomChange={(frame) =>
									setView(view(), false, { ...profileView(), frame })
								}
								view={profileView().share ? "share" : "time"}
								onViewChange={(by) =>
									setView(view(), true, {
										...profileView(),
										share: by === "share",
									})
								}
							/>
						</Suspense>
					)}
				</Show>
				<Show when={report()?.artifacts}>
					<Suspense>
						<Artifacts
							report={report()}
							profileHref={profileHref}
							onProfile={follow(PROFILE_ID)}
						/>
					</Suspense>
				</Show>
				<Show when={report()}>
					{(report) => (
						<ThresholdSheet
							line={sheet()}
							lines={lines()}
							report={report().uuid}
							branch={report().branch.name}
							startPoint={report().branch.start_point}
							testbed={report().testbed.name}
							bareMetal={report().spec !== undefined}
							changepoint={
								report().changepoint_models === true &&
								report().branch.start_point === undefined
							}
							adapter={report().adapter}
							version={version()}
							host={host}
							onClose={() => setSheet()}
						/>
					)}
				</Show>
			</main>
		</Show>
	);
};

export default Report;

type Batch = QueryObserverResult<ReportBatch>;

type Drawn = Omit<JsonReportProfile, "artifact"> & {
	artifact: JsonArtifact | undefined;
};

// Each batch resolves its lines and headers once, so the rows on screen keep their objects as data arrives.
const resolved = new WeakMap<JsonConsoleReport, ReportLine[]>();
const linesOfBatch = (report: JsonConsoleReport) => {
	let lines = resolved.get(report);
	if (!lines) {
		lines = linesOf(report);
		resolved.set(report, lines);
	}
	return lines;
};
const headers = new WeakMap<JsonConsoleReport, GroupRow[]>();
const groupsOfBatch = ({ report, group }: ReportBatch) => {
	let groups = headers.get(report);
	if (!groups) {
		groups = groupsOf(report, group);
		headers.set(report, groups);
	}
	return groups;
};

/** The way back to Runs and to the report's run, and whether the reader can only read, where its arrival takes no width from the title. */
const Crumb = (props: {
	slug: string;
	report?: JsonConsoleReport | undefined;
	readOnly?: boolean;
	onRunIntent?: (version: string) => void;
}) => (
	<div class="crumb-line rp-crumb">
		<a href={projectPath(props.slug, "runs")}>Runs</a>
		<span aria-hidden="true">/</span>
		<Show when={props.report?.run && props.report}>
			{(report) => {
				const version = () => report().run?.uuid ?? "";
				const intent = () => props.onRunIntent?.(version());
				return (
					<>
						<a
							class="as-typed rp-crumbrun"
							href={runPath(props.slug, version())}
							onPointerMove={onMoved(intent)}
							onFocus={intent}
							onTouchStart={intent}
						>
							<span class="ui-parts">
								<Truncate text={report().branch.name} tail />
								<Dot />
								<span class="rn-crumbhash" data-fixed>
									{shortHash(report().version.hash) ??
										`v${report().version.number}`}
								</span>
							</span>
						</a>
						<span aria-hidden="true">/</span>
					</>
				);
			}}
		</Show>
		<Show when={props.readOnly}>
			<span class="rp-ro">
				<Icon name="read-only" />
				Read only
			</span>
		</Show>
	</div>
);

/**
 * The branch and testbed, and the report's alerts; before they arrive, a
 * placeholder of the same line box.
 */
const Title = (props: {
	report: JsonConsoleReport | undefined;
	now: number;
}) => (
	<div class="rp-titlerow">
		<div class="rp-titlemain">
			<Heading level={1} size="xl">
				<Show
					when={props.report}
					fallback={
						<>
							<Skeleton size="text" class="rp-title-skel" />
							<span class="sr-only">Loading the report</span>
						</>
					}
				>
					{(report) => (
						<span class="ui-parts">
							<Truncate text={report().branch.name} tail reveal />
							<Dot />
							<Truncate text={report().testbed.name} tail reveal />
						</span>
					)}
				</Show>
			</Heading>
		</div>
		{/* On a phone, pills too wide for their line wrap rather than push the page sideways. */}
		<div class="rp-titlepills" style={{ "flex-wrap": "wrap" }}>
			<Show when={props.report}>
				{(report) => (
					<AlertsPill total={report().counts.alerts.total}>
						{plural(report().counts.alerts.total, "alert", report().cut)}
					</AlertsPill>
				)}
			</Show>
			<Show when={props.report?.job && props.report}>
				{(report) => (
					<StatusPill status={reportStatus(report(), props.now, duration)} />
				)}
			</Show>
		</div>
	</div>
);

const GIB = 1024 ** 3;

/** A runner report's spec by name, then its OS, architecture, CPU, and memory. */
const specText = (spec: JsonConsoleSpec) =>
	`${spec.name} (${spec.os}, ${spec.architecture}, ${spec.cpu}, ${Math.round((spec.memory / GIB) * 10) / 10} GiB)`;

/** Where the sub line's warnings count links to their table. */
const WARNINGS_ID = "warnings";

const isBelowScreen = (section: HTMLElement) =>
	section.getBoundingClientRect().top > window.innerHeight;

interface SubPart {
	text: string;
	/** A part that gives way, to a reveal; the hash, with its whole for Copy; the warnings count, linking to their table; else a part kept whole. */
	kind: "reveal" | "hash" | "warnings" | "fixed";
	hash?: string;
}

/** Its place in its run, when, how, and what the report holds; `lines` is left out while a filter narrows them. */
const subtitle = (
	report: JsonConsoleReport,
	hash: string | undefined,
	lines: number | undefined,
	narrow: boolean,
): SubPart[] => {
	// A runner job's report holds nothing until its results are in, and its status carries its time.
	const job = report.job !== undefined;
	const total =
		lines === undefined || job ? [] : [plural(lines, "line", report.cut)];
	const run = report.run;
	// A report alone in its run has no place to tell.
	const place =
		run?.order && run.total > 1
			? `#${formatCount(run.order)} of ${formatCount(run.total)}`
			: undefined;
	const fixed = (text: string | undefined): SubPart[] =>
		text === undefined ? [] : [{ text, kind: "fixed" }];
	const spec: SubPart[] = report.spec
		? [{ text: specText(report.spec), kind: "reveal" }]
		: [];
	const version: SubPart[] =
		hash === undefined
			? []
			: [{ text: shortHash(hash) ?? hash, kind: "hash", hash }];
	const warnings: SubPart[] =
		(report.warnings?.length ?? 0) > 0
			? [
					{
						text: plural(warningsTotal(report.warnings ?? []), "warning"),
						kind: "warnings",
					},
				]
			: [];
	if (narrow) {
		// The spec last, where it takes the rest of its line.
		return [
			...fixed(place),
			...fixed(startTime(report.start_time, true)),
			...fixed(report.adapter),
			...version,
			...total.flatMap(fixed),
			...warnings,
			...spec,
		];
	}
	const counts = report.counts;
	return [
		...fixed(place),
		...fixed(startTime(report.start_time, false)),
		...fixed(report.adapter),
		...spec,
		...version,
		...(job
			? []
			: [
					{
						text: [
							plural(counts.benchmarks, "benchmark", report.cut),
							plural(counts.variants, "variant", report.cut),
							plural(counts.measures, "measure", report.cut),
							...(counts.metrics > 1
								? [plural(counts.metrics, "metric", report.cut)]
								: []),
							...total,
						].join(", "),
						kind: "reveal" as const,
					},
				]),
		...warnings,
		...fixed(
			job ? undefined : `took ${duration(report.end_time - report.start_time)}`,
		),
	];
};

/** A count and its noun, with a plus when it counts only what one request reads. */
const plural = (count: number, noun: string, cut?: boolean) =>
	`${formatCount(count)}${cut ? "+" : ""} ${count === 1 && !cut ? noun : `${noun}s`}`;

/** When the report started, to the second, as its run's reports start close together; a narrow page leaves out the year. */
const startTime = (time: number, narrow: boolean) =>
	new Intl.DateTimeFormat("en-US", {
		month: "short",
		day: "numeric",
		...(narrow ? {} : { year: "numeric" as const }),
		hour: "2-digit",
		minute: "2-digit",
		second: "2-digit",
		hourCycle: "h23",
	}).format(time);

const Selection = (props: {
	count: number;
	/** How many of the selected lines Explore opens. */
	opens: number;
	narrow: boolean;
	explore: string | undefined;
	onClear: () => void;
}) => (
	<section class="rp-selbar" aria-label="Selected lines">
		<span class="rp-selcount" aria-live="polite">
			{props.count === 1
				? "1 line selected"
				: `${formatCount(props.count)} lines selected`}
		</span>
		<Show when={props.count > 0}>
			<button
				type="button"
				class="lnk rp-clear"
				onClick={() => props.onClear()}
			>
				Clear
			</button>
		</Show>
		<span class="spacer" />
		<Show
			when={props.count > 0 && props.explore}
			fallback={
				<Button size="sm" variant="primary" disabled>
					Open in Explore
				</Button>
			}
		>
			{(href) => (
				<a
					class="ui-button"
					data-variant="primary"
					data-size="sm"
					href={href()}
					aria-label={`Open ${formatCount(props.opens)} in Explore`}
				>
					{props.narrow
						? `Open ${formatCount(props.opens)}`
						: `Open ${formatCount(props.opens)} in Explore`}
				</a>
			)}
		</Show>
	</section>
);

const NotFound = (props: { slug: string }) => (
	<main class="page">
		<div class="pagehead">
			<div class="ph-title">
				<Crumb slug={props.slug} />
				<Heading level={1} size="xl">
					Report not found
				</Heading>
			</div>
		</div>
	</main>
);
