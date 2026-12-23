import { readFileSync, readdirSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, test } from "./fixtures";

/** The pages the console's build wrote, which the suite serves. */
const CLIENT = fileURLToPath(new URL("../dist/client/", import.meta.url));
const read = (path: string) =>
	JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8"));

const CLI = read("../../cli/cli.json");
const GROUPS = read("../../api/groups.json");
const ERRORS = read("../../../lib/bencher_json/errors.json");
const HARNESSES = read("../../../lib/bencher_adapter/harnesses.json");
const LOCALES = ["", "de/", "es/", "fr/", "ja/", "ko/", "pt/", "ru/", "zh/"];

interface Arg {
	id: string;
	long?: string;
}

interface Command {
	path: string[];
	args?: Arg[];
	backend?: string[];
	subcommands?: Command[];
}

const commands = (command: Command): Command[] =>
	(command.subcommands ?? []).flatMap((sub) => [sub, ...commands(sub)]);

/** A built page's HTML, or undefined when the build wrote none. */
const page = (path: string) => {
	const file = `${CLIENT}${path}index.html`;
	return statSync(file, { throwIfNoEntry: false })?.isFile()
		? readFileSync(file, "utf8")
		: undefined;
};

const ids = (html: string) =>
	new Set([...html.matchAll(/\sid="([^"]+)"/g)].map(([, id]) => id));

// Kills a generated item with no page in a locale: a command, an API group or
// one of its operations, or an error code.
test("every command, operation, and error code has a page in each locale", () => {
	const missing: string[] = [];
	for (const lang of LOCALES) {
		for (const command of commands(CLI.command)) {
			const path = `${lang}docs/reference/cli/${command.path.slice(1).join("/")}/`;
			const html = page(path);
			if (!html) {
				missing.push(path);
				continue;
			}
			const anchors = ids(html);
			const flags = [
				...(command.args ?? []),
				...(command.backend ?? []).flatMap((id) =>
					CLI.backend.filter((arg: { id: string }) => arg.id === id),
				),
			].map((arg: Arg) => (arg.long ? `--${arg.long}` : arg.id));
			for (const flag of flags) {
				if (!anchors.has(flag)) {
					missing.push(`${path}#${flag}`);
				}
			}
		}
		for (const group of GROUPS.groups) {
			const path = `${lang}docs/api/${group.tag}/`;
			const html = page(path);
			if (!html) {
				missing.push(path);
				continue;
			}
			const anchors = ids(html);
			for (const operation of group.operations) {
				const anchor = operation.operation_id.replaceAll("_", "-");
				if (!anchors.has(anchor)) {
					missing.push(`${path}#${anchor}`);
				}
			}
		}
		for (const { code } of ERRORS.codes) {
			const path = `${lang}docs/reference/errors/${code}/`;
			if (!page(path)) {
				missing.push(path);
			}
		}
	}
	expect(missing).toEqual([]);
});

// Kills 2 headings of a docs page with one id: the second one's link, and its
// entry in On this page, open the first.
test("no docs page repeats a heading's id", () => {
	const repeated = LOCALES.flatMap((lang) =>
		readdirSync(`${CLIENT}${lang}docs/`, { recursive: true })
			.map(String)
			.filter((path) => path.endsWith("index.html"))
			.flatMap((path) => {
				const html = readFileSync(`${CLIENT}${lang}docs/${path}`, "utf8");
				const headings = [
					...html.matchAll(/<h[1-6]\b[^>]*\bid="([^"]+)"/g),
				].map(([, id]) => id);
				return headings
					.filter((id, index) => headings.indexOf(id) !== index)
					.map((id) => `${lang}docs/${path}#${id}`);
			}),
	);
	expect(repeated).toEqual([]);
});

/** The built harness pages of a locale, as each one's path under the index. */
const harnessPages = (lang: string) =>
	readdirSync(`${CLIENT}${lang}docs/harnesses/`, { recursive: true })
		.map(String)
		.filter((path) => path.endsWith("/index.html"))
		.map((path) => path.slice(0, -"/index.html".length))
		.sort();

// Kills a harness with no page in a locale, one with two, a page left over from
// one that went, and an index that links a harness anywhere but to its page.
test("every harness has exactly one page in each locale, which the index links", () => {
	const groups = new Set(
		HARNESSES.map((harness: { family: string }) =>
			harness.family.replaceAll("_", "-"),
		),
	);
	for (const lang of LOCALES) {
		const pages = harnessPages(lang);
		expect(pages, lang || "en").toHaveLength(HARNESSES.length);
		for (const path of pages) {
			const [group, slug, ...rest] = path.split("/");
			expect(groups.has(group), path).toBe(true);
			expect(slug, path).toBeTruthy();
			expect(rest, path).toEqual([]);
		}
		const linked = [
			...(page(`${lang}docs/harnesses/`) ?? "").matchAll(
				/<a class="dz-hcard" href="([^"]+)"/g,
			),
		].map(([, href]) =>
			(href ?? "").slice(`/${lang}docs/harnesses/`.length).replace(/\/$/, ""),
		);
		expect(linked.sort(), lang || "en").toEqual(pages);
	}
});

