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

/** A `bencher run` command, one flag a line, which runs `command` or reads a file that a flag names. */
const runLines = (flags: readonly string[][], command?: string) =>
	[
		"bencher run",
		...flags.map((flag) => flag.join(" ")),
		...(command === undefined ? [] : [quote(command)]),
	].map((line, index, { length }) =>
		index < length - 1 ? `${line} \\` : line,
	);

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

const CHECKOUT = "      - uses: actions/checkout@v6";
const INSTALL = "      - uses: bencherdev/bencher@main";
const UPLOAD = "      - uses: actions/upload-artifact@v4";
const DOWNLOAD = "      - uses: actions/download-artifact@v4";
const ARTIFACT = "benchmark-results";

/** The steps that run `bencher`, with a comment that says what the command does. */
const bencherSteps = (
	name: string,
	bencher: readonly string[],
	comment: string,
) => [
	INSTALL,
	`      # ${comment}`,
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
	"    if: github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository && github.head_ref != github.event.repository.default_branch";

/** Why the pull request's boundary is what it is, beside the command that holds it. */
const why = (harness: Harness) =>
	exactHarness(harness)
		? `Alerts at ${harnessBoundary(harness)}: this metric is the same on every runner.`
		: `Alerts at ${harnessBoundary(harness)}: this runner is shared. On Bare Metal, use 0.05.`;

/** Whether 1 job runs the command and sends its result, so it signs in with a key: the CLI times a build itself. */
export const needsKey = (harness: Harness) => harness.flag === "--build-time";

/** The file that the results of a harness that prints them go to. */
const PRINTED = "benchmark_results.txt";
const nameOfFile = (path: string) => path.split("/").at(-1) ?? path;

/** The step that runs the benchmarks and leaves their results in a file. */
const benchmarkStep = ({ command, file }: HarnessRun) => {
	// A redirection reads the last command of a list alone, and not what `2>&1` sent on.
	const whole = /[>;]|&&|\|\|/.test(command) ? `(${command})` : command;
	const line = file ? command : `${whole} > ${PRINTED}`;
	return [
		"      - name: Run the benchmarks",
		// In one line, YAML would read a comment or a key in these.
		...(/: | #/.test(line)
			? ["        run: |", `          ${line}`]
			: [`        run: ${line}`]),
	];
};

/** The job that runs the repository's code, with no token of GitHub's that signs it in anywhere. */
const runJob = (run: HarnessRun, id: string, name: string, guard: string[]) => {
	const path = run.file ?? PRINTED;
	return [
		`  ${id}:`,
		`    name: ${name}`,
		...guard,
		"    permissions:",
		"      contents: read",
		"    runs-on: ubuntu-latest",
		"    steps:",
		CHECKOUT,
		...setupSteps(run),
		...benchmarkStep(run),
		UPLOAD,
		"        with:",
		`          name: ${ARTIFACT}`,
		`          path: ${path}`,
		"          if-no-files-found: error",
		...(/(?:^|\/)\./.test(path)
			? ["          include-hidden-files: true"]
			: []),
	];
};

/** The job that signs in with GitHub's OIDC token and sends the results of the first one. */
const trackJob = (
	id: string,
	name: string,
	needs: string,
	permissions: readonly string[],
	steps: readonly string[],
) => [
	`  ${id}:`,
	`    name: ${name}`,
	`    needs: ${needs}`,
	"    # `id-token: write` signs this job in to Bencher, so it runs none of your code.",
	"    permissions:",
	...permissions.map((permission) => `      ${permission}: write`),
	"    runs-on: ubuntu-latest",
	"    steps:",
	DOWNLOAD,
	"        with:",
	`          name: ${ARTIFACT}`,
	...steps,
];

/** The flags with which the second job reads the file of the first one, which is at the root of its artifact. */
const sentArgs = (harness: Harness, run: HarnessRun): string[][] => [
	["--adapter", harness.adapter],
	GITHUB,
	[
		harness.flag === "--file-size" ? "--file-size" : "--file",
		nameOfFile(run.file ?? PRINTED),
	],
];

const BASE_STEP = [
	"Track base branch benchmarks with Bencher",
	"Finds a step after the merge. It never fails this job.",
] as const;

/** The jobs that track the base branch with a changepoint model. */
const baseJobs = (harness: Harness, run: HarnessRun) => {
	const [name, comment] = BASE_STEP;
	const model = [["--testbed", "ubuntu-latest"], ...changepointArgs(harness)];
	if (needsKey(harness)) {
		return [
			"  benchmark_base_branch:",
			"    name: Continuous Benchmarking with Bencher",
			"    permissions:",
			"      contents: read",
			"      checks: write",
			"    runs-on: ubuntu-latest",
			"    steps:",
			CHECKOUT,
			...setupSteps(run),
			...bencherSteps(
				name,
				runLines(
					[
						PROJECT,
						KEY,
						["--branch", "main"],
						...model,
						...runArgs(harness, run),
						GITHUB,
					],
					run.command,
				),
				comment,
			),
		];
	}
	return [
		...runJob(run, "run_base_benchmarks", "Run Base Branch Benchmarks", []),
		"",
		...trackJob(
			"track_base_benchmarks",
			"Track Base Branch Benchmarks with Bencher",
			"run_base_benchmarks",
			["checks", "id-token"],
			bencherSteps(
				name,
				runLines([
					PROJECT,
					["--branch", "main"],
					["--hash", expression("github.sha")],
					...model,
					...sentArgs(harness, run),
				]),
				comment,
			),
		),
	];
};

/** The workflow that tracks the base branch. */
export const baseWorkflow = (harness: Harness, run: HarnessRun) =>
	[
		"name: Base Branch Benchmarks with Bencher",
		"",
		"on:",
		"  push:",
		"    branches: main",
		"",
		"jobs:",
		...baseJobs(harness, run),
	].join("\n");

/** The jobs that check a pull request against the base branch's results. */
const pullJobs = (harness: Harness, run: HarnessRun) => {
	const name = "Track PR Benchmarks with Bencher";
	const check = [
		["--branch", '"$GITHUB_HEAD_REF"'],
		["--hash", expression("github.event.pull_request.head.sha")],
		["--start-point", '"$GITHUB_BASE_REF"'],
		["--start-point-hash", expression("github.event.pull_request.base.sha")],
		["--start-point-reset"],
		["--testbed", "ubuntu-latest"],
		...thresholdArgs(harness),
		["--error-on-alert"],
	];
	if (needsKey(harness)) {
		return [
			"  benchmark_pr_branch:",
			"    name: Continuous Benchmarking PRs with Bencher",
			FORKS,
			SAME_REPO,
			"    permissions:",
			"      contents: read",
			"      checks: write",
			"      pull-requests: write",
			"    runs-on: ubuntu-latest",
			"    steps:",
			CHECKOUT,
			...setupSteps(run),
			...bencherSteps(
				name,
				runLines(
					[PROJECT, KEY, ...check, ...runArgs(harness, run), GITHUB],
					run.command,
				),
				why(harness),
			),
		];
	}
	return [
		...runJob(run, "run_pr_benchmarks", "Run PR Benchmarks", [
			FORKS,
			SAME_REPO,
		]),
		"",
		...trackJob(
			"track_pr_benchmarks",
			name,
			"run_pr_benchmarks",
			["checks", "id-token", "pull-requests"],
			bencherSteps(
				name,
				runLines([PROJECT, ...check, ...sentArgs(harness, run)]),
				why(harness),
			),
		),
	];
};

/** The workflow that checks each pull request. */
export const pullWorkflow = (harness: Harness, run: HarnessRun) =>
	[
		"name: PR Benchmarks with Bencher",
		"",
		"on:",
		"  pull_request:",
		"    types: [opened, reopened, edited, synchronize]",
		"",
		"jobs:",
		...pullJobs(harness, run),
	].join("\n");

/** The workflow that archives a closed pull request's branch. It signs in as the page's other 2 do. */
export const closedWorkflow = (harness: Harness) =>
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
		...(needsKey(harness) ? [] : ["    permissions:", "      id-token: write"]),
		"    runs-on: ubuntu-latest",
		"    steps:",
		INSTALL,
		"      - name: Archive closed PR branch with Bencher",
		"        run: |",
		"          bencher archive \\",
		`          --project ${SAMPLE_PROJECT} \\`,
		...(needsKey(harness) ? [`          ${KEY.join(" ")} \\`] : []),
		'          --branch "$GITHUB_HEAD_REF"',
	].join("\n");
