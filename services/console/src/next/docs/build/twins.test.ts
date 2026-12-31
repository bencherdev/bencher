import { readdir, readFile } from "node:fs/promises";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { siteOrigin } from "./agents.mjs";
import { FEEDBACK, STALE, agentBlock } from "./block.mjs";
import { COMPONENTS } from "./forms.mjs";
import { pageSections } from "./sections.mjs";
import {
	isRedirect,
	pageAnchors,
	pageTwin,
	redirectTwin,
	redirected,
	twinFiles,
	twinPath,
} from "./twins.mjs";

const PAGE = `<!doctype html><html lang="en"><head>
<title>Thresholds &amp; Alerts with bencher run | Bencher - Continuous Benchmarking</title>
<meta name="description" content="Catch &quot;regressions&quot; in CI">
<link rel="canonical" href="https://bencher.dev/docs/concepts/thresholds/">
<meta property="article:modified_time" content="2026-05-01T00:00:00Z">
</head><body>
<nav class="dz-nav dz-rail"><a href="/docs/concepts/benchmarking/">Benchmarking</a><a href="/docs/concepts/thresholds/" aria-current="page">Thresholds &amp; Alerts</a></nav>
<main><article class="dz-prose" data-search-body>
<div class="dz-title"><h1>Thresholds &amp; Alerts with <code>bencher run</code></h1><div class="dz-acts" data-search-skip><button>Copy as Markdown</button></div></div>
<p class="dz-byline"><a href="/author/everett-pompeii/"><img class="dz-avatar" src="/assets/everett.webp" alt="" width="28" height="28"><span class="dz-avatar" aria-hidden="true">EP</span>Everett Pompeii</a><time datetime="2026-04-30T00:00:00Z">April 30, 2026</time></p>
<p>A <a href="/docs/concepts/benchmarking/#branch">Branch</a>, a <a href="#t-test">Test</a>, a <a href="/docs/nope/">Page</a>, an <a href="https://bencher.dev/docs/explanation/adapters/#-rust-criterion">Adapter</a>, and <a href="/auth/signup">an account</a>.</p>
<p>Be the <del>change</del> problem, with <code>\`</code> and <code>a \`b\` c</code>, in <code><a href="/docs/reference/cli/run/">bencher run</a></code>.</p>
<p class="dz-chips"><span class="ui-token">Rust</span> <span class="ui-token" data-tone="blue">rust_criterion</span></p>
<div class="dz-code"><div class="dz-code-head"><span class="dz-code-title">.github/workflows/base.yml</span><button class="dz-copy"><span class="dz-copy-label">Copy</span></button></div><pre data-lang="yaml"><code><span class="line">on: push</span>
<span class="line">run: bencher run --project <span data-sample="project">project-abc4567-wxyz123456789</span></span></code></pre></div>
<div class="dz-code" data-tabs="os"><div class="dz-code-head"><div class="dz-tablist" role="tablist"><button role="tab" class="dz-tab" aria-controls="p0">Linux, Mac, &amp; Unix</button><button role="tab" class="dz-tab" aria-controls="p1">Windows</button></div><button class="dz-copy">Copy</button></div><div role="tabpanel" id="p0"><pre data-lang="sh"><code>bencher run \\</code></pre></div><div role="tabpanel" id="p1" hidden><pre data-lang="powershell"><code>bencher run \`</code></pre></div></div>
<h2 id="multiple-thresholds">Multiple Thresholds<a class="anchor" href="#multiple-thresholds"><svg></svg><span class="sr-only">Link to this section</span></a></h2>
<div role="note" class="dz-callout" data-form="tip"><img class="dz-bun" src="/favicon.svg" alt=""><div><p>Clone the <a href="/docs/concepts/branches/">Thresholds</a>.</p></div></div>
<div role="note" class="dz-callout" data-form="warning"><img class="dz-bun" src="/favicon.svg" alt=""><div><p>IMPORTANT: Not with <code class="dz-flagname">--static</code>.</p></div></div>
<details><summary><code>t_test</code> t-test</summary><p>A t-test.</p></details>
<div data-os-only="windows" hidden><blockquote>On Windows, run <code>wsl</code>.</blockquote></div>
<div class="dz-chosen" data-adapter-group><p class="dz-chosen-harness" data-adapter="rust_criterion" hidden><a href="/x/">Criterion</a><button>Clear</button></p></div>
<div class="dz-harnesses"><div class="dz-harness" role="group" aria-label="Rust"><span class="dz-harness-language">Rust</span><button class="ui-button" data-adapter-choice="rust_criterion">Criterion</button><button class="ui-button" data-adapter-choice="rust_divan">Divan</button></div></div>
<div data-adapter-group><div data-adapter=""><pre data-lang="sh"><code>bencher run --adapter json</code></pre></div><div data-adapter="rust_criterion" hidden><pre data-lang="sh"><code>bencher run --adapter rust_criterion</code></pre></div></div>
<ol><li><p>Run:</p><div class="dz-code"><div class="dz-code-head"></div><pre data-lang="sh"><code>bencher run \\
--adapter json</code></pre></div></li></ol>
<ul><li><p>Pick one:</p><ul><li>On push</li></ul><p>Then push.</p></li></ul>
<ul><li>Create a <code>Client ID</code> in <a href="https://example.com/">the console</a><ul><li><a href="#t-test">Name</a><ul><li>Any</li></ul></li></ul></li></ul>
<div class="dz-table ui-table-scroll"><table class="ui-table"><tr><th>A</th></tr><tr><td>one<br>two</td></tr></table></div>
<div class="dz-op-cols"><div class="dz-op-main"><p>Lists projects.</p></div><div class="dz-op-side"><p class="dz-op-path"><span class="ui-token">GET</span><code>/v0/projects</code></p><p>After.</p></div></div>
<p class="dz-op-path"><span class="ui-token">GET</span><code>/v0/tokens</code><span class="ui-token" data-tone="yellow">Deprecated</span></p>
<div class="dz-fields"><div class="dz-field"><div class="dz-field-head"><code>job</code> <span class="dz-field-type">object</span></div><p>The job.</p><p>One of: <code>a</code></p><details><summary>Properties of <code>job</code></summary><div class="dz-fields"><div class="dz-field"><div class="dz-field-head"><code>image</code> <span class="dz-field-req">required</span></div><p>The image.</p></div></div></details></div><div class="dz-field"><div class="dz-field-head"><code>results</code></div></div></div>
<div class="dz-fields"><div class="dz-field"><div class="dz-field-head"><code>head</code> <span class="dz-field-type">object</span></div><details><summary>Properties of <code>head</code></summary><div class="dz-fields"><div class="dz-field"><div class="dz-field-head"><code>uuid</code> <span class="dz-field-type">string</span></div></div><div class="dz-field"><div class="dz-field-head"><code>version</code> <span class="dz-field-type">object | null</span></div></div></div></details></div></div>
<div class="dz-fields"><div class="dz-field"><div class="dz-field-head"><code>models</code> <span class="dz-field-type">array | object</span></div><details><summary>Properties of <code>models</code></summary><div class="dz-form"><p class="dz-eyebrow">Form 1 of 2</p><p>By measure.</p><div class="dz-fields"><div class="dz-field"><div class="dz-field-head"><code>latency</code> <span class="dz-field-type">object</span></div></div></div></div><div class="dz-form"><p class="dz-eyebrow">Form 2 of 2</p><div class="dz-fields"><div class="dz-field"><div class="dz-field-head"><code>metric</code> <span class="dz-field-type">string</span></div></div></div></div></details></div></div>
<div class="dz-fields"><div class="dz-field"><h3 class="dz-field-head dz-flag" id="--key"><code>--key &lt;KEY&gt;</code> <span class="dz-field-type">repeatable</span></h3><p>The key.</p><dl class="dz-facts"><dt>Environment variable</dt><dd><code>BENCHER_API_KEY</code></dd><dt>Default</dt><dd><code>none</code></dd></dl></div></div>
<div class="dz-fields"><div class="dz-field"><div class="dz-field-head"><a href="/docs/reference/cli/run/"><code>bencher run</code></a></div><p>Run benchmarks</p></div></div>
<div class="dz-hindex"><a class="dz-hcard" href="/docs/harnesses/rust/criterion/"><b>Criterion</b> <code>rust_criterion</code> <span class="dz-hfirst">First Threshold: <code>latency</code> <code>typical</code></span></a> <a class="dz-hcard" href="/docs/harnesses/rust/iai/"><b>Iai</b> <code>rust_iai</code> <span class="dz-hfirst">First Threshold: <code>instructions</code> <code>value</code></span></a></div>
<input type="search" class="ui-input dz-filter" placeholder="Filter by code or cause">
<div id="dz-errors"><section class="dz-errors"><h2 id="not-found">Not Found</h2><ul class="dz-fields"><li class="dz-error"><a href="/docs/reference/errors/gone/"><code>gone</code></a> <span class="dz-field-type">404 Not Found · API</span> <span>It is <code>gone</code>.</span></li></ul></section><p data-filter-none hidden>No error matches.</p></div>
<figure class="mermaid-diagram" data-diagram="bare-metal"><svg role="img" aria-label="The flow"><text>Runner</text></svg></figure>
<p><img src="/docs/img/plot.png" alt="A plot"></p>
<iframe class="dz-plot" src="https://www.youtube.com/embed/abc" title="A talk"></iframe>
<section class="dz-cta"><p class="dz-cta-title">Start now</p><p class="dz-cta-actions"><a class="ui-button" href="/auth/signup">Start for free</a><a class="ui-button" href="/docs/harnesses/rust/criterion/">Criterion docs</a></p></section>
<p class="dz-congrats"><img class="dz-bun" src="/favicon.svg" alt=""><span>Congrats! You learned it! 🎉</span></p>
<nav class="dz-kg" aria-label="Keep Going"><a class="dz-kg-next" href="/docs/concepts/adapters/"><span class="dz-kg-label">Keep Going</span><span class="dz-kg-title">Adapters</span><svg></svg></a></nav>
<astro-island><template data-astro-template><h4>Signed up</h4></template></astro-island>
<div class="dz-map" data-search-skip><section class="dz-mapcard"><h2><a href="/docs/api/">API</a></h2><a class="dz-mappage" href="/docs/api/projects/">Projects</a></section></div>
</article><footer class="dz-end"><span class="dz-date">Last modified</span></footer></main>
</body></html>`;

