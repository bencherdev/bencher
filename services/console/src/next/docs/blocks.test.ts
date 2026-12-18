import {
	createSatteriMarkdownProcessor,
	satteriHeadingIdsPlugin,
} from "@astrojs/markdown-satteri";
import { markdownToHtml, mdxToJs } from "satteri";
import { describe, expect, test } from "vitest";
import {
	docsBlocks,
	headingAutolink,
	localeOfFile,
	releaseIds,
} from "../../../markdown.js";
import {
	BENCHER_THEME,
	SAMPLE_PROJECT,
	docsCode,
	titleOf,
} from "./build/code.mjs";
import { codeToHtml } from "shiki";

const blocks = () => docsBlocks({ sample: SAMPLE_PROJECT });

const html = async (markdown: string) =>
	(await markdownToHtml(markdown, { hastPlugins: [blocks] })).html;

describe("the callouts", () => {
	// Kills a 🐰 callout left as a quote with the emoji, one drawn as a landmark of its own, and
	// a warning drawn as a tip.
	test("a 🐰 quote is a tip with the logo, and one that opens in capitals is a warning", async () => {
		const tip = await html("> 🐰 Make sure you have `bencher`.");
		expect(tip).toContain(
			'<div role="note" class="dz-callout" data-form="tip">',
		);
		expect(tip).toContain('<img class="dz-bun" src="/favicon.svg" alt=""');
		expect(tip).toContain("<p>Make sure you have <code>bencher</code>.</p>");
		expect(tip).not.toContain("🐰");
		for (const warning of [
			"> 🐰 IMPORTANT: Once a Project is claimed.",
			"> 🐰 WICHTIG: Sobald ein Projekt.",
			"> 🐰 重要：如果 `CI` 环境变量",
			"> 🐰 중요: `CI` 환경 변수가",
		]) {
			expect(await html(warning)).toContain('data-form="warning"');
		}
		expect(await html("> 🐰 Note: Whenever you use it.")).toContain(
			'data-form="tip"',
		);
	});

	// Kills a 🐰 quote written as JSX left a quote with its emoji, as the
	// Windows tip and the disclosure of tips are.
	test("a 🐰 quote written as JSX is a callout too", async () => {
		const mdx = async (source: string) =>
			(
				await mdxToJs(source, {
					hastPlugins: [blocks],
					fileURL: new URL("file:///console/src/chunks/x/en/y.mdx"),
				})
			).code;
		const windows = await mdx(
			"<div>\n    <blockquote>\n        🐰 On Windows, if you get an error saying:\n        <code>image operating system</code>\n    </blockquote>\n</div>",
		);
		expect(windows).toContain('"dz-callout"');
		expect(windows).toContain('"tip"');
		expect(windows).not.toContain("blockquote");
		expect(windows).not.toContain("🐰");
		const tips = await mdx(
			"<blockquote>\n<details>\n  <summary>🐰 Tips for using the <code>--file</code> option</summary>\n  The option reads results from a file.\n</details>\n</blockquote>",
		);
		expect(tips).toContain('"dz-callout"');
		expect(tips).toContain('"details"');
		expect(tips).toContain('"summary"');
		expect(tips).not.toContain("🐰");
	});

	// Kills an MDX file that draws a label without importing its component, or
	// imports it twice and fails to compile.
	test("an MDX file imports the label component once", async () => {
		const { code } = await mdxToJs("## Install\n\n```sh\nls\n```", {
			hastPlugins: [headingAutolink, blocks],
			fileURL: new URL("file:///console/src/chunks/x/en/y.mdx"),
		});
		expect(code.match(/import __DocsLabel from/g)).toHaveLength(1);
	});

	// Kills a quote without the rabbit drawn as a callout.
	test("a quote without the rabbit stays a quote", async () => {
		expect(await html("> Just a quote.")).toContain("<blockquote>");
	});

	// Kills Congrats drawn as a tip, or without its 🎉.
	test("Congrats is its own closer, with the logo and its 🎉", async () => {
		const congrats = await html(
			"> 🐰 Congrats! You have learned all about Thresholds! 🎉",
		);
		expect(congrats).toContain('<p class="dz-congrats">');
		expect(congrats).toContain(
			"<span>Congrats! You have learned all about Thresholds! 🎉</span>",
		);
	});
});

describe("the changelog's headings", () => {
	// Kills a release whose date breaks the links to it that published posts hold.
	test("a release's id is its version, and any other heading's is its text", async () => {
		const { html: page } = await markdownToHtml(
			"## `v0.6.21` (2026-12-18)\n\n## `0.6.12` (2026-08-22)\n\n## Pending `v0.6.22`\n\n## Since `v0.6.0` (2026)\n",
			{ hastPlugins: [releaseIds, satteriHeadingIdsPlugin] },
		);
		expect([...page.matchAll(/<h2 id="([^"]*)"/g)].map(([, id]) => id)).toEqual(
			["v0621", "0612", "pending-v0622", "since-v060-2026"],
		);
	});
});

