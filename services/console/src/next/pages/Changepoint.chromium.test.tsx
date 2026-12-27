import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "../plot/plot.css";
import "../report/report.css";
import "../dimensions/dimensions.css";
import "../thresholds/thresholds.css";
import "../alerts/alerts.css";
import { MemoryRouter, Route, createMemoryHistory } from "@solidjs/router";
import { type QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { Suspense } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, onTestFinished, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import {
	ChangepointStatus,
	type JsonArtifact,
	type JsonChangepointProfile,
	type JsonConsoleChangepointDetail,
	type JsonConsoleProject,
	type JsonStepProfile,
	MissingStepProfileReason,
} from "../../types/bencher";
import { uuid } from "../alert/testing";
import { type Api, ApiError, type Method } from "../api";
import { axeInBothThemes, PHONE } from "../axe/testing";
import { createQueryClient } from "../cache";
import {
	CONFIRMED,
	NAME,
	THRESHOLD,
	changepointOf,
	detailOf,
	rowOf,
} from "../changepoints/testing";
import { PROJECTS_PATH } from "../paths";
import go from "../profile/fixtures/go.pprof?url";
import { LIMITS } from "../profile/limits";
import { endedWith, withoutSamples } from "../profile/testing";
import { canvasOf, colorCenter, rowsOf, tokenRgb } from "../plot/pixels";
import { ProjectContext } from "../project";
import { consoleProjectQuery } from "../queries";
import { bootstrapOf } from "../settings/testing";
import Changepoint from "./Changepoint";

const DAY = 86_400_000;
const CHANGEPOINT = uuid(1);
const PATH = `${PROJECTS_PATH}/hashbrown/alerts/changepoints/${CHANGEPOINT}`;
const CHANGEPOINTS = "/v0/console/projects/hashbrown/changepoints/";
const at = (ms: number) => new Date(ms).toISOString();

let dispose: (() => void) | undefined;

interface Sent {
	method: Method;
	path: string;
	body: unknown;
}

const fakeApi = (
	detail: (uuid: string) => JsonConsoleChangepointDetail | Promise<never>,
	change: (sent: Sent) => Promise<unknown> = async ({ body }) => body,
	bootstrap: JsonConsoleProject = {
		...bootstrapOf(),
		active_changepoints: 2,
	},
	file: (path: string) => Promise<unknown> = () => new Promise<never>(() => {}),
) => {
	const sent: Sent[] = [];
	const api: Api = {
		get: async <T,>(path: string) => ({
			data: (path.startsWith(CHANGEPOINTS)
				? await detail(path.slice(CHANGEPOINTS.length))
				: path === "/v0/console/projects/hashbrown"
					? bootstrap
					: await file(path)) as T,
			headers: new Headers(),
		}),
		send: async <T,>(method: Method, path: string, body?: unknown) => {
			const each = { method, path, body };
			sent.push(each);
			return { data: (await change(each)) as T, headers: new Headers() };
		},
	};
	return { api, sent };
};

const mount = (api: Api, path = PATH) => {
	const client = createQueryClient();
	client.setDefaultOptions({
		queries: { ...client.getDefaultOptions().queries, retry: false },
	});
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
						<ProjectContext.Provider value={{ api, slug: () => "hashbrown" }}>
							<Suspense fallback={<p>Suspended</p>}>{props.children}</Suspense>
						</ProjectContext.Provider>
					)}
				>
					<Route
						path="/:project/alerts/changepoints/:changepoint"
						component={Changepoint}
					/>
				</MemoryRouter>
			</QueryClientProvider>
		),
		root,
	);
	return Object.assign(client, { history });
};

afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
	vi.restoreAllMocks();
	window.scrollTo({ top: 0, behavior: "instant" });
});

const badge = (client: QueryClient) =>
	client.getQueryData<JsonConsoleProject>(
		consoleProjectQuery({} as Api, "hashbrown").queryKey,
	)?.active_changepoints;
const facts = () => page.getByRole("region", { name: "The changepoint" });
const fact = (term: string) =>
	facts()
		.getByRole("term")
		.filter({ hasText: new RegExp(`^${term}$`) })
		.element().nextElementSibling?.textContent;
const history = () => page.getByRole("region", { name: "History" });
const status = () => document.querySelector(".rp-alerts")?.textContent;

