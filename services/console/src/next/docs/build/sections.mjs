// The search index's sections, read from a built page's HTML. Plain JavaScript,
// since the build's integration loads it before anything compiles.
import { htmlToHast } from "satteri";

/**
 * @typedef {{ type: string, tagName?: string, value?: string, properties?: Record<string, unknown>, children?: HastNode[] }} HastNode
 * @typedef {{ u: string, t: string, h?: string, s: string, m: string }} Section
 */

const SKIP = new Set([
	"button",
	"svg",
	"script",
	"style",
	"template",
	"img",
	"input",
	"select",
	"astro-island",
	"nav",
]);
const BLOCKS = new Set([
	"p",
	"pre",
	"ul",
	"ol",
	"table",
	"blockquote",
	"details",
	"hr",
	"h1",
	"h2",
	"h3",
	"h4",
	"h5",
	"h6",
]);

/** @param {HastNode} node */
const classes = (node) => {
	const value = node.properties?.className;
	return Array.isArray(value) ? value.map(String) : [];
};

/** @param {HastNode} node */
const skipped = (node) =>
	node.type === "element" &&
	(SKIP.has(node.tagName ?? "") ||
		node.properties?.hidden !== undefined ||
		node.properties?.dataSearchSkip !== undefined ||
		classes(node).some((name) =>
			["anchor", "dz-code-head", "dz-kg"].includes(name),
		));

/** @param {HastNode} node @returns {string} */
const text = (node) =>
	node.type === "text"
		? (node.value ?? "")
		: node.type === "element" && !skipped(node)
			? (node.children ?? []).map(text).join("")
			: node.type === "root"
				? (node.children ?? []).map(text).join("")
				: "";

/** @param {string} value */
const squash = (value) => value.replace(/⁠/g, "").replace(/\s+/g, " ");

/** The Markdown of an element's inline content. @param {HastNode[]} nodes @returns {string} */
const inline = (nodes) =>
	nodes
		.map((node) => {
			if (node.type === "text") {
				return squash(node.value ?? "");
			}
			if (node.type !== "element" || skipped(node)) {
				return "";
			}
			const inner = () => inline(node.children ?? []);
			switch (node.tagName) {
				case "code":
					return `\`${squash(text(node))}\``;
				case "strong":
				case "b":
					return `**${inner().trim()}**`;
				case "em":
				case "i":
					return `*${inner().trim()}*`;
				case "a": {
					const href = node.properties?.href;
					const label = inner().trim();
					return typeof href === "string" && label && !href.startsWith("#")
						? `[${label}](${href})`
						: label;
				}
				case "br":
					return "\n";
				default:
					return inner();
			}
		})
		.join("");

/** Whether a node is a callout, which reads as a quote. @param {HastNode} node */
const note = (node) => node.properties?.role === "note";

/** Whether a node, or one inside it, is a block, which inline content cannot hold. @param {HastNode} node @returns {boolean} */
const block = (node) =>
	node.type === "element" &&
	!skipped(node) &&
	(note(node) ||
		BLOCKS.has(node.tagName ?? "") ||
		(node.children ?? []).some(block));

