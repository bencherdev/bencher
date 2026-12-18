import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { AXE_OPTIONS } from "../src/next/axe/checks";
import { THEME_KEY, expect, signedOut, test } from "./fixtures";

// A Concepts page, today under Explanation.
const CONCEPT = "/docs/explanation/thresholds/";
const API = "/docs/api/projects/thresholds/";
const HOME = "/docs/";
const DESKTOP = { width: 1440, height: 900 };
const PHONE = { width: 390, height: 844 };
const SECTIONS = ["Tutorial", "How To", "Explanation", "Reference", "API"];

const tabs = (page: Page) => page.getByRole("navigation", { name: "Docs" });
const sidebar = (page: Page, name = "Explanation") =>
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

type AxePage = ConstructorParameters<typeof AxeBuilder>[0]["page"];

const violations = async (page: Page) => {
	const { violations } = await new AxeBuilder({
		page: page as unknown as AxePage,
	})
		// Expressive Code's frames go with the components' layer.
		.exclude(".expressive-code")
		.options(AXE_OPTIONS)
		.analyze();
	return violations.map(
		(violation) =>
			`${violation.id}: ${violation.nodes.map((node) => node.target.join(" ")).join(", ")}`,
	);
};

test.use({ storageState: signedOut });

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
			tabs(page).getByRole("link", { name: "Explanation" }),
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
		await expect(sidebar(page, "API").locator(".dz-group")).toHaveText([
			"Run",
			"Organizations",
			"Projects",
			"Users",
			"Server",
		]);
		await expect(
			sidebar(page, "API").getByRole("link", { name: "Project Thresholds" }),
		).toHaveAttribute("aria-current", "page");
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
			await themed(page, "/docs/explanation/bare-metal/", theme);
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
		await page.addInitScript(() => {
			Object.defineProperty(window, "localStorage", {
				get() {
					throw new DOMException("denied", "SecurityError");
				},
			});
		});
		const errors: string[] = [];
		page.on("pageerror", (error) => errors.push(error.message));
		await page.goto(CONCEPT);
		await expect(
			page.locator("#public-bar").getByRole("link", { name: "Sign in" }),
		).toBeVisible();
		await expect(sidebar(page)).toBeVisible();
		expect(errors).toEqual([]);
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
		await expect(current).toHaveText("Erklärung");
		await expect(current).toHaveAttribute("href", /^\/de\/docs\/explanation\//);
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
		await expect(page.locator(".dz-rail .dz-group")).toHaveText([
			"Lauf",
			"Organisationen",
			"Projekte",
			"Benutzer",
			"Server",
		]);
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
		const nav = page.getByRole("dialog", { name: "Explanation" });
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

	// Kills a tab row or an API page wider than the phone.
	test("every docs layout fits the phone", async ({ page }) => {
		for (const path of [CONCEPT, API, HOME]) {
			await page.goto(path);
			expect(await overflow(page), path).toBeLessThanOrEqual(0);
		}
	});
});

// Kills a docs layout that axe finds a fault in, at either width, in either theme.
test.describe("axe", () => {
	for (const [size, viewport] of [
		["desktop", DESKTOP],
		["phone", PHONE],
	] as const) {
		test(`the docs layouts at ${size} pass axe in both themes`, async ({
			page,
		}) => {
			await page.setViewportSize(viewport);
			const found: string[] = [];
			for (const theme of ["dark", "light"]) {
				for (const path of [CONCEPT, API, HOME]) {
					await themed(page, path, theme);
					found.push(
						...(await violations(page)).map(
							(violation) => `${theme} ${path} ${violation}`,
						),
					);
				}
			}
			expect(found).toEqual([]);
		});
	}
});