// Kills a page that leaves out the line, the plot, the version, the means,
// the change, the p value, or the model, or names the model without a way to
// its threshold.
test("a changepoint's page shows its line, its plot, its means, its change, and its model", async () => {
	const { api } = fakeApi(() => detailOf(1));
	mount(api);

	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("blake3 input=64KiB simd=avx2 threads=1");
	await expect.element(page.getByRole("figure")).toBeVisible();
	await expect.element(facts()).toBeVisible();
	expect(status()).toBe("Active");
	expect(document.querySelector(".ph-sub")?.textContent).toBe(
		"Latency · main · ubuntu-latest",
	);
	expect(fact("Version")).toBe("v12 · 9c1f2e4");
	expect(fact("Before")).toBe("18.00 µs");
	expect(fact("After")).toBe("19.80 µs");
	expect(fact("Change")).toBe("↑ +10.0% worse");
	expect(fact("p value")).toBe("0.000012");
	const model = facts().getByRole("link", {
		name: "changepoint · upper_boundary 0.05 · max_sample_size 64 · significance 0.001 · confirmations 5, open the threshold",
	});
	await expect
		.element(model)
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/thresholds/${THRESHOLD}`,
		);
});

// Kills a history that leaves out when the changepoint was found or
// confirmed, how it ended, the steps it moved from, or the one it moved to,
// and a chain whose links lead anywhere but each changepoint's page.
test("a changepoint's history holds its scans' span, how it ended, and the chain of its moves", async () => {
	const older = rowOf(
		changepointOf(
			5,
			{
				status: ChangepointStatus.Withdrawn,
				modified: at(CONFIRMED - DAY),
			},
			{ number: 11, hash: "aaaaaa1" },
		),
		CONFIRMED - 2 * DAY,
	);
	const newer = rowOf(
		changepointOf(6, {}, { number: 13, hash: "bbbbbb2" }),
		CONFIRMED + DAY,
	);
	const { api } = fakeApi(() =>
		detailOf(1, {
			changepoint: rowOf(
				changepointOf(1, {
					status: ChangepointStatus.Withdrawn,
					modified: at(CONFIRMED + DAY),
				}),
			),
			supersedes: [older],
			superseded_by: newer,
		}),
	);
	mount(api);

	await expect.element(history()).toBeVisible();
	expect(
		history()
			.getByRole("listitem")
			.elements()
			.map((item) => item.textContent),
	).toEqual([
		"Moved to v13 · bbbbbb2 Sep 14",
		"Withdrawn Sep 14",
		"Confirmed Sep 13",
		"Found Sep 9",
		"Moved from v11 · aaaaaa1 Sep 12",
	]);
	await expect
		.element(history().getByRole("link", { name: "v13 · bbbbbb2" }))
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/alerts/changepoints/${uuid(6)}`,
		);
	await expect
		.element(history().getByRole("link", { name: "v11 · aaaaaa1" }))
		.toHaveAttribute(
			"href",
			`${PROJECTS_PATH}/hashbrown/alerts/changepoints/${uuid(5)}`,
		);
	expect(status()).toBe("Withdrawn Sep 14");
});

// Kills a Dismiss or a Restore sent anywhere but the changepoint's status, a
// page that does not show it at once, and a badge that does not follow.
test("Dismiss and Restore change the changepoint where it is shown", async () => {
	const { api, sent } = fakeApi(() => detailOf(1));
	const client = mount(api);

	await page
		.getByRole("button", { name: `Dismiss the changepoint on ${NAME}` })
		.click();
	await expect
		.element(
			page.getByRole("button", { name: `Restore the changepoint on ${NAME}` }),
		)
		.toBeVisible();
	expect(status()).toBe("Dismissed just now");
	expect(sent).toEqual([
		{
			method: "PATCH",
			path: `/v0/projects/hashbrown/changepoints/${CHANGEPOINT}`,
			body: { status: "dismissed" },
		},
	]);
	expect(badge(client)).toBe(1);

	await page
		.getByRole("button", { name: `Restore the changepoint on ${NAME}` })
		.click();
	await expect
		.element(
			page.getByRole("button", { name: `Dismiss the changepoint on ${NAME}` }),
		)
		.toBeVisible();
	expect(sent.at(-1)?.body).toEqual({ status: "active" });
	expect(badge(client)).toBe(2);
});

// Kills a refused change left on the page as if it went through.
test("a refused change puts the changepoint back and says so", async () => {
	const { api } = fakeApi(
		() => detailOf(1),
		() => Promise.reject(new ApiError(400, "client", "Bad Request")),
	);
	mount(api);

	await page
		.getByRole("button", { name: `Dismiss the changepoint on ${NAME}` })
		.click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("The changepoint did not change");
	expect(status()).toBe("Active");
});

// Kills a hand change offered on a changepoint that only the server changes.
test("a silenced changepoint says why and offers no change", async () => {
	const { api } = fakeApi(() =>
		detailOf(1, {
			changepoint: rowOf(
				changepointOf(1, { status: ChangepointStatus.Silenced }),
			),
		}),
	);
	mount(api);

	await expect.element(facts()).toBeVisible();
	expect(status()).toBe("Silenced: branch head replaced");
	expect(
		page.getByRole("button", { name: /changepoint on/ }).elements(),
	).toEqual([]);
});

