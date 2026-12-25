// The search index's sections, read from a built page's HTML. Plain JavaScript,
// since the build's integration loads it before anything compiles.
import { htmlToHast } from "satteri";
import { SEARCH, blocks, find, plain, skipped } from "./markdown.mjs";

/**
 * @typedef {import("./markdown.mjs").HastNode} HastNode
 * @typedef {{ u: string, t: string, h?: string, s: string, m: string, c?: string }} Section
 */

/**
 * A heading that starts a section, where it has an id. A post may rank a
 * heading of its body with its title, and the MCP server's `read_docs` ends
 * the section before it there (`plus/api_mcp/src/docs/markdown.rs`).
 */
const HEADING = /^h[1-3]$/;

/** Whether a node holds a section's heading, so it splits into sections. @param {HastNode} node */
const holdsHeading = (node) =>
	node.type === "element" &&
	!skipped(node, SEARCH) &&
	(node.children ?? []).some(
		(child) =>
			child.type === "element" &&
			((HEADING.test(child.tagName ?? "") && child.properties?.id) ||
				holdsHeading(child)),
	);

/**
 * Each section of a built page: its title and opening first, then each first-,
 * second-, and third-level heading with an id and what follows it, as Markdown.
 * Each also has the command that its page names, if it names one.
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
	const title = h1 ? plain(h1, SEARCH) : "";
	const command = body.properties?.dataSearchCommand;
	/** @type {Section[]} */
	const sections = [];
	/** @type {{ id?: string, heading?: string, parts: HastNode[] }} */
	let current = { parts: [] };
	const close = () => {
		const markdown = blocks(current.parts, SEARCH).join("\n\n").trim();
		if (markdown) {
			sections.push({
				u: current.id ? `${path}#${current.id}` : path,
				t: title,
				...(current.heading ? { h: current.heading } : {}),
				s: section,
				m: markdown,
				...(typeof command === "string" ? { c: command } : {}),
			});
		}
	};
	const split = (/** @type {HastNode[]} */ nodes) => {
		for (const node of nodes) {
			if (node.type !== "element" || node === h1) {
				continue;
			}
			const id = node.properties?.id;
			if (HEADING.test(node.tagName ?? "") && typeof id === "string") {
				close();
				current = {
					id,
					heading: plain(node, SEARCH),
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
