import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { orderedHarnesses } from "./harnesses/harnesses";

const REPO = new URL("../../../../../", import.meta.url);
const ROOTS = [
	"services/console/src/content/",
	"services/console/src/chunks/",
	"plugins/bencher/skills/",
];
/** A docs page or a skill; a published post keeps its samples. */
const DOCS = /^(?:content|chunks)\/(?:docs-|general|onboard)|^skills\//;

/** Each code block a reader can copy, by the file it is in. */
const samples = ROOTS.flatMap((root) => {
	const dir = new URL(root, REPO);
	const name = root.split("/").at(-2);
	return readdirSync(fileURLToPath(dir), { recursive: true })
		.map(String)
		.filter((file) => /\.mdx?$/.test(file) && DOCS.test(`${name}/${file}`))
		.flatMap((file) =>
			[
				...readFileSync(new URL(file, dir), "utf8").matchAll(
					/^[ \t]*```(\w*)[^\n]*\n([\s\S]*?)^[ \t]*```/gm,
				),
			].map(([, language = "", code = ""]) => ({
				file: `${root}${file}`,
				language,
				code,
			})),
		);
});

describe("the samples a reader copies", () => {
	test("are found", () => {
		expect(samples.length).toBeGreaterThan(100);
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
