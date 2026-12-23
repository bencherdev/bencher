import { describe, expect, test } from "vitest";
import { STALE } from "./block.mjs";
import {
	groupPages,
	indexEntry,
	languagesLine,
	llmsFull,
	llmsIndex,
	railOf,
	sectionIndex,
} from "./llms.mjs";

const SITE = "https://bencher.dev";

const REFERENCE_PAGE = `<html><body><nav class="tabs" aria-label="Docs"><a class="tab" href="/docs/api/">API</a></nav>
<nav class="dz-nav dz-rail" aria-label="Reference">
<details class="dz-fold" open><summary>CLI</summary><a href="/docs/reference/cli/">Overview</a><a href="/docs/reference/cli/run/" aria-current="page">bencher run</a><a href="/docs/reference/cli/threshold/">bencher threshold</a></details>
<details class="dz-fold"><summary>Errors</summary><a href="/docs/reference/errors/">Overview</a><a href="/docs/reference/errors/bad/">bad</a></details>
<a href="/docs/reference/changelog/">Changelog</a>
</nav></body></html>`;

// A group with no page of its own folds its pages alone; an API group folds
// its operations, which are all on its one page.
const FOLDS = `<nav class="dz-rail" aria-label="API"><details class="dz-fold"><summary>Swift</summary><a href="/docs/harnesses/swift/benchmark/">Benchmark</a></details>
<details class="dz-fold"><summary>Projects</summary><a href="/docs/api/projects/">Overview</a><a href="/docs/api/projects/#list"><span class="ui-token dz-method">GET</span>List</a></details>
<a href="/docs/api/registry/">Registry</a></nav>`;

const META = (title: string, description: string) => ({
	title,
	description,
	url: "",
	locale: "en",
	modified: "",
});

describe("railOf", () => {
	// Kills a section named by its path on a server whose tab row lacks it, a
	// folded group that loses its label, its order, or a page, and an API
	// group listed once for each operation.
	test("reads a section's name, its folded groups, and its other pages", () => {
		expect(railOf(REFERENCE_PAGE)).toEqual({
			name: "Reference",
			groups: [
				{
					label: "CLI",
					paths: [
						"/docs/reference/cli/",
						"/docs/reference/cli/run/",
						"/docs/reference/cli/threshold/",
					],
				},
				{
					label: "Errors",
					paths: ["/docs/reference/errors/", "/docs/reference/errors/bad/"],
				},
				{ paths: ["/docs/reference/changelog/"] },
			],
			lists: [],
		});
		const folds = railOf(FOLDS);
		expect(folds?.groups).toEqual([
			{ label: "Swift", paths: ["/docs/harnesses/swift/benchmark/"] },
			{ paths: ["/docs/api/projects/", "/docs/api/registry/"] },
		]);
		// The page whose own headings its group holds lists what is under it.
		expect(folds?.lists).toEqual(["/docs/api/projects/"]);
		expect(railOf("<html><body><p>No rail</p></body></html>")).toBeUndefined();
	});

	// Kills a sidebar whose markup changes and drops its pages from the index in silence.
	test("refuses a sidebar it cannot read", () => {
		expect(() =>
			railOf(
				'<nav class="dz-rail"><ul><li><a href="/docs/x/">X</a></li></ul></nav>',
			),
		).toThrow(/<ul>/);
	});
});

describe("groupPages", () => {
	// Kills a subcommand listed apart from its command, a page the sidebar
	// lacks dropped from the index, and a sidebar link to no page listed.
	test("puts each page the sidebar leaves out under the page above it", () => {
		expect(
			groupPages(railOf(REFERENCE_PAGE)?.groups ?? [], [
				"/docs/reference/",
				"/docs/reference/changelog/",
				"/docs/reference/cli/",
				"/docs/reference/cli/run/",
				"/docs/reference/cli/threshold/",
				"/docs/reference/cli/threshold/create/",
				"/docs/reference/errors/",
			]),
		).toEqual([
			{
				label: "CLI",
				paths: [
					"/docs/reference/cli/",
					"/docs/reference/cli/run/",
					"/docs/reference/cli/threshold/",
					"/docs/reference/cli/threshold/create/",
				],
			},
			{ label: "Errors", paths: ["/docs/reference/errors/"] },
			{ label: undefined, paths: ["/docs/reference/changelog/"] },
			{ paths: ["/docs/reference/"] },
		]);
	});
});