// Kills a Dismiss or a Restore offered to a reader who may only read, and a
// page that does not say it is read only.
test("a reader who may only read changes nothing", async () => {
	for (const status of [
		ChangepointStatus.Active,
		ChangepointStatus.Dismissed,
	]) {
		const { api } = fakeApi(
			() => detailOf(1, { changepoint: rowOf(changepointOf(1, { status })) }),
			undefined,
			{ ...bootstrapOf({ edit: false }), active_changepoints: 1 },
		);
		mount(api);

		await expect.element(facts()).toBeVisible();
		await expect
			.element(page.getByText("Read only", { exact: true }))
			.toBeVisible();
		expect(
			page.getByRole("button", { name: /changepoint on/ }).elements(),
			status,
		).toEqual([]);
		dispose?.();
		dispose = undefined;
		document.body.replaceChildren();
	}
});

// Kills a history that leaves out a Restore after the confirming scan.
test("a changepoint restored after it was confirmed says so in its history", async () => {
	const { api } = fakeApi(() =>
		detailOf(1, {
			changepoint: rowOf(changepointOf(1, { modified: at(CONFIRMED + DAY) })),
		}),
	);
	mount(api);

	await expect.element(history()).toBeVisible();
	expect(
		history()
			.getByRole("listitem")
			.elements()
			.map((item) => item.textContent),
	).toEqual(["Restored Sep 14", "Confirmed Sep 13", "Found Sep 9"]);
	expect(status()).toBe("Active");
});

// Kills a link to no changepoint drawn as a load that never ends.
test("a changepoint that does not exist is not found", async () => {
	const { api } = fakeApi(() =>
		Promise.reject(new ApiError(404, "not_found", "Not Found")),
	);
	mount(api);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Changepoint not found");

	dispose?.();
	document.body.replaceChildren();
	mount(
		fakeApi(() => detailOf(1)).api,
		`${PROJECTS_PATH}/hashbrown/alerts/changepoints/nope`,
	);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Changepoint not found");
});

/** The page with its own changepoint marked on its line, at version 3, the plot's middle report. */
const ownGlyph = (): JsonConsoleChangepointDetail => {
	const detail = detailOf(1);
	return {
		...detail,
		perf: {
			...detail.perf,
			lines: detail.perf.lines.map((line) => ({
				...line,
				changepoints: [
					{
						uuid: CHANGEPOINT,
						version: 3,
						mean_before: 18_000,
						mean_after: 19_800,
						status: ChangepointStatus.Active,
					},
				],
			})),
		},
	};
};

/** The plot area's canvas and box, and the middle of its glyph in the step color, if one is drawn. */
const plotGlyph = async () => {
	const area = page.getByRole("group", { name: /lines?,/ });
	await expect.element(area).toBeVisible();
	const over = area.element() as HTMLElement;
	const canvas = canvasOf(over);
	const box = over.getBoundingClientRect();
	return {
		canvas,
		box,
		glyph: colorCenter(canvas, box, tokenRgb("--color-text-purple")),
	};
};

// Kills the page's own glyph linked to the page it is on, and a glyph or a
// pinned readout that keeps the status the page loaded with after a Dismiss.
test("a changepoint's own glyph links nowhere, and its glyph and readout follow a Dismiss", async () => {
	const { api } = fakeApi(ownGlyph);
	mount(api);

	await expect.poll(async () => (await plotGlyph()).glyph).toBeDefined();
	const { canvas, box, glyph } = await plotGlyph();
	const area = page.getByRole("group", { name: /^1 line,/ });
	(area.element() as HTMLElement).focus();
	await userEvent.keyboard("{Home}{ArrowRight}{ArrowRight}");
	const readout = page.getByRole("figure").getByRole("status");
	await expect.element(readout).toHaveTextContent("v3");
	await expect.element(readout).toHaveTextContent("Active");
	expect(
		readout.getByRole("link", { name: /^Changepoint: / }).elements(),
	).toEqual([]);
	// Right of the step mark, inside the glyph.
	const mutedRows = () =>
		rowsOf(
			canvas,
			(glyph?.x ?? 0) + 5,
			box.top,
			box.bottom,
			tokenRgb("--color-text-muted"),
		).length;
	expect(mutedRows()).toBe(0);

	await page
		.getByRole("button", { name: `Dismiss the changepoint on ${NAME}` })
		.click();
	await expect.poll(mutedRows).toBeGreaterThan(0);
	expect((await plotGlyph()).glyph).toBeUndefined();
	await expect.element(readout).toHaveTextContent("Dismissed");
});

