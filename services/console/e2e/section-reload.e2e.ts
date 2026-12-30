import type { Page } from "@playwright/test";
import {
	consolePath,
	expect,
	restingScroll,
	seed,
	signedIn,
	tabRow,
	test,
} from "./fixtures";

const { project, change, changepoints } = seed.profiles;

const REPORT = `${consolePath(project.slug, "reports")}/${change}`;
const CHANGEPOINT = `${consolePath(project.slug, "alerts/changepoints")}/${changepoints.both}`;
const DATA = "**/v0/console/**";

const section = (page: Page) => page.getByRole("region", { name: "Profile" });
const profile = (page: Page) =>
	section(page).getByRole("heading", { name: "Profile of the whole run" });

/** Holds the fonts back, and with them the end of each load, until the call it returns. */
const holdLoads = async (page: Page) => {
	const { promise, resolve } = Promise.withResolvers<void>();
	await page.route("**/*.woff2", async (route) => {
		await promise;
		await route.continue();
	});
	return resolve;
};

test.use({ storageState: signedIn(seed.member), timezoneId: "UTC" });

// Kills a page that the browser takes from its profile, back to where a reload
// left it, once a slow font ends the load.
for (const path of [
	`${REPORT}#profile`,
	`${REPORT}?compare=share`,
	`${CHANGEPOINT}#profile`,
	`${CHANGEPOINT}?compare=share`,
]) {
	const [kind, named] = [
		path.startsWith(REPORT) ? "report" : "changepoint",
		path.includes("#") ? "fragment" : "search",
	];
	test(`a ${kind} whose ${named} names its profile stays there when a reload ends late`, async ({
		page,
	}) => {
		const endLoads = await holdLoads(page);
		// Its data never arrives, so the reader leaves it at its top.
		await page.route(DATA, () => {});
		await page.goto(path, { waitUntil: "domcontentloaded" });
		await page.unroute(DATA);
		await page.reload({ waitUntil: "commit" });
		await expect(profile(page)).toBeInViewport();
		endLoads();
		await page.waitForLoadState("load");
		await restingScroll(page);
		await expect(profile(page)).toBeInViewport();
	});
}

// Kills a page that a late load takes from its profile after the reader has used
// it: a setting that ends with a history entry replaced or a file downloaded,
// and one that stays on the entry before a zoom.
for (const [what, act] of [
	[
		"changes the profile's view",
		async (page: Page) => {
			await section(page).getByText("Share", { exact: true }).click();
			await expect(page).toHaveURL(/[?&]compare=share/);
		},
	],
	[
		"zooms the profile",
		async (page: Page) => {
			await section(page)
				.getByRole("application", { name: "Flame graph" })
				.dblclick({ position: { x: 60, y: 60 } });
			await expect(page).toHaveURL(/[?&]frame=/);
		},
	],
	[
		"downloads a file",
		async (page: Page) => {
			const download = page.waitForEvent("download");
			// A click by the test would first scroll the page up to the link.
			await page
				.getByRole("link", { name: /^Download / })
				.first()
				.dispatchEvent("click");
			await download;
		},
	],
] as const) {
	test(`a report stays at its profile when the reader ${what} before a reload ends`, async ({
		page,
	}) => {
		await page.goto(`${REPORT}#profile`);
		await expect(profile(page)).toBeInViewport();
		await page.evaluate(() => window.scrollTo({ top: 0 }));
		const endReload = await holdLoads(page);
		await page.reload({ waitUntil: "commit" });
		await expect(profile(page)).toBeInViewport();
		await act(page);
		endReload();
		await page.waitForLoadState("load");
		await restingScroll(page);
		await expect(profile(page)).toBeInViewport();
	});
}

