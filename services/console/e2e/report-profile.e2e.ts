import type { Page } from "@playwright/test";
import { axeInBothThemes } from "./axe";
import { consolePath, expect, seed, signedIn, test } from "./fixtures";

const { project, first, change, evicted, evicted_base } = seed.profiles;

const REPORTS = consolePath(project.slug, "reports");
const WHOLE_RUN = "Profile of the whole run";

const section = (page: Page) => page.getByRole("region", { name: "Profile" });
const graph = (page: Page) =>
	section(page).getByRole("application", { name: "Flame graph" });
const readout = (page: Page) => section(page).getByRole("status");
const table = (page: Page) =>
	page.getByRole("table", { name: /^Lines in report / });

/** Waits until neither the page nor its length has changed for a while. */
const still = async (page: Page) => {
	const read = () =>
		page.evaluate(() => [
			window.scrollY,
			document.documentElement.scrollHeight,
		]);
	let last: number[] = [];
	await expect
		.poll(
			async () => {
				const now = await read();
				const same = String(now) === String(last);
				last = now;
				return same;
			},
			{ intervals: [500] },
		)
		.toBe(true);
};

test.use({ storageState: signedIn(seed.member), timezoneId: "UTC" });

// Kills a base that is not the start point's profile, a worker or a file that
// does not load in the built console, and a link that opens above the section.
test("the pull request's link opens the profile against its start point's", async ({
	page,
}) => {
	await page.goto(`${REPORTS}/${change}#profile`);
	await expect(graph(page)).toBeInViewport();
	await expect(
		section(page).getByRole("heading", { name: WHOLE_RUN }),
	).toBeInViewport();
	const base = section(page).getByRole("link", { name: "main v1 2222222" });
	await expect(base).toBeVisible();
	await expect(readout(page)).toContainText(/, was /);
	await expect(table(page)).toHaveAttribute("aria-rowcount", /^3\d\d$/);

	await base.click();
	await expect(page.getByRole("heading", { level: 1 })).toHaveText(
		"main · ubuntu-latest",
	);
});

// Kills a zoom, a view, or a file that a reload or a copied link forgets, a
// page that moves at each zoom, and Back that leaves the report instead.
test("a link opens the same file, frame, and view", async ({ page }) => {
	await page.goto(`${REPORTS}/${change}#profile`);
	await expect(graph(page)).toBeVisible();
	const search = section(page).getByRole("searchbox");
	await search.fill("from_slice");
	await search.press("Enter");
	const top = () =>
		graph(page).evaluate((element) => element.getBoundingClientRect().top);
	let at = Number.NaN;
	await expect
		.poll(async () => {
			const last = at;
			at = await top();
			return at === last;
		})
		.toBe(true);
	await section(page)
		.getByRole("button", { name: "Zoom", exact: true })
		.click();
	await expect(page).toHaveURL(/[?&]frame=/);
	await section(page).getByText("Share", { exact: true }).click();
	await expect(page).toHaveURL(/[?&]compare=share/);
	expect(await top()).toBeCloseTo(at, 0);
	await expect(readout(page)).toContainText("from_slice");

	await page.reload();
	await expect(graph(page)).toBeInViewport();
	await expect(readout(page)).toContainText("from_slice");
	await expect(
		section(page).getByRole("radio", { name: "Share" }),
	).toBeChecked();
	await expect(
		section(page).getByRole("button", { name: "Zoom out" }),
	).toBeEnabled();

	await page.goBack();
	await expect(readout(page)).toContainText("All CPU time");
	await expect(page).toHaveURL(new RegExp(`/reports/${change}`));
});

