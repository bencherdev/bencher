import type { Locator, Page } from "@playwright/test";
import { THEME_KEY, expect, seed, signedIn, signedOut, test } from "./fixtures";
import { publicPath, twoLinesDrawn, twoRecentLines } from "./public";

const DOCS = "/docs/concepts/branches/";
const LEARN = "/learn/benchmarking/rust/criterion/";

const bar = (page: Page) => page.getByRole("banner");

/** Each control the bar shows, by its name, in order. */
const held = (bar: Locator) =>
	bar
		.locator(".bar a, .bar button")
		.evaluateAll((controls) =>
			controls
				.filter(
					(control) =>
						control instanceof HTMLElement &&
						control.checkVisibility() &&
						!control.closest("[popover]"),
				)
				.map(
					(control) =>
						control.getAttribute("aria-label") ??
						(control.textContent ?? "").trim(),
				),
		);

test.describe("signed out", () => {
	test.use({ storageState: signedOut });

	// Kills a site link that breaks inside its word on a tablet, and a bar
	// that pushes the page past the tablet's edge to keep it whole.
	test("a docs page's site links stay on one line on a tablet", async ({
		page,
	}) => {
		await page.setViewportSize({ width: 768, height: 1024 });
		await page.goto(DOCS);
		const lines = await page.locator(".sitelinks a").evaluateAll((links) =>
			links.map((link) => {
				const range = document.createRange();
				range.selectNodeContents(link);
				return range.getClientRects().length;
			}),
		);
		expect(lines).toEqual([1, 1, 1]);
		expect(
			await page.evaluate(
				() => document.documentElement.scrollWidth - window.innerWidth,
			),
		).toBeLessThanOrEqual(0);
	});

	// Kills a public page that keeps the classic navbar, a bar that drops a
	// site link, GitHub, the theme toggle, or Sign up, a Docs link not marked
	// current on a docs page, and a bar its own script redraws differently.
	test("a docs page's bar holds the site links, GitHub, the theme toggle, Sign in, and Sign up", async ({
		page,
		request,
	}) => {
		const served = await (await request.get(DOCS)).text();
		expect(served).not.toContain('class="navbar"');
		await page.goto(DOCS);
		await page.waitForLoadState("networkidle");

		expect(await held(bar(page))).toEqual([
			"Bencher, home",
			"Docs",
			"Explore",
			"Pricing",
			"Search",
			"GitHub",
			"Switch between light and dark",
			"Sign in",
			"Sign up",
		]);
		await expect(
			bar(page).getByRole("navigation", { name: "Site" }).getByRole("link", {
				name: "Docs",
			}),
		).toHaveAttribute("aria-current", "page");
		await expect(page.locator(".navbar")).toHaveCount(0);
	});

	// Kills a learn post with a site link marked current, and a page below the
	// bar that lost its content.
	test("a learn post marks no site link current and keeps its content", async ({
		page,
	}) => {
		await page.goto(LEARN);
		await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
		await expect(bar(page).locator('[aria-current="page"]')).toHaveCount(0);
		await expect(
			bar(page).getByRole("link", { name: "Sign up" }),
		).toBeVisible();
	});

	// Kills a Docs link that leaves a translated page for the English docs, as
	// served or once the bar's script draws it again, and one that leaves English
	// on a page in no other language.
	test("Docs leads to the docs in the page's own language", async ({
		page,
	}) => {
		for (const [path, docs] of [
			[`/de${DOCS}`, "/de/docs/"],
			[`/de${LEARN}`, "/de/docs/"],
			[DOCS, "/docs/"],
			["/pricing", "/docs/"],
		] as const) {
			await page.goto(path);
			await page.waitForLoadState("networkidle");
			await expect(
				bar(page)
					.getByRole("navigation", { name: "Site" })
					.getByRole("link", { name: "Docs" }),
				path,
			).toHaveAttribute("href", docs);
		}
	});

	// Kills a theme the bar and the page below it disagree on, a toggle that
	// forgets the choice, and a wordmark that keeps the other theme's colors.
	test("the theme toggle switches the bar and the page, and keeps the choice", async ({
		page,
	}) => {
		await page.emulateMedia({ colorScheme: "dark" });
		const html = page.locator("html");
		const wordmark = bar(page).locator(".brand img:visible");
		await page.goto("/pricing");
		await expect(html).toHaveAttribute("data-theme", "dark");
		await expect(wordmark).toHaveAttribute("src", "/wordmark-dark.svg");
		await page.waitForLoadState("networkidle");

		// The classic page paints its background on the root, under the bar.
		const background = () =>
			page.evaluate(
				() => getComputedStyle(document.documentElement).backgroundColor,
			);
		const before = await background();
		await bar(page)
			.getByRole("button", { name: "Switch between light and dark" })
			.click();
		await expect(html).toHaveAttribute("data-theme", "light");
		await expect(wordmark).toHaveAttribute("src", "/wordmark-light.svg");
		expect(
			await page.evaluate((key) => localStorage.getItem(key), THEME_KEY),
		).toBe("light");
		await expect.poll(background).not.toBe(before);

		await page.goto(DOCS);
		await expect(html).toHaveAttribute("data-theme", "light");
		await expect(wordmark).toHaveAttribute("src", "/wordmark-light.svg");
	});
});

