// The indexes of the Markdown twins: `/llms.txt`, each section's `llms.txt`,
// and `/llms-full.txt`. Plain JavaScript, since the build's integration loads
// it before anything compiles.
import { htmlToHast } from "satteri";
import { STALE } from "./block.mjs";
import { find } from "./markdown.mjs";
import { twinPath } from "./paths.mjs";

/** @typedef {import("./markdown.mjs").HastNode} HastNode */
/** @typedef {import("./twins.mjs").TwinMeta} TwinMeta */

/** @param {HastNode} node @param {string} name */
const has = (node, name) =>
	Array.isArray(node.properties?.className) &&
	node.properties.className.includes(name);

/** @param {HastNode} node @returns {string} */
const text = (node) =>
	node.type === "text"
		? (node.value ?? "")
		: (node.children ?? []).map(text).join("");

/** @param {HastNode} node */
const label = (node) => text(node).replace(/\s+/g, " ").trim();

/** @param {HastNode} node @returns {HastNode[]} */
const elements = (node) =>
	(node.children ?? []).filter((child) => child.type === "element");

/** @typedef {{ label?: string | undefined, paths: string[] }} Group */

/** @param {string} href */
const pageOf = (href) => href.replace(/#.*$/, "");

/**
 * A section's sidebar, from one of its built pages: the section's name, and
 * its groups in order, each with its label, where it has one, and its pages'
 * paths. `lists` are the pages whose group holds their own headings alone,
 * such as an API group's operations or the errors by kind: each of them lists
 * what is under it. Undefined for a page with no sidebar.
 *
 * @param {string} html
 * @returns {{ name: string, groups: Group[], lists: string[] } | undefined}
 */
export const railOf = (html) => {
	const root = /** @type {HastNode} */ (htmlToHast(html));
	const rail = find(
		root,
		(node) => node.type === "element" && has(node, "dz-rail"),
	);
	if (!rail) {
		return undefined;
	}
	/** @type {Group[]} */
	const groups = [];
	/** The pages of no group. @type {Group} */
	const loose = { paths: [] };
	/** @type {string[]} */
	const lists = [];
	for (const child of elements(rail)) {
		const links = elements(child).filter((each) => each.tagName === "a");
		if (child.tagName === "a") {
			loose.paths.push(pageOf(String(child.properties?.href)));
		} else if (has(child, "dz-fold")) {
			const summary = elements(child).find(
				(each) => each.tagName === "summary",
			);
			const paths = [
				...new Set(links.map((each) => pageOf(String(each.properties?.href)))),
			];
			if (paths.length === 1 && links.length > 1) {
				loose.paths.push(...paths);
				lists.push(...paths);
			} else {
				groups.push({ label: summary ? label(summary) : "", paths });
			}
		} else {
			throw new Error(
				`The sidebar draws a <${child.tagName}> that the indexes cannot read; give it a form in build/llms.mjs`,
			);
		}
	}
	return {
		name: String(rail.properties?.ariaLabel ?? ""),
		groups: [...groups, loose],
		lists,
	};
};

/**
 * A section's pages under its sidebar's groups, in its order. A page that the
 * sidebar leaves out, such as a subcommand's, follows the page it is under;
 * any other goes last.
 *
 * @param {readonly Group[]} groups
 * @param {readonly string[]} paths Each page of the section.
 * @returns {Group[]}
 */
export const groupPages = (groups, paths) => {
	const listed = groups
		.flatMap((group) => group.paths)
		.filter((path) => paths.includes(path));
	/** @type {Map<string | undefined, string[]>} */
	const under = new Map();
	for (const path of paths.filter((each) => !listed.includes(each))) {
		const [above] = listed
			.filter((each) => path.startsWith(each))
			.sort((a, b) => b.length - a.length);
		under.set(above, [...(under.get(above) ?? []), path]);
	}
	return [
		...groups.map((group) => ({
			label: group.label,
			paths: group.paths
				.filter((path) => listed.includes(path))
				.flatMap((path) => [path, ...(under.get(path) ?? [])]),
		})),
		{ paths: under.get(undefined) ?? [] },
	];
};

/**
 * A page's line in an index: its English twin and its description, and for a
 * page that lists the pages under it, how many and where they are.
 *
 * @param {{ path: string, meta: TwinMeta, origin: string, links?: number }} options
 */
export const indexEntry = ({ path, meta, origin, links = 0 }) =>
	[
		`- [${meta.title}](${origin}${twinPath(path)})`,
		meta.description ? `: ${meta.description}` : "",
		links > 0
			? ` (${links} more pages, each at \`${origin}${path}<name>.md\`)`
			: "",
	].join("");

/**
 * Where each page of an index is in the other languages, which its links
 * leave out: 9 links for each page would hide the pages.
 *
 * @param {readonly string[]} languages
 */
export const languagesLine = (languages) =>
	`Every page is also in ${languages.length} more languages, at \`/<language>/<same path>\`, such as \`/${languages[0]}/docs.md\`: ${languages.map((lang) => `\`${lang}\``).join(", ")}.`;

/**
 * A section's `llms.txt`: its title, the other languages, then its pages under
 * its sidebar's groups, and under one more heading for the pages of no group,
 * since the format puts each list under a heading.
 *
 * @param {{ title: string, languages: readonly string[], groups: readonly { label?: string | undefined, entries: readonly string[] }[] }} options
 */
export const sectionIndex = ({ title, languages, groups }) => {
	const named = groups.filter(
		(group) => group.label && group.entries.length > 0,
	);
	const loose = groups
		.filter((group) => !group.label)
		.flatMap((group) => group.entries);
	return `${[
		`# ${title}`,
		languagesLine(languages),
		...named.flatMap((group) => [
			`## ${group.label}`,
			group.entries.join("\n"),
		]),
		...(loose.length > 0
			? [named.length > 0 ? "## Other" : "## Pages", loose.join("\n")]
			: []),
	].join("\n\n")}\n`;
};

/**
 * `/llms.txt`: what changed since training, then one line for each
 * section's index, then the discovery links and the BMF JSON Schema.
 *
 * @param {{
 *   origin: string,
 *   sections: readonly { label: string, path: string, about: string }[],
 *   discovery: readonly { label: string, path: string, about: string }[],
 *   languages: readonly string[],
 *   fullBytes: number,
 * }} options `fullBytes` is the size of `/llms-full.txt`, which says whether to open it.
 */
export const llmsIndex = ({
	origin,
	sections,
	discovery,
	languages,
	fullBytes,
}) => {
	// A URL with a placeholder in it is a form to fill in, not a link.
	const line = (
		/** @type {{ label: string, path: string, about: string }} */ link,
	) =>
		`- ${
			link.path.includes("<QUERY>")
				? `${link.label}: \`${origin}${link.path}\``
				: `[${link.label}](${origin}${link.path})`
		}${link.about ? `: ${link.about}` : ""}`;
	return `${[
		"# Bencher",
		"> Bencher is a suite of continuous benchmarking tools. It tracks benchmark results over time and catches performance regressions in CI, before they merge.",
		`Every docs page and learn post has a Markdown twin: replace the \`/\` at the end of its path with \`.md\`${origin ? ", or send `Accept: text/markdown`" : ""}. Search with 2 to 4 keywords, do not crawl: \`${origin}/.well-known/search?q=<QUERY>\`.`,
		languagesLine(languages),
		"What changed since your training:",
		STALE.trim(),
		"## Docs",
		sections.map(line).join("\n"),
		"## Discovery",
		[
			...discovery,
			{
				label: "Every English page",
				path: "/llms-full.txt",
				about: `one file, ${(fullBytes / 1_000_000).toFixed(1)} MB`,
			},
			{
				label: "Bencher Metric Format JSON Schema",
				path: "/v1/bmf.json",
				about: "",
			},
		]
			.map(line)
			.join("\n"),
	].join("\n\n")}\n`;
};

/** A twin's block for agents, which the full file carries once. */
const TWIN_BLOCK =
	/^(---\n[\s\S]*?\n---\n\n)> \*\*For agents\.\*\*[\s\S]*?\n\n/;

/**
 * `/llms-full.txt`: every English twin in one file, in the indexes' order,
 * with the block for agents once at the top.
 *
 * @param {{ origin: string, block: string, twins: readonly string[] }} options
 */
export const llmsFull = ({ origin, block, twins }) =>
	[
		"# Bencher",
		`> Every English page of this server, as its Markdown twin. The index is \`${origin}/llms.txt\`.`,
		block,
		...twins.map((twin) => twin.replace(TWIN_BLOCK, "$1")),
	].join("\n\n");
