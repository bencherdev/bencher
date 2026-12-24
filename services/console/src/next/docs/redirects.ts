import MOVES from "./moves.json" with { type: "json" };

/** The locales with a prefix; English has none. */
const PREFIXED = ["de", "es", "fr", "ja", "ko", "pt", "ru", "zh"];

const moves: Readonly<Record<string, string>> = MOVES;

/** How a path asks for its page: the HTML, or one of the Markdown twin's two forms. */
type Form = "html" | "md" | "index";

/** A path's page, with its slash, and the form it asks for. */
const pageOf = (pathname: string): [string, Form] => {
	if (pathname.endsWith("/index.md")) {
		return [pathname.slice(0, -"index.md".length), "index"];
	}
	if (pathname.endsWith(".md")) {
		return [`${pathname.slice(0, -".md".length)}/`, "md"];
	}
	if (pathname.endsWith("/index.html")) {
		return [pathname.slice(0, -"index.html".length), "html"];
	}
	if (pathname.endsWith(".html")) {
		return [`${pathname.slice(0, -".html".length)}/`, "html"];
	}
	return [pathname.endsWith("/") ? pathname : `${pathname}/`, "html"];
};

/** The same page and section in a form. */
const inForm = (to: string, form: Form) => {
	const [page = "", section] = to.split("#");
	const hash = section === undefined ? "" : `#${section}`;
	switch (form) {
		case "html":
			return to;
		case "md":
			return `${page.replace(/\/$/, "")}.md${hash}`;
		case "index":
			return `${page}index.md${hash}`;
	}
};

/** A page's locale and its English path. */
const localeOf = (page: string): [string, string] => {
	const [first] = page.split("/").filter(Boolean);
	return first && PREFIXED.includes(first)
		? [first, page.slice(first.length + 1)]
		: ["en", page];
};

/**
 * The docs' and the learn posts' old locale-second paths, such as
 * `/docs/de/how-to/claim/`, as the locale-first path they became.
 */
const localeFirst = (page: string): string | undefined => {
	const [area, lang, ...rest] = page.split("/").filter(Boolean);
	if (!(area && lang && (area === "docs" || area === "learn"))) {
		return undefined;
	}
	return PREFIXED.includes(lang)
		? `/${[lang, area, ...rest].join("/")}/`
		: undefined;
};

/**
 * Where an old path of the docs or the learn posts lands, in its locale and
 * its form, in one hop; undefined for a path that did not move. A server
 * answers it with a permanent redirect, on the Worker and on Node alike.
 */
export const redirectOf = (pathname: string): string | undefined => {
	const [asked, form] = pageOf(pathname);
	const page = localeFirst(asked) ?? asked;
	const [lang, english] = localeOf(page);
	const moved = moves[english];
	const to =
		moved === undefined ? page : lang === "en" ? moved : `/${lang}${moved}`;
	return to === asked ? undefined : inForm(to, form);
};
