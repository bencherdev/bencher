import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { redirectOf } from "../src/next/docs/redirects";
import { expect, test } from "./fixtures";

/** The pages the console's build wrote, which the suite serves. */
const CLIENT = fileURLToPath(new URL("../dist/client/", import.meta.url));
const SITE = "https://bencher.dev";

/** Paths a server answers per request, with no file to check. */
const SERVED = [
	"/console",
	"/auth",
	"/perf",
	"/api",
	"/.well-known",
	"/chat",
	"/demo",
	"/repo",
];

const isDocs = (path: string) =>
	/^(?:\/(?:de|es|fr|ja|ko|pt|ru|zh))?\/(?:docs|learn)\//.test(path);

/** The site's bar, which is English on every page. */
const BAR = /<header class="shell">[\s\S]*?<\/header>/;

/** The changelog, whose text is English in every locale. */
const isChangelog = (path: string) =>
	path.endsWith("/docs/reference/changelog/");

/** A path's locale, or none for English. */
const localeOf = (path: string) =>
	/^\/(de|es|fr|ja|ko|pt|ru|zh)\//.exec(path)?.[1] ?? "";

/** A published learn post keeps its links as written, so they may redirect. */
const isPost = (path: string) =>
	/^(?:\/(?:de|es|fr|ja|ko|pt|ru|zh))?\/learn\//.test(path);

const htmlFiles = (dir: string): string[] =>
	readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
		const path = join(dir, entry.name);
		if (entry.isDirectory()) {
			return htmlFiles(path);
		}
		return entry.name.endsWith(".html") ? [path] : [];
	});

/** A built file's path on the site. */
const pathOf = (file: string) =>
	`/${relative(CLIENT, file).split(sep).join("/")}`.replace(/index\.html$/, "");

/** The built file a site path serves, if any. */
const fileOf = (path: string) => {
	const decoded = decodeURIComponent(path);
	for (const candidate of [
		join(CLIENT, decoded, "index.html"),
		join(CLIENT, decoded),
		join(CLIENT, `${decoded.replace(/\/$/, "")}.html`),
	]) {
		if (statSync(candidate, { throwIfNoEntry: false })?.isFile()) {
			return candidate;
		}
	}
	return undefined;
};

const idsCache = new Map<string, Set<string>>();
const idsOf = (file: string) => {
	let ids = idsCache.get(file);
	if (!ids) {
		ids = new Set(
			[...readFileSync(file, "utf8").matchAll(/\sid="([^"]+)"/g)].map(
				([, id]) => decodeHtml(id ?? ""),
			),
		);
		idsCache.set(file, ids);
	}
	return ids;
};

const decodeHtml = (text: string) =>
	text
		.replaceAll("&amp;", "&")
		.replaceAll("&quot;", '"')
		.replaceAll("&#39;", "'")
		.replaceAll("&lt;", "<")
		.replaceAll("&gt;", ">");

/** Each link a page holds that stays on the site, with its anchor. */
const linksOf = (html: string, from: string) =>
	[...html.matchAll(/<\w+\b[^>]*\shref="([^"]+)"[^>]*>/g)].flatMap(
		([tag, raw]) => {
			const href = decodeHtml(raw ?? "");
			const onSite = href.startsWith(SITE)
				? href.slice(SITE.length) || "/"
				: href.startsWith("/") && !href.startsWith("//")
					? href
					: href.startsWith("#")
						? `${from}${href}`
						: undefined;
			if (onSite === undefined) {
				return [];
			}
			const url = new URL(onSite, SITE);
			return [
				{
					href,
					path: url.pathname,
					anchor: url.hash.slice(1),
					// A link a reader follows, but for the language menu's.
					followed: tag.startsWith("<a") && !/\shreflang="/.test(tag),
				},
			];
		},
	);

test.describe.configure({ timeout: 300_000 });

// Kills a docs or learn page that links to a page the site does not serve,
// to an anchor its target does not hold, or, from the docs, to an old path
// that only lands through a redirect; the same links on any other page, such as
// a landing page's button; and a translated docs page that sends its reader to
// an English one. Each locale's pages are read as built.
test("every internal link and anchor on a docs or learn page resolves", () => {
	const pages = htmlFiles(CLIENT).map((file) => ({ file, path: pathOf(file) }));
	expect(pages.length).toBeGreaterThan(0);
	const broken = new Set<string>();
	for (const { file, path } of pages) {
		const html = readFileSync(file, "utf8");
		for (const link of linksOf(html.replace(BAR, ""), path)) {
			if (
				link.followed &&
				isDocs(link.path) &&
				isDocs(path) &&
				!isPost(path) &&
				!isChangelog(path) &&
				localeOf(path) !== localeOf(link.path)
			) {
				broken.add(`${path}: ${link.href} (another language)`);
			}
		}
		for (const link of linksOf(html, path)) {
			if (!isDocs(path) && !isDocs(link.path)) {
				continue;
			}
			if (
				SERVED.some(
					(prefix) =>
						link.path === prefix || link.path.startsWith(`${prefix}/`),
				)
			) {
				continue;
			}
			const direct = fileOf(link.path);
			if (direct) {
				if (
					link.anchor &&
					direct.endsWith(".html") &&
					!idsOf(direct).has(decodeURIComponent(link.anchor))
				) {
					broken.add(`${path}: ${link.href} (no anchor)`);
				}
				continue;
			}
			const moved = redirectOf(link.path);
			if (moved && isPost(path) && fileOf(moved)) {
				continue;
			}
			broken.add(
				`${path}: ${link.href}${moved ? ` (moved to ${moved})` : " (no page)"}`,
			);
		}
	}
	expect([...broken].sort()).toEqual([]);
});

/** What a page shows when its Markdown was not read: a link by reference, or emphasis. */
const RAW = [
	/[^\s\]]\]\[[^\s\]][^\]\n]*\]/,
	/(?<![\w/`])_[^_\s][^_\n]{0,60}_(?!\w)/,
	/[\u3040-\u30ff\u3400-\u9fff\uac00-\ud7af]_[^_\s][^_\n]{0,60}_/,
	/\*\*[^*\n]{1,60}\*\*/,
];

// Kills a link whose definition is gone, and an emphasis beside a Chinese,
// Japanese, or Korean letter, which underscores do not open: each shows its Markdown.
test("no docs page shows raw Markdown", () => {
	const raw = htmlFiles(CLIENT).flatMap((file) => {
		const path = pathOf(file);
		if (!isDocs(path) || isPost(path)) {
			return [];
		}
		const [main = ""] =
			/<main[\s\S]*<\/main>/.exec(readFileSync(file, "utf8")) ?? [];
		return main
			.replace(/<(pre|code|script|style)\b[\s\S]*?<\/\1>/g, "\n")
			.split(/<[^>]+>/)
			.flatMap((text) =>
				RAW.flatMap((pattern) => {
					const [shown] = pattern.exec(decodeHtml(text)) ?? [];
					return shown ? [`${path}: ${shown}`] : [];
				}),
			);
	});
	expect(raw).toEqual([]);
});
