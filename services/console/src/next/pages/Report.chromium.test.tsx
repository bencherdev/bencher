import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "../plot/plot.css";
import "../report/report.css";
import { MemoryRouter, Route, createMemoryHistory } from "@solidjs/router";
import { type QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { Suspense } from "solid-js";
import { render } from "solid-js/web";
import {
	afterEach,
	beforeEach,
	expect,
	onTestFinished,
	test,
	vi,
} from "vitest";
import { page, userEvent } from "vitest/browser";
import {
	Adapter,
	ConsoleJobStatus,
	GitHubLinkStatus,
	type JsonArtifact,
	type JsonBaseProfile,
	type JsonConsoleJob,
	type JsonConsoleProject,
	type JsonConsoleReport,
	type JsonConsoleReportRun,
	type JsonConsoleRunReportLink,
	type JsonConsoleSpec,
	MissingBaseReason,
	ReportWarningAction,
	ReportWarningResource,
} from "../../types/bencher";
import { type Api, ApiError } from "../api";
import { createQueryClient } from "../cache";
import { PROJECTS_PATH } from "../paths";
import go from "../profile/fixtures/go.pprof?url";
import "../dimensions/dimensions.css";
import { ProjectContext } from "../project";
import { FOLD } from "../report/fold";
import { linesOf } from "../report/lines";
import {
	REPORT,
	batchOf,
	lineFixture,
	longReport,
	reportFixture,
} from "../report/testing";
import { decodeQuery } from "../query/query";
import { fakeApi, watchFallback } from "../reports/testing";
import { screenBatch as runScreenBatch } from "../list/rows";
import {
	COMMIT_TITLE,
	LONG_COMMIT_TITLE,
	alertPill,
	commitBootstrap,
	commitReach,
	commitRowCases,
	commitTabs,
	expectedAlertPill,
	expectedCommit,
	expectedTabs,
	expectPressesLandOn,
	pillsBand,
	shownCommit,
	watchShift,
	wordsBox,
} from "../runs/testing";
import { bootstrapOf, linkedBootstrap } from "../settings/testing";
import {
	STRESS,
	expectNameStartsWithText,
	expectTakesItsBox,
	expectTitleRow,
} from "../ui/testing";
import Report from "./Report";

const PATH = `${PROJECTS_PATH}/hashbrown/reports/${REPORT}`;

let dispose: (() => void) | undefined;

const mount = (
	api: Api,
	client: QueryClient,
	path = PATH,
	host = "https://api.bencher.dev",
) => {
	const history = createMemoryHistory();
	history.set({ value: path });
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(
		() => (
			<QueryClientProvider client={client}>
				<MemoryRouter
					history={history}
					base={PROJECTS_PATH}
					root={(props) => (
						<ProjectContext.Provider
							value={{ api, slug: () => "hashbrown", host }}
						>
							<Suspense fallback={<p>Suspended</p>}>{props.children}</Suspense>
						</ProjectContext.Provider>
					)}
				>
					<Route path="/:project/reports/:report" component={Report} />
				</MemoryRouter>
			</QueryClientProvider>
		),
		root,
	);
	return history;
};

/** The production cache, but a refused request fails at once. */
const impatient = () => {
	const cache = createQueryClient();
	cache.setDefaultOptions({
		queries: { ...cache.getDefaultOptions().queries, retry: false },
	});
	return cache;
};

const isReport = (url: URL) =>
	url.pathname.includes("/v0/console/projects/hashbrown/reports/");
const table = () => page.getByRole("table", { name: /^Lines in report / });

beforeEach(async () => {
	await page.viewport(1280, 720);
});

afterEach(() => {
	dispose?.();
	document.body.replaceChildren();
	vi.useRealTimers();
});

// Kills lines that wait on the shell's request, which would take a second round.
test("the lines load beside the shell's request, not after it", async () => {
	const { api, requests } = fakeApi((url) =>
		isReport(url) ? { data: reportFixture() } : new Promise<never>(() => {}),
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	expect(requests.filter(isReport)).toHaveLength(1);
});

// Kills a failed report that shows nothing, or a Retry that does not ask again.
test("a report the API did not answer offers Retry, which loads it", async () => {
	let fail = true;
	const { api, requests } = fakeApi((url) => {
		if (!isReport(url)) {
			return { data: bootstrapOf() };
		}
		return fail
			? Promise.reject(new ApiError(503, "server", "down"))
			: { data: reportFixture() };
	});
	mount(api, impatient());
	const banner = page.getByRole("alert");
	await expect.element(banner).toHaveTextContent("This report did not load");
	fail = false;
	await banner.getByRole("button", { name: "Retry" }).click();
	await expect.element(table()).toBeVisible();
	expect(requests.filter(isReport)).toHaveLength(2);
});

// Kills an empty report drawn as a table of nothing, and a filter with no way back.
test("a report with no lines, or none matching the filter, says so", async () => {
	const { api } = fakeApi((url) =>
		isReport(url)
			? { data: reportFixture([], { total: 0, groups: [] }) }
			: { data: bootstrapOf() },
	);
	const none = page.getByRole("heading", { name: "No lines", exact: true });
	const clear = page.getByRole("button", { name: "Clear the filter" });
	mount(api, impatient());
	await expect.element(none).toBeVisible();
	expect(clear.elements()).toHaveLength(0);

	dispose?.();
	document.body.replaceChildren();
	mount(api, impatient(), `${PATH}?search=avx512`);
	await expect.element(none).toBeVisible();
	await clear.click();
	await expect.element(clear).not.toBeInTheDocument();
	await expect.element(none).toBeVisible();
});

// Kills rows that fall back to the skeleton, or take the page out, while a new view loads.
test("a new view keeps the rows on screen, marked busy, until it answers", async () => {
	let answer: (() => void) | undefined;
	const { api } = fakeApi((url) => {
		if (!isReport(url)) {
			return { data: bootstrapOf() };
		}
		if (url.searchParams.get("sort") !== "delta") {
			return { data: reportFixture() };
		}
		return new Promise((resolve) => {
			answer = () =>
				resolve({ data: reportFixture([lineFixture({ value: 30 })]) });
		});
	});
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	const fallback = watchFallback();

	await page.getByRole("radio", { name: "worst delta first" }).click();
	await expect.poll(() => answer).toBeTruthy();
	await expect.element(table()).toHaveAttribute("aria-busy", "true");
	await expect.element(table()).toHaveTextContent("20.60 ns");
	answer?.();
	await expect.element(table()).toHaveTextContent("30.00 ns");
	await expect.element(table()).not.toHaveAttribute("aria-busy");
	expect(fallback()).toBe(false);
});

const RUN = "00000000-0000-4000-8000-0000000000f0";
const PREVIOUS = "00000000-0000-4000-8000-000000000002";
const NEXT = "00000000-0000-4000-8000-000000000003";
/** The report's run: its fifth report of eight, between the fourth and sixth on macOS. */
const run = (
	fields: {
		[K in keyof JsonConsoleReportRun]?: JsonConsoleReportRun[K] | undefined;
	} = {},
) => ({
	uuid: RUN,
	order: 5,
	total: 8,
	previous: step(PREVIOUS, 4, "2026-09-13T21:15:58Z"),
	next: step(NEXT, 6, "2026-09-13T21:16:03Z"),
	...fields,
});
/** A step through the run to a report on macOS. */
const step = (
	uuid: string,
	order: number,
	start: string,
): JsonConsoleRunReportLink => ({
	uuid,
	order,
	testbed: "macos-latest",
	start_time: Date.parse(start),
});

// Kills a header that keeps the first report's identity after moving to
// another, and a selection carried over from it.
test("moving to the previous report redraws its identity and starts with nothing selected", async () => {
	const { api } = fakeApi((url) => {
		if (!isReport(url)) {
			return { data: bootstrapOf() };
		}
		return url.pathname.endsWith(PREVIOUS)
			? {
					data: reportFixture(undefined, {
						uuid: PREVIOUS,
						testbed: {
							uuid: "macos",
							name: "macos-latest",
							slug: "macos-latest",
						},
						run: run({ order: 4 }),
					} as never),
				}
			: { data: reportFixture(undefined, { run: run() } as never) };
	});
	mount(api, impatient());
	const heading = page.getByRole("heading", { level: 1 });
	await expect.element(heading).toHaveTextContent("main · ubuntu-latest");
	await page.getByRole("checkbox", { name: "Select blake3" }).click();
	await expect.element(page.getByText("1 line selected")).toBeVisible();
	await page.getByRole("link", { name: /^Previous #4/ }).click();
	await expect.element(heading).toHaveTextContent("main · macos-latest");
	await expect.element(page.getByText("0 lines selected")).toBeVisible();
});

// What the rows' controls call the three lines: the parameter that varies, and the measure where it tells two apart.
const LATENCY = "blake3 input_bytes=65536 Latency";
const SMALL = "blake3 input_bytes=1024";
const THROUGHPUT = "blake3 input_bytes=65536 Throughput";

/** A report of three lines: two latencies a threshold checks, and a throughput none does. */
const threeLines = (fields: Partial<JsonConsoleReport> = {}) =>
	reportFixture(
		[
			lineFixture(),
			lineFixture({ variant: 1 }),
			lineFixture({
				measure: 1,
				model: undefined,
				baseline: undefined,
				upper_limit: undefined,
			}),
		],
		fields,
	);

// Kills a page that drops the watching threshold on the way to the row, or links it outside its project.
test("a line only a changepoint model watches links its threshold's page", async () => {
	const report = threeLines();
	const [model] = report.models;
	report.models.push({
		...model,
		uuid: "watcher",
		threshold: "watching",
	} as never);
	const watched = report.lines.find((line) => line.model === undefined);
	Object.assign(watched ?? {}, { changepoint_model: report.models.length - 1 });
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: report } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect
		.element(
			table().getByRole("link", {
				name: `Changepoint model watching ${THROUGHPUT}. Open its threshold.`,
			}),
		)
		.toHaveAttribute("href", "/console/projects/hashbrown/thresholds/watching");
	await expect
		.element(table().getByRole("button", { name: /^No threshold checks / }))
		.not.toBeInTheDocument();
});

/** An API that answers each request for `report` with the batch it names. */
const pagedApi = (report = longReport(100), fail = (_url: URL) => false) =>
	fakeApi((url) => {
		if (!isReport(url)) {
			return { data: bootstrapOf() };
		}
		return fail(url)
			? Promise.reject(new ApiError(503, "server", "down"))
			: { data: batchOf(report, url) };
	});

const bottom = () =>
	window.scrollTo({
		top: document.documentElement.scrollHeight,
		behavior: "instant",
	});
const pageOf = (url: URL) => url.searchParams.get("page");
const frame = () =>
	new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));

// Kills a header redrawn as a new object whenever the URL changes, which moves the first row under it and drops its focus.
test("opening or closing the first line under a header keeps the focus on its control", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: threeLines() } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	const expand = page.getByRole("button", { name: `Expand ${LATENCY}` });
	const collapse = page.getByRole("button", { name: `Collapse ${LATENCY}` });
	await expect.element(expand).toBeVisible();

	(expand.element() as HTMLElement).focus();
	await userEvent.keyboard("{Enter}");
	await expect.element(collapse).toBeVisible();
	await frame();
	expect(document.activeElement).toBe(collapse.element());

	await userEvent.keyboard(" ");
	await expect.element(expand).toBeVisible();
	await frame();
	expect(document.activeElement).toBe(expand.element());

	await expand.click();
	await expect.element(collapse).toBeVisible();
	await frame();
	expect(document.activeElement).toBe(collapse.element());
});

// Kills later batches that follow a view change and ask for its pages before
// its first, and a view returned to that asks again for every batch it once had.
test("a new view after three batches asks only for its first batch, and so does the view returned to", async () => {
	const { api, requests } = pagedApi();
	const client = impatient();
	client.setDefaultOptions({
		queries: { ...client.getDefaultOptions().queries, staleTime: 0 },
	});
	mount(api, client);
	await expect.element(table()).toBeVisible();
	await expect
		.poll(() => {
			bottom();
			return requests.filter(isReport).map(pageOf);
		})
		.toEqual(["1", "2", "3", "4"]);
	window.scrollTo({ top: 0, behavior: "instant" });
	const before = requests.length;

	await page.getByRole("radio", { name: "worst delta first" }).click();
	await expect.element(table()).not.toHaveAttribute("aria-busy");
	await new Promise((resolve) => setTimeout(resolve, 300));
	const asked = () =>
		requests
			.slice(before)
			.filter(isReport)
			.map((url) => [pageOf(url), url.searchParams.get("sort")]);
	expect(asked()).toEqual([["1", "delta"]]);

	await page.getByRole("radio", { name: "alerting first" }).click();
	await expect.element(table()).not.toHaveAttribute("aria-busy");
	await new Promise((resolve) => setTimeout(resolve, 300));
	expect(asked()).toEqual([
		["1", "delta"],
		["1", null],
	]);
});

// Kills a later batch whose failure offers a Retry that asks for nothing.
test("a later batch that did not load offers Retry, which loads it", async () => {
	let down = true;
	const { api, requests } = pagedApi(
		longReport(60),
		(url) => down && pageOf(url) === "2",
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	const failed = table().getByRole("alert");
	await expect
		.poll(async () => {
			bottom();
			return failed.query() !== null;
		})
		.toBe(true);
	await expect.element(failed).toHaveTextContent("These lines did not load");
	down = false;
	await failed.getByRole("button", { name: "Retry" }).click();
	await expect.element(failed).not.toBeInTheDocument();
	expect(
		requests.filter((url) => isReport(url) && pageOf(url) === "2"),
	).toHaveLength(2);
});

// Kills Open N that opens other lines than those chosen, another window, or a window that ends elsewhere.
test("Open N opens exactly the selected lines, over the view's window ending at the report", async () => {
	const report = threeLines({
		window: {
			start_time: Date.parse("2026-09-06T21:18:00Z"),
			end_time: Date.parse("2026-09-13T21:18:00Z"),
			clamped: false,
		},
	});
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: report } : { data: bootstrapOf() },
	);
	mount(api, impatient(), `${PATH}?window=1w`);
	await page.getByRole("checkbox", { name: `Select ${SMALL}` }).click();
	await page.getByRole("checkbox", { name: `Select ${THROUGHPUT}` }).click();
	const open = page.getByRole("link", { name: "Open 2 in Explore" });
	await expect.element(open).toBeVisible();

	const query = decodeQuery(
		new URL(open.element().getAttribute("href") ?? "", location.origin).search,
	);
	const [, small, throughput] = linesOf(report);
	expect([...(query.only ?? [])].sort()).toEqual(
		[small?.key, throughput?.key].sort(),
	);
	expect(query.window).toEqual({
		seconds: 7 * 86_400,
		end: report.window.end_time,
	});
	expect(query.report).toBe(REPORT);
});

// Kills a row whose Explore link opens another line, window, or report than
// Open 1 does for that row alone, and row links that wait for a selection.
test("a row's Open in Explore is Open 1 for that row alone", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: threeLines() } : { data: bootstrapOf() },
	);
	mount(api, impatient(), `${PATH}?window=1w`);
	await expect.element(table()).toBeVisible();
	await userEvent.hover(table().getByRole("columnheader", { name: "Line" }));
	await userEvent.hover(table().getByRole("columnheader", { name: "Limit" }));
	const row = page.getByRole("link", { name: `Open in Explore: ${SMALL}` });
	await expect.element(row).toBeVisible();
	const href = row.element().getAttribute("href");
	expect(href).toMatch(/^\/console\/projects\/hashbrown\/explore\?/);
	await page.getByRole("checkbox", { name: `Select ${SMALL}` }).click();
	await expect
		.element(page.getByRole("link", { name: "Open 1 in Explore" }))
		.toHaveAttribute("href", href as string);
});

