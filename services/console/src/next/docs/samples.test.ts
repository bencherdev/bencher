import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { parse } from "yaml";
import { adapterCommand } from "../../components/adapter/name";
import { Language } from "../../i18n/ui";
import { recommendedBoundary } from "../thresholds/boundary";
import { SAMPLE_PROJECT } from "./build/code.mjs";
import { harnessPath, orderedHarnesses } from "./harnesses/harnesses";
import {
	type HarnessRun,
	baseWorkflow,
	closedWorkflow,
	pullWorkflow,
} from "./harnesses/workflow";
import { marksOf } from "./marks";
import { apiGroups, openapiOperation, requestExample } from "./reference/api";
import { fixesOf } from "./reference/errors";

const REPO = new URL("../../../../../", import.meta.url);
const ROOTS = [
	"services/console/src/content/",
	"services/console/src/chunks/",
	"plugins/bencher/skills/",
];
/** A docs page or a skill; a published post keeps its samples. */
const DOCS = /^(?:content|chunks)\/(?:docs-|general|onboard)|^skills\//;

/** Each docs page, chunk, and skill, by its file. */
const pages = ROOTS.flatMap((root) => {
	const dir = new URL(root, REPO);
	const name = root.split("/").at(-2);
	return readdirSync(fileURLToPath(dir), { recursive: true })
		.map(String)
		.filter((file) => /\.mdx?$/.test(file) && DOCS.test(`${name}/${file}`))
		.map((file) => ({
			file: `${root}${file}`,
			text: readFileSync(new URL(file, dir), "utf8"),
		}));
});

/** Each code block a reader can copy, by the file it is in. */
const samples = pages.flatMap(({ file, text }) =>
	[...text.matchAll(/^[ \t]*```(\w*)[^\n]*\n([\s\S]*?)^[ \t]*```/gm)].map(
		([, language = "", code = ""]) => ({ file, language, code }),
	),
);

interface Model {
	measure: string;
	test: string;
	boundaries: string[];
}

/** The models a sample's flags declare, for `bencher run` and `bencher threshold create`. */
const flagModels = (code: string): Model[] =>
	code
		.split(/(?=--(?:threshold-)?measure )/)
		.slice(1)
		.flatMap((group) => {
			const [, measure = ""] =
				/^--(?:threshold-)?measure (\S+)/.exec(group) ?? [];
			const [, test] = /--(?:threshold-)?test (\w+)/.exec(group) ?? [];
			return test
				? [
						{
							measure,
							test,
							boundaries: [
								...group.matchAll(
									/--(?:threshold-)?(?:upper|lower)-boundary (\d\S*)/g,
								),
							].map(([, boundary = ""]) => boundary),
						},
					]
				: [];
		});

/** The models a sample's JSON body declares. */
const jsonModels = (code: string): Model[] =>
	code
		.split(/(?="measure": )/)
		.slice(1)
		.flatMap((group) => {
			const [, measure = ""] = /^"measure": "([^"]+)"/.exec(group) ?? [];
			const [, test] = /"test": "(\w+)"/.exec(group) ?? [];
			return test
				? [
						{
							measure,
							test,
							boundaries: [
								...group.matchAll(/"(?:upper|lower)_boundary": (\d[\d.]*)/g),
							].map(([, boundary = ""]) => boundary),
						},
					]
				: [];
		});

/** The workflows that each harness's page generates. */
const harnessSamples = orderedHarnesses().flatMap((harness) => {
	const file = `services/console/src/content/docs-harnesses/en/${harnessPath(harness)}.mdx`;
	const page = readFileSync(new URL(file, REPO), "utf8");
	const run = parse(
		/^---\n([\s\S]*?)^---$/m.exec(page)?.[1] ?? "",
	) as HarnessRun;
	return [
		baseWorkflow(harness, run),
		pullWorkflow(harness, run),
		closedWorkflow(harness),
	].map((code) => ({ file, language: "yaml", code: `${code}\n` }));
});

/** Each job of each CI sample, and whether GitHub gives it an OIDC token: by the job's own permissions, or else by the workflow's. */
const ciJobs = [...samples, ...harnessSamples]
	.filter(({ language }) => /^ya?ml$/.test(language))
	.flatMap(({ file, code }) => {
		const asks = (text: string) =>
			/^ *id-token: *write\b|^ *permissions: *write-all\b/m.test(text);
		const [head = "", jobs] = code.split(/^jobs:\n/m);
		return (
			jobs?.split(/^(?= {2}[\w-]+:\s*$)/m) ?? code.split(/^(?=[.\w-]+:\s*$)/m)
		).map((job) => ({
			file,
			job,
			signsIn:
				asks(job) ||
				(jobs !== undefined && !/^ {4}permissions:/m.test(job) && asks(head)),
		}));
	});

