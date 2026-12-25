import { SAMPLE_PROJECT } from "../build/code.mjs";
import {
	type Harness,
	changepointArgs,
	exactHarness,
	harnessBoundary,
	thresholdArgs,
} from "./harnesses";

/** What a harness page writes by hand that its generated parts need. */
export interface HarnessRun {
	/** The command that runs the benchmarks, as `cargo bench`. */
	command: string;
	/** A file the harness writes for its adapter to read, passed as `--file`. */
	file?: string | undefined;
	/** GitHub Actions steps, as YAML list items, that install the harness. */
	setup?: string | undefined;
}

/**
 * The program and the subcommand a command starts with, as `cargo bench`: the
 * words before its first option or file, with no toolchain. None for a program
 * alone, as `node`, which does not tell the harness, and none for a pipeline or
 * a list, whose first program is not the harness's.
 */
export const commandName = (command: string) => {
	const [, start = ""] =
		/^(?:\w+=\S+\s+)*((?:\+?\w[\w-]*(?:\s+|$))*)/.exec(command) ?? [];
	const words = start.split(/\s+/).filter((word) => /^\w/.test(word));
	return words.length < 2 || /[|;]|&&/.test(command) ? "" : words.join(" ");
};

/** The `bencher run` flags that read the harness's output. */
export const runArgs = (harness: Harness, run: HarnessRun): string[][] => {
	const adapter = ["--adapter", harness.adapter];
	if (harness.flag === "--file-size") {
		if (!run.file) {
			throw new Error(`The page of ${harness.name} names no file to measure`);
		}
		return [["--file-size", run.file], adapter];
	}
	return [
		...(harness.flag ? [[harness.flag]] : []),
		adapter,
		...(run.file && harness.flag === null ? [["--file", run.file]] : []),
	];
};

const quote = (command: string) => `"${command.replaceAll('"', '\\"')}"`;

/** A `bencher run` command, one flag a line. */
const runLines = (flags: readonly string[][], command: string) => [
	"bencher run \\",
	...flags.map((flag) => `${flag.join(" ")} \\`),
	quote(command),
];

/** The command the page's Adapter section shows. */
export const adapterCommand = (harness: Harness, run: HarnessRun) =>
	runLines(runArgs(harness, run), run.command).join("\n");

/** The command that thresholds the harness's first measure, as Measures and Metrics shows it. */
export const thresholdCommand = (harness: Harness, run: HarnessRun) =>
	runLines(
		[...thresholdArgs(harness), ...runArgs(harness, run)],
		run.command,
	).join("\n");

const indent = (lines: readonly string[], by: number) =>
	lines.map((line) => (line ? `${" ".repeat(by)}${line}` : line));

const setupSteps = (run: HarnessRun) =>
	run.setup
		? indent(
				run.setup
					.trim()
					.split("\n")
					.map((line) => line.trimEnd()),
				6,
			)
		: [];

const steps = (
	run: HarnessRun,
	name: string,
	bencher: readonly string[],
	comment?: string,
) => [
	"    steps:",
	"      - uses: actions/checkout@v6",
	...setupSteps(run),
	"      - uses: bencherdev/bencher@main",
	...(comment ? [`      # ${comment}`] : []),
	`      - name: ${name}`,
	"        run: |",
	...indent(bencher, 10),
];

/** A GitHub Actions expression, which the runner fills in, quoted for the shell. */
const expression = (body: string) => `'\${{ ${body} }}'`;

const KEY = ["--key", expression("secrets.BENCHER_API_KEY")];
const PROJECT = ["--project", SAMPLE_PROJECT];
const GITHUB = ["--github-actions", expression("secrets.GITHUB_TOKEN")];
const FORKS =
	"    # DO NOT REMOVE: For handling Fork PRs see Pull Requests from Forks";
const SAME_REPO =
	"    if: github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository";

/** Why the pull request's boundary is what it is, beside the command that holds it. */
const why = (harness: Harness) =>
	exactHarness(harness)
		? `Alerts at ${harnessBoundary(harness)}: this metric is the same on every runner.`
		: `Alerts at ${harnessBoundary(harness)}: this runner is shared. On Bare Metal, use 0.05.`;

/** The workflow that tracks the base branch with a changepoint model. */
export const baseWorkflow = (harness: Harness, run: HarnessRun) =>
	[
		"name: Base Branch Benchmarks with Bencher",
		"",
		"on:",
		"  push:",
		"    branches: main",
		"",
		"jobs:",
		"  benchmark_base_branch:",
		"    name: Continuous Benchmarking with Bencher",
		"    permissions:",
		"      contents: read",
		"      checks: write",
		"    runs-on: ubuntu-latest",
		...steps(
			run,
			"Track base branch benchmarks with Bencher",
			runLines(
				[
					PROJECT,
					KEY,
					["--branch", "main"],
					["--testbed", "ubuntu-latest"],
					...changepointArgs(harness),
					...runArgs(harness, run),
					GITHUB,
				],
				run.command,
			),
			"Finds a step after the merge. It never fails this job.",
		),
	].join("\n");

/** The workflow that checks each pull request against the base branch's results. */
export const pullWorkflow = (harness: Harness, run: HarnessRun) =>
	[
		"name: PR Benchmarks with Bencher",
		"",
		"on:",
		"  pull_request:",
		"    types: [opened, reopened, edited, synchronize]",
		"",
		"jobs:",
		"  benchmark_pr_branch:",
		"    name: Continuous Benchmarking PRs with Bencher",
		FORKS,
		SAME_REPO,
		"    permissions:",
		"      contents: read",
		"      checks: write",
		"      pull-requests: write",
		"    runs-on: ubuntu-latest",
		...steps(
			run,
			"Track PR Benchmarks with Bencher",
			runLines(
				[
					PROJECT,
					KEY,
					["--branch", '"$GITHUB_HEAD_REF"'],
					["--hash", expression("github.event.pull_request.head.sha")],
					["--start-point", '"$GITHUB_BASE_REF"'],
					[
						"--start-point-hash",
						expression("github.event.pull_request.base.sha"),
					],
					["--start-point-reset"],
					["--testbed", "ubuntu-latest"],
					...thresholdArgs(harness),
					["--error-on-alert"],
					...runArgs(harness, run),
					GITHUB,
				],
				run.command,
			),
			why(harness),
		),
	].join("\n");

/** The workflow that archives a closed pull request's branch. */
export const closedWorkflow = () =>
	[
		"name: Archive Closed PR Branch with Bencher",
		"",
		"on:",
		"  pull_request:",
		"    types: [closed]",
		"",
		"jobs:",
		"  archive_pr_branch:",
		"    name: Archive closed PR branch with Bencher",
		FORKS,
		SAME_REPO,
		"    runs-on: ubuntu-latest",
		"    steps:",
		"      - uses: actions/checkout@v6",
		"      - uses: bencherdev/bencher@main",
		"      - name: Archive closed PR branch with Bencher",
		"        run: |",
		"          bencher archive \\",
		`          --project ${SAMPLE_PROJECT} \\`,
		`          --key ${expression("secrets.BENCHER_API_KEY")} \\`,
		'          --branch "$GITHUB_HEAD_REF"',
	].join("\n");
