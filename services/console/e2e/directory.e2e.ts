import type { Page } from "@playwright/test";
import { axeInBothThemes } from "./axe";
import { expect, signedOut, test } from "./fixtures";

const EXPLORE = "/explore/";
const DESKTOP = { width: 1440, height: 900 };
const PHONE = { width: 390, height: 844 };

test.use({ storageState: signedOut, viewport: DESKTOP });

const cards = (page: Page) => page.locator(".dir-card:visible");
const card = (page: Page, name: string) =>
	cards(page).filter({
		has: page.getByRole("link", { name, exact: true }),
	});
const names = (page: Page) => page.locator(".dir-card:visible h2 a");
const chip = (page: Page, name: string) =>
	page
		.getByRole("group", { name: "Category" })
		.getByRole("button", { name: new RegExp(`^${name} \\d+$`) });

/** How many cards stand side by side at the top, and whether the page scrolls sideways. */
const layoutOf = (page: Page) =>
	page.evaluate(() => {
		const tops = [...document.querySelectorAll(".dir-card")].map(
			(card) => card.getBoundingClientRect().top,
		);
		return {
			across: tops.filter((top) => top === tops[0]).length,
			sideways: document.documentElement.scrollWidth > window.innerWidth,
		};
	});

// Kills a grid that keeps its columns where they no longer fit, and a card that
// pushes the page wider than the screen.
test("the cards stand 3, 2, 2, and 1 across", async ({ page }) => {
	await page.goto(EXPLORE);
	for (const [width, across] of [
		[1440, 3],
		[1024, 2],
		[768, 2],
		[390, 1],
	] as const) {
		await page.setViewportSize({ width, height: 900 });
		expect(await layoutOf(page), `${width} px`).toEqual({
			across,
			sideways: false,
		});
	}
});

// Kills a plot that takes the press meant for its card, and a card that covers
// the link to its repository.
test("the whole card opens its plot, and the stars its repository", async ({
	page,
}) => {
	await page.goto(EXPLORE);
	const git = card(page, "git/git");
	await expect(
		git.getByRole("link", { name: "git/git", exact: true }),
	).toHaveAttribute("href", /^\/perf\/git\?branches=.+&window=12w$/);
	const under = (selector: string) =>
		git.locator(selector).evaluate((element) => {
			const { left, top, width, height } = element.getBoundingClientRect();
			return document
				.elementFromPoint(left + width / 2, top + height / 2)
				?.closest("a")
				?.getAttribute("href");
		});
	expect(await under(".dir-plot")).toMatch(/^\/perf\/git\?/);
	expect(await under(".dir-stars")).toBe("https://github.com/git/git");
});

// Kills a page whose bar a keyboard has to cross to reach the cards.
test("the first Tab skips to the cards", async ({ page }) => {
	await page.goto(EXPLORE);
	await page.keyboard.press("Tab");
	const skip = page.getByRole("link", { name: "Skip to content" });
	await expect(skip).toBeFocused();
	await expect(skip).toBeInViewport();
	await page.keyboard.press("Enter");
	await expect(page.getByRole("main")).toBeFocused();
});

// Kills a page whose script the build leaves out, a search that finds nothing
// with no way back, and a sort that moves no card.
test("the search, the chips, and the sort work", async ({ page }) => {
	await page.goto(EXPLORE);
	const all = await cards(page).count();
	expect(all).toBeGreaterThan(30);

	await page.getByRole("searchbox", { name: "Search projects" }).fill("tls");
	await expect(card(page, "rustls/rustls")).toBeVisible();
	await expect.poll(() => cards(page).count()).toBeLessThan(5);
	await page.getByRole("searchbox", { name: "Search projects" }).fill("zzzz");
	await expect(cards(page)).toHaveCount(0);
	await page.getByRole("button", { name: "Clear" }).click();
	await expect(cards(page)).toHaveCount(all);

	await chip(page, "Databases").click();
	await expect(chip(page, "Databases")).toHaveAttribute("aria-pressed", "true");
	await expect(chip(page, "Databases")).toHaveText(
		new RegExp(` ${await cards(page).count()}$`),
	);
	await chip(page, "All").click();
	await expect(cards(page)).toHaveCount(all);

	const byStars = await names(page).allTextContents();
	await page.getByLabel("Sort").selectOption("Runs");
	await expect.poll(() => names(page).allTextContents()).not.toEqual(byStars);
	await page.getByLabel("Sort").selectOption("Stars");
	await expect.poll(() => names(page).allTextContents()).toEqual(byStars);
});

