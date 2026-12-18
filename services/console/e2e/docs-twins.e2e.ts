import type { APIRequestContext } from "@playwright/test";
import { htmlToHast } from "satteri";
import { expect, test } from "./fixtures";

// Every docs and learn page, in every locale, as the sitemap lists it.
const AGENT_PAGE = /^\/(?:[a-z]{2}\/)?(?:docs|learn)\/(?:.*\/)?$/;
const FRONTMATTER = ["title", "description", "url", "locale", "modified"];

interface Code {
	lang: string;
	code: string;
	/** Whether a list item holds it. */
	listed: boolean;
}

interface Node {
	type: string;
	tagName?: string;
	value?: string;
	properties?: Record<string, unknown>;
	children?: Node[];
}

const sitemapPages = async (request: APIRequestContext) => {
	const index = await (await request.get("/sitemap-index.xml")).text();
	const pages: string[] = [];
	for (const [, sitemap] of index.matchAll(/<loc>([^<]+)<\/loc>/g)) {
		const xml = await (
			await request.get(new URL(sitemap ?? "").pathname)
		).text();
		for (const [, loc] of xml.matchAll(/<loc>([^<]+)<\/loc>/g)) {
			const path = new URL(loc ?? "").pathname;
			if (AGENT_PAGE.test(path)) {
				pages.push(path);
			}
		}
	}
	return pages;
};

const text = (node: Node): string =>
	node.type === "text"
		? (node.value ?? "")
		: (node.children ?? []).map(text).join("");

/** Whether a twin writes an element as a list item: an item, a field, or a flag's fact. */
const isItem = (node: Node) =>
	node.tagName === "li" ||
	node.tagName === "dt" ||
	(Array.isArray(node.properties?.className) &&
		node.properties.className.includes("dz-field"));

/** Each code block on a page, every tab and every harness's included, and how many list items and fields sit in another. */
const pageCode = (root: Node) => {
	const found: Code[] = [];
	let nested = 0;
	const walk = (node: Node, listed: boolean) => {
		if (node.tagName === "pre") {
			found.push({
				lang: String(node.properties?.dataLang ?? ""),
				code: text(node).replace(/\n+$/, ""),
				listed,
			});
			return;
		}
		const item = isItem(node);
		if (item && listed) {
			nested += 1;
		}
		for (const child of node.children ?? []) {
			walk(child, listed || item);
		}
	};
	walk(root, false);
	return { found, nested };
};

/**
 * Each fenced code block in a twin, read under the blockquote and the list
 * item that hold it, and how many list items sit in another. A line that does
 * not sit under its fence's indent spoils the code, so the block matches
 * nothing.
 */
const twinCode = (markdown: string) => {
	const found: Code[] = [];
	let nested = 0;
	const lines = markdown.split("\n");
	for (let at = 0; at < lines.length; at++) {
		const line = lines[at] ?? "";
		if (/^(?:> )* {2,}(?:- |\d+\. )/.test(line)) {
			nested += 1;
		}
		const open = /^((?:> ?)*)((?: |- |\d+\. )*)(`{3,})([^`\s]*)/.exec(line);
		if (!open) {
			continue;
		}
		const [, quote = "", lead = "", marks = "", lang = ""] = open;
		const pad = " ".repeat(lead.length);
		const code: string[] = [];
		for (at++; at < lines.length; at++) {
			const next = lines[at] ?? "";
			const inner =
				next === quote.trimEnd()
					? ""
					: next.startsWith(quote)
						? next.slice(quote.length)
						: `\u0000${next}`;
			if (inner.startsWith(pad) && inner.slice(pad.length) === marks) {
				break;
			}
			code.push(
				inner === ""
					? ""
					: inner.startsWith(pad)
						? inner.slice(pad.length)
						: `\u0000${inner}`,
			);
		}
		found.push({ lang, code: code.join("\n"), listed: lead.length > 0 });
	}
	return { found, nested };
};

/** How many blocks of each language, a diagram's Mermaid source aside. */
const counts = (blocks: readonly Code[]) => {
	const count = new Map<string, number>();
	for (const { lang } of blocks) {
		if (lang !== "mermaid") {
			count.set(lang, (count.get(lang) ?? 0) + 1);
		}
	}
	return count;
};

const body = (root: Node): Node | undefined => {
	if (root.properties?.dataSearchBody !== undefined) {
		return root;
	}
	for (const child of root.children ?? []) {
		const found = body(child);
		if (found) {
			return found;
		}
	}
	return undefined;
};

