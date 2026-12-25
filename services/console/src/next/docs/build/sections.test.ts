import { describe, expect, test } from "vitest";
import { pageOf } from "./search.mjs";
import { pageSections } from "./sections.mjs";

const PAGE = `<!doctype html><html lang="en"><body>
<nav class="dz-nav"><a href="/x/">Sidebar</a></nav>
<article class="dz-prose" data-search-body>
<h1>Thresholds &amp; Alerts with <code>bencher run</code></h1>
<p>Thresholds are how you <a href="/docs/explanation/benchmarking/">catch</a> regressions.</p>
<div class="dz-code"><div class="dz-code-head"><button class="dz-copy">Copy</button></div><pre data-lang="sh"><code><span>bencher run \\</span>
<span>--project <span data-sample="project">project-abc4567-wxyz123456789</span></span></code></pre></div>
<h2 id="multiple-thresholds">Multiple Thresholds<a class="anchor" href="#multiple-thresholds"><svg></svg></a></h2>
<ol><li>Set the <code>--threshold-measure</code> option.</li><li>Set <strong>it</strong>.</li></ol>
<div role="note" class="dz-callout" data-form="tip"><img src="/favicon.svg" alt=""><div><p>A tip.</p></div></div>
<div data-adapter-group><div data-adapter="" ><p>Shown</p></div><div data-adapter="rust" hidden><p>Hidden</p></div></div>
<section class="dz-op"><h3 id="get-thresholds">List thresholds</h3><div class="ui-table-scroll"><table class="ui-table"><thead><tr><th>Name</th><th>Type</th></tr></thead><tbody><tr><td><code>project</code></td><td>string</td></tr></tbody></table></div></section>
<nav class="dz-kg" aria-label="Keep Going"><a href="/next/">Keep Going</a></nav>
</article></body></html>`;

describe("pageSections", () => {
	const sections = pageSections(
		PAGE,
		"/docs/explanation/thresholds/",
		"explanation",
	);

	// Kills an index that leaves out the page's opening, splits at no heading,
	// or takes in the sidebar, a hidden harness, a copy label, or Keep Going.
	test("cuts a page into its opening and each heading's section", () => {
		expect(sections.map(({ u, h }) => [u, h])).toEqual([
			["/docs/explanation/thresholds/", undefined],
			[
				"/docs/explanation/thresholds/#multiple-thresholds",
				"Multiple Thresholds",
			],
			["/docs/explanation/thresholds/#get-thresholds", "List thresholds"],
		]);
		for (const section of sections) {
			expect(section.t).toBe("Thresholds & Alerts with bencher run");
			expect(section.s).toBe("explanation");
			expect(section.m).not.toMatch(/Sidebar|Hidden|Copy|Keep Going/);
		}
	});

	// Kills a harness's section that search cannot find by the command it runs.
	test("gives each section the command its page names", () => {
		const page = PAGE.replace(
			"data-search-body",
			'data-search-body data-search-command="cargo bench"',
		);
		expect(
			pageSections(page, "/docs/harnesses/rust/criterion/", "harnesses").map(
				({ c }) => c,
			),
		).toEqual(["cargo bench", "cargo bench", "cargo bench"]);
		expect(sections[0]).not.toHaveProperty("c");
	});

	// Kills a section's Markdown that loses its code's language, its links, its lists, or its tables.
	test("writes each section as Markdown", () => {
		expect(sections[0]?.m).toBe(
			[
				"Thresholds are how you [catch](/docs/explanation/benchmarking/) regressions.",
				"```sh\nbencher run \\\n--project project-abc4567-wxyz123456789\n```",
			].join("\n\n"),
		);
		expect(sections[1]?.m).toBe(
			[
				"## Multiple Thresholds",
				"1. Set the `--threshold-measure` option.\n2. Set **it**.",
				"> A tip.",
				"Shown",
			].join("\n\n"),
		);
		expect(sections[2]?.m).toBe(
			"### List thresholds\n\n| Name | Type |\n| --- | --- |\n| `project` | string |",
		);
	});

	// Kills a section that runs on past a heading of the body that ranks over it,
	// where the section that `read_docs` returns ends.
	test("starts a section at a level 1 heading of the body, and not at the title", () => {
		const sections = pageSections(
			'<article data-search-body><h1 id="title">Tuning</h1><p>Open.</p><h2 id="planner">Planner</h2><p>One.</p><h1 id="expert">Expert</h1><p>Two.</p></article>',
			"/learn/x/",
			"learn",
		);
		expect(sections.map(({ u, t, m }) => [u, t, m])).toEqual([
			["/learn/x/", "Tuning", "Open."],
			["/learn/x/#planner", "Tuning", "## Planner\n\nOne."],
			["/learn/x/#expert", "Tuning", "# Expert\n\nTwo."],
		]);
	});

	// Kills a page without a searchable body taken into the index.
	test("reads nothing from a page without a searchable body", () => {
		expect(
			pageSections("<html><body><h1>Home</h1></body></html>", "/", "docs"),
		).toEqual([]);
	});
});

describe("pageOf", () => {
	// Kills an index that takes in the docs home or the console, or puts a page in the wrong locale or section.
	test("places each built page by its path", () => {
		expect(pageOf("docs/concepts/thresholds/index.html")).toEqual({
			path: "/docs/concepts/thresholds/",
			lang: "en",
			section: "concepts",
		});
		expect(pageOf("ja/docs/api/projects/thresholds/index.html")).toEqual({
			path: "/ja/docs/api/projects/thresholds/",
			lang: "ja",
			section: "api",
		});
		expect(pageOf("ko/docs/harnesses/rust/criterion/index.html")).toEqual({
			path: "/ko/docs/harnesses/rust/criterion/",
			lang: "ko",
			section: "harnesses",
		});
		expect(
			pageOf("de/learn/benchmarking/rust/criterion/index.html")?.section,
		).toBe("learn");
		expect(pageOf("docs/index.html")).toBeUndefined();
		expect(pageOf("learn/index.html")).toBeUndefined();
		expect(pageOf("pricing/index.html")).toBeUndefined();
	});
});