// Kills a translated page that shows the CLI's, a fix's, or a harness's English,
// or that sends its reader to the English docs.
test("a German page shows its German strings", () => {
	const text = (path: string) =>
		(page(path) ?? "").replace(/<[^>]+>/g, "").replaceAll("&#39;", "'");
	const strings = (source: string) =>
		read(`../src/i18n/source/de/${source}.json`);
	const cli =
		strings("cli")["Benchmark harness suggested central tendency (ie average)"];
	expect(cli).toBeTruthy();
	expect(text("de/docs/reference/cli/run/")).toContain(cli);
	const [fix] = read("../src/i18n/errors/de.json").session_required.split(
		/[\n`[]/,
	);
	expect(text("de/docs/reference/errors/session_required/")).toContain(fix);
	const harness = page("de/docs/harnesses/custom/file-size/") ?? "";
	expect(harness).toContain(strings("harnesses")["bytes (B)"]);
	expect(harness).toContain('href="/de/docs/guides/github-actions/');
});

// Kills a shortened harness URL that is not found, or that loses its query or
// its group, in any locale.
test("each harness group's own path lands on the group in the index", async ({
	request,
}) => {
	for (const lang of LOCALES) {
		const anchors = ids(page(`${lang}docs/harnesses/`) ?? "");
		const groups = new Set(
			harnessPages(lang).map((path) => path.split("/")[0]),
		);
		for (const group of groups) {
			expect(anchors.has(group), `${lang}${group}`).toBe(true);
			const response = await request.get(
				`/${lang}docs/harnesses/${group}/?utm_source=test`,
				{ maxRedirects: 0 },
			);
			expect(response.status(), `${lang}${group}`).toBe(301);
			expect(response.headers().location).toBe(
				`/${lang}docs/harnesses/?utm_source=test#${group}`,
			);
			const twin = await request.get(`/${lang}docs/harnesses/${group}.md`, {
				maxRedirects: 0,
			});
			expect(twin.status(), `${lang}${group}.md`).toBe(301);
			expect(twin.headers().location).toBe(`/${lang}docs/harnesses.md`);
		}
	}
});

test.describe("at the page", () => {
	test.use({ storageState: { cookies: [], origins: [] } });

	// Kills a filter that hides nothing, one that hides its match, and one that
	// leaves a reader with an empty page and no word on why.
	test("the error codes narrow to what the reader types", async ({ page }) => {
		await page.goto("/docs/reference/errors/");
		const field = page.getByRole("searchbox", { name: "Filter" });
		const rows = page.locator("#dz-errors li:visible");
		await expect(rows).toHaveCount(ERRORS.codes.length);
		await field.fill("project_not_found");
		await expect(rows).toHaveCount(1);
		await expect(rows).toContainText("project_not_found");
		await expect(page.locator("#dz-errors section:visible")).toHaveCount(1);
		const none = page.locator("[data-filter-none]");
		await expect(none).toBeHidden();
		await field.fill("no such code");
		await expect(rows).toHaveCount(0);
		await expect(none).toBeVisible();
	});

	// Kills a page with no link of its own that marks nothing in the sidebar, and
	// a phone's sheet that opens away from the mark.
	test("the sidebar marks the page, or the link it is under", async ({
		page,
	}) => {
		await page.setViewportSize({ width: 390, height: 844 });
		for (const [path, mark, label] of [
			["/docs/reference/errors/project_not_found/", "true", "Not Found"],
			["/docs/reference/cli/threshold/create/", "true", /threshold$/],
			["/docs/reference/runner/", "page", "Runner CLI"],
		] as const) {
			await page.goto(path);
			const sheet = page.locator("dialog[open]");
			const row = page.locator("[data-sheet]").first();
			if (path.includes("/errors/")) {
				// The kind's own label, Not Found, would read as this page's.
				await expect(row).toHaveText("Errors");
			}
			await row.click();
			const marked = sheet.locator("[aria-current]");
			await expect(marked, path).toHaveCount(1);
			await expect(marked, path).toHaveAttribute("aria-current", mark);
			await expect(marked, path).toHaveText(label);
			await expect(marked, path).toBeInViewport();
		}
	});

	// Kills a page printed in the dark theme's colors, or one left light after.
	test("a page prints in the light theme", async ({ page }) => {
		await page.goto("/docs/reference/cli/run/");
		const root = page.locator("html");
		await page.evaluate(() => {
			document.documentElement.dataset.theme = "dark";
			window.dispatchEvent(new Event("beforeprint"));
		});
		await expect(root).toHaveAttribute("data-theme", "light");
		await page.evaluate(() => window.dispatchEvent(new Event("afterprint")));
		await expect(root).toHaveAttribute("data-theme", "dark");
	});
});
