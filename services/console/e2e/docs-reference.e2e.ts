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
	help?: string;
	long_help?: string;
}

interface Command {
	path: string[];
	about?: string;
	long_about?: string;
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

/** Text without the marks that HTML and Markdown write it with. */
const words = (text: string) =>
	text
		.replaceAll("&#39;", "'")
		.replaceAll("&quot;", '"')
		.replaceAll("&lt;", "<")
		.replaceAll("&gt;", ">")
		.replaceAll("&#38;", "&")
		.replaceAll("&amp;", "&")
		.replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
		.replace(/[`\\<>]/g, "")
		.replace(/\s+/g, " ");

// Kills a command's page or twin that shows only the first line of the text
// that `--help` prints, for the command or a flag, or that shows it in English.
test("every command's page and twin say what its `--help` says, in each locale", () => {
	const missing: string[] = [];
	for (const lang of LOCALES) {
		const strings = lang ? read(`../src/i18n/source/${lang}cli.json`) : {};
		for (const command of commands(CLI.command)) {
			const path = `${lang}docs/reference/cli/${command.path.slice(1).join("/")}`;
			const html = words((page(`${path}/`) ?? "").replace(/<[^>]+>/g, ""));
			const twin = words(readFileSync(`${CLIENT}${path}.md`, "utf8"));
			const texts = [
				command.long_about,
				...(command.args ?? []).map((arg) => arg.long_help),
			].filter((text) => text !== undefined);
			for (const paragraph of texts.flatMap((text) =>
				(lang ? strings[text] : text).split("\n\n"),
			)) {
				for (const [form, shown] of [
					["html", html],
					["md", twin],
				] as const) {
					if (!shown.includes(words(paragraph).trim())) {
						missing.push(`${path} (${form}): ${paragraph}`);
					}
				}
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
			expect(twin.headers().location).toBe(
				`/${lang}docs/harnesses.md#${group}`,
			);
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

interface HarnessRow {
	name: string;
	adapter: string;
	flag: string | null;
	bmf_versions: number[];
	threshold: { measure: string; metric: string };
}

const decode = (text: string) =>
	text
		.replaceAll("&#39;", "'")
		.replaceAll("&quot;", '"')
		.replaceAll("&#34;", '"')
		.replaceAll("&lt;", "<")
		.replaceAll("&gt;", ">")
		.replaceAll("&amp;", "&");

/** A page's own text, on 1 line. */
const plain = (html: string) =>
	decode(html.replace(/<[^>]+>/g, "")).replace(/\s+/g, " ");

const twin = (path: string) => readFileSync(`${CLIENT}${path}.md`, "utf8");

// Kills a harness left off the harnesses' index or the adapters page, one with
// the wrong page, adapter, first threshold, or BMF versions, in any locale, and
// a twin that loses any of them.
test("the harnesses' 2 lists give each harness's page, adapter, and first threshold", () => {
	for (const lang of LOCALES) {
		const cards = [
			...(page(`${lang}docs/harnesses/`) ?? "").matchAll(
				/<a class="dz-hcard" href="([^"]+)">([\s\S]*?)<\/a>/g,
			),
		].map(([, href = "", card = ""]) => ({ href, text: plain(card).trim() }));
		expect(cards, lang).toHaveLength(HARNESSES.length);
		const rows = [
			...(page(`${lang}docs/concepts/adapters/`) ?? "").matchAll(
				/<tr>\s*<td>[^<]+<\/td>([\s\S]*?)<\/tr>/g,
			),
		].flatMap(([, row = ""]) => {
			const [, href] = /<a href="([^"]+)"/.exec(row) ?? [];
			return href
				? [
						[
							href,
							...[...row.matchAll(/<td>([\s\S]*?)<\/td>/g)].map(
								([, cell = ""]) => plain(cell).trim(),
							),
						],
					]
				: [];
		});
		const index = twin(`${lang}docs/harnesses`).split("\n");
		const adapters = twin(`${lang}docs/concepts/adapters`);
		expect(rows, lang).toEqual(
			HARNESSES.map((harness: HarnessRow, at: number) => [
				cards[at]?.href,
				harness.name,
				harness.flag ?? harness.adapter,
				`${harness.threshold.measure} ${harness.threshold.metric}`,
				harness.bmf_versions.join(", "),
			]),
		);
		for (const [at, harness] of (HARNESSES as HarnessRow[]).entries()) {
			const { href = "", text = "" } = cards[at] ?? {};
			const adapter = harness.flag ?? harness.adapter;
			const { measure, metric } = harness.threshold;
			expect(text, lang).toMatch(/^.+ \S+ .+: \S+ \S+$/);
			expect(text.startsWith(`${harness.name} ${adapter} `), text).toBe(true);
			expect(text.endsWith(`: ${measure} ${metric}`), text).toBe(true);
			const link = `[${harness.name}](https://bencher.dev${href.replace(/\/$/, "")}.md)`;
			expect(
				index.filter(
					(line) =>
						line.startsWith(`- ${link} (\`${adapter}\`). `) &&
						line.endsWith(`: \`${measure}\` \`${metric}\``),
				),
				`${lang}${harness.name}`,
			).toHaveLength(1);
			expect(adapters, lang).toContain(
				`| ${link} | \`${adapter}\` | \`${measure}\` \`${metric}\` | ${harness.bmf_versions.join(", ")} |`,
			);
		}
	}
});