const pprof = (
	n: number,
	fields: Partial<JsonArtifact> = {},
): JsonArtifact => ({
	uuid: uuid(n),
	iteration: 2,
	path: "profile.pprof",
	kind: "pprof",
	size: 861,
	digest: `sha256:${"c".repeat(64)}`,
	profile: true,
	created: at(CONFIRMED),
	...fields,
});
const [BEFORE, AFTER] = [201, 202];
const before = (fields?: Partial<JsonArtifact>): JsonStepProfile => ({
	artifact: pprof(BEFORE, fields),
	report: uuid(301),
	version: { number: 11, hash: "aaaaaa1b2c" },
});
const after = (fields?: Partial<JsonArtifact>): JsonStepProfile => ({
	artifact: pprof(AFTER, fields),
	report: uuid(302),
	version: { number: 12, hash: "9c1f2e4a0b" },
});
const BOTH: JsonChangepointProfile = { before: before(), after: after() };
/** Changepoint `n`'s page with the profiles around its step. */
const profiled = (profile: JsonChangepointProfile, n = 1) =>
	detailOf(n, { changepoint: rowOf(changepointOf(n, { profile })) });
/** An API whose changepoint has the profiles, and the files it was asked for. */
const profiledApi = async (
	detail: (uuid: string) => JsonConsoleChangepointDetail,
	answer?: (path: string, file: Blob) => Promise<unknown>,
) => {
	const files: string[] = [];
	const file = await (await fetch(go)).blob();
	const { api } = fakeApi(detail, undefined, undefined, async (path) => {
		files.push(path);
		return answer ? answer(path, file) : file;
	});
	return { api, files };
};
const profileSection = () => page.getByRole("region", { name: "Profile" });
const flameGraph = () => page.getByRole("application", { name: "Flame graph" });
const heading = () =>
	document.querySelector("#profile .dm-section-head")?.textContent;
const link = (name: string) => profileSection().getByRole("link", { name });
const reportHref = (n: number) =>
	`${PROJECTS_PATH}/hashbrown/reports/${uuid(n)}`;
const fileOf = (report: number, n: number) =>
	`/v0/projects/hashbrown/reports/${uuid(report)}/artifacts/${uuid(n)}`;
const zoomIn = async () => {
	(flameGraph().element() as HTMLElement).focus({ preventScroll: true });
	await userEvent.keyboard("{ArrowDown}{ArrowDown}{Enter}");
	await expect
		.element(profileSection().getByRole("button", { name: "Zoom out" }))
		.toBeEnabled();
};
const searchOf = (client: { history: { get: () => string } }) =>
	new URL(client.history.get(), "http://console.test").searchParams;
/** The section's top, once the page has stopped scrolling. */
const restingTop = async () => {
	const top = () => profileSection().element().getBoundingClientRect().top;
	let last = Number.NaN;
	await expect
		.poll(
			() => {
				const same = top() === last;
				last = top();
				return same;
			},
			{ interval: 150 },
		)
		.toBe(true);
	return last;
};

// Kills a page that draws no diff, that swaps its sides, that names a side by
// anything but its version and hash or links it to the other's report, that does
// not say it is the whole run's, and one above the plot or its facts, or below
// the history.
test("a changepoint's page draws the profile after its step against the one before", async () => {
	const { api, files } = await profiledApi(() => profiled(BOTH));
	mount(api);
	await expect.element(profileSection()).toBeInTheDocument();
	expect(heading()).toBe(
		"Profile of the whole runBeforev11 · aaaaaa1Afterv12 · 9c1f2e4",
	);
	expect(link("v11 9c1f2e4").elements()).toEqual([]);
	expect(link("v11 aaaaaa1").element().getAttribute("href")).toBe(
		reportHref(301),
	);
	expect(link("v12 9c1f2e4").element().getAttribute("href")).toBe(
		reportHref(302),
	);
	profileSection().element().scrollIntoView({ behavior: "instant" });
	await expect.element(flameGraph()).toBeInTheDocument();
	await expect
		.element(page.getByRole("radiogroup", { name: "Compare by" }))
		.toBeInTheDocument();
	expect(files.sort()).toEqual([fileOf(301, BEFORE), fileOf(302, AFTER)]);
	const down = [
		page.getByRole("figure").first(),
		facts(),
		profileSection(),
		history(),
	].map((each) => each.element().getBoundingClientRect().top);
	expect(down).toEqual(down.toSorted((a, b) => a - b));
});

const { NeverTaken, Evicted, Other } = MissingStepProfileReason;

