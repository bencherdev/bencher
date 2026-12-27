import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ofMeasures } from "../explore/testing";
import type { Read } from "./document";
import repository from "./document.json";
import { PROJECTS } from "./projects";

// The daily job, `npm run explore -- --cloud`, against stored answers.

const SECRETS = {
	GH_TOKEN: "gh",
	BENCHER_API_KEY: "bencher_user_key",
	CLOUDFLARE_ACCOUNT_ID: "acme",
	CLOUDFLARE_API_TOKEN: "cf",
};

let wrote: string[];
let asked: string[];
let said: string[];

/** Runs the job over `last`, with a Bencher that answers with `perf`. */
const job = async (
	last: string | undefined,
	perf: (url: string) => Response,
) => {
	vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
		asked.push(input);
		if (input.includes("/values/")) {
			if (init?.method === "PUT") {
				wrote.push(String(init.body));
				return Response.json({ success: true });
			}
			return new Response(last ?? "", {
				status: last === undefined ? 404 : 200,
			});
		}
		if (input.includes("/storage/kv/namespaces")) {
			return Response.json({ result: [{ id: "1", title: "console-explore" }] });
		}
		if (input === "https://api.github.com/graphql") {
			const { query } = JSON.parse(String(init?.body));
			return Response.json({
				data: Object.fromEntries(
					[...query.matchAll(/(r\d+): repository/g)].map(([, field]) => [
						field,
						{
							stargazerCount: 1,
							description: "",
							primaryLanguage: null,
							repositoryTopics: { nodes: [] },
							workflows: {
								entries: [
									{ name: "a.yml", object: { text: "run: bencher run" } },
								],
							},
						},
					]),
				),
			});
		}
		return input.includes("/perf")
			? perf(input)
			: Response.json({ total: 5, runs: [{ end_time: Date.now() }] });
	});
	await import("./main");
};

const refused = () => new Response("", { status: 503 });
/** A plot of 1 line, with a point for each value. */
const plotOf = (...values: number[]) =>
	Response.json(
		ofMeasures({
			window: { start_time: 0, end_time: 9_000, clamped: false },
			total: 1,
			points: {
				x: values.map((_, index) => index * 1_000),
				report: values.map((_, index) => index),
			},
			reports: values.map((_, index) => ({
				uuid: `r${index}`,
				version: index,
			})),
			branches: [{ uuid: "b", name: "main", slug: "main", head: "h" }],
			testbeds: [{ uuid: "t", name: "linux", slug: "linux" }],
			benchmarks: [{ uuid: "k", name: "read", slug: "read" }],
			variants: [{ uuid: "v", benchmark: 0, parameters: {} }],
			measures: [{ uuid: "m", name: "Latency", slug: "latency", units: "ns" }],
			models: [],
			lines: [
				{
					branch: 0,
					testbed: 0,
					benchmark: 0,
					variant: 0,
					measure: 0,
					metric: "value",
					series: { y: values, alerts: [] },
				},
			],
		}),
	);

const argv = [...process.argv];
beforeEach(() => {
	wrote = [];
	asked = [];
	said = [];
	vi.resetModules();
	process.argv = [...argv, "--cloud"];
	for (const [name, value] of Object.entries(SECRETS)) {
		vi.stubEnv(name, value);
	}
	for (const level of ["log", "warn", "error"] as const) {
		vi.spyOn(console, level).mockImplementation((line) => {
			said.push(String(line));
		});
	}
});
afterEach(() => {
	process.argv = argv;
	process.exitCode = undefined;
	vi.unstubAllEnvs();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

// Kills a job that passes, or half works, with a secret left out.
test.each(Object.keys(SECRETS))(
	"without %s, the job asks for nothing and names it",
	async (name) => {
		vi.stubEnv(name, "");
		await expect(job(undefined, refused)).rejects.toThrow(`Set ${name}`);
		expect(asked).toEqual([]);
	},
);

// Kills a job that writes nothing when Bencher does not answer, that starts from
// nothing before the first write, and that passes with no project read.
test("a project that does not answer keeps its data, and the job fails after its write", async () => {
	await job(undefined, refused);
	expect(wrote).toHaveLength(1);
	expect(JSON.parse(wrote[0] ?? "")).toEqual(repository);
	expect(process.exitCode).toBe(1);
	expect(said.join("\n")).toContain(`${PROJECTS[0]?.slug} keeps what it had`);
});

// Kills a job that writes over the last document although too many projects left it.
test("a refresh that loses too many projects writes nothing, and says why", async () => {
	await expect(job(JSON.stringify(repository), () => plotOf())).rejects.toThrow(
		"The document is not written",
	);
	expect(wrote).toEqual([]);
	expect(said.join("\n")).toContain(`${PROJECTS[0]?.slug} is off the page`);
});

// Kills a job that passes when a project left the page, with no one told.
test("a project that left is named, and the job fails after its write", async () => {
	const [gone, ...rest] = repository.projects;
	await job(JSON.stringify(repository), (url) =>
		url.includes(`/projects/${gone?.slug}/`) ? plotOf(1) : plotOf(1, 2),
	);
	expect(
		JSON.parse(wrote[0] ?? "").projects.map(({ slug }: Read) => slug),
	).toEqual(rest.map(({ slug }) => slug));
	expect(said.join("\n")).toContain(`${gone?.slug} is off the page`);
	expect(said.join("\n")).not.toContain("keeps what it had");
	expect(process.exitCode).toBe(1);
});
