import { existsSync, readdirSync, readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { Language } from "../../../i18n/ui";
import { redirectOf } from "../redirects";
import {
	groupSlug,
	harnessGroups,
	harnessHref,
	harnessPath,
	orderedHarnesses,
	thresholdArgs,
} from "./harnesses";
import { harnessPaths } from "./paths";
import {
	adapterCommand,
	baseWorkflow,
	closedWorkflow,
	pullWorkflow,
} from "./workflow";

const CONTENT = new URL("../../../content/docs-harnesses/", import.meta.url);
const READS = new URL("../../../content/docs-harness-reads/", import.meta.url);
const LOCALES = Object.values(Language);

/** The harnesses whose page says how its output reads before that part, so it has none. */
const NO_READS = ["custom/build-time", "custom/file-size"];

const readsOf = (lang: Language, path: string) =>
	readFileSync(new URL(`${lang}/${path}.mdx`, READS), "utf8");

/** A text's inline code, in order. */
const marksOf = (text: string) =>
	[...text.matchAll(/`([^`]+)`/g)].map(([, code]) => code).sort();

const byName = (name: string, family?: string) => {
	const harness = orderedHarnesses().find(
		(each) =>
			each.name === name && (family === undefined || each.family === family),
	);
	if (!harness) {
		throw new Error(`no harness ${name}`);
	}
	return harness;
};

describe("the harnesses", () => {
	// Kills two harnesses of one group on one page, and a slug that names its group again.
	test("give every harness a page of its own, under its group", () => {
		const paths = harnessPaths(true).map(
			({ params }) => `${params.group}/${params.harness}`,
		);
		expect(paths).toEqual(orderedHarnesses().map(harnessPath));
		expect(new Set(paths).size).toBe(orderedHarnesses().length);
		expect(paths.filter((path) => path.endsWith("/criterion"))).toEqual([
			"haskell/criterion",
			"rust/criterion",
		]);
		expect(harnessPath(byName("go test -bench"))).toBe("go/go-test-bench");
		expect(harnessPath(byName("BenchmarkDotNet"))).toBe(
			"c-sharp/benchmarkdotnet",
		);
		expect(harnessPath(byName("k6"))).toBe("http/k6");
		expect(harnessHref(byName("pytest-benchmark"), Language.ja)).toBe(
			"/ja/docs/harnesses/python/pytest-benchmark/",
		);
	});

	// Kills a new group whose shortened path is not found.
	test("send each group's own path to the group on the index", () => {
		for (const { family } of harnessGroups()) {
			const group = groupSlug(family);
			expect(redirectOf(`/docs/harnesses/${group}/`)).toBe(
				`/docs/harnesses/#${group}`,
			);
			expect(redirectOf(`/ja/docs/harnesses/${group}.md`)).toBe(
				"/ja/docs/harnesses.md",
			);
		}
	});

	// Kills a shortened harness path that is not found, and one that lands on another harness.
	test("send a harness's own name to its page, where 1 harness has it", () => {
		const groups = harnessGroups().map(({ family }) => groupSlug(family));
		for (const harness of orderedHarnesses()) {
			const [, slug = ""] = harnessPath(harness).split("/");
			const landed = redirectOf(`/docs/harnesses/${slug}/`);
			if (groups.includes(slug)) {
				expect(landed).toBe(`/docs/harnesses/#${slug}`);
			} else if (harness.name.toLowerCase() === "criterion") {
				expect(landed).toBe("/docs/harnesses/rust/criterion/");
			} else {
				expect(landed, harness.name).toBe(harnessHref(harness));
			}
		}
	});

	// Kills an index that drops custom BMF from the top, sorts the languages
	// out of order, or mixes the domains in among them.
	test("list custom first, then the languages A to Z, then the domains", () => {
		expect(harnessGroups().map((group) => group.family)).toEqual([
			"custom",
			"c_sharp",
			"cpp",
			"dart",
			"go",
			"haskell",
			"java",
			"js",
			"kotlin",
			"php",
			"python",
			"ruby",
			"rust",
			"shell",
			"swift",
			"http",
			"grpc",
			"network",
			"storage",
			"web",
		]);
		expect(
			harnessGroups()[0]?.harnesses.map((harness) => harness.name),
		).toEqual(["BMF JSON", "Build Time", "File Size"]);
	});

	// Kills a harness with no written Install and Run part, or no command to run.
	test("have a written page with a command, in English", () => {
		for (const harness of orderedHarnesses()) {
			const file = new URL(`en/${harnessPath(harness)}.mdx`, CONTENT);
			expect(existsSync(file), harness.name).toBe(true);
			expect(readFileSync(file, "utf8"), harness.name).toMatch(/^command: /m);
		}
	});

	// Kills a lower boundary on a measure that is better lower, which never alerts.
	test("threshold the first measure on the side that is worse", () => {
		const latency = thresholdArgs(byName("Criterion", "rust"));
		expect(latency).toContainEqual(["--threshold-measure", "latency"]);
		expect(latency).toContainEqual(["--threshold-upper-boundary", "0.20"]);
		const throughput = orderedHarnesses().find((harness) =>
			harness.measures.some(
				(measure) =>
					measure.slug === harness.threshold.measure &&
					measure.better === "higher",
			),
		);
		expect(throughput && thresholdArgs(throughput)).toContainEqual([
			"--threshold-lower-boundary",
			"0.20",
		]);
		for (const harness of orderedHarnesses()) {
			expect(thresholdArgs(harness)).toContainEqual([
				"--threshold-test",
				"percentage",
			]);
		}
	});

	// Kills a workflow that forgets the adapter, the threshold, or the file a harness writes.
	test("write workflows that read the harness's output", () => {
		const criterion = byName("Criterion", "rust");
		const base = baseWorkflow(criterion, { command: "cargo bench" });
		expect(base).toContain("--adapter rust_criterion \\");
		expect(base).toContain("--threshold-metric typical \\");
		expect(base).toContain("--thresholds-reset \\");
		expect(base).toContain(`--key '\${{ secrets.BENCHER_API_KEY }}' \\`);
		expect(base.trimEnd().endsWith('"cargo bench"')).toBe(true);
		const pull = pullWorkflow(criterion, {
			command: "cargo bench",
			setup: "- uses: dtolnay/rust-toolchain@stable",
		});
		expect(pull).toContain("      - uses: dtolnay/rust-toolchain@stable");
		expect(pull).toContain("--start-point-clone-thresholds \\");
		expect(
			adapterCommand(byName("k6"), {
				command: "k6 run --summary-export summary.json script.js",
				file: "summary.json",
			}),
		).toContain("--file summary.json \\");
		expect(
			adapterCommand(byName("File Size"), {
				command: "cargo build",
				file: "target/debug/example",
			}),
		).toContain("--file-size target/debug/example \\");
		// A path the page does not name is one its reader cannot have.
		expect(() =>
			adapterCommand(byName("File Size"), { command: "cargo build" }),
		).toThrow();
		expect(
			adapterCommand(byName("Build Time"), { command: "cargo build" }),
		).toContain("--build-time \\");
	});

	// Kills a workflow on a shared runner held to 5%, which its noise crosses, an
	// exact metric allowed 20%, and a workflow that does not say why.
	test("take the boundary from the runner and the metric", () => {
		const exact = ["File Size", "Gungraun", "Iai"];
		for (const harness of orderedHarnesses()) {
			const boundary = exact.includes(harness.name) ? "0.05" : "0.20";
			const base = baseWorkflow(harness, {
				command: "bench",
				file: "results.json",
			});
			expect(base, harness.name).toContain("runs-on: ubuntu-latest");
			expect(base, harness.name).toMatch(
				new RegExp(
					`--threshold-(?:upper|lower)-boundary ${boundary.replace(".", "\\.")} `,
				),
			);
			expect(base, harness.name).toContain(`# Alerts at ${boundary}: `);
		}
	});

	// Kills a copied workflow that runs a fork's code with the repository's secrets,
	// cannot read a private repository, compares with the wrong branch, or never fails.
	test("write workflows that guard, compare, fail, and clean up", () => {
		const run = { command: "cargo bench" };
		const criterion = byName("Criterion", "rust");
		const base = baseWorkflow(criterion, run);
		const pull = pullWorkflow(criterion, run);
		const closed = closedWorkflow();
		const guard =
			"if: github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository";
		expect(pull).toContain(guard);
		expect(closed).toContain(guard);
		for (const workflow of [base, pull]) {
			expect(workflow).toContain("contents: read");
			expect(workflow).toContain("checks: write");
			expect(workflow).toContain("--error-on-alert \\");
		}
		expect(pull).toContain("pull-requests: write");
		expect(pull).toContain('--branch "$GITHUB_HEAD_REF" \\');
		expect(pull).toContain('--start-point "$GITHUB_BASE_REF" \\');
		expect(pull).toContain("--start-point-reset \\");
		expect(closed).toContain("types: [closed]");
		expect(closed).toContain("bencher archive \\");
		expect(closed).toContain('--branch "$GITHUB_HEAD_REF"');
	});

	// Kills a harness with no part on how its output reads, in any locale, and a
	// part that no page shows.
	test("say how their output reads, in every locale", () => {
		const paths = orderedHarnesses()
			.map(harnessPath)
			.filter((path) => !NO_READS.includes(path))
			.sort();
		for (const lang of LOCALES) {
			expect(
				readdirSync(new URL(`${lang}/`, READS), { recursive: true })
					.map(String)
					.filter((file) => file.endsWith(".mdx"))
					.map((file) => file.replace(/\.mdx$/, ""))
					.sort(),
				lang,
			).toEqual(paths);
		}
	});

	// Kills a translated or a lost flag, metric, or version in a translation.
	test("keep each part's code in every locale", () => {
		for (const path of orderedHarnesses().map(harnessPath)) {
			if (NO_READS.includes(path)) {
				continue;
			}
			const english = readsOf(Language.en, path);
			const words = english.replace(/^\s*- /gm, "").split(/\s+/).length;
			expect(words, path).toBeGreaterThanOrEqual(40);
			expect(words, path).toBeLessThanOrEqual(155);
			for (const lang of LOCALES) {
				expect(marksOf(readsOf(lang, path)), `${lang} ${path}`).toEqual(
					marksOf(english),
				);
			}
		}
	});

	// Kills a track-in-CI page that strands its readers.
	test("take in the old track-in-CI pages", () => {
		expect(redirectOf("/learn/track-in-ci/rust/criterion/")).toBe(
			"/docs/harnesses/rust/criterion/",
		);
		expect(redirectOf("/ko/learn/track-in-ci/cpp/compile-time/")).toBe(
			"/ko/docs/harnesses/custom/build-time/",
		);
		expect(redirectOf("/learn/track-in-ci/")).toBe("/docs/harnesses/");
		expect(redirectOf("/de/learn/track-in-ci/python/")).toBe(
			"/de/docs/harnesses/#python",
		);
	});
});
