import { describe, expect, test } from "vitest";
import type { JsonConsolePerf } from "../../types/bencher";
import { ofMeasures } from "../explore/testing";
import { perfSearch } from "../explore/request";
import { decodeQuery } from "../query/query";
import {
	type ExploreDocument,
	MAX_POINTS,
	type Read,
	readDocument,
} from "./document";
import type { Project } from "./projects";
import { refresh } from "./refresh";

const NOW = Date.UTC(2026, 11, 26);
const DAY = 86_400_000;
const KEY = "bencher_user_key";

const uuid = (n: number) =>
	`00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;

const project = (slug: string, more: Partial<Project> = {}): Project => ({
	slug,
	repository: `owner/${slug}`,
	category: "Libraries",
	title: "Read time",
	query: `?branches=${uuid(1)}&testbeds=${uuid(2)}&benchmarks=${uuid(3)},${uuid(4)},${uuid(5)}&measures=${uuid(6)}&metrics=value&window=12w`,
	picture: { file: `${slug}.webp` },
	...more,
});

/** What an earlier refresh read of a project. */
const earlier = (slug: string): Read => ({
	slug,
	stars: 7,
	description: "As it was",
	language: "Rust",
	topics: ["old"],
	runs: 3,
	lastRun: 1_700_000_000,
	plot: {
		title: "An old plot",
		query: "?old",
		lines: [{ name: "old", slot: 1, points: [[1_700_000_000, 1]] }],
	},
});

/** The plot of 3 benchmarks, the second with no point, over `days` days. */
const perfOf = (days: number, value = (day: number) => 100 + day) =>
	ofMeasures({
		window: { start_time: NOW - 84 * DAY, end_time: NOW, clamped: false },
		total: 3,
		points: {
			x: Array.from({ length: days }, (_, day) => NOW - (days - day) * DAY),
			report: Array.from({ length: days }, (_, day) => day),
		},
		reports: Array.from({ length: days }, (_, day) => ({
			uuid: uuid(100 + day),
			version: day,
		})),
		branches: [{ uuid: uuid(1), name: "main", slug: "main", head: uuid(7) }],
		testbeds: [{ uuid: uuid(2), name: "linux", slug: "linux" }],
		benchmarks: [3, 4, 5].map((n) => ({
			uuid: uuid(n),
			name: `read/${n}`,
			slug: `read-${n}`,
		})),
		variants: [0, 1, 2].map((benchmark) => ({
			uuid: uuid(10 + benchmark),
			benchmark,
			parameters: {},
		})),
		measures: [
			{
				uuid: uuid(6),
				name: "Latency",
				slug: "latency",
				units: "nanoseconds (ns)",
			},
		],
		models: [],
		lines: [0, 1, 2].map((benchmark) => ({
			branch: 0,
			testbed: 0,
			benchmark,
			variant: benchmark,
			measure: 0,
			metric: "value",
			series: {
				y: Array.from({ length: days }, (_, day) =>
					benchmark === 1 ? null : value(day),
				),
				alerts: [],
			},
		})),
	});

const RUNS = {
	total: 1_234,
	runs: [{ start_time: NOW - 2 * DAY, end_time: NOW - DAY / 2 }],
};
const REPOSITORY = {
	stargazerCount: 4_321,
	description: "Reads files",
	primaryLanguage: { name: "Zig" },
	repositoryTopics: { nodes: [{ topic: { name: "files" } }] },
};

interface Answers {
	github?: (slug: string) => unknown;
	/** An answer, or the status of a refusal. */
	perf?: (slug: string) => JsonConsolePerf | number;
	runs?: (slug: string) => unknown;
}

/** GitHub and the API, whose `answers` are for the projects in `of` alone. */
const services = (
	projects: Project[],
	answers: Answers = {},
	of = projects.map(({ slug }) => slug),
) => {
	const asked: { url: string; authorization: string | null }[] = [];
	const given = (from: keyof Answers, slug: string, usual: unknown) => {
		const answer = of.includes(slug) ? answers[from] : undefined;
		return answer ? answer(slug) : usual;
	};
	const answer = async (input: RequestInfo | URL, init?: RequestInit) => {
		const url = String(input);
		asked.push({
			url,
			authorization: new Headers(init?.headers).get("authorization"),
		});
		if (url === "https://api.github.com/graphql") {
			return Response.json({
				data: Object.fromEntries(
					projects.map(({ slug }, index) => [
						`r${index}`,
						given("github", slug, REPOSITORY),
					]),
				),
			});
		}
		const [, slug = "", read] =
			/\/v0\/console\/projects\/([^/]+)\/(perf|runs)\?/.exec(url) ?? [];
		const body =
			read === "runs"
				? given("runs", slug, RUNS)
				: given("perf", slug, perfOf(3));
		return typeof body === "number"
			? new Response("", { status: body })
			: Response.json(body);
	};
	return {
		asked,
		sources: {
			fetch: answer as typeof fetch,
			githubToken: "gh",
			bencherKey: KEY,
			now: NOW,
		},
	};
};

const documentOf = (...projects: Read[]): ExploreDocument => ({ projects });

describe("refresh", () => {
	// Kills a card whose stars, runs, or last run come from another project or
	// field, a line that loses its point, its order, or the color that the public
	// plot gives it past a line with no point, and a last run in milliseconds.
	test("reads each project from GitHub and Bencher", async () => {
		const projects = [project("reader"), project("writer")];
		const { sources } = services(projects, {
			github: (slug) => ({
				...REPOSITORY,
				stargazerCount: slug === "reader" ? 10 : 11,
			}),
		});
		const { document, failures } = await refresh(
			projects,
			documentOf(earlier("reader")),
			sources,
		);
		expect(failures).toEqual([]);
		expect(document.projects.map(({ slug, stars }) => [slug, stars])).toEqual([
			["reader", 10],
			["writer", 11],
		]);
		const [reader] = document.projects;
		const points = [3, 2, 1].map((ago, day) => [
			(NOW - ago * DAY) / 1_000,
			100 + day,
		]);
		expect(reader).toEqual({
			slug: "reader",
			stars: 10,
			description: "Reads files",
			language: "Zig",
			topics: ["files"],
			runs: 1_234,
			lastRun: (NOW - DAY / 2) / 1_000,
			plot: {
				title: "Read time",
				query: projects[0]?.query,
				lines: [
					{ name: "3", slot: 1, points },
					{ name: "5", slot: 3, points },
				],
			},
		});
	});

	// Kills a last run that is as old as the commit that a project benchmarks
	// again and again, and one that misses a later report of an older commit.
	test.each([
		["the end of the newest run", NOW - DAY / 2, NOW - DAY / 2],
		["a newer point of the plot", NOW - 9 * DAY, NOW - DAY],
	])("the last run is %s", async (_, end_time, lastRun) => {
		const projects = [project("reader")];
		const { sources } = services(projects, {
			runs: () => ({
				total: 1,
				runs: [{ start_time: NOW - 900 * DAY, end_time }],
			}),
		});
		const { document } = await refresh(projects, documentOf(), sources);
		expect(document.projects[0]?.lastRun).toBe(lastRun / 1_000);
	});

	// Kills a refresh that reads anything but the plot that the card's link asks
	// for, or that reads it signed in, which can hold what a visitor cannot open.
	test("reads the plot of the card's link as a signed out reader", async () => {
		const projects = [project("reader")];
		const { asked, sources } = services(projects);
		const { document } = await refresh(projects, documentOf(), sources);
		const link = document.projects[0]?.plot.query ?? "";
		const signedIn = (part: string) =>
			asked
				.filter(({ url }) => url.includes(part))
				.map(({ url, authorization }) => [
					url.slice(url.indexOf(part)),
					authorization,
				]);
		expect(signedIn("/perf?")).toEqual([
			[`/perf${perfSearch(decodeQuery(link), NOW)}`, null],
		]);
		expect(signedIn("/runs?")).toEqual([["/runs?per_page=1", `Bearer ${KEY}`]]);
	});

	// Kills a spike lost on the way from the API's answer to the card.
	test("keeps a spike of a long line", async () => {
		const projects = [project("reader")];
		const { sources } = services(projects, {
			perf: () => perfOf(500, (day) => (day === 251 ? 9_000 : 100)),
		});
		const { document } = await refresh(projects, documentOf(), sources);
		const [line] = document.projects[0]?.plot.lines ?? [];
		expect(line?.points.length).toBeLessThanOrEqual(MAX_POINTS);
		expect(line?.points.map(([, value]) => value)).toContain(9_000);
	});

	// Kills a refresh that drops a project which did not answer, that mixes its
	// new and old data, that stops at the first failure, that fails silently, and
	// that writes an answer of another shape.
	test.each([
		["GitHub has no such repository", { github: () => null }],
		[
			"GitHub gives no number of stars",
			{ github: () => ({ ...REPOSITORY, stargazerCount: null }) },
		],
		["the plot answers 503", { perf: () => 503 }],
		["the plot has no point", { perf: () => perfOf(0) }],
		["the runs answer 401", { runs: () => 401 }],
		["the project has no runs", { runs: () => ({ total: 0, runs: [] }) }],
	] satisfies [string, Answers][])(
		"when %s, the project keeps its last data and is named",
		async (_, answers) => {
			const projects = [
				project("reader"),
				project("writer"),
				project("newcomer"),
			];
			const { sources } = services(projects, answers, ["writer", "newcomer"]);
			const { document, failures } = await refresh(
				projects,
				documentOf(earlier("reader"), earlier("writer")),
				sources,
			);
			expect(failures.map(({ slug }) => slug).sort()).toEqual([
				"newcomer",
				"writer",
			]);
			expect(document.projects.map(({ slug, stars }) => [slug, stars])).toEqual(
				[
					["reader", 4_321],
					["writer", 7],
				],
			);
			expect(document.projects[1]).toEqual(earlier("writer"));
		},
	);

	// Kills a refresh that asks for the runs with no key, which the API refuses,
	// that writes a project with no runs, that keeps the rest of the old data with
	// them, or whose last run is older than its plot or its last document.
	test("with no key, a project keeps its runs, and a new one has no card yet", async () => {
		const projects = ["reader", "writer", "newcomer"].map((slug) =>
			project(slug),
		);
		const lastRun = (NOW - DAY / 2) / 1_000;
		const { asked, sources } = services(projects);
		const { document, failures } = await refresh(
			projects,
			documentOf(earlier("reader"), { ...earlier("writer"), lastRun }),
			{ ...sources, bencherKey: undefined },
		);
		expect(asked.filter(({ url }) => url.includes("/runs"))).toEqual([]);
		expect(document.projects).toEqual([
			expect.objectContaining({
				slug: "reader",
				stars: 4_321,
				runs: 3,
				lastRun: (NOW - DAY) / 1_000,
			}),
			expect.objectContaining({ slug: "writer", runs: 3, lastRun }),
		]);
		expect(failures.map(({ slug }) => slug)).toEqual(["newcomer"]);
	});

	// Kills a reason that quotes another error: Node's, for a token that breaks a
	// header, holds the header and so the token.
	test("a malformed token is in no reason", async () => {
		const projects = [project("reader")];
		const broken = "s3cret\nt0ken";
		expect(() => new Headers({ Authorization: `Bearer ${broken}` })).toThrow(
			/s3cret/,
		);
		const { sources } = services(projects);
		for (const token of [{ githubToken: broken }, { bencherKey: broken }]) {
			const { failures } = await refresh(projects, documentOf(), {
				...sources,
				...token,
			});
			expect(failures.map(({ slug }) => slug)).toEqual(["reader"]);
			expect(JSON.stringify(failures)).not.toMatch(/s3cret|t0ken/);
		}
	});

	// Kills an emoji, a shortcode, or a stray space left in a description, and a
	// path or a time taken for a shortcode.
	test.each([
		["📦 Fast 👩🏽‍💻 middleware ❤️ 🇩🇪 ", "Fast middleware"],
		[":rocket: Sends\u00a0it  :sparkles:", "Sends it"],
		["Parses std::vec::Vec at 10:30:00", "Parses std::vec::Vec at 10:30:00"],
	])("reads the description %j as %j", async (description, read) => {
		const projects = [project("reader")];
		const { sources } = services(projects, {
			github: () => ({ ...REPOSITORY, description }),
		});
		const { document } = await refresh(projects, documentOf(), sources);
		expect(document.projects[0]?.description).toBe(read);
	});

	// Kills a line that leaves a card unsaid, one that fails its project, and a
	// warning for a plot that the list changed or that kept its lines.
	test("names a project whose plot lost a line", async () => {
		const projects = ["fewer", "same", "changed"].map((slug) => project(slug));
		const { sources } = services(projects);
		const had = (slug: string, lines: number, query: string): Read => {
			const read = earlier(slug);
			const [line] = read.plot.lines;
			return {
				...read,
				plot: { ...read.plot, query, lines: Array(lines).fill(line) },
			};
		};
		const query = projects[0]?.query ?? "";
		const { document, failures, warnings } = await refresh(
			projects,
			documentOf(
				had("fewer", 3, query),
				had("same", 2, query),
				had("changed", 3, "?old"),
			),
			sources,
		);
		expect(warnings.map(({ slug }) => slug)).toEqual(["fewer"]);
		expect(failures).toEqual([]);
		expect(document.projects[0]?.plot.lines).toHaveLength(2);
	});

	// Kills a project that stays after the list drops it, and a mirror's
	// description over the list's own.
	test("follows the list", async () => {
		const projects = [project("reader", { description: "Reads every file" })];
		const { sources } = services(projects);
		const { document } = await refresh(
			projects,
			documentOf(earlier("reader"), earlier("gone")),
			sources,
		);
		expect(
			document.projects.map(({ slug, description }) => [slug, description]),
		).toEqual([["reader", "Reads every file"]]);
	});
});

// Kills a refresh that a missing, cut, or older document stops.
test("a document that cannot be read is no document", () => {
	for (const text of [undefined, "", '{"projects":[', '{"projects":[{}]}']) {
		expect(readDocument(text)).toBeUndefined();
	}
	const document = documentOf(earlier("reader"));
	expect(readDocument(JSON.stringify(document))).toEqual(document);
});
