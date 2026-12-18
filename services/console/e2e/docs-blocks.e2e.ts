import AxeBuilder from "@axe-core/playwright";
import type { Locator, Page } from "@playwright/test";
import { AXE_OPTIONS } from "../src/next/axe/checks";
import {
	THEME_KEY,
	VERSION_KEY,
	expect,
	seed,
	signedIn,
	signedOut,
	test,
} from "./fixtures";

const CONCEPT = "/docs/concepts/thresholds/";
const GUIDE = "/docs/guides/github-actions/";
const QUICKSTART = "/docs/start/bencher-cloud/";
const SELF_HOSTED = "/docs/start/bencher-self-hosted/";
const CLAIM = "/docs/guides/claim/";
const CONFIG = "/docs/reference/server-config/";
const LEARN = "/learn/benchmarking/rust/criterion/";
const SAMPLE = "project-abc4567-wxyz123456789";
const LOCALES = ["", "/de", "/es", "/fr", "/ja", "/ko", "/pt", "/ru", "/zh"];
const PHONE = { width: 390, height: 844 };
const { hashbrown } = seed.projects;

const prose = (page: Page) => page.locator(".dz-prose");
const firstBlock = (page: Page) => prose(page).locator(".dz-code").first();
/** The OS tabs of each code block on the page, by the tab each has selected. */
const osTabs = (page: Page) =>
	page
		.locator('[data-tabs="os"] [role="tab"][aria-selected="true"]')
		.allTextContents();

const token = (page: Page, name: string) =>
	page.evaluate((name) => {
		const probe = document.createElement("span");
		probe.style.color = `var(${name})`;
		document.body.append(probe);
		const color = getComputedStyle(probe).color;
		probe.remove();
		return color;
	}, name);

const themed = async (page: Page, path: string, theme: string) => {
	await page.goto(path);
	await page.evaluate(([key, value]) => localStorage.setItem(key, value), [
		THEME_KEY,
		theme,
	] as const);
	await page.reload();
	await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
};