// Kills a page that draws nothing with one side missing, does not say which, or
// gives the other reason.
test.each<[string, JsonChangepointProfile, string, number]>([
	[
		"none before",
		{ missing_before: NeverTaken, after: after() },
		"No profile before the stepAfterv12 · 9c1f2e4",
		AFTER,
	],
	[
		"none after",
		{ before: before(), missing_after: NeverTaken },
		"Beforev11 · aaaaaa1No profile after the step",
		BEFORE,
	],
	[
		"an evicted one before",
		{ missing_before: Evicted, after: after() },
		"The profile before the step was evictedAfterv12 · 9c1f2e4",
		AFTER,
	],
	[
		"an evicted one after",
		{ before: before(), missing_after: Evicted },
		"Beforev11 · aaaaaa1The profile after the step was evicted",
		BEFORE,
	],
	[
		"one that a search did not reach",
		{ before: before(), missing_after: Other },
		"Beforev11 · aaaaaa1The profile after the step was not found",
		BEFORE,
	],
])(
	"with %s it draws the other side alone and says so",
	async (_, profile, text, drawn) => {
		const { api, files } = await profiledApi(() => profiled(profile));
		mount(api, `${PATH}#profile`);
		await expect.element(flameGraph()).toBeInTheDocument();
		expect(heading()).toBe(`Profile of the whole run${text}`);
		expect(files.map((path) => path.split("/").at(-1))).toEqual([uuid(drawn)]);
		expect(
			page.getByRole("radiogroup", { name: "Compare by" }).elements(),
		).toEqual([]);
	},
);

// Kills a section drawn for a step with no profile, and one that a status hides.
test("a changepoint with no profile has no section, and one of any status has its own", async () => {
	mount(fakeApi(() => detailOf(1)).api);
	await expect.element(history()).toBeVisible();
	expect(profileSection().elements()).toEqual([]);
	for (const status of [
		ChangepointStatus.Dismissed,
		ChangepointStatus.Silenced,
		ChangepointStatus.Withdrawn,
	]) {
		dispose?.();
		document.body.replaceChildren();
		const { api } = await profiledApi(() =>
			detailOf(1, {
				changepoint: rowOf(changepointOf(1, { status, profile: BOTH })),
			}),
		);
		mount(api);
		await expect.element(profileSection()).toBeInTheDocument();
		await expect.element(link("v11 aaaaaa1")).toBeInTheDocument();
	}
});

const NO_NETWORK = new ApiError(undefined, "network", "");
const GONE = new ApiError(404, "not_found", "");
const EVICTED = new ApiError(410, "client", "");
const TOO_LARGE = { size: LIMITS.compressed + 1 };

// Kills a side that a failure does not name or names as the other one, one whose
// name goes with the graph, which leaves no way to its report, a side that can be
// drawn but is not, and a file read twice, or read though it is too large.
test.each<
	[
		string,
		JsonChangepointProfile,
		Partial<Record<number, ApiError | Blob>>,
		string,
		{ asked: number[]; drawn: boolean },
	]
>([
	[
		"after that is gone",
		BOTH,
		{ [AFTER]: GONE },
		"The profile after the step is gone",
		{ asked: [BEFORE, AFTER], drawn: true },
	],
	[
		"after evicted since",
		BOTH,
		{ [AFTER]: EVICTED },
		"The profile after the step was evicted",
		{ asked: [BEFORE, AFTER], drawn: true },
	],
	[
		"after too large to draw",
		{ ...BOTH, after: after(TOO_LARGE) },
		{},
		"The profile after the step is too large to draw",
		{ asked: [BEFORE], drawn: true },
	],
	[
		"after that is no profile",
		BOTH,
		{ [AFTER]: new Blob(["{}"]) },
		"The profile after the step is not a gzipped pprof file",
		{ asked: [BEFORE, AFTER], drawn: true },
	],
	[
		"after evicted since, with the one before gone",
		BOTH,
		{ [BEFORE]: GONE, [AFTER]: EVICTED },
		"The profile after the step was evicted",
		{ asked: [BEFORE, AFTER], drawn: false },
	],
	[
		"after too large to draw, as the one before is",
		{ before: before(TOO_LARGE), after: after(TOO_LARGE) },
		{},
		"The profile after the step is too large to draw",
		{ asked: [], drawn: false },
	],
	[
		"after that did not load",
		BOTH,
		{ [AFTER]: NO_NETWORK },
		"The profile after the step did not load",
		{ asked: [BEFORE, AFTER], drawn: false },
	],
	[
		"that the reader may not read",
		BOTH,
		{ [AFTER]: new ApiError(403, "forbidden", "") },
		"You do not have permission to read this profile",
		{ asked: [BEFORE, AFTER], drawn: false },
	],
	[
		"before that did not load",
		BOTH,
		{ [BEFORE]: NO_NETWORK },
		"The profile before the step did not load",
		{ asked: [BEFORE, AFTER], drawn: true },
	],
	[
		"before evicted since",
		BOTH,
		{ [BEFORE]: EVICTED },
		"The profile before the step was evicted",
		{ asked: [BEFORE, AFTER], drawn: true },
	],
	[
		"before that is gone",
		BOTH,
		{ [BEFORE]: GONE },
		"The profile before the step is gone",
		{ asked: [BEFORE, AFTER], drawn: true },
	],
	[
		"before too large to draw",
		{ ...BOTH, before: before(TOO_LARGE) },
		{},
		"The profile before the step is too large to draw",
		{ asked: [AFTER], drawn: true },
	],
	[
		"before that did not load, with none after",
		{ before: before(), missing_after: NeverTaken },
		{ [BEFORE]: NO_NETWORK },
		"The profile before the step did not load",
		{ asked: [BEFORE], drawn: false },
	],
])("says so of a profile %s", async (_, profile, answers, text, expected) => {
	const { api, files } = await profiledApi(
		() => profiled(profile),
		async (path, file) => {
			const answer =
				answers[path.endsWith(uuid(BEFORE)) ? BEFORE : AFTER] ?? file;
			if (answer instanceof ApiError) {
				throw answer;
			}
			return answer;
		},
	);
	mount(api, `${PATH}#profile`);
	await expect
		.element(profileSection().getByText(text, { exact: true }))
		.toBeInTheDocument();
	expect(flameGraph().elements()).toHaveLength(expected.drawn ? 1 : 0);
	expect(
		page.getByRole("radiogroup", { name: "Compare by" }).elements(),
	).toEqual([]);
	expect(files.map((path) => path.split("/").at(-1)).sort()).toEqual(
		expected.asked.map(uuid),
	);
	expect(
		profileSection()
			.getByRole("link")
			.elements()
			.map((side) => side.getAttribute("href")),
	).toEqual(
		[profile.before?.report, profile.after?.report].flatMap((report) =>
			report ? [`${PROJECTS_PATH}/hashbrown/reports/${report}`] : [],
		),
	);
});

