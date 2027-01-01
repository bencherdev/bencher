import type { APIRequestContext, Page, Route } from "@playwright/test";
import {
	VERSION_KEY,
	crumb,
	expect,
	consolePath,
	persistedQueries,
	seed,
	settle,
	signedIn,
	signedOut,
	tabRow,
	test,
	RELAY,
} from "./fixtures";
import { createOrganization, createReader, invite, listPlots } from "./api";
import { createChangepoints } from "./changepoints";
import { alertDrawn, explore, twoLines, twoLinesShown } from "./explore";
import { postRun, setUpProject } from "./init";
import { answerPaidUsage } from "./paid";
import { embedLink, publicPath, twoLinesDrawn, twoRecentLines } from "./public";
import ceilings from "./speed-ceilings.json" with { type: "json" };
import {
	type Cost,
	holdScripts,
	loadFirst,
	loadedAndIdle,
	mark,
	measure,
	observeLayoutShift,
	ready,
	report,
} from "./speed";

const { hashbrown } = seed.projects;
// The shell alone: a project path no page draws, so no page data rides along.
const SHELL = consolePath(hashbrown.slug, "nowhere");
const RUNS = consolePath(hashbrown.slug, "runs");
// The project root, which is Runs, where bencher.dev lands a reader.
const PROJECT = consolePath(hashbrown.slug);
const EXPLORE = consolePath(hashbrown.slug, "explore");
// A report's page, under no tab of its own.
const REPORTS = consolePath(hashbrown.slug, "reports");

test.use({ storageState: signedIn(seed.member) });

/** The most the shell may move on a cold load at this page's width: the Alerts count arriving once. */
const shellCeiling = (page: Page) =>
	ceilings.shellShift[
		String(page.viewportSize()?.width) as keyof typeof ceilings.shellShift
	];

/** Mark a move from the page a cold load measured: the API answers at once again, and scripts are held. */
const markMove = async (page: Page) => {
	await page.unroute(`${RELAY}/**`);
	await holdScripts(page);
	return mark(page);
};

// A move that starts from a page whose cold load a test measures runs at the end
// of that test, whose cold checks are soft, so a failure there hides no move.

