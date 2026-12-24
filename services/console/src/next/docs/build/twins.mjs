// A built page's Markdown twin: the same page an agent reads, from the same
// build, with no nav or chrome. Plain JavaScript, since the build's
// integration loads it before anything compiles.
import { htmlToHast } from "satteri";
import { redirectOf } from "../redirects.ts";
import { blocks, find, label, plain } from "./markdown.mjs";
import { twinPath } from "./paths.mjs";

export { twinFiles, twinPath } from "./paths.mjs";

/** @typedef {import("./markdown.mjs").HastNode} HastNode */

/**
 * @typedef {{
 *   title: string,
 *   description: string,
 *   url: string,
 *   locale: string,
 *   modified?: string | undefined,
 * }} TwinMeta
 */

/** A learn page's path, in any locale. */
const POST = /^\/(?:[a-z]{2}\/)?learn\/(?:.*\/)?$/;

/** Whether a built page only sends the reader on, with no body of its own. @param {string} html */
export const isRedirect = (html) =>
	/<meta\s+http-equiv="refresh"/i.test(html.slice(0, 1024));

/** Where a page that only sends the reader on goes: a path, or a URL on Bencher Cloud. @param {string} html */
export const targetOf = (html) =>
	/<meta\s+http-equiv="refresh"\s+content="\d+;\s*url=([^"]+)"/i.exec(
		html,
	)?.[1];

/**
 * The twin of a page that only sends the reader on: a line that links the
 * twin of the page it sends the reader to, or that page where it has none.
 * A request for Markdown reaches it, as a request for the page reaches the
 * page. A self-hosted server sends a learn post's readers to Bencher Cloud,
 * which has the post's twin. Undefined for a page that names no page to go to.
 *
 * @param {string} html
 * @param {{ site: string, origin: string, titles: ReadonlyMap<string, string> }} options
 * `titles` holds each page that has a twin, by its path.
 */
export const redirectTwin = (html, { site, origin, titles }) => {
	const target = targetOf(html);
	if (!target) {
		return undefined;
	}
	const url = new URL(target, site);
	const path = url.pathname.endsWith("/") ? url.pathname : `${url.pathname}/`;
	if (target.startsWith(site)) {
		return `This page is at [${site}${path}](${site}${twinPath(path)}).\n`;
	}
	const title = titles.get(path);
	return title === undefined
		? `This page moved to [${url.pathname}](${origin}${url.pathname}).\n`
		: `This page moved to [${title}](${origin}${twinPath(path)}).\n`;
};

/**
 * Each file a redirect would take. Cloudflare applies a redirect before it
 * looks for a file, so a pattern that matches a twin's path hides the twin.
 *
 * @param {readonly string[]} files Paths from the site's root.
 * @param {readonly string[]} patterns The redirects' paths, such as `/learn/[lang]/benchmarking`.
 */
export const redirected = (files, patterns) => {
	const rules = patterns.map(
		(pattern) =>
			new RegExp(
				`^${pattern
					.split(/\[[^\]]+\]/)
					.map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
					.join("[^/]+")}$`,
			),
	);
	return files.filter((file) => rules.some((rule) => rule.test(file)));
};

/** Every element in a tree that passes a test. @param {HastNode} node @param {(node: HastNode) => unknown} test @returns {HastNode[]} */
const collectElements = (node, test) => [
	...(node.type === "element" && test(node) ? [node] : []),
	...(node.children ?? []).flatMap((child) => collectElements(child, test)),
];

/** @param {HastNode} node @param {string} name */
const hasClass = (node, name) =>
	Array.isArray(node.properties?.className) &&
	node.properties.className.includes(name);

/** @param {HastNode} root @param {(node: HastNode) => boolean} test */
const attribute = (root, test, name) => {
	const node = find(root, (each) => each.type === "element" && test(each));
	const value = node?.properties?.[name];
	return typeof value === "string" ? value : undefined;
};

/** @param {HastNode} root @param {string} property */
const meta = (root, property) =>
	attribute(
		root,
		(node) =>
			node.tagName === "meta" &&
			(node.properties?.name === property ||
				node.properties?.property === property),
		"content",
	);

/** @param {string} value */
const yaml = (value) => JSON.stringify(value);

/** The part of a page that its twin holds. @param {HastNode} root */
const bodyOf = (root) => {
	const element = (/** @type {(node: HastNode) => boolean} */ test) =>
		find(root, (node) => node.type === "element" && test(node));
	return (
		element((node) => node.properties?.dataSearchBody !== undefined) ??
		element((node) => node.tagName === "main") ??
		element((node) => node.tagName === "body")
	);
};

/**
 * Every anchor that a page's twin marks, in the page's order.
 *
 * @param {string} html The page's HTML.
 */
export const pageAnchors = (html) => {
	/** @type {Set<string>} */
	const anchors = new Set();
	const body = bodyOf(/** @type {HastNode} */ (htmlToHast(html)));
	blocks(body?.children ?? [], {
		twin: true,
		link: (/** @type {string} */ href) => href,
		diagram: () => "",
		unknown: () => {},
		marked: (/** @type {string} */ id) => anchors.add(id),
	});
	return anchors;
};

