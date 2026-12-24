import { readFileSync } from "node:fs";
import type { Page } from "@playwright/test";
import { expect, seed, signedOut, test } from "./fixtures";

const CONCEPT = "/docs/concepts/thresholds/";
const GUIDE = "/docs/guides/github-actions/";
const API = "/docs/api/thresholds/";
const DESKTOP = { width: 1440, height: 900 };
const PHONE = { width: 390, height: 844 };
const MCP = "https://mcp.bencher.dev/mcp";
const twinOf = (path: string) => `${path.replace(/\/$/, "")}.md`;
const EDIT =
	"https://github.com/bencherdev/bencher/edit/devel/services/console/src/content/";

const column = (page: Page) => page.locator(".dz-side .dz-acts");
const menu = (page: Page, name: string) =>
	page.getByRole("menu", { name, exact: true });

test.use({ storageState: signedOut });

test.describe("desktop", () => {
	test.use({ viewport: DESKTOP });

	// Kills a page whose actions leave the third column, a non-guide offered
	// Copy prompt, and a locale menu that does not lead to the same page.
	test("a Concepts page offers Copy as Markdown and its locale above On this page", async ({
		page,
	}) => {
		await page.goto(CONCEPT);
		await expect(column(page).getByRole("button")).toHaveText([
			"Copy as Markdown",
			"",
			"English",
		]);
		await expect(
			column(page).getByRole("button", { name: "More page actions" }),
		).toBeVisible();
		await expect(page.getByText("Copy prompt")).toHaveCount(0);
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

	// Kills a Copy as Markdown that copies anything but the page's twin, a
	// View as Markdown that opens another file, and a chat that opens without
	// the page.
	test("Copy as Markdown copies the page's twin, and its menu views it and opens it in a chat", async ({
		page,
		context,
		request,
	}) => {
		await context.grantPermissions(["clipboard-read", "clipboard-write"]);
		await page.goto(CONCEPT);
		await column(page)
			.getByRole("button", { name: "Copy as Markdown" })
			.click();
		await expect(
			column(page).getByRole("button", { name: "Copied" }),
		).toBeVisible();
		const twin = await (await request.get(twinOf(CONCEPT))).text();
		expect(twin).toMatch(/^---\ntitle: "Thresholds & Alerts"\n/);
		expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
			twin,
		);

		await column(page)
			.getByRole("button", { name: "More page actions" })
			.click();
		const actions = menu(page, "Page actions");
		await expect(actions.getByRole("menuitem")).toHaveText([
			"View as Markdown",
			"Open in Claude",
			"Open in ChatGPT",
			"Claude Code",
			"Cursor",
			"VS Code",
			"Claude connector",
		]);
		await expect(
			actions.getByRole("menuitem", { name: "View as Markdown" }),
		).toHaveAttribute("href", twinOf(CONCEPT));
		const ask = `Read ${seed.console_url}${twinOf(CONCEPT)} so I can ask questions about it.`;
		for (const [name, origin] of [
			["Open in Claude", "https://claude.ai"],
			["Open in ChatGPT", "https://chatgpt.com"],
		] as const) {
			const link = actions.getByRole("menuitem", { name });
			await expect(link).toHaveAttribute("target", "_blank");
			const href = new URL((await link.getAttribute("href")) ?? "");
			expect(href.origin).toBe(origin);
			expect(href.searchParams.get("q")).toBe(ask);
		}
	});

	// Kills a guide's prompt that names another page, the page's HTML, or no
	// task, a copy that never says so, and a prompt menu that cannot reach
	// each tool.
	test("a guide's Copy prompt names the page's twin and its task, and its menu opens it or connects the MCP", async ({
		page,
		context,
	}) => {
		await context.grantPermissions(["clipboard-read", "clipboard-write"]);
		await page.goto(GUIDE);
		await column(page).getByRole("button", { name: "Copy prompt" }).click();
		await expect(
			column(page).getByRole("button", { name: "Copied" }),
		).toBeVisible();
		const prompt = `Read ${seed.console_url}${twinOf(GUIDE)} and follow it in this repository: How to use Bencher in GitHub Actions.`;
		expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
			prompt,
		);

		await column(page)
			.getByRole("button", { name: "More prompt actions" })
			.click();
		const tools = menu(page, "Copy prompt");
		await expect(tools.getByRole("menuitem")).toHaveText([
			"Open in Claude",
			"Open in ChatGPT",
			"Claude Code",
			"Cursor",
			"VS Code",
			"Claude connector",
		]);
		expect(
			new URL(
				(await tools
					.getByRole("menuitem", { name: "Open in Claude" })
					.getAttribute("href")) ?? "",
			).searchParams.get("q"),
		).toBe(prompt);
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
			`Lies ${seed.console_url}${twinOf(`/de${GUIDE}`)} und setze es in diesem Repository um: ${task}.`,
		);
	});

	// Kills an API page that draws a third column for its actions, instead of the title's line.
	test("an API page's actions sit on its title's line", async ({ page }) => {
		await page.goto(API);
		const title = page.locator(".dz-title");
		await expect(
			title.getByRole("button", { name: "Copy as Markdown" }),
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

	/** The date that the thresholds page of a locale states in its source. */
	const modified = (lang: string) =>
		/^modified: "([^"]+)"$/m.exec(
			readFileSync(
				new URL(
					`../src/content/docs-concepts/${lang}/thresholds.mdx`,
					import.meta.url,
				),
				"utf8",
			),
		)?.[1] ?? "";
	const longDate = (locale: string, date: string) =>
		new Date(date).toLocaleDateString(locale, {
			dateStyle: "long",
			timeZone: "UTC",
		});

	const report = (path: string) =>
		`https://github.com/bencherdev/bencher/issues/new?template=docs-feedback.yml&page=https://bencher.dev${path}`;

	// Kills a page end without its date or with a date not its own, an Edit on
	// GitHub that opens another file, and a Report a problem that names another
	// page, or that a learn post or a page with no source leaves out.
	test("the page ends with its last modified date, Edit on GitHub, and Report a problem, in its locale", async ({
		page,
	}) => {
		await page.goto(CONCEPT);
		const end = page.locator("footer.dz-end");
		await expect(end.locator("time")).toHaveAttribute(
			"datetime",
			modified("en"),
		);
		await expect(end).toContainText(
			`Last modified ${longDate("en-US", modified("en"))}`,
		);
		await expect(
			end.getByRole("link", { name: "Edit on GitHub" }),
		).toHaveAttribute("href", `${EDIT}docs-concepts/en/thresholds.mdx`);
		await expect(
			end.getByRole("link", { name: "Report a problem" }),
		).toHaveAttribute("href", report(CONCEPT));

		await page.goto(`/de${CONCEPT}`);
		await expect(page.locator("footer.dz-end")).toContainText(
			`Zuletzt geändert ${longDate("de-DE", modified("de"))}`,
		);
		await expect(
			end.getByRole("link", { name: "Auf GitHub bearbeiten" }),
		).toHaveAttribute("href", `${EDIT}docs-concepts/de/thresholds.mdx`);
		await expect(
			end.getByRole("link", { name: "Problem melden" }),
		).toHaveAttribute("href", report(`/de${CONCEPT}`));

		await page.goto(API);
		await expect(
			end.getByRole("link", { name: "Edit on GitHub" }),
		).toHaveAttribute("href", `${EDIT}docs-api/en/thresholds.mdx`);

		// A learn post is not edited on GitHub, a generated page has no date, and
		// the docs home and a section's overview have neither.
		for (const path of [
			"/learn/benchmarking/rust/criterion/",
			"/docs/reference/cli/run/",
			"/docs/",
			"/docs/guides/",
		]) {
			await page.goto(path);
			await expect(
				end.getByRole("link", { name: "Report a problem" }),
			).toHaveAttribute("href", report(path));
		}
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
		await expect(
			row.getByRole("button", { name: "Copy as Markdown" }),
		).toBeVisible();
		await expect(
			row.getByRole("button", { name: "More page actions" }),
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