// Kills a passing failure of the one side that can be drawn, hidden behind why the
// other never will be.
test.each<[string, JsonChangepointProfile, ApiError | undefined, string]>([
	["evicted since", BOTH, EVICTED, "The profile after the step was evicted"],
	[
		"too large to draw",
		{ ...BOTH, after: after(TOO_LARGE) },
		undefined,
		"The profile after the step is too large to draw",
	],
])(
	"offers Retry for the profile before the step where the one after is %s",
	async (_, profile, failure, text) => {
		let isDown = true;
		const { api } = await profiledApi(
			() => profiled(profile),
			async (path, file) => {
				const error = path.endsWith(uuid(AFTER)) ? failure : NO_NETWORK;
				if (error && (error === failure || isDown)) {
					throw error;
				}
				return file;
			},
		);
		mount(api, `${PATH}#profile`);
		await expect
			.element(profileSection().getByRole("alert"))
			.toHaveTextContent("The profile before the step did not load");
		expect(flameGraph().elements()).toEqual([]);
		isDown = false;
		await profileSection().getByRole("button", { name: "Retry" }).click();
		await expect.element(flameGraph()).toBeInTheDocument();
		await expect
			.element(profileSection().getByText(text, { exact: true }))
			.toBeInTheDocument();
	},
);

// Kills a failed command that goes unsaid, or that is said of the other side, where
// both are drawn, where only one is there, and where one takes the other's place.
test.each<
	[string, JsonChangepointProfile, Record<number, number | ApiError>, string]
>([
	[
		"after the step",
		BOTH,
		{ [AFTER]: 3 },
		"The command after the step failed while it was profiled: exit code 3",
	],
	[
		"before the step",
		BOTH,
		{ [BEFORE]: 139 },
		"The command before the step failed while it was profiled: exit code 139 (signal 11)",
	],
	[
		"on both sides",
		BOTH,
		{ [BEFORE]: 1, [AFTER]: 3 },
		"Both commands failed while they were profiled: exit code 3, was 1",
	],
	[
		"before the step, with none after",
		{ before: before(), missing_after: NeverTaken },
		{ [BEFORE]: 3 },
		"The command before the step failed while it was profiled: exit code 3",
	],
	[
		"before the step, with the one after gone",
		BOTH,
		{ [BEFORE]: 3, [AFTER]: GONE },
		"The command before the step failed while it was profiled: exit code 3",
	],
])(
	"says that the profiled command failed %s",
	async (_, profile, ended, text) => {
		const { api } = await profiledApi(
			() => profiled(profile),
			async (path, file) => {
				const end = ended[path.endsWith(uuid(BEFORE)) ? BEFORE : AFTER];
				if (end instanceof ApiError) {
					throw end;
				}
				return end === undefined ? file : endedWith(file, end);
			},
		);
		mount(api, `${PATH}#profile`);
		await expect.element(flameGraph()).toBeInTheDocument();
		const said = profileSection()
			.getByText(/failed while/)
			.elements();
		expect(said.map((element) => element.textContent)).toEqual([text]);
	},
);

