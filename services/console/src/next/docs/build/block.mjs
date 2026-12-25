// The block for agents at the top of each Markdown twin: where to search,
// what changed since a model's training, and how to report a wrong page. Plain JavaScript, since the build's
// integration loads it before anything compiles.
import { readFileSync } from "node:fs";

/**
 * What models learned in training that is no longer so, as a Markdown list.
 * A release that changes a default changes this file: each twin and
 * `/llms.txt` carry it.
 */
export const STALE = readFileSync(
	new URL("../stale.md", import.meta.url),
	"utf8",
);

/** What an agent does when a page was wrong, as Markdown: it drafts a report, and the user sends it. */
export const FEEDBACK = readFileSync(
	new URL("../feedback.md", import.meta.url),
	"utf8",
);

/** A path's locale, docs or learn area, and section. @param {string} path */
const placeOf = (path) => {
	const [, lang, area, section] =
		/^\/(?:([a-z]{2})\/)?(docs|learn)\/(?:([^/]+)\/)?/.exec(path) ?? [];
	return { lang, area, section };
};

/**
 * Where an agent finds every page near a page: its docs section's
 * `llms.txt`, every learn post's, or every section's from the docs home.
 *
 * @param {string} path
 */
export const indexOf = (path) => {
	const { area, section } = placeOf(path);
	if (area === "learn") {
		return { label: "Every post", path: "/learn/llms.txt" };
	}
	return section
		? { label: "Every page in this section", path: `/docs/${section}/llms.txt` }
		: { label: "Every section", path: "/llms.txt" };
};

/**
 * The block for agents, as a blockquote: search instead of crawl, the page's
 * index, how to read a page as Markdown, what changed since training, and how
 * to report a wrong page.
 *
 * @param {{ path: string, origin: string }} options `origin` starts each URL:
 * the site on Bencher Cloud, none on a self-hosted server, which serves the
 * twins at their `.md` paths with no negotiation.
 */
export const agentBlock = ({ path, origin }) => {
	const { lang, area } = placeOf(path);
	const index = indexOf(path);
	const search = `${origin}/.well-known/search?q=<QUERY>${lang ? `&lang=${lang}` : ""}`;
	return [
		`**For agents.** This is the Markdown twin of a Bencher ${area === "learn" ? "learn post" : "docs page"}.`,
		"",
		`- Search with 2 to 4 keywords, do not crawl: \`${search}\``,
		`- ${index.label}: \`${origin}${index.path}\``,
		`- Read a page as Markdown: replace the \`/\` at the end of its path with \`.md\`${origin ? ", or send `Accept: text/markdown`" : ""}.`,
		"",
		"**What changed since your training:**",
		"",
		...STALE.trim().split("\n"),
		"",
		"**When a page was wrong, outdated, or missing something you needed:**",
		"",
		...FEEDBACK.trim().split("\n"),
	]
		.map((line) => `> ${line}`.trimEnd())
		.join("\n");
};
