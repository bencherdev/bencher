import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { htmlToHast } from "satteri";

/** The pages and the files the console's build wrote. */
const CLIENT = fileURLToPath(new URL("../dist/client/", import.meta.url));

if (!statSync(CLIENT, { throwIfNoEntry: false })?.isDirectory()) {
	throw new Error(
		`No built site at ${CLIENT}. Build it first: \`npm run cloudflare\`.`,
	);
}

/** Each locale's prefix; English has none. */
export const LOCALES = [
	"",
	"/de",
	"/es",
	"/fr",
	"/ja",
	"/ko",
	"/pt",
	"/ru",
	"/zh",
];

/** Every built page, by its path on the site. */
export const htmlPages = (dir = CLIENT): { path: string; file: string }[] =>
	readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
		const file = join(dir, entry.name);
		if (entry.isDirectory()) {
			return htmlPages(file);
		}
		const path = `/${relative(CLIENT, file).split(sep).join("/")}`;
		return entry.name.endsWith(".html")
			? [{ path: path.replace(/index\.html$/, ""), file }]
			: [];
	});

const files = new Map<string, string | undefined>();

/** The built file a site path serves, if any. */
export const fileOf = (path: string) => {
	if (!files.has(path)) {
		const decoded = decodeURIComponent(path);
		files.set(
			path,
			[
				join(CLIENT, decoded, "index.html"),
				join(CLIENT, decoded),
				join(CLIENT, `${decoded.replace(/\/$/, "")}.html`),
			].find((file) => statSync(file, { throwIfNoEntry: false })?.isFile()),
		);
	}
	return files.get(path);
};

/** What a site path serves, or undefined when the build wrote no file for it. */
export const read = (path: string) => {
	const file = fileOf(path);
	return file === undefined ? undefined : readFileSync(file, "utf8");
};

/** Every docs and learn page the sitemap lists, in every locale. */
export const sitemapPages = () => {
	const locs = (path: string) =>
		[...(read(path) ?? "").matchAll(/<loc>([^<]+)<\/loc>/g)].map(
			([, loc]) => new URL(loc ?? "").pathname,
		);
	return locs("/sitemap-index.xml")
		.flatMap(locs)
		.filter((path) =>
			/^\/(?:[a-z]{2}\/)?(?:docs|learn)\/(?:.*\/)?$/.test(path),
		);
};

/** Whether a built page only sends the reader on, with no body and no twin of its own. */
export const isRedirectPage = (html: string) =>
	/<meta\s+http-equiv="refresh"/i.test(html.slice(0, 1024));

export const decodeHtml = (text: string) =>
	text
		.replaceAll("&amp;", "&")
		.replaceAll("&quot;", '"')
		.replaceAll("&#39;", "'")
		.replaceAll("&lt;", "<")
		.replaceAll("&gt;", ">");

/** The ids a page's anchors can name. */
export const idsIn = (html: string) =>
	new Set(
		[...html.matchAll(/\sid="([^"]+)"/g)].map(([, id]) => decodeHtml(id ?? "")),
	);

export interface Node {
	type: string;
	tagName?: string;
	value?: string;
	properties?: Record<string, unknown>;
	children?: Node[];
}

export const parse = (html: string) => htmlToHast(html) as Node;

/** Every node in a tree that passes a test, in the page's order. */
export const nodes = (root: Node, test: (node: Node) => boolean) => {
	const found: Node[] = [];
	const walk = (node: Node) => {
		if (test(node)) {
			found.push(node);
		}
		for (const child of node.children ?? []) {
			walk(child);
		}
	};
	walk(root);
	return found;
};

export const hasClass = (node: Node, name: string) =>
	Array.isArray(node.properties?.className) &&
	node.properties.className.includes(name);