/** The commands that a job's steps run, each as its words. */
const commandsOf = (job: string) =>
	[
		...job.matchAll(
			/^( *)(?:- )?run: *(?:[|>][-+]?\n((?:(?:\1 +.*)?\n)+)|(.+)$)/gm,
		),
	]
		.map(([, , block, line]) => block ?? line ?? "")
		.join("\n")
		.replaceAll(/\\\n\s*/g, "")
		.replaceAll(/^\s*#.*$/gm, "")
		// Up to a line's end, `;`, `&&`, or a pipe that is in no quotes.
		.match(/(?:"[^"]*"|'[^']*'|(?<!&)&(?!&)|[^"'\n;|&])+/g)
		?.map((command) =>
			command
				.trim()
				.replace(/^(?:(?:if|then|else|fi|while|do|done|!)(?:\s+|$))+/, "")
				.replace(/^\w+=(?:\$\(|\S*$)/, ""),
		)
		.filter((command) => command !== "")
		.map((command) => command.match(/(?:"[^"]*"|'[^']*'|\S)+/g) ?? []) ?? [];

/** The options of `bencher run` that take no value, in the samples of a job with a token of GitHub's. */
const SWITCHES = new Set([
	"--detach",
	"--error-on-alert",
	"--quiet",
	"--start-point-reset",
]);
/** Whether a command runs a program of the repository. A run with `--image` takes its command to Bare Metal. */
const runsCode = ([program = "", ...words]: readonly string[]) => {
	if (program !== "bencher") {
		return !/^(?:docker|gh|jq|grep|set|read|exit|\[|<<<)$/.test(program);
	}
	const [sub, ...options] = words;
	return (
		sub === "run" &&
		!options.includes("--image") &&
		options.some(
			(word, at) =>
				word === "--build-time" ||
				(!word.startsWith("--") &&
					(at === 0 ||
						SWITCHES.has(options[at - 1] ?? "") ||
						!options[at - 1]?.startsWith("--"))),
		)
	);
};

/** What a job's steps run of the repository's code: each command, and each action other than GitHub's own and Bencher's. */
const codeOf = (job: string) => [
	...commandsOf(job)
		.filter(runsCode)
		.map((words) => words.join(" ")),
	...[...job.matchAll(/^ *(?:- )?uses: *(.+)$/gm)]
		.map(([, action = ""]) => action)
		.filter(
			(action) => !/^(?:actions\/[\w-]+|bencherdev\/bencher)@/.test(action),
		),
];

const CRITERION = (() => {
	const [harness] = orderedHarnesses().filter(
		({ adapter }) => adapter === "rust_criterion",
	);
	if (!harness) {
		throw new Error("The docs have no Criterion");
	}
	return harness;
})();
const CARGO_BENCH: HarnessRun = { command: "cargo bench" };

/** The parts of the docs whose words a translation keeps in step with the English, with `*` for the locale. */

const TRANSLATED = [
	...[
		"intro",
		"base-branch",
		"pull-requests",
		"pull-requests-closed",
		"pull-requests-from-forks",
		"pull-requests-fork-run",
		"pull-requests-fork-track",
		"pull-requests-fork-archive",
		"pull-requests-on-bare-metal",
	].map((name) => `chunks/docs-how-to/github-actions/*/${name}`),
	...["key", "token", "project"].map(
		(name) => `chunks/docs-explanation/bencher-run/*/${name}`,
	),
	"chunks/docs-explanation/images/*/dockerignore",
	"chunks/docs-how-to/claim/*/sign-in",
	"chunks/docs-how-to/claim/*/create-a-project-api-key",
	...["intro", "target-branch", "merge-requests"].map(
		(name) => `chunks/docs-how-to/gitlab-ci-cd/*/${name}`,
	),
	...["circleci", "buildkite"].flatMap((guide) =>
		["intro", "base-branch", "pull-requests"].map(
			(name) => `chunks/docs-how-to/${guide}/*/${name}`,
		),
	),
	"chunks/docs-reference/server-config/*/console",
	"chunks/docs-tutorial/self-hosted/*/track-benchmarks",
	"content/docs-agents/*/claude-plugin",
	"content/docs-api/*/keys",
	"content/docs-api/*/registry",
	"content/docs-start/*/agent",
	"content/docs-start/*/bare-metal",
	"content/docs-start/*/bencher-cloud",
];

/** The sample that checks a fall of the throughput with a threshold on latency. */
const LATENCY_FOR_THROUGHPUT = "plot-formulas/latency-threshold-code.mdx";

/** How far latency rises when the throughput falls by `boundary`. */
const asLatencyRise = (boundary: number) =>
	Number((boundary / (1 - boundary)).toFixed(3));

describe("the samples a reader copies", () => {
	test("are found", () => {
		expect(samples.length).toBeGreaterThan(100);
	});

	// Kills an example of a server's own secret that a server starts with: each one,
	// in a configuration or in a table, is in the list that the server refuses.
	test("name no secret that a server takes for its own", () => {
		const source = readFileSync(
			new URL("lib/bencher_config/src/published_secret.rs", REPO),
			"utf8",
		);
		const [, list = ""] =
			/const PUBLISHED_SECRETS: [^=]*= \[\n([\s\S]*?)^\];/m.exec(source) ?? [];
		const refused = [...list.matchAll(/^ *"(.+)",$/gm)].map(
			([, value]) => value,
		);
		const shown = pages.flatMap(({ file, text }) =>
			[
				...text.matchAll(
					/(?:"(?:secret_key|relay_secret)": *|^\| *(?:secret_key|relay_secret) *\| *`)"([^"]*)"/gm,
				),
			].map(([, value = ""]) => ({ file, value })),
		);
		expect(shown.length).toBeGreaterThan(2 * Object.keys(Language).length);
		expect(shown.filter(({ value }) => !refused.includes(value))).toEqual([]);
	});

	// Kills a threshold with a measure and a test and no metric, which the server
	// skips with a warning, so the reader's CI never alerts.
	test("name the metric of each threshold", () => {
		const skipped = samples.flatMap(({ file, code }) =>
			code
				.split("--threshold-measure")
				.slice(1)
				.filter(
					(group) =>
						group.includes("--threshold-test") &&
						!group.includes("--threshold-metric"),
				)
				.map(() => file),
		);
		expect(skipped).toEqual([]);
	});

	// Kills a sample whose threshold names a metric that its harness's output does
	// not hold, which the server skips with a warning, so the reader's CI never alerts.
	test("threshold the metric that the harness's page recommends", () => {
		const wrong = samples.flatMap(({ file, code }) => {
			const adapter = /--adapter (\w+)/.exec(code)?.[1];
			const harness = orderedHarnesses().find(
				(each) => each.adapter === adapter && adapter !== "json",
			);
			return [
				...code.matchAll(
					/--threshold-measure (\S+)\s*\\?\s*--threshold-metric (\S+)/g,
				),
			]
				.filter(
					([, measure, metric]) =>
						harness?.threshold.measure === measure &&
						harness?.threshold.metric !== metric,
				)
				.map(([, , metric]) => `${file}: ${metric}`);
		});
		expect(wrong).toEqual([]);
		// The 4 CI guides run a real harness.
		expect(
			samples.filter(
				({ file, code }) =>
					/docs-how-to\/(?:github-actions|gitlab-ci-cd|circleci|buildkite)\//.test(
						file,
					) && /bencher mock|--adapter json/.test(code),
			),
		).toEqual([]);
	});

	// Kills a detached run on GitHub Actions that posts nothing.
	test("pass `--github-actions` with each `--detach` in a workflow", () => {
		expect(
			samples
				.filter(
					({ language, code }) =>
						/^ya?ml$/.test(language) &&
						/--detach\b/.test(code) &&
						!/^\s*--github-actions\b/m.test(code),
				)
				.map(({ file }) => file),
		).toEqual([]);
	});

	// Kills a sample whose boundary does not suit the machine it runs on: a shared
	// runner held to 5%, which its noise crosses, or Bare Metal allowed 20%.
	test("take each boundary from the machine", () => {
		const wrong: string[] = [];
		let checked = 0;
		for (const { file, code } of samples) {
			const place = {
				adapter: /--adapter (\w+)/.exec(code)?.[1] ?? "json",
				bareMetal: /--image\b|--testbed intel-v1\b/.test(code),
			};
			for (const model of [...flagModels(code), ...jsonModels(code)]) {
				if (model.test === "changepoint") {
					continue;
				}
				checked += 1;
				const recommended = Number(recommendedBoundary({ ...place, ...model }));
				const boundary =
					model.measure === "latency" && file.endsWith(LATENCY_FOR_THROUGHPUT)
						? asLatencyRise(recommended)
						: recommended;
				if (
					model.test !== "percentage" ||
					model.boundaries.length === 0 ||
					model.boundaries.some((each) => Number(each) !== boundary)
				) {
					wrong.push(`${file}: ${JSON.stringify(model)}`);
				}
			}
		}
		expect(wrong).toEqual([]);
		expect(checked).toBeGreaterThan(20);
	});

	// Kills a threshold that never alerts when its measure gets worse.
	test("put each boundary on the side where its measure gets worse", () => {
		const SIDES: Record<string, string> = {
			latency: "upper",
			throughput: "lower",
		};
		const groups = samples.flatMap(({ file, code }) =>
			code
				.split(/(?=--(?:threshold-)?measure )/)
				.slice(1)
				.map((group) => ({
					file,
					side: SIDES[/^--(?:threshold-)?measure (\S+)/.exec(group)?.[1] ?? ""],
					sides: [
						...group.matchAll(/--(?:threshold-)?(upper|lower)-boundary \d/g),
					].map(([, side]) => side),
				})),
		);
		const checked = groups.flatMap(({ file, side, sides }) =>
			side && sides.length > 0 ? [{ file, side, sides }] : [],
		);
		expect(checked.length).toBeGreaterThan(20);
		expect(checked.filter(({ side, sides }) => !sides.includes(side))).toEqual(
			[],
		);
	});

	// Kills a pull request that takes its check from the base branch, which has none
	// to give, one with no check or no way to fail, a base branch with another test
	// or a job that looks as if it could fail, and a changepoint model with other numbers.
	test("watch the base branch, and check each pull request on its own", () => {
		/** Each command of each sample, with the flags of its own. */
		const commands = samples.flatMap(({ file, code }) =>
			code
				.split(/(?=\bbencher [a-z]+ )/)
				.map((command) => ({ file, code: command })),
		);
		const runs = commands.filter(({ code }) => /^bencher run\b/.test(code));
		const wrong = (rule: (code: string) => boolean, from = runs) =>
			from.filter(({ code }) => !rule(code)).map(({ file }) => file);
		expect(
			wrong(
				(code) =>
					!/--start-point-clone-thresholds|--thresholds-reset|"reset": true/.test(
						code,
					),
				samples,
			),
		).toEqual([]);

		const pulls = runs.filter(({ code }) => /--start-point /.test(code));
		expect(pulls.length).toBeGreaterThan(10);
		expect(
			wrong(
				(code) =>
					/--threshold-test percentage/.test(code) &&
					/--error-on-alert|--detach/.test(code),
				pulls,
			),
		).toEqual([]);
		// Without the reset, the newest result is the pull request's own last push,
		// and with `--iter` its own last iteration.
		expect(
			wrong(
				(code) => /--start-point-reset\b/.test(code) && !/--iter\b/.test(code),
				pulls,
			),
		).toEqual([]);
		const bases = commands.filter(({ code }) => /--branch main\b/.test(code));
		expect(bases.length).toBeGreaterThan(15);
		expect(
			wrong(
				(code) =>
					!/--(?:threshold-)?test (?!changepoint\b)\w/.test(code) &&
					!/--error-on-alert/.test(code),
				bases,
			),
		).toEqual([]);

		const watched = commands.filter(({ code }) =>
			/--(?:threshold|changepoint)-test changepoint/.test(code),
		);
		expect(watched.length).toBeGreaterThan(8);
		expect(
			wrong(
				(code) =>
					/--branch main\b/.test(code) &&
					/-max-sample-size 64\b/.test(code) &&
					/-(?:upper|lower)-boundary 0\.05\b/.test(code) &&
					/-significance 0\.001\b/.test(code),
				watched,
			),
		).toEqual([]);
	});

	// Kills a percentage of a mean in which an older change stays, with a start
	// point or without one. A base that the same job resets has 1 result, so it
	// needs no sample size.
	test("compare each percentage with the newest result alone", () => {
		const groups = samples.flatMap(({ file, code }) =>
			code
				.split(/(?=--(?:threshold-)?measure |"measure": )/)
				.slice(1)
				.map((group) => ({ file, group })),
		);
		const percentages = groups.filter(({ group }) =>
			/--(?:threshold-)?test percentage|"test": "percentage"/.test(group),
		);
		expect(percentages.length).toBeGreaterThan(20);
		expect(
			percentages
				.filter(
					({ group }) =>
						!/--(?:threshold-)?max-sample-size 1\s|"max_sample_size": 1\b/.test(
							group,
						),
				)
				.map(({ file }) => file),
		).toEqual([
			"services/console/src/chunks/docs-how-to/track-benchmarks/run-feature-relative.mdx",
		]);
	});

	// Kills an API sample whose boundary is not that of the runner it names, or
	// of a machine that is not known, and one that checks a mean of older results.
	test("take each boundary from the machine in the API's bodies too", () => {
		const bodies = apiGroups()
			.flatMap(({ operations }) => operations)
			.flatMap((operation) => {
				const body = requestExample(openapiOperation(operation));
				return body && /"upper_boundary": \d/.test(body)
					? [{ id: operation.operation_id, body }]
					: [];
			});
		expect(bodies.length).toBeGreaterThan(3);
		for (const { id, body } of bodies) {
			const [, measure = "latency"] = /"measure": "([^"]+)"/.exec(body) ?? [];
			const [, boundary] = /"upper_boundary": ([\d.]+)/.exec(body) ?? [];
			expect(body, id).toContain('"max_sample_size": 1,');
			expect(Number(boundary), id).toBe(
				Number(
					recommendedBoundary({ adapter: "json", measure, bareMetal: false }),
				),
			);
		}
	});

	// Kills a translated step that names another test or number than the sample beside it.
	test("say the same in every locale", () => {
		const dir = new URL("services/console/src/chunks/", REPO);
		const marks = (file: string) =>
			[
				...readFileSync(new URL(file, dir), "utf8").matchAll(
					/`(--(?:threshold|changepoint)-[a-z-]+ [^`]+|0\.\d+)`/g,
				),
			]
				.map(([, mark]) => mark)
				.sort();
		const english = readdirSync(fileURLToPath(dir), { recursive: true })
			.map(String)
			.filter((file) => /^docs-.*\/en\/.*\.mdx$/.test(file))
			.filter((file) =>
				/boundary/i.test(readFileSync(new URL(file, dir), "utf8")),
			);
		expect(english.length).toBeGreaterThan(10);
		for (const file of english) {
			for (const lang of Object.values(Language)) {
				const translated = file.replace("/en/", `/${lang}/`);
				if (!/\/(?:changelog|prior-art)\//.test(file)) {
					expect(marks(translated), translated).toEqual(marks(file));
				}
			}
		}
	});

	const BLOCK = /^```[\s\S]*?^```$/gm;
	/** What a text and its translation have in common: its code, its links, its headings, and its lists. */
	const shapeOf = (text: string, lang: string) => ({
		blocks: text.match(BLOCK) ?? [],
		code: marksOf(text.replace(BLOCK, "")),
		// A locale has its own anchors, and its own pages of GitHub's docs.
		links: [...text.matchAll(/(?:\]\(|^\[[^\]]+\]: )([^)\s#]*)(#?)[^)\s]*/gm)]
			.map(([, page = "", hash]) => `${page}${hash}`)
			.map((link) =>
				link
					.replace(new RegExp(`^/${lang}/`), "/")
					.replace(/^(https:\/\/docs\.github\.com\/)\w+\//, "$1en/"),
			)
			.sort(),
		headings: text.match(/^#+ /gm)?.length ?? 0,
		steps: text.match(/^ *\d+\. /gm)?.map((step) => step.trim()) ?? [],
		points: text.match(/^ *- /gm)?.length ?? 0,
	});
	const sameEverywhere = (textIn: (lang: Language) => string) => {
		const english = shapeOf(textIn(Language.en), Language.en);
		expect(english.code.length + english.links.length).toBeGreaterThan(0);
		for (const lang of Object.values(Language)) {
			expect(shapeOf(textIn(lang), lang), lang).toEqual(english);
		}
	};

	// Kills a flag that a translation renames, a link that it loses, and a step that it
	// leaves out or does not number again.
	test.each(TRANSLATED)("keep %s the same in every locale", (part) => {
		sameEverywhere((lang) =>
			readFileSync(
				new URL(`services/console/src/${part.replace("*", lang)}.mdx`, REPO),
				"utf8",
			),
		);
	});

	test.each(["authentication_required", "credential_missing"])(
		"keep the fix of %s the same in every locale",
		(code) => {
			sameEverywhere((lang) => fixesOf(lang)?.[code] ?? "");
		},
	);

	// Kills a guide whose sample is not the workflow that its harness's page has.
	test("run Criterion in the GitHub Actions guide as its page does", () => {
		const [base, pull, closed] = [
			baseWorkflow(CRITERION, CARGO_BENCH),
			pullWorkflow(CRITERION, CARGO_BENCH),
			closedWorkflow(CRITERION),
		];
		for (const [chunk, workflow] of [
			["base-branch", base],
			["pull-requests", pull],
			["pull-requests-closed", closed],
		]) {
			const found = samples.filter(({ file }) =>
				file.endsWith(`/docs-how-to/github-actions/${chunk}-code.mdx`),
			);
			expect(found.map(({ code }) => code)).toEqual([`${workflow}\n`]);
		}
	});

	// Kills a fork whose pull request is checked in one of the 2 guides and trusted in the other.
	test("ask GitHub for a fork's pull request in the same way on Bare Metal", () => {
		const [script, ...others] = new Set(
			samples.flatMap(
				({ code }) =>
					code
						.match(/^ +script: \|\n(?: {12}.*\n)+/gm)
						?.filter((script) => script.includes("pulls.get")) ?? [],
			),
		);
		expect(script).toContain("head.sha !== run.head_sha");
		expect(others).toEqual([]);
		expect(
			samples.filter(({ code }) => code.includes("pulls.get")),
		).toHaveLength(2);
	});

	// Kills a job that gives a fork's branch the name of one of the project's own.
	test("keep a fork's branch apart from the project's own", () => {
		/** A pull request's branch by name, in each spelling of each CI system. */
		const NAME =
			/github\.head_ref|pull_request\.head\.ref|(?<!== )\brun\.head_branch|\.headRefName\b|\$\{?(?:GITHUB_HEAD_REF|CI_COMMIT_REF_NAME|CI_MERGE_REQUEST_SOURCE_BRANCH_NAME|BUILDKITE_BRANCH|CIRCLE_BRANCH)\b/g;
		const PREFIX =
			/\bfork\/(?:\$\{\{ *(?:github\.event\.)?|\$\{(?:prEvent\.)?|\$|" \+ )?$/;
		const SAME_REPOSITORY =
			/head\.repo\.full_name == github\.repository|SOURCE_PROJECT_ID == \$CI_MERGE_REQUEST_PROJECT_ID|repository\.fork == false/;
		/** A workflow's jobs, a pipeline's steps, or a GitLab file's jobs. */
		const jobsOf = (code: string) =>
			code.split(
				/^jobs:/m.test(code)
					? /^(?= {2}[\w-]+:\s*$)/m
					: /^steps:/m.test(code)
						? /^(?= {2}- )/m
						: /^(?=[\w-]+:\s*$)/m,
			);
		/** Whether each condition that a pull request meets leaves out a fork's. */
		const guarded = (job: string) => {
			const conditions =
				job.match(/^.*\bif: .*(?:pull|merge)_request.*$/gm) ?? [];
			return (
				conditions.length > 0 &&
				conditions.every((condition) => SAME_REPOSITORY.test(condition))
			);
		};
		/** A job that needs a guarded one: GitHub skips it with the job that it waits for. */
		const waitsForGuarded = (job: string, jobs: string[]) => {
			const [, needed] = /^ {4}needs: ([\w-]+)$/m.exec(job) ?? [];
			return jobs.some(
				(other) => other.startsWith(`  ${needed}:\n`) && guarded(other),
			);
		};
		const uses = samples
			.filter(({ language }) => /^ya?ml$/.test(language))
			.flatMap(({ file, code }) =>
				jobsOf(code).flatMap((job, _, jobs) =>
					[...job.matchAll(NAME)].map(({ 0: name, index }) => ({
						file,
						apart:
							guarded(job) ||
							waitsForGuarded(job, jobs) ||
							PREFIX.test(job.slice(0, index)) ||
							// CircleCI itself names a fork's branch `pull/<number>`.
							name.includes("CIRCLE_BRANCH"),
					})),
				),
			);
		const files = new Set(uses.map(({ file }) => file));
		for (const known of [
			"github-actions/pull-requests-fork-track-code.mdx",
			"github-actions/pull-requests-fork-bare-metal-track-code.mdx",
			"github-actions/pull-requests-fork-archive-code.mdx",
			"gitlab-ci-cd/merge-requests-code.mdx",
			"gitlab-ci-cd/merge-requests-closed-code.mdx",
			"circleci/pull-requests-code.mdx",
			"buildkite/pull-requests-code.mdx",
			"bencher/ci.md",
		]) {
			expect([...files].filter((file) => file.endsWith(known))).toHaveLength(1);
		}
		expect(uses.filter(({ apart }) => !apart)).toEqual([]);

		// The job that archives them looks at no other branch.
		const archive = samples.filter(({ file }) =>
			file.endsWith("github-actions/pull-requests-fork-archive-code.mdx"),
		);
		expect(archive).toHaveLength(1);
		expect(archive[0]?.code).toMatch(
			/ --search fork\/ [^|]*\|\s*jq -r '\.\[\]\.name \| select\(startswith\("fork\/"\)\)'/,
		);
	});

	// Kills a job for pull requests that measures the default branch as one, which starts its
	// history again, or that archives it.
	test("take the default branch for no pull request", () => {
		/** What a condition has where it leaves out a fork, and what leaves out the default branch. */
		const RULES: [same: RegExp, others: RegExp][] = [
			[
				/head\.repo\.full_name == github\.repository/,
				/ && github\.head_ref (?:!= github\.event\.repository\.default_branch|== 'bencher')$/,
			],
			[
				/SOURCE_PROJECT_ID == \$CI_MERGE_REQUEST_PROJECT_ID/,
				/ && \$CI_COMMIT_REF_NAME != \$CI_DEFAULT_BRANCH$/,
			],
			[
				/pull_request\.repository\.fork == false/,
				/ && build\.branch != pipeline\.default_branch$/,
			],
		];
		const conditions = samples.flatMap(({ file, code }) =>
			[...code.matchAll(/^[ -]*if: (.*)$/gm)].map(([, condition = ""]) => ({
				file,
				condition,
			})),
		);
		for (const [same, others] of RULES) {
			const own = conditions.filter(({ condition }) => same.test(condition));
			expect(own.length, String(same)).toBeGreaterThan(0);
			expect(own.filter(({ condition }) => !others.test(condition))).toEqual(
				[],
			);
		}
	});

	// Kills a self-hosted sample with a made-up project beside the other pages' example project.
	test("name the docs' example project on a self-hosted server", () => {
		const projects = [
			...samples.map(({ code }) => code),
			adapterCommand(false, null),
		].flatMap((code) =>
			/--host http:\/\/localhost:/.test(code)
				? [...code.matchAll(/--project (\S+)/g)].map(([, project]) => project)
				: [],
		);
		expect(projects.length).toBeGreaterThan(1);
		expect(new Set(projects)).toEqual(new Set([SAMPLE_PROJECT]));
	});

	// Kills an artifact action on a Node.js that GitHub is taking away, which warns the reader in
	// each run, and a download of another version than the one that fits the upload.
	test("take 1 version of each artifact action, on Node.js 24", () => {
		const texts = [
			...pages.map(({ text }) => text),
			baseWorkflow(CRITERION, CARGO_BENCH),
			pullWorkflow(CRITERION, CARGO_BENCH),
		];
		expect(
			[
				...new Set(
					texts.flatMap(
						(text) => text.match(/actions\/\w+-artifact@[\w.]+/g) ?? [],
					),
				),
			].sort(),
		).toEqual(["actions/download-artifact@v8", "actions/upload-artifact@v7"]);
	});

	// Kills an API key in the flag for a deprecated token, which the CLI refuses.
	test("give an API key to `--key`, never to `--token`", () => {
		expect(
			samples
				.filter(({ code }) =>
					/--token[= ]+\S*(?:API_KEY|bencher_(?:user|run)_)/.test(code),
				)
				.map(({ file }) => file),
		).toEqual([]);
	});

	// Kills a CI job that sends results with no credential, so its reader guesses the flag: a key,
	// or in GitHub Actions the job's own OIDC token.
	// A skill names the key in its text, not in its samples.
	test("give each CI job that signs in a key or `id-token: write`", () => {
		const sends = ciJobs.filter(({ job }) =>
			/\bbencher (?:run|archive|branch|auth docker)\b/.test(job),
		);
		expect(sends.length).toBeGreaterThan(20);
		expect(
			sends
				.filter(
					({ file, job, signsIn }) =>
						!signsIn &&
						!/--key\b|BENCHER_API_KEY/.test(
							file.startsWith("plugins/") && !/^ +runs-on:/m.test(job)
								? readFileSync(new URL(file, REPO), "utf8")
								: job,
						),
				)
				.map(({ file }) => file),
		).toEqual([]);
	});

	// Kills a README whose job asks for a secret again, or that has its reader add their own code to a
	// job which can sign in as the repository.
	test("the README's workflow signs in with no key, and says what it must not run", () => {
		const readme = readFileSync(new URL("README.md", REPO), "utf8");
		const [, workflow = ""] =
			/```yaml\n(name: Continuous Benchmarking[\s\S]*?)```/.exec(readme) ?? [];
		expect(workflow).toContain("id-token: write");
		expect(codeOf(workflow)).toEqual([
			'bencher run --project my-project-slug "bencher mock"',
		]);
		expect(readme).not.toContain("BENCHER_API_KEY");
		for (const said of [
			"So it must not run your code",
			"`checks: write` and `pull-requests: write`",
		]) {
			expect(readme).toContain(said);
		}
	});

	// Kills an error whose reader in GitHub Actions is sent to a key alone.
	test("the errors of a missing credential name CI access", () => {
		const fixes = fixesOf(Language.en) ?? {};
		for (const code of ["authentication_required", "credential_missing"]) {
			expect(fixes[code], code).toContain(
				"In GitHub Actions, you can instead give the repository [CI access](/docs/guides/github-actions/) and the job the permission `id-token: write`.",
			);
			for (const lang of Object.values(Language)) {
				expect(fixesOf(lang)?.[code], `${code} in ${lang}`).toContain(
					"`id-token: write`",
				);
			}
		}
	});

	// Kills a job whose `GITHUB_TOKEN` lets the repository's code, or that of a pull request, change
	// something. Build Time alone is an exception: the CLI times the build, so 1 job runs it and
	// posts its result.
	test("give the repository's code a token that can only read", () => {
		const jobs = ciJobs.filter(
			({ job }) => /^ {4}runs-on:/m.test(job) && codeOf(job).length > 0,
		);
		expect(jobs.length).toBeGreaterThan(5);
		expect(
			jobs
				.filter(({ job }) => {
					const [, permissions = "write"] =
						/^ {4}permissions:(.*\n(?: {6}.*\n)*)/m.exec(job) ?? [];
					return /write/.test(permissions);
				})
				.map(({ file, job }) => `${file}:${job.split("\n")[0]}`),
		).toEqual(
			["benchmark_base_branch", "benchmark_pr_branch"].map(
				(job) =>
					`services/console/src/content/docs-harnesses/en/custom/build-time.mdx:  ${job}:`,
			),
		);
	});

	// Kills a job that lets the repository's own code ask GitHub for a token: one that has the
	// permission and runs anything outside of `docker build` and of Bare Metal, or an action that
	// is neither GitHub's own nor Bencher's.
	test("run none of the repository's code in a job with `id-token: write`", () => {
		const signedIn = ciJobs.filter(({ signsIn }) => signsIn);
		expect(signedIn.length).toBeGreaterThan(5);
		expect(
			signedIn.flatMap(({ file, job }) =>
				codeOf(job).map((code) => `${file}: ${code}`),
			),
		).toEqual([]);
		// The rule sees each kind of step that it is there for, also with another step after it.
		const last =
			"      - uses: actions/checkout@v6\n      - run: docker build .\n";
		expect(codeOf(last)).toEqual([]);
		for (const [step, code] of [
			["run: cargo bench > out.txt", "cargo bench > out.txt"],
			["run: docker build . && npm run bench", "npm run bench"],
			[
				'run: bencher run --project widgets --error-on-alert "cargo bench"',
				'bencher run --project widgets --error-on-alert "cargo bench"',
			],
			[
				"run: bencher run --project widgets --build-time make",
				"bencher run --project widgets --build-time make",
			],
			["run: gh pr view 1 | python3 read.py", "python3 read.py"],
			["run: |\n          npm ci\n          docker push widgets", "npm ci"],
			["run: |\n          # It's fine\n          npm ci", "npm ci"],
			["run: if ! out=$(npm test | jq .); then exit 1; fi", "npm test"],
			["name: Build\n        run: |\n          npm ci", "npm ci"],
			["uses: ./.github/actions/setup", "./.github/actions/setup"],
			["uses: widgets/setup@v1", "widgets/setup@v1"],
		]) {
			expect(codeOf(`      - ${step}\n${last}`), step).toEqual([code]);
		}
	});

	// Kills an image that holds the Git history or a secret of the checkout, for a reader of the
	// guide or of the Images page, which both copy the whole repository into it.
	test("show the ignore file of an image beside its `Dockerfile`", () => {
		const ignored = samples.filter(({ file }) =>
			file.endsWith("docs-explanation/images/dockerignore.mdx"),
		);
		expect(ignored.map(({ code }) => code)).toEqual([
			".git\ntarget\n**/.env*\n**/.npmrc\n",
		]);
		const drawn = pages.filter(({ text }) =>
			/<(?:Small)?Dockerfile \/>\n\n<Dockerignore \/>\n/.test(text),
		);
		for (const lang of Object.values(Language)) {
			for (const page of [
				`docs-explanation/images/${lang}/build.mdx`,
				`docs-how-to/github-actions/${lang}/pull-requests-on-bare-metal.mdx`,
			]) {
				expect(
					drawn.some(({ file }) => file.endsWith(page)),
					page,
				).toBe(true);
			}
			const own = `docs-explanation/images/${lang}/dockerignore.mdx`;
			const text = pages.find(({ file }) => file.endsWith(own))?.text;
			expect(text, own).toMatch(/\n\n<Dockerignore \/>\n$/);
			// Kills a sentence that promises more than the file does
			expect(
				[...(text ?? "").matchAll(/`([^`]+)`/g)].map(([, name]) => name),
			).toEqual([".dockerignore", ".git", "target", ".env", ".npmrc"]);
		}
	});

	// Kills a command behind `--image` that the image's own entrypoint takes as its arguments.
	test("put no `bencher mock` behind an image", () => {
		expect(
			samples
				.filter(({ code }) =>
					/--image\b(?:[^\n]*\\\n)*[^\n]*bencher mock/.test(code),
				)
				.map(({ file }) => file),
		).toEqual([]);
	});
});

const SKILL = "plugins/bencher/skills/bencher/";
/** The words that an agent may read before its first command, as `wc -w` counts them. */
const STEPS: Record<string, number> = {
	"setup.md": 1800,
	"setup-ci-runner.md": 900,
	"setup-fork.md": 900,
	"setup-gitlab.md": 900,
	"setup-other-ci.md": 900,
};
const skillFiles = new Map(
	pages
		.filter(({ file }) => file.startsWith(SKILL))
		.map(({ file, text }) => [file.slice(SKILL.length), text]),
);
const skillText = (file: string) => {
	const text = skillFiles.get(file);
	if (text === undefined) {
		throw new Error(`The skill has no ${file}`);
	}
	return text;
};
/** The code blocks of a skill's file. */
const blocks = (file: string) =>
	samples.filter((sample) => sample.file === `${SKILL}${file}`);
/** The address of each heading of a Markdown file. */
const anchorsOf = (text: string) =>
	new Set(
		[...text.replaceAll(/^```[\s\S]*?^```/gm, "").matchAll(/^#+ (.+)$/gm)].map(
			([, heading = ""]) =>
				heading
					.toLowerCase()
					.replaceAll(/[^\w\s-]/g, "")
					.replaceAll(/\s/g, "-"),
		),
	);

describe("the steps of a setup", () => {
	// Kills an image that holds a secret of the checkout, which a push would then publish.
	test("keep the files that can hold a secret out of the image", () => {
		for (const file of ["setup.md", "bare-metal.md"]) {
			expect(skillText(file), file).toMatch(
				/dockerignore`[^\n]*(?:\n[^\n]+)?`\*\*\/\.env\*`,? and `\*\*\/\.npmrc`/,
			);
		}
	});

	// Kills a workflow with no key for a person who made one in place of a CI access that has
	// ended: `ci.access` stays `none` then, and the job cannot sign in.
	test("change the workflows for a key that takes the place of a CI access", () => {
		for (const file of ["setup.md", "setup-ci-runner.md", "setup-fork.md"]) {
			const text = skillText(file);
			expect(text, file).toContain(
				"If `ci.access` is `key`, or if it is `none` and the step `key` is there,",
			);
			expect(text, file).not.toMatch(
				/If `ci\.access` is `key`,\*{0,2} (?:change|stop)/,
			);
		}
		for (const file of ["setup.md", "setup-ci-runner.md"]) {
			expect(skillText(file), file).toMatch(
				/If the step `ci_access` or `key` is open, wait [^\n]* made a key in place of the CI access/,
			);
		}
	});

	// Kills a job with the key that a fork's pull request can change and start.
	test("run no job with a key for a pull request from a fork", () => {
		expect(skillText("setup-other-ci.md")).toContain(
			"It never runs for a fork, whose code could read the key.",
		);
	});

	// Kills a report whose lines GitLab runs as quick actions: whatever ran in the merge request's
	// job can write the file, and the job that posts it has another token.
	test("post no quick action of GitLab with a report", () => {
		const text = skillText("ci.md").replaceAll(/\s+/g, " ");
		const [, pattern = ""] =
			/fails when `grep -q '([^']+)' report\.html` finds a line/.exec(text) ??
			[];
		const starts = new RegExp(pattern.replace("[[:space:]]", "\\s"), "m");
		for (const report of [
			"/close",
			"<p>\n/label ~x\n</p>",
			"<p>\n \t/merge",
			"<p>\n\r/close",
		]) {
			expect(report).toMatch(starts);
		}
		for (const report of ["<td>/users</td>", "</table>\n<a href='/'>x</a>"]) {
			expect(report).not.toMatch(starts);
		}
	});

	// Kills a project whose members start the pipeline of a fork's merge request in it unread: that
	// pipeline runs the fork's own `.gitlab-ci.yml` with the project's variables.
	test("say what GitLab runs for a merge request from a fork", () => {
		expect(skillText("setup-gitlab.md")).toMatch(
			/fork's own `\.gitlab-ci\.yml` with this project's variables[^\n]* read the fork's changes first/,
		);
		for (const lang of Object.values(Language)) {
			const intro = pages.find(({ file }) =>
				file.endsWith(`/docs-how-to/gitlab-ci-cd/${lang}/intro.mdx`),
			);
			expect(intro?.text, lang).toContain(
				"https://docs.gitlab.com/ci/pipelines/merge_request_pipelines/#run-pipelines-in-the-parent-project",
			);
			expect(intro?.text, lang).toContain("`.gitlab-ci.yml`");
		}
	});

	// Kills a file that grows until an agent loses its place in it.
	test("stay short", () => {
		for (const [file, limit] of Object.entries(STEPS)) {
			const words = skillText(file).split(/\s+/).filter(Boolean).length;
			expect(words, file).toBeLessThanOrEqual(limit);
			expect(words, file).toBeGreaterThan(400);
		}
	});

	// Kills a link of the skill to a file or a heading that is not there.
	test("link to files and headings that exist", () => {
		let links = 0;
		for (const [file, text] of skillFiles) {
			for (const [, target = "", anchor] of text.matchAll(
				/\]\((?:\.\/([\w-]+\.md))?(?:#([\w-]+))?\)/g,
			)) {
				links += 1;
				const linked = skillText(target || file);
				if (anchor) {
					expect([...anchorsOf(linked)], `${file}: ${target}`).toContain(
						anchor,
					);
				}
			}
		}
		expect(links).toBeGreaterThan(30);
	});

	/** The flags of the `bencher run` in a block, without those that `but` names, whose values are the run's own. */
	const flagsOf = (code: string, but: readonly string[]) => {
		const [, run = ""] =
			/\bbencher run\b((?:.*\\\n)*.*)/.exec(code.replace(/^#.*\n/gm, "")) ?? [];
		const words = run
			.replaceAll(/\\\n\s*/g, "")
			.trim()
			.split(/ (?=--)/)
			.map((flag) => flag.trim())
			.filter((flag) => !but.includes(flag.split(" ")[0] ?? ""));
		expect(words.length).toBeGreaterThan(8);
		return words;
	};
	const block = (file: string, holds: string) => {
		const found = blocks(file).filter(({ code }) => code.includes(holds));
		expect(found, `${file}: ${holds}`).toHaveLength(1);
		return found[0]?.code ?? "";
	};
	const OWN = ["--hash", "--testbed", "--github-actions", "--image"];

	// Kills a baseline that the base branch's later runs, or a pull request, are not compared
	// with, and a baseline job that stays and stores a pull request's code as the base branch.
	test("make a baseline as the base branch's own job does", () => {
		const base = flagsOf(block("setup.md", "submit_base_benchmarks:"), OWN);
		expect(base).toContain("--branch main");
		const [bareMetal = "", runner = ""] = blocks("setup-ci-runner.md")
			.map(({ code }) => code)
			.filter((code) => code.startsWith("name: Bencher Baseline\n"));
		expect(flagsOf(bareMetal, OWN)).toEqual(base);
		expect(flagsOf(block("setup.md", 'BASE="$(git merge-base'), OWN)).toEqual(
			base,
		);
		expect(flagsOf(runner, OWN)).toEqual(
			flagsOf(block("ci.md", "track_base_benchmarks:"), OWN),
		);
		for (const workflow of [bareMetal, runner]) {
			const [, first = ""] = workflow.split(/^jobs:\n/m);
			expect(first.match(/^ {4}if: .*$/m)?.[0]).toBe(
				"    if: github.event.pull_request.head.repo.full_name == github.repository && github.head_ref == 'bencher'",
			);
			// Each other job waits for the first one, and is skipped with it.
			expect(first.match(/^ {2}[\w-]+:$/gm)).toHaveLength(
				1 + (first.match(/^ {4}needs: run_bencher_baseline$/gm) ?? []).length,
			);
		}
	});

	/** A workflow of the docs as the skill has it, for a project of the reader's own. */
	const inSkill = (workflow: string) =>
		`${workflow}\n`
			.replaceAll(SAMPLE_PROJECT, "my-project")
			.replaceAll(`'\${{ secrets.GITHUB_TOKEN }}'`, "<token>");

	// Kills a workflow of the skill that is not the one of the harness's page.
	test("have the workflows of a CI runner from the harness's page", () => {
		expect(block("ci.md", "track_base_benchmarks:")).toBe(
			inSkill(baseWorkflow(CRITERION, CARGO_BENCH)),
		);
		expect(block("ci.md", "track_pr_benchmarks:")).toBe(
			inSkill(pullWorkflow(CRITERION, CARGO_BENCH)),
		);
	});

	// Kills a baseline whose job does not find the results, once an agent has put in the steps
	// of its harness's page as the file says.
	test("make a baseline from the first job of the harness's page", () => {
		const steps = skillText("setup-ci-runner.md");
		expect(steps).toContain(
			"in the first job, put the steps of the first job of `base_benchmarks.yml` on your harness's page",
		);
		expect(steps).toContain("In the last line, use the page's `--file`.");
		const pytest = orderedHarnesses().find(
			({ name }) => name === "pytest-benchmark",
		);
		if (!pytest) {
			throw new Error("The docs have no pytest-benchmark");
		}
		for (const [harness, run, path] of [
			[CRITERION, CARGO_BENCH, "benchmark_results.txt"],
			[
				pytest,
				{
					command: "pytest --benchmark-json out/results.json",
					file: "out/results.json",
					setup: "- run: pip install pytest-benchmark",
				},
				"out/results.json",
			],
		] as const) {
			const page = baseWorkflow(harness, run);
			const [, first = ""] =
				/^ {4}steps:\n([\s\S]*?)\n\n {2}track_base_benchmarks:$/m.exec(page) ??
				[];
			const last = page.split("\n").at(-1) ?? "";
			const baseline = block("setup-ci-runner.md", "run_bencher_baseline:")
				.replace(
					/(^ {4}steps:\n)[\s\S]*?(?=\n\n {2}bencher_baseline:$)/m,
					(_, steps) => `${steps}${first}`,
				)
				.replace(/^ +--file .*$/m, last);
			interface Artifact {
				name?: string;
				path?: string;
			}
			const { jobs } = parse(baseline) as {
				jobs: Record<string, { steps: { run?: string; with?: Artifact }[] }>;
			};
			const [running, sending] = Object.values(jobs).map(({ steps }) => steps);
			expect(running?.at(-2)?.run).toContain(run.command);
			expect(running?.at(-1)?.with?.path).toBe(path);
			expect(sending?.[0]?.with?.name).toBe(running?.at(-1)?.with?.name);
			expect(sending?.at(-1)?.run?.trimEnd()).toMatch(
				new RegExp(`--file ${path.replace(/^.*\//, "")}$`),
			);
		}
	});

	// Kills a rerun that sends the old numbers again, a log that `gh` asks a person to pick, and a
	// first push that Git refuses.
	test("run commands that work as they stand", () => {
		for (const file of Object.keys(STEPS)) {
			const text = skillText(file);
			expect(text, file).not.toContain("gh run rerun");
			for (const [view] of text.matchAll(/gh run view[^`\n]*/g)) {
				expect(view, file).toMatch(/^gh run view <id>/);
			}
			const pushes = blocks(file)
				.filter(({ language }) => language === "bash")
				.flatMap(({ code }) => code.match(/^git push\b.*$/gm) ?? []);
			expect(pushes[0], file).toMatch(
				/^git push --set-upstream (?:origin|fork) bencher$/,
			);
		}
	});

	// Kills a run of another image than the one that the job built, and a push that the registry
	// refuses because nobody has signed in. Where a person or an agent pastes the commands, also
	// one of a push or a run that goes on after that refusal, and makes a project that nobody owns.
	test("sign in, and run the image that they build and push", () => {
		const scripts = Object.keys(STEPS).flatMap((file) => {
			const codeIn = (language: string) =>
				blocks(file)
					.filter((sample) => sample.language === language)
					.map(({ code }) => code);
			// The shell blocks of a file go on from each other, and a CI's file stands alone.
			return [codeIn("bash").join(""), ...codeIn("yaml")]
				.filter((code) => /\bdocker push\b/.test(code))
				.map((code) => ({
					file,
					code,
					// A job of GitHub Actions or GitLab stops at the command that fails.
					stops: !code.includes("\nbencher run "),
				}));
		});
		expect(scripts).toHaveLength(6);
		expect(scripts.filter(({ stops }) => !stops)).toHaveLength(2);
		for (const { file, code, stops } of scripts) {
			const values = new Map(
				[...code.matchAll(/^[ -]*(?:export )?([A-Z_]+)(?:=|: )(.+)$/gm)].map(
					([, name, value = ""]) => [name, value],
				),
			);
			const filled = (word: string): string =>
				word
					.replace(/^(["'])(.*)\1$/, "$2")
					.replaceAll(/\$([A-Z_]+)/g, (unknown, name) =>
						filled(values.get(name) ?? unknown.replace("$", "?")),
					);
			/** The images that a command names after what is given here. */
			const images = (command: string) =>
				[
					...code.matchAll(
						new RegExp(`${command} ((?:"[^"]*"|'[^']*'|\\S)+)`, "g"),
					),
				].map(([, image = ""]) => filled(image));
			const [pushed = "", ...others] = new Set(images("docker push"));
			expect(others, file).toEqual([]);
			expect(pushed, file).toMatch(/^registry\.bencher\.dev\/my-project:./);
			const built = images("docker build .*--tag");
			const ran = images(" --image").map(
				(image) => `registry.bencher.dev/${image}`,
			);
			expect(built, file).not.toEqual([]);
			expect(ran, file).not.toEqual([]);
			expect(
				[...built, ...ran, ...images("docker run .*")].filter(
					(image) => image !== pushed,
				),
				file,
			).toEqual([]);
			if (stops) {
				for (const before of code.split(/\bdocker push\b/).slice(0, -1)) {
					expect(before, file).toMatch(
						/\bbencher auth docker --project my-project$/m,
					);
				}
			} else {
				expect(
					code.match(
						/^bencher auth docker --project my-project &&\ndocker push \S+ &&\nbencher run /gm,
					),
					file,
				).toHaveLength(code.match(/\bdocker push\b/g)?.length ?? 0);
			}
		}
	});

	// Kills a push to the public project that it makes where Docker is not signed in, and an
	// older CLI whose reader learns of no other way in.
	test("sign in before the push in the page of Bare Metal", () => {
		expect(block("bare-metal.md", "bencher auth docker")).toMatch(
			/^bencher auth docker --project my-project &&\ndocker push /m,
		);
		expect(skillText("bare-metal.md")).toContain(
			"`docker login registry.bencher.dev -u my-project --password-stdin",
		);
	});

	// Kills an agent that goes on with a CLI that has no setup.
	test("stop where the CLI does not have `bencher init`", () => {
		const [install = ""] = blocks("setup.md").map(({ code }) => code);
		expect(install.trimEnd().split("\n").at(-1)).toBe(
			"bencher init --help > /dev/null",
		);
		expect(skillText("setup.md")).toMatch(
			/```\n\nIf the last line fails after the install, [^\n]* and stop\./,
		);
	});

	// Kills an image whose log of pytest stands before its results, so Bencher reads neither.
	test("print the results of pytest alone", () => {
		const pytest = "pytest --benchmark-json";
		expect(block("bare-metal.md", pytest)).toContain(block("setup.md", pytest));
	});

	// Kills a build that takes the product's own `Dockerfile`, or a guide that asks for a file
	// that its reader has not written.
	test("build the image from a file of its own", () => {
		const builds = (from: typeof samples) =>
			from.flatMap(({ code }) => code.match(/^.*\bdocker build\b.*$/gm) ?? []);
		const own = builds(Object.keys(STEPS).flatMap(blocks));
		expect(own.length).toBeGreaterThan(6);
		expect(
			own.filter((build) => !build.includes("--file bencher.Dockerfile")),
		).toEqual([]);
		const guides = builds(
			samples.filter(({ file }) => file.includes("/docs-how-to/")),
		);
		expect(guides.length).toBeGreaterThan(1);
		expect(guides.filter((build) => build.includes("--file"))).toEqual([]);
	});

	// Kills a code line that reads or forwards a credential, which puts a plugin on hold.
	test("read no secret in a code block of the skill", () => {
		expect(
			samples
				.filter(
					({ file, code }) =>
						file.startsWith(SKILL) &&
						/secrets\.|github\.token|\$\{?(?:BENCHER_API_KEY|GITLAB_ACCESS_TOKEN)\b/.test(
							code,
						),
				)
				.map(({ file }) => file),
		).toEqual([]);
	});

	// Kills a heading that a file sends the agent to and a guide no longer has, and a sample there
	// with another name than the one that the file says to replace.
	test("lead to samples of the guides that name the example project alone", () => {
		const HEADINGS = {
			"github-actions": [],
			"gitlab-ci-cd": ["Target Branch", "Merge Requests"],
			circleci: ["Base Branch", "Pull Requests"],
			buildkite: ["Base Branch", "Pull Requests"],
		};
		const linked = Object.keys(STEPS).map(skillText).join("\n");
		const guideText = (guide: string) =>
			pages
				.filter(
					({ file }) =>
						file.includes(`/docs-how-to/${guide}/en/`) ||
						file.endsWith(`/docs-guides/en/${guide}.mdx`),
				)
				.map(({ text }) => text)
				.join("\n");
		for (const [guide, headings] of Object.entries(HEADINGS)) {
			expect(linked).toContain(`https://bencher.dev/docs/guides/${guide}/`);
			for (const heading of headings) {
				expect(guideText(guide), guide).toMatch(
					new RegExp(`^##+ ${heading}$`, "m"),
				);
			}
			const projects = samples
				.filter(({ file }) => file.includes(`/docs-how-to/${guide}/`))
				.flatMap(({ code }) =>
					[...code.matchAll(/--project (\S+)/g)].map(([, name]) => name),
				);
			expect(new Set(projects), guide).toEqual(new Set([SAMPLE_PROJECT]));
		}
		const links = [
			...linked.matchAll(
				/https:\/\/bencher\.dev\/docs\/guides\/([\w-]+)\/#([\w-]+)/g,
			),
		];
		expect(links.length).toBeGreaterThan(1);
		expect(
			links
				.filter(
					([, guide = "", anchor = ""]) =>
						!anchorsOf(guideText(guide)).has(anchor),
				)
				.map(([link]) => link),
		).toEqual([]);
	});
});