describe("Keep Going", () => {
	const keepGoing = async (mdx: string, path: string) =>
		(
			await mdxToJs(mdx, {
				hastPlugins: [blocks],
				fileURL: new URL(`file:///console/src/content${path}`),
			})
		).code;

	// Kills a next-page link left as a heading with its arrow, or a card that
	// loses its label, in English or in another locale.
	test("a heading that links on with ➡ is the Keep Going card", async () => {
		const en = await keepGoing(
			'<h2><a href="/docs/explanation/adapters/">Keep Going: Benchmark Harness Adapters ➡</a></h2>',
			"/docs-explanation/en/thresholds.mdx",
		);
		expect(en).toContain('"dz-kg-label"');
		expect(en).toContain('"Keep Going"');
		// 2 cards on one page have names of their own.
		expect(en).toContain('"Keep Going: Benchmark Harness Adapters"');
		expect(en).toContain('"Benchmark Harness Adapters"');
		expect(en).toContain('"/docs/explanation/adapters/"');
		expect(en).not.toContain("➡");
		const zh = await keepGoing(
			'<h2><a href="/zh/docs/how-to/claim/">继续：如何认领项目 ➡</a></h2>',
			"/docs-how-to/zh/github-actions.mdx",
		);
		expect(zh).toContain('"继续"');
		expect(zh).toContain('"如何认领项目"');
		const unlabeled = await keepGoing(
			'<h2><a href="/de/docs/how-to/github-actions/">Bencher zu GitHub Actions hinzufügen ➡</a></h2>',
			"/docs-how-to/de/track-benchmarks.mdx",
		);
		expect(unlabeled).toContain('"Weiter"');
		expect(unlabeled).toContain('"Bencher zu GitHub Actions hinzufügen"');
	});

	// Kills a plain linked heading taken for Keep Going.
	test("a linked heading without ➡ stays a heading", async () => {
		const code = await keepGoing(
			'<h2><a href="/docs/">Docs</a></h2>',
			"/docs-explanation/en/thresholds.mdx",
		);
		expect(code).not.toContain("dz-kg");
	});

	test("reads a page's locale from its directory", () => {
		expect(
			localeOfFile(new URL("file:///src/content/docs-how-to/ja/x.mdx")),
		).toBe("ja");
		expect(
			localeOfFile(
				new URL(
					"file:///src/chunks/docs-how-to/github-actions/base-branch-code.mdx",
				),
			),
		).toBe("en");
		expect(localeOfFile(undefined)).toBe("en");
	});
});

describe("tables and samples", () => {
	// Kills a table that runs past a phone's edge instead of scrolling on its own.
	test("a table is a field table in its own scroll", async () => {
		const table = await html(
			"| Test | Slug |\n| - | - |\n| t-test | `t_test` |",
		);
		expect(table).toContain(
			'<div class="ui-table-scroll dz-table" tabindex="0"><table class="ui-table">',
		);
	});

	// Kills inline code whose sample project a signed in reader would not see as theirs.
	test("the sample project in inline code is marked to be filled in", async () => {
		expect(await html(`(ex: \`--project ${SAMPLE_PROJECT}\`)`)).toContain(
			`<code>--project <span data-sample="project">${SAMPLE_PROJECT}</span></code>`,
		);
	});
});

describe("code blocks", () => {
	const shiki = (code: string, lang: string, meta?: string) =>
		codeToHtml(code, {
			lang,
			theme: BENCHER_THEME,
			transformers: [docsCode()],
			meta: meta ? { __raw: meta } : undefined,
		});

	// Kills a code color that is not a design system token, so a block that
	// cannot follow the theme.
	test("every color is a token", async () => {
		const code = await shiki(
			'# a comment\nbencher run --project x "bencher mock"',
			"sh",
		);
		const colors = [...code.matchAll(/(?<![-\w])color:([^;"]+)/g)].map(
			([, color]) => color,
		);
		expect(colors.length).toBeGreaterThan(0);
		for (const color of colors) {
			expect(color).toMatch(/^var\(--color-[\w-]+\)$/);
		}
		// The frame draws the background, once.
		expect(code).toContain("background-color:transparent");
	});

	// Kills a flag drawn as plain text, in a shell or in a workflow's YAML.
	test("flags are blue in shell and YAML", async () => {
		for (const [code, lang] of [
			["bencher run --threshold-measure latency", "sh"],
			["run: |\n  bencher run --threshold-measure latency", "yaml"],
		] as const) {
			expect(await shiki(code, lang)).toMatch(
				/<span style="color:var\(--color-text-blue\)">\s?--threshold-measure<\/span>/,
			);
		}
	});

	// Kills a sample project a signed in reader's page cannot find to fill in.
	test("the sample project is marked in a block", async () => {
		expect(
			await shiki(`bencher run --project ${SAMPLE_PROJECT} \\`, "sh"),
		).toContain(`data-sample="project"`);
	});

	// Kills a block's title or language lost before its frame is drawn.
	test("a block keeps its language and title for its frame", async () => {
		const code = await shiki(
			"on: push",
			"yaml",
			'title=".github/workflows/x.yml"',
		);
		expect(code).toContain('data-lang="yaml"');
		expect(code).toContain('data-title=".github/workflows/x.yml"');
		expect(titleOf("ins={4-5}")).toBeUndefined();
	});

	// Kills a fenced block left without its frame and copy control, or a
	// title the frame does not show.
	test("a fenced block is framed with its title and a copy control", async () => {
		const processor = await createSatteriMarkdownProcessor({
			syntaxHighlight: "shiki",
			shikiConfig: { theme: BENCHER_THEME, transformers: [docsCode()] },
			hastPlugins: [blocks],
		});
		const { code } = await processor.render(
			'```yaml title=".github/workflows/base_benchmarks.yml"\non: push\n```',
		);
		expect(code).toMatch(
			/^<div class="dz-code"><div class="dz-code-head"><span class="dz-code-title">\.github\/workflows\/base_benchmarks\.yml<\/span><button type="button" class="dz-copy" data-copy=""><span class="dz-copy-label" data-copied="Copied">Copy<\/span><\/button><\/div><pre /,
		);
	});
});
