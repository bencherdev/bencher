import AxeBuilder from "@axe-core/playwright";
import type { Locator, Page } from "@playwright/test";
import { AXE_OPTIONS } from "../src/next/axe/checks";
import { THEME_KEY, expect, seed, signedIn, signedOut, test } from "./fixtures";
import { publicPath, twoLinesDrawn, twoRecentLines } from "./public";

const DOCS = "/docs/explanation/branches/";
const LEARN = "/learn/benchmarking/rust/criterion/";
const PHONE = { width: 390, height: 844 };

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

/** How far the bar or a control in it runs past the phone's edge, or past its own box. */
const overflow = (page: Page) =>
	bar(page)
		.locator(".bar")
		.evaluate((row) =>
			Math.max(
				row.scrollWidth - row.clientWidth,
				row.getBoundingClientRect().right - window.innerWidth,
				...[...row.querySelectorAll("a, button")]
					.filter((control) => control.checkVisibility())
					.map(
						(control) =>
							control.getBoundingClientRect().right - window.innerWidth,
					),
			),
		);

test.describe("signed out", () => {
	test.use({ storageState: signedOut });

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

	test.describe("on a phone", () => {
		test.use({ viewport: PHONE });

		// Kills a phone bar that keeps the site links in the bar, folds Sign up
		// into the menu, or runs past the phone's edge, and a menu
		// that leaves out a site link, GitHub, or the theme toggle.
		test("the bar holds the menu, Sign in, and Sign up, and the menu holds the rest", async ({
			page,
		}) => {
			await page.goto(DOCS);
			await page.waitForLoadState("networkidle");

			expect(await held(bar(page))).toEqual([
				"Bencher, home",
				"Search",
				"Menu",
				"Sign in",
				"Sign up",
			]);
			expect(await overflow(page)).toBe(0);

			await bar(page).getByRole("button", { name: "Menu" }).click();
			const menu = bar(page).locator("#site-menu");
			await expect(menu.getByRole("link", { name: "Docs" })).toBeVisible();
			await expect(menu.getByRole("link", { name: "Docs" })).toHaveAttribute(
				"aria-current",
				"page",
			);
			await expect(menu.getByRole("link", { name: "Explore" })).toBeVisible();
			await expect(menu.getByRole("link", { name: "Pricing" })).toBeVisible();
			await expect(menu.getByRole("link", { name: "GitHub" })).toBeVisible();
			const html = page.locator("html");
			const theme = await html.getAttribute("data-theme");
			await menu
				.getByRole("button", { name: "Switch between light and dark" })
				.click();
			await expect(html).toHaveAttribute(
				"data-theme",
				theme === "light" ? "dark" : "light",
			);
		});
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

	test.describe("on a phone", () => {
		test.use({ viewport: PHONE });

		// Kills a phone bar that drops Feedback or the avatar, or runs past the
		// phone's edge.
		test("the bar holds Feedback, the menu, and the avatar", async ({
			page,
		}) => {
			await page.goto("/pricing");
			await page.waitForLoadState("networkidle");

			expect(await held(bar(page))).toEqual([
				"Bencher, home",
				"Feedback",
				"Menu",
				"Account",
			]);
			expect(await overflow(page)).toBe(0);
		});
	});
});

// Kills a sign-in page that offers a way off it, and a frame drawn with
// anything but the wordmark and the theme toggle.
test.describe("the /auth frame", () => {
	test.use({ storageState: signedOut });

	for (const viewport of [{ width: 1280, height: 800 }, PHONE]) {
		test(`at ${viewport.width} px holds the wordmark and the theme toggle alone`, async ({
			page,
		}) => {
			await page.setViewportSize(viewport);
			await page.goto("/auth/login");
			await expect(page.getByRole("img", { name: "Bencher" })).toBeVisible();
			expect(await held(bar(page))).toEqual(["Switch between light and dark"]);
		});
	}
});

// Kills a public plot that keeps a bar of its own, a bar that asks a signed
// in reader to sign in or gives a signed out one Feedback, a Sign in that
// forgets the plot, and a plot whose own controls the bar breaks.
test.describe("the public plot", () => {
	// Its lines report near the real time.
	test.use({ freezeClock: false });

	for (const [who, state, controls] of [
		[
			"signed out",
			signedOut,
			{ wide: ["Sign in", "Sign up"], phone: ["Menu", "Sign in", "Sign up"] },
		],
		[
			"signed in",
			signedIn(seed.member),
			{ wide: ["Feedback", "Account"], phone: ["Feedback", "Menu", "Account"] },
		],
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
					...controls.wide,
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

			test.describe("on a phone", () => {
				test.use({ viewport: PHONE });

				test("holds the menu and the reader's controls, inside the phone", async ({
					page,
				}) => {
					await page.goto(publicPath(seed.projects.hashbrown.slug));
					await page.waitForLoadState("networkidle");
					expect(await held(bar(page))).toEqual([
						"Bencher, home",
						...controls.phone,
					]);
					expect(await overflow(page)).toBe(0);
					await bar(page).getByRole("button", { name: "Menu" }).click();
					await expect(
						bar(page)
							.locator("#site-menu")
							.getByRole("link", { name: "Explore" }),
					).toBeVisible();
				});
			});
		});
	}
});

type AxePage = ConstructorParameters<typeof AxeBuilder>[0]["page"];

/** axe's findings in the bar, with whatever it has open, once nothing in it moves. */
const barViolations = async (page: Page) => {
	await page.waitForFunction(() =>
		document
			.getAnimations()
			.every(
				(animation) =>
					animation.playState !== "running" ||
					!(animation.timeline instanceof DocumentTimeline),
			),
	);
	// The axe integration types `page` against its own copy of Playwright.
	const { violations } = await new AxeBuilder({
		page: page as unknown as AxePage,
	})
		.include("header.shell")
		// A classic page links a stylesheet from another origin, which axe would
		// fetch to read; the bar's own sheets are all on the console's origin.
		.options({ ...AXE_OPTIONS, preload: false })
		.analyze();
	return violations.map(
		(violation) =>
			`${violation.id}: ${violation.nodes.map((node) => node.target.join(" ")).join(", ")}`,
	);
};

// Kills a bar, its phone menu, or its Feedback dialog that axe finds a fault
// in, in either theme, at either width, for a reader signed in or not.
test.describe("axe", () => {
	const pages = [
		["a docs page", DOCS, true],
		["the public plot", publicPath(seed.projects.hashbrown.slug), true],
		["the /auth frame", "/auth/login", false],
	] as const;
	for (const [who, state] of [
		["signed out", signedOut],
		["signed in", signedIn(seed.member)],
	] as const) {
		test.describe(who, () => {
			test.use({ storageState: state });
			for (const [name, path, both] of pages) {
				if (who === "signed in" && !both) {
					continue;
				}
				for (const [size, viewport] of [
					["desktop", { width: 1280, height: 800 }],
					["phone", PHONE],
				] as const) {
					test(`${name}'s bar at ${size} passes axe in both themes`, async ({
						page,
					}) => {
						await page.setViewportSize(viewport);
						const found: string[] = [];
						for (const theme of ["dark", "light"]) {
							await page.goto(path);
							await page.evaluate(
								([key, value]) => localStorage.setItem(key, value),
								[THEME_KEY, theme] as const,
							);
							await page.reload();
							await page.waitForLoadState("networkidle");
							await expect(page.locator("html")).toHaveAttribute(
								"data-theme",
								theme,
							);
							const scan = async (state: string) =>
								found.push(
									...(await barViolations(page)).map(
										(violation) => `${theme} ${state} ${violation}`,
									),
								);
							await scan("closed");
							if (!both) {
								continue;
							}
							if (size === "phone") {
								await bar(page).getByRole("button", { name: "Menu" }).click();
								await expect(
									bar(page)
										.locator("#site-menu")
										.getByRole("link", { name: "Docs" }),
								).toBeVisible();
								await scan("menu open");
								await page.keyboard.press("Escape");
							}
							if (who === "signed in") {
								await bar(page)
									.getByRole("button", { name: "Feedback", exact: true })
									.click();
								await expect(
									page.getByRole("dialog", { name: "Send feedback" }),
								).toBeVisible();
								await scan("Feedback open");
								await page.keyboard.press("Escape");
							}
						}
						expect(found).toEqual([]);
					});
				}
			}
		});
	}
});