// Kills a page that Back opens at its profile once the reader has scrolled away
// from it, by a setting that outlives a reload left before its end, or by one
// that Back gets too.
for (const [kind, path] of [
	["report", `${REPORT}#profile`],
	["changepoint", `${CHANGEPOINT}#profile`],
] as const) {
	test(`Back opens a ${kind} where the reader left it when no load ends in time`, async ({
		page,
	}) => {
		await page.goto(path);
		const endReload = await holdLoads(page);
		await page.reload({ waitUntil: "commit" });
		await expect(profile(page)).toBeInViewport();
		const opened = await restingScroll(page);
		await page.mouse.move(640, 300);
		await page.mouse.wheel(0, -400);
		await expect
			.poll(() => page.evaluate(() => window.scrollY))
			.toBeLessThan(opened);
		const left = await restingScroll(page);
		await page.goto(consolePath(project.slug, "settings"), {
			waitUntil: "commit",
		});
		endReload();
		await page.waitForLoadState("load");

		const endBack = await holdLoads(page);
		await page.goBack({ waitUntil: "commit" });
		await expect(profile(page)).toBeAttached();
		await restingScroll(page);
		endBack();
		await page.waitForLoadState("load");
		await expect.poll(() => restingScroll(page)).toBe(left);
	});
}

// Kills a reload whose setting goes on to the pages that the reader moves to
// before its end, each of which Back then opens at its top.
test("Back opens the list where the reader left it after a reload that ends late", async ({
	page,
}) => {
	// A click by the test would first scroll the page up to the tab.
	const open = (tab: string) =>
		tabRow(page).getByRole("link", { name: tab }).dispatchEvent("click");
	await page.setViewportSize({ width: 1280, height: 300 });
	await page.goto(`${REPORT}#profile`);
	const endReload = await holdLoads(page);
	await page.reload({ waitUntil: "commit" });
	await expect(profile(page)).toBeInViewport();
	await open("Runs");
	await expect(profile(page)).toHaveCount(0);
	await expect(page.getByRole("table")).toBeVisible();
	await restingScroll(page);
	await page.mouse.move(640, 200);
	// Until a reload ends, the browser forgets the first of a reader's scrolls,
	// and here each turn of the wheel is just one, where a reader's is many.
	for (const place of [75, 150]) {
		await page.mouse.wheel(0, 75);
		await expect.poll(() => page.evaluate(() => window.scrollY)).toBe(place);
	}
	const left = await restingScroll(page);
	await open("Settings");
	await expect(page).toHaveURL(/\/settings$/);
	await expect.poll(() => restingScroll(page)).toBe(0);
	endReload();
	await page.waitForLoadState("load");
	await page.goBack();
	await expect.poll(() => restingScroll(page)).toBe(left);
});

// Kills a page that leaves the browser free to scroll back once it has loaded,
// which can be after the page went to its section, a page that a reload always
// opens at its top, and one whose later visits do too.
for (const [name, path, during] of [
	["a report at its profile", `${REPORT}#profile`, "manual"],
	["a report at its warnings", `${REPORT}#warnings`, "manual"],
	["a report at a section it does not have", `${REPORT}#nothing`, "auto"],
	["a report", REPORT, "auto"],
	["a changepoint at its profile", `${CHANGEPOINT}#profile`, "manual"],
	["a changepoint", CHANGEPOINT, "auto"],
] as const) {
	test(`a reload of ${name} leaves the scroll restoration ${during}`, async ({
		page,
	}) => {
		await page.addInitScript(() =>
			document.addEventListener("DOMContentLoaded", () => {
				document.documentElement.dataset.parsed = history.scrollRestoration;
			}),
		);
		const html = page.locator("html");
		await page.goto(path);
		await expect(html).toHaveAttribute("data-parsed", "auto");
		await page.reload();
		await expect(html).toHaveAttribute("data-parsed", during);
		const now = () => page.evaluate(() => history.scrollRestoration);
		await expect.poll(now).toBe("auto");
		await page.evaluate(() => history.pushState(history.state, ""));
		expect(await now()).toBe("auto");
	});
}

// Kills a page that holds the setting where no event tells it of a move, so a
// history entry could keep it for good.
test("a browser without the Navigation API scrolls back as it did", async ({
	page,
}) => {
	await page.addInitScript(() => {
		Object.defineProperty(window, "navigation", { value: undefined });
		document.addEventListener("DOMContentLoaded", () => {
			document.documentElement.dataset.parsed = history.scrollRestoration;
		});
	});
	await page.goto(`${REPORT}#profile`);
	await page.reload();
	await expect(page.locator("html")).toHaveAttribute("data-parsed", "auto");
	await expect(profile(page)).toBeAttached();
});