describe("indexEntry", () => {
	// Kills an entry that links the page's HTML, or each language's twin, which
	// made the Reference index too long to open, and one that hides how many
	// pages a list stands for.
	test("links the English twin alone", () => {
		expect(
			indexEntry({
				path: "/docs/concepts/thresholds/",
				meta: META("Thresholds & Alerts", "Catch regressions"),
				origin: SITE,
			}),
		).toBe(
			"- [Thresholds & Alerts](https://bencher.dev/docs/concepts/thresholds.md): Catch regressions",
		);
		expect(
			indexEntry({
				path: "/docs/reference/errors/",
				meta: META("Errors", ""),
				origin: "",
				links: 230,
			}),
		).toBe(
			"- [Errors](/docs/reference/errors.md) (230 more pages, each at `/docs/reference/errors/<name>.md`)",
		);
	});
});

describe("languagesLine", () => {
	// Kills an index that tells an agent of no other language, or of a path that
	// leads nowhere.
	test("says where each page is in the other languages", () => {
		expect(languagesLine(["de", "ja"])).toBe(
			"Every page is also in 2 more languages, at `/<language>/<same path>`, such as `/de/docs.md`: `de`, `ja`.",
		);
	});
});

describe("sectionIndex", () => {
	// Kills a section's index that drops its title, a group, or an entry, or
	// that lists its pages under no heading, where a parser finds no list.
	test("lists a section's pages under its groups", () => {
		expect(
			sectionIndex({
				title: "Reference",
				languages: ["de"],
				groups: [
					{ label: "CLI", entries: ["- [run](/run.md)"] },
					{ label: "Empty", entries: [] },
					{ entries: ["- [Changelog](/changelog.md)"] },
					{ entries: ["- [Reference](/reference.md)"] },
				],
			}),
		).toBe(
			`# Reference\n\n${languagesLine(["de"])}\n\n## CLI\n\n- [run](/run.md)\n\n## Other\n\n- [Changelog](/changelog.md)\n- [Reference](/reference.md)\n`,
		);
		expect(
			sectionIndex({
				title: "Get started",
				languages: ["de"],
				groups: [{ entries: ["- [A](/a.md)", "- [B](/b.md)"] }],
			}),
		).toBe(
			`# Get started\n\n${languagesLine(["de"])}\n\n## Pages\n\n- [A](/a.md)\n- [B](/b.md)\n`,
		);
	});
});

describe("llmsIndex", () => {
	const index = llmsIndex({
		origin: SITE,
		languages: ["de", "ja"],
		fullBytes: 1_949_099,
		sections: [
			{
				label: "Get started",
				path: "/docs/start/llms.txt",
				about: "Quickstart",
			},
			{ label: "Learn", path: "/learn/llms.txt", about: "Benchmarking" },
		],
		discovery: [
			{
				label: "Search",
				path: "/.well-known/search?q=<QUERY>",
				about: "the best sections",
			},
		],
	});

	// Kills an index out of the plan's order: what changed since training as
	// text before the sections, one line for each section, then the discovery
	// links, none of which is a URL with a placeholder in it.
	test("says what changed, then lists each section, then discovery", () => {
		const headings = index.split("\n").filter((line) => line.startsWith("#"));
		expect(headings).toEqual(["# Bencher", "## Docs", "## Discovery"]);
		expect(index).toContain(
			"\n- [Get started](https://bencher.dev/docs/start/llms.txt): Quickstart\n- [Learn](https://bencher.dev/learn/llms.txt): Benchmarking\n",
		);
		expect(index).toContain(
			`${languagesLine(["de", "ja"])}\n\nWhat changed since your training:\n\n${STALE.trim()}\n\n## Docs\n`,
		);
		// Every path ends in a slash, so `.md` takes its place.
		expect(index).toContain(
			"replace the `/` at the end of its path with `.md`, or send `Accept: text/markdown`. Search with 2 to 4 keywords, do not crawl: `https://bencher.dev/.well-known/search?q=<QUERY>`.",
		);
		expect(index).toContain(
			"- Search: `https://bencher.dev/.well-known/search?q=<QUERY>`: the best sections",
		);
		expect(index).toContain(
			"- [Bencher Metric Format JSON Schema](https://bencher.dev/v1/bmf.json)",
		);
		expect(index).toContain(
			"- [Every English page](https://bencher.dev/llms-full.txt): one file, 1.9 MB",
		);
	});
});

describe("llmsFull", () => {
	// Kills a full file that drops a page, or repeats the block for agents on each.
	test("holds every twin once, each without the block for agents", () => {
		const block = "> **For agents.** Read.";
		const full = llmsFull({
			origin: SITE,
			block,
			twins: [
				`---\ntitle: "A"\n---\n\n${block}\n\n# A\n`,
				`---\ntitle: "B"\n---\n\n${block}\n\n# B\n`,
			],
		});
		expect(full.match(/\*\*For agents\.\*\*/g)?.length).toBe(1);
		expect(full).toContain('---\ntitle: "A"\n---\n\n# A\n');
		expect(full).toContain('---\ntitle: "B"\n---\n\n# B\n');
	});
});
