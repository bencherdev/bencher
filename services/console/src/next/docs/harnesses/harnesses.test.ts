import { existsSync, readdirSync, readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { parse } from "yaml";
import { Language } from "../../../i18n/ui";
import { marksOf } from "../marks";
import { redirectOf } from "../redirects";
import {
	type Harness,
	groupSlug,
	harnessGroups,
	harnessHref,
	harnessPath,
	orderedHarnesses,
	thresholdArgs,
} from "./harnesses";
import { harnessPaths } from "./paths";
import {
	type HarnessRun,
	adapterCommand,
	baseWorkflow,
	closedWorkflow,
	commandName,
	pullWorkflow,
	thresholdCommand,
} from "./workflow";

const CONTENT = new URL("../../../content/docs-harnesses/", import.meta.url);
const READS = new URL("../../../content/docs-harness-reads/", import.meta.url);
const LOCALES = Object.values(Language);

/** The harnesses whose page says how its output reads before that part, so it has none. */
const NO_READS = ["custom/build-time", "custom/file-size"];

const readsOf = (lang: Language, path: string) =>
	readFileSync(new URL(`${lang}/${path}.mdx`, READS), "utf8");

/** What a harness's page says of its run. */
const runOf = (harness: Harness) => {
	const page = readFileSync(
		new URL(`en/${harnessPath(harness)}.mdx`, CONTENT),
		"utf8",
	);
	return parse(/^---\n([\s\S]*?)^---$/m.exec(page)?.[1] ?? "") as HarnessRun;
};

interface Step {
	uses?: string;
	run?: string;
	with?: {
		name?: string;
		path?: string;
		"include-hidden-files"?: boolean;
	};
}
interface Job {
	needs?: string;
	if?: string;
	permissions?: Record<string, string>;
	steps: Step[];
}
/** The jobs of a workflow, as GitHub reads them. */
const jobsOf = (workflow: string) =>
	Object.entries((parse(workflow) as { jobs: Record<string, Job> }).jobs);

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
				`/ja/docs/harnesses.md#${group}`,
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
			// Kills a first command that compares with a mean of older results.
			expect(
				thresholdCommand(harness, { command: "bench", file: "results.json" }),
				harness.name,
			).toContain("--threshold-max-sample-size 1 \\");
		}
	});

	// Kills a page that search ranks for a file, an option, or a program that other
	// harnesses run too, or for the first program of a pipeline.
	test("name a command by its program and its subcommand", () => {
		for (const [command, name] of [
			["cargo bench", "cargo bench"],
			["cargo +nightly bench", "cargo bench"],
			["VALGRIND_OPTS=--cache-sim=yes cargo bench", "cargo bench"],
			["go test -json -bench . -benchmem", "go test"],
			["swift package benchmark --format influx", "swift package benchmark"],
			["python3 benchmark.py", ""],
			["./benchmarks -r xml", ""],
			["echo GET http://localhost:8080/ | vegeta attack", ""],
			["rm -rf build && ./gradlew linuxX64Benchmark", ""],
		] as const) {
			expect(commandName(command), command).toBe(name);
		}
	});

	// Kills a workflow that forgets the adapter, the threshold, or the file a harness writes.
	test("write workflows that read the harness's output", () => {
		const criterion = byName("Criterion", "rust");
		const base = baseWorkflow(criterion, { command: "cargo bench" });
		expect(base).toContain("run: cargo bench > benchmark_results.txt\n");
		expect(base).toContain("--adapter rust_criterion \\");
		expect(base).toContain("--threshold-metric typical \\");
		expect(base).not.toContain("BENCHER_API_KEY");
		expect(base.endsWith(" \\\n          --file benchmark_results.txt")).toBe(
			true,
		);
		const pull = pullWorkflow(criterion, {
			command: "cargo bench",
			setup: "- uses: dtolnay/rust-toolchain@stable",
		});
		expect(pull).toContain("      - uses: dtolnay/rust-toolchain@stable");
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

	// Kills a page whose workflows do not parse, whose results never reach the job that
	// sends them, or whose own code gets a token that signs in.
	test("run the page's command in one job, and send its results from another", () => {
		for (const harness of orderedHarnesses()) {
			const { name } = harness;
			const run = runOf(harness);
			const isBuild = name === "Build Time";
			for (const [workflow, permissions] of [
				[baseWorkflow(harness, run), { checks: "write", "id-token": "write" }],
				[
					pullWorkflow(harness, run),
					{
						checks: "write",
						"id-token": "write",
						"pull-requests": "write",
					},
				],
			] as const) {
				expect(workflow.includes("secrets.BENCHER_API_KEY"), name).toBe(
					isBuild,
				);
				const jobs = jobsOf(workflow);
				const [[id, first] = [], [, second] = []] = jobs;
				if (isBuild) {
					expect(jobs, name).toHaveLength(1);
					expect(first?.permissions, name).not.toHaveProperty("id-token");
					expect(first?.steps.at(-1)?.run, name).toContain(
						`--build-time \\\n--adapter json \\\n--github-actions '$\{{ secrets.GITHUB_TOKEN }}' \\\n"${run.command}"`,
					);
					continue;
				}
				expect(jobs, name).toHaveLength(2);
				expect(first?.permissions, name).toEqual({ contents: "read" });
				const setup = (parse(run.setup ?? "[]") as Step[]) ?? [];
				expect(first?.steps.slice(1, -2), name).toEqual(setup);
				const [command, upload] = first?.steps.slice(-2) ?? [];
				const path = upload?.with?.path ?? "";
				expect(command?.run, name).toBe(
					run.file
						? run.command
						: name === "time"
							? `(${run.command}) > ${path}`
							: `${run.command} > ${path}`,
				);
				expect(path, name).toBe(run.file ?? "benchmark_results.txt");
				expect(upload?.uses, name).toMatch(/^actions\/upload-artifact@/);
				// GitHub leaves out a file whose path has a hidden directory.
				expect(upload?.with?.["include-hidden-files"], name).toBe(
					name === "Reassure" ? true : undefined,
				);

				expect(second?.needs, name).toBe(id);
				expect(second?.if, name).toBeUndefined();
				expect(second?.permissions, name).toEqual(permissions);
				const [download, bencher, send, ...more] = second?.steps ?? [];
				expect(more, name).toEqual([]);
				expect(download?.uses, name).toMatch(/^actions\/download-artifact@/);
				expect(download?.with, name).toEqual({ name: upload?.with?.name });
				expect(bencher?.uses, name).toBe("bencherdev/bencher@main");
				// The artifact of 1 file has it at its root.
				const [option, sent] =
					send?.run?.trimEnd().split("\n").at(-1)?.split(" ") ?? [];
				expect(option, name).toBe(
					name === "File Size" ? "--file-size" : "--file",
				);
				expect(sent, name).toBe(path.replace(/^.*\//, ""));
				expect(send?.run, name).toMatch(/^bencher run \\\n/);
			}
		}
	});

	// Kills a command of a list of which the file gets the last part alone, and one that YAML
	// reads as a comment or as a key.
	test("keep a command that a workflow's line would break", () => {
		const criterion = byName("Criterion", "rust");
		for (const [command, line] of [
			["make && ./bench", "(make && ./bench) > benchmark_results.txt"],
			["make; ./bench", "(make; ./bench) > benchmark_results.txt"],
			["make || ./bench", "(make || ./bench) > benchmark_results.txt"],
			["./bench 2>&1", "(./bench 2>&1) > benchmark_results.txt"],
			["a | b", "a | b > benchmark_results.txt"],
			[
				"./bench --name 'a: b'",
				"./bench --name 'a: b' > benchmark_results.txt",
			],
			["./bench '#1' #2", "./bench '#1' #2 > benchmark_results.txt"],
		] as const) {
			const [[, first] = []] = jobsOf(baseWorkflow(criterion, { command }));
			expect(first?.steps.at(-2)?.run?.trimEnd(), command).toBe(line);
		}
	});

	// Kills a page whose command has not all that an agent takes from it for its own workflow.
	test("have a command with the adapter, the threshold, and the benchmarks", () => {
		for (const harness of orderedHarnesses()) {
			const command = thresholdCommand(harness, runOf(harness));
			expect(command, harness.name).toContain(
				`\n--adapter ${harness.adapter} \\\n`,
			);
			expect(command, harness.name).toContain(
				`\n--threshold-measure ${harness.threshold.measure} \\\n--threshold-metric ${harness.threshold.metric} \\\n`,
			);
			expect(command, harness.name).toMatch(/\n"[^\n]+"$/);
		}
	});

	// Kills a workflow on a shared runner held to 5%, which its noise crosses, an
	// exact metric allowed 20%, a workflow that does not say why, and a base branch
	// that watches another metric, or the other side, than the pull request checks.
	test("watch the base branch, and check each pull request on its own", () => {
		const exact = ["File Size", "Gungraun", "Iai"];
		// Each measures how fast, not how long, so a smaller value is worse.
		const LOWER = ["JMH", "Benchmark.js", "benchmark-ips", "iperf3"];
		for (const harness of orderedHarnesses()) {
			const boundary = exact.includes(harness.name) ? "0.05" : "0.20";
			const run = { command: "bench", file: "results.json" };
			const [base = [], pull = []] = [
				baseWorkflow(harness, run),
				pullWorkflow(harness, run),
			].map((workflow) => {
				expect(workflow, harness.name).toContain("runs-on: ubuntu-latest");
				return workflow
					.split("\n")
					.map((line) => line.trim().replace(/ \\$/, ""))
					.filter((line) => /^(?:--threshold|# (?!`id-token: ))/.test(line));
			});
			const side = LOWER.includes(harness.name) ? "lower" : "upper";
			const { measure, metric } = harness.threshold;
			const same = [
				`--threshold-measure ${measure}`,
				`--threshold-metric ${metric}`,
			];
			expect(base, harness.name).toEqual([
				"# Finds a step after the merge. It never fails this job.",
				...same,
				"--threshold-test changepoint",
				"--threshold-max-sample-size 64",
				`--threshold-${side}-boundary 0.05`,
				"--threshold-significance 0.001",
			]);
			expect(pull, harness.name).toEqual([
				"# DO NOT REMOVE: For handling Fork PRs see Pull Requests from Forks",
				expect.stringContaining(`# Alerts at ${boundary}: `),
				...same,
				"--threshold-test percentage",
				"--threshold-max-sample-size 1",
				`--threshold-${side}-boundary ${boundary}`,
			]);
		}
	});

	// Kills a copied workflow that a fork's pull request starts, that cannot read a
	// private repository, compares with the wrong branch, or never fails.
	test("write workflows that guard, compare, fail, and clean up", () => {
		const run = { command: "cargo bench" };
		const criterion = byName("Criterion", "rust");
		const base = baseWorkflow(criterion, run);
		const pull = pullWorkflow(criterion, run);
		const closed = closedWorkflow(criterion);
		const guard =
			"if: github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository && github.head_ref != github.event.repository.default_branch";
		expect(pull).toContain(guard);
		expect(closed).toContain(guard);
		for (const workflow of [base, pull]) {
			expect(workflow).toContain("contents: read");
			expect(workflow).toContain("checks: write");
			expect(workflow).not.toContain("--start-point-clone-thresholds");
			expect(workflow).not.toContain("--thresholds-reset");
		}
		// The base branch has nothing that could fail its job.
		expect(base).not.toContain("--error-on-alert");
		expect(pull).toContain("--error-on-alert \\");
		expect(pull).toContain("pull-requests: write");
		expect(pull).toContain('--branch "$GITHUB_HEAD_REF" \\');
		expect(pull).toContain('--start-point "$GITHUB_BASE_REF" \\');
		expect(pull).toContain("--start-point-reset \\");
		expect(closed).toContain("types: [closed]");
		expect(closed).toContain("bencher archive \\");
		expect(closed).toContain('--branch "$GITHUB_HEAD_REF"');
		// It signs in as the other 2 workflows of its page do.
		const [[, archive] = []] = jobsOf(closed);
		expect(archive?.permissions).toEqual({ "id-token": "write" });
		expect(closed).not.toContain("BENCHER_API_KEY");
		const build = closedWorkflow(byName("Build Time"));
		expect(build).toContain(`--key '\${{ secrets.BENCHER_API_KEY }}' \\`);
		expect(build).not.toContain("id-token");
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
