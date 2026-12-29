import type { Page } from "@playwright/test";
import {
	THEME_KEY,
	blockStorage,
	expect,
	restingScroll,
	signedOut,
	test,
} from "./fixtures";

// A Concepts page.
const CONCEPT = "/docs/concepts/thresholds/";
const API = "/docs/api/thresholds/";
const HOME = "/docs/";
const DESKTOP = { width: 1440, height: 900 };
const PHONE = { width: 390, height: 844 };
const SECTIONS = [
	"Get started",
	"Guides",
	"Concepts",
	"Harnesses",
	"Reference",
	"API",
	"Agents",
];

const tabs = (page: Page) => page.getByRole("navigation", { name: "Docs" });
const sidebar = (page: Page, name = "Concepts") =>
	page.locator(".dz-rail").and(page.getByRole("navigation", { name }));
const toc = (page: Page) =>
	page.locator(".dz-side").getByRole("navigation", { name: "On this page" });

/** How far the page runs past the screen's right edge. */
const overflow = (page: Page) =>
	page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);

const themed = async (page: Page, path: string, theme: string) => {
	await page.goto(path);
	await page.evaluate(([key, value]) => localStorage.setItem(key, value), [
		THEME_KEY,
		theme,
	] as const);
	await page.reload();
	await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
	await page.waitForLoadState("networkidle");
};

test.use({ storageState: signedOut });

// Kills a heading that a link leaves above the screen or under a bar that stays
// there, one that a reload takes away, and a scroll that a turn of the wheel on
// the way does not move.
for (const [name, viewport] of [
	["desktop", DESKTOP],
	["phone", PHONE],
] as const) {
	test(`on a ${name} a link lands at its heading, and the reader scrolls on from there`, async ({
		page,
	}) => {
		await page.setViewportSize(viewport);
		const heading = page.locator('[id="--threshold-metric-metric"]');
		const link = page.locator(
			'.dz-prose a[href$="#--threshold-metric-metric"]:not(:is(h1, h2, h3, h4) a)',
		);
		const lands = async () => {
			await expect(heading).toBeInViewport({ ratio: 1 });
			await restingScroll(page);
			const { top, shown } = await heading.evaluate((element) => {
				const { left, top, height } = element.getBoundingClientRect();
				const hit = document.elementFromPoint(left + 4, top + height / 2);
				return { top, shown: element.contains(hit) };
			});
			expect(top).toBeCloseTo(16, 0);
			expect(shown).toBe(true);
		};
		await page.goto("/docs/concepts/bencher-run/");
		await link.first().click();
		await expect(page).toHaveURL(`${CONCEPT}#--threshold-metric-metric`);
		await lands();
		await page.reload();
		await lands();

		await page.goto(CONCEPT);
		await link.first().click();
		await page.mouse.move(viewport.width / 2, 300);
		await page.mouse.wheel(0, 200);
		await expect
			.poll(() =>
				heading.evaluate((element) => element.getBoundingClientRect().top),
			)
			.toBeCloseTo(16 - 200, 0);
	});
}

