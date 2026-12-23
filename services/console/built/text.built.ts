import { readFileSync } from "node:fs";
import { beforeAll, expect, test } from "vitest";
import { LOCALES, decodeHtml, hasClass, htmlPages, nodes, parse } from "./site";

const CONCEPT = "/docs/concepts/thresholds/";
const QUICKSTART = "/docs/start/bencher-cloud/";
const SAMPLES = LOCALES.flatMap((lang) => [
	`${lang}${CONCEPT}`,
	`${lang}${QUICKSTART}`,
]);

const DOCS = /^(?:\/[a-z]{2})?\/docs\//;

/** What a page shows when its Markdown was not read: a link by reference, or emphasis. */
const RAW = [
	/[^\s\]]\]\[[^\s\]][^\]\n]*\]/,
	/(?<![\w/`])_[^_\s][^_\n]{0,60}_(?!\w)/,
	/[\u3040-\u30ff\u3400-\u9fff\uac00-\ud7af]_[^_\s][^_\n]{0,60}_/,
	/\*\*[^*\n]{1,60}\*\*/,
];

/** Each piece of a page's text that shows its Markdown. */
const rawIn = (html: string) => {
	const [main = ""] = /<main[\s\S]*<\/main>/.exec(html) ?? [];
	return main
		.replace(/<(pre|code|script|style)\b[\s\S]*?<\/\1>/g, "\n")
		.split(/<[^>]+>/)
		.flatMap((text) =>
			RAW.flatMap((pattern) => pattern.exec(decodeHtml(text))?.[0] ?? []),
		);
};

/** Each inline code that typography rewrote, so its flag does not run once copied. */
const rewrittenIn = (html: string) =>
	[
		...html
			.replace(/<pre\b[\s\S]*?<\/pre>/g, "")
			.matchAll(/<code\b[^>]*>[\s\S]*?<\/code>/g),
	].flatMap(([code]) => (/[\u2013\u2014\u2060]/.test(code) ? [code] : []));

/** A page's markup without its head and its code. */
const proseOf = (html: string) =>
	html
		.replace(/<head>[\s\S]*?<\/head>/, "")
		.replace(/<(script|style|pre|code)\b[\s\S]*?<\/\1>/g, "");

const CALLOUT = /<div role="note" class="dz-callout"[\s\S]*?<\/div><\/div>/g;
const hasStrayRabbit = (prose: string) =>
	prose
		.replace(CALLOUT, "")
		.replace(/<[^>]*>/g, "")
		.includes("🐰");

/** A paragraph or a list item whose text starts with the rabbit, in a callout too. */
const RABBIT_FIRST = /<(p|li)\b[^>]*>(?:\s|<(?!\/\1>)[^>]*>)*🐰/;

/** The classes of the components the docs drew with before the blocks. */
const OLD = ["expressive-code", "notification", "card"];
const oldIn = (html: string) => {
	const classes = new Set(
		[
			...html
				.replace(/<(script|style)\b[\s\S]*?<\/\1>/g, "")
				.matchAll(/<[a-z][^>]*?\sclass="([^"]*)"/g),
		].flatMap(([, names]) => (names ?? "").split(/\s+/)),
	);
	return OLD.filter((name) => classes.has(name));
};

/** How many of each block the page's prose holds. */
const blocksIn = (html: string) => {
	const [prose] = nodes(parse(html), (node) => hasClass(node, "dz-prose"));
	const count = (name: string) =>
		prose ? nodes(prose, (node) => hasClass(node, name)).length : 0;
	return {
		code: count("dz-code"),
		callouts: count("dz-callout"),
		congrats: count("dz-congrats"),
		next: count("dz-kg"),
	};
};

const pages = htmlPages()
	.filter(({ path }) => DOCS.test(path))
	.map(({ path, file }) => {
		const html = readFileSync(file, "utf8");
		const prose = proseOf(html);
		return {
			path,
			raw: rawIn(html),
			rewritten: rewrittenIn(html),
			stray: hasStrayRabbit(prose),
			rabbitFirst: RABBIT_FIRST.test(prose),
			old: oldIn(html),
			blocks: SAMPLES.includes(path) ? blocksIn(html) : undefined,
		};
	});

// With no page to read, most of these checks would pass.
beforeAll(() => {
	expect(pages.length).toBeGreaterThan(500);
});

// Kills a 🐰 left in a docs page's text outside a callout, in any locale,
// whether its quote was written as Markdown or as JSX, and one that starts a
// callout's own text, beside the icon it has.
test("no docs page holds a 🐰 outside a callout, or starts a block with one", () => {
	expect(
		pages
			.filter(({ stray, rabbitFirst }) => stray || rabbitFirst)
			.map(({ path }) => path),
	).toEqual([]);
});

// Kills a flag in inline code whose dashes typography joined, or that a word joiner splits.
test("no docs page rewrites its inline code", () => {
	expect(
		pages.flatMap(({ path, rewritten }) =>
			rewritten.map((code) => `${path}: ${code}`),
		),
	).toEqual([]);
});

// Kills a link whose definition is gone, and an emphasis beside a Chinese,
// Japanese, or Korean letter, which underscores do not open: each shows its Markdown.
test("no docs page shows raw Markdown", () => {
	expect(
		pages.flatMap(({ path, raw }) => raw.map((text) => `${path}: ${text}`)),
	).toEqual([]);
});

// Kills a page in any locale whose blocks fall back to the old components.
test("every docs page draws the blocks, in every locale", () => {
	expect(
		pages.flatMap(({ path, old }) => old.map((name) => `${path}: .${name}`)),
	).toEqual([]);
	const found = new Map(pages.map(({ path, blocks }) => [path, blocks]));
	const wrong = SAMPLES.flatMap((path) => {
		const blocks = found.get(path);
		const drawn =
			blocks &&
			blocks.code > 0 &&
			(path.endsWith(QUICKSTART) ||
				(blocks.callouts > 0 && blocks.congrats === 1 && blocks.next === 1));
		return drawn ? [] : [`${path}: ${JSON.stringify(blocks) ?? "no page"}`];
	});
	expect(wrong).toEqual([]);
});
