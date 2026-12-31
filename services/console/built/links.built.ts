import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { isDocs } from "../e2e/docs";
import { redirectOf } from "../src/next/docs/redirects";
import { decodeHtml, fileOf, htmlPages, idsIn } from "./site";

const SITE = "https://bencher.dev";

/** Paths a server answers per request, with no file to check. */
const SERVED = [
	"/console",
	"/auth",
	"/perf",
	"/explore",
	"/api",
	"/.well-known",
	"/chat",
	"/demo",
	"/repo",
];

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

// Kills a docs or learn page that links to a page the site does not serve,
// to an anchor its target does not hold, or, from the docs, to an old path
// that only lands through a redirect; the same links on any other page, such as
// a landing page's button; and a translated docs page that sends its reader to
// an English one. Each locale's pages are read as built.
test("every internal link and anchor on a docs or learn page resolves", () => {
	const pages = htmlPages();
	expect(pages.filter(({ path }) => isDocs(path)).length).toBeGreaterThan(800);
	const broken = new Set<string>();
	const ids = new Map<string, Set<string>>();
	// Each link to an anchor, held until its target has been read.
	const anchored: { file: string; anchor: string; link: string }[] = [];
	for (const { file, path } of pages) {
		const html = readFileSync(file, "utf8");
		ids.set(file, idsIn(html));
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
				if (link.anchor && direct.endsWith(".html")) {
					anchored.push({
						file: direct,
						anchor: decodeURIComponent(link.anchor),
						link: `${path}: ${link.href}`,
					});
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
	for (const { file, anchor, link } of anchored) {
		if (!ids.get(file)?.has(anchor)) {
			broken.add(`${link} (no anchor)`);
		}
	}
	expect([...broken].sort()).toEqual([]);
});