test.describe("signed in", () => {
	test.use({ storageState: signedIn(seed.member) });

	// Kills a bar that still asks a signed in reader to sign in, or has no
	// avatar or Feedback for them, before its script runs or after.
	test("a docs page's bar holds Feedback and the avatar in place of Sign in and Sign up", async ({
		page,
	}) => {
		await page.goto(DOCS);
		await expect(bar(page).getByRole("link", { name: "Sign in" })).toBeHidden();
		await page.waitForLoadState("networkidle");

		expect(await held(bar(page))).toEqual([
			"Bencher, home",
			"Docs",
			"Explore",
			"Pricing",
			"Search",
			"GitHub",
			"Switch between light and dark",
			"Feedback",
			"Account",
		]);
	});

	// Kills an avatar that leads anywhere but the reader's console.
	test("the avatar opens the console", async ({ page }) => {
		await page.goto("/pricing");
		await bar(page).getByRole("link", { name: "Account" }).click();
		await expect(page).toHaveURL(/\/console\//);
		await expect(
			page.getByRole("banner").getByRole("button", { name: "Account" }),
		).toBeVisible();
	});

	// Kills a Feedback control that opens nothing over a classic page.
	test("Feedback opens its dialog over a classic page", async ({ page }) => {
		await page.goto(LEARN);
		await bar(page)
			.getByRole("button", { name: "Feedback", exact: true })
			.click();
		const dialog = page.getByRole("dialog", { name: "Send feedback" });
		await expect(dialog).toBeVisible();
		await expect(
			dialog.getByRole("textbox", { name: "Message" }),
		).toBeVisible();
	});
});

// Kills a public plot that keeps a bar of its own, a bar that asks a signed
// in reader to sign in or gives a signed out one Feedback, a Sign in that
// forgets the plot, and a plot whose own controls the bar breaks.
test.describe("the public plot", () => {
	// Its lines report near the real time.
	test.use({ freezeClock: false });

	for (const [who, state, controls] of [
		["signed out", signedOut, ["Sign in", "Sign up"]],
		["signed in", signedIn(seed.member), ["Feedback", "Account"]],
	] as const) {
		test.describe(who, () => {
			test.use({ storageState: state });

			test("at desktop, holds the public bar over the plot's own controls", async ({
				page,
				request,
			}) => {
				const { project, search } = await twoRecentLines(request);
				await page.goto(publicPath(project.slug, search));
				await twoLinesDrawn(page);
				await page.waitForLoadState("networkidle");
				expect(await held(bar(page))).toEqual([
					"Bencher, home",
					"Docs",
					"Explore",
					"Pricing",
					"GitHub",
					"Switch between light and dark",
					...controls,
				]);
				if (who === "signed out") {
					const here = new URL(page.url());
					await expect(
						bar(page).getByRole("link", { name: "Sign in" }),
					).toHaveAttribute(
						"href",
						`/auth/login?${new URLSearchParams({
							back: Buffer.from(here.pathname + here.search).toString("base64"),
						})}`,
					);
				}
				await page
					.getByRole("radiogroup", { name: "X axis" })
					.getByText("Version")
					.click();
				await expect(page).toHaveURL(/x_axis=version/);
				await twoLinesDrawn(page);
			});
		});
	}
});