/** The part of a page's prose before a heading. */
const before = (html: string, id: string) => {
	const from = html.indexOf("data-search-body");
	const to = html.indexOf(` id="${id}"`, from);
	return from === -1 || to === -1 ? "" : html.slice(from, to);
};

/** Each locale's heading of the example that moves the ports, as its anchor. */
const OTHER_PORTS: Record<string, string> = {
	"": "other-ports",
	"de/": "andere-ports",
	"es/": "otros-puertos",
	"fr/": "autres-ports",
	"ja/": "他のポート",
	"ko/": "다른-포트",
	"pt/": "outras-portas",
	"ru/": "другие-порты",
	"zh/": "其他端口",
};

// Kills the example away from the options that need it, a second copy of it, a
// link to the example's old place that no longer lands, and an option, a
// configuration page, or the quickstart that does not lead to it.
test("the Compose page holds the example that moves the ports", () => {
	const example = /"bind_address"[\s\S]*?--console-port[\s\S]*?3001/;
	for (const lang of LOCALES) {
		const anchor = OTHER_PORTS[lang] ?? "";
		const compose = page(`${lang}docs/reference/bencher-compose/`) ?? "";
		const concept = page(`${lang}docs/concepts/bencher-self-hosted/`) ?? "";
		const links = (html: string) =>
			[...html.matchAll(/\shref="([^"]+)"/g)].map(([, href]) =>
				decodeURIComponent(href ?? ""),
			);
		const to = `/${lang}docs/reference/bencher-compose/#${anchor}`;
		expect(ids(compose), lang).toContain(anchor);
		expect(plain(compose), lang).toMatch(example);
		// The 2 options link the example from both pages that show them.
		for (const html of [compose, concept]) {
			const options = links(before(html, anchor));
			expect(
				options.filter((href) => href === to),
				lang,
			).toHaveLength(2);
			expect(options, lang).not.toContain(`#${anchor}`);
		}
		expect(ids(concept), lang).toContain(anchor);
		expect(plain(concept), lang).not.toMatch(example);
		expect(links(concept), lang).toContain(to);
		for (const path of [
			"docs/reference/server-config/",
			"docs/reference/console-config/",
			"docs/start/bencher-self-hosted/",
		]) {
			expect(links(page(`${lang}${path}`) ?? ""), `${lang}${path}`).toContain(
				to,
			);
		}
		const [, bind] =
			/<td\b[^>]*>bind_address<\/td>([\s\S]*?)<\/tr>/.exec(
				page(`${lang}docs/reference/server-config/`) ?? "",
			) ?? [];
		expect(links(bind ?? ""), lang).toEqual([to]);
	}
});

/** What a page says under a heading, up to the next one. */
const under = (html: string, id: string) => {
	const from = html.indexOf(` id="${id}"`, html.indexOf("data-search-body"));
	return from === -1 ? "" : (html.slice(from).split(/<\/h\d>|<h\d\b/)[1] ?? "");
};

/** The options of `bencher run` that 1 other page explains, by their first option's heading. */
const OPTION_GROUPS = {
	"--image-image": "images",
	"--branch-branch": "branches",
	"--testbed-testbed": "testbeds",
	"--threshold-measure-measure": "thresholds",
	"--adapter-adapter": "adapters",
};

// Kills a link in another option's section than those that it explains, a
// CI guide that names its harnesses late, and a thresholds API page that does
// not lead to what its tests mean, in any locale.
test("a page links what explains it before the reader needs it", () => {
	for (const lang of LOCALES) {
		const run = page(`${lang}docs/concepts/bencher-run/`) ?? "";
		for (const [id, concept] of Object.entries(OPTION_GROUPS)) {
			expect(under(run, id), `${lang}${id}`).toContain(
				`href="/${lang}docs/concepts/${concept}/"`,
			);
		}
		expect(under(run, "--file-file"), lang).toContain(
			'href="#benchmark-command"',
		);
		const track = page(`${lang}docs/guides/track-benchmarks/`) ?? "";
		const [intro = ""] = track
			.slice(track.indexOf("data-search-body"))
			.split("<h2");
		expect(intro, lang).toContain(`href="/${lang}docs/harnesses/"`);
		expect(page(`${lang}docs/api/thresholds/`), lang).toContain(
			`href="/${lang}docs/concepts/thresholds/#--threshold-test-test"`,
		);
	}
});

// Kills headers that do not wrap, so the table is wider than its page and a
// desktop cuts the last column, in any locale.
test("the harness table fits a desktop's page", async ({ page: tab }) => {
	await tab.setViewportSize({ width: 1440, height: 900 });
	for (const lang of LOCALES) {
		await tab.goto(`/${lang}docs/concepts/adapters/`);
		const table = tab.locator(".dz-table").first();
		await expect(table).toBeVisible();
		expect(
			await table.evaluate((track) => track.scrollWidth - track.clientWidth),
			lang,
		).toBeLessThanOrEqual(0);
	}
});
