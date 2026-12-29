import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { adapterCommand } from "../../components/adapter/name";
import { Language } from "../../i18n/ui";
import { recommendedBoundary } from "../thresholds/boundary";
import { SAMPLE_PROJECT } from "./build/code.mjs";
import { orderedHarnesses } from "./harnesses/harnesses";
import { apiGroups, openapiOperation, requestExample } from "./reference/api";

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
		const uses = samples
			.filter(({ language }) => /^ya?ml$/.test(language))
			.flatMap(({ file, code }) =>
				jobsOf(code).flatMap((job) =>
					[...job.matchAll(NAME)].map(({ 0: name, index }) => ({
						file,
						apart:
							guarded(job) ||
							PREFIX.test(job.slice(0, index)) ||
							// CircleCI itself names a fork's branch `pull/<number>`.
							name.includes("CIRCLE_BRANCH"),
					})),
				),
			);
		const files = new Set(uses.map(({ file }) => file));
		for (const known of [
			"github-actions/pull-requests-fork-track-code.mdx",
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

	// Kills a CI job that sends results with no credential named, so its reader guesses the flag.
	// A skill names the key in its text, not in its samples.
	test("name the API key in each CI job that runs `bencher run`", () => {
		expect(
			samples
				.filter(
					({ file, language, code }) =>
						/^ya?ml$/.test(language) &&
						/\bbencher run\b/.test(code) &&
						!/--key\b|BENCHER_API_KEY/.test(
							file.startsWith("plugins/")
								? readFileSync(new URL(file, REPO), "utf8")
								: code,
						),
				)
				.map(({ file }) => file),
		).toEqual([]);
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