test.describe("signed out", () => {
	test.use({ storageState: signedOut });

	// Kills a docs page that still draws Expressive Code, loads a second
	// stylesheet for it, or colors code with anything but the theme's tokens.
	test("code follows the theme through its tokens, on the page's one stylesheet", async ({
		page,
	}) => {
		for (const theme of ["dark", "light"]) {
			await themed(page, CONCEPT, theme);
			await expect(page.locator(".expressive-code")).toHaveCount(0);
			expect(
				await page.evaluate(
					() =>
						[...document.styleSheets].filter(
							(sheet) => sheet.href?.startsWith(location.origin) ?? false,
						).length,
				),
			).toBe(1);
			const flag = firstBlock(page)
				.locator("span", { hasText: /^\s?--threshold-measure$/ })
				.first();
			await expect(flag).toHaveCSS(
				"color",
				await token(page, "--color-text-blue"),
			);
			await expect(firstBlock(page)).toHaveCSS(
				"background-color",
				await token(page, "--color-syntax-background"),
			);
		}
	});

	// Kills a copy control that copies nothing, copies the other tab's code, or never says so.
	test("a code block's copy control copies the code shown", async ({
		page,
		context,
	}) => {
		await context.grantPermissions(["clipboard-read", "clipboard-write"]);
		await page.goto(CONCEPT);
		const block = firstBlock(page);
		await block.getByRole("button", { name: "Copy" }).click();
		await expect(block.getByRole("button", { name: "Copied" })).toBeVisible();
		const copied = await page.evaluate(() => navigator.clipboard.readText());
		expect(copied).toBe(await block.locator("pre").textContent());
		expect(copied).toContain("--threshold-measure latency");

		await page.goto(QUICKSTART);
		const tabbed = page.locator('[data-tabs="os"]').nth(1);
		await tabbed.getByRole("tab", { name: "Windows" }).click();
		await tabbed.getByRole("button", { name: "Copy" }).click();
		expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
			await tabbed.locator('[role="tabpanel"]:not([hidden]) pre').textContent(),
		);
	});

	// Kills a copy control or a tab named in English on another locale's page,
	// on a fenced block and on a tabbed one.
	test("a code block's copy control speaks the page's language", async ({
		page,
		context,
	}) => {
		await context.grantPermissions(["clipboard-read", "clipboard-write"]);
		await page.goto(`/de${QUICKSTART}`);
		const fenced = prose(page).locator(".dz-code:not([data-tabs])").first();
		const tabbed = prose(page).locator("[data-tabs]").first();
		for (const block of [fenced, tabbed]) {
			await expect(
				block.getByRole("button", { name: "Kopieren" }),
			).toBeVisible();
		}
		await fenced.getByRole("button", { name: "Kopieren" }).click();
		await expect(fenced.getByRole("button", { name: "Kopiert" })).toBeVisible();
		await expect(
			page.getByRole("tab", { name: "Linux, Mac und Unix" }).first(),
		).toBeAttached();
	});

	// Kills an OS choice that the next page forgets, and a page that shows two
	// systems' commands at once.
	test("the reader's OS tab follows them across pages", async ({ page }) => {
		await page.goto(QUICKSTART);
		const tabs = await osTabs(page);
		expect(tabs.length).toBeGreaterThan(1);
		await page
			.locator('[data-tabs="os"]')
			.nth(1)
			.getByRole("tab", { name: "Windows" })
			.click();
		for (const selected of await osTabs(page)) {
			expect(selected).toBe("Windows");
		}
		await page.goto(SELF_HOSTED);
		const after = await osTabs(page);
		expect(after.length).toBeGreaterThan(0);
		for (const selected of after) {
			expect(selected).toBe("Windows");
		}
		for (const block of await page.locator('[data-tabs="os"]').all()) {
			await expect(
				block.locator('[role="tabpanel"]:not([hidden])'),
			).toHaveCount(1);
		}
	});

	// Kills a quickstart whose command ignores the reader's harness, or forgets it.
	test("the quickstart's command follows the harness the reader picks", async ({
		page,
	}) => {
		await page.goto(QUICKSTART);
		const run = page.locator("[data-adapter-group]").nth(1);
		await expect(run.locator("pre:visible").first()).toContainText(
			"bencher mock",
		);
		await page.getByRole("button", { name: "Criterion", exact: true }).click();
		await expect(
			page.getByRole("button", { name: "Criterion", exact: true }),
		).toHaveAttribute("aria-pressed", "true");
		await expect(run.locator("pre:visible").first()).toContainText(
			"cargo bench",
		);
		await page.reload();
		await expect(run.locator("pre:visible").first()).toContainText(
			"cargo bench",
		);
		await page.getByRole("button", { name: "Clear" }).click();
		await expect(run.locator("pre:visible").first()).toContainText(
			"bencher mock",
		);
	});

	// Kills a picker whose cards another page's rules lay out: a harness's button
	// drawn over the next card, or a page that scrolls sideways.
	test("the harness picker keeps each button in its card", async ({ page }) => {
		for (const path of [QUICKSTART, SELF_HOSTED]) {
			for (const width of [390, 820, 1280]) {
				await page.setViewportSize({ width, height: 900 });
				await page.goto(path);
				const picker = page.locator(".dz-harness");
				await expect(picker.first()).toBeVisible();
				const out = await picker.evaluateAll((cards) =>
					cards.flatMap((card) => {
						const box = card.getBoundingClientRect();
						return [...card.querySelectorAll("button")]
							.filter((button) => {
								const at = button.getBoundingClientRect();
								return at.left < box.left - 1 || at.right > box.right + 1;
							})
							.map((button) => button.textContent);
					}),
				);
				expect(out, `${path} ${width}`).toEqual([]);
				expect(
					await page.evaluate(
						() => document.documentElement.scrollWidth - innerWidth,
					),
					`${path} ${width}`,
				).toBeLessThanOrEqual(0);
			}
		}
	});

	// Kills a callout left a quote with its 🐰, a warning drawn as a tip, and
	// closers without their forms.
	test("the callouts and the closers", async ({ page }) => {
		await page.goto(CONCEPT);
		const tip = prose(page).locator('.dz-callout[data-form="tip"]').first();
		await expect(tip.locator("img.dz-bun")).toHaveAttribute(
			"src",
			"/favicon.svg",
		);
		await expect(tip).not.toContainText("🐰");
		await expect(prose(page).locator(".dz-congrats")).toContainText(
			"Congrats!",
		);
		const next = prose(page).getByRole("navigation", { name: "Keep Going" });
		await expect(next.getByRole("link")).toHaveAttribute(
			"href",
			"/docs/concepts/alert-digest/",
		);
		await expect(next.locator(".dz-kg-title")).toHaveText("Alert Digest");
		await page.goto(CLAIM);
		await expect(
			prose(page).locator('.dz-callout[data-form="warning"]').first(),
		).toContainText("IMPORTANT:");
	});

	// Kills a 🐰 left in a docs page's text outside a callout, in any locale,
	// whether its quote was written as Markdown or as JSX.
	test("no docs page holds a 🐰 outside a callout", async ({ request }) => {
		test.setTimeout(240_000);
		const sitemap = await (await request.get("/sitemap-0.xml")).text();
		const paths = [...sitemap.matchAll(/<loc>https:\/\/[^/]+(\/[^<]*)<\/loc>/g)]
			.map(([, path]) => path)
			.filter((path) => /^(?:\/[a-z]{2})?\/docs\//.test(path));
		expect(paths.length).toBeGreaterThan(500);
		const stray: string[] = [];
		const changed: string[] = [];
		for (const path of paths) {
			const html = await (await request.get(path)).text();
			const text = html
				.replace(/<head>[\s\S]*?<\/head>/, "")
				.replace(/<(script|style|pre|code)\b[\s\S]*?<\/\1>/g, "")
				.replace(
					/<div role="note" class="dz-callout"[\s\S]*?<\/div><\/div>/g,
					"",
				)
				.replace(/<[^>]*>/g, "");
			if (text.includes("🐰")) {
				stray.push(path);
			}
			// A flag that typography rewrote does not run once copied.
			for (const [code] of html
				.replace(/<pre\b[\s\S]*?<\/pre>/g, "")
				.matchAll(/<code\b[^>]*>[\s\S]*?<\/code>/g)) {
				if (/[\u2013\u2014\u2060]/.test(code)) {
					changed.push(`${path} ${code}`);
				}
			}
		}
		expect(stray).toEqual([]);
		expect(changed).toEqual([]);
	});

	// Kills a page whose tabs and quickstart break when the browser refuses
	// its storage, as a private window or blocked site data does.
	test("a page works when the browser refuses its storage", async ({
		page,
	}) => {
		await page.addInitScript(() => {
			Object.defineProperty(window, "localStorage", {
				get() {
					throw new DOMException("denied", "SecurityError");
				},
			});
		});
		await page.goto(QUICKSTART);
		const block = prose(page).locator('[data-tabs="os"]').first();
		await block.getByRole("tab", { name: "Windows" }).click();
		await expect(block.getByRole("tab", { name: "Windows" })).toHaveAttribute(
			"aria-selected",
			"true",
		);
	});

	// Kills a disclosure that will not open, and numbered steps without their numbers.
	test("disclosures open, and steps carry their numbers", async ({ page }) => {
		await page.goto(CONCEPT);
		const disclosure = prose(page).locator("details").first();
		await disclosure.locator("summary").click();
		await expect(disclosure).toHaveAttribute("open", "");
		await page.goto(GUIDE);
		const step = prose(page).locator(":scope > ol > li").first();
		expect(
			await step.evaluate((li) => getComputedStyle(li, "::before").content),
		).toBe("counter(step)");
	});

	// Kills a field table that pushes a phone page sideways.
	test("a field table scrolls on its own track on a phone", async ({
		page,
	}) => {
		await page.setViewportSize(PHONE);
		await page.goto(CONFIG);
		await expect(prose(page).locator(".dz-table").first()).toBeVisible();
		expect(
			await page.evaluate(
				() => document.documentElement.scrollWidth - window.innerWidth,
			),
		).toBeLessThanOrEqual(0);
	});

	// Kills a signed out reader shown anything but the placeholder.
	test("a signed out reader's samples keep the placeholder", async ({
		page,
	}) => {
		await page.goto(GUIDE);
		await expect(
			prose(page).locator('[data-sample="project"]').first(),
		).toHaveText(SAMPLE);
	});

	// Kills a page in any locale whose blocks fall back to the old components.
	test("every locale draws the blocks", async ({ page }) => {
		for (const locale of LOCALES) {
			for (const path of [CONCEPT, QUICKSTART]) {
				await page.goto(`${locale}${path}`);
				await expect(
					page.locator(".expressive-code, .notification, .card"),
				).toHaveCount(0);
				await expect(prose(page).locator(".dz-code").first()).toBeVisible();
				expect(
					await prose(page).evaluate((root) =>
						[...root.querySelectorAll("p, li")].some((node) =>
							node.textContent?.trim().startsWith("🐰"),
						),
					),
					`${locale}${path}`,
				).toBe(false);
			}
			await page.goto(`${locale}${CONCEPT}`);
			await expect(prose(page).locator(".dz-congrats")).toHaveCount(1);
			await expect(prose(page).locator(".dz-kg")).toHaveCount(1);
			await expect(prose(page).locator(".dz-callout").first()).toBeVisible();
		}
	});
});