const SITE = "https://bencher.dev";

/** The pages that have a twin: each one the fixture links but `/docs/nope/`. */
const PAGES = new Set([
	"/docs/api/",
	"/docs/api/projects/",
	"/docs/concepts/adapters/",
	"/docs/concepts/benchmarking/",
	"/docs/concepts/branches/",
	"/docs/harnesses/rust/criterion/",
	"/docs/harnesses/rust/iai/",
	"/docs/reference/cli/run/",
	"/docs/reference/errors/gone/",
]);

const twin = pageTwin(PAGE, {
	path: "/docs/concepts/thresholds/",
	site: SITE,
	origin: SITE,
	pages: PAGES,
	diagram: (name) => `sequenceDiagram\n  ${name}->>API: run`,
});

describe("pageTwin", () => {
	// Kills a twin whose frontmatter loses a field, takes the title from the
	// heading rather than the page's own, or breaks YAML on a quote.
	test("starts with the page's frontmatter", () => {
		expect(twin.markdown.split("---\n")[1]).toBe(
			[
				'title: "Thresholds & Alerts"',
				'description: "Catch \\"regressions\\" in CI"',
				'url: "https://bencher.dev/docs/concepts/thresholds/"',
				'locale: "en"',
				'modified: "2026-05-01T00:00:00Z"',
				"",
			].join("\n"),
		);
		expect(twin.meta).toEqual({
			title: "Thresholds & Alerts",
			description: 'Catch "regressions" in CI',
			url: "https://bencher.dev/docs/concepts/thresholds/",
			locale: "en",
			modified: "2026-05-01T00:00:00Z",
		});
	});

	// Kills a twin that carries the nav, the page actions, the copy labels,
	// the page end, or a heading's link glyph.
	test("leaves out the chrome", () => {
		expect(twin.markdown).not.toMatch(
			/Benchmarking\]|Copy as Markdown|\bCopy\b|Last modified|Link to this section|Start for free|Start now|Signed up/,
		);
		expect(twin.markdown).toContain(
			"\n## Multiple Thresholds {#multiple-thresholds}\n",
		);
		expect(twin.markdown).toContain(
			"\n# Thresholds & Alerts with `bencher run`\n",
		);
	});

	// Kills a twin that loses a code block, its language, its file name, a
	// tab's label, a hidden tab, or the sample slug's placeholder.
	test("keeps every code block with its language", () => {
		expect(twin.markdown).toContain(
			'```yaml title=".github/workflows/base.yml"\non: push\nrun: bencher run --project project-abc4567-wxyz123456789\n```',
		);
		expect(twin.markdown).toContain(
			"**Linux, Mac, & Unix**\n\n```sh\nbencher run \\\n```\n\n**Windows**\n\n```powershell\nbencher run `\n```",
		);
		// Each harness's own command, under its name, after the default.
		expect(twin.markdown).toContain(
			"```sh\nbencher run --adapter json\n```\n\n**Criterion**\n\n```sh\nbencher run --adapter rust_criterion\n```",
		);
	});

	// Kills a component drawn for a person with no Markdown of its own.
	test("turns each component into Markdown", () => {
		expect(twin.markdown).toContain(
			"> 🐰 Clone the [Thresholds](https://bencher.dev/docs/concepts/branches.md).",
		);
		expect(twin.markdown).toContain("> 🐰 IMPORTANT: Not with `--static`.");
		expect(twin.markdown).toContain(
			"<details>\n<summary><code>t_test</code> t-test</summary>\n\nA t-test.\n\n</details>",
		);
		expect(twin.markdown).toContain("> On Windows, run `wsl`.");
		// Every line of a block in a list item sits under the item's marker.
		expect(twin.markdown).toContain(
			"1. Run:\n   ```sh\n   bencher run \\\n   --adapter json\n   ```",
		);
		// An item's code and links stay on its line, above the list inside it.
		expect(twin.markdown).toContain(
			"- Create a `Client ID` in [the console](https://example.com/)\n  - [Name](#t-test)\n    - Any\n",
		);
		// A paragraph after a nested list is the outer item's.
		expect(twin.markdown).toContain(
			"- Pick one:\n  - On push\n\n  Then push.\n",
		);
		expect(twin.markdown).toContain("| one<br>two |");
		// An operation's method and path lead it.
		expect(twin.markdown).toContain(
			"\n`GET /v0/projects`\n\nLists projects.\n\nAfter.\n",
		);
		expect(twin.markdown).toContain("\n`GET /v0/tokens` (Deprecated)\n");
		expect(twin.markdown).toContain(
			"- Rust: Criterion (`--adapter rust_criterion`), Divan (`--adapter rust_divan`)",
		);
		expect(twin.markdown).toContain(
			"```mermaid\nsequenceDiagram\n  bare-metal->>API: run\n```",
		);
		expect(twin.markdown).toContain(
			"![A plot](https://bencher.dev/docs/img/plot.png)",
		);
		expect(twin.markdown).toContain(
			"\n[Everett Pompeii](https://bencher.dev/author/everett-pompeii/), April 30, 2026\n",
		);
		expect(twin.markdown).toContain("\n`Rust`, `rust_criterion`\n");
		expect(twin.markdown).toContain(
			"\nBe the ~~change~~ problem, with `` ` `` and ``a `b` c``, in [`bencher run`](https://bencher.dev/docs/reference/cli/run.md).\n",
		);
		expect(twin.markdown).toContain(
			"\n[Criterion docs](https://bencher.dev/docs/harnesses/rust/criterion.md)\n",
		);
		expect(twin.markdown).toContain(
			"[A talk](https://www.youtube.com/embed/abc)",
		);
		expect(twin.markdown).toContain("> 🐰 Congrats! You learned it! 🎉");
		expect(twin.markdown).toContain(
			"## [API](https://bencher.dev/docs/api.md)\n\n- [Projects](https://bencher.dev/docs/api/projects.md)",
		);
		expect(twin.markdown).toContain(
			"\n## [Keep Going: Adapters ➡](https://bencher.dev/docs/concepts/adapters.md)\n",
		);
	});

	// Kills a field that reads as its parent's sibling, a flag that loses its
	// environment variable or default, and a command or a harness that loses
	// its name or the link to its page.
	test("keeps each field and flag with what it holds", () => {
		expect(twin.markdown).toContain(
			[
				"- `job` (object): The job.",
				"",
				"  One of: `a`",
				"",
				"  <details>",
				"  <summary>Properties of <code>job</code></summary>",
				"",
				"  - `image` (required): The image.",
				"",
				"  </details>",
				"- `results`",
			].join("\n"),
		);
		// A response's fields have no descriptions, so nothing in them is a block.
		expect(twin.markdown).toContain(
			[
				"- `head` (object)",
				"",
				"  <details>",
				"  <summary>Properties of <code>head</code></summary>",
				"",
				"  - `uuid` (string)",
				"  - `version` (object | null)",
				"",
				"  </details>",
			].join("\n"),
		);
		// An object that takes several forms keeps each one's fields apart.
		expect(twin.markdown).toContain(
			[
				"- `models` (array | object)",
				"",
				"  <details>",
				"  <summary>Properties of <code>models</code></summary>",
				"",
				"  **Form 1 of 2**",
				"",
				"  By measure.",
				"",
				"  - `latency` (object)",
				"",
				"  **Form 2 of 2**",
				"",
				"  - `metric` (string)",
				"",
				"  </details>",
			].join("\n"),
		);
		expect(twin.markdown).toContain(
			"- `--key <KEY>` {#--key} (repeatable): The key.\n  - Environment variable: `BENCHER_API_KEY`\n  - Default: `none`\n",
		);
		expect(twin.markdown).toContain(
			"- [`bencher run`](https://bencher.dev/docs/reference/cli/run.md): Run benchmarks",
		);
		expect(twin.markdown).toContain(
			"- [Criterion](https://bencher.dev/docs/harnesses/rust/criterion.md) (`rust_criterion`). First Threshold: `latency` `typical`\n- [Iai](https://bencher.dev/docs/harnesses/rust/iai.md) (`rust_iai`). First Threshold: `instructions` `value`",
		);
	});

	// Kills an anchor that a twin marks and its list lacks, or the other way around.
	test("lists the anchors that it marks", () => {
		expect([...pageAnchors(PAGE)]).toEqual([
			"multiple-thresholds",
			"--key",
			"not-found",
		]);
	});

	// Kills a section that an agent cannot ask for by its anchor, and a mark in
	// the text that search indexes.
	test("marks each section with its anchor, and nothing else", () => {
		expect(
			[...twin.markdown.matchAll(/\{#([^}]+)\}/g)].map(([, id]) => id),
		).toEqual(["multiple-thresholds", "--key", "not-found"]);
		// A section keeps an older anchor, on an empty element above its heading,
		// and one in a list item is marked as any other.
		const kept = pageTwin(
			'<main><p>Before.</p><span id="old"></span>\n<h2 id="new">New</h2><span id="inline"></span><p>After.</p><h2 id="next">Next</h2><ul><li><h3 id="held">Held</h3><p>In an item.</p></li></ul></main>',
			{
				path: "/docs/x/",
				site: SITE,
				origin: "",
				pages: PAGES,
				diagram: () => "",
			},
		).markdown;
		expect(kept).toContain("\n## New {#new} {#old}\n");
		expect(kept).toContain("\n## Next {#next}\n");
		expect(kept).toContain("\n- ### Held {#held}\n");
		const sections = pageSections(PAGE, "/docs/x/", "concepts");
		expect(sections.map(({ u }) => u)).toContain("/docs/x/#--key");
		expect(JSON.stringify(sections)).not.toContain("{#");
	});

	// Kills an errors index that loses its kinds, a code's link, its status,
	// or its cause, and one that carries the filter's own words.
	test("keeps each error under its kind", () => {
		expect(twin.markdown).toContain(
			"## Not Found {#not-found}\n\n- [`gone`](https://bencher.dev/docs/reference/errors/gone.md) (404 Not Found · API): It is `gone`.\n",
		);
		expect(twin.markdown).not.toMatch(/Filter by|No error matches/);
	});

	// Kills links that send an agent to HTML, to a twin the build does not
	// write, or to an old path, drop an anchor, or lose the site.
	test("links each page to its twin", () => {
		expect(twin.markdown).toContain(
			"A [Branch](https://bencher.dev/docs/concepts/benchmarking.md#branch), a [Test](#t-test), a [Page](https://bencher.dev/docs/nope/), an [Adapter](https://bencher.dev/docs/concepts/adapters.md), and [an account](https://bencher.dev/auth/signup).",
		);
		const local = pageTwin(PAGE, {
			path: "/docs/concepts/thresholds/",
			site: SITE,
			origin: "",
			pages: PAGES,
			diagram: () => "",
		});
		expect(local.markdown).toContain(
			"[Branch](/docs/concepts/benchmarking.md#branch)",
		);
		// A self-hosted server's page links the posts and the pricing on Bencher Cloud.
		const cloud = pageTwin(
			'<main><p><a href="https://bencher.dev/learn/talks/#a">Talks</a>, <a href="https://bencher.dev/pricing/">Pricing</a></p></main>',
			{
				path: "/docs/x/",
				site: SITE,
				origin: "",
				pages: PAGES,
				diagram: () => "",
			},
		);
		expect(cloud.markdown).toContain(
			"[Talks](https://bencher.dev/learn/talks.md#a), [Pricing](https://bencher.dev/pricing/)",
		);
	});

	// Kills a link to an old path that loses its section, one sent to the move's
	// section in place of its own, and one to a section that the new page lacks.
	test("keeps the section of a link to an old path where the new page has it", () => {
		const { markdown } = pageTwin(
			'<main><p><a href="/docs/explanation/thresholds/#t-test">Own</a>, <a href="/docs/explanation/thresholds/#gone">Gone</a>, <a href="/docs/harnesses/go/">Moved</a>, <a href="/docs/harnesses/go/#rust">Both</a>, <a href="/docs/concepts/thresholds/#gone">New</a></p></main>',
			{
				path: "/docs/x/",
				site: SITE,
				origin: "",
				pages: new Set(["/docs/concepts/thresholds/", "/docs/harnesses/"]),
				diagram: () => "",
				marked: (path, anchor) =>
					(path === "/docs/harnesses/" ? ["go", "rust"] : ["t-test"]).includes(
						anchor,
					),
			},
		);
		expect(markdown).toContain(
			"[Own](/docs/concepts/thresholds.md#t-test), [Gone](/docs/concepts/thresholds.md), [Moved](/docs/harnesses.md#go), [Both](/docs/harnesses.md#rust), [New](/docs/concepts/thresholds.md#gone)",
		);
	});

	// Kills a build that writes a twin for a component it has never seen, or
	// one whose harness or field changed its markup and lost its name.
	test.each([
		['<div class="dz-new-thing"><p>New</p></div>', /dz-new-thing/],
		[
			'<div class="dz-fields"><div class="dz-field"><p>Lost</p></div></div>',
			/dz-field/,
		],
		[
			'<div class="dz-hindex"><a class="dz-hcard" href="/x/">Lost</a></div>',
			/dz-hcard/,
		],
		[
			'<div class="dz-hindex"><a class="dz-hcard" href="/x/"><b>Lost</b> <code>x</code></a></div>',
			/dz-hcard/,
		],
		['<div class="dz-fields"><p>Lost</p></div>', /dz-fields/],
		['<div class="dz-form"><p>Lost</p></div>', /dz-form/],
		[
			'<ul class="dz-fields"><li class="dz-error"><code>lost</code></li></ul>',
			/dz-error/,
		],
		[
			'<div class="dz-harnesses"><div class="dz-harness"><span>Lost</span></div></div>',
			/dz-harness/,
		],
	])("refuses a docs component with no Markdown form: %s", (markup, fault) => {
		expect(() =>
			pageTwin(PAGE.replace("<p>A <a", `${markup}<p>A <a`), {
				path: "/docs/x/",
				site: SITE,
				origin: "",
				pages: PAGES,
				diagram: () => "",
			}),
		).toThrow(fault);
	});

	// Kills the twin of a folded group's own page, such as the CLI's, titled
	// "Overview" as its link in the sidebar is.
	test("takes the title of a folded group's own page from its heading", () => {
		const rail = (current: string) =>
			`<nav class="dz-rail"><details class="dz-fold" open><summary>CLI</summary><a href="/docs/reference/cli/"${current === "cli" ? ' aria-current="page"' : ""}>Overview</a><a href="/docs/reference/cli/run/"${current === "run" ? ' aria-current="page"' : ""}>bencher run</a></details></nav><main><article data-search-body><h1><code>bencher</code> Reference</h1></article></main>`;
		const title = (current: string) =>
			pageTwin(rail(current), {
				path: "/docs/reference/cli/",
				site: SITE,
				origin: "",
				pages: PAGES,
				diagram: () => "",
			}).meta.title;
		expect(title("cli")).toBe("bencher Reference");
		expect(title("run")).toBe("bencher run");
	});

	// Kills a translation with no date of its own left with none.
	test("takes the English page's date where the page names none", () => {
		const translated = PAGE.replace(
			'<meta property="article:modified_time" content="2026-05-01T00:00:00Z">',
			"",
		).replace(/<time.*?<\/time>/, "");
		expect(
			pageTwin(translated, {
				path: "/de/docs/concepts/thresholds/",
				site: SITE,
				origin: SITE,
				pages: PAGES,
				diagram: () => "",
				modified: "2026-04-01T00:00:00Z",
			}).meta.modified,
		).toBe("2026-04-01T00:00:00Z");
		expect(twin.meta.modified).toBe("2026-05-01T00:00:00Z");
		// A generated page has no date, so its twin has no key for one.
		const generated = pageTwin(translated, {
			path: "/docs/reference/cli/",
			site: SITE,
			origin: SITE,
			pages: PAGES,
			diagram: () => "",
		});
		expect(generated.markdown.split("---\n")[1]).not.toContain("modified");
	});

	// Kills a page with no body, such as a redirect, getting a twin.
	test("reads no twin from a redirect", () => {
		const redirect =
			'<!DOCTYPE html><meta http-equiv="refresh" content="0;url=/docs">';
		expect(isRedirect(redirect)).toBe(true);
		expect(isRedirect(PAGE)).toBe(false);
	});
});

describe("redirectTwin", () => {
	const redirect =
		'<!DOCTYPE html><meta http-equiv="refresh" content="0;url=/docs">';

	// Kills a page that only sends the reader on, whose twin a request for
	// Markdown reaches, leaving an agent with nothing.
	test("points to the twin of the page it sends the reader to", () => {
		expect(
			redirectTwin(redirect, {
				site: "https://bencher.dev",
				origin: "https://bencher.dev",
				titles: new Map([["/docs/", "Bencher Docs"]]),
			}),
		).toBe("This page moved to [Bencher Docs](https://bencher.dev/docs.md).\n");
		expect(
			redirectTwin(redirect.replace("/docs", "/pricing"), {
				site: "https://bencher.dev",
				origin: "",
				titles: new Map(),
			}),
		).toBe("This page moved to [/pricing](/pricing).\n");
		// A self-hosted server's learn post is on Bencher Cloud, not on itself.
		expect(
			redirectTwin(
				redirect.replace("/docs", "https://bencher.dev/de/learn/talks/"),
				{ site: "https://bencher.dev", origin: "", titles: new Map() },
			),
		).toBe(
			"This page is at [https://bencher.dev/de/learn/talks/](https://bencher.dev/de/learn/talks.md).\n",
		);
		expect(
			redirectTwin("<html></html>", {
				site: "https://bencher.dev",
				origin: "",
				titles: new Map(),
			}),
		).toBeUndefined();
	});
});

describe("redirected", () => {
	// Kills a build whose redirects hide a twin on Bencher Cloud, as
	// `/docs/[lang]` hid the docs home's.
	test("finds each file that a redirect's pattern takes", () => {
		const files = [
			"/docs/index.md",
			"/docs/tutorial.md",
			"/docs/tutorial/quickstart.md",
			"/learn/llms.txt",
		];
		expect(redirected(files, ["/docs/[lang]", "/learn/[lang]"])).toEqual([
			"/docs/index.md",
			"/docs/tutorial.md",
			"/learn/llms.txt",
		]);
		expect(
			redirected(files, [
				"/docs/de",
				"/docs/[lang]/tutorial/[slug]",
				"/docs/tutorialxmd",
			]),
		).toEqual([]);
	});
});

describe("twinPath", () => {
	// Kills a twin written anywhere but beside its page, in both forms.
	test("puts both forms beside the page", () => {
		expect(twinPath("/docs/concepts/thresholds/")).toBe(
			"/docs/concepts/thresholds.md",
		);
		expect(twinFiles("/de/docs/concepts/thresholds/")).toEqual([
			"de/docs/concepts/thresholds.md",
			"de/docs/concepts/thresholds/index.md",
		]);
		expect(twinPath("/docs/")).toBe("/docs.md");
	});
});

const CONSOLE = fileURLToPath(new URL("../../../../", import.meta.url));

/** Each component module that a page's MDX imports, by its path under `src/`. */
const importedComponents = async () => {
	const found = new Set<string>();
	const src = join(CONSOLE, "src");
	const read = async (dir: string) => {
		const entries = await readdir(join(src, dir), {
			recursive: true,
			withFileTypes: true,
		});
		await Promise.all(
			entries
				.filter((entry) => entry.isFile() && entry.name.endsWith(".mdx"))
				.map(async ({ parentPath, name }) => {
					const source = await readFile(join(parentPath, name), "utf8");
					for (const [, from] of source.matchAll(
						/^import\s+[\w{}\s,]+\s+from\s+"([^"]+\.(?:astro|tsx))";?$/gm,
					)) {
						found.add(relative(src, join(parentPath, from ?? "")));
					}
				}),
		);
	};
	await Promise.all([read("content"), read("chunks")]);
	return [...found].sort();
};

