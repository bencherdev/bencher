// Writes to a CI job's summary which tests failed, which passed only on a retry, and which were the slowest.
// `node summary.js <nextest|vitest|playwright> <report>`
// Cargo Test runs it with the Node of the machine and without `node_modules`, so it imports only what Node has.
import { appendFileSync, existsSync, readFileSync } from "node:fs";
import { relative } from "node:path";

/** How many of the slowest tests a summary lists. */
const SLOWEST = 15;
/** How many other tests it lists: GitHub drops a summary of more than 1 MiB, which a run where every test fails could reach. */
const LISTED = 100;
const LONGEST_NAME = 300;

const ENTITIES = { lt: "<", gt: ">", quot: '"', apos: "'", amp: "&" };

/** nextest's JUnit report, which escapes every `<` and `>` that is not a tag's own. */
const nextest = (report) => {
	const run = { seconds: 0, tests: [] };
	for (const [, tag, rest] of report.matchAll(/<(\w+)([^>]*)>/g)) {
		const attributes = Object.fromEntries(
			Array.from(rest.matchAll(/(\w+)="([^"]*)"/g), ([, name, value]) => [
				name,
				value.replace(/&(\w+);/g, (entity, key) => ENTITIES[key] ?? entity),
			]),
		);
		const seconds = Number(attributes.time ?? 0);
		const test = run.tests.at(-1);
		switch (tag) {
			case "testsuites":
				run.seconds = seconds;
				break;
			case "testcase":
				run.tests.push({
					name: `${attributes.classname} ${attributes.name}`,
					seconds,
				});
				break;
			case "failure":
			case "error":
				test.failed = true;
				break;
			// A try before the last one of a test that passed, or after the first one of a test that failed.
			case "flakyFailure":
			case "flakyError":
				test.retried = true;
				test.seconds += seconds;
				break;
			case "rerunFailure":
			case "rerunError":
				test.seconds += seconds;
				break;
		}
	}
	return run;
};

/** Vitest's JSON report, its files named from the working directory. */
const vitest = (report) => {
	const { startTime, testResults } = JSON.parse(report);
	const ended = testResults.map(({ endTime }) => endTime);
	return {
		seconds: (Math.max(startTime, ...ended) - startTime) / 1000,
		tests: testResults.flatMap(({ name, status, assertionResults }) => {
			const file = relative(process.cwd(), name);
			const tests = assertionResults
				.filter(({ status }) => status === "passed" || status === "failed")
				.map(({ ancestorTitles, title, status, duration = 0 }) => ({
					name: [file, ...ancestorTitles, title].join(" > "),
					seconds: duration / 1000,
					failed: status === "failed",
				}));
			// A file that does not load, or whose hook fails, has no failed test.
			return status === "failed" && !tests.some(({ failed }) => failed)
				? [...tests, { name: file, seconds: 0, failed: true }]
				: tests;
		}),
	};
};

/** Playwright's JSON report. */
const playwright = (report) => {
	const { stats, suites } = JSON.parse(report);
	const read = (suite, titles) => [
		...suite.specs.flatMap(({ title, tests }) =>
			tests
				.filter(({ status }) => status !== "skipped")
				.map(({ status, results }) => ({
					name: [...titles, title].join(" > "),
					seconds: sum(results.map(({ duration }) => duration)) / 1000,
					failed: status === "unexpected",
				})),
		),
		...(suite.suites ?? []).flatMap((inner) =>
			read(inner, [...titles, inner.title]),
		),
	];
	return {
		seconds: stats.duration / 1000,
		tests: suites.flatMap((file) => read(file, [file.title])),
	};
};

const sum = (numbers) => numbers.reduce((total, number) => total + number, 0);

/** A name on 1 line with no character that hides or turns the text, since a pull request from a fork writes it. */
const line = (name) =>
	name
		.replace(/[\s\p{Cc}\p{Cf}]+/gu, " ")
		.trim()
		.slice(0, LONGEST_NAME);

/** A name as HTML. Markdown reads nothing in an HTML block before a blank line, which `line` leaves none of. */
const code = (name) =>
	`<code>${line(name).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")}</code>`;

const list = (title, tests) =>
	tests.length === 0
		? []
		: [
				`### ${title}: ${tests.length}`,
				"",
				"<ul>",
				...tests.slice(0, LISTED).map(({ name }) => `<li>${code(name)}</li>`),
				...(tests.length > LISTED
					? [`<li>and ${tests.length - LISTED} more</li>`]
					: []),
				"</ul>",
				"",
			];

const TOOLS = { nextest, vitest, playwright };

const [, , tool, path] = process.argv;
if (existsSync(path)) {
	const { seconds, tests } = TOOLS[tool](readFileSync(path, "utf8"));
	const retried = tests.filter((test) => test.retried);
	for (const { name } of retried) {
		// A workflow command reads `%0A` as a new line.
		const escaped = line(name).replace(/%/g, "%25");
		console.log(`::warning::Passed only on a retry: ${escaped}`);
	}
	const slowest = tests
		.toSorted((a, b) => b.seconds - a.seconds)
		.slice(0, SLOWEST);
	const summary = [
		...list(
			"Failed",
			tests.filter((test) => test.failed),
		),
		...list("Passed only on a retry", retried),
		"### Slowest tests",
		"",
		`The whole run took ${seconds.toFixed(1)} s.`,
		"",
		"<table>",
		"<tr><th>Seconds</th><th>Test</th></tr>",
		...slowest.map(
			({ name, seconds }) =>
				`<tr><td>${seconds.toFixed(1)}</td><td>${code(name)}</td></tr>`,
		),
		"</table>",
		"",
	];
	appendFileSync(process.env.GITHUB_STEP_SUMMARY, summary.join("\n"));
	console.log(`Wrote the summary of ${tests.length} tests.`);
} else {
	// A run that does not build writes none, so this is no warning.
	console.log(`Found no report at ${path}`);
}