/** The Markdown of a run of block content; a run of inline content is one paragraph. @param {HastNode[]} nodes @param {string} [indent] @returns {string[]} */
const blocks = (nodes, indent = "") => {
	if (!nodes.some(block)) {
		const paragraph = inline(nodes).trim();
		return paragraph ? [paragraph] : [];
	}
	return nodes.flatMap((node) => {
		if (node.type === "text") {
			const value = squash(node.value ?? "").trim();
			return value ? [value] : [];
		}
		if (node.type !== "element" || skipped(node)) {
			return [];
		}
		const children = node.children ?? [];
		const tag = node.tagName ?? "";
		const heading = /^h([1-6])$/.exec(tag);
		if (heading) {
			return [`${"#".repeat(Number(heading[1]))} ${inline(children).trim()}`];
		}
		switch (note(node) ? "blockquote" : tag) {
			case "p":
				return [inline(children).trim()].filter(Boolean);
			case "pre": {
				const lang =
					node.properties?.dataLang ?? node.properties?.dataLanguage ?? "";
				return [`\`\`\`${lang}\n${text(node).replace(/\n+$/, "")}\n\`\`\``];
			}
			case "ul":
			case "ol":
				return [
					children
						.filter(
							(child) => child.type === "element" && child.tagName === "li",
						)
						.map((item, index) => {
							const marker = tag === "ol" ? `${index + 1}. ` : "- ";
							const [first = "", ...rest] = blocks(
								item.children ?? [],
								`${indent}  `,
							);
							return [
								`${indent}${marker}${first}`,
								...rest.map((line) => `${indent}  ${line}`),
							].join("\n");
						})
						.join("\n"),
				];
			case "blockquote":
				return [
					blocks(children)
						.join("\n\n")
						.split("\n")
						.map((line) => `> ${line}`.trimEnd())
						.join("\n"),
				];
			case "details": {
				const summary = children.find(
					(child) => child.type === "element" && child.tagName === "summary",
				);
				return [
					...(summary ? [`**${inline(summary.children ?? []).trim()}**`] : []),
					...blocks(children.filter((child) => child !== summary)),
				];
			}
			case "table": {
				const rows = [];
				const walk = (/** @type {HastNode} */ part) => {
					for (const child of part.children ?? []) {
						if (child.type !== "element") {
							continue;
						}
						if (child.tagName === "tr") {
							rows.push(
								(child.children ?? [])
									.filter((cell) => cell.type === "element")
									.map((cell) =>
										inline(cell.children ?? [])
											.trim()
											.replace(/\|/g, "\\|"),
									),
							);
						} else {
							walk(child);
						}
					}
				};
				walk(node);
				const [head = [], ...body] = rows;
				return [
					[
						`| ${head.join(" | ")} |`,
						`| ${head.map(() => "---").join(" | ")} |`,
						...body.map((row) => `| ${row.join(" | ")} |`),
					].join("\n"),
				];
			}
			case "hr":
				return ["---"];
			default:
				return BLOCKS.has(tag) ? [] : blocks(children, indent);
		}
	});
};

/** Whether a node holds a section's heading, so it splits into sections. @param {HastNode} node */
const holdsHeading = (node) =>
	node.type === "element" &&
	!skipped(node) &&
	(node.children ?? []).some(
		(child) =>
			child.type === "element" &&
			((/^h[23]$/.test(child.tagName ?? "") && child.properties?.id) ||
				holdsHeading(child)),
	);

/** @param {HastNode} node @param {(node: HastNode) => boolean} test @returns {HastNode | undefined} */
const find = (node, test) => {
	if (test(node)) {
		return node;
	}
	for (const child of node.children ?? []) {
		const found = find(child, test);
		if (found) {
			return found;
		}
	}
	return undefined;
};

/**
 * Each section of a built page: its title and opening first, then each
 * second- and third-level heading with an id and what follows it, as Markdown.
 *
 * @param {string} html The page's HTML.
 * @param {string} path The page's path, which each section's URL starts with.
 * @param {string} section The docs section or `learn`, which search can narrow to.
 * @returns {Section[]}
 */
export const pageSections = (html, path, section) => {
	const root = /** @type {HastNode} */ (htmlToHast(html));
	const body = find(
		root,
		(node) =>
			node.type === "element" && node.properties?.dataSearchBody !== undefined,
	);
	if (!body) {
		return [];
	}
	const h1 = find(
		body,
		(node) => node.type === "element" && node.tagName === "h1",
	);
	const title = h1 ? squash(text(h1)).trim() : "";
	/** @type {Section[]} */
	const sections = [];
	/** @type {{ id?: string, heading?: string, parts: HastNode[] }} */
	let current = { parts: [] };
	const close = () => {
		const markdown = blocks(current.parts).join("\n\n").trim();
		if (markdown) {
			sections.push({
				u: current.id ? `${path}#${current.id}` : path,
				t: title,
				...(current.heading ? { h: current.heading } : {}),
				s: section,
				m: markdown,
			});
		}
	};
	const split = (/** @type {HastNode[]} */ nodes) => {
		for (const node of nodes) {
			if (node.type !== "element" || node === h1) {
				continue;
			}
			const id = node.properties?.id;
			if (/^h[23]$/.test(node.tagName ?? "") && typeof id === "string") {
				close();
				current = {
					id,
					heading: squash(text(node)).trim(),
					parts: [node],
				};
			} else if (holdsHeading(node)) {
				split(node.children ?? []);
			} else {
				current.parts.push(node);
			}
		}
	};
	split(body.children ?? []);
	close();
	return sections;
};