test.describe("at the real time", () => {
	test.use({ freezeClock: false });

	// Kills a card whose last run stays a date, or reads as a time to come.
	test("each last run reads as how long ago it was", async ({ page }) => {
		await page.goto(EXPLORE);
		for (const said of await page.locator(".dir-card time").allTextContents()) {
			expect(said).toMatch(/^(today|yesterday|\d+ (days|weeks) ago)$/);
		}
		await expect(page.locator(".dir-card time").first()).toBeVisible();
	});
});

// Kills a date that shows before it turns into how long ago it was, and so moves.
test("no last run shows as a date first", async ({ page }) => {
	await page.route(`**${EXPLORE}`, async (route) => {
		const response = await route.fetch();
		const html = await response.text();
		const painter = html.indexOf("RelativeTimeFormat");
		expect(painter).toBeGreaterThan(0);
		await route.fulfill({
			response,
			body: html.slice(0, html.lastIndexOf("<script", painter)),
		});
	});
	await page.goto(EXPLORE);
	await expect(cards(page).first()).toBeVisible();
	await expect(page.locator(".dir-card time").first()).toHaveCSS(
		"visibility",
		"hidden",
	);
});

// Kills a visit that tells GitHub or a font's host about its reader, and a
// picture that does not load.
test("every file comes from the site itself", async ({ page }) => {
	const elsewhere: string[] = [];
	page.on("request", (request) => {
		const { hostname } = new URL(request.url());
		if (/github|amazonaws|jsdelivr|fontawesome|gstatic/.test(hostname)) {
			elsewhere.push(request.url());
		}
	});
	await page.goto(EXPLORE);
	await page.locator(".dir-add").scrollIntoViewIfNeeded();
	await page.waitForLoadState("networkidle");
	for (const picture of await page.locator(".dir-picture img").all()) {
		await picture.scrollIntoViewIfNeeded();
		await expect
			.poll(() => picture.evaluate((img: HTMLImageElement) => img.naturalWidth))
			.toBe(128);
	}
	expect(elsewhere).toEqual([]);
});

// Kills a contrast, a name, or a landmark that axe faults, in either theme or
// on a phone, with the cards or with none.
test("axe finds no fault in the directory", async ({ page }) => {
	const drawn = async () => {
		await expect(cards(page).first()).toBeVisible();
	};
	await axeInBothThemes(page, EXPLORE, drawn);
	await axeInBothThemes(
		page,
		EXPLORE,
		() => expect(page.getByRole("button", { name: "Clear" })).toBeVisible(),
		() => page.getByRole("searchbox", { name: "Search projects" }).fill("zzzz"),
	);
});

test.describe("with no script", () => {
	test.use({ javaScriptEnabled: false });

	// Kills a page that a script has to draw, controls that do nothing, and a
	// last run that says nothing.
	for (const [size, viewport] of [
		["desktop", DESKTOP],
		["phone", PHONE],
	] as const) {
		test(`every card shows and no control does, on a ${size}`, async ({
			page,
		}) => {
			await page.setViewportSize(viewport);
			await page.goto(EXPLORE);
			expect(await cards(page).count()).toBeGreaterThan(30);
			await expect(names(page).first()).toHaveText("git/git");
			await expect(page.getByRole("searchbox")).toBeHidden();
			await expect(page.getByLabel("Sort")).toBeHidden();
			await expect(page.locator("#dir-chips")).toBeHidden();
			await expect(page.locator(".dir-card time").first()).toHaveText(
				/^[A-Z][a-z]{2} \d{1,2}, 20\d\d$/,
			);
			await expect(page.locator(".dir-card time").first()).toBeVisible();
		});
	}
});
