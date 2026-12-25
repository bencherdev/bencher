import { expect, test } from "vitest";
import { MAX_SECTION, links, twins } from "../e2e/docs";
import { anchorsIn, reader } from "./reader";
import {
	LOCALES,
	type Node,
	fileOf,
	hasClass,
	isRedirectPage,
	nodes,
	parse,
	read,
	sitemapPages,
} from "./site";

/** The fields of a twin's frontmatter, in order. */
const FRONTMATTER = ["title", "description", "url", "locale", "modified"];

interface Code {
	lang: string;
	code: string;
	/** Whether a list item holds it. */
	listed: boolean;
}

const text = (node: Node): string =>
	node.type === "text"
		? (node.value ?? "")
		: (node.children ?? []).map(text).join("");

/** Whether a twin writes an element as a list item: an item, a field, or a flag's fact. */
const isItem = (node: Node) =>
	node.tagName === "li" || node.tagName === "dt" || hasClass(node, "dz-field");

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

// Kills a page with no twin in either form, a moved page whose twin leads
// nowhere, a twin without its frontmatter or the block for agents, and a twin
// that loses a code block, a harness's own block, a line of a block, its
// language, or a list item's hold on what it holds.
test("every docs and learn page has a Markdown twin with its frontmatter, the block for agents, and its code", () => {
	const pages = sitemapPages();
	// Every locale's docs and learn pages: a sitemap that lost them would pass with none.
	expect(pages.length).toBeGreaterThan(800);
	const faults: string[] = [];
	for (const path of pages) {
		const [twin, index] = twins(path);
		const page = read(path);
		const markdown = read(twin);
		if (page === undefined || markdown === undefined) {
			faults.push(`${page === undefined ? path : twin}: no file`);
			continue;
		}
		if (markdown !== read(index)) {
			faults.push(`${index}: missing, or not the same as ${twin}`);
		}
		// A page that only sends the reader on has a twin that links where it goes.
		if (isRedirectPage(page)) {
			const [, target = ""] = /\]\(([^)]+)\)\.\n$/.exec(markdown) ?? [];
			// A pointer to HTML, or to a path that moves again, costs an agent a page.
			if (
				!(
					target.endsWith(".md") && fileOf(new URL(target, "http://x").pathname)
				)
			) {
				faults.push(`${twin}: moved, and lands at ${target || "nothing"}`);
			}
			continue;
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
		const root = parse(page);
		const [body = root] = nodes(
			root,
			(node) => node.properties?.dataSearchBody !== undefined,
		);
		const { found: blocks, nested } = pageCode(body);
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

// Kills a section that the search finds and that `read_docs` does not, or that
// it returns less of: one that ends anywhere but where the search's next one
// starts, at Keep Going, or at the end of the page. And a link in a twin to a
// section that the linked twin does not have.
test("read_docs returns all of each section that the search finds, and each that a twin links", () => {
	const readers = new Map<string, ReturnType<typeof reader>>();
	const readerOf = (twin: string) => {
		const own = readers.get(twin) ?? reader(read(twin) ?? "");
		readers.set(twin, own);
		return own;
	};
	const faults = new Set<string>();
	for (const locale of LOCALES) {
		const lang = locale.slice(1) || "en";
		const { s: sections }: { s: { u: string }[] } = JSON.parse(
			read(`/_search/${lang}.json`) ?? "{}",
		);
		expect(sections.length, lang).toBeGreaterThan(1_000);
		const urls = new Set(sections.map(({ u }) => u));
		for (const url of urls) {
			const [path = "", anchor] = url.split("#");
			if (!anchor) {
				continue;
			}
			const section = readerOf(twins(path)[0])(anchor);
			if (!section) {
				faults.add(`${url}: not in its twin`);
				continue;
			}
			const { next } = section;
			if (
				next !== undefined &&
				!/^## \[.* ➡\]\(/.test(next) &&
				!anchorsIn(next).some((each) => urls.has(`${path}#${each}`))
			) {
				faults.add(`${url}: ends before ${next}`);
			}
		}
	}
	for (const path of sitemapPages()) {
		for (const link of links(read(twins(path)[0]) ?? "")) {
			const [, twin = "", anchor = ""] =
				/^(?:https:\/\/bencher\.dev)?(\/[^#]+\.md)#(.+)$/.exec(link) ?? [];
			if (twin && !readerOf(twin)(decodeURIComponent(anchor))) {
				faults.add(`${path} links ${link}`);
			}
		}
	}
	expect([...faults]).toEqual([]);
});

/** The harnesses whose workflows, 3 in a section, are longer than a search returns. */
const CUT_WORKFLOWS = [
	"grpc/ghz",
	"haskell/criterion",
	"http/artillery",
	"http/bombardier",
	"http/fortio",
	"http/hey",
	"http/jmeter",
	"http/locust",
	"http/oha",
	"http/vegeta",
	"shell/hyperfine",
	"web/lighthouse",
].map((harness) => `/docs/harnesses/${harness}/#github-actions`);

// Kills a sentence too many in a section that holds a whole workflow, which the
// MCP server's `search_docs` would then return without its end.
test("search_docs returns the Bare Metal base workflow and the harnesses' workflows whole", () => {
	const { s: sections }: { s: { u: string; m: string }[] } = JSON.parse(
		read("/_search/en.json") ?? "{}",
	);
	const base = "/docs/guides/github-actions/#bare-metal-base-branch";
	const whole = sections.filter(
		({ u }) =>
			u === base ||
			(/^\/docs\/harnesses\/.+\/#github-actions$/.test(u) &&
				!CUT_WORKFLOWS.includes(u)),
	);
	expect(whole.map(({ u }) => u)).toContain(base);
	expect(whole.length).toBeGreaterThan(CUT_WORKFLOWS.length);
	const cut = whole.flatMap(({ u, m }) => {
		const answer = m.replaceAll("](/", "](https://bencher.dev/").trimEnd();
		const over = [...answer].length - MAX_SECTION;
		return over > 0 ? [`${u}: ${over} characters over`] : [];
	});
	expect(cut).toEqual([]);
});