// Kills a page with no twin in either form, a twin served as anything but
// Markdown, a twin without its frontmatter or the block for agents, and a
// twin that loses a code block, a harness's own block, a line of a block, its
// language, or a list item's hold on what it holds.
test("every docs and learn page has a Markdown twin with its frontmatter, the block for agents, and its code", async ({
	request,
}) => {
	test.setTimeout(300_000);
	const pages = await sitemapPages(request);
	// Every locale's docs and learn pages: a sitemap that lost them would pass with none.
	expect(pages.length).toBeGreaterThan(800);
	const faults: string[] = [];
	for (const path of pages) {
		const twin = `${path.replace(/\/$/, "")}.md`;
		const [html, short, long] = await Promise.all([
			request.get(path),
			request.get(twin),
			request.get(`${path}index.md`),
		]);
		const page = await html.text();
		// A page that only sends the reader on has a twin that links where it goes.
		if (/<meta\s+http-equiv="refresh"/i.test(page.slice(0, 1024))) {
			const pointer = short.ok() ? await short.text() : "";
			const [, target = ""] = /\]\(([^)]+)\)\.\n$/.exec(pointer) ?? [];
			const lands = target
				? (
						await request.get(new URL(target, "http://x").pathname, {
							maxRedirects: 0,
						})
					).status()
				: 0;
			// A pointer to HTML, or to a path that moves again, costs an agent a page.
			if (!(long.ok() && lands === 200 && target.endsWith(".md"))) {
				faults.push(
					`${twin}: moved, and lands at ${target || "nothing"} ${lands}`,
				);
			}
			continue;
		}
		if (!(short.ok() && long.ok())) {
			faults.push(`${path}: ${short.status()} ${long.status()}`);
			continue;
		}
		const markdown = await short.text();
		if (markdown !== (await long.text())) {
			faults.push(`${path}: the twin's 2 forms differ`);
		}
		if (!short.headers()["content-type"]?.startsWith("text/markdown")) {
			faults.push(`${twin}: ${short.headers()["content-type"]}`);
		}
		const [, front = ""] = /^---\n([\s\S]*?)\n---\n/.exec(markdown) ?? [];
		const keys = front.split("\n").map((line) => line.split(":")[0]);
		// A generated page names no date, so its twin has no key for one.
		const dated = /<meta property="article:(?:modified|published)_time"/.test(
			page,
		);
		const wanted = FRONTMATTER.filter(
			(key) => key !== "modified" || dated || keys.includes(key),
		);
		if (keys.join() !== wanted.join()) {
			faults.push(`${twin}: frontmatter ${keys.join()}`);
		}
		const after = markdown.slice(front.length + 9);
		if (
			!(
				after.startsWith("\n> **For agents.**") &&
				after.includes("\n> **What changed since your training:**\n") &&
				/\n> - [^\n]*: `[^`]*\/llms\.txt`\n/.test(after)
			)
		) {
			faults.push(`${twin}: no block for agents after its frontmatter`);
		}
		for (const line of front.split("\n")) {
			if (/: ""$/.test(line)) {
				faults.push(`${twin}: empty ${line}`);
			}
		}
		const root = htmlToHast(page) as Node;
		const { found: blocks, nested } = pageCode(body(root) ?? root);
		const { found: twinBlocks, nested: twinNested } = twinCode(markdown);
		if (twinNested !== nested) {
			faults.push(
				`${twin}: ${twinNested} nested list items and fields, not ${nested}`,
			);
		}
		const [want, have] = [counts(blocks), counts(twinBlocks)];
		for (const lang of new Set([...want.keys(), ...have.keys()])) {
			if (want.get(lang) !== have.get(lang)) {
				faults.push(
					`${twin}: ${have.get(lang) ?? 0} \`\`\`${lang} blocks, not ${want.get(lang) ?? 0}`,
				);
			}
		}
		for (const { lang, code, listed } of blocks) {
			const at = twinBlocks.findIndex(
				(block) =>
					block.lang === lang && block.code === code && block.listed === listed,
			);
			if (at === -1) {
				faults.push(
					`${twin}: no whole \`\`\`${lang} block ${code.slice(0, 40)}`,
				);
			} else {
				twinBlocks.splice(at, 1);
			}
		}
	}
	expect(faults).toEqual([]);
});
