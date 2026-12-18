import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { AXE_OPTIONS } from "../src/next/axe/checks";
import { THEME_KEY, expect, seed, signedOut, test } from "./fixtures";

const CONCEPT = "/docs/explanation/thresholds/";
const GUIDE = "/docs/how-to/github-actions/";
const API = "/docs/api/projects/thresholds/";
const DESKTOP = { width: 1440, height: 900 };
const PHONE = { width: 390, height: 844 };
const MCP = "https://mcp.bencher.dev/mcp";
const EDIT =
	"https://github.com/bencherdev/bencher/edit/devel/services/console/src/content/";

const column = (page: Page) => page.locator(".dz-side .dz-acts");
const menu = (page: Page, name: string) =>
	page.getByRole("menu", { name, exact: true });

test.use({ storageState: signedOut });

test.describe("desktop", () => {
	test.use({ viewport: DESKTOP });

	// Kills a page whose actions leave the third column, a non-guide offered
	// Copy prompt, actions that the twins bring before their step, and a locale
	// menu that does not lead to the same page.
	test("a Concepts page offers Connect the MCP and its locale above On this page", async ({
		page,
	}) => {
		await page.goto(CONCEPT);
		await expect(column(page).getByRole("button")).toHaveText([
			"Connect the MCP",
			"English",
		]);
		await expect(
			page.getByText(
				/Copy prompt|Copy as Markdown|View as Markdown|Open in Claude|Open in ChatGPT|Report a problem/,
			),
		).toHaveCount(0);
		const side = await page
			.locator(".dz-side")
			.evaluate((side) => [...side.children].map((child) => child.className));
		expect(side).toEqual(["dz-acts dz-acts-column", "dz-toc"]);

		// Named by the locale it shows; its menu is named Language.
		await column(page).getByRole("button", { name: "English" }).click();
		const locales = menu(page, "Language");
		await expect(locales.getByRole("menuitemradio")).toHaveCount(9);
		await expect(
			locales.getByRole("menuitemradio", { name: "English" }),
		).toHaveAttribute("aria-checked", "true");
		// Each locale shows its code beside its name.
		await expect(
			locales.getByRole("menuitemradio", { name: "Deutsch" }).locator(".end"),
		).toHaveText("de");
		await locales.getByRole("menuitemradio", { name: "Deutsch" }).click();
		await expect(page).toHaveURL(new RegExp(`/de${CONCEPT}$`));
	});

	// Kills a guide's prompt that names another page or no task, a copy that
	// never says so, and an MCP menu that cannot reach each tool.
	test("a guide's Copy prompt names the page and its task, and its menu connects the MCP", async ({
		page,
		context,
	}) => {
		await context.grantPermissions(["clipboard-read", "clipboard-write"]);
		await page.goto(GUIDE);
		await column(page).getByRole("button", { name: "Copy prompt" }).click();
		await expect(
			column(page).getByRole("button", { name: "Copied" }),
		).toBeVisible();
		expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
			`Read ${seed.console_url}${GUIDE} and follow it in this repository: How to use Bencher in GitHub Actions.`,
		);

		await column(page)
			.getByRole("button", { name: "More prompt actions" })
			.click();
		const tools = menu(page, "Connect the MCP");
		await tools.getByRole("menuitem", { name: "Claude Code" }).click();
		expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
			`claude mcp add --transport http bencher ${MCP}`,
		);
		const cursor = await tools
			.getByRole("menuitem", { name: "Cursor" })
			.getAttribute("href");
		const config = new URL(cursor ?? "").searchParams.get("config") ?? "";
		expect(cursor).toMatch(
			/^cursor:\/\/anysphere\.cursor-deeplink\/mcp\/install\?/,
		);
		expect(JSON.parse(Buffer.from(config, "base64").toString())).toEqual({
			url: MCP,
		});
		const vscode = await tools
			.getByRole("menuitem", { name: "VS Code" })
			.getAttribute("href");
		expect(vscode).toMatch(/^vscode:mcp\/install\?/);
		expect(JSON.parse(decodeURIComponent(vscode?.split("?")[1] ?? ""))).toEqual(
			{ name: "bencher", type: "http", url: MCP },
		);
		const connector = tools.getByRole("menuitem", { name: "Claude connector" });
		await expect(connector).toHaveAttribute(
			"href",
			"https://claude.ai/directory/bencher",
		);
		await expect(connector).toHaveAttribute("target", "_blank");
		await page.keyboard.press("Escape");
		await expect(tools).toBeHidden();
	});

	// Kills a guide's prompt left in English on another locale's page.
	test("a guide's Copy prompt speaks the page's language", async ({
		page,
		context,
	}) => {
		await context.grantPermissions(["clipboard-read", "clipboard-write"]);
		await page.goto(`/de${GUIDE}`);
		const task = (await page.locator("h1").first().textContent())?.trim();
		await column(page).getByRole("button", { name: "Prompt kopieren" }).click();
		expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
			`Lies ${seed.console_url}/de${GUIDE} und setze es in diesem Repository um: ${task}.`,
		);
	});

	// Kills an API page that draws a third column for its actions, instead of the title's line.
	test("an API page's actions sit on its title's line", async ({ page }) => {
		await page.goto(API);
		const title = page.locator(".dz-title");
		await expect(
			title.getByRole("button", { name: "Connect the MCP" }),
		).toBeVisible();
		await expect(title.getByRole("button", { name: "English" })).toBeVisible();
		const [heading, actions] = await Promise.all([
			title.locator("h1").boundingBox(),
			title.locator(".dz-acts").boundingBox(),
		]);
		expect(actions?.x).toBeGreaterThan(
			(heading?.x ?? 0) + (heading?.width ?? 0) - 1,
		);
	});

	// Kills a page end without its date or with a date not its own, an Edit on
	// GitHub that opens another file, and Report a problem before its form exists.
	test("the page ends with its last modified date and Edit on GitHub, in its locale", async ({
		page,
	}) => {
		await page.goto(CONCEPT);
		const end = page.locator("footer.dz-end");
		await expect(end.locator("time")).toHaveAttribute(
			"datetime",
			"2026-12-16T04:21:21Z",
		);
		await expect(end).toContainText("Last modified December 16, 2026");
		await expect(
			end.getByRole("link", { name: "Edit on GitHub" }),
		).toHaveAttribute("href", `${EDIT}docs-explanation/en/thresholds.mdx`);
		await expect(end.getByText("Report a problem")).toHaveCount(0);

		await page.goto(`/de${CONCEPT}`);
		await expect(page.locator("footer.dz-end")).toContainText(
			"Zuletzt geändert 16. Dezember 2026",
		);
		await expect(
			page.locator("footer.dz-end").getByRole("link"),
		).toHaveAttribute("href", `${EDIT}docs-explanation/de/thresholds.mdx`);

		await page.goto(API);
		await expect(
			page.locator("footer.dz-end").getByRole("link"),
		).toHaveAttribute("href", `${EDIT}api-projects/thresholds.mdx`);
	});
});