// Kills a report that keeps its wide rows on a tablet, where the Explore
// column leaves a line's name little room, and none at 768.
test("at 768 and 900 px a report's rows fold so each line's name has room", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: threeLines() } : { data: bootstrapOf() },
	);
	for (const width of [768, 900]) {
		await page.viewport(width, 800);
		mount(api, impatient());
		await expect.element(table()).toBeVisible();
		for (const name of [LATENCY, SMALL, THROUGHPUT]) {
			const cell = page
				.getByRole("checkbox", { name: `Select ${name}` })
				.element()
				.closest("tr")
				?.querySelector("b")
				?.closest("td");
			expect(cell?.getBoundingClientRect().width).toBeGreaterThanOrEqual(200);
		}
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a Previous or Open N whose name does not start with what it shows,
// wide or narrow, so voice control cannot reach it by its words.
test("Previous and Open N are named first by what they show, at either width", async () => {
	const { api } = fakeApi((url) =>
		isReport(url)
			? {
					data: reportFixture(undefined, { run: run() } as never),
				}
			: { data: bootstrapOf() },
	);
	for (const width of [1280, 390]) {
		await page.viewport(width, 720);
		mount(api, impatient());
		await page.getByRole("checkbox", { name: "Select blake3" }).click();
		const open = page.getByRole("link", { name: "Open 1 in Explore" });
		await expect.element(open).toBeVisible();
		expectNameStartsWithText(open.element());
		expectNameStartsWithText(
			page.getByRole("link", { name: /^Previous / }).element(),
		);
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a read-only note that arrives with the bootstrap on its own line and
// pushes the controls and the rows down, at any width.
test("a viewer's read-only note arrives without moving what is below the title", async () => {
	for (const width of [1280, 768, 390]) {
		await page.viewport(width, 800);
		let answer: (bootstrap: unknown) => void = () => {};
		const held = new Promise((resolve) => {
			answer = resolve;
		});
		const { api } = fakeApi(async (url) =>
			isReport(url) ? { data: threeLines() } : { data: await held },
		);
		mount(api, impatient());
		await expect.element(table()).toBeVisible();
		const top = () => table().element().getBoundingClientRect().top;
		const before = top();
		answer(bootstrapOf({ edit: false }));
		await expect
			.element(page.getByText("Read only", { exact: true }))
			.toBeInTheDocument();
		expect(top()).toBe(before);
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a Clear that keeps the lines chosen.
test("Clear lets go of every selected line", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: threeLines() } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await page.getByRole("checkbox", { name: `Select ${LATENCY}` }).click();
	await page.getByRole("checkbox", { name: `Select ${SMALL}` }).click();
	await expect.element(page.getByText("2 lines selected")).toBeVisible();
	await page.getByRole("button", { name: "Clear", exact: true }).click();
	await expect.element(page.getByText("0 lines selected")).toBeVisible();
	await expect
		.element(page.getByRole("checkbox", { name: `Select ${LATENCY}` }))
		.not.toBeChecked();
});

// Kills a neighbor prefetch that is missing, asks for another view or batch,
// or sizes the batch for the screen as it is at the hover rather than as the page fixed it.
test("hovering Previous starts its first batch in this view at the page's batch size", async () => {
	const { api, requests } = fakeApi((url) => {
		if (!isReport(url)) {
			return { data: bootstrapOf() };
		}
		return url.pathname.endsWith(PREVIOUS)
			? {
					data: reportFixture(undefined, {
						uuid: PREVIOUS,
						run: run({ order: 4 }),
					} as never),
				}
			: { data: reportFixture(undefined, { run: run() } as never) };
	});
	mount(api, impatient(), `${PATH}?sort=delta`);
	await expect.element(table()).toBeVisible();
	const [first] = requests.filter(isReport);
	await page.viewport(1280, 400);

	await page.getByRole("link", { name: /^Previous #4/ }).hover();
	const previous = () =>
		requests.filter((url) => url.pathname.endsWith(PREVIOUS));
	await expect.poll(() => previous().length).toBe(1);
	const [prefetched] = previous();
	expect(pageOf(prefetched as URL)).toBe("1");
	expect(prefetched?.searchParams.get("per_page")).toBe(
		first?.searchParams.get("per_page"),
	);
	expect(prefetched?.searchParams.get("sort")).toBe("delta");

	await page.getByRole("link", { name: /^Previous #4/ }).click();
	await expect.element(page.getByText(/^#4 of 8 · /)).toBeVisible();
	expect(previous()).toHaveLength(1);
});

// Kills opening a row that adds a step to the browser's history.
test("opening a row replaces the history entry it was opened in", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: threeLines() } : { data: bootstrapOf() },
	);
	const history = mount(api, impatient());
	await page.getByRole("radio", { name: "Measure" }).click();
	await page.getByRole("button", { name: `Expand ${LATENCY}` }).click();
	await expect
		.element(page.getByRole("button", { name: `Collapse ${LATENCY}` }))
		.toBeVisible();
	history.back();
	expect(history.get()).toBe(PATH);
});

// Kills a subtitle that counts a filter's matches as the report's lines, and a history heading that ignores the window.
test("the subtitle counts the report's lines unless a filter narrows them, and the history names its window", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: threeLines() } : { data: bootstrapOf() },
	);
	mount(api, impatient(), `${PATH}?window=1w`);
	const subtitle = page.getByText(/ · json · /);
	await expect.element(subtitle).toHaveTextContent("3 lines");
	await expect
		.element(page.getByRole("columnheader", { name: "History, 1w" }))
		.toBeVisible();

	dispose?.();
	document.body.replaceChildren();
	mount(api, impatient(), `${PATH}?search=avx2`);
	await expect.element(subtitle).toHaveTextContent("took");
	await expect.element(subtitle).not.toHaveTextContent(/\blines?\b/);
});

// Kills counts of only what one request reads shown as if they counted the whole report.
test("the counts of a report that one request does not read whole have a plus", async () => {
	const report = threeLines({ cut: true });
	report.counts.metrics = 3;
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: report } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect
		.element(page.getByText(/ · json · /))
		.toHaveTextContent(
			"1+ benchmarks, 2+ variants, 2+ measures, 3+ metrics, 3+ lines",
		);
	expect(alertPill(titleRow())?.text).toBe("1+ alerts");
});

// Kills a Bare Metal report whose snippet recommends a shared runner's boundary.
test("the no-threshold sheet takes its boundary from the report's machine", async () => {
	const report = reportFixture(
		[
			lineFixture({}),
			lineFixture({
				variant: 1,
				model: undefined,
				baseline: undefined,
				upper_limit: undefined,
			}),
		],
		{ spec } as never,
	);
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: report } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await page
		.getByRole("button", {
			name: `No threshold checks ${SMALL}. Show the run snippet that declares one.`,
		})
		.click();
	await expect
		.element(
			page
				.getByRole("dialog", { name: "No threshold checks this line" })
				.getByRole("region", { name: "Exactly this line" }),
		)
		.toHaveTextContent("--threshold-upper-boundary 0.05");
});

// Kills a pull request's branch offered a changepoint model, whose own runs are
// too few for one, or a command that leaves its start point out, and a server
// that does not say it runs them offered one it would only store.
test.each([
	["a base branch", true, undefined, "changepoint"],
	["a branch with a start point", true, "main", "percentage"],
	[
		"a server that runs no changepoint models",
		undefined,
		undefined,
		"percentage",
	],
] as const)(
	"the no-threshold sheet of %s, changepoint models %s and start point %s, offers a %s test",
	async (_, changepoint_models, start_point, test) => {
		const fixture = threeLines();
		const report = {
			...fixture,
			changepoint_models,
			branch: { ...fixture.branch, start_point },
		} as JsonConsoleReport;
		const { api } = fakeApi((url) =>
			isReport(url) ? { data: report } : { data: bootstrapOf() },
		);
		mount(api, impatient());
		await page
			.getByRole("button", {
				name: `No threshold checks ${THROUGHPUT}. Show the run snippet that declares one.`,
			})
			.click();
		const sheet = page.getByRole("dialog", {
			name: "No threshold checks this line",
		});
		for (const name of ["Exactly this line", "Every line of the measure"]) {
			const command = sheet.getByRole("region", { name });
			await expect
				.element(command)
				.toHaveTextContent(`--threshold-test ${test}`);
			expect(command.element().textContent.includes("--start-point main")).toBe(
				start_point !== undefined,
			);
		}
	},
);

// Kills a sheet given none of the report's lines, which guards the default side instead of the project's.
test("the no-threshold sheet guards the side the report's other lines guard", async () => {
	const report = reportFixture(
		[
			lineFixture({ model: 1, upper_limit: undefined, lower_limit: 19 }),
			lineFixture({
				variant: 1,
				model: undefined,
				baseline: undefined,
				upper_limit: undefined,
			}),
		],
		{
			models: [
				{ uuid: "u", threshold: "u", test: "t_test", upper_boundary: 0.99 },
				{ uuid: "l", threshold: "l", test: "t_test", lower_boundary: 0.99 },
			],
		} as never,
	);
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: report } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await page
		.getByRole("button", {
			name: `No threshold checks ${SMALL}. Show the run snippet that declares one.`,
		})
		.click();
	const exact = page
		.getByRole("dialog", { name: "No threshold checks this line" })
		.getByRole("region", { name: "Exactly this line" });
	await expect
		.element(exact)
		.toHaveTextContent("--threshold-lower-boundary 0.20");
	await expect.element(exact).not.toHaveTextContent("--threshold-upper");
});

// Kills a bound line of a version 0 project offered a threshold it cannot
// declare, a value line's sheet taught the version 1 flags its project refuses
// or an exact threshold on parameters it has none of, and a sheet that names
// `json` rather than the adapter of the line's report.
test("on a version 0 project only a value line offers the no-threshold sheet, with plain flags", async () => {
	const unchecked = {
		model: undefined,
		baseline: undefined,
		upper_limit: undefined,
	};
	const report = reportFixture(
		[
			lineFixture(unchecked),
			lineFixture({ ...unchecked, metric: "lower_value" }),
			lineFixture({ ...unchecked, metric: "upper_value" }),
		],
		{
			adapter: "rust_criterion",
			variants: [{ uuid: "v", benchmark: 0, parameters: {} }],
			counts: {
				benchmarks: 1,
				variants: 1,
				measures: 1,
				metrics: 3,
				iterations: 1,
				alerts: { total: 0, active: 0 },
			},
		} as never,
	);
	const v0 = bootstrapOf();
	const { api } = fakeApi((url) =>
		isReport(url)
			? { data: report }
			: { data: { ...v0, project: { ...v0.project, bmf_version: 0 } } },
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	await expect
		.poll(() => table().getByText("no threshold", { exact: true }).elements())
		.toHaveLength(3);
	const offers = table().getByRole("button", { name: /^No threshold checks / });
	await expect.poll(() => offers.elements()).toHaveLength(1);
	await offers.click();
	const sheet = page.getByRole("dialog", {
		name: "No threshold checks this line",
	});
	await expect.element(sheet).toHaveTextContent("--adapter rust_criterion");
	await expect.element(sheet).toHaveTextContent("--threshold-measure latency");
	await expect.element(sheet).not.toHaveTextContent("--threshold-metric");
	await expect
		.element(sheet.getByRole("region", { name: "Exactly this line" }))
		.not.toBeInTheDocument();
});

// Kills the version 0 rule applied to a version 1 project, whose lines of any
// metric can have a threshold declared.
test("on a version 1 project a line of any metric offers the no-threshold sheet", async () => {
	const unchecked = {
		model: undefined,
		baseline: undefined,
		upper_limit: undefined,
	};
	const report = reportFixture(
		[
			lineFixture({ ...unchecked, metric: "value" }),
			lineFixture({ ...unchecked, metric: "p99" }),
		],
		{
			counts: {
				benchmarks: 1,
				variants: 2,
				measures: 1,
				metrics: 2,
				iterations: 1,
				alerts: { total: 0, active: 0 },
			},
		} as never,
	);
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: report } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	const offers = table().getByRole("button", { name: /^No threshold checks / });
	await expect.poll(() => offers.elements()).toHaveLength(2);
	await table()
		.getByRole("button", { name: /^No threshold checks .* p99\. / })
		.click();
	await expect
		.element(
			page
				.getByRole("dialog", { name: "No threshold checks this line" })
				.getByRole("region", { name: "Exactly this line" }),
		)
		.toHaveTextContent("--threshold-metric p99");
});

// Kills a host read from anywhere but the project the page is in.
test("the no-threshold sheet names the project's self-hosted API", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: threeLines() } : { data: bootstrapOf() },
	);
	mount(api, impatient(), PATH, "http://localhost:61016");
	await page
		.getByRole("button", {
			name: `No threshold checks ${THROUGHPUT}. Show the run snippet that declares one.`,
		})
		.click();
	await expect
		.element(
			page.getByRole("dialog", { name: "No threshold checks this line" }),
		)
		.toHaveTextContent("--host http://localhost:61016");
});

