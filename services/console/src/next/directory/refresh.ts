import type { JsonConsolePerf, JsonConsoleRuns } from "../../types/bencher";
import { BENCHER_CLOUD_API_URL } from "../../util/ext";
import { plotData } from "../explore/data";
import { perfSearch } from "../explore/request";
import { withThrough } from "../plot/iterations";
import { lineNames } from "../plot/key";
import { lineStyles } from "../plot/series";
import { decodeQuery } from "../query/query";
import { type ExploreDocument, type Point, READ, type Read } from "./document";
import { thinned } from "./points";
import type { Project } from "./projects";

export interface Sources {
	fetch: typeof fetch;
	/** Reads the repositories on GitHub. */
	githubToken: string;
	/** Reads the runs, which the API gives to a signed in reader alone; without it, each project keeps the runs it had. */
	bencherKey: string | undefined;
	/** The time, in milliseconds, at which each plot's window ends. */
	now: number;
}

export interface Refreshed {
	document: ExploreDocument;
	/** Each project that did not answer: it keeps what `previous` has of it. */
	failures: Notice[];
	/** Each project whose plot lost a line since `previous`. */
	warnings: Notice[];
}

interface Notice {
	slug: string;
	reason: string;
}

/**
 * A failure in words of this module's own. Only its message is ever a reason:
 * another error's can quote a request's header, and so its token.
 */
class Unread extends Error {}

const reasonOf = (error: unknown) => {
	if (error instanceof Unread) {
		return error.message;
	}
	return error instanceof Error ? error.name : "Unknown error";
};

/** The projects that the API is asked about at once. */
const AT_ONCE = 4;
const TIMEOUT = 60_000;

/** Reads each project anew, over what the last refresh read. */
export const refresh = async (
	projects: readonly Project[],
	previous: ExploreDocument,
	sources: Sources,
): Promise<Refreshed> => {
	const had = new Map(previous.projects.map((read) => [read.slug, read]));
	const github = readGitHub(projects, sources);
	const failures: Notice[] = [];
	const warnings: Notice[] = [];
	const readProject = async (project: Project): Promise<Read[]> => {
		const { slug, title, query } = project;
		const last = had.get(slug);
		try {
			const [repository, lines, runs] = await Promise.all([
				github.then((read) => read(project)),
				readLines(project, sources),
				readRuns(project, last, sources),
			]);
			// The runs sort by their first report, so the newest can miss a later
			// report of an older commit.
			const lastRun = Math.max(
				runs.lastRun,
				...lines.flatMap(({ points }) => points.map(([time]) => time)),
			);
			const { data, error } = READ.safeParse({
				slug,
				...repository,
				...runs,
				lastRun,
				plot: { title, query, lines },
			});
			if (!data) {
				const fields = error.issues.map(({ path }) => path.join("."));
				throw new Unread(`Not as expected: ${fields.join(", ")}`);
			}
			// A list that asks for another plot changes its lines on purpose.
			const before = last?.plot.query === query ? last.plot.lines.length : 0;
			if (lines.length < before) {
				warnings.push({
					slug,
					reason: `${lines.length} lines have a point, where ${before} had`,
				});
			}
			return [data];
		} catch (error) {
			failures.push({ slug, reason: reasonOf(error) });
			return last ? [last] : [];
		}
	};
	const read: Read[][] = [];
	const waiting = projects.entries();
	await Promise.all(
		Array.from({ length: AT_ONCE }, async () => {
			for (const [index, project] of waiting) {
				read[index] = await readProject(project);
			}
		}),
	);
	return { document: { projects: read.flat() }, failures, warnings };
};

type Repository = Pick<Read, "stars" | "description" | "language" | "topics">;

