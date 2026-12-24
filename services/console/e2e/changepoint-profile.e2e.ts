import type { Page } from "@playwright/test";
import { axeInBothThemes } from "./axe";
import { consolePath, expect, seed, signedIn, test } from "./fixtures";

const { project, changepoints } = seed.profiles;

const pageOf = (changepoint: string, rest = "") =>
	`${consolePath(project.slug, "alerts/changepoints")}/${changepoint}${rest}`;
const section = (page: Page) => page.getByRole("region", { name: "Profile" });
const graph = (page: Page) =>
	section(page).getByRole("application", { name: "Flame graph" });
const readout = (page: Page) => section(page).getByRole("status");
const heading = (page: Page) => section(page).locator(".dm-section-head");
const WHOLE_RUN = "Profile of the whole run";
/** How far the page is scrolled, once it has stopped. */
const restingScroll = async (page: Page) => {
	let at = Number.NaN;
	await expect
		.poll(
			async () => {
				const last = at;
				at = await page.evaluate(() => window.scrollY);
				return at === last;
			},
			{ intervals: [150] },
		)
		.toBe(true);
	return at;
};

test.use({ storageState: signedIn(seed.member), timezoneId: "UTC" });

// Kills a diff of any 2 profiles but those around the step, a worker or a file
// that does not load in the built console, a side that leads to the other's
// report, and a page with a button that starts a job.
test("a changepoint's page draws the profile diff across its step", async ({
	page,
}) => {
	await page.goto(pageOf(changepoints.both));
	await expect(section(page)).toBeAttached();
	expect(await page.evaluate(() => window.scrollY)).toBe(0);
	await section(page).scrollIntoViewIfNeeded();
	await expect(graph(page)).toBeVisible();
	await expect(heading(page)).toHaveText(
		`${WHOLE_RUN}Beforev1 · 7777777Afterv2 · 8888888`,
	);
	await expect(readout(page)).toContainText(/, was /);
	await expect(page.getByRole("button", { name: /profile/i })).toHaveCount(0);

	await section(page).getByRole("link", { name: "v1 7777777" }).click();
	await expect(page.getByRole("heading", { level: 1 })).toHaveText(
		"nightly · ubuntu-latest",
	);
	await expect(page).toHaveURL(/\/reports\//);
	await expect(page.locator(".rp-crumbrun")).toContainText("7777777");
});

// Kills a zoom or a view that a reload or a copied link forgets, a page that
// scrolls at each zoom or view, a link that opens above the graph, and Back that
// leaves the changepoint instead of the zoom.
test("a link opens the same frame and view", async ({ page }) => {
	await page.goto(pageOf(changepoints.both, "?points=reports#profile"));
	await expect(graph(page)).toBeInViewport();
	const search = section(page).getByRole("searchbox");
	await search.fill("from_slice");
	await search.press("Enter");
	const scrolled = await restingScroll(page);
	expect(scrolled).toBeGreaterThan(0);
	await section(page)
		.getByRole("button", { name: "Zoom", exact: true })
		.click();
	await expect(page).toHaveURL(/[?&]frame=/);
	await section(page).getByText("Share", { exact: true }).click();
	await expect(page).toHaveURL(/points=reports&frame=.*&compare=share/);
	expect(await restingScroll(page)).toBe(scrolled);

	await page.reload();
	await expect(graph(page)).toBeInViewport();
	await expect(readout(page)).toContainText("from_slice");
	await expect(
		section(page).getByRole("radio", { name: "Share" }),
	).toBeChecked();

	await section(page).getByRole("link", { name: "v2 8888888" }).click();
	await expect(page).toHaveURL(/\/reports\//);
	await page.goBack();
	await expect(page).toHaveURL(/[?&]frame=/);
	await expect(graph(page)).toBeInViewport();
	await expect(readout(page)).toContainText("from_slice");
	await page.goBack();
	await expect(readout(page)).toContainText("All CPU time");
	await expect(page).toHaveURL(new RegExp(`/${changepoints.both}\\?`));
});

for (const [name, changepoint, text] of [
	["dismissed", changepoints.dismissed, "Beforev1 · 7777777Afterv2 · 8888888"],
	[
		"with another right after it",
		changepoints.before,
		"Beforev2 · 8888888No profile after the step",
	],
	[
		"at the first version of its branch",
		changepoints.after,
		"No profile before the stepAfterv0 · 6666666",
	],
	[
		"with an evicted profile after it",
		changepoints.evicted,
		"Beforev2 · 8888888The profile after the step was evicted",
	],
] as const) {
	test(`a changepoint ${name} says which profiles it has`, async ({ page }) => {
		await page.goto(pageOf(changepoint, "#profile"));
		await expect(graph(page)).toBeInViewport();
		await expect(heading(page)).toHaveText(`${WHOLE_RUN}${text}`);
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
	await page.setViewportSize({ width: 390, height: 320 });
	await page.goto(pageOf(changepoints.both));
	await expect(section(page)).toBeAttached();
	await page.waitForLoadState("networkidle");
	expect(files).toEqual([]);
	await section(page).scrollIntoViewIfNeeded();
	await expect.poll(() => files.length).toBe(2);
});

test.describe("on a phone", () => {
	test.use({ viewport: { width: 390, height: 844 }, hasTouch: true });

	test("both sides and the graph fit the screen", async ({ page }) => {
		await page.goto(pageOf(changepoints.both, "#profile"));
		await expect(graph(page)).toBeInViewport();
		await expect(section(page).getByRole("link")).toHaveCount(2);
		expect(
			await page.evaluate(() => document.documentElement.scrollWidth),
		).toBe(390);
	});
});

test("axe finds nothing on a changepoint with a profile diff, or with one side alone", async ({
	page,
}) => {
	for (const changepoint of [changepoints.both, changepoints.evicted]) {
		await axeInBothThemes(page, pageOf(changepoint, "#profile"), () =>
			expect(graph(page)).toBeInViewport(),
		);
	}
});