// Kills a command that failed before its first sample, where only the missing
// samples are said, and one said of the other side.
test.each<
	[string, JsonChangepointProfile, number[], string, string, isDrawn: boolean]
>([
	[
		"after the step",
		BOTH,
		[AFTER],
		"The profile after the step has no samples",
		"The command after the step failed while it was profiled: exit code 3",
		true,
	],
	[
		"before the step",
		BOTH,
		[BEFORE],
		"The profile before the step has no samples",
		"The command before the step failed while it was profiled: exit code 3",
		true,
	],
	[
		"on both sides",
		BOTH,
		[BEFORE, AFTER],
		"The profile after the step has no samples",
		"Both commands failed while they were profiled: exit code 3",
		false,
	],
	[
		"before the step, with none after",
		{ before: before(), missing_after: NeverTaken },
		[BEFORE],
		"The profile before the step has no samples",
		"The command before the step failed while it was profiled: exit code 3",
		false,
	],
	[
		"before the step, with the one after too large",
		{ ...BOTH, after: after(TOO_LARGE) },
		[BEFORE],
		"The profile after the step is too large to draw",
		"The command before the step failed while it was profiled: exit code 3",
		false,
	],
])(
	"says that the profiled command failed %s where it left no sample",
	async (_, profile, empty, text, failure, isDrawn) => {
		const { api } = await profiledApi(
			() => profiled(profile),
			async (path, file) =>
				empty.some((n) => path.endsWith(uuid(n)))
					? endedWith(await withoutSamples(file), 3)
					: file,
		);
		mount(api, `${PATH}#profile`);
		await expect
			.element(profileSection().getByText(text, { exact: true }))
			.toBeInTheDocument();
		expect(flameGraph().elements()).toHaveLength(isDrawn ? 1 : 0);
		const said = profileSection()
			.getByText(/failed while/)
			.elements();
		expect(said.map((element) => element.textContent)).toEqual([failure]);
	},
);

// Kills files that load for a reader of the plot alone.
test("the files load once the reader comes near the profile", async () => {
	const above = document.createElement("div");
	above.style.height = "3000px";
	document.body.append(above);
	const { api, files } = await profiledApi(() => profiled(BOTH));
	mount(api);
	await expect.element(link("v11 aaaaaa1")).toBeInTheDocument();
	await new Promise((resolve) => setTimeout(resolve, 300));
	expect(files).toEqual([]);
	profileSection().element().scrollIntoView({ behavior: "instant" });
	await expect.element(flameGraph()).toBeInTheDocument();
	expect(files).toHaveLength(2);
});

// Kills a zoom or a view that a link does not hold, one that drops the plot's
// points or is dropped by them, and a link that opens at the top or in another
// picture.
test("the URL holds the zoomed frame and the view, beside the plot's points", async () => {
	await page.viewport(1280, 720);
	const { api } = await profiledApi(() => profiled(BOTH));
	const client = mount(api, `${PATH}#profile`);
	await expect.element(flameGraph()).toBeInTheDocument();
	expect(await restingTop()).toBeLessThan(720 / 2);
	await zoomIn();
	await page.getByText("Share", { exact: true }).click();
	await expect.poll(() => searchOf(client).get("compare")).toBe("share");
	const frame = searchOf(client).get("frame");
	expect(frame).toBeTruthy();
	await page.getByText("Reports", { exact: true }).click();
	await expect.poll(() => searchOf(client).get("points")).toBe("reports");
	expect(searchOf(client).get("frame")).toBe(frame);
	expect(searchOf(client).get("compare")).toBe("share");
	const read = () => profileSection().getByRole("status").element().textContent;
	const [url, words] = [client.history.get(), read()];
	expect(words).not.toContain("All CPU time");
	// The points and the zoom are a step back each, and the view is none.
	client.history.back();
	await expect.poll(() => searchOf(client).get("points")).toBeNull();
	expect(searchOf(client).get("compare")).toBe("share");
	client.history.back();
	await expect.poll(() => client.history.get()).toBe(`${PATH}#profile`);

	dispose?.();
	document.body.replaceChildren();
	window.scrollTo({ top: 0, behavior: "instant" });
	const again = mount((await profiledApi(() => profiled(BOTH))).api, url);
	await expect.element(flameGraph()).toBeInTheDocument();
	expect(await restingTop()).toBeLessThan(720 / 2);
	expect(read()).toBe(words);
	await expect
		.element(page.getByRole("radio", { name: "Share" }))
		.toBeChecked();
	await profileSection().getByRole("button", { name: "Zoom out" }).click();
	await expect.poll(() => searchOf(again).get("frame")).toBeNull();
	expect(searchOf(again).get("points")).toBe("reports");
	expect(searchOf(again).get("compare")).toBe("share");
	await page.viewport(414, 896);
});

