import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { cloudLinks, uniqueHeadings, wholeFlags } from "./html";

const SRC = new URL("../../", import.meta.url);

/** Each source of a docs page: its text, its chunks, and the shell around it. */
const sources = () =>
	readdirSync(fileURLToPath(SRC), { recursive: true })
		.map(String)
		.filter(
			(file) =>
				/^(?:content|chunks)\/(?:docs-|general\/)|^(?:next|components|layouts|pages)\/docs\/|^pages\/\[lang\]\/docs\//.test(
					file,
				) &&
				/\.(?:mdx|astro)$/.test(file) &&
				// A learn post's own frame.
				!/\/(?:CloudPost|InnerLayout|LearnLayout)\.astro$/.test(file),
		)
		.map((file) => ({ file, text: readFileSync(new URL(file, SRC), "utf8") }));

describe("wholeFlags", () => {
	// Kills a flag that breaks after its hyphens, and a command or a block that can no longer wrap.
	test("keeps an inline flag on one line, and nothing else", () => {
		expect(wholeFlags("<p>Set <code>--key</code>.</p>")).toBe(
			'<p>Set <code class="dz-flagname">--key</code>.</p>',
		);
		for (const other of [
			"<code>bencher run --key</code>",
			"<code>--branch &lt;BRANCH&gt;</code>",
			'<pre><code class="x">--key</code></pre>',
			"<code>value</code>",
		]) {
			expect(wholeFlags(other)).toBe(other);
		}
	});
});

describe("cloudLinks", () => {
	// Kills a self-hosted page that links to a page its console does not serve.
	test("sends what Bencher Cloud alone serves to it, in every locale", () => {
		expect(
			cloudLinks(
				'<a href="/learn/engineering/">a</a><a class="b" href="/de/learn/">b</a><a href="/pricing/">c</a><a href="/perf/x?y=1">d</a>',
			),
		).toBe(
			'<a href="https://bencher.dev/learn/engineering/">a</a><a class="b" href="https://bencher.dev/de/learn/">b</a><a href="https://bencher.dev/pricing/">c</a><a href="https://bencher.dev/perf/x?y=1">d</a>',
		);
	});

	test("leaves the docs, the console, and other sites alone", () => {
		const html =
			'<a href="/docs/guides/claim/">a</a><a href="/ja/docs/">b</a><a href="/console/">c</a><a href="https://example.com/learn/">d</a><a href="#learn">e</a>';
		expect(cloudLinks(html)).toBe(html);
	});

	// Kills a docs page whose text links a page that a self-hosted console neither
	// serves nor sends its reader to Bencher Cloud for.
	test("covers every page outside the docs that a docs page's text links", () => {
		const served =
			/^\/(?:[a-z]{2}\/)?(?:docs|console|auth|download|brand|legal)(?:[/?#]|$)/;
		const lacking = sources().flatMap(({ file, text }) =>
			[...text.matchAll(/(?:\]\(|\]: |href=")(\/[a-z][^\s")]*)/g)]
				.map(([, href = ""]) => href)
				.filter(
					(href) =>
						!served.test(href) &&
						cloudLinks(`<a href="${href}">`) === `<a href="${href}">`,
				)
				.map((href) => `${file}: ${href}`),
		);
		expect(lacking).toEqual([]);
	});

	// Kills a docs page that sends a self-hosted reader away, as the docs once did.
	test("no docs page redirects a self-hosted reader", () => {
		expect(sources().length).toBeGreaterThan(100);
		expect(
			sources()
				.filter(({ text }) => /SelfHostedRedir|http-equiv="refresh"/.test(text))
				.map(({ file }) => file),
		).toEqual([]);
	});
});

describe("uniqueHeadings", () => {
	const heading = (level: number, id: string, link = id) =>
		`<h${level} id="${id}">${id}<a class="anchor" href="#${link}"></a></h${level}>`;

	// Kills a heading that its own link cannot reach, a first copy whose links
	// broke, and a later copy that does not say which command it is of.
	test("keep the first, and name a later one after its section", () => {
		const page = [
			heading(2, "runner-up"),
			heading(3, "options"),
			heading(3, "--help"),
			heading(2, "runner-run"),
			heading(3, "options"),
			heading(3, "--help"),
		].join("");
		expect(uniqueHeadings(page)).toBe(
			[
				heading(2, "runner-up"),
				heading(3, "options"),
				heading(3, "--help"),
				heading(2, "runner-run"),
				heading(3, "runner-run-options"),
				heading(3, "runner-run-help"),
			]
				.join("")
				.replace(">runner-run-options<", ">options<")
				.replace(">runner-run-help<", ">--help<"),
		);
	});

	// Kills 2 headings with one id where no section above tells them apart.
	test("number what no section tells apart", () => {
		expect(
			uniqueHeadings('<h2 id="a">1</h2><h2 id="a">2</h2><h2 id="a">3</h2>'),
		).toBe('<h2 id="a">1</h2><h2 id="a-2">2</h2><h2 id="a-3">3</h2>');
	});
});