// Kills a row that names no profile, an icon in words no reader hears, and
// words left out of the open row.
test("a row's icon and its open row lead to the profile", async ({ page }) => {
	await page.goto(`${REPORTS}/${change}`);
	const links = table(page).getByRole("link", { name: WHOLE_RUN });
	await links.first().click();
	await expect(graph(page)).toBeInViewport();
	await expect(page).toHaveURL(/#profile$/);

	await page.evaluate(() => window.scrollTo({ top: 0 }));
	await table(page)
		.getByRole("button", { name: /^Expand/ })
		.first()
		.click();
	await table(page)
		.getByText(WHOLE_RUN)
		.filter({ visible: true })
		.last()
		.click();
	await expect(graph(page)).toBeInViewport();
});

// Kills a job's own file that is drawn as the whole run's or that no reader can
// tell from its other iteration's, and a file that cannot be read left blank.
test("View draws the job's own files, and says why it cannot", async ({
	page,
}) => {
	await page.goto(`${REPORTS}/${change}`);
	const view = (name: string) =>
		page.getByRole("link", { name: `View ${name}`, exact: true });
	await view("out/parser.pprof, iteration 2").click();
	await expect(
		section(page).getByRole("heading", { name: "out/parser.pprof" }),
	).toBeInViewport();
	await expect(graph(page)).toBeVisible();
	await expect(section(page).getByRole("link")).toHaveCount(0);

	await view("out/notes.pprof, iteration 1").click();
	await expect(
		section(page).getByText("This profile is not a gzipped pprof file"),
	).toBeVisible();

	await view("profile.pprof").click();
	await expect(
		section(page).getByRole("heading", { name: WHOLE_RUN }),
	).toBeVisible();
	await expect(graph(page)).toBeVisible();
});

// Kills a page whose own scroll lets the later lines load, which push the graph
// off the screen, on a report that drew no profile before the click, and one
// that stays where it is after a press on the link while the page still scrolls.
for (const wait of [50, 400]) {
	test(`View holds the graph on the screen as the lines load, ${wait} ms on`, async ({
		page,
	}) => {
		// The job's own files alone, as on a report that Bencher took no profile of.
		await page.route(`**/reports/${change}?**`, async (route) => {
			const response = await route.fetch();
			const { profile: _, artifacts, ...report } = await response.json();
			await route.fulfill({
				response,
				json: {
					...report,
					artifacts: artifacts?.filter(
						(artifact: { profile?: boolean }) => !artifact.profile,
					),
				},
			});
		});
		await page.setViewportSize({ width: 1280, height: 900 });
		await page.goto(`${REPORTS}/${change}`);
		const view = page.getByRole("link", {
			name: "View out/parser.pprof, iteration 2",
		});
		await expect(view).toBeAttached();
		await expect(section(page)).toHaveCount(0);
		await view.evaluate((link) => link.scrollIntoView({ block: "center" }));
		await page.waitForTimeout(wait);
		// In one turn: lines that land between a press and its click move the link away.
		await view.evaluate((link: HTMLElement) => {
			window.scrollBy({ top: -1 });
			link.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
			link.click();
		});
		await expect(graph(page)).toBeVisible();
		await still(page);
		await expect(
			section(page).getByRole("heading", { name: "out/parser.pprof" }),
		).toBeInViewport();
		await expect(section(page)).toBeFocused();
	});
}

// Kills Back that opens a zoomed profile at the top of its report, though its
// link and a reload open it at the graph, and one that moves the page as it
// zooms out.
test("Back opens a zoomed profile again, and out of the zoom leaves the page", async ({
	page,
}) => {
	await page.goto(`${REPORTS}/${change}#profile`);
	await expect(graph(page)).toBeVisible();
	const search = section(page).getByRole("searchbox");
	await search.fill("from_slice");
	await search.press("Enter");
	await still(page);
	await page.mouse.move(640, 300);
	await page.mouse.wheel(0, -60);
	await still(page);
	const top = () => page.evaluate(() => window.scrollY);
	const before = await top();
	await section(page)
		.getByRole("button", { name: "Zoom", exact: true })
		.click();
	await expect(page).toHaveURL(/[?&]frame=/);
	expect(await top()).toBe(before);

	await section(page).getByRole("link", { name: "main v1 2222222" }).click();
	await expect(page.getByRole("heading", { level: 1 })).toHaveText(
		"main · ubuntu-latest",
	);
	await page.goBack();
	await expect(page).toHaveURL(/[?&]frame=/);
	// The link changes at once, and the report left draws a graph too.
	await expect(readout(page)).toContainText("from_slice");
	await expect(graph(page)).toBeInViewport();
	await still(page);
	await expect(
		section(page).getByRole("heading", { name: WHOLE_RUN }),
	).toBeInViewport();

	await page.goBack();
	await expect(readout(page)).toContainText("All CPU time");
	await expect(page).toHaveURL(/#profile$/);
	await still(page);
	expect(await top()).toBe(before);
});

for (const [name, report, text, drawn] of [
	["the first of a branch", first, "No earlier profile on this branch", true],
	["one whose base was evicted", evicted_base, "The base was evicted", true],
	["one that was evicted", evicted, "This profile was evicted", false],
] as const) {
	test(`${name} says so`, async ({ page }) => {
		await page.goto(`${REPORTS}/${report}#profile`);
		await expect(section(page).getByText(text)).toBeVisible();
		await expect(graph(page)).toHaveCount(drawn ? 1 : 0);
	});
}

// Kills a file that the reader has not asked for, on the first screen.
test("the files load once the reader comes near the profile", async ({
	page,
}) => {
	const files: string[] = [];
	page.on("request", (request) => {
		if (request.url().includes("/artifacts/")) {
			files.push(request.url());
		}
	});
	await page.goto(`${REPORTS}/${change}`);
	await expect(table(page)).toBeVisible();
	await expect(section(page)).toBeAttached();
	await page.waitForLoadState("networkidle");
	expect(files).toEqual([]);
	await section(page).scrollIntoViewIfNeeded();
	await expect.poll(() => files.length).toBe(2);
});

test.describe("on a phone", () => {
	test.use({ viewport: { width: 390, height: 844 }, hasTouch: true });

	test("the open row's words lead to a profile that fits the screen", async ({
		page,
	}) => {
		await page.goto(`${REPORTS}/${change}`);
		const links = table(page).getByRole("link", { name: WHOLE_RUN });
		await expect(table(page)).toBeVisible();
		await expect(links).toHaveCount(0);
		await table(page)
			.getByRole("button", { name: /^Expand/ })
			.first()
			.click();
		await links.first().click();
		await expect(graph(page)).toBeInViewport();
		expect(
			await page.evaluate(() => document.documentElement.scrollWidth),
		).toBe(390);
	});
});

test("axe finds nothing on a report with a profile", async ({ page }) => {
	await axeInBothThemes(page, `${REPORTS}/${change}#profile`, () =>
		expect(graph(page)).toBeInViewport(),
	);
});

test("axe finds nothing on a report with no profile to draw", async ({
	page,
}) => {
	await axeInBothThemes(page, `${REPORTS}/${evicted}#profile`, () =>
		expect(section(page).getByText("This profile was evicted")).toBeVisible(),
	);
});