// Kills JavaScript, stylesheet, document, and inline script growth, modules
// found only after their parent arrives, API requests that block the first paint
// or chain into a second round, and layout that shifts as data arrives.
test("a cold load and a warm reload hold the speed ceilings", async ({
	page,
}) => {
	await observeLayoutShift(page);
	// An API slower than the first paint, so data never seen always arrives
	// after it and the shift it causes is the same on every run.
	await loadFirst(page);
	await page.goto(SHELL);
	await expect(
		crumb(page, `${seed.organization.name} / ${hashbrown.name}`),
	).toBeVisible();
	await ready(page);

	const cost = await measure(page, RELAY);
	report("cold load", cost);
	const ceiling = ceilings.coldLoad;
	expect
		.soft(cost.apiAnswersBeforePaint)
		.toBeLessThanOrEqual(ceiling.apiAnswersBeforePaint);
	expect.soft(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect.soft(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect.soft(cost.cls).toBeLessThanOrEqual(ceiling.cls);
	expect.soft(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
	expect.soft(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect
		.soft(cost.deferredJsBytes)
		.toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect.soft(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
	expect.soft(cost.cssBytes).toBeLessThanOrEqual(ceiling.cssBytes);
	expect.soft(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
	expect
		.soft(cost.inlineScriptBytes)
		.toBeLessThanOrEqual(ceiling.inlineScriptBytes);
	expect.soft(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);

	await test.step("a warm reload", () => warmReloadHolds(page));
});

// Kills a returning reader's first paint that differs from what the app
// draws over it, and a reload that waits on the cache to ask the API.
const warmReloadHolds = async (page: Page) => {
	await expect.poll(() => persistedQueries(page)).toBeGreaterThan(0);
	await page.reload();
	await ready(page);

	const cost = await measure(page, RELAY);
	report("warm reload", cost);
	const ceiling = ceilings.warmReload;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
	expect(cost.shellShift).toBeLessThanOrEqual(ceiling.cls);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
	expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
};

// Kills a tab switch that refetches the shell, pulls in more than its page,
// or finds its code a round late.
test("a tab switch holds the speed ceilings", async ({ page }) => {
	await page.goto(SHELL);
	await ready(page);

	await holdScripts(page);
	const since = await mark(page);
	await tabRow(page).getByRole("link", { name: "Settings" }).click();
	await expect(
		page.getByRole("heading", { level: 1, name: "General" }),
	).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("tab switch", cost);
	expect(cost.apiRequests).toBeLessThanOrEqual(ceilings.tabSwitch.apiRequests);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceilings.tabSwitch.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(
		ceilings.tabSwitch.scriptRounds,
	);
});

const runsReady = async (page: Page) => {
	await expect(
		page
			.getByRole("table", { name: "Runs, newest first" })
			.getByRole("link")
			.first(),
	).toBeVisible();
	await ready(page);
};

const runReports = (page: Page) =>
	page.getByRole("table", { name: "Reports in this run, by start" });

/** The newest run, through the API. */
const newestRun = async (request: APIRequestContext) => {
	const response = await request.get(
		`${seed.api_url}/v0/console/projects/${hashbrown.slug}/runs?per_page=1`,
		{ headers: { Authorization: `Bearer ${seed.member.key}` } },
	);
	const { runs } = (await response.json()) as { runs: { uuid: string }[] };
	return `${RUNS}/${runs[0]?.uuid}`;
};

test.describe("a returning reader", () => {
	test.use({
		storageState: signedIn(seed.member, {
			[VERSION_KEY]: JSON.stringify({ [hashbrown.slug]: 1 }),
		}),
	});

	// Kills a landing from bencher.dev that asks the API before it leaves the
	// root page or before the project page's first paint, a Runs page whose list
	// waits on the shell's request or on its own code arriving late, any growth
	// in what it loads, and rows that move as they arrive.
	test("a cold landing from bencher.dev holds its speed ceilings", async ({
		page,
	}) => {
		await observeLayoutShift(page);
		let apiRequestsBeforeLanding = 0;
		let landed = false;
		page.on("request", (request) => {
			if (request.url() === new URL(PROJECT, seed.console_url).href) {
				landed = true;
			} else if (!landed && request.url().startsWith(RELAY)) {
				apiRequestsBeforeLanding += 1;
			}
		});
		await loadFirst(page);
		await page.goto("/");
		await expect(page).toHaveURL(PROJECT);
		await runsReady(page);

		const cost = await measure(page, RELAY);
		report("landing cold load", cost);
		const ceiling = ceilings.runsColdLoad;
		expect(apiRequestsBeforeLanding).toBe(0);
		expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
			ceiling.apiAnswersBeforePaint,
		);
		expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
		expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
		expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
		expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
		expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
		expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
		expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
		expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
		expect(cost.inlineScriptBytes).toBeLessThanOrEqual(
			ceiling.inlineScriptBytes,
		);
		expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
	});
});

// Kills a switch into Runs that refetches the shell, asks for the list in
// more than one request, pulls in more than its page, or finds its code a
// round late.
test("a tab switch into Runs holds its speed ceilings", async ({ page }) => {
	await page.goto(SHELL);
	await ready(page);

	await holdScripts(page);
	const since = await mark(page);
	await tabRow(page).getByRole("link", { name: "Runs" }).click();
	await runsReady(page);

	const cost = await measure(page, RELAY, since);
	report("runs tab switch", cost);
	const ceiling = ceilings.runsTabSwitch;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

// Kills a move to a run that refetches the shell or the list, asks for the
// run in more than one request, pulls in more than its page, or finds its code
// a round late.
test("a move from Runs to a run holds its speed ceilings", async ({ page }) => {
	await page.goto(RUNS);
	await runsReady(page);

	await holdScripts(page);
	const since = await mark(page);
	await page
		.getByRole("table", { name: "Runs, newest first" })
		.getByRole("link", { name: seed.last_main_hash, exact: true })
		.click();
	await expect(runReports(page).getByRole("link").first()).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("run move", cost);
	const ceiling = ceilings.runMove;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

/** The newest run's toggle on the Runs list. */
const newestToggle = (page: Page) =>
	page.getByRole("table", { name: "Runs, newest first" }).getByRole("button", {
		name: new RegExp(`^main, run ${seed.last_main_hash}, `),
	});

/** The newest run's last report, once the run is open. */
const newestReport = (page: Page) =>
	page
		.getByRole("table", { name: "Runs, newest first" })
		.getByRole("link", { name: /, report 2, / });

// Kills an expand that asks for the run's reports in more than one request or
// round, pulls in code, or finds it a round late.
test("expanding a run on the Runs list holds its speed ceilings", async ({
	page,
}) => {
	await page.goto(RUNS);
	await runsReady(page);

	await holdScripts(page);
	const since = await mark(page);
	await newestToggle(page).click();
	await expect(newestReport(page)).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("run expand", cost);
	const ceiling = ceilings.runExpand;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

// Kills an expand that asks again for what the pointer's arrival on the run
// already read, or that loads anything then.
test("expanding a run the pointer arrived on first holds its speed ceilings", async ({
	page,
}) => {
	await page.goto(RUNS);
	await runsReady(page);
	await newestToggle(page).hover();
	await settle(page);

	await holdScripts(page);
	const since = await mark(page);
	await newestToggle(page).click();
	await expect(newestReport(page)).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("run expand prefetched", cost);
	const ceiling = ceilings.runExpandPrefetched;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

// Kills an opened run whose reports, arriving well after the click, push the
// rows below them rather than fill the rows held for them. The table's own
// browser test holds 1280 and 390 px.
test("an opened run's reports arriving late move nothing at 768", async ({
	page,
}) => {
	await page.setViewportSize({ width: 768, height: 1024 });
	await observeLayoutShift(page);
	await page.goto(RUNS);
	await runsReady(page);
	await page.route(
		`${RELAY}/v0/console/projects/${hashbrown.slug}/runs/*`,
		async (route) => {
			await new Promise((resolve) => setTimeout(resolve, 1_000));
			await route.continue();
		},
	);

	await newestToggle(page).click();
	await expect(newestReport(page)).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY);
	report("run expand 768", cost);
	expect(cost.cls).toBeLessThanOrEqual(ceilings.runExpand.cls);
});

// Kills a Feedback dialog whose code loads in more than one round, asks the
// API for more than the reader's account, which holds the email it offers, or
// grows.
test("opening Feedback holds its speed ceilings", async ({ page }) => {
	await page.goto(RUNS);
	await ready(page);

	await holdScripts(page);
	const since = await mark(page);
	await page.getByRole("button", { name: "Feedback", exact: true }).click();
	await expect(
		page.getByRole("dialog", { name: "Send feedback" }),
	).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("feedback open", cost);
	const ceiling = ceilings.feedbackOpen;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

// Kills a switcher whose code loads in more than one round, whose projects
// take more than one request, or that grows.
test("opening the switcher holds its speed ceilings", async ({ page }) => {
	await page.goto(RUNS);
	await ready(page);

	await holdScripts(page);
	const since = await mark(page);
	await crumb(page).click();
	await expect(
		page
			.getByRole("dialog", { name: "Switch project" })
			.getByRole("option", { name: new RegExp(`^${hashbrown.name}`) }),
	).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("switcher open", cost);
	const ceiling = ceilings.switcherOpen;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

// Kills a move to a report that refetches the shell or the run, pulls in more
// than its page, finds its code a round late, or defers more than its rows'
// links.
const runToReportHolds = async (page: Page) => {
	const since = await markMove(page);
	await runReports(page).getByRole("link").first().click();
	await expect(
		page
			.getByRole("table", { name: /^Lines in report / })
			.getByRole("checkbox")
			.first(),
	).toBeVisible();
	// The rows' own links arrive once the page goes idle, as deferred code.
	await expect(
		page.getByRole("link", { name: /^Open in Explore: / }).first(),
	).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("report move", cost);
	const ceiling = ceilings.reportMove;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
};

// Kills a step to the run before on the branch that refetches the shell or the
// run it left, asks for the run in more than one request, or loads code.
const runToRunBeforeHolds = async (page: Page) => {
	const heading = await page.getByRole("heading", { level: 1 }).textContent();
	const since = await markMove(page);
	await page.getByRole("link", { name: /^Previous / }).click();
	await expect(page.getByRole("heading", { level: 1 })).not.toHaveText(
		heading ?? "",
	);
	await expect(runReports(page).getByRole("link").first()).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("run to run move", cost);
	const ceiling = ceilings.runToRunMove;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
};

// Kills a move from a report back to its run that refetches the shell or the
// report, asks for the run in more than one request, or finds its code a round late.
const reportToRunHolds = async (page: Page) => {
	const since = await markMove(page);
	await page
		.getByRole("link", { name: `main ${seed.last_main_hash}`, exact: true })
		.click();
	await expect(runReports(page).getByRole("link").first()).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("report to run move", cost);
	const ceiling = ceilings.reportToRunMove;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
};

/** Load `path` cold, the API slower than the first paint, and measure it once `shown` resolves. */
const coldLoad = async (
	page: Page,
	path: string,
	shown: () => Promise<void>,
	delay?: (url: string) => number,
	alerts?: string,
): Promise<Cost> => {
	await observeLayoutShift(page);
	await loadFirst(page, undefined, delay);
	await page.goto(path);
	await shown();
	await ready(page, alerts);
	return measure(page, RELAY);
};

/** A metric of the seed's newest report, through the API. */
const newestMetric = async (request: APIRequestContext) => {
	const headers = { Authorization: `Bearer ${seed.member.key}` };
	const reports = `${seed.api_url}/v0/projects/${hashbrown.slug}/reports`;
	const [newest] = (await (
		await request.get(`${reports}?per_page=1`, { headers })
	).json()) as { uuid: string }[];
	const report = (await (
		await request.get(`${reports}/${newest?.uuid}`, { headers })
	).json()) as {
		results: { measures: { metrics: { uuid: string }[] }[] }[][];
	};
	const metric = report.results[0]?.[0]?.measures[0]?.metrics[0]?.uuid;
	if (!metric) {
		throw new Error("The newest report has no metric");
	}
	return metric;
};

// Kills a metric's landing that waits on the shell's request to read the
// metric, or that reads anything more before Explore draws its line: the read
// and Explore's are its two rounds.
test("a cold metric landing reads in exactly two rounds", async ({
	page,
	request,
}) => {
	const metric = await newestMetric(request);
	const cost = await coldLoad(
		page,
		consolePath(hashbrown.slug, `metrics/${metric}`),
		() => expect(page.getByRole("figure")).toHaveAccessibleName("1 line"),
	);
	report("metric landing", cost);
	expect(cost.apiRounds).toBe(ceilings.metricLanding.apiRounds);
	holds(cost, ceilings.metricLanding);
});

// Kills a General section that asks the API for what the shell's request
// already holds, and one that shifts as the project arrives.
test("a cold load of General holds the speed ceilings", async ({ page }) => {
	const cost = await coldLoad(
		page,
		consolePath(hashbrown.slug, "settings"),
		() =>
			expect(page.getByRole("textbox", { name: "Name" })).toHaveValue(
				hashbrown.name,
			),
	);
	report("settings cold load", cost);
	const ceiling = ceilings.settingsColdLoad;
	expect
		.soft(cost.apiAnswersBeforePaint)
		.toBeLessThanOrEqual(ceiling.apiAnswersBeforePaint);
	expect.soft(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect.soft(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect.soft(cost.cls).toBeLessThanOrEqual(ceiling.cls);
	expect.soft(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
	expect.soft(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect
		.soft(cost.deferredJsBytes)
		.toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect.soft(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
	expect.soft(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);

	await test.step("a move to Keys", () => generalToKeysHolds(page));
});

/**
 * Load an account page cold, the API slower than the first paint and `answer`
 * answering it, and measure it once it is `shown` and the API answered every
 * URL in `waits`.
 */
const accountColdLoad = async (
	page: Page,
	path: string,
	waits: (string | RegExp)[],
	shown: () => Promise<void>,
	answer?: (route: Route) => Promise<void>,
) => {
	await observeLayoutShift(page);
	await loadFirst(page, answer);
	const answered = Promise.all(waits.map((url) => page.waitForResponse(url)));
	await page.goto(path);
	await shown();
	await answered;
	await loadedAndIdle(page);
	await settle(page);
	return measure(page, RELAY, 0, path);
};

const holds = (cost: Cost, ceiling: Partial<Record<keyof Cost, number>>) => {
	for (const [metric, limit] of Object.entries(ceiling)) {
		expect(cost[metric as keyof Cost], metric).toBeLessThanOrEqual(limit);
	}
};

const USER = `${RELAY}/v0/users/${seed.member.user.slug}`;

/** A list's first page, whatever page size the screen asks for. */
const firstPage = (list: string, after = "") =>
	new RegExp(
		`^${list.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}per_page=\\d+&page=1${after}$`,
	);
const ACCOUNT = `/console/users/${seed.member.user.slug}`;

// Kills a Profile that waits for the API to paint the reader's own account,
// asks for more than the account, its legacy tokens, and its linked accounts,
// chains a second round, or shifts as they arrive.
test("a cold load of Profile holds the speed ceilings", async ({ page }) => {
	// The form paints from the stored reader, so ready is once every answer lands.
	const cost = await accountColdLoad(
		page,
		`${ACCOUNT}/settings`,
		[USER, `${USER}/tokens?per_page=1`, `${RELAY}/v0/auth/fresh`],
		() =>
			expect(page.getByRole("textbox", { name: "Name" })).toHaveValue(
				seed.member.user.name,
			),
	);
	report("profile cold load", cost);
	holds(cost, ceilings.profileColdLoad);
});

// Kills the account's key lists chained after another answer or each other,
// a third request, and a table that shifts as the keys arrive.
test("a cold load of the account's Keys holds the speed ceilings", async ({
	page,
}) => {
	const cost = await accountColdLoad(
		page,
		`${ACCOUNT}/keys`,
		[
			firstPage(`${USER}/keys?revoked=false&sort=created&direction=desc&`),
			firstPage(`${USER}/keys?revoked=true&sort=created&direction=desc&`),
		],
		() =>
			expect(page.getByRole("table", { name: "Active keys" })).toBeVisible(),
	);
	report("user keys cold load", cost);
	holds(cost, ceilings.userKeysColdLoad);
});

// Kills a legacy tokens page that reads more than its one list, or shifts as
// it arrives. No API makes a legacy token any more, so the list is the API's
// answer rewritten.
test("a cold load of legacy tokens holds the speed ceilings", async ({
	page,
}) => {
	const list = firstPage(
		`${USER}/tokens?revoked=false&sort=created&direction=desc&`,
	);
	const cost = await accountColdLoad(
		page,
		`${ACCOUNT}/tokens`,
		[list],
		() =>
			expect(
				page.getByRole("button", { name: "Revoke ci-2024" }),
			).toBeVisible(),
		async (route) => {
			if (
				!list.test(route.request().url()) ||
				route.request().method() !== "GET"
			) {
				return route.continue();
			}
			const response = await route.fetch();
			const { "content-length": _, ...headers } = response.headers();
			await route.fulfill({
				response,
				headers: { ...headers, "x-total-count": "1" },
				json: [
					{
						uuid: "00000000-0000-4000-8000-00000000c120",
						user: seed.member.user.uuid,
						name: "ci-2024",
						token: "legacy",
						creation: "2024-03-03T00:00:00Z",
						expiration: "2027-03-03T00:00:00Z",
					},
				],
			});
		},
	);
	report("legacy tokens cold load", cost);
	holds(cost, ceilings.legacyTokensColdLoad);
});

// Kills a Connected Apps page that reads more than its one list, chains it
// after another answer, or shifts as it arrives.
test("a cold load of Connected Apps holds the speed ceilings", async ({
	page,
}) => {
	const cost = await accountColdLoad(
		page,
		`${ACCOUNT}/apps`,
		[firstPage(`${USER}/oauth/grants?`, "&direction=desc")],
		() => expect(page.getByText("No connected apps")).toBeVisible(),
	);
	report("connected apps cold load", cost);
	holds(cost, ceilings.connectedAppsColdLoad);
});

// Kills an organization's General that asks for more than the organization
// and the reader's permissions, chains a second round, or shifts as they arrive.
test("a cold load of an organization's General holds the speed ceilings", async ({
	page,
}) => {
	await observeLayoutShift(page);
	await loadFirst(page);
	const organization = `${RELAY}/v0/organizations/${seed.organization.slug}`;
	const answered = Promise.all([
		page.waitForResponse(organization),
		page.waitForResponse(`${organization}/allowed/edit`),
		page.waitForResponse(`${organization}/allowed/delete`),
	]);
	await page.goto(`/console/organizations/${seed.organization.slug}/settings`);
	await expect(page.getByRole("textbox", { name: "Name" })).toHaveValue(
		seed.organization.name,
	);
	await answered;
	await loadedAndIdle(page);
	await settle(page);

	const cost = await measure(page, RELAY);
	report("organization general cold load", cost);
	const ceiling = ceilings.organizationGeneralColdLoad;
	expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
		ceiling.apiAnswersBeforePaint,
	);
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
	expect(cost.shellShift).toBeLessThanOrEqual(ceiling.shellShift);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
	expect(cost.cssBytes).toBeLessThanOrEqual(ceiling.cssBytes);
	expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
	expect(cost.inlineScriptBytes).toBeLessThanOrEqual(ceiling.inlineScriptBytes);
	expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
});

// Kills Members chaining the list, the pending invites, or the reader's
// permissions after the organization, asking for more than those, or
// shifting as they arrive.
test("a cold load of an organization's Members holds the speed ceilings", async ({
	page,
}) => {
	await observeLayoutShift(page);
	await loadFirst(page);
	const organization = `${RELAY}/v0/organizations/${seed.organization.slug}`;
	const answered = Promise.all([
		page.waitForResponse(organization),
		page.waitForResponse(firstPage(`${organization}/members?`)),
		page.waitForResponse((answer) =>
			answer.url().startsWith(`${organization}/invites?`),
		),
		page.waitForResponse(`${organization}/allowed/create_role`),
		page.waitForResponse(`${organization}/allowed/delete_role`),
	]);
	await page.goto(`/console/organizations/${seed.organization.slug}/members`);
	await expect(
		page
			.getByRole("table", { name: "Members" })
			.getByRole("row", { name: seed.member.user.name }),
	).toBeVisible();
	await answered;
	await loadedAndIdle(page);
	await settle(page);

	const cost = await measure(page, RELAY);
	report("organization members cold load", cost);
	holds(cost, ceilings.organizationMembersColdLoad);
});

// The pending invites draw above the members, so members drawn before a late
// answer would move when it came.
// Kills Members drawn before its pending invites are in, at either width.
for (const width of [1280, 390]) {
	test(`Members holds still at ${width} px when its pending invites answer last`, async ({
		page,
		request,
	}) => {
		await page.setViewportSize({ width, height: 800 });
		const organization = await createOrganization(request);
		await invite(
			seed.member,
			organization,
			`late-${width}-${Date.now()}@nowhere.example`,
		);
		await observeLayoutShift(page);
		await loadFirst(page, undefined, (url) =>
			url.includes("/invites?") ? 1_000 : 500,
		);
		const invited = page.waitForResponse((answer) =>
			answer.url().includes("/invites?"),
		);
		await page.goto(`/console/organizations/${organization.slug}/members`);
		await invited;
		await expect(
			page.getByRole("region", { name: "Pending invites" }),
		).toBeVisible();
		await expect(page.getByRole("table", { name: "Members" })).toBeVisible();
		await loadedAndIdle(page);
		await settle(page);

		const cost = await measure(page, RELAY);
		report(`organization members late invites ${width}`, cost);
		expect(cost.cls).toBeLessThanOrEqual(
			ceilings.organizationMembersColdLoad.cls,
		);
		expect(cost.apiRounds).toBe(ceilings.organizationMembersColdLoad.apiRounds);
	});
}

// Kills an organization's Projects that asks for more than the organization
// and the reader's bootstrap, reads the organization's own list for a member,
// chains a second round, or shifts as they arrive.
test("a cold load of an organization's Projects holds the speed ceilings", async ({
	page,
}) => {
	const cost = await accountColdLoad(
		page,
		`/console/organizations/${seed.organization.slug}/projects`,
		[
			`${RELAY}/v0/organizations/${seed.organization.slug}`,
			`${RELAY}/v0/console/users/${seed.member.user.uuid}`,
		],
		() =>
			expect(
				page
					.getByRole("table", { name: "Projects" })
					.getByRole("link", { name: seed.projects.hashbrown.name }),
			).toBeVisible(),
	);
	report("organization projects cold load", cost);
	holds(cost, ceilings.organizationProjectsColdLoad);
});

test.describe("as a server admin", () => {
	test.use({ storageState: signedIn(seed.admin) });

	// Kills a Users page that reads more than its one list, chains it after
	// another answer, or shifts as it arrives.
	test("a cold load of Users holds the speed ceilings", async ({ page }) => {
		const cost = await accountColdLoad(
			page,
			"/console/server/users",
			[firstPage(`${RELAY}/v0/users?`)],
			() =>
				expect(
					page.getByRole("table", { name: "Users" }).getByRole("row").nth(1),
				).toBeVisible(),
		);
		report("users cold load", cost);
		holds(cost, ceilings.usersColdLoad);
	});
});

// Kills an Organizations list that waits on more than the reader's bootstrap,
// chains a second round, or shifts as it arrives.
test("a cold load of Organizations holds the speed ceilings", async ({
	page,
}) => {
	await observeLayoutShift(page);
	await loadFirst(page);
	await page.goto(`/console/users/${seed.member.user.slug}/organizations`);
	await expect(
		page
			.getByRole("table", { name: "Organizations" })
			.getByRole("link", { name: seed.organization.name }),
	).toBeVisible();
	await loadedAndIdle(page);
	await settle(page);

	const cost = await measure(page, RELAY);
	report("organizations cold load", cost);
	const ceiling = ceilings.organizationsColdLoad;
	expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
		ceiling.apiAnswersBeforePaint,
	);
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
	expect(cost.shellShift).toBeLessThanOrEqual(ceiling.shellShift);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
	expect(cost.cssBytes).toBeLessThanOrEqual(ceiling.cssBytes);
	expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
	expect(cost.inlineScriptBytes).toBeLessThanOrEqual(ceiling.inlineScriptBytes);
	expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
});

// Kills a New project that asks for more than the organization, the reader's
// bootstrap, and the plan's answer, chains a second round, or shifts as they
// arrive.
test("a cold load of New project holds the speed ceilings", async ({
	page,
}) => {
	const organization = `${RELAY}/v0/organizations/${seed.organization.slug}`;
	const cost = await accountColdLoad(
		page,
		`/console/organizations/${seed.organization.slug}/projects/add`,
		[
			organization,
			`${organization}/usage`,
			`${RELAY}/v0/console/users/${seed.member.user.uuid}`,
		],
		() => expect(page.getByRole("radio", { name: "Private" })).toBeEnabled(),
	);
	report("new project cold load", cost);
	holds(cost, ceilings.newProjectColdLoad);
});

// Kills an organization's Billing that asks for more than the organization,
// the reader's permission, and the usage, chains a second round, or shifts as
// they arrive.
test("a cold load of an organization's Billing holds the speed ceilings", async ({
	page,
}) => {
	const organization = `${RELAY}/v0/organizations/${seed.organization.slug}`;
	const cost = await accountColdLoad(
		page,
		`/console/organizations/${seed.organization.slug}/billing`,
		[organization, `${organization}/allowed/manage`, `${organization}/usage`],
		() =>
			expect(
				page.getByRole("textbox", { name: "License key" }),
			).not.toHaveValue(""),
	);
	report("organization billing cold load", cost);
	holds(cost, ceilings.organizationBillingColdLoad);
});

// Kills usage alerts that ask the API for more than Billing does, or that move the page when
// their code arrives after everything else, and cards drawn before the organization, whose name then
// moves them, at any width. The whole page is in view, as a move below it would not count.
for (const [width, last] of [1280, 768, 390, 320].flatMap((width) =>
	(["usage alerts", "organization"] as const).map(
		(last) => [width, last] as const,
	),
)) {
	test(`a paid Billing holds still at ${width} px with its ${last} last`, async ({
		page,
	}) => {
		await page.setViewportSize({ width, height: 1600 });
		const organization = `${RELAY}/v0/organizations/${seed.organization.slug}`;
		let land = () => {};
		const landed = new Promise<void>((resolve) => {
			land = resolve;
		});
		await page.route("**/assets/UsageAlerts.*.js", async (route) => {
			await landed;
			await route.continue();
		});
		const cost = await accountColdLoad(
			page,
			`/console/organizations/${seed.organization.slug}/billing`,
			[organization, `${organization}/allowed/manage`, `${organization}/usage`],
			async () => {
				await expect(page.locator(".hold-alerts")).toBeAttached();
				// The page without them has painted, so what they move counts.
				await page.evaluate(
					() =>
						new Promise((resolve) =>
							requestAnimationFrame(() => requestAnimationFrame(resolve)),
						),
				);
				land();
				await expect(
					page.getByRole("form", { name: "Usage alerts" }),
				).toBeVisible();
			},
			async (route) => {
				const url = route.request().url();
				if (last === "organization" && url === organization) {
					await new Promise((resolve) => setTimeout(resolve, 200));
				}
				await (url.endsWith("/usage")
					? answerPaidUsage(route)
					: route.continue());
			},
		);
		await expect(page.getByRole("region", { name: "Danger" })).toBeInViewport({
			ratio: 1,
		});
		report(`paid organization billing cold load ${width}, ${last} last`, cost);
		const ceiling = ceilings.organizationBillingColdLoad;
		expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
		expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
		expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
		expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
	});
}

// Kills key lists that wait on the shell's request, a third request for the
// other status, and a table that shifts as the keys arrive.
test("a cold load of Keys holds the speed ceilings", async ({ page }) => {
	const cost = await coldLoad(page, consolePath(hashbrown.slug, "keys"), () =>
		expect(page.getByRole("table", { name: "Active keys" })).toBeVisible(),
	);
	report("keys cold load", cost);
	const ceiling = ceilings.keysColdLoad;
	expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
		ceiling.apiAnswersBeforePaint,
	);
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
	expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
	expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
});

// Kills a setup page that asks for the steps in more than the round after the
// shell's, which says whether the reader has any, that names no code in its
// document, or that shifts as the steps arrive.
test("a cold load of a project's setup holds the speed ceilings", async ({
	page,
}) => {
	const cost = await coldLoad(page, consolePath(hashbrown.slug, "setup"), () =>
		expect(page.getByRole("button", { name: "Copy Prompt" })).toBeVisible(),
	);
	report("setup cold load", cost);
	holds(cost, ceilings.setupColdLoad);
	expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
});

// Kills a list that finds nothing and says so a request or a file late, as a
// project does whose last run is older than the window.
test("a cold load of Runs that lists nothing holds the speed ceilings", async ({
	page,
}) => {
	const cost = await coldLoad(page, `${RUNS}?start_time=0&end_time=1`, () =>
		expect(page.getByRole("button", { name: "Show all time" })).toBeVisible(),
	);
	report("runs with none cold load", cost);
	holds(cost, ceilings.runsNoneColdLoad);
	expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
});

// Kills steps above the runs that move the list as they arrive, or that cost
// the page more than the one request for them.
test("a cold load of Runs with the steps of a setup holds the speed ceilings", async ({
	newContext,
	request,
}) => {
	const page = await (
		await newContext({ storageState: signedIn(await createReader()) })
	).newPage();
	const project = await setUpProject(page, request);
	await page.getByRole("button", { name: "Create key", exact: true }).click();
	const key = (await page.getByText(/^bencher_run_/).textContent()) ?? "";
	await postRun(request, project, key, { hash: "3f1c2ab", latency: 100 });
	const cost = await coldLoad(
		page,
		consolePath(project),
		async () => {
			await expect(
				page.getByRole("button", { name: "Close the setup steps" }),
			).toBeVisible();
			await expect(
				page.getByRole("table", { name: "Runs, newest first" }),
			).toBeVisible();
		},
		undefined,
		"Alerts",
	);
	report("runs with a setup cold load", cost);
	holds(cost, ceilings.runsSetupColdLoad);
	expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
});

// Kills an account's setup that waits for the API to paint, or that asks for
// more than the reader's projects.
test("a cold load of an account's setup holds the speed ceilings", async ({
	page,
}) => {
	const cost = await accountColdLoad(
		page,
		"/console/setup",
		[`${RELAY}/v0/console/users/${seed.member.user.uuid}`],
		() =>
			expect(page.getByRole("button", { name: "Copy Prompt" })).toBeVisible(),
	);
	report("account setup cold load", cost);
	holds(cost, ceilings.accountSetupColdLoad);
});

// Kills a read of the card that waits on the shell's request or on another one,
// section code the document does not name, and a card that shifts as its reads
// arrive. The API here has no GitHub App, so it refuses the link's.
test("a cold load of Connections holds the speed ceilings", async ({
	allowErrors,
	page,
}) => {
	allowErrors(/^404 GET \/api\/v0\/projects\/hashbrown\/github$/);
	const cost = await coldLoad(
		page,
		consolePath(hashbrown.slug, "connections"),
		() =>
			expect(page.getByRole("region", { name: "GitHub" })).toContainText(
				"CI access",
			),
	);
	report("connections cold load", cost);
	holds(cost, ceilings.connectionsColdLoad);
	expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
});

// Kills a GitHub return that asks for more than the exchange and then the
// project's first view, code its document does not name, and a list that
// shifts as it arrives. The API here has no GitHub App, so its answers are
// faked.
test("a cold load of the GitHub return page holds the speed ceilings", async ({
	page,
}) => {
	const exchange = `${RELAY}/v0/github/exchange`;
	const link = `${RELAY}/v0/projects/${hashbrown.slug}/github`;
	const cors = { "Access-Control-Allow-Origin": "*" };
	const state = `eyJhbGciOiJIUzI1NiJ9.${Buffer.from(JSON.stringify({ project: hashbrown.uuid })).toString("base64url")}.c2ln`;
	const cost = await accountColdLoad(
		page,
		`/console/github?${new URLSearchParams({ code: "code", state })}`,
		[exchange, link],
		() =>
			expect(
				page.getByRole("button", { name: "Link pompeii-llc/hashbrown" }),
			).toBeVisible(),
		(route) => {
			const method = route.request().method();
			const url = route.request().url();
			if (url === exchange && method === "POST") {
				return route.fulfill({
					headers: cors,
					json: {
						project: hashbrown.slug,
						repositories: [
							{
								full_name: "pompeii-llc/hashbrown",
								installation: 1,
								installation_url: "https://github.example/installations/1",
								permission: "granted",
								grant: "grant",
							},
						],
					},
				});
			}
			if (url === link && method === "GET") {
				return route.fulfill({ headers: cors, json: {} });
			}
			return route.continue();
		},
	);
	report("github return cold load", cost);
	holds(cost, ceilings.githubReturnColdLoad);
	// The project's shell takes over from the account bar, its Alerts count arriving once.
	expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
});

// Measures a page's cold load on a narrow screen: what the page moves as its
// data arrives, and what the shell moves when the Alerts count arrives. The
// shell is the same on each, and Connections adds only a card, the last block
// of its page, to the settings frame General and Keys draw.
for (const [width, viewport] of [
	["768", { width: 768, height: 1024 }],
	["390", { width: 390, height: 844 }],
] as const) {
	test.describe(`narrow cold loads at ${width}`, () => {
		test.use({ viewport });
		for (const [name, path, shown, ceiling] of [
			["Runs", RUNS, runsReady, ceilings.runsColdLoad],
			[
				"General",
				consolePath(hashbrown.slug, "settings"),
				(page: Page) =>
					expect(page.getByRole("textbox", { name: "Name" })).toHaveValue(
						hashbrown.name,
					),
				ceilings.settingsColdLoad,
			],
			[
				"Keys",
				consolePath(hashbrown.slug, "keys"),
				(page: Page) =>
					expect(
						page.getByRole("table", { name: "Active keys" }),
					).toBeVisible(),
				ceilings.keysColdLoad,
			],
		] as const) {
			test(`a cold load of ${name} moves nothing at ${width}`, async ({
				page,
			}) => {
				const cost = await coldLoad(page, path, () => shown(page));
				report(`${name} cold load ${width}`, cost);
				expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
				expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
			});
		}
	});
}

// Kills a section switch that loads more code or refetches the shell.
const generalToKeysHolds = async (page: Page) => {
	const since = await markMove(page);
	await page
		.getByRole("navigation", { name: "Settings", exact: true })
		.getByRole("link", { name: "Keys" })
		.click();
	await expect(page.getByRole("table", { name: "Active keys" })).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("settings section switch", cost);
	expect(cost.apiRequests).toBeLessThanOrEqual(
		ceilings.settingsSectionSwitch.apiRequests,
	);
	expect(cost.apiRounds).toBeLessThanOrEqual(
		ceilings.settingsSectionSwitch.apiRounds,
	);
	expect(cost.jsBytes).toBeLessThanOrEqual(
		ceilings.settingsSectionSwitch.jsBytes,
	);
	expect(cost.scriptRounds).toBeLessThanOrEqual(
		ceilings.settingsSectionSwitch.scriptRounds,
	);
};

/** The seed's pin. */
const PINNED = "blake3 input_bytes=65536 threads=1, Latency on main";

/** The seed's pinned tile, its alert drawn: its window reaches the newest `main` report. */
const alertingTileShown = async (page: Page) => {
	const tile = page.getByRole("region", { name: PINNED });
	await expect(tile.getByRole("figure")).toHaveAccessibleName(
		"2 lines over 4w",
	);
	await expect(tile.getByRole("img", { name: "has an alert" })).toBeVisible();
};

// The cold loads of a report, at each width the layout changes at.
for (const [width, viewport] of [
	["desktop", undefined],
	["768", { width: 768, height: 1024 }],
	["390", { width: 390, height: 844 }],
] as const) {
	test.describe(`at ${width}`, () => {
		if (viewport) {
			test.use({ viewport });
		}

		// Kills a report whose lines wait on the shell's request or on its own
		// code arriving late, a first batch asked for twice, the full plot's code
		// loaded before a row expands, a page stylesheet of its own, and a page
		// that shifts as the report arrives.
		test(`a cold load of a report holds its speed ceilings at ${width}`, async ({
			page,
			request,
		}) => {
			const response = await request.get(
				`${seed.api_url}/v0/projects/${hashbrown.slug}/reports?branch=main&testbed=ubuntu-latest&per_page=1`,
				{ headers: { Authorization: `Bearer ${seed.member.key}` } },
			);
			const [newest] = (await response.json()) as { uuid: string }[];
			const cost = await coldLoad(page, `${REPORTS}/${newest?.uuid}`, () =>
				expect(
					page
						.getByRole("table", { name: /^Lines in report / })
						.getByRole("checkbox")
						.first(),
				).toBeVisible(),
			);
			report(`report cold load ${width}`, cost);
			const ceiling = ceilings.reportColdLoad;
			expect
				.soft(cost.apiAnswersBeforePaint)
				.toBeLessThanOrEqual(ceiling.apiAnswersBeforePaint);
			expect.soft(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
			expect.soft(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
			expect.soft(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect.soft(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
			expect.soft(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect
				.soft(cost.deferredJsBytes)
				.toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect.soft(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
			expect.soft(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
			expect
				.soft(cost.inlineScriptBytes)
				.toBeLessThanOrEqual(ceiling.inlineScriptBytes);
			expect.soft(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);

			if (width === "desktop") {
				await test.step("a move to its run", () => reportToRunHolds(page));
			}
		});

		// Kills a report whose lines wait on its profile, a profile whose code
		// grows or brings a stylesheet, files that load before the reader comes
		// near them, and a page that shifts as the profile's frame arrives.
		test(`a cold load of a report with a profile holds its speed ceilings at ${width}`, async ({
			page,
		}) => {
			const { project, change } = seed.profiles;
			const cost = await coldLoad(
				page,
				`${consolePath(project.slug, "reports")}/${change}`,
				async () => {
					await expect(
						page
							.getByRole("table", { name: /^Lines in report / })
							.getByRole("checkbox")
							.first(),
					).toBeVisible();
					await expect(
						page.getByRole("region", { name: "Profile" }),
					).toBeAttached();
				},
				undefined,
				"Alerts 5 active",
			);
			report(`report with a profile cold load ${width}`, cost);
			const ceiling = ceilings.profiledReportColdLoad;
			expect
				.soft(cost.apiAnswersBeforePaint)
				.toBeLessThanOrEqual(ceiling.apiAnswersBeforePaint);
			expect.soft(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
			expect.soft(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
			expect.soft(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect.soft(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect
				.soft(cost.deferredJsBytes)
				.toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect.soft(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
			expect.soft(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
		});

		// Kills a run whose reports wait on the shell's request or on its own code
		// arriving late, a first batch asked for twice, a page stylesheet of its
		// own, and a page that shifts as the run arrives.
		test(`a cold load of a run holds its speed ceilings at ${width}`, async ({
			page,
			request,
		}) => {
			const cost = await coldLoad(page, await newestRun(request), () =>
				expect(runReports(page).getByRole("link").first()).toBeVisible(),
			);
			report(`run cold load ${width}`, cost);
			const ceiling = ceilings.runColdLoad;
			expect
				.soft(cost.apiAnswersBeforePaint)
				.toBeLessThanOrEqual(ceiling.apiAnswersBeforePaint);
			expect.soft(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
			expect.soft(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
			expect.soft(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect.soft(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
			expect.soft(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect
				.soft(cost.deferredJsBytes)
				.toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect.soft(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
			expect.soft(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
			expect
				.soft(cost.inlineScriptBytes)
				.toBeLessThanOrEqual(ceiling.inlineScriptBytes);
			expect.soft(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);

			if (width === "desktop") {
				await test.step("a move to a report", () => runToReportHolds(page));
			}
			if (width === "768") {
				await test.step("a move to the run before it", () =>
					runToRunBeforeHolds(page));
			}
		});

		test.describe("as a viewer", () => {
			test.use({ storageState: signedIn(seed.outsider) });

			for (const [order, delay] of [
				// The order of every move to a report within the console.
				[
					"its bootstrap answering first",
					(url: string) =>
						/\/v0\/console\/projects\/[^/]+\/reports\//.test(url) ? 1_000 : 500,
				],
				[
					"its report answering first",
					(url: string) =>
						/\/v0\/console\/projects\/[^/]+\/reports\//.test(url) ? 500 : 1_000,
				],
			] as const) {
				// Kills a viewer's Read only pill that the title and its alerts push
				// along, one that takes its width from the title, cutting it, and
				// one that moves the title's alerts as it arrives.
				test(`a viewer's cold load of a report, ${order}, holds its speed ceilings at ${width}`, async ({
					page,
					request,
				}) => {
					const response = await request.get(
						`${seed.api_url}/v0/projects/${hashbrown.slug}/reports?branch=main&testbed=ubuntu-latest&per_page=1`,
						{ headers: { Authorization: `Bearer ${seed.member.key}` } },
					);
					const [newest] = (await response.json()) as { uuid: string }[];
					const cost = await coldLoad(
						page,
						`${REPORTS}/${newest?.uuid}`,
						async () => {
							await expect(
								page.getByText("Read only", { exact: true }),
							).toBeVisible();
							await expect(
								page.getByRole("table", { name: /^Lines in report / }),
							).toBeVisible();
						},
						delay,
					);
					report(`viewer report cold load ${order} ${width}`, cost);
					const ceiling = ceilings.reportColdLoad;
					expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
					expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
					expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
					expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
					expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
					expect(cost.deferredJsBytes).toBeLessThanOrEqual(
						ceiling.deferredJsBytes,
					);
					const title = page.getByRole("heading", { level: 1 });
					await expect(title).toHaveText("main · ubuntu-latest");
					expect(
						await title.evaluate(
							(heading) => heading.scrollWidth <= heading.clientWidth,
						),
					).toBe(true);
				});
			}
		});
	});
}

// The cold loads that draw Explore, at each width the layout changes at.
for (const [width, viewport] of [
	["desktop", undefined],
	["768", { width: 768, height: 1024 }],
	["390", { width: 390, height: 844 }],
] as const) {
	test.describe(`at ${width}`, () => {
		if (viewport) {
			test.use({ viewport });
		}

		// Kills an Explore link whose plot query waits on the shell's request, a
		// second data request, code found late, a page stylesheet of its own, and
		// a page that shifts as the answer arrives.
		test(`a cold Explore link holds its speed ceilings at ${width}`, async ({
			page,
			request,
		}) => {
			const link = explore(hashbrown.slug, (await twoLines(request)).query);
			const cost = await coldLoad(page, link, () => twoLinesShown(page));
			report(`explore cold load ${width}`, cost);
			const ceiling = ceilings.exploreColdLoad;
			expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
				ceiling.apiAnswersBeforePaint,
			);
			expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
			expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
			expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
			expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
			expect(cost.inlineScriptBytes).toBeLessThanOrEqual(
				ceiling.inlineScriptBytes,
			);
			expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
			const stylesheets = await page.evaluate(
				() =>
					performance
						.getEntriesByType("resource")
						.filter((entry) => new URL(entry.name).pathname.endsWith(".css"))
						.length,
			);
			expect(stylesheets).toBe(1);
		});

		// Kills tiles that ask for their lines one request each or after the
		// shell's request, code found late or after the load, a page stylesheet
		// of its own, and tiles that shift as their lines arrive.
		test(`a cold Plots load holds its speed ceilings at ${width}`, async ({
			page,
		}) => {
			const cost = await coldLoad(
				page,
				consolePath(hashbrown.slug, "plots"),
				() => alertingTileShown(page),
			);
			report(`plots cold load ${width}`, cost);
			const ceiling = ceilings.plotsColdLoad;
			// The plot's code is named in the document, never left for after the load.
			expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
				ceiling.apiAnswersBeforePaint,
			);
			expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
			expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
			expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
			expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
			expect(cost.inlineScriptBytes).toBeLessThanOrEqual(
				ceiling.inlineScriptBytes,
			);
			expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
			const stylesheets = await page.evaluate(
				() =>
					performance
						.getEntriesByType("resource")
						.filter((entry) => new URL(entry.name).pathname.endsWith(".css"))
						.length,
			);
			expect(stylesheets).toBe(1);
		});

		// Kills starting points asked for one after another or after the shell's
		// request, and lists that shift as they arrive.
		test(`a cold blank Explore holds its speed ceilings at ${width}`, async ({
			page,
		}) => {
			const cost = await coldLoad(page, EXPLORE, () =>
				expect(
					page
						.getByRole("region", { name: "Alerting now" })
						.getByRole("link", { name: /^blake3 / }),
				).toBeVisible(),
			);
			report(`blank explore cold load ${width}`, cost);
			const ceiling = ceilings.blankExploreColdLoad;
			expect
				.soft(cost.apiAnswersBeforePaint)
				.toBeLessThanOrEqual(ceiling.apiAnswersBeforePaint);
			expect.soft(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
			expect.soft(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
			expect.soft(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect.soft(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
			expect.soft(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect
				.soft(cost.deferredJsBytes)
				.toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect.soft(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);

			if (width === "desktop") {
				await test.step("a move to an Explore link", () =>
					exploreToLinkHolds(page));
			}
		});
	});
}

// A link to a pin, at each width the query panel changes at, whichever of its
// two answers comes first.
for (const viewport of [
	{ width: 390, height: 844 },
	{ width: 767, height: 1024 },
	{ width: 768, height: 1024 },
	{ width: 1024, height: 768 },
	{ width: 1280, height: 720 },
]) {
	test.describe(`a pin at ${viewport.width}`, () => {
		test.use({ viewport });

		for (const [order, late] of [
			["its project answering first", /\/v0\/projects\/[^/]+\/plots\//],
			["its pin answering first", /\/v0\/console\/projects\/[^/]+$/],
		] as const) {
			// Kills a pin link that paints its header, boxes, or Clear before the
			// pin's query arrives, or the pin's actions after its title, which then
			// wrap onto a row of their own: each moves the page.
			test(`a cold link to a pin alone, ${order}, moves nothing at ${viewport.width}`, async ({
				page,
				request,
			}) => {
				const { uuid } = await seededPin(request);
				await pinHolds(page, `${EXPLORE}?plot=${uuid}`, late);
			});

			if (viewport.width === 768) {
				// Kills a link to a pin and its query, as the address bar and Share
				// have it, that paints before the pin's title or actions arrive.
				test(`a cold link to a pin and its query, ${order}, moves nothing at 768`, async ({
					page,
					request,
				}) => {
					const { uuid } = await seededPin(request);
					const { query } = await twoLines(request);
					const link = explore(hashbrown.slug, { ...query, plot: uuid });
					await pinHolds(page, link, late);
				});
			}
		}
	});
}

const seededPin = async (request: APIRequestContext) => {
	const pin = (await listPlots(request, hashbrown.slug)).find(
		({ title }) => title === PINNED,
	);
	if (!pin) {
		throw new Error("The seed has no pin");
	}
	return pin;
};

/** Load a link to the seed's pin cold, the answer `late` names after the other, and expect nothing to move. */
const pinHolds = async (page: Page, link: string, late: RegExp) => {
	const cost = await coldLoad(
		page,
		link,
		async () => {
			await expect(
				page.getByRole("heading", { level: 1, name: PINNED }),
			).toBeVisible();
			await twoLinesShown(page);
		},
		(url) => (late.test(url) ? 1_000 : 500),
	);
	report(`pin cold load ${page.viewportSize()?.width}`, cost);
	expect(cost.cls).toBeLessThanOrEqual(ceilings.exploreColdLoad.cls);
	expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
};

// Kills a link whose plot code is found only once the page's own code runs, a
// round later, blank Explore loading the plot it does not draw, and a reader
// reaching for a benchmark who waits on the plot's code after the pick.
test("an Explore link names its plot's code in its document; blank Explore loads it only once a benchmark is near", async ({
	newContext,
	page,
	request,
}) => {
	const scripts = (target: Page) =>
		target.evaluate(() =>
			performance
				.getEntriesByType("resource")
				.map((entry) => new URL(entry.name))
				.filter(
					(url) =>
						url.origin === location.origin && url.pathname.endsWith(".js"),
				)
				.map((url) => url.pathname),
		);
	await page.goto(EXPLORE);
	await expect(
		page
			.getByRole("region", { name: "Alerting now" })
			.getByRole("link", { name: /^blake3 / }),
	).toBeVisible();
	await ready(page);
	const blank = new Set(await scripts(page));

	const context = await newContext({
		storageState: signedIn(seed.member),
	});
	const linked = await context.newPage();
	const link = explore(hashbrown.slug, (await twoLines(request)).query);
	await linked.goto(link);
	await twoLinesShown(linked);
	await ready(linked);
	const served = await (await linked.request.get(linked.url())).text();
	const named = new Set(
		[...served.matchAll(/<link\b[^>]*\bhref="([^"]+\.js)"/g)].map(
			([, href]) => new URL(href ?? "", linked.url()).pathname,
		),
	);
	const plot = (await scripts(linked)).filter((path) => !blank.has(path));
	expect(plot.length).toBeGreaterThan(0);
	expect(plot.filter((path) => !named.has(path))).toEqual([]);
	await context.close();

	await page
		.getByRole("group", { name: "Benchmarks" })
		.getByRole("button", { name: "Add benchmark" })
		.click();
	await expect
		.poll(async () => {
			const loaded = new Set(await scripts(page));
			return plot.filter((path) => !loaded.has(path));
		})
		.toEqual([]);
});

// Kills a box edit that asks the API more than once or loads more code.
test("an Explore box edit makes one request", async ({ page, request }) => {
	await page.goto(explore(hashbrown.slug, (await twoLines(request)).query));
	await twoLinesShown(page);
	await ready(page);

	await holdScripts(page);
	const since = await mark(page);
	await page
		.getByRole("group", { name: "Parameters" })
		.getByRole("button", { name: "Remove set input_bytes=65536 threads=1" })
		.click();
	await expect(page.getByRole("figure")).toHaveAccessibleName("8 lines");
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("explore box edit", cost);
	expect(cost.apiRequests).toBeLessThanOrEqual(
		ceilings.exploreBoxEdit.apiRequests,
	);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceilings.exploreBoxEdit.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceilings.exploreBoxEdit.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(
		ceilings.exploreBoxEdit.scriptRounds,
	);
});

// Kills a move to a plot whose code waits on the page's own, or whose own
// imports are found only once it arrives: a lazy import that lost its
// preload list, or a preload rule that drops what the plot needs.
const exploreToLinkHolds = async (page: Page) => {
	const since = await markMove(page);
	await page
		.getByRole("region", { name: "Alerting now" })
		.getByRole("link", { name: /^blake3 / })
		.first()
		.click();
	await expect(page.getByRole("figure")).toHaveAccessibleName(/^\d+ lines?$/);
	await alertDrawn(page);
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("explore link move", cost);
	const ceiling = ceilings.exploreLinkMove;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
};

const THRESHOLDS = consolePath(hashbrown.slug, "thresholds");

// Kills a switch into Thresholds that refetches the shell, asks for the list in
// more than one request, pulls in more than its page, or finds its code a
// round late.
test("a tab switch into Thresholds holds its speed ceilings", async ({
	page,
}) => {
	await page.goto(SHELL);
	await ready(page);

	await holdScripts(page);
	const since = await mark(page);
	await tabRow(page).getByRole("link", { name: "Thresholds" }).click();
	await expect(
		page.getByRole("table", { name: /^Thresholds, with the alerts/ }),
	).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("thresholds tab switch", cost);
	const ceiling = ceilings.thresholdsTabSwitch;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

// Kills a switch into Plots that refetches the shell, asks for its tiles'
// lines in more than one round, or finds the plot's code a round or two late:
// a lazy import that lost its preload list.
test("a tab switch into Plots holds its speed ceilings", async ({ page }) => {
	await page.goto(SHELL);
	await ready(page);

	await holdScripts(page);
	const since = await mark(page);
	await tabRow(page).getByRole("link", { name: "Plots" }).click();
	await alertingTileShown(page);
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("plots tab switch", cost);
	const ceiling = ceilings.plotsTabSwitch;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

// The cold loads of Thresholds and of a threshold, at each width the layout changes at.
for (const [width, viewport] of [
	["desktop", undefined],
	["768", { width: 768, height: 1024 }],
	["390", { width: 390, height: 844 }],
] as const) {
	test.describe(`thresholds at ${width}`, () => {
		if (viewport) {
			test.use({ viewport });
		}

		const holds = (
			page: Page,
			cost: Cost,
			ceiling: typeof ceilings.thresholdsColdLoad,
		) => {
			expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
				ceiling.apiAnswersBeforePaint,
			);
			expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
			expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
			expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
			expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
			expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
			expect(cost.inlineScriptBytes).toBeLessThanOrEqual(
				ceiling.inlineScriptBytes,
			);
			expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
		};

		// Kills a list that waits on the shell's request or on its own code
		// arriving late, a page stylesheet of its own, and rows or a count that
		// move the page as they arrive.
		test(`a cold load of Thresholds holds its speed ceilings at ${width}`, async ({
			page,
		}) => {
			const cost = await coldLoad(page, THRESHOLDS, () =>
				expect(
					page
						.getByRole("table", { name: /^Thresholds, with the alerts/ })
						.getByRole("link")
						.first(),
				).toBeVisible(),
			);
			report(`thresholds cold load ${width}`, cost);
			holds(page, cost, ceilings.thresholdsColdLoad);
		});

		// Kills a threshold whose alerts wait on the threshold's own request, a
		// row's full plot loaded before a row expands, and cards or rows that
		// move the page as they arrive.
		test(`a cold load of a threshold holds its speed ceilings at ${width}`, async ({
			page,
			request,
		}) => {
			const response = await request.get(
				`${seed.api_url}/v0/console/projects/${hashbrown.slug}/thresholds`,
				{ headers: { Authorization: `Bearer ${seed.member.key}` } },
			);
			const {
				thresholds: [threshold],
			} = (await response.json()) as { thresholds: { uuid: string }[] };
			const cost = await coldLoad(
				page,
				`${THRESHOLDS}/${threshold?.uuid}`,
				// The alerts sit below the cards, out of view on a phone, so their count says they arrived.
				() =>
					expect(
						page.getByText(/^[1-9]\d* active · \d+ dismissed$/),
					).toBeVisible(),
			);
			report(`threshold cold load ${width}`, cost);
			holds(page, cost, ceilings.thresholdColdLoad);
		});

		// Kills a threshold page that draws its cards before the project's
		// version says which run snippet they teach, which then pushes the
		// alerts down; on a phone both sit below the fold.
		test(`a cold load of a threshold, its threshold answering first, holds its speed ceilings at ${width}`, async ({
			page,
			request,
		}) => {
			test.skip(width === "390");
			const response = await request.get(
				`${seed.api_url}/v0/console/projects/${hashbrown.slug}/thresholds`,
				{ headers: { Authorization: `Bearer ${seed.member.key}` } },
			);
			const {
				thresholds: [threshold],
			} = (await response.json()) as { thresholds: { uuid: string }[] };
			const cost = await coldLoad(
				page,
				`${THRESHOLDS}/${threshold?.uuid}`,
				() =>
					expect(
						page.getByRole("region", { name: "Change this threshold" }),
					).toContainText("--threshold-metric"),
				(url) =>
					/\/v0\/console\/projects\/[^/]+\/thresholds\//.test(url)
						? 500
						: 1_000,
			);
			report(`threshold cold load, threshold first, ${width}`, cost);
			holds(page, cost, ceilings.thresholdColdLoad);
		});
	});
}

// The cold loads of a dimension list and a dimension's page, at each width
// the layout changes at.
for (const [width, viewport] of [
	["desktop", undefined],
	["768", { width: 768, height: 1024 }],
	["390", { width: 390, height: 844 }],
] as const) {
	test.describe(`dimensions at ${width}`, () => {
		if (viewport) {
			test.use({ viewport });
		}

		// Kills a list or a page whose requests wait on the shell's or chain
		// into a second round, code found late, a stylesheet of its own, and a
		// page that shifts as its data arrives.
		for (const [name, path, shown, ceiling] of [
			[
				"branches",
				"branches",
				(page: Page) =>
					page
						.getByRole("table", { name: "Active branches" })
						.getByRole("link", { name: "main", exact: true }),
				ceilings.branchesColdLoad,
			],
			[
				"branch",
				"branches/main",
				(page: Page) =>
					page.getByRole("link", {
						name: /^ubuntu-latest, threshold for Latency on main, ubuntu-latest/,
					}),
				ceilings.branchColdLoad,
			],
		] as const) {
			test(`a cold load of ${name} holds its speed ceilings at ${width}`, async ({
				page,
			}) => {
				const cost = await coldLoad(
					page,
					consolePath(hashbrown.slug, path),
					async () => {
						await expect(shown(page)).toBeVisible();
					},
				);
				report(`${name} cold load ${width}`, cost);
				expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
					ceiling.apiAnswersBeforePaint,
				);
				expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
				expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
				expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
				expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
				expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
				expect(cost.deferredJsBytes).toBeLessThanOrEqual(
					ceiling.deferredJsBytes,
				);
				expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
				expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
				expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
			});
		}
	});
}

// The cold loads of Alerts, at each width the layout changes at.
for (const [width, viewport] of [
	["desktop", undefined],
	["768", { width: 768, height: 1024 }],
	["390", { width: 390, height: 844 }],
] as const) {
	test.describe(`Alerts at ${width}`, () => {
		if (viewport) {
			test.use({ viewport });
		}

		// Kills alerts that wait on the shell's request or on their own code
		// arriving late, a first batch asked for twice, a filter name asked for
		// with no filter set, the full plot's code loaded before a row expands, a
		// page stylesheet of its own, and a page that shifts as its alerts arrive.
		test(`a cold load of Alerts holds its speed ceilings at ${width}`, async ({
			page,
		}) => {
			const cost = await coldLoad(
				page,
				consolePath(hashbrown.slug, "alerts"),
				() =>
					expect(
						page
							.getByRole("table", { name: /^Alerts/ })
							.getByRole("checkbox")
							.last(),
					).toBeVisible(),
			);
			report(`alerts cold load ${width}`, cost);
			const ceiling = ceilings.alertsColdLoad;
			expect
				.soft(cost.apiAnswersBeforePaint)
				.toBeLessThanOrEqual(ceiling.apiAnswersBeforePaint);
			expect.soft(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
			expect.soft(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
			expect.soft(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect.soft(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
			expect.soft(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect
				.soft(cost.deferredJsBytes)
				.toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect.soft(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
			expect.soft(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
			expect
				.soft(cost.inlineScriptBytes)
				.toBeLessThanOrEqual(ceiling.inlineScriptBytes);
			expect.soft(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);

			if (width === "desktop") {
				await test.step("a move to an alert", () => alertsToAlertHolds(page));
			}
		});
	});
}

/** The seed's one active alert, as the API lists it. */
const activeAlert = async (request: APIRequestContext) => {
	const response = await request.get(
		`${seed.api_url}/v0/projects/${hashbrown.slug}/alerts?status=active`,
		{ headers: { Authorization: `Bearer ${seed.member.key}` } },
	);
	const [alert] = (await response.json()) as { uuid: string }[];
	if (!alert) {
		throw new Error("The seed has no active alert");
	}
	return alert.uuid;
};
// What the alert row's controls call its line, alone in the list.
const ALERT_NAME = "blake3";

/** The alert's page is drawn, its plot pinned on the alert. */
const alertShown = (page: Page) =>
	expect(page.getByRole("figure").getByRole("status")).toHaveAttribute(
		"aria-live",
		"polite",
	);

const expectAlertColdLoad = (page: Page, cost: Cost) => {
	const ceiling = ceilings.alertColdLoad;
	expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
		ceiling.apiAnswersBeforePaint,
	);
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
	expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
	expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
	expect(cost.inlineScriptBytes).toBeLessThanOrEqual(ceiling.inlineScriptBytes);
	expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
};

// The cold loads of an alert's page, at each width the layout changes at.
for (const [width, viewport] of [
	["desktop", undefined],
	["768", { width: 768, height: 1024 }],
	["390", { width: 390, height: 844 }],
] as const) {
	test.describe(`an alert at ${width}`, () => {
		if (viewport) {
			test.use({ viewport });
		}

		// Kills an alert that waits on the shell's request or on its own code
		// or its plot's arriving late, an alert asked for twice, a page
		// stylesheet of its own, and a page that shifts as the alert arrives.
		test(`a cold load of an alert holds its speed ceilings at ${width}`, async ({
			page,
			request,
		}) => {
			const alert = await activeAlert(request);
			const cost = await coldLoad(
				page,
				consolePath(hashbrown.slug, `alerts/${alert}`),
				async () => {
					await alertShown(page);
					await expect(
						page.getByRole("button", {
							name: `Dismiss the alert on ${ALERT_NAME}`,
						}),
					).toBeVisible();
				},
			);
			report(`alert cold load ${width}`, cost);
			expectAlertColdLoad(page, cost);
		});

		test.describe("as a viewer", () => {
			test.use({ storageState: signedIn(seed.outsider) });

			for (const [order, delay] of [
				[
					"its bootstrap answering first",
					(url: string) =>
						/\/v0\/console\/projects\/[^/]+\/alerts\//.test(url) ? 1_000 : 500,
				],
				[
					"its alert answering first",
					(url: string) =>
						/\/v0\/console\/projects\/[^/]+\/alerts\//.test(url) ? 500 : 1_000,
				],
			] as const) {
				// Kills a viewer's page that draws before it knows the reader cannot
				// change the alert, and so moves when that arrives.
				test(`a viewer's cold load of an alert, ${order}, holds its speed ceilings at ${width}`, async ({
					page,
					request,
				}) => {
					const alert = await activeAlert(request);
					const cost = await coldLoad(
						page,
						consolePath(hashbrown.slug, `alerts/${alert}`),
						async () => {
							await expect(
								page.getByText("Read only", { exact: true }),
							).toBeVisible();
							await alertShown(page);
						},
						delay,
					);
					report(`viewer alert cold load ${order} ${width}`, cost);
					expectAlertColdLoad(page, cost);
				});
			}
		});
	});
}

const expectChangepointsColdLoad = (
	page: Page,
	cost: Cost,
	ceiling:
		| typeof ceilings.changepointsColdLoad
		| typeof ceilings.changepointColdLoad
		| typeof ceilings.profiledChangepointColdLoad,
) => {
	expect(cost.apiAnswersBeforePaint).toBeLessThanOrEqual(
		ceiling.apiAnswersBeforePaint,
	);
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
	expect(cost.shellShift).toBeLessThanOrEqual(shellCeiling(page));
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.stylesheets).toBeLessThanOrEqual(ceiling.stylesheets);
	expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
	expect(cost.inlineScriptBytes).toBeLessThanOrEqual(ceiling.inlineScriptBytes);
	expect(cost.lateModules).toBeLessThanOrEqual(ceiling.lateModules);
};

// Kills a Changepoints list that waits on the shell's request or on its own
// code arriving late, a first batch asked for twice, a page stylesheet of its
// own, and a page that shifts as its changepoints arrive.
test("a cold load of Changepoints holds its speed ceilings", async ({
	page,
	request,
}) => {
	const { project } = await createChangepoints(request);
	const cost = await coldLoad(
		page,
		consolePath(project.slug, "alerts/changepoints"),
		() =>
			expect(
				page
					.getByRole("table", { name: "Changepoints" })
					.getByRole("button", { name: /^Dismiss the changepoint on / })
					.last(),
			).toBeVisible(),
		() => 500,
		"Alerts 2 active",
	);
	report("changepoints cold load", cost);
	expectChangepointsColdLoad(page, cost, ceilings.changepointsColdLoad);
});

// Kills a changepoint's page that waits on the shell's request or on its own
// code or its plot's arriving late, a changepoint asked for twice, a page
// stylesheet of its own, and a page that shifts as the changepoint arrives.
test("a cold load of a changepoint holds its speed ceilings", async ({
	page,
	request,
}) => {
	const { project, changepoints } = await createChangepoints(request);
	const cost = await coldLoad(
		page,
		consolePath(project.slug, `alerts/changepoints/${changepoints.blake3}`),
		async () => {
			await expect(
				page.getByRole("figure").getByRole("group").first(),
			).toBeVisible();
			await expect(
				page.getByRole("button", { name: /^Dismiss the changepoint on / }),
			).toBeVisible();
		},
		() => 500,
		"Alerts 2 active",
	);
	report("changepoint cold load", cost);
	expectChangepointsColdLoad(page, cost, ceilings.changepointColdLoad);
});

// Kills a changepoint whose plot waits on its profiles, a profile whose code
// grows or brings a stylesheet, and a page that shifts as its frame arrives.
test("a cold load of a changepoint with a profile holds its speed ceilings", async ({
	page,
}) => {
	const { project, changepoints } = seed.profiles;
	const cost = await coldLoad(
		page,
		consolePath(project.slug, `alerts/changepoints/${changepoints.both}`),
		async () => {
			await expect(
				page.getByRole("figure").getByRole("group").first(),
			).toBeVisible();
			await expect(
				page.getByRole("region", { name: "Profile" }),
			).toBeAttached();
		},
		() => 500,
		"Alerts 5 active",
	);
	report("changepoint with a profile cold load", cost);
	expectChangepointsColdLoad(page, cost, ceilings.profiledChangepointColdLoad);
});

// Kills a move to an alert that refetches the shell or the list, asks for
// its alert more than once, finds its plot's code a round late, or pulls in
// more than its page.
const alertsToAlertHolds = async (page: Page) => {
	// The rows' own links arrive once the page goes idle, as deferred code the move must not count.
	await expect(
		page.getByRole("link", { name: /^Open in Explore: / }).first(),
	).toBeVisible();
	await settle(page);
	const since = await markMove(page);
	await page.getByRole("link", { name: /^blake3 .*, open the alert$/ }).click();
	await alertShown(page);
	await expect(
		page.getByRole("link", { name: `Open in Explore: ${ALERT_NAME}` }),
	).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("alert move", cost);
	const ceiling = ceilings.alertMove;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
};

// Kills a status switch that asks for more than its first batch, chains a
// second round, or loads more code, before or after its list's idle load.
test("a status switch on Alerts asks once", async ({ page }) => {
	await page.goto(consolePath(hashbrown.slug, "alerts"));
	await expect(
		page
			.getByRole("table", { name: /^Alerts/ })
			.getByRole("checkbox")
			.last(),
	).toBeVisible();
	await ready(page);

	await holdScripts(page);
	const since = await mark(page);
	await page.getByRole("radio", { name: "Dismissed" }).check();
	await expect(
		page
			.getByRole("table", { name: /^Alerts/ })
			.getByRole("button", { name: /^Reactivate the alert on sha256/ }),
	).toBeVisible();
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("alerts status switch", cost);
	const ceiling = ceilings.alertsViewSwitch;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

// Kills a Clear that asks for more than the list's first batch, chains a
// second round, or loads more code.
test("a Clear on Runs asks once", async ({ page }) => {
	await page.goto(`${RUNS}?branch=main`);
	await runsReady(page);
	await ready(page);

	await holdScripts(page);
	const since = await mark(page);
	await page.getByRole("button", { name: "Clear filters" }).click();
	await expect(page.getByRole("heading", { level: 1 })).toHaveText("15 runs");
	await settle(page);

	const cost = await measure(page, RELAY, since);
	report("runs clear", cost);
	const ceiling = ceilings.runsClear;
	expect(cost.apiRequests).toBeLessThanOrEqual(ceiling.apiRequests);
	expect(cost.apiRounds).toBeLessThanOrEqual(ceiling.apiRounds);
	expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
	expect(cost.scriptRounds).toBeLessThanOrEqual(ceiling.scriptRounds);
});

// The public plot: a crawled and shared page that paints from its document and
// one stylesheet, then asks the API once. Its layout changes only at a phone's
// width while its query stays closed.
for (const [width, viewport] of [
	["desktop", undefined],
	["390", { width: 390, height: 844 }],
] as const) {
	test.describe(`the public plot at ${width}`, () => {
		// Its lines reported near the real time (see `twoRecentLines`).
		test.use({
			storageState: signedOut,
			freezeClock: false,
			...(viewport ? { viewport } : {}),
		});

		// Kills a public page that waits on the API or on code to paint, asks
		// the API for more than the project and its plot or in two rounds,
		// finds code late, links a second stylesheet or the styles of the
		// console's other pages, or shifts as the project's name and the plot
		// arrive.
		test(`a cold public plot holds its speed ceilings at ${width}`, async ({
			page,
			request,
		}) => {
			const { project, search } = await twoRecentLines(request);
			await observeLayoutShift(page);
			await loadFirst(page);
			await page.goto(publicPath(project.slug, search));
			await twoLinesDrawn(page);
			await loadedAndIdle(page);
			await settle(page);
			const cost = await measure(page, RELAY);
			// What the first paint waited on: the stylesheet, and nothing else.
			const blocking = await page.evaluate(() =>
				(
					performance.getEntriesByType(
						"resource",
					) as (PerformanceResourceTiming & {
						renderBlockingStatus?: string;
					})[]
				)
					.filter((entry) => entry.renderBlockingStatus === "blocking")
					.map((entry) => entry.name),
			);
			report(`public plot cold load ${width}`, {
				...cost,
				blocking: blocking.length,
			} as Cost);
			const ceiling = ceilings.publicColdLoad;
			expect(blocking).toHaveLength(1);
			expect(blocking[0]).toMatch(/\.css$/);
			expect(cost.apiAnswersBeforePaint).toBe(0);
			expect(cost.apiRequests).toBe(2);
			expect(cost.apiRounds).toBe(1);
			expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect(cost.shellShift).toBeLessThanOrEqual(ceiling.cls);
			expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect(cost.cssBytes).toBeLessThanOrEqual(ceiling.cssBytes);
			expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
			expect(cost.inlineScriptBytes).toBeLessThanOrEqual(
				ceiling.inlineScriptBytes,
			);
			expect(cost.lateModules).toBe(0);
		});
	});
}

// The embed: a frame on another site that paints from its document and one
// stylesheet, then reads the project and its plot in one round.
for (const [width, viewport] of [
	["desktop", undefined],
	["390", { width: 390, height: 844 }],
] as const) {
	test.describe(`the embed at ${width}`, () => {
		// Its lines reported near the real time (see `twoRecentLines`).
		test.use({
			storageState: signedOut,
			freezeClock: false,
			...(viewport ? { viewport } : {}),
		});

		// Kills an embed that waits on the API or on code to paint, reads the
		// API more than once a resource or in two rounds, finds code late, links
		// a second stylesheet or the styles of the pages it does not draw, or
		// shifts as the name and the plot arrive.
		test(`a cold embed holds its speed ceilings at ${width}`, async ({
			page,
			request,
		}) => {
			const { project, search } = await twoRecentLines(request);
			await observeLayoutShift(page);
			await loadFirst(page);
			await page.goto(embedLink(project.slug, search));
			await twoLinesDrawn(page);
			await expect(
				page.getByRole("link", { name: project.name, exact: true }),
			).toBeVisible();
			await loadedAndIdle(page);
			await settle(page);
			const cost = await measure(page, RELAY);
			const blocking = await page.evaluate(() =>
				(
					performance.getEntriesByType(
						"resource",
					) as (PerformanceResourceTiming & {
						renderBlockingStatus?: string;
					})[]
				)
					.filter((entry) => entry.renderBlockingStatus === "blocking")
					.map((entry) => entry.name),
			);
			report(`embed cold load ${width}`, cost);
			const ceiling = ceilings.embedColdLoad;
			expect(blocking).toHaveLength(1);
			expect(blocking[0]).toMatch(/\.css$/);
			expect(cost.apiAnswersBeforePaint).toBe(0);
			expect(cost.apiRequests).toBe(2);
			expect(cost.apiRounds).toBe(1);
			expect(cost.cls).toBeLessThanOrEqual(ceiling.cls);
			expect(cost.jsBytes).toBeLessThanOrEqual(ceiling.jsBytes);
			expect(cost.deferredJsBytes).toBeLessThanOrEqual(ceiling.deferredJsBytes);
			expect(cost.cssBytes).toBeLessThanOrEqual(ceiling.cssBytes);
			expect(cost.htmlBytes).toBeLessThanOrEqual(ceiling.htmlBytes);
			expect(cost.inlineScriptBytes).toBeLessThanOrEqual(
				ceiling.inlineScriptBytes,
			);
			expect(cost.lateModules).toBe(0);
		});
	});
}

test.describe("signed out", () => {
	test.use({ storageState: signedOut });

	// Kills a door that asks the API for anything as it loads, or grows.
	test("a cold load of the door holds its byte ceilings", async ({ page }) => {
		await page.goto("/auth/login");
		await expect(
			page.getByRole("button", { name: "Continue with email" }),
		).toBeVisible();
		await loadedAndIdle(page);
		await settle(page);

		const cost = await measure(page, RELAY);
		report("door cold load", cost);
		holds(cost, ceilings.doorColdLoad);
	});
});

// Kills a consent page that asks the API for more than the request and the
// session it is signed in with, or grows.
test("a cold load of consent holds its byte ceilings", async ({ page }) => {
	await page.goto(
		`${seed.api_url}/oauth/authorize?${new URLSearchParams({
			response_type: "code",
			client_id: "https://client.example/oauth/client.json",
			redirect_uri: "https://client.example/callback",
			code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
			code_challenge_method: "S256",
			scope: "projects:read",
			state: "speed",
		})}`,
	);
	await expect(
		page.getByRole("button", { name: "Approve", exact: true }),
	).toBeVisible();
	await loadedAndIdle(page);
	await settle(page);

	const cost = await measure(page, RELAY);
	report("consent cold load", cost);
	holds(cost, ceilings.consentColdLoad);
});

// Kills code moved onto the pages that stay classic, which every one of them
// would then load: a shared file the new console's groups fold more into.
test("a cold load of a classic help page holds its byte ceilings", async ({
	page,
}) => {
	await page.goto(`/console/users/${seed.member.user.slug}/help`);
	await loadedAndIdle(page);
	await settle(page, 600);

	const cost = await measure(page, RELAY);
	report("classic help cold load", cost);
	const ceiling = ceilings.classicHelpColdLoad;
	// An island imports its code once it runs, before or after the load event.
	expect(cost.jsBytes + cost.deferredJsBytes).toBeLessThanOrEqual(
		ceiling.jsBytes,
	);
	expect(cost.cssBytes).toBeLessThanOrEqual(ceiling.cssBytes);
});

const DOCS_PAGES = [
	["Concepts page", "/docs/concepts/thresholds/", "docsConceptColdLoad"],
	["guide", "/docs/guides/github-actions/", "docsGuideColdLoad"],
	["API page", "/docs/api/thresholds/", "docsApiColdLoad"],
	["docs home", "/docs/", "docsHomeColdLoad"],
	["CLI page", "/docs/reference/cli/run/", "docsCliColdLoad"],
	["harness page", "/docs/harnesses/rust/criterion/", "docsHarnessColdLoad"],
	["learn post", "/learn/benchmarking/rust/criterion/", "docsLearnColdLoad"],
	[
		"error page",
		"/docs/reference/errors/project_not_found/",
		"docsErrorColdLoad",
	],
] as const;

/** Who is signed in changes the bar and the samples, so 1 page of each layout stands for the rest. */
const SIGNED_IN: readonly (typeof DOCS_PAGES)[number][0][] = [
	"docs home",
	"guide",
	"API page",
	"learn post",
];
const SIGNED_IN_PAGES = DOCS_PAGES.filter(([name]) => SIGNED_IN.includes(name));

// Kills a docs page that grows, that loads a second stylesheet or a module a
// round late, that asks the API for anything, or that moves as it loads, for
// a reader signed in or not.
for (const [who, state, pages] of [
	["signed out", signedOut, DOCS_PAGES],
	["signed in", signedIn(seed.member), SIGNED_IN_PAGES],
] as const) {
	test.describe(`a docs page, ${who}`, () => {
		test.use({ storageState: state });
		for (const [name, path, key] of pages) {
			test(`a cold load of a ${name} holds its speed ceilings`, async ({
				page,
			}) => {
				await observeLayoutShift(page);
				await page.goto(path);
				await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
				await loadedAndIdle(page);
				await settle(page);
				const cost = await measure(page, RELAY);
				report(`${key} ${who}`, cost);
				expect(cost.apiRequests).toBe(0);
				expect(cost.lateModules).toBe(0);
				holds(cost, ceilings[key]);
			});
		}
	});
}

// Kills a directory that grows past its plots, that loads a second stylesheet or
// a module a round late, that asks the API for anything, or that moves as it loads.
test.describe("Explore's directory", () => {
	test.use({ storageState: signedOut });

	test("a cold load holds its speed ceilings", async ({ page }) => {
		await observeLayoutShift(page);
		await page.goto("/explore/");
		await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
		await loadedAndIdle(page);
		await settle(page);
		const cost = await measure(page, RELAY);
		report("directory cold load", cost);
		expect(cost.apiRequests).toBe(0);
		expect(cost.lateModules).toBe(0);
		holds(cost, ceilings.directoryColdLoad);
	});
});