// Kills a Read only pill that the title and its alerts push along when the
// report answers after the bootstrap, as it does on every move to a report
// within the console, at any width.
test("a viewer's Read only pill keeps its place when the report arrives after the bootstrap", async () => {
	for (const width of [1280, 768, 390]) {
		await page.viewport(width, 800);
		let answer: (report: unknown) => void = () => {};
		const held = new Promise((resolve) => {
			answer = resolve;
		});
		const { api } = fakeApi(async (url) =>
			isReport(url)
				? { data: await held }
				: { data: bootstrapOf({ edit: false }) },
		);
		mount(api, impatient());
		const readOnly = page.getByText("Read only", { exact: true });
		await expect.element(readOnly).toBeVisible();
		const pill = () => {
			const { x, y, width, height } = readOnly
				.element()
				.getBoundingClientRect();
			return { x, y, width, height };
		};
		const before = pill();
		answer(threeLines());
		await expect.element(table()).toBeVisible();
		expect(pill()).toEqual(before);
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a Read only pill that takes its width from a viewer's title, cutting
// a title a member sees whole, and one that moves the title's alerts when the
// bootstrap answers after the report.
test("a viewer's title stays whole beside the Read only pill, and its alerts keep their place when the bootstrap answers last", async () => {
	for (const width of [1280, 768, 390]) {
		await page.viewport(width, 800);
		let answer: (bootstrap: unknown) => void = () => {};
		const held = new Promise((resolve) => {
			answer = resolve;
		});
		const { api } = fakeApi(async (url) =>
			isReport(url) ? { data: threeLines() } : { data: await held },
		);
		mount(api, impatient());
		const title = page.getByRole("heading", { level: 1 });
		await expect.element(title).toHaveTextContent("main · ubuntu-latest");
		const alerts = page.getByText("1 alert", { exact: true }).first();
		const box = () => {
			const { x, y, width, height } = alerts.element().getBoundingClientRect();
			return { x, y, width, height };
		};
		const before = box();
		// A project with no repository or link, whose commit row leaves below the alerts when the bootstrap arrives.
		const viewer = bootstrapOf({ edit: false });
		const { url: _url, ...project } = viewer.project;
		answer({ ...viewer, project });
		await expect
			.element(page.getByText("Read only", { exact: true }))
			.toBeVisible();
		expect(box()).toEqual(before);
		const heading = title.element() as HTMLElement;
		expect(heading.scrollWidth).toBeLessThanOrEqual(heading.clientWidth);
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a reread whose answer has not changed that redraws an open row's plot
// or the rows, which drops the focus.
test("a reread with the same answer redraws nothing and keeps the focus", async () => {
	const { api, requests } = fakeApi((url) =>
		isReport(url) ? { data: threeLines() } : { data: bootstrapOf() },
	);
	const client = impatient();
	mount(api, client);
	await page.getByRole("button", { name: `Expand ${LATENCY}` }).click();
	const plot = page.getByRole("region", { name: `${LATENCY}, full plot` });
	await expect.element(plot).toBeVisible();
	const drawn = plot.element();
	const select = page.getByRole("checkbox", { name: `Select ${SMALL}` });
	(select.element() as HTMLElement).focus();
	const reads = requests.filter(isReport).length;
	await client.refetchQueries();
	await expect
		.poll(() => requests.filter(isReport).length)
		.toBeGreaterThan(reads);
	await new Promise((resolve) => setTimeout(resolve, 100));
	expect(plot.element()).toBe(drawn);
	expect(document.activeElement).toBe(select.element());
});

// Kills an open row's plot built again whenever another row opens.
test("opening a second row keeps the first row's plot", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: threeLines() } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	const plotOf = (name: string) =>
		page.getByRole("region", { name: `${name}, full plot` });
	await page.getByRole("button", { name: `Expand ${LATENCY}` }).click();
	await expect
		.element(plotOf(LATENCY).getByRole("button", { name: /: hide its line$/ }))
		.toBeVisible();
	const canvas = plotOf(LATENCY).element().querySelector("canvas");
	expect(canvas).not.toBeNull();

	await page.getByRole("button", { name: `Expand ${SMALL}` }).click();
	await expect
		.element(plotOf(SMALL).getByRole("button", { name: /: hide its line$/ }))
		.toBeVisible();
	await frame();
	expect(plotOf(LATENCY).element().querySelector("canvas")).toBe(canvas);
});

// Kills a malformed report id sent to the API, which refuses it, instead of shown as not found.
test("a malformed report id is not found at once, without asking the API", async () => {
	const { api, requests } = fakeApi((url) =>
		isReport(url) ? { data: reportFixture() } : { data: bootstrapOf() },
	);
	mount(api, impatient(), `${PROJECTS_PATH}/hashbrown/reports/9c1f2e4`);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Report not found");
	expect(requests.filter(isReport)).toHaveLength(0);
});

const ALERTED = {
	uuid: "alert-uuid",
	limit: "upper",
	status: "active",
} as const;

// The alerted report's one line, as its controls call it.
const ALONE = "blake3";

/** A report of one line that raised `ALERTED`, read as `bootstrap` permits, its changes answered by `change`. */
const alertedReport = (
	bootstrap = bootstrapOf(),
	change: () => Promise<unknown> = async () => ({ changed: 1 }),
) => {
	const sent: { method: string; path: string; body: unknown }[] = [];
	const { api } = fakeApi((url) =>
		isReport(url)
			? {
					data: reportFixture([
						lineFixture({
							alert: ALERTED as never,
							history: { alerts: [{ index: 2, ...ALERTED }] as never },
						}),
					]),
				}
			: { data: bootstrap },
	);
	api.send = async <T,>(method: string, path: string, body?: unknown) => {
		sent.push({ method, path, body });
		return { data: (await change()) as T, headers: new Headers() };
	};
	mount(api, impatient());
	return sent;
};

/** Opens the row's plot and pins its readout on the alert, the last point. */
const pinAlert = async () => {
	await page.getByRole("button", { name: `Expand ${ALONE}` }).click();
	const region = page.getByRole("region", { name: `${ALONE}, full plot` });
	const plot = region.getByRole("group", { name: /^1 line/ });
	await expect.element(plot).toBeVisible();
	(plot.element() as HTMLElement).focus();
	await userEvent.keyboard("{End}");
	const readout = region.getByRole("status");
	await expect
		.element(readout.getByRole("link", { name: `Alert: ${ALONE}` }))
		.toHaveAttribute("href", `${PROJECTS_PATH}/hashbrown/alerts/alert-uuid`);
	return readout;
};

type Scope = ReturnType<typeof page.getByRole>;
const dismissIn = (readout: Scope) =>
	readout.getByRole("button", { name: `Dismiss the alert on ${ALONE}` });
const reactivateIn = (readout: Scope) =>
	readout.getByRole("button", { name: `Reactivate the alert on ${ALONE}` });

// Kills a report row that alerted whose name links nowhere or to another
// alert, a readout on its alert with no link to it or no Dismiss, a Dismiss
// that sends another alert or status, a readout left offering Dismiss, and a
// row plot folded and opened again that forgets the dismissal.
test("a row that alerted links its alert, and its pinned readout dismisses it", async () => {
	const sent = alertedReport();
	await expect
		.element(
			page.getByRole("link", {
				name: "blake3 input_bytes=65536 simd=avx2 threads=1 Latency, open the alert",
			}),
		)
		.toHaveAttribute("href", `${PROJECTS_PATH}/hashbrown/alerts/alert-uuid`);
	const readout = await pinAlert();
	await dismissIn(readout).click();
	await expect.element(reactivateIn(readout)).toBeVisible();
	await expect.poll(() => sent).toHaveLength(1);
	expect(sent[0]).toEqual({
		method: "PATCH",
		path: "/v0/console/projects/hashbrown/alerts",
		body: { status: "dismissed", alerts: ["alert-uuid"] },
	});

	await page.getByRole("button", { name: `Collapse ${ALONE}` }).click();
	await expect.element(readout).not.toBeInTheDocument();
	await expect.element(reactivateIn(await pinAlert())).toBeVisible();
});

// Kills a viewer offered a Dismiss the API refuses.
test("a viewer's pinned readout links the alert and offers no change", async () => {
	alertedReport(bootstrapOf({ edit: false }));
	const readout = await pinAlert();
	expect(
		readout.getByRole("button", { name: /the alert on/ }).elements(),
	).toHaveLength(0);
});

// Kills a refused change from a row's readout that leaves it as if it had changed, or says nothing.
test("a refused Dismiss from a row's readout puts it back, and says so there", async () => {
	alertedReport(bootstrapOf(), () =>
		Promise.reject(new ApiError(500, "server", "{}")),
	);
	const readout = await pinAlert();
	await dismissIn(readout).click();
	await expect.element(readout.getByRole("alert")).toBeVisible();
	await expect.element(dismissIn(readout)).toBeVisible();
});

// Kills a report row's plot that leaves off its line's changepoint, or whose
// readout on it links nowhere or to another page.
test("a row's pinned readout on a changepoint links its page", async () => {
	const { api } = fakeApi((url) =>
		isReport(url)
			? {
					data: reportFixture([
						lineFixture({
							changepoints: [
								{
									uuid: "changepoint-uuid",
									version: 24,
									mean_before: 19.4,
									mean_after: 20.6,
									status: "active",
								},
							] as never,
						}),
					]),
				}
			: { data: bootstrapOf() },
	);
	mount(api, impatient());
	await page.getByRole("button", { name: `Expand ${ALONE}` }).click();
	const region = page.getByRole("region", { name: `${ALONE}, full plot` });
	const plot = region.getByRole("group", { name: /^1 line/ });
	await expect.element(plot).toBeVisible();
	(plot.element() as HTMLElement).focus();
	await userEvent.keyboard("{End}");
	await expect
		.element(
			region
				.getByRole("status")
				.getByRole("link", { name: `Changepoint: ${ALONE}` }),
		)
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/alerts/changepoints/changepoint-uuid`,
		);
});

const crumbs = () => document.querySelector(".crumb-line");
const subLine = () => document.querySelector(".rp-sub")?.textContent ?? "";

// Kills a crumb that leads anywhere but the report's run or names it by
// anything but its branch and head, a sub line that does not lead with the
// report's place in its run, and a hash the sub line repeats beside the crumb's.
test("the crumb leads back to the report's run, and the sub line leads with its place in it", async () => {
	const { api } = fakeApi((url) =>
		isReport(url)
			? { data: reportFixture(undefined, { run: run() } as never) }
			: { data: bootstrapOf() },
	);
	mount(api, impatient());
	const back = page.getByRole("link", { name: "main 9c1f2e4", exact: true });
	await expect
		.element(back)
		.toHaveAttribute("href", `${PROJECTS_PATH}/hashbrown/runs/${RUN}`);
	expect(crumbs()?.textContent).toBe("Runs/main · 9c1f2e4/");
	expect(subLine()).toMatch(
		/^#5 of 8 · Sep 1[34], 2026, \d\d:\d6:00 · json · /,
	);
	expect(subLine()).not.toContain("9c1f2e4");
});

// Kills a report on an archived testbed given a place in its run, and a run
// left out of the runs list still linked, which would open a page not found.
test("a report its run leaves out has no place in it, and one whose run is left out has no run", async () => {
	let answer = reportFixture(undefined, {
		run: run({ order: undefined, total: 7 }),
	} as never);
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: answer } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect
		.element(page.getByRole("link", { name: "main 9c1f2e4", exact: true }))
		.toBeVisible();
	expect(subLine()).toMatch(/^Sep 1[34], 2026/);
	await expect
		.element(page.getByRole("link", { name: /^Previous #4/ }))
		.toBeVisible();
	dispose?.();
	document.body.replaceChildren();

	answer = reportFixture();
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	expect(crumbs()?.textContent).toBe("Runs/");
	expect(subLine()).toContain("9c1f2e4");
	await expect
		.element(page.getByRole("button", { name: "Previous" }))
		.toBeDisabled();
	await expect
		.element(page.getByRole("button", { name: "Next" }))
		.toBeDisabled();
});

// Kills Previous and Next that lead anywhere but the run's reports beside this
// one, drop the view, name the report by anything but its place and testbed,
// or keep the testbed on a phone where it has no room.
test("Previous and Next walk the run's reports by place and testbed, the testbed left out on a phone", async () => {
	const { api } = fakeApi((url) =>
		isReport(url)
			? { data: reportFixture(undefined, { run: run() } as never) }
			: { data: bootstrapOf() },
	);
	mount(api, impatient(), `${PATH}?sort=delta`);
	const previous = page.getByRole("link", { name: /^Previous / });
	await expect
		.element(previous)
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/reports/${PREVIOUS}?sort=delta`,
		);
	await expect
		.element(previous)
		.toHaveTextContent("Previous #4 · macos-latest");
	expect(previous.element().getAttribute("aria-label")).toMatch(
		/^Previous #4 · macos-latest: report 4 of 8$/,
	);
	const next = page.getByRole("link", { name: /^Next / });
	await expect
		.element(next)
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/reports/${NEXT}?sort=delta`,
		);
	await expect.element(next).toHaveTextContent("Next #6 · macos-latest");

	await page.viewport(390, 844);
	await expect.element(previous).toHaveTextContent(/^Previous #4$/);
	expect(previous.element().getAttribute("aria-label")).toMatch(
		/^Previous #4: report 4 of 8, macos-latest$/,
	);
});

// Kills a move back to the run that is not asked for before the click, or is
// asked for at another batch size than the run's page asks.
test("hovering the run's crumb starts its first batch", async () => {
	const { api, requests } = fakeApi((url) =>
		isReport(url)
			? { data: reportFixture(undefined, { run: run() } as never) }
			: { data: bootstrapOf() },
	);
	mount(api, impatient());
	await page.getByRole("link", { name: "main 9c1f2e4", exact: true }).hover();
	const asked = () => requests.filter((url) => url.pathname.endsWith(RUN));
	await expect.poll(() => asked().length).toBe(1);
	expect(asked()[0]?.pathname).toBe(
		`/v0/console/projects/hashbrown/runs/${RUN}`,
	);
	expect(asked()[0]?.searchParams.get("page")).toBe("1");
	expect(asked()[0]?.searchParams.get("per_page")).toBe(
		String(runScreenBatch()),
	);
});

// Kills a phone sub line that drops the report's place in its run or reads its
// start to the minute, and a report alone in its run read as "#1 of 1".
test("a phone sub line leads with the place, to the second, and a report alone in its run has none", async () => {
	await page.viewport(390, 844);
	let answer = reportFixture(undefined, { run: run() } as never);
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: answer } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	expect(subLine()).toMatch(/^#5 of 8 · Sep 1[34], \d\d:\d6:00 · json/);
	dispose?.();
	document.body.replaceChildren();

	answer = reportFixture(undefined, {
		run: run({ order: 1, total: 1, previous: undefined, next: undefined }),
	} as never);
	mount(api, impatient());
	await expect
		.element(page.getByRole("link", { name: "main 9c1f2e4", exact: true }))
		.toBeVisible();
	expect(subLine()).toMatch(/^Sep 1[34], \d\d:\d6:00 · json/);
});

const STARTED = Date.parse("2026-09-13T21:16:00Z");

/** A runner job's report that has no lines yet, its job in `job`'s state. */
const jobReport = (job: Partial<JsonConsoleJob>) =>
	reportFixture([], {
		total: 0,
		groups: [],
		counts: {
			benchmarks: 0,
			variants: 0,
			measures: 0,
			metrics: 0,
			iterations: 0,
			alerts: { total: 0, active: 0 },
		},
		job: { status: "queued", created: STARTED, ...job } as JsonConsoleJob,
	});

// Kills a running report's page without its status in the heading, a "No
// lines" card while its job still runs, a sub line that counts nothing or
// times a job not yet done, a failed report read as running or timed from its
// submission, and a "No lines" card on a failed or canceled report, whose
// heading already says why it has none.
test("a runner job's report says how its job stands in its heading", async () => {
	vi.useFakeTimers({ toFake: ["Date"] });
	vi.setSystemTime(STARTED + 48_000);
	let report = jobReport({
		status: "running" as JsonConsoleJob["status"],
		started: STARTED,
	});
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: report } : { data: bootstrapOf() },
	);
	const heading = () => document.querySelector(".rp-titlerow");
	const none = page.getByRole("heading", { name: "No lines", exact: true });
	mount(api, impatient());
	await expect.element(page.getByText("Running 48s")).toBeVisible();
	expect(heading()?.textContent).toContain("Running 48s");
	expect(none.elements()).toHaveLength(0);
	expect(subLine()).not.toMatch(/benchmark|took/);

	for (const [ended, shown] of [
		[
			{
				status: "failed",
				started: STARTED + 10_000,
				completed: STARTED + 52_000,
			},
			"Failed 42s",
		],
		[{ status: "canceled", completed: STARTED + 30_000 }, "Canceled"],
	] as const) {
		dispose?.();
		document.body.replaceChildren();
		report = jobReport(ended as Partial<JsonConsoleJob>);
		mount(api, impatient());
		await expect.element(page.getByText(shown, { exact: true })).toBeVisible();
		expect(heading()?.textContent).toContain(shown);
		expect(none.elements()).toHaveLength(0);
	}
});

// Kills a report page whose running time stands still as its job's answers come in.
test("a running report's time moves on with each answer", async () => {
	vi.useFakeTimers({ toFake: ["Date"] });
	vi.setSystemTime(STARTED + 48_000);
	const { api } = fakeApi((url) =>
		isReport(url)
			? {
					data: jobReport({
						status: "running" as JsonConsoleJob["status"],
						started: STARTED,
					}),
				}
			: { data: bootstrapOf() },
	);
	const client = impatient();
	mount(api, client);
	await expect.element(page.getByText("Running 48s")).toBeVisible();
	vi.setSystemTime(STARTED + 3 * 60_000);
	await client.refetchQueries();
	await expect.element(page.getByText("Running 3m")).toBeVisible();
});

const spec = {
	name: "Standard x86",
	slug: "standard-x86",
	os: "linux",
	architecture: "x86_64",
	cpu: 8,
	memory: 16 * 1024 ** 3,
	disk: 100 * 1024 ** 3,
} as JsonConsoleSpec;

// Kills a runner report without its spec in the sub line, or with what it ran
// on only in a tooltip, which a phone never shows.
test("a runner report's sub line names its spec and what it ran on, a reveal where it is cut", async () => {
	const long = { ...spec, name: `Standard ${"x".repeat(56)}` };
	for (const [width, shown, cut] of [
		[1280, spec, false],
		[390, long, true],
	] as const) {
		await page.viewport(width, 844);
		const { api } = fakeApi((url) =>
			isReport(url)
				? { data: reportFixture(undefined, { spec: shown }) }
				: { data: bootstrapOf() },
		);
		mount(api, impatient());
		const text = `${shown.name} (linux, x86_64, 8, 16 GiB)`;
		await expect
			.element(page.getByText(text, { exact: true }))
			.toBeInTheDocument();
		const reveal = page.getByRole("button", { name: text });
		if (cut) {
			await reveal.click();
			await expect.element(reveal).toHaveAttribute("aria-expanded", "true");
		} else {
			expect(reveal.elements()).toHaveLength(0);
		}
		expect(page.getByRole("tooltip").elements()).toHaveLength(0);
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a phone head that grows when the report arrives, and a sub line that
// cuts a part rather than wrapping it whole or scrolls the page sideways.
test("on a phone the sub line wraps its parts whole in the two lines held for them", async () => {
	for (const width of [320, 390]) {
		await page.viewport(width, 844);
		const answer = Promise.withResolvers<JsonConsoleReport>();
		const { api } = fakeApi((url) =>
			isReport(url)
				? answer.promise.then((data) => ({ data }))
				: { data: bootstrapOf() },
		);
		mount(api, impatient());
		const sub = () => document.querySelector<HTMLElement>(".rp-sub");
		await expect
			.poll(() => sub()?.querySelector(".ui-skeleton"))
			.not.toBeNull();
		const held = sub()?.getBoundingClientRect().height;
		answer.resolve(
			reportFixture(undefined, {
				spec,
				run: { ...run(), order: 3, total: 8 },
			} as never),
		);
		await expect.poll(() => sub()?.querySelector(".ui-skeleton")).toBeNull();
		expect(sub()?.getBoundingClientRect().height).toBe(held);
		for (const part of sub()?.querySelectorAll<HTMLElement>("[data-fixed]") ??
			[]) {
			expect(part.scrollWidth, part.textContent ?? "").toBeLessThanOrEqual(
				part.clientWidth,
			);
		}
		expect(document.documentElement.scrollWidth).toBe(width);
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a hash Copy that copies the short hash or nothing, keeps its icon
// after a press or shows its check for any time but 2 seconds, changes its
// width on a press, sits apart from the hash, or never says it copied.
test("Copy right after a report's hash copies the whole hash and shows a check for 2 seconds", async () => {
	const writes = vi
		.spyOn(navigator.clipboard, "writeText")
		.mockResolvedValue(undefined);
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: reportFixture() } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	const copy = page.getByRole("button", { name: "Copy hash" });
	await expect.element(copy).toBeVisible();
	const button = copy.element();
	const icon = () => button.querySelector("svg")?.getAttribute("data-icon");
	expect(icon()).toBe("copy");
	expect(button.textContent).toBe("");
	const hash = button.closest(".rn-copy")?.previousSibling;
	const range = document.createRange();
	range.selectNodeContents(hash ?? button);
	expect(hash?.textContent).toBe("9c1f2e4");
	expect(
		Math.abs(
			button.getBoundingClientRect().left - range.getBoundingClientRect().right,
		),
	).toBeLessThanOrEqual(0.5);
	expectTakesItsBox(button);
	const width = button.getBoundingClientRect().width;
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
	try {
		await copy.click();
		expect(writes).toHaveBeenCalledWith(`9c1f2e4${"0".repeat(33)}`);
		await expect
			.element(page.getByRole("button", { name: "Copied hash" }))
			.toBeVisible();
		expect(icon()).toBe("check");
		expect(button.getBoundingClientRect().width).toBe(width);
		await expect
			.element(page.getByRole("status").filter({ hasText: "Copied the hash" }))
			.toBeInTheDocument();
		vi.advanceTimersByTime(1_999);
		expect(icon()).toBe("check");
		vi.advanceTimersByTime(1);
		expect(icon()).toBe("copy");
		expect(button.getAttribute("aria-label")).toBe("Copy hash");
	} finally {
		vi.useRealTimers();
	}
});

// Kills a title that gives its testbed less than a long branch's share of the
// line, cuts it where it fits, or lets either push the page sideways, and a
// crumb that breaks its own words beside the run's long link.
test("a long branch shares the title with its testbed, whole where it fits", async () => {
	for (const width of [320, 1280]) {
		await page.viewport(width, 844);
		const { api } = fakeApi((url) =>
			isReport(url)
				? {
						data: reportFixture(undefined, {
							branch: {
								uuid: "branch",
								name: STRESS.branch,
								slug: "b",
								head: "head",
							},
							run: run(),
						} as never),
					}
				: { data: bootstrapOf() },
		);
		mount(api, impatient());
		const heading = page.getByRole("heading", { level: 1 });
		await expect.element(heading).toHaveTextContent(STRESS.branch);
		const [branch, testbed] = heading
			.element()
			.querySelectorAll<HTMLElement>(".ui-trunc");
		expect(branch?.dataset.tail).toBe("very-long-leaf");
		if (width > 320 || testbed?.dataset.cut === undefined) {
			expect(testbed?.dataset.cut).toBeUndefined();
		} else {
			expect(testbed?.getBoundingClientRect().width).toBeGreaterThanOrEqual(
				(branch?.getBoundingClientRect().width ?? Number.NaN) - 0.5,
			);
		}
		expect(document.documentElement.scrollWidth).toBe(width);
		// The crumb's words stay whole on one line beside the run's long link.
		const runs = page
			.getByRole("link", { name: "Runs", exact: true })
			.element();
		const words = document.createRange();
		words.selectNodeContents(runs);
		expect(words.getClientRects()).toHaveLength(1);
		dispose?.();
		document.body.replaceChildren();
	}
});

const HASH = `9c1f2e4${"0".repeat(33)}`;
const COMMITS = "https://github.com/pompeii-llc/rosti/commit";
const CONNECTIONS = "/console/projects/hashbrown/connections";

/** Mounts `report` for a project at `url`, unlinked, so Link GitHub says when the bootstrap is in. */
const showLinked = async (report: JsonConsoleReport, url: string) => {
	const { api } = fakeApi((path) =>
		isReport(path)
			? { data: report }
			: {
					data: linkedBootstrap({ url, link: GitHubLinkStatus.Unlinked }),
				},
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	await expect
		.element(page.getByRole("link", { name: "Link GitHub" }))
		.toBeVisible();
};

// Kills a row that drops the title or links it anywhere but the commit, an
// ask in place of the title, a call to action for a reader who cannot act or
// from a server that cannot link GitHub, a muted ask that links or keeps the
// logo's color, no ask of an admin on a server without the GitHub App, and a
// commit that opens in the same tab or an ask that opens another, with or
// without a run.
test.each(commitRowCases(HASH))(
	"the report's commit row shows %s",
	async (_, fields, commitTitle, shown) => {
		for (const report of [
			reportFixture(undefined, { run: run(), title: commitTitle } as never),
			reportFixture(undefined, { title: commitTitle } as never),
		]) {
			const { api } = fakeApi((url) =>
				isReport(url) ? { data: report } : { data: commitBootstrap(fields) },
			);
			mount(api, impatient());
			await expect.element(table()).toBeVisible();
			await expect
				.poll(() => document.querySelector(".rp-head .ui-skeleton"))
				.toBeNull();
			expect(shownCommit(document.querySelector(".rp-head"))).toEqual(
				expectedCommit(shown),
			);
			expect(commitTabs(document.querySelector(".rp-head"))).toEqual(
				expectedTabs(shown),
			);
			dispose?.();
			document.body.replaceChildren();
		}
	},
);

// Kills a commit row with no place while the report loads, a report with no
// hash, which the API gives as null, whose row goes, either of which moves
// the facts and everything under them as the report arrives, a null hash
// read as a commit, a row shown before the bootstrap, No commit as a link or
// in the logo's color, and a row taller than its line, with or without a run.
test("a report with no hash shows No commit, held in place until the report and the bootstrap arrive", async () => {
	for (const width of [1280, 390]) {
		for (const withRun of [true, false]) {
			await page.viewport(width, 844);
			const answer = Promise.withResolvers<JsonConsoleReport>();
			const bootstrap = Promise.withResolvers<JsonConsoleProject>();
			const { api } = fakeApi(async (url) =>
				isReport(url)
					? { data: await answer.promise }
					: { data: await bootstrap.promise },
			);
			mount(api, impatient());
			const commit = () => document.querySelector(".rp-commit");
			const facts = () =>
				document.querySelector(".rp-sub")?.getBoundingClientRect().top;
			await expect.poll(commit).not.toBeNull();
			const held = facts();
			answer.resolve(
				reportFixture(undefined, {
					version: { number: 24, hash: null },
					...(withRun ? { run: run() } : {}),
				} as never),
			);
			await expect.element(table()).toBeVisible();
			expect(commit()?.querySelector(".ui-skeleton")).not.toBeNull();
			expect(facts()).toBe(held);
			bootstrap.resolve(commitBootstrap({ link: GitHubLinkStatus.Unlinked }));
			await expect.element(page.getByText("No commit")).toBeVisible();
			expect(facts()).toBe(held);
			expect(shownCommit(commit())).toEqual({
				logo: "github",
				muted: true,
				parts: [["No commit"]],
			});
			expect(
				Math.abs(commitReach(commit())?.overLine ?? Number.POSITIVE_INFINITY),
			).toBeLessThanOrEqual(0.5);
			dispose?.();
			document.body.replaceChildren();
		}
	}
});

// Kills a null hash read as a hash in the facts of a report with no run, a
// part with no text and a Copy of nothing.
test("the facts of a report with no run and no hash have no hash and no Copy", async () => {
	const { api } = fakeApi((url) =>
		isReport(url)
			? {
					data: reportFixture(undefined, {
						version: { number: 24, hash: null },
					} as never),
				}
			: { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	const sub = document.querySelector(".rp-sub");
	expect(sub?.querySelector(".rn-copy")).toBeNull();
	for (const part of sub?.querySelectorAll("[data-fixed]") ?? []) {
		expect(part.textContent?.trim()).not.toBe("");
	}
});

/** A report with `total` alerts, its title `COMMIT_TITLE`, in a run. */
const alerting = (total: number) => {
	const fixture = reportFixture(undefined, {
		run: run(),
		title: COMMIT_TITLE,
	} as never);
	return {
		...fixture,
		counts: { ...fixture.counts, alerts: { total, active: total } },
	};
};
const titleRow = () => document.querySelector(".rp-titlerow");

const commitRow = () => document.querySelector(".rp-commit");

// Kills a phone's commit row taller than its line in any state, which moves
// the facts as the bootstrap arrives or holds a band of empty space, a link
// whose words sit off the logo's line, and a link smaller than a finger or
// whose target reaches down into the facts.
test.each([
	...commitRowCases(HASH).map(
		([name, fields, commitTitle]) => [name, fields, commitTitle] as const,
	),
	[
		"a long title, then Reconnect GitHub",
		{
			repository: "pompeii-llc/rosti",
			link: GitHubLinkStatus.Disconnected,
		},
		LONG_COMMIT_TITLE,
	] as const,
])(
	"on a phone the report's commit row is one line, its links a finger's target above it, with %s",
	async (_, fields, commitTitle) => {
		await page.viewport(390, 844);
		const bootstrap = Promise.withResolvers<JsonConsoleProject>();
		const { api } = fakeApi(async (url) =>
			isReport(url)
				? {
						data: reportFixture(undefined, {
							run: run(),
							title: commitTitle,
						} as never),
					}
				: { data: await bootstrap.promise },
		);
		mount(api, impatient());
		await expect.element(table()).toBeVisible();
		expect(commitRow()?.querySelector(".ui-skeleton")).not.toBeNull();
		expect(
			Math.abs(commitReach(commitRow())?.overLine ?? Number.POSITIVE_INFINITY),
		).toBeLessThanOrEqual(0.5);
		const facts = () =>
			document.querySelector(".rp-sub")?.getBoundingClientRect().top;
		const held = facts();
		bootstrap.resolve(commitBootstrap(fields));
		await expect
			.poll(() => commitRow()?.querySelector(".cm-row"))
			.not.toBeNull();
		expect(facts()).toBe(held);
		const reach = commitReach(commitRow());
		expect(
			Math.abs(reach?.overLine ?? Number.POSITIVE_INFINITY),
		).toBeLessThanOrEqual(0.5);
		for (const link of reach?.links ?? []) {
			expect(link.offLogo, link.text ?? "").toBeLessThanOrEqual(0.5);
			expect(link.height, link.text ?? "").toBeGreaterThanOrEqual(44);
			expect(link.below, link.text ?? "").toBeLessThanOrEqual(0.5);
		}
	},
);

// Kills a phone's commit link whose words lose presses to the Copy after the
// hash in the facts, which reaches up into the commit row, and a commit
// link's target that takes presses from that Copy, the warnings count, or a
// cut part's reveal.
test("on a phone a press on the commit link's words or on each control in the facts lands on it", async () => {
	await page.viewport(390, 844);
	// With no run, the facts hold the hash and its Copy; in a run, a cut spec's reveal.
	for (const fields of [
		{ warnings: WARNINGS },
		{
			run: run(),
			spec: { ...spec, name: `Standard ${"x".repeat(56)}` },
			warnings: WARNINGS,
		},
	]) {
		const { api } = fakeApi((url) =>
			isReport(url)
				? {
						data: reportFixture(undefined, {
							title: COMMIT_TITLE,
							...fields,
						} as never),
					}
				: {
						data: commitBootstrap({
							repository: "pompeii-llc/rosti",
							link: GitHubLinkStatus.Connected,
						}),
					},
		);
		mount(api, impatient());
		const titled = page.getByRole("link", { name: COMMIT_TITLE });
		await expect.element(titled).toBeVisible();
		const link = titled.element();
		const words = wordsBox(link);
		expectPressesLandOn(words, link, COMMIT_TITLE);
		const sub = document.querySelector(".rp-sub");
		const warnings = page.getByRole("link", { name: "4 warnings" }).element();
		expectPressesLandOn(wordsBox(warnings), warnings, "4 warnings");
		const copy = sub?.querySelector(".rn-copy .ui-button");
		if ("run" in fields) {
			expect(copy).toBeNull();
			const cut = () => sub?.querySelector("button.ui-trunc");
			await expect.poll(cut).toBeTruthy();
			const reveal = cut();
			expectPressesLandOn(
				reveal ? wordsBox(reveal) : new DOMRect(),
				reveal,
				"the spec's reveal",
			);
		} else {
			const box = copy?.getBoundingClientRect();
			// The Copy reaches up under the title's words, where a press could land on either.
			expect(box?.top).toBeLessThan(words.bottom);
			expect(box?.left).toBeLessThan(words.right);
			expectPressesLandOn(
				copy?.querySelector("svg")?.getBoundingClientRect() ?? new DOMRect(),
				copy,
				"Copy hash",
			);
		}
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a phone's facts that fit on one line drawn in the middle of the two
// lines held for them, which leaves a gap above them under the commit row.
test("on a phone the report's facts that fit on one line start at the top of their two", async () => {
	await page.viewport(390, 844);
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: alerting(0) } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	const sub = document.querySelector(".rp-sub");
	const tops = [...(sub?.children ?? [])].map(
		(part) => part.getBoundingClientRect().top,
	);
	expect(new Set(tops).size).toBe(1);
	expect(
		Math.abs((tops[0] ?? 0) - (sub?.getBoundingClientRect().top ?? 0)),
	).toBeLessThanOrEqual(0.5);
});

// Kills a report with no alerts that draws no alert pill, which leaves its
// phone's pills line an empty band above the commit row, a pills line
// taller than its pill, and a pills line held apart from the title's by more
// or less than 6 px.
test("on a phone a report with no alerts fills its pills line with 0 alerts, no empty band above its commit row", async () => {
	await page.viewport(390, 844);
	const { api } = fakeApi((url) =>
		isReport(url)
			? { data: alerting(0) }
			: {
					data: commitBootstrap({
						repository: "pompeii-llc/rosti",
						link: GitHubLinkStatus.Connected,
					}),
				},
	);
	mount(api, impatient());
	await expect
		.element(page.getByRole("link", { name: COMMIT_TITLE }))
		.toBeVisible();
	expect(alertPill(titleRow())?.text).toBe("0 alerts");
	const band = pillsBand(titleRow());
	expect(band?.offCenter).toBeLessThanOrEqual(0.5);
	expect(
		Math.abs((band?.gap ?? Number.POSITIVE_INFINITY) - 6),
	).toBeLessThanOrEqual(0.5);
	expect(
		Math.abs(band?.overPill ?? Number.POSITIVE_INFINITY),
	).toBeLessThanOrEqual(0.5);
	expect(Math.abs(band?.below ?? Number.POSITIVE_INFINITY)).toBeLessThanOrEqual(
		0.5,
	);
});

// Kills a report with no alerts that shows no alert pill, or shows it red or
// with its dot, at any width, and a report with alerts whose pill is muted.
test("a report with no alerts shows a muted 0 alerts, and a report with alerts a red pill with its dot", async () => {
	for (const width of [1280, 390]) {
		await page.viewport(width, 844);
		for (const total of [0, 1, 3]) {
			const { api } = fakeApi((url) =>
				isReport(url) ? { data: alerting(total) } : { data: bootstrapOf() },
			);
			mount(api, impatient());
			await expect.poll(() => alertPill(titleRow())).toBeDefined();
			expect(alertPill(titleRow())).toEqual(expectedAlertPill(total));
			dispose?.();
			document.body.replaceChildren();
		}
	}
});

// Kills a phone's pills line that is not held while the report loads, which
// moves the head down as its 0 alerts arrives.
test("the head does not move as a report with no alerts arrives", async () => {
	for (const width of [1280, 390]) {
		await page.viewport(width, 844);
		const answer = Promise.withResolvers<unknown>();
		const { api } = fakeApi(async (url) =>
			isReport(url)
				? { data: await answer.promise }
				: {
						data: commitBootstrap({
							repository: "pompeii-llc/rosti",
							link: GitHubLinkStatus.Connected,
						}),
					},
		);
		mount(api, impatient());
		const commit = () => document.querySelector(".rp-commit");
		await expect.poll(() => commit()).not.toBeNull();
		const commitTop = () => commit()?.getBoundingClientRect().top;
		const held = commitTop();
		expect(alertPill(titleRow())).toBeUndefined();
		const stop = watchShift();
		answer.resolve(alerting(0));
		await expect
			.element(page.getByRole("link", { name: COMMIT_TITLE }))
			.toBeVisible();
		expect(alertPill(titleRow())?.text).toBe("0 alerts");
		expect(await stop()).toBe(0);
		expect(commitTop()).toBe(held);
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a row anywhere but between the title row and the facts, a placeholder
// of another height, which moves the facts when the bootstrap arrives, and a
// GitHub icon left in the title row, the crumb, or the facts.
test("the report's commit row sits between the title and the facts, held in place until the bootstrap arrives", async () => {
	for (const width of [1280, 390]) {
		await page.viewport(width, 844);
		const bootstrap = Promise.withResolvers<JsonConsoleProject>();
		const { api } = fakeApi(async (url) =>
			isReport(url)
				? {
						data: reportFixture(undefined, {
							run: run(),
							title: COMMIT_TITLE,
						} as never),
					}
				: { data: await bootstrap.promise },
		);
		mount(api, impatient());
		await expect.element(table()).toBeVisible();
		const commit = () => document.querySelector(".rp-commit");
		expect(commit()?.querySelector(".ui-skeleton")).not.toBeNull();
		const facts = () =>
			document.querySelector(".rp-sub")?.getBoundingClientRect().top;
		const held = facts();
		bootstrap.resolve(
			commitBootstrap({
				repository: "pompeii-llc/rosti",
				link: GitHubLinkStatus.Connected,
			}),
		);
		await expect
			.element(page.getByRole("link", { name: COMMIT_TITLE }))
			.toHaveAttribute("href", `${COMMITS}/${HASH}`);
		expect(facts()).toBe(held);
		const row = commit()?.getBoundingClientRect();
		expect(row?.top).toBeGreaterThanOrEqual(
			document.querySelector(".rp-titlerow")?.getBoundingClientRect().bottom ??
				Number.POSITIVE_INFINITY,
		);
		expect(row?.bottom).toBeLessThanOrEqual(
			facts() ?? Number.NEGATIVE_INFINITY,
		);
		for (const within of [".rp-titlerow", ".rp-crumb", ".rp-sub"]) {
			expect(
				document.querySelector(`${within} [data-icon="github"]`),
			).toBeNull();
		}
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a phone title row where a title is pushed out of view, a part past
// the screen's edge, and an alert pill that stays on the title's line, a long
// one or a short one.
test("on a phone the title keeps its line, and the pills wrap under it", async () => {
	for (const [width, branch] of [
		[320, STRESS.branch],
		[390, STRESS.branch],
		[390, "main"],
	] as const) {
		await page.viewport(width, 844);
		const report = reportFixture(undefined, { run: run() } as never);
		await showLinked(
			{ ...report, branch: { ...report.branch, name: branch } },
			"https://github.com/pompeii-llc/rosti",
		);
		const row = document.querySelector(".rp-titlerow");
		expectTitleRow(
			[
				row?.querySelector("h1 .ui-trunc"),
				row?.querySelectorAll("h1 .ui-trunc")[1],
			],
			[row?.querySelector(".rp-alerts")],
		);
		expect(document.documentElement.scrollWidth).toBe(width);
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a title row whose status pill gives way to a long branch, which
// squeezes it into a column of its words.
test("a running report's status pill keeps its one line beside a long branch", async () => {
	await page.viewport(1280, 844);
	const report = reportFixture(undefined, {
		run: run(),
		job: {
			status: "running",
			created: STARTED,
			started: STARTED,
		} as JsonConsoleJob,
	} as never);
	await showLinked(
		{ ...report, branch: { ...report.branch, name: STRESS.branch } },
		"https://github.com/pompeii-llc/rosti",
	);
	const pill = document.querySelector<HTMLElement>(".rp-titlerow .rn-st");
	expect(pill?.getBoundingClientRect().height).toBeLessThanOrEqual(24.5);
	expect(pill?.scrollWidth).toBeLessThanOrEqual(pill?.clientWidth ?? 0);
});

// Kills a report page that asks a reader who may not manage the project, or
// asks a Maintainer nothing, and a row plot whose pinned readout neither opens
// its commit nor asks.
test("a Maintainer's report and its row plots' pinned readouts ask to reconnect GitHub", async () => {
	const show = (bootstrap: JsonConsoleProject) => {
		const { api } = fakeApi((url) =>
			isReport(url) ? { data: threeLines() } : { data: bootstrap },
		);
		mount(api, impatient());
	};
	show(
		linkedBootstrap({
			url: "https://github.com/pompeii-llc/rosti",
			link: GitHubLinkStatus.Disconnected,
		}),
	);
	const head = () => document.querySelector(".rp-head");
	await expect
		.poll(() => shownCommit(head()))
		.toEqual(
			expectedCommit({
				parts: [
					["View commit", `${COMMITS}/${HASH}`],
					["Reconnect GitHub", CONNECTIONS],
				],
			}),
		);

	await page.getByRole("button", { name: `Expand ${LATENCY}` }).click();
	const region = page.getByRole("region", { name: `${LATENCY}, full plot` });
	const plot = region.getByRole("group", { name: /^1 line/ });
	await expect.element(plot).toBeVisible();
	(plot.element() as HTMLElement).focus();
	await userEvent.keyboard("{End}");
	const readout = region.getByRole("status");
	await expect
		.element(readout.getByRole("link", { name: "View commit" }))
		.toHaveAttribute("href", `${COMMITS}/9c1f2e4`);
	await expect
		.element(readout.getByRole("link", { name: "Reconnect GitHub" }))
		.toHaveAttribute("href", CONNECTIONS);
	dispose?.();
	document.body.replaceChildren();

	show(
		linkedBootstrap({
			url: "https://github.com/pompeii-llc/rosti",
			link: GitHubLinkStatus.Disconnected,
			manage: false,
		}),
	);
	await expect
		.poll(() => shownCommit(head()))
		.toEqual(
			expectedCommit({ parts: [["View commit", `${COMMITS}/${HASH}`]] }),
		);
});

// Kills a phone head that runs past the screen and scrolls the page sideways
// when a running status and an alert pill share the pills' line and Reconnect
// GitHub ends the commit row, with a few alerts or many and a short running
// time or a long one.
test("on a phone the report's pills wrap rather than push the page sideways", async () => {
	const HOUR = 60 * 60 * 1_000;
	for (const width of [320, 360]) {
		for (const [alerts, ran] of [
			[2, 3 * 60 * 1_000],
			[120, 23 * HOUR],
		] as const) {
			await page.viewport(width, 844);
			const since = Date.now() - ran;
			const report = reportFixture(undefined, {
				run: run(),
				job: {
					status: "running",
					created: since,
					started: since,
				} as JsonConsoleJob,
			} as never);
			const { api } = fakeApi((url) =>
				isReport(url)
					? {
							data: {
								...report,
								counts: {
									...report.counts,
									alerts: { total: alerts, active: alerts },
								},
							},
						}
					: {
							data: linkedBootstrap({
								url: "https://github.com/pompeii-llc/rosti",
								link: GitHubLinkStatus.Disconnected,
							}),
						},
			);
			mount(api, impatient());
			await expect
				.element(page.getByRole("link", { name: "Reconnect GitHub" }))
				.toBeVisible();
			const row = document.querySelector(".rp-titlerow");
			expect(row?.querySelector(".rn-st")).not.toBeNull();
			expect(document.documentElement.scrollWidth).toBe(window.innerWidth);
			for (const pill of row?.querySelectorAll(".rp-titlepills > *") ?? []) {
				const box = pill.getBoundingClientRect();
				expect(box.left).toBeGreaterThanOrEqual(0);
				expect(box.right).toBeLessThanOrEqual(window.innerWidth);
			}
			dispose?.();
			document.body.replaceChildren();
		}
	}
});

const WARNINGS = [
	{
		resource: ReportWarningResource.Benchmark,
		action: ReportWarningAction.Skip,
		count: 3,
	},
	{
		resource: ReportWarningResource.Threshold,
		action: ReportWarningAction.Skip,
		count: 1,
	},
];
/** A report long enough that its warnings sit below the screen. */
const warned = () => ({ ...longReport(100), warnings: WARNINGS });
const warningsTable = () =>
	page.getByRole("table", { name: "Warnings in this report" });
const warningsInView = () => {
	const { top } = warningsTable().element().getBoundingClientRect();
	return top >= 0 && top < window.innerHeight;
};

// Kills a count of rows rather than of what the warnings count, a count that
// leads anywhere but the report's own table, a table above the lines, labels
// other than the drawn ones, and a link that scrolls nowhere, the second time
// it is followed included.
test("a report's warnings count in its sub line jumps to their table below the lines", async () => {
	window.scrollTo({ top: 0, behavior: "instant" });
	const { api } = pagedApi(warned());
	const history = mount(api, impatient(), `${PATH}?window=1w`);
	await expect.element(warningsTable()).toBeInTheDocument();
	expect(subLine()).toMatch(/ · 4 warnings · took /);
	const section = page.getByRole("region", { name: "Warnings" }).element();
	expect(section.querySelector(".dm-section-head")?.textContent).toBe(
		"Warnings4",
	);
	expect(
		table().element().compareDocumentPosition(section) &
			Node.DOCUMENT_POSITION_FOLLOWING,
	).toBeTruthy();
	expect(
		[...warningsTable().element().querySelectorAll("tbody tr")].map((row) =>
			[...row.querySelectorAll("td")].map((cell) => cell.textContent),
		),
	).toEqual([
		["Benchmark", "Skipped", "3"],
		["Threshold", "Skipped", "1"],
	]);
	expect(warningsInView()).toBe(false);

	const link = page.getByRole("link", { name: "4 warnings" });
	await link.click();
	await expect.poll(warningsInView).toBe(true);
	expect(history.get()).toBe(`${PATH}?window=1w#warnings`);
	await new Promise((resolve) => setTimeout(resolve, 300));
	expect(warningsInView()).toBe(true);
	window.scrollTo({ top: 0, behavior: "instant" });
	await expect.poll(warningsInView).toBe(false);
	await link.click();
	await expect.poll(warningsInView).toBe(true);
	window.scrollTo({ top: 0, behavior: "instant" });
});

// Kills later batches that load under a reader on the warnings, which push the
// table off the screen, and lines that never load once the reader leaves them.
test("the lines load their later batches only once the reader leaves the warnings", async () => {
	window.scrollTo({ top: 0, behavior: "instant" });
	const { api, requests } = pagedApi(warned());
	mount(api, impatient(), `${PATH}#warnings`);
	await expect.poll(warningsInView).toBe(true);
	await new Promise((resolve) => setTimeout(resolve, 300));
	expect(warningsInView()).toBe(true);
	expect(requests.filter(isReport).map(pageOf)).toEqual(["1"]);

	window.scrollTo({ top: 0, behavior: "instant" });
	await expect.poll(warningsInView).toBe(false);
	// The scroll back up reaches the page before the next one down.
	await frame();
	await frame();
	await expect
		.poll(() => {
			bottom();
			return requests.filter(isReport).map(pageOf);
		})
		.toContain("2");
	window.scrollTo({ top: 0, behavior: "instant" });
});

// Kills a shared link to the warnings that opens at the top of the page,
// since the table arrives after the browser looked for it.
test("arriving at a report's warnings by its link scrolls to their table", async () => {
	window.scrollTo({ top: 0, behavior: "instant" });
	const { api } = pagedApi(warned());
	mount(api, impatient(), `${PATH}#warnings`);
	await expect.element(warningsTable()).toBeInTheDocument();
	await expect.poll(warningsInView).toBe(true);
	await new Promise((resolve) => setTimeout(resolve, 300));
	expect(warningsInView()).toBe(true);
	window.scrollTo({ top: 0, behavior: "instant" });
});

// Kills a link that leaves the warnings at the foot of the screen once there is
// room below them, and one that moves a reader who already uses the page.
test.each([undefined, "wheel", "touchmove", "keydown", "pointerdown"])(
	"the warnings reach the top of the screen once the profile is below them, unless the reader uses the page: %s",
	async (input) => {
		atTop();
		// They end the page until the report has its profile.
		let report: JsonConsoleReport = warned();
		const file = await (await fetch(go)).blob();
		const { api } = fakeApi((url) => {
			if (!isReport(url)) {
				return { data: isFile(url) ? file : bootstrapOf() };
			}
			return { data: batchOf(report, url) };
		});
		const client = impatient();
		mount(api, client, `${PATH}#warnings`);
		await expect.poll(() => window.scrollY).toBeGreaterThan(0);
		await resting();
		const top = () =>
			document.getElementById("warnings")?.getBoundingClientRect().top;
		const landed = top();
		expect(landed).toBeGreaterThan(100);
		if (input) {
			window.dispatchEvent(new Event(input));
		}
		report = { ...profiled(), warnings: WARNINGS };
		await client.invalidateQueries();
		await expect.element(profileSection()).toBeInTheDocument();
		await settled();
		expect(top()).toBeCloseTo((input && landed) || 0, 0);
		atTop();
	},
);

// Kills a count or a table drawn for a report with no warnings.
test("a report with no warnings counts none and draws no table", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: reportFixture() } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	expect(subLine()).toMatch(/ · took /);
	expect(subLine()).not.toContain("warning");
	expect(document.querySelector("[aria-label='Warnings']")).toBeNull();
});

// Kills a phone sub line that leaves the warnings out.
test("a phone sub line ends with the report's warnings", async () => {
	await page.viewport(414, 896);
	const { api } = pagedApi(warned());
	mount(api, impatient());
	await expect.element(warningsTable()).toBeInTheDocument();
	expect(subLine()).toMatch(/ · 4 warnings$/);
});

// Ruling 234: kills a warnings count that is not a whole part, which the
// one-line sub line breaks; a phone holds it in its two lines beside every
// adapter name.
test("the sub line keeps its warnings count whole beside every adapter name", async () => {
	const long = { ...spec, name: `Standard ${"x".repeat(56)}` };
	const { api } = fakeApi((url) => ({
		data: isReport(url)
			? reportFixture(undefined, { spec: long, warnings: WARNINGS })
			: bootstrapOf(),
	}));
	const names = () =>
		Array.from(
			document.querySelectorAll(".rp-sub > *"),
			(part) => part.textContent,
		);
	for (const [width, lines] of [
		[390, 2],
		[375, 2],
		[768, 1],
	] as const) {
		await page.viewport(width, 844);
		const client = impatient();
		mount(api, client);
		await expect
			.element(page.getByRole("link", { name: "4 warnings" }))
			.toBeVisible();
		// One page draws every name in turn, as a new answer for its report would.
		for (const adapter of Object.values(Adapter)) {
			client.setQueriesData<{ report: JsonConsoleReport }>(
				{ queryKey: ["console", "report"] },
				(batch) => batch && { ...batch, report: { ...batch.report, adapter } },
			);
			await expect.poll(names, { interval: 1 }).toContain(adapter);
			const sub = document.querySelector(".rp-sub") as HTMLElement;
			const held = lines * Number.parseFloat(getComputedStyle(sub).lineHeight);
			const line = sub.getBoundingClientRect();
			const count = page
				.getByRole("link", { name: "4 warnings" })
				.element() as HTMLElement;
			const { top, bottom, right } = count.getBoundingClientRect();
			const at = `${adapter} at ${width} px`;
			expect(line.height, at).toBeCloseTo(held, 0);
			expect(top, at).toBeGreaterThanOrEqual(line.top);
			expect(bottom, at).toBeLessThanOrEqual(line.bottom);
			expect(right, at).toBeLessThanOrEqual(width);
			expect(count.getClientRects(), at).toHaveLength(1);
			expect(count.scrollWidth, at).toBeLessThanOrEqual(count.clientWidth);
		}
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a hold on a report with no warnings, whose lines would never load past
// their first batch when its link names the warnings.
test("arriving at the warnings of a report that has none still loads its later batches", async () => {
	window.scrollTo({ top: 0, behavior: "instant" });
	const { api, requests } = pagedApi(longReport(100));
	mount(api, impatient(), `${PATH}#warnings`);
	await expect.element(table()).toBeVisible();
	await expect
		.poll(() => {
			bottom();
			return requests.filter(isReport).map(pageOf);
		})
		.toContain("2");
	window.scrollTo({ top: 0, behavior: "instant" });
});

// Kills a hold carried from one report to the next, whose lines would never
// load past their first batch.
test("moving to another report lets go of the warnings hold", async () => {
	// A page the first report fits on, so nothing scrolls back up to let go of the hold.
	await page.viewport(1280, 1000);
	window.scrollTo({ top: 0, behavior: "instant" });
	const OTHER = "00000000-0000-4000-8000-000000000099";
	const { api, requests } = fakeApi((url) => {
		if (!isReport(url)) {
			return { data: bootstrapOf() };
		}
		return {
			data: url.pathname.includes(OTHER)
				? batchOf(warned(), url)
				: { ...reportFixture(), warnings: WARNINGS },
		};
	});
	const history = mount(api, impatient(), `${PATH}#warnings`);
	await expect.element(warningsTable()).toBeInTheDocument();
	expect(window.scrollY).toBe(0);
	history.set({ value: `${PROJECTS_PATH}/hashbrown/reports/${OTHER}` });
	const other = () =>
		requests.filter((url) => isReport(url) && url.pathname.includes(OTHER));
	await expect.poll(() => other().length).toBeGreaterThan(0);
	await expect
		.poll(() => {
			bottom();
			return other().map(pageOf);
		})
		.toContain("2");
	window.scrollTo({ top: 0, behavior: "instant" });
});

const STORED = "00000000-0000-4000-8000-0000000000a1";
const EVICTED = "00000000-0000-4000-8000-0000000000a2";
const ARTIFACTS: JsonArtifact[] = [
	{
		uuid: STORED,
		iteration: 0,
		path: "out/latency.hlog",
		kind: "hlog",
		size: 2_500,
		digest: `sha256:${"a".repeat(64)}`,
		created: "2026-09-13T21:18:00Z",
	},
	{
		uuid: EVICTED,
		iteration: 0,
		path: "out/trace.json",
		kind: "json",
		size: 12_000_000,
		digest: `sha256:${"b".repeat(64)}`,
		created: "2026-09-13T21:18:00Z",
		evicted: "2026-10-01T00:00:00Z",
	},
];
const artifactsTable = () =>
	page.getByRole("table", { name: "Artifacts in this report" });

// Kills an artifact the page leaves out, its kind or size left out, a download that leads
// anywhere but the artifact's own bytes, and an evicted artifact that keeps a link.
test("a report lists its artifacts, and an evicted one is marked with no download", async () => {
	const { api } = fakeApi((url) =>
		isReport(url)
			? { data: reportFixture([lineFixture()], { artifacts: ARTIFACTS }) }
			: { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect.element(artifactsTable()).toBeVisible();
	const rows = artifactsTable().getByRole("row").all().slice(1);
	expect(rows.map((row) => row.element().textContent)).toEqual([
		"out/latency.hloghlog2.5 KBDownload",
		"out/trace.jsonjson12.0 MBevicted",
	]);
	const links = artifactsTable().getByRole("link").all();
	expect(links).toHaveLength(1);
	expect(links[0]?.element().getAttribute("href")).toBe(
		`/api/v0/projects/hashbrown/reports/${REPORT}/artifacts/${STORED}`,
	);
	await expect
		.element(
			artifactsTable().getByRole("link", { name: "Download out/latency.hlog" }),
		)
		.toBeVisible();
});

// Kills a table drawn for a report with no artifacts.
test("a report with no artifacts has no artifacts table", async () => {
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: reportFixture() } : { data: bootstrapOf() },
	);
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	await expect.element(artifactsTable()).not.toBeInTheDocument();
});

const PROFILE = "00000000-0000-4000-8000-0000000000c1";
const FIRST = "00000000-0000-4000-8000-0000000000c2";
const SECOND = "00000000-0000-4000-8000-0000000000c3";
const pprof = (uuid: string, fields: Partial<JsonArtifact>): JsonArtifact => ({
	uuid,
	iteration: 0,
	path: "out/cpu.pprof",
	kind: "pprof",
	size: 861,
	digest: `sha256:${"c".repeat(64)}`,
	created: "2026-09-13T21:18:00Z",
	...fields,
});
const TAKEN = pprof(PROFILE, {
	iteration: 2,
	path: "profile.pprof",
	profile: true,
});
const FILES = [
	pprof(FIRST, { iteration: 0 }),
	pprof(SECOND, { iteration: 1 }),
	TAKEN,
];
const BASE_PROFILE = {
	artifact: { ...TAKEN, uuid: "00000000-0000-4000-8000-0000000000c4" },
	report: "00000000-0000-4000-8000-000000000098",
	branch: { name: "main", head: { version: { number: 23, hash: "bbbbbbb" } } },
} as unknown as JsonBaseProfile;
/** A report of 2 iterations whose job left a profile in each, and Bencher took one. */
const profiled = (report = longReport(100)): JsonConsoleReport => ({
	...report,
	counts: { ...report.counts, iterations: 2 },
	artifacts: FILES,
	profile: { artifact: TAKEN, base: BASE_PROFILE },
});
const isFile = (url: URL) => url.pathname.includes("/artifacts/");
/** An API that answers with whichever of `reports` a request names, and the first 2 lines of it for any filter. */
const profiledApi = async (...reports: JsonConsoleReport[]) => {
	const [first = profiled()] = reports;
	const file = await (await fetch(go)).blob();
	return fakeApi((url) => {
		if (!isReport(url)) {
			return { data: isFile(url) ? file : bootstrapOf() };
		}
		const report =
			reports.find(({ uuid }) => url.pathname.includes(uuid)) ?? first;
		const lines = report.lines.slice(
			0,
			url.searchParams.has("search") ? 2 : undefined,
		);
		return {
			data: batchOf({ ...report, lines, total: lines.length }, url),
		};
	});
};
/** Another report, by its own UUID. */
const OTHER_REPORT = "00000000-0000-4000-8000-000000000097";
const OTHER_PATH = `${PROJECTS_PATH}/hashbrown/reports/${OTHER_REPORT}`;
const profileSection = () => page.getByRole("region", { name: "Profile" });
const flameGraph = () => page.getByRole("application", { name: "Flame graph" });
const profileInView = () => {
	const { top } = profileSection().element().getBoundingClientRect();
	return top >= 0 && top < window.innerHeight / 2;
};
const WHOLE_RUN = "Profile of the whole run";
const atTop = () => window.scrollTo({ top: 0, behavior: "instant" });
/** Waits until the page has stopped scrolling. */
const resting = async () => {
	let last = Number.NaN;
	await expect
		.poll(
			() => {
				const same = window.scrollY === last;
				last = window.scrollY;
				return same;
			},
			{ interval: 150 },
		)
		.toBe(true);
};
const filterBox = () => page.getByRole("searchbox", { name: /^Filter lines/ });
const settled = () => new Promise((resolve) => setTimeout(resolve, 300));
const zoomIn = async () => {
	(flameGraph().element() as HTMLElement).focus({ preventScroll: true });
	await userEvent.keyboard("{ArrowDown}{ArrowDown}{Enter}");
	await expect
		.element(profileSection().getByRole("button", { name: "Zoom out" }))
		.toBeEnabled();
};
const searchOf = (history: { get: () => string }) =>
	new URL(history.get(), "http://console.test").searchParams;

// Kills a row with no way to the profile, a link that is not named as the
// whole run's or leads anywhere else, and an icon that no words stand for.
test("each row links to the profile of the whole run, in words once it opens", async () => {
	atTop();
	const { api } = await profiledApi(profiled(longReport(3)));
	const history = mount(api, impatient(), `${PATH}?window=1w`);
	const links = () => table().getByRole("link", { name: WHOLE_RUN });
	await expect.poll(() => links().elements()).toHaveLength(3);
	const [icon] = links().elements() as HTMLAnchorElement[];
	expect(icon?.getAttribute("href")).toBe(`${PATH}?window=1w#profile`);
	await page
		.getByRole("button", { name: /^Expand/ })
		.first()
		.click();
	await expect.poll(() => links().elements()).toHaveLength(4);
	const words = links()
		.elements()
		.find((link) => link.closest(".lr-exrow"));
	expect(words?.textContent).toBe(WHOLE_RUN);
	await userEvent.hover(links().first());
	await expect
		.element(page.getByRole("tooltip").filter({ hasText: WHOLE_RUN }).first())
		.toBeVisible();
	await userEvent.click(words as Element);
	expect(history.get()).toMatch(/#profile$/);
	await expect.poll(profileInView).toBe(true);
	atTop();
});

test("on a phone a row's link to the profile is in words, under its open name", async () => {
	await page.viewport(390, 844);
	atTop();
	const { api } = await profiledApi(profiled(longReport(3)));
	mount(api, impatient());
	await expect.element(table()).toBeVisible();
	const links = () => table().getByRole("link", { name: WHOLE_RUN }).elements();
	expect(links()).toEqual([]);
	await page
		.getByRole("button", { name: /^Expand/ })
		.first()
		.click();
	await expect.poll(links).toHaveLength(1);
	// The table lays the open row out by its unseen copy, so that says the words too.
	const [measured, drawn] = [".lr-measure", ".lr-exrow"].map((where) =>
		document.querySelector<HTMLElement>(`${where} .lr-id`),
	);
	expect(measured?.offsetHeight).toBeGreaterThan(44);
	expect(measured?.offsetHeight).toBe(drawn?.offsetHeight);
	expect(document.documentElement.scrollWidth).toBe(390);
});

test("a report with no profile links no row to one, and draws none", async () => {
	const { api } = await profiledApi({
		...longReport(3),
		artifacts: FILES.slice(0, 2),
	});
	mount(api, impatient());
	await expect.element(artifactsTable()).toBeVisible();
	expect(page.getByRole("link", { name: WHOLE_RUN }).elements()).toEqual([]);
	expect(document.getElementById("profile")).toBeNull();
});

// Kills a profile above the lines or with no base named, a link that opens at
// the top of the page or scrolls there smoothly, and later batches that push
// the graph off the screen.
test("arriving at a report's profile by its link scrolls to it, and holds the later lines", async () => {
	atTop();
	const tops: number[] = [];
	const onScroll = () => {
		const section = document.getElementById("profile");
		if (section && window.scrollY > 0) {
			tops.push(section.getBoundingClientRect().top);
		}
	};
	window.addEventListener("scroll", onScroll);
	onTestFinished(() => window.removeEventListener("scroll", onScroll));
	const { api, requests } = await profiledApi();
	mount(api, impatient(), `${PATH}#profile`);
	await expect.element(flameGraph()).toBeInTheDocument();
	await expect.poll(profileInView).toBe(true);
	await expect.poll(() => tops.length).toBeGreaterThan(0);
	// While the browser scrolls there smoothly, it takes back a scroll by the reader.
	expect(Math.max(...tops)).toBeLessThan(5);
	expect(document.activeElement).toBe(document.body);
	await expect
		.element(profileSection().getByRole("link", { name: "main v23 bbbbbbb" }))
		.toBeInTheDocument();
	expect(
		table().element().compareDocumentPosition(profileSection().element()) &
			Node.DOCUMENT_POSITION_FOLLOWING,
	).toBeTruthy();
	await new Promise((resolve) => setTimeout(resolve, 300));
	expect(profileInView()).toBe(true);
	// A scroll back up that keeps it on the screen brings no lines above it.
	window.scrollBy({ top: -100, behavior: "instant" });
	const { top } = profileSection().element().getBoundingClientRect();
	await new Promise((resolve) => setTimeout(resolve, 300));
	expect(
		Math.abs(profileSection().element().getBoundingClientRect().top - top),
	).toBeLessThan(5);
	// Nor does a zoom bring the page back to where the link opened it.
	const at = window.scrollY;
	(flameGraph().element() as HTMLElement).focus({ preventScroll: true });
	await userEvent.keyboard("{ArrowDown}{ArrowDown}{Enter}");
	await expect
		.element(profileSection().getByRole("button", { name: "Zoom out" }))
		.toBeEnabled();
	await new Promise((resolve) => setTimeout(resolve, 100));
	expect(window.scrollY).toBe(at);
	expect(requests.filter(isReport).map(pageOf)).toEqual(["1"]);
	atTop();
});

/** The report scrolled to its end while its second batch of lines is on its way, and what lands that batch. */
const waitingForLines = async () => {
	atTop();
	const report = profiled();
	const file = await (await fetch(go)).blob();
	const late = Promise.withResolvers<void>();
	const { api, requests } = fakeApi(async (url) => {
		if (url.pathname.includes("/artifacts/")) {
			return { data: file };
		}
		if (!isReport(url)) {
			return { data: bootstrapOf() };
		}
		if (pageOf(url) === "2") {
			await late.promise;
		}
		return { data: batchOf(report, url) };
	});
	mount(api, impatient());
	await expect.element(artifactsTable()).toBeInTheDocument();
	await expect
		.poll(() => {
			bottom();
			return requests.filter(isReport).map(pageOf);
		})
		.toEqual(["1", "2"]);
	return async () => {
		const height = document.documentElement.scrollHeight;
		late.resolve();
		await expect
			.poll(() => document.documentElement.scrollHeight)
			.toBeGreaterThan(height + 500);
		await resting();
	};
};

// Kills lines asked for before the reader went to the profile that push it off
// the screen as they land.
test("a batch of lines already on its way keeps the profile on the screen", async () => {
	const land = await waitingForLines();
	await userEvent.click(page.getByRole("link", { name: "View profile.pprof" }));
	await land();
	expect(profileInView()).toBe(true);
	atTop();
});

// Kills a batch that takes the reader back to the top of the profile, or that
// leaves them where they were in a browser that does not follow what it shows.
test.each([
	["up", -100],
	["down", 100],
])(
	"a batch of lines leaves the profile where the reader who scrolled %s has it",
	async (_, by) => {
		// Room to scroll down below the profile's top.
		await page.viewport(1280, 400);
		const style = document.createElement("style");
		style.textContent = "* { overflow-anchor: none; }";
		document.head.append(style);
		onTestFinished(() => style.remove());
		const land = await waitingForLines();
		await userEvent.click(
			page.getByRole("link", { name: "View profile.pprof" }),
		);
		await expect.element(flameGraph()).toBeInTheDocument();
		await resting();
		const top = () => profileSection().element().getBoundingClientRect().top;
		const opened = top();
		window.scrollBy({ top: by, behavior: "instant" });
		expect(top()).toBeCloseTo(opened - by, 0);
		await land();
		expect(top()).toBeCloseTo(opened - by, 0);
		atTop();
	},
);

const twists = (name: RegExp) =>
	page.getByRole("button", { name }).elements() as HTMLElement[];
const topOf = (element: HTMLElement) => element.getBoundingClientRect().top;
/** Scrolls up until the last 2 rows are on the screen, above the section still on it, and gives their controls. */
const lastRows = async () => {
	const last = () =>
		twists(/^(Expand|Collapse) /).slice(-2) as [HTMLElement, HTMLElement];
	window.scrollBy({ top: topOf(last()[0]) - 200, behavior: "instant" });
	await resting();
	return last();
};

// Kills a report that holds the section its link named in place as a row above
// it opens or closes, which throws the row off the screen.
test.each([
	["warnings", 1280, 720],
	["profile", 1280, 720],
	["warnings", 390, 844],
	["profile", 390, 844],
])(
	"on a report opened at #%s, %i px wide, a row opens and closes in its place",
	async (id, width, height) => {
		await page.viewport(width, height);
		atTop();
		const { api } = await profiledApi({ ...profiled(), warnings: WARNINGS });
		mount(api, impatient(), `${PATH}#${id}`);
		await expect.element(flameGraph()).toBeInTheDocument();
		await resting();
		const [upper, lower] = await lastRows();
		expect(topOf(document.getElementById(id) as HTMLElement)).toBeLessThan(
			height,
		);
		const press = async (twist: HTMLElement, how: "click" | "{Enter}") => {
			const top = topOf(twist);
			const open = twist.getAttribute("aria-expanded");
			if (how === "click") {
				await userEvent.click(twist);
			} else {
				twist.focus({ preventScroll: true });
				await userEvent.keyboard(how);
			}
			await expect
				.poll(() => twist.getAttribute("aria-expanded"))
				.not.toBe(open);
			await settled();
			expect(topOf(twist)).toBeCloseTo(top, 0);
		};
		await press(lower, "click");
		await press(upper, "{Enter}");
		await press(upper, "click");
		await press(lower, "{Enter}");
		atTop();
	},
);

// Kills lines that take the row the reader has just opened or closed off the
// screen, to keep the section below it in place.
test.each(["opened", "closed"])(
	"a batch of lines already on its way leaves a row just %s in its place",
	async (how) => {
		const land = await waitingForLines();
		if (how === "closed") {
			await userEvent.click(twists(/^Expand /).at(-1) as HTMLElement);
		}
		await userEvent.click(
			page.getByRole("link", { name: "View profile.pprof" }),
		);
		await expect.element(flameGraph()).toBeInTheDocument();
		await resting();
		const [, row] = await lastRows();
		const top = topOf(row);
		await userEvent.click(row);
		await land();
		expect(twists(/^Collapse /)).toHaveLength(how === "opened" ? 1 : 0);
		expect(topOf(row)).toBeCloseTo(top, 0);
		atTop();
	},
);

/** A report whose job still runs, drawn from its section `id`, and what answers with more lines in the same batch. */
const running = async (id: string, ...counts: [number, number]) => {
	const [before, after] = counts.map((count) => ({
		...profiled(longReport(count)),
		warnings: WARNINGS,
		job: jobReport({ status: ConsoleJobStatus.Running }).job,
	})) as [JsonConsoleReport, JsonConsoleReport];
	let report = before;
	const file = await (await fetch(go)).blob();
	const { api } = fakeApi((url) =>
		isReport(url)
			? { data: batchOf(report, url) }
			: { data: isFile(url) ? file : bootstrapOf() },
	);
	const client = impatient();
	mount(api, client, `${PATH}#${id}`);
	await expect.element(flameGraph()).toBeInTheDocument();
	await resting();
	return async () => {
		report = after;
		await client.invalidateQueries();
		await settled();
	};
};

// Kills a running job's next lines that take the row the reader has opened off
// the screen, to keep the section below it in place.
test.each(["warnings", "profile"])(
	"a running job's next lines leave a row opened above its %s in its place",
	async (id) => {
		await page.viewport(1280, 720);
		atTop();
		const land = await running(id, 10, 20);
		const [, row] = await lastRows();
		expect(topOf(document.getElementById(id) as HTMLElement)).toBeLessThan(720);
		const top = topOf(row);
		await userEvent.click(row);
		await land();
		// An answer with other lines draws its rows anew.
		const [opened] = twists(/^Collapse /);
		expect(topOf(opened as HTMLElement)).toBeCloseTo(top, 0);
		expect(twists(/^(Expand|Collapse) /)).toHaveLength(20);
		atTop();
	},
);

// Kills an answer with the same lines that stops a smooth scroll on its way.
test("an answer with no new lines lets a smooth scroll go on", async () => {
	await page.viewport(1280, 720);
	atTop();
	const land = await running("profile", 100, 100);
	const from = window.scrollY;
	window.scrollTo({ top: from - 400, behavior: "smooth" });
	await expect.poll(() => window.scrollY).toBeLessThan(from);
	await land();
	await resting();
	expect(window.scrollY).toBeCloseTo(from - 400, 0);
	atTop();
});

// Kills a report that goes to its profile once that is drawn, though the reader
// has opened a row since.
test("a row opened before the profile is drawn stays in its place", async () => {
	atTop();
	const drawn = new MutationObserver(() => {
		if (document.getElementById("profile")) {
			drawn.disconnect();
			twists(/^Expand/)[0]?.click();
		}
	});
	drawn.observe(document.body, { childList: true, subtree: true });
	onTestFinished(() => drawn.disconnect());
	const { api } = await profiledApi();
	mount(api, impatient(), `${PATH}#profile`);
	await expect.element(profileSection()).toBeInTheDocument();
	await settled();
	expect(window.scrollY).toBe(0);
	expect(twists(/^Collapse/)).toHaveLength(1);
});

// Kills a hold that goes by the number of batches, which does not change as a
// job's first lines land.
test("a job's first lines leave the warnings where the reader has them", async () => {
	await page.viewport(1280, 200);
	const style = document.createElement("style");
	style.textContent = "* { overflow-anchor: none; }";
	document.head.append(style);
	onTestFinished(() => style.remove());
	atTop();
	let report: JsonConsoleReport = {
		...jobReport({ status: ConsoleJobStatus.Running }),
		warnings: WARNINGS,
	};
	const { api } = fakeApi((url) =>
		isReport(url) ? { data: batchOf(report, url) } : { data: bootstrapOf() },
	);
	const client = impatient();
	mount(api, client, `${PATH}#warnings`);
	await expect.poll(() => window.scrollY).toBeGreaterThan(0);
	await resting();
	window.dispatchEvent(new Event("wheel"));
	const top = () => topOf(document.getElementById("warnings") as HTMLElement);
	const before = top();
	report = warned();
	await client.invalidateQueries();
	await expect.element(table()).toBeInTheDocument();
	await settled();
	expect(top()).toBeCloseTo(before, 0);
	atTop();
});

// Kills a report that takes the reader who already scrolls it to the profile
// once that is drawn, and one that holds the lines they scroll through.
test("a reader who scrolls before the profile is drawn stays there", async () => {
	await page.viewport(1280, 200);
	atTop();
	const report = profiled();
	const late = Promise.withResolvers<void>();
	const { api, requests } = fakeApi(async (url) => {
		if (!isReport(url)) {
			return { data: bootstrapOf() };
		}
		await late.promise;
		return { data: batchOf(report, url) };
	});
	mount(api, impatient(), `${PATH}#profile`);
	await expect
		.poll(() => document.documentElement.scrollHeight)
		.toBeGreaterThan(300);
	window.dispatchEvent(new Event("wheel"));
	window.scrollTo({ top: 40, behavior: "instant" });
	await frame();
	await frame();
	late.resolve();
	await expect.element(profileSection()).toBeInTheDocument();
	await settled();
	expect(window.scrollY).toBe(40);
	bottom();
	await expect.poll(() => requests.filter(isReport).map(pageOf)).toContain("2");
	atTop();
});

// Kills a report that forgets its link while it loads.
test("a report that is slow to load still opens at its profile", async () => {
	atTop();
	const late = Promise.withResolvers<void>();
	const report = profiled();
	const file = await (await fetch(go)).blob();
	const { api } = fakeApi(async (url) => {
		if (!isReport(url)) {
			return { data: isFile(url) ? file : bootstrapOf() };
		}
		await late.promise;
		return { data: batchOf(report, url) };
	});
	mount(api, impatient(), `${PATH}#profile`);
	await settled();
	late.resolve();
	await expect.element(profileSection()).toBeInTheDocument();
	await expect.poll(profileInView).toBe(true);
	atTop();
});

// Kills a report that takes a scroll by the browser, which on Back brings the
// page to where it was left, for the reader's.
test("a scroll with no input before the report goes to its profile does not stop it", async () => {
	atTop();
	const drawn = new MutationObserver(() => {
		if (document.getElementById("profile")) {
			drawn.disconnect();
			window.scrollTo({ top: 10, behavior: "instant" });
		}
	});
	drawn.observe(document.body, { childList: true, subtree: true });
	onTestFinished(() => drawn.disconnect());
	// So short that its profile is on the screen as it is drawn.
	const { api } = await profiledApi(profiled(longReport(3)));
	mount(api, impatient(), `${PATH}#profile`);
	await expect.element(flameGraph()).toBeInTheDocument();
	await expect.poll(() => window.scrollY).toBeGreaterThan(100);
	atTop();
});

// Kills a page that goes back to the section at each change of its lines, which
// takes the filter away from the reader who types in it.
test.each(["profile", "warnings"])(
	"a filter on a short report opened at #%s leaves the page where it is",
	async (id) => {
		await page.viewport(1280, 900);
		atTop();
		const { api } = await profiledApi({
			...profiled(longReport(8)),
			warnings: WARNINGS,
		});
		mount(api, impatient(), `${PATH}#${id}`);
		await expect.element(flameGraph()).toBeInTheDocument();
		await expect.poll(() => window.scrollY).toBeGreaterThan(100);
		await resting();
		window.scrollTo({ top: 20, behavior: "instant" });
		await userEvent.type(filterBox(), "bench");
		await expect
			.poll(() => table().getByRole("checkbox").elements())
			.toHaveLength(2);
		await settled();
		expect(window.scrollY).toBe(20);
		await expect.element(filterBox()).toHaveFocus();
		atTop();
	},
);

// Kills a hold carried from one view to the next, whose lines would never load
// past their first batch.
test("clearing the filter lets go of the hold", async () => {
	atTop();
	const { api, requests } = await profiledApi();
	mount(api, impatient(), `${PATH}?search=bench#profile`);
	await expect.element(flameGraph()).toBeInTheDocument();
	await expect.poll(() => window.scrollY).toBeGreaterThan(20);
	await resting();
	window.scrollTo({ top: 20, behavior: "instant" });
	await userEvent.clear(filterBox());
	await expect
		.poll(() => table().getByRole("checkbox").elements().length)
		.toBeGreaterThan(2);
	await expect
		.poll(() => {
			bottom();
			return requests.filter(isReport).map(pageOf);
		})
		.toContain("2");
	atTop();
});

// Kills a hold that no scroll can end on a screen that shows the section from
// the top of the page, whose later lines would never load.
test("at the top of the page the later lines load, whatever the screen shows", async () => {
	atTop();
	const { api, requests } = await profiledApi();
	mount(api, impatient(), `${PATH}#profile`);
	await expect.element(flameGraph()).toBeInTheDocument();
	await resting();
	await page.viewport(1280, 1_800);
	await settled();
	expect(requests.filter(isReport).map(pageOf)).toEqual(["1"]);
	const { top } = profileSection().element().getBoundingClientRect();
	expect(window.scrollY + top).toBeLessThan(window.innerHeight);
	atTop();
	await frame();
	await frame();
	window.scrollTo({ top: 1, behavior: "instant" });
	await expect.poll(() => requests.filter(isReport).map(pageOf)).toContain("2");
	atTop();
});

// Kills a hold that the reader cannot end by turning back on the way to the
// section, and one that ends at a scroll up that is not the reader's.
test.each([
	["no input", "holds", false],
	["wheel", "loads", true],
	["touchmove", "loads", true],
	["keydown", "loads", true],
	["pointerdown", "loads", true],
])(
	"on the way to the profile a scroll up after %s %s the later lines",
	async (input, _, loads) => {
		atTop();
		const going = vi
			.spyOn(Element.prototype, "scrollIntoView")
			.mockImplementation(() => {});
		try {
			const { api, requests } = await profiledApi();
			mount(api, impatient(), `${PATH}#profile`);
			await expect.element(profileSection()).toBeInTheDocument();
			await expect
				.poll(() => going.mock.contexts)
				.toContain(profileSection().element());
			window.dispatchEvent(new Event(input));
			for (const top of [200, 100]) {
				window.scrollTo({ top, behavior: "instant" });
				await frame();
				await frame();
			}
			bottom();
			await settled();
			expect(requests.filter(isReport).map(pageOf).includes("2")).toBe(loads);
		} finally {
			going.mockRestore();
			atTop();
		}
	},
);

// Kills a phone whose artifacts scroll sideways in their table, where an evicted
// one has nothing to focus, and links too small to press.
test("on a phone each artifact folds into two lines", async () => {
	await page.viewport(390, 844);
	const { api } = await profiledApi(profiled(longReport(3)));
	mount(api, impatient());
	await expect.element(artifactsTable()).toBeInTheDocument();
	const track = artifactsTable().element().parentElement as HTMLElement;
	expect(track.scrollWidth).toBe(track.clientWidth);
	for (const link of artifactsTable().getByRole("link").elements()) {
		const { width, height } = link.getBoundingClientRect();
		expect(Math.min(width, height)).toBeGreaterThanOrEqual(24);
		expect(height).toBeGreaterThanOrEqual(44);
	}
});

// Kills a path whose file name is cut, so the files of one directory read the
// same, one with no way to its whole on a touch screen, and a cut tag.
test("on a narrow phone a long path keeps its file name and its tag, and a press opens it whole", async () => {
	await page.viewport(320, 640);
	const path = `out/${"a-very-long-directory/".repeat(4)}parser.pprof`;
	const { api } = await profiledApi({
		...profiled(longReport(3)),
		counts: { ...longReport(3).counts, iterations: 1 },
		artifacts: [{ ...TAKEN, path }],
		profile: { artifact: { ...TAKEN, path }, base: BASE_PROFILE },
	});
	mount(api, impatient());
	const reveal = artifactsTable().getByRole("button", { name: path });
	await expect.element(reveal).toHaveAttribute("data-tail", "parser.pprof");
	const cell = reveal.element().closest("td") as HTMLElement;
	const tag = cell.querySelector(".lr-tag") as HTMLElement;
	expect(tag.scrollWidth).toBe(tag.clientWidth);
	expect(tag.getBoundingClientRect().right).toBeLessThanOrEqual(
		cell.getBoundingClientRect().right,
	);
	const height = cell.offsetHeight;
	await userEvent.click(reveal);
	await expect.poll(() => cell.offsetHeight).toBeGreaterThan(height);
	expect(cell.scrollWidth).toBe(cell.clientWidth);
	expect(document.documentElement.scrollWidth).toBe(320);
	atTop();
});

// Kills Bencher's profile that reads as 1 more iteration, a file that cannot
// be told from its other iteration's, and a file drawn as the whole run's.
test("View draws a file of the job in the same section, and the profile of the whole run again", async () => {
	atTop();
	const { api } = await profiledApi();
	const history = mount(api, impatient());
	await expect.element(artifactsTable()).toBeInTheDocument();
	const rows = artifactsTable().getByRole("row").all().slice(1);
	expect(rows.map((row) => row.element().textContent)).toEqual([
		"out/cpu.pprofIteration 1pprof861 BViewDownload",
		"out/cpu.pprofIteration 2pprof861 BViewDownload",
		"profile.pprof By BencherWhole runpprof861 BViewDownload",
	]);
	await userEvent.click(
		page.getByRole("link", { name: "View out/cpu.pprof, iteration 2" }),
	);
	await expect
		.element(profileSection().getByRole("heading"))
		.toHaveTextContent(/^out\/cpu\.pprof · iteration 2$/);
	await expect.poll(profileInView).toBe(true);
	expect(searchOf(history).get("profile")).toBe(SECOND);
	expect(profileSection().getByRole("link").elements()).toEqual([]);
	await userEvent.click(page.getByRole("link", { name: "View profile.pprof" }));
	await expect
		.element(profileSection().getByRole("heading"))
		.toHaveTextContent(WHOLE_RUN);
	atTop();
});

test("a file of a report's only iteration is headed by its path alone", async () => {
	const report = profiled(longReport(3));
	const { api } = await profiledApi({
		...report,
		counts: { ...report.counts, iterations: 1 },
	});
	mount(api, impatient(), `${PATH}?profile=${FIRST}`);
	await expect.element(flameGraph()).toBeInTheDocument();
	expect(profileSection().getByRole("heading").element().textContent).toBe(
		"out/cpu.pprof",
	);
	atTop();
});

// Kills a zoom, a view, or a file that a link does not hold, a page that
// scrolls at each zoom, and a Previous that opens this report's file there.
test("the URL holds the file, the zoomed frame, and the view", async () => {
	atTop();
	const report = {
		...profiled(longReport(3)),
		run: run(),
	} as never as JsonConsoleReport;
	const { api, requests } = await profiledApi(report);
	const history = mount(api, impatient());
	await expect.element(profileSection()).toBeInTheDocument();
	(flameGraph().query() ?? profileSection().element()).scrollIntoView({
		block: "center",
		behavior: "instant",
	});
	await expect.element(flameGraph()).toBeInTheDocument();
	const before = window.scrollY;
	const asked = requests.length;
	(flameGraph().element() as HTMLElement).focus({ preventScroll: true });
	await userEvent.keyboard("{ArrowDown}{ArrowDown}{Enter}");
	await expect.poll(() => searchOf(history).get("frame")).toBeTruthy();
	await page.getByText("Share", { exact: true }).click();
	await expect.poll(() => searchOf(history).get("compare")).toBe("share");
	expect(window.scrollY).toBe(before);
	expect(requests).toHaveLength(asked);
	const read = () => profileSection().getByRole("status").element().textContent;
	const [url, words] = [history.get(), read()];
	expect(words).not.toContain("All CPU time");
	const previous = page.getByRole("link", { name: /^Previous / }).element();
	expect(previous.getAttribute("href")).not.toMatch(/frame|compare/);

	dispose?.();
	document.body.replaceChildren();
	atTop();
	mount((await profiledApi(report)).api, impatient(), url);
	await expect.element(flameGraph()).toBeInTheDocument();
	await expect.poll(profileInView).toBe(true);
	expect(read()).toBe(words);
	await expect
		.element(page.getByRole("radio", { name: "Share" }))
		.toBeChecked();
	atTop();
});

// Kills a file that a link names and the report lacks, or that is no profile,
// drawn as the profile of the whole run.
test.each<[string, string, Partial<JsonConsoleReport>]>([
	["another report's file", "00000000-0000-4000-8000-0000000000cf", {}],
	[
		"a file that is no profile",
		FIRST,
		{
			artifacts: [pprof(FIRST, { path: "out/log.txt", kind: "other" }), TAKEN],
		},
	],
])("a link to %s says that it is gone", async (_, file, fields) => {
	atTop();
	const { api, requests } = await profiledApi({
		...profiled(longReport(3)),
		...fields,
	});
	mount(api, impatient(), `${PATH}?profile=${file}#profile`);
	await expect
		.element(profileSection().getByText("This profile is gone"))
		.toBeInTheDocument();
	expect(profileSection().getByRole("heading").element().textContent).toBe(
		"Profile",
	);
	expect(requests.filter(isFile)).toEqual([]);
	await userEvent.click(table().getByRole("link", { name: WHOLE_RUN }).first());
	await expect.element(flameGraph()).toBeInTheDocument();
	atTop();
});

test("a link to a file says that it is gone on a report with no profile", async () => {
	atTop();
	const { api } = await profiledApi(longReport(3));
	mount(api, impatient(), `${PATH}?profile=${FIRST}#profile`);
	await expect
		.element(profileSection().getByText("This profile is gone"))
		.toBeInTheDocument();
	atTop();
});

// Kills a filter, an open row, or a way to the warnings that lets go of the
// file and the frame the reader is in.
test("the file and the zoomed frame stay as the reader filters, opens a row, and goes to the warnings", async () => {
	atTop();
	const { api } = await profiledApi({
		...profiled(longReport(3)),
		warnings: WARNINGS,
	});
	const history = mount(
		api,
		impatient(),
		`${PATH}?profile=${SECOND}&frame=zz&compare=share`,
	);
	const held = () =>
		["profile", "frame", "compare"].map((key) => searchOf(history).get(key));
	await expect.element(flameGraph()).toBeInTheDocument();
	await userEvent.type(filterBox(), "bench");
	await expect.poll(() => searchOf(history).get("search")).toBe("bench");
	expect(held()).toEqual([SECOND, "zz", "share"]);
	await page
		.getByRole("button", { name: /^Expand/ })
		.first()
		.click();
	await expect.poll(() => searchOf(history).get("expanded")).toBeTruthy();
	expect(held()).toEqual([SECOND, "zz", "share"]);
	await page.getByRole("link", { name: "4 warnings" }).click();
	await expect.poll(() => history.get()).toMatch(/#warnings$/);
	expect(held()).toEqual([SECOND, "zz", "share"]);
	atTop();
});

// Kills a focus that stays on the link, from where the next Tab scrolls the
// page back to the lines, and one that a link opened in another tab moves.
test("a followed link takes the focus to the profile, each time", async () => {
	atTop();
	const { api } = await profiledApi(profiled(longReport(8)));
	mount(api, impatient());
	await expect.element(artifactsTable()).toBeInTheDocument();
	const icon = table().getByRole("link", { name: WHOLE_RUN }).first();
	const view = page.getByRole("link", {
		name: "View out/cpu.pprof, iteration 1",
	});
	await expect.element(icon).toBeInTheDocument();
	const section = () => profileSection().element();
	const enter = async (link: typeof icon) => {
		(link.element() as HTMLElement).focus();
		await userEvent.keyboard("{Enter}");
		await expect.element(profileSection()).toHaveFocus();
		await resting();
		// The focus does not scroll the page only as far as its last line.
		expect(profileSection().element().getBoundingClientRect().top).toBeLessThan(
			70,
		);
	};
	await enter(icon);
	await userEvent.keyboard("{Tab}");
	expect(section().contains(document.activeElement)).toBe(true);
	atTop();
	// The page is at its fragment already, so the router leaves this one alone.
	await enter(icon);
	atTop();
	await enter(view);
	await expect
		.element(profileSection().getByRole("heading"))
		.toHaveTextContent("out/cpu.pprof");

	atTop();
	await resting();
	(icon.element() as HTMLElement).focus({ preventScroll: true });
	window.addEventListener("click", (event) => event.preventDefault(), {
		capture: true,
		once: true,
	});
	icon.element().dispatchEvent(
		new MouseEvent("click", {
			bubbles: true,
			cancelable: true,
			ctrlKey: true,
		}),
	);
	await settled();
	expect(document.activeElement).toBe(icon.element());
	expect(window.scrollY).toBe(0);
});

// Kills Back that moves the page under a reader who zooms back out with it.
test("Back out of a zoom leaves the page where it is", async () => {
	atTop();
	const { api } = await profiledApi();
	const history = mount(api, impatient(), `${PATH}#profile`);
	await expect.element(flameGraph()).toBeInTheDocument();
	await resting();
	await zoomIn();
	window.scrollBy({ top: -80, behavior: "instant" });
	const before = window.scrollY;
	history.back();
	await expect
		.element(profileSection().getByRole("button", { name: "Zoom out" }))
		.toBeDisabled();
	expect(history.get()).toMatch(/#profile$/);
	await settled();
	expect(window.scrollY).toBe(before);
	atTop();
});

// Kills Back to a zoomed profile that opens the report at its top, though the
// same link opened anew goes to the graph.
test("Back from the base's report opens the zoomed profile again", async () => {
	atTop();
	const { api } = await profiledApi(profiled(), {
		...longReport(100),
		uuid: BASE_PROFILE.report,
	});
	const history = mount(api, impatient(), `${PATH}#profile`);
	await expect.element(flameGraph()).toBeInTheDocument();
	await zoomIn();
	await userEvent.click(
		profileSection().getByRole("link", { name: "main v23 bbbbbbb" }),
	);
	await expect.element(profileSection()).not.toBeInTheDocument();
	await expect.element(table()).toBeVisible();
	atTop();
	history.back();
	await expect.element(flameGraph()).toBeInTheDocument();
	expect(searchOf(history).get("frame")).toBeTruthy();
	await expect.poll(profileInView).toBe(true);
	await settled();
	expect(profileInView()).toBe(true);
	atTop();
});

// Kills a link to a profile that the report does not have, kept until the next
// report has one, which then opens there though its own link names none.
test("the next report opens at its top, whatever the last one's link named", async () => {
	atTop();
	const { api } = await profiledApi(profiled(longReport(3)), {
		...longReport(3),
		uuid: OTHER_REPORT,
	});
	const history = mount(api, impatient(), `${OTHER_PATH}?compare=share`);
	await expect.element(table()).toBeVisible();
	history.set({ value: PATH });
	await expect.element(profileSection()).toBeInTheDocument();
	await settled();
	expect(window.scrollY).toBe(0);
});

// Kills files that load for a reader who came near another report's profile.
test("a report already seen loads no file until the reader comes near its profile", async () => {
	atTop();
	const near = "00000000-0000-4000-8000-0000000000c5";
	const { api, requests } = await profiledApi(profiled(), {
		...profiled(longReport(3)),
		uuid: OTHER_REPORT,
		profile: {
			artifact: { ...TAKEN, uuid: near },
			missing_base: MissingBaseReason.NoneBefore,
		},
	});
	const history = mount(api, impatient());
	await expect.element(profileSection()).toBeInTheDocument();
	history.set({ value: `${OTHER_PATH}#profile` });
	await expect.element(flameGraph()).toBeInTheDocument();
	expect(requests.filter(isFile)).toHaveLength(1);
	atTop();
	history.set({ value: PATH });
	await expect
		.element(profileSection().getByRole("link", { name: "main v23 bbbbbbb" }))
		.toBeInTheDocument();
	await settled();
	expect(
		profileSection().element().getBoundingClientRect().top,
	).toBeGreaterThan(window.innerHeight + 600);
	expect(requests.filter(isFile)).toHaveLength(1);
	profileSection().element().scrollIntoView({ behavior: "instant" });
	await expect.poll(() => requests.filter(isFile)).toHaveLength(3);
	atTop();
});

// Kills an icon's column that takes its room from the names, wider than the
// icon or in a table that folds no sooner for it.
test("a row's icon takes no room from the line's name", async () => {
	const nameWidth = async (report: JsonConsoleReport, fold: number) => {
		const { api } = await profiledApi(report);
		mount(api, impatient());
		await expect.element(table()).toBeVisible();
		const scroll = table().element().parentElement as HTMLElement;
		const name = () =>
			table()
				.getByRole("checkbox")
				.first()
				.element()
				.closest("tr")
				?.querySelector("b")
				?.closest("td") as HTMLElement;
		const at = async (width: number) => {
			await page.viewport(
				document.documentElement.clientWidth + width - scroll.clientWidth,
				800,
			);
			await expect.poll(() => scroll.clientWidth).toBe(width);
		};
		await at(fold);
		await expect
			.poll(() => table().getByRole("columnheader").elements())
			.toEqual([]);
		await at(fold + 1);
		await expect
			.poll(() => table().getByRole("columnheader").elements().length)
			.toBeGreaterThan(0);
		const { width } = name().getBoundingClientRect();
		dispose?.();
		document.body.replaceChildren();
		await page.viewport(1280, 720);
		return width;
	};
	const plain = await nameWidth(longReport(3), FOLD.report);
	expect(plain).toBeGreaterThan(0);
	expect(await nameWidth(profiled(longReport(3)), FOLD.profiled)).toBe(plain);
});

// Kills a profile that stays, or that breaks the page, as another report takes
// its place, and one that opens the next report at a section it does not have.
test("moving to another report lets go of the profile", async () => {
	atTop();
	const OTHER = "00000000-0000-4000-8000-000000000097";
	const file = await (await fetch(go)).blob();
	const { api } = fakeApi((url) => ({
		data: url.pathname.includes("/artifacts/")
			? file
			: !isReport(url)
				? bootstrapOf()
				: url.pathname.includes(OTHER)
					? { ...longReport(3), uuid: OTHER }
					: profiled(longReport(3)),
	}));
	const history = mount(api, impatient(), `${PATH}?frame=zz&compare=share`);
	await expect.element(flameGraph()).toBeInTheDocument();
	history.set({ value: `${PROJECTS_PATH}/hashbrown/reports/${OTHER}` });
	await expect.element(profileSection()).not.toBeInTheDocument();
	await expect.element(table()).toBeVisible();
	expect(page.getByRole("link", { name: WHOLE_RUN }).elements()).toEqual([]);
	history.set({ value: PATH });
	await expect.element(flameGraph()).toBeInTheDocument();
	atTop();
});