test.describe("desktop", () => {
	test.use({ viewport: DESKTOP });

	// Kills a docs page that still loads Bulma or the classic navbar and footer,
	// a page with more than its one stylesheet, and a tab row that lost a
	// section or marks the wrong one.
	test("a Concepts page draws the tab row, its section's sidebar, and the table of contents, without Bulma", async ({
		page,
		request,
	}) => {
		const served = await (await request.get(CONCEPT)).text();
		expect(served).not.toMatch(/class="(?:navbar|columns|column|section)\b/);
		expect(served).not.toContain("site-footer");
		await page.goto(CONCEPT);
		expect(
			await page.evaluate(() =>
				[...document.styleSheets].flatMap((sheet) =>
					[...sheet.cssRules].flatMap((rule) =>
						rule instanceof CSSStyleRule &&
						/\.(?:navbar|columns|menu-list)\b/.test(rule.selectorText)
							? [rule.selectorText]
							: [],
					),
				),
			),
		).toEqual([]);
		await expect(tabs(page).getByRole("link")).toHaveText(SECTIONS);
		await expect(
			tabs(page).getByRole("link", { name: "Concepts" }),
		).toHaveAttribute("aria-current", "page");
		await expect(
			sidebar(page).getByRole("link", { name: "Thresholds & Alerts" }),
		).toHaveAttribute("aria-current", "page");
		await expect(
			page.getByRole("heading", { level: 1, name: "Thresholds & Alerts" }),
		).toBeVisible();
		await expect(
			toc(page).getByRole("link", { name: "Multiple Thresholds" }),
		).toHaveAttribute("href", "#multiple-thresholds");
		await expect(
			toc(page).getByRole("link", { name: "Suppressing Alerts" }),
		).toHaveClass(/\bsub\b/);
	});

	// Kills a sidebar or a table of contents that scrolls away with the page.
	test("the sidebar and the table of contents stay in view as the page scrolls", async ({
		page,
	}) => {
		await page.goto(CONCEPT);
		await page.mouse.wheel(0, 4000);
		await expect
			.poll(() => page.evaluate(() => window.scrollY))
			.toBeGreaterThan(3000);
		for (const column of [sidebar(page), toc(page)]) {
			const box = await column.boundingBox();
			expect(box?.y).toBeGreaterThanOrEqual(0);
			expect(box?.y).toBeLessThan(DESKTOP.height);
		}
	});

	// Kills a sidebar that ends under the window's edge until the page scrolls,
	// so its last entries stay out of reach.
	test("a long sidebar scrolls to its last entry before the page scrolls", async ({
		page,
	}) => {
		await page.goto("/docs/api/run/");
		const rail = sidebar(page, "API");
		await rail.evaluate((nav) => {
			nav.scrollTop = nav.scrollHeight;
		});
		await expect(
			rail.getByRole("link", { name: "Registry", exact: true }),
		).toBeInViewport({ ratio: 1 });
		expect(await page.evaluate(() => window.scrollY)).toBe(0);
	});

	// Kills a last entry that a reader reaches with Tab and cannot see.
	test("Tab brings a long sidebar's last entry into view", async ({ page }) => {
		await page.goto("/docs/api/run/");
		const rail = sidebar(page, "API");
		await rail
			.locator("summary")
			.last()
			.evaluate((group: HTMLElement) => {
				group.focus({ preventScroll: true });
			});
		await page.keyboard.press("Tab");
		const last = rail.getByRole("link", { name: "Registry", exact: true });
		await expect(last).toBeFocused();
		await expect(last).toBeInViewport({ ratio: 1 });
	});

	// Kills a sidebar that opens at its top on a page whose entry is further down.
	test("a long sidebar opens with the current page in view", async ({
		page,
	}) => {
		for (const path of [
			"/docs/api/registry/",
			"/docs/reference/cli/user/view/",
			"/docs/harnesses/web/lighthouse/",
		]) {
			await page.goto(path);
			const current = page.locator(".dz-rail [aria-current]");
			await expect(current, path).toBeInViewport({ ratio: 1 });
			expect(
				await page.locator(".dz-rail").evaluate((nav) => nav.scrollTop),
				path,
			).toBeGreaterThan(0);
			expect(await page.evaluate(() => window.scrollY), path).toBe(0);
		}
	});

	// Kills a column that leaves the window where the page starts or where it
	// ends, and a `--dz-head` that is not the height of what stands over the page.
	test("both columns stay inside the window wherever the page is scrolled", async ({
		page,
	}) => {
		for (const [width, height] of [
			[1440, 900],
			[1280, 600],
			// A 1920 by 1080 window at 200% zoom.
			[960, 540],
		] as const) {
			await page.setViewportSize({ width, height });
			for (const path of [
				"/docs/api/run/",
				"/docs/reference/cli/run/",
				"/docs/harnesses/rust/criterion/",
				CONCEPT,
				"/learn/benchmarking/rust/criterion/",
			]) {
				await page.goto(path);
				for (const at of [0, 0.5, 1]) {
					const columns = await page.evaluate((at) => {
						const page = document.documentElement;
						const end = page.scrollHeight - window.innerHeight;
						window.scrollTo({ top: end * at });
						return [
							...document.querySelectorAll<HTMLElement>(".dz-rail, .dz-side"),
						]
							.filter((column) => column.checkVisibility())
							.map((column) => {
								const { top, bottom } = column.getBoundingClientRect();
								const long = column.scrollHeight > column.clientHeight;
								return { top, bottom, long };
							});
					}, at);
					const where = `${path} ${width}x${height} at ${at}`;
					for (const { top, bottom, long } of columns) {
						expect(top, where).toBeGreaterThanOrEqual(0);
						expect(bottom, where).toBeLessThanOrEqual(height);
						if (at === 0 && long) {
							expect(Math.round(bottom), where).toBe(height - 16);
						}
					}
				}
			}
		}
	});

	// Kills a table of contents that never marks where the reader is, or marks two places.
	test("the table of contents marks the section on screen", async ({
		page,
	}) => {
		await page.goto(CONCEPT);
		await toc(page).getByRole("link", { name: "--thresholds-reset" }).click();
		await expect(
			toc(page).getByRole("link", { name: "--thresholds-reset" }),
		).toHaveAttribute("aria-current", "true");
		await expect(toc(page).locator('[aria-current="true"]')).toHaveCount(1);
	});

	// Kills an API page with a third column, and an API sidebar without its groups.
	test("an API page takes the width, with the API's groups in its sidebar", async ({
		page,
	}) => {
		await page.goto(API);
		await expect(tabs(page).getByRole("link", { name: "API" })).toHaveAttribute(
			"aria-current",
			"page",
		);
		await expect(page.locator(".dz-side")).toHaveCount(0);
		const groups = sidebar(page, "API").locator(".dz-fold > summary");
		await expect(groups.first()).toHaveText("Run");
		await expect(groups).toHaveCount(25);
		// The current group is open, its own page marked, and its operations listed by method.
		const current = sidebar(page, "API").locator(".dz-fold[open]");
		await expect(current).toHaveCount(1);
		await expect(current.locator("summary")).toHaveText("Thresholds");
		await expect(
			current.getByRole("link", { name: "Overview" }),
		).toHaveAttribute("aria-current", "page");
		await expect(
			current.getByRole("link", { name: /^GET List thresholds/ }),
		).toHaveAttribute("href", "/docs/api/thresholds/#proj-thresholds-get");
	});

	// Kills a docs home that marks a section current, or drops one from its map.
	test("the docs home maps every section, with no tab current", async ({
		page,
	}) => {
		await page.goto(HOME);
		await expect(tabs(page).locator('[aria-current="page"]')).toHaveCount(0);
		await expect(page.locator(".dz-mapcard h2")).toHaveText([
			...SECTIONS,
			"Learn",
		]);
		await expect(
			page.getByRole("link", { name: "Learn", exact: true }),
		).toHaveAttribute("href", "/learn/");
	});

	// Kills a page a keyboard cannot skip past its chrome into, and an API
	// operation whose CLI command has no name.
	test("a skip link leads into the page", async ({ page }) => {
		await page.goto(API);
		await page.keyboard.press("Tab");
		const skip = page.getByRole("link", { name: "Skip to content" });
		await expect(skip).toBeFocused();
		await expect(skip).toBeInViewport();
		await skip.press("Enter");
		await expect(page.locator("#dz-main")).toBeFocused();
		await expect(page.locator(".dz-op-cli").first()).toContainText(
			"Bencher CLI",
		);
	});

	// Kills a diagram that keeps Mermaid's own light colors on a dark page, its
	// labels drawn dark on dark, now that no Bulma theme paints it.
	test("a diagram follows the theme", async ({ page }) => {
		for (const theme of ["dark", "light"]) {
			await themed(page, "/docs/concepts/bare-metal/", theme);
			const colors = await page.evaluate(() => {
				const resolve = (token: string) => {
					const probe = document.createElement("span");
					probe.style.color = `var(${token})`;
					document.body.append(probe);
					const color = getComputedStyle(probe).color;
					probe.remove();
					return color;
				};
				const fill = (selector: string) => {
					const node = document.querySelector(`.mermaid-diagram ${selector}`);
					return node ? getComputedStyle(node).fill : "";
				};
				return {
					label: [fill(".messageText"), resolve("--color-text-secondary")],
					actor: [fill("rect.actor"), resolve("--color-background-card")],
				};
			});
			expect(colors.label[0], theme).toBe(colors.label[1]);
			expect(colors.actor[0], theme).toBe(colors.actor[1]);
		}
	});

	// Kills a docs page whose bar never draws, or that throws, when the
	// browser refuses its storage, as a private window or blocked site data does.
	test("a page draws its bar when the browser refuses its storage", async ({
		page,
	}) => {
		await blockStorage(page);
		await page.goto(CONCEPT);
		await expect(
			page.locator("#public-bar").getByRole("link", { name: "Sign in" }),
		).toBeVisible();
		await expect(sidebar(page)).toBeVisible();
	});

	// Kills a page in another locale whose tabs and sidebar fall back to English.
	test("a page in another locale draws its chrome in that locale", async ({
		page,
	}) => {
		await page.goto(`/de${CONCEPT}`);
		await expect(page.locator("html")).toHaveAttribute("lang", "de");
		const current = page
			.getByRole("navigation", { name: "Dokumentation" })
			.locator('[aria-current="page"]');
		await expect(current).toHaveText("Konzepte");
		await expect(current).toHaveAttribute("href", /^\/de\/docs\/concepts\//);
		await expect(
			page.locator(".dz-side").getByRole("navigation", {
				name: "Auf dieser Seite",
			}),
		).toBeVisible();
		await expect(
			page
				.getByRole("heading", { name: "Mehrere Schwellenwerte" })
				.getByRole("link"),
		).toHaveAccessibleName("Link zu diesem Abschnitt");
		await expect(page.locator(".dz-group")).toHaveCount(0);
		await page.goto(`/de${API}`);
		await expect(
			page.locator(".dz-rail .dz-fold[open]").getByRole("link", {
				name: "Übersicht",
			}),
		).toHaveAttribute("href", "/de/docs/api/thresholds/");
	});
});

test.describe("phone", () => {
	test.use({ viewport: PHONE });

	// Kills a phone page that keeps the sidebar or the table of contents beside
	// the prose, a page row that cannot open either, and a page wider than the phone.
	test("the sidebar and the table of contents fold into the page row", async ({
		page,
	}) => {
		await page.goto(CONCEPT);
		await expect(sidebar(page)).toBeHidden();
		await expect(page.locator(".dz-side")).toBeHidden();
		expect(await overflow(page)).toBeLessThanOrEqual(0);

		await page.getByRole("button", { name: "Thresholds & Alerts" }).click();
		const nav = page.getByRole("dialog", { name: "Concepts" });
		await expect(nav).toBeVisible();
		await expect(
			nav.getByRole("link", { name: "Thresholds & Alerts" }),
		).toHaveAttribute("aria-current", "page");
		await nav.getByRole("button", { name: "Done" }).click();
		await expect(nav).toBeHidden();

		await page.getByRole("button", { name: "On this page" }).click();
		const contents = page.getByRole("dialog", { name: "On this page" });
		await contents.getByRole("link", { name: "--thresholds-reset" }).click();
		await expect(contents).toBeHidden();
		await expect(page).toHaveURL(/#--thresholds-reset$/);
		await expect(
			page.getByRole("heading", { name: "--thresholds-reset" }),
		).toBeInViewport();
	});

	// Kills a tab row that opens at its start, with the reader's section off the screen.
	test("the tab row opens at the current section", async ({ page }) => {
		await page.goto(HOME);
		const hrefs = await tabs(page)
			.getByRole("link")
			.evaluateAll((links) => links.map((link) => link.getAttribute("href")));
		expect(hrefs).toHaveLength(SECTIONS.length);
		for (const href of hrefs) {
			await page.goto(href ?? "");
			await expect(
				tabs(page).locator('[aria-current="page"]'),
				href ?? "",
				// The row clips the 1px of the tab's underline below it.
			).toBeInViewport({ ratio: 0.95 });
		}
	});

	// Kills a tab row, an API page, or the longest row of page actions wider than the phone.
	test("every docs layout fits the phone", async ({ page }) => {
		for (const path of [CONCEPT, API, HOME, "/pt/docs/guides/"]) {
			await page.goto(path);
			expect(await overflow(page), path).toBeLessThanOrEqual(0);
		}
	});
});
