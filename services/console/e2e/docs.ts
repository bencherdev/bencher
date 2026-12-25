import { readFileSync } from "node:fs";

// What the served docs tests and the checks of the built docs (`built/`) share.

/**
 * Every path the site served before the docs moved: the sitemap, in all nine
 * locales, and the old paths that already redirected. Captured from a build
 * before the move, and never regenerated from a later one.
 */
export const SERVED: { sitemap: string[]; legacy: string[] } = JSON.parse(
	readFileSync(new URL("./served-paths.json", import.meta.url), "utf8"),
);

/** The most characters of a section that the MCP server's `search_docs` returns. */
export const MAX_SECTION = 4_000;

/** The docs and the learn posts. */
export const isDocs = (path: string) =>
	/^(?:\/(?:de|es|fr|ja|ko|pt|ru|zh))?\/(?:docs|learn)\//.test(path);

/** The Markdown twin of a page's path, in both of its forms, each at the path's section. */
export const twins = (path: string): [string, string] => {
	const [page = "", section] = path.split("#");
	const hash = section === undefined ? "" : `#${section}`;
	return [`${page.replace(/\/$/, "")}.md${hash}`, `${page}index.md${hash}`];
};

/**
 * A link in an index, as a path on the server: a Bencher Cloud build's links
 * name the site it deploys to, and a self-hosted build's are root-relative.
 */
export const local = (link: string) => {
	const url = new URL(link, "http://x");
	return `${url.pathname}${url.search}`;
};

/** The section indexes in `/llms.txt`, under `## Docs`. */
export const sectionIndexes = (index: string) =>
	index.split("## Docs")[1]?.split("## Discovery")[0] ?? "";

export const links = (markdown: string) =>
	[...markdown.matchAll(/\]\(([^)\s]+)\)/g)].map(([, link]) => link ?? "");