describe("COMPONENTS", () => {
	// Kills a page that uses a component nobody gave a Markdown form: a new
	// component lands with its form, or this fails.
	test("lists every component a page uses, and no other", async () => {
		expect(await importedComponents()).toEqual([...COMPONENTS].sort());
	});
});

describe("siteOrigin", () => {
	// Kills a dev deploy whose twins send agents to production, and a
	// self-hosted server whose twins name an address it cannot know.
	test("starts links at the deploy's own site, or nowhere when self-hosted", () => {
		expect(siteOrigin(SITE, true, undefined)).toBe(SITE);
		expect(siteOrigin(SITE, true, "")).toBe(SITE);
		expect(siteOrigin(SITE, true, "dev")).toBe("https://dev.bencher.dev");
		expect(siteOrigin(SITE, false, "dev")).toBe("");
	});
});

describe("agentBlock", () => {
	const block = agentBlock({
		path: "/docs/concepts/thresholds/",
		origin: SITE,
	});

	// Kills a block that sends an agent to crawl, to another section's
	// index, or to another locale's search, or that drops what changed
	// since training.
	test("points an agent at its section's index and search, then what changed", () => {
		expect(block.split("\n")).toEqual([
			"> **For agents.** This is the Markdown twin of a Bencher docs page.",
			">",
			"> - Search with 2 to 4 keywords, do not crawl: `https://bencher.dev/.well-known/search?q=<QUERY>`",
			"> - Every page in this section: `https://bencher.dev/docs/concepts/llms.txt`",
			"> - Read a page as Markdown: replace the `/` at the end of its path with `.md`, or send `Accept: text/markdown`.",
			">",
			"> **What changed since your training:**",
			">",
			...STALE.trim()
				.split("\n")
				.map((line) => `> ${line}`),
			">",
			"> **When a page was wrong, outdated, or missing something you needed:**",
			">",
			...FEEDBACK.trim()
				.split("\n")
				.map((line) => `> ${line}`.trimEnd()),
		]);
		expect(STALE).toContain("`BENCHER_API_KEY` replaces `BENCHER_API_TOKEN`.");
		// The 2 traps that a run falls into with no error: a threshold that checks
		// nothing, and a detached run that posts nothing.
		expect(STALE).toContain(
			"skips a threshold with no `--threshold-metric`, so nothing alerts.",
		);
		expect(STALE).toContain("(`--detach`) also needs `--github-actions`");
		expect(STALE).toContain("`bencher init`");
		expect(STALE).toContain("`bencher auth login`");
		expect(STALE).toContain("`id-token: write`");
	});

	// Kills a block that lets an agent send a report on its own, put what is the
	// user's or a self-hosted server's address in a public one, or make a link
	// that GitHub refuses for its length.
	test("leaves the report to the user", () => {
		expect(FEEDBACK).toContain("Never submit it yourself");
		expect(FEEDBACK).toContain("the user's code, names, and secrets");
		expect(FEEDBACK).toContain("Note the `url` at the top of the page");
		expect(FEEDBACK).toContain("under 4,000 characters");
		expect(FEEDBACK).toContain("Routine debugging is not a report.");
	});

	// Kills a learn post sent to a docs section, a locale's search that
	// answers in English, and a self-hosted server that offers negotiation
	// or names an address it cannot know.
	test("follows the page's area, locale, and server", () => {
		const learn = agentBlock({
			path: "/de/learn/benchmarking/rust/criterion/",
			origin: "",
		});
		expect(learn).toContain(
			"> **For agents.** This is the Markdown twin of a Bencher learn post.",
		);
		expect(learn).toContain("`/.well-known/search?q=<QUERY>&lang=de`");
		expect(learn).toContain("Every post: `/learn/llms.txt`");
		expect(learn).toContain(
			"> - Read a page as Markdown: replace the `/` at the end of its path with `.md`.\n",
		);
		expect(agentBlock({ path: "/docs/", origin: SITE })).toContain(
			"Every section: `https://bencher.dev/llms.txt`",
		);
	});

	// Kills a twin that leaves the block out, or puts it anywhere but
	// between the frontmatter and the page.
	test("sits between a twin's frontmatter and its page", () => {
		const { markdown } = pageTwin(PAGE, {
			path: "/docs/concepts/thresholds/",
			site: SITE,
			origin: SITE,
			pages: PAGES,
			diagram: () => "",
			block,
		});
		expect(markdown).toContain(`---\n\n${block}\n\n# Thresholds`);
	});
});