/** Every repository in 1 request, then each by its project. */
const readGitHub = async (
	projects: readonly Project[],
	{ fetch, githubToken }: Sources,
): Promise<(project: Project) => Repository> => {
	const fields = projects.map(({ repository }, index) => {
		const [owner, name] = repository.split("/");
		return `r${index}: repository(owner: "${owner}", name: "${name}") {
			stargazerCount
			description
			primaryLanguage { name }
			repositoryTopics(first: 20) { nodes { topic { name } } }
		}`;
	});
	const { data } = await answerOf<{
		data?: Record<string, GitHubRepository | null>;
	}>(fetch, "https://api.github.com/graphql", {
		method: "POST",
		headers: { Authorization: `Bearer ${githubToken}` },
		body: JSON.stringify({ query: `{ ${fields.join("\n")} }` }),
	});
	return ({ repository, description }) => {
		const at = projects.findIndex((each) => each.repository === repository);
		const found = data?.[`r${at}`];
		if (!found) {
			throw new Unread(`GitHub did not give ${repository}`);
		}
		return {
			stars: found.stargazerCount,
			description: description ?? plain(found.description ?? ""),
			language: found.primaryLanguage?.name ?? "",
			topics: found.repositoryTopics.nodes.map(({ topic }) => topic.name),
		};
	};
};

interface GitHubRepository {
	stargazerCount: number;
	description: string | null;
	primaryLanguage: { name: string } | null;
	repositoryTopics: { nodes: { topic: { name: string } }[] };
}

/** A description without its emoji and `:shortcodes:`, its words 1 space apart. */
const plain = (description: string) =>
	description
		.replace(/(?<![\w:]):[a-z0-9_+-]+:(?![\w:])/g, "")
		.replace(
			/\p{Extended_Pictographic}|\p{Emoji_Modifier}|\p{Regional_Indicator}|\u{fe0f}|\u{200d}/gu,
			"",
		)
		.replace(/\s+/g, " ")
		.trim();

/** The lines that a signed out reader of the public plot sees, each with its color and its name there. */
const readLines = async (
	{ slug, query }: Project,
	{ fetch, now }: Sources,
): Promise<Read["plot"]["lines"]> => {
	const perf = await answerOf<JsonConsolePerf>(
		fetch,
		`${projectUrl(slug)}/perf${perfSearch(decodeQuery(query), now)}`,
	);
	const { x, lines, measures } = withThrough(plotData(perf));
	const { names } = lineNames(lines, measures);
	const styles = lineStyles(lines, "single");
	const drawn = lines.flatMap(({ y, through }, index) => {
		const points = (through ?? y).flatMap((value, at): Point[] =>
			value === null ? [] : [[inSeconds(x[at] as number), rounded(value)]],
		);
		return points.length === 0
			? []
			: [
					{
						name: names[index]?.text ?? "",
						slot: styles[index]?.slot ?? 1,
						points: thinned(points),
					},
				];
	});
	if (drawn.length === 0) {
		throw new Unread("No line of its plot has a point");
	}
	return drawn;
};

/** The number of runs that the Runs page counts, and when the last report of the newest ended. */
const readRuns = async (
	{ slug }: Project,
	last: Read | undefined,
	{ fetch, bencherKey }: Sources,
): Promise<Pick<Read, "runs" | "lastRun">> => {
	if (bencherKey === undefined) {
		if (!last) {
			throw new Unread("Only a signed in reader can read its runs");
		}
		return { runs: last.runs, lastRun: last.lastRun };
	}
	const { total, runs } = await answerOf<JsonConsoleRuns>(
		fetch,
		`${projectUrl(slug)}/runs?per_page=1`,
		{ headers: { Authorization: `Bearer ${bencherKey}` } },
	);
	const [newest] = runs;
	if (!newest) {
		throw new Unread("It has no runs");
	}
	return { runs: total, lastRun: inSeconds(newest.end_time) };
};

const projectUrl = (slug: string) =>
	`${BENCHER_CLOUD_API_URL}/v0/console/projects/${slug}`;

/** What a request answers with; a refusal is an error. */
const answerOf = async <T>(
	fetch: Sources["fetch"],
	url: string,
	init: RequestInit = {},
): Promise<T> => {
	const { pathname } = new URL(url);
	try {
		const response = await fetch(url, {
			...init,
			signal: AbortSignal.timeout(TIMEOUT),
		});
		if (!response.ok) {
			throw new Unread(`${pathname} answered ${response.status}`);
		}
		return await response.json();
	} catch (error) {
		throw error instanceof Unread
			? error
			: new Unread(`${pathname} did not answer: ${reasonOf(error)}`);
	}
};

const inSeconds = (milliseconds: number) => Math.round(milliseconds / 1_000);

/** A value to 5 digits, finer than a card can show. */
const rounded = (value: number) => Number(value.toPrecision(5));