test.describe("signed in", () => {
	test.use({
		storageState: signedIn(seed.member, {
			[VERSION_KEY]: JSON.stringify({ [hashbrown.slug]: 1 }),
		}),
	});

	// Kills a signed in reader shown the placeholder, a copy that copies the
	// placeholder, and a sample that shows a key instead of naming the secret.
	test("a signed in reader's samples name their main project, never a key", async ({
		page,
		context,
	}) => {
		await context.grantPermissions(["clipboard-read", "clipboard-write"]);
		await page.goto(GUIDE);
		const samples = prose(page).locator('[data-sample="project"]');
		expect(await samples.count()).toBeGreaterThan(1);
		for (const sample of await samples.all()) {
			await expect(sample).toHaveText(hashbrown.slug);
		}
		await expect(prose(page)).not.toContainText(SAMPLE);
		await expect(prose(page)).not.toContainText(/bencher_(?:run|user)_/);
		await expect(prose(page)).toContainText("secrets.BENCHER_API_KEY");
		const block: Locator = prose(page)
			.locator(".dz-code", { hasText: hashbrown.slug })
			.first();
		await block.getByRole("button", { name: "Copy" }).click();
		expect(await page.evaluate(() => navigator.clipboard.readText())).toContain(
			`--project ${hashbrown.slug}`,
		);
	});
});

test.describe("a learn post", () => {
	test.use({ storageState: signedOut });

	// Kills a learn post's code blocks or callouts that axe finds a fault in:
	// a copy control with no name, or a callout's link too faint to read.
	test("its blocks pass axe in both themes", async ({ page }) => {
		const found: string[] = [];
		for (const theme of ["dark", "light"]) {
			await themed(page, LEARN, theme);
			await page.waitForLoadState("networkidle");
			const { violations } = await new AxeBuilder({
				page: page as unknown as ConstructorParameters<
					typeof AxeBuilder
				>[0]["page"],
			})
				.include(".dz-code")
				.include(".dz-callout")
				// A learn post links a stylesheet on a CDN, which axe would fetch.
				.options({ ...AXE_OPTIONS, preload: false })
				.analyze();
			found.push(
				...violations.map(
					(violation) =>
						`${theme} ${violation.id}: ${violation.nodes.map((node) => node.target.join(" ")).join(", ")}`,
				),
			);
		}
		expect(found).toEqual([]);
	});
});