// Kills a link that scrolls to the profile smoothly, which takes back a scroll
// by the reader on the way.
test("arriving at a changepoint's profile by its link goes there at once", async () => {
	await page.viewport(1280, 720);
	const tops: number[] = [];
	const onScroll = () =>
		tops.push(profileSection().element().getBoundingClientRect().top);
	window.addEventListener("scroll", onScroll);
	onTestFinished(() => window.removeEventListener("scroll", onScroll));
	const { api } = await profiledApi(() => profiled(BOTH));
	mount(api, `${PATH}#profile`);
	await expect.poll(() => tops.length).toBeGreaterThan(0);
	expect(Math.max(...tops) - (await restingTop())).toBeLessThan(5);
	await page.viewport(414, 896);
});

// Kills a page that opens at the profile though its URL names none, one that
// keeps the last changepoint's frame or files, and Back that lands at the top.
test("each changepoint's page opens where its own URL says", async () => {
	await page.viewport(1280, 720);
	const other = uuid(6);
	const { api, files } = await profiledApi((id) =>
		id === other
			? profiled({ missing_before: NeverTaken, after: before() }, 6)
			: detailOf(1, {
					changepoint: rowOf(changepointOf(1, { profile: BOTH })),
					superseded_by: rowOf(
						changepointOf(6, {}, { number: 13, hash: "bbbbbb2" }),
					),
				}),
	);
	const client = mount(api);
	await expect.element(link("v12 9c1f2e4")).toBeInTheDocument();
	await new Promise((resolve) => setTimeout(resolve, 300));
	expect(window.scrollY).toBe(0);

	profileSection().element().scrollIntoView({ behavior: "instant" });
	await expect.element(flameGraph()).toBeInTheDocument();
	await zoomIn();
	files.length = 0;
	await history().getByRole("link", { name: "v13 · bbbbbb2" }).click();
	await expect
		.element(profileSection().getByText("No profile before the step"))
		.toBeInTheDocument();
	expect(client.history.get()).toBe(
		`${PROJECTS_PATH}/hashbrown/alerts/changepoints/${other}`,
	);
	window.scrollTo({ top: 0, behavior: "instant" });
	client.history.back();
	await expect.element(link("v12 9c1f2e4")).toBeInTheDocument();
	await expect.element(flameGraph()).toBeInTheDocument();
	expect(await restingTop()).toBeLessThan(720 / 2);
	await expect
		.element(profileSection().getByRole("button", { name: "Zoom out" }))
		.toBeEnabled();
	await page.viewport(414, 896);
});

// Kills a profile that comes late and pulls a reader who already uses the page
// down to it, and a link that opens above one that comes late.
test.each([undefined, "wheel", "touchmove", "keydown", "pointerdown"])(
	"a late profile is gone to unless the reader uses the page: %s",
	async (input) => {
		await page.viewport(1280, 400);
		let profile: JsonChangepointProfile | undefined;
		const { api } = await profiledApi(() =>
			profile ? profiled(profile) : detailOf(1),
		);
		const client = mount(api, `${PATH}#profile`);
		await expect.element(history()).toBeInTheDocument();
		if (input) {
			document.body.dispatchEvent(new Event(input, { bubbles: true }));
		}
		profile = BOTH;
		await client.invalidateQueries();
		await expect.element(link("v12 9c1f2e4")).toBeInTheDocument();
		await new Promise((resolve) => setTimeout(resolve, 100));
		await restingTop();
		expect(window.scrollY > 0).toBe(input === undefined);
		await page.viewport(414, 896);
	},
);

// Kills two sides that push a phone sideways or stand on two lines, and links
// too small to press.
test("on a phone the two sides wrap together, and axe finds nothing in either theme", async () => {
	for (const profile of [BOTH, { before: before(), missing_after: Evicted }]) {
		await axeInBothThemes(async (width) => {
			const { api } = await profiledApi(() => profiled(profile));
			mount(api, `${PATH}#profile`);
			await expect.element(flameGraph()).toBeInTheDocument();
			expect(document.documentElement.scrollWidth).toBe(width);
			if (width === PHONE) {
				const links = profileSection()
					.getByRole("link")
					.elements()
					.map((side) => side.getBoundingClientRect());
				expect(new Set(links.map(({ top }) => top)).size).toBe(1);
				const reason = profileSection()
					.getByText(/ was evicted$/)
					.query();
				const { height: lines = 0 } = reason?.getBoundingClientRect() ?? {};
				expect(lines).toBeLessThan(30);
				for (const { height, right } of links) {
					expect(height).toBeGreaterThanOrEqual(44);
					expect(right).toBeLessThanOrEqual(PHONE);
				}
			}
			return () => {
				dispose?.();
				dispose = undefined;
				document.body.replaceChildren();
			};
		});
	}
});