/**
 * A page's twin: frontmatter, then the page's body as Markdown, each link to
 * a page that has a twin, or to an old path of one, made a link to that twin.
 *
 * @param {string} html The page's HTML.
 * @param {{
 *   path: string,
 *   site: string,
 *   origin: string,
 *   diagram: (name: string) => string,
 *   pages: ReadonlySet<string>,
 *   modified?: string | undefined,
 *   block?: string | undefined,
 *   marked?: (path: string, anchor: string) => boolean,
 * }} options `site` is the site a canonical URL names, which a link inside
 * the page may name too. `origin` starts each link: the site on Bencher Cloud, and none
 * on a self-hosted server, whose links stay root-relative. `pages` are the
 * paths that have a twin. `modified` is the date for a page that names none
 * of its own: a translation takes its English page's, and a generated page
 * has none. `block` goes between the frontmatter and the page: the block for
 * agents. `marked` tells whether a page's twin marks an anchor, without which
 * a link to an old path of the page drops the anchor.
 * @returns {{ markdown: string, meta: TwinMeta }}
 */
export const pageTwin = (
	html,
	{ path, site, origin, diagram, pages, modified, block, marked = () => false },
) => {
	const root = /** @type {HastNode} */ (htmlToHast(html));
	const element = (/** @type {(node: HastNode) => boolean} */ test) =>
		find(root, (node) => node.type === "element" && test(node));
	const body = bodyOf(root);
	/** @type {Set<string>} */
	const unknown = new Set();
	const link = (/** @type {string} */ href) => {
		if (href.startsWith("#")) {
			return href;
		}
		let url;
		try {
			url = new URL(href, `${site}${path}`);
		} catch {
			return href;
		}
		if (url.origin !== site) {
			return href;
		}
		// A published post keeps its links to old paths, which its twin follows.
		const moved = redirectOf(url.pathname);
		if (moved) {
			// The link's own section, or else the move's, where the new page has it.
			const { hash } = url;
			url = new URL(moved, site);
			url.hash = hash || url.hash;
			if (!marked(url.pathname, decodeURIComponent(url.hash.slice(1)))) {
				url.hash = "";
			}
		}
		if (pages.has(url.pathname)) {
			return `${origin}${twinPath(url.pathname)}${url.hash}`;
		}
		// A self-hosted server's page links a learn post on Bencher Cloud, which has its twin.
		const start = href.startsWith(site) ? site : origin;
		return start === site && POST.test(url.pathname)
			? `${start}${twinPath(url.pathname)}${url.hash}`
			: `${start}${url.pathname}${url.search}${url.hash}`;
	};
	// Each harness's name, from the page's harness choices, which names its own
	// command in the twin.
	const adapters = new Map(
		collectElements(root, (node) => node.properties?.dataAdapterChoice)
			.filter((node) => node.properties?.dataAdapterChoice)
			.map((node) => [
				String(node.properties?.dataAdapterChoice),
				label(node).replace(/\s+/g, " ").trim(),
			]),
	);
	const options = {
		twin: true,
		link,
		diagram,
		unknown: (/** @type {string} */ name) => unknown.add(name),
		adapters,
	};
	const markdown = body ? blocks(body.children ?? [], options) : [];
	if (unknown.size > 0) {
		throw new Error(
			`${path}: no Markdown form for ${[...unknown].map((name) => `.${name}`).join(", ")}; give it one in build/markdown.mjs`,
		);
	}
	// The page's own title, as the sidebar lists it: the tab row and the bar
	// mark their current link too.
	const rail = element((node) => hasClass(node, "dz-rail"));
	const current = rail
		? find(
				rail,
				(node) =>
					node.type === "element" &&
					node.tagName === "a" &&
					node.properties?.ariaCurrent === "page",
			)
		: undefined;
	// A folded group lists its own page first, as its overview, so the page's
	// heading names it.
	const overview = rail
		? collectElements(rail, (node) => hasClass(node, "dz-fold")).some(
				(fold) =>
					find(
						fold,
						(node) => node.type === "element" && node.tagName === "a",
					) === current,
			)
		: false;
	const h1 = body
		? find(body, (node) => node.type === "element" && node.tagName === "h1")
		: undefined;
	/** @type {TwinMeta} */
	const info = {
		title:
			(current && !overview && plain(current, options)) ||
			(h1 && plain(h1, options)) ||
			"",
		description: meta(root, "description") ?? "",
		url:
			attribute(
				root,
				(node) =>
					node.tagName === "link" &&
					Array.isArray(node.properties?.rel) &&
					node.properties.rel.includes("canonical"),
				"href",
			) ?? `${site}${path}`,
		locale: attribute(root, (node) => node.tagName === "html", "lang") ?? "en",
		modified:
			meta(root, "article:modified_time") ??
			meta(root, "article:published_time") ??
			attribute(root, (node) => node.tagName === "time", "dateTime") ??
			modified,
	};
	return {
		markdown: [
			"---",
			...Object.entries(info)
				.filter(([, value]) => value !== undefined)
				.map(([key, value]) => `${key}: ${yaml(value)}`),
			"---",
			"",
			...(block ? [block, ""] : []),
			markdown.join("\n\n"),
			"",
		].join("\n"),
		meta: info,
	};
};