test.describe("phone", () => {
	test.use({ viewport: PHONE });

	// Kills a phone page whose actions vanish, or leave the page row.
	test("the page row holds the actions as icons", async ({ page }) => {
		await page.goto(GUIDE);
		const row = page.locator(".dz-sub");
		await expect(
			row.getByRole("button", { name: "Copy prompt" }),
		).toBeVisible();
		await expect(
			row.getByRole("button", { name: "More prompt actions" }),
		).toBeVisible();
		await row.getByRole("button", { name: "Language" }).click();
		const locales = menu(page, "Language");
		await expect(locales).toBeVisible();
		const box = await locales.boundingBox();
		expect((box?.x ?? 0) + (box?.width ?? 0)).toBeLessThanOrEqual(PHONE.width);
		expect(
			await page.evaluate(
				() => document.documentElement.scrollWidth - window.innerWidth,
			),
		).toBeLessThanOrEqual(0);
	});
});

// Kills actions or a page end that axe finds a fault in, at either width, in either theme.
test("the actions and the page end pass axe in both themes", async ({
	page,
}) => {
	const found: string[] = [];
	for (const viewport of [DESKTOP, PHONE]) {
		await page.setViewportSize(viewport);
		for (const theme of ["dark", "light"]) {
			await page.goto(GUIDE);
			await page.evaluate(([key, value]) => localStorage.setItem(key, value), [
				THEME_KEY,
				theme,
			] as const);
			await page.reload();
			await page.waitForLoadState("networkidle");
			const actions =
				viewport === DESKTOP ? column(page) : page.locator(".dz-sub .dz-acts");
			await actions
				.getByRole("button", { name: "More prompt actions" })
				.click();
			await expect(menu(page, "Connect the MCP")).toBeVisible();
			const { violations } = await new AxeBuilder({
				page: page as unknown as ConstructorParameters<
					typeof AxeBuilder
				>[0]["page"],
			})
				.include(".dz-acts")
				.include(".dz-menu")
				.include(".dz-end")
				.options(AXE_OPTIONS)
				.analyze();
			found.push(
				...violations.map(
					(violation) =>
						`${viewport.width} ${theme} ${violation.id}: ${violation.nodes.map((node) => node.target.join(" ")).join(", ")}`,
				),
			);
		}
	}
	expect(found).toEqual([]);
});
