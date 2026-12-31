import type { JsonConsolePerf, JsonConsoleRuns } from "../../types/bencher";
import { BENCHER_CLOUD_API_URL } from "../../util/ext";
import { plotData } from "../explore/data";
import { perfSearch } from "../explore/request";
import { withThrough } from "../plot/iterations";
import { lineNames } from "../plot/key";
import { lineStyles } from "../plot/series";
import { decodeQuery } from "../query/query";
import {
	type ExploreDocument,
	type Point,
	READ,
	type Read,
	readDocument,
} from "./document";
import { thinned } from "./points";
import type { Project } from "./projects";
import { answerOf, reasonOf, Unread } from "./request";
import { runsBencher } from "./workflows";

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
	/** Each project that stopped running Bencher, or whose plot is empty: it leaves the page until a refresh finds otherwise. */
	removed: Notice[];
	/** Each project that did not answer: it keeps what `previous` has of it. */
	failures: Notice[];
	/** Each project whose plot lost a line since `previous`. */
	warnings: Notice[];
}

interface Notice {
	slug: string;
	reason: string;
}

/** The projects that the API is asked about at once. */
const AT_ONCE = 4;
/** The repositories that 1 request asks for: GitHub gives up on a request that takes 10 seconds. */
const REPOSITORIES = 10;
/** The most listed projects that 1 refresh may take from the page. */
const MAX_LOST = 3;

const DAY = 86_400;
/** The days with no run after which a project whose workflows do not run Bencher leaves the page. */
const QUIET_DAYS = 7;
/** The same for a project that only its runs speak for. */
const EVIDENCE_QUIET_DAYS = 60;

/** Reads each project anew, over what the last refresh read. */
export const refresh = async (
	projects: readonly Project[],
	previous: ExploreDocument,
	sources: Sources,
): Promise<Refreshed> => {
	const had = new Map(previous.projects.map((read) => [read.slug, read]));
	const github = gitHubReader(projects, sources);
	const removed: Notice[] = [];
	const failures: Notice[] = [];
	const warnings: Notice[] = [];
	const readProject = async (project: Project): Promise<Read[]> => {
		const { slug, title, query } = project;
		const last = had.get(slug);
		try {
			const [{ bencher, ...repository }, lines, runs] = await Promise.all([
				github(project),
				readLines(project, sources),
				readRuns(project, last, sources),
			]);
			// The runs sort by their first report, so the newest can miss a later
			// report of an older commit.
			const lastRun = Math.max(
				runs.lastRun,
				...lines.flatMap(({ points }) => points.map(([time]) => time)),
			);
			const quiet =
				sources.bencherKey === undefined ? 0 : inSeconds(sources.now) - lastRun;
			const reason = removalOf(project, bencher, lines, quiet);
			if (reason) {
				removed.push({ slug, reason });
				return [];
			}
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
	return { document: { projects: read.flat() }, removed, failures, warnings };
};

/** Why a project leaves the page, if it does. */
const removalOf = (
	{ evidence }: Project,
	bencher: boolean,
	lines: Read["plot"]["lines"],
	/** How long ago its last run was, in seconds, or 0 where no key can read it. */
	quiet: number,
): string | undefined => {
	if (!lines.some(({ points }) => points.length > 1)) {
		return "No line of its plot has 2 points";
	}
	if (evidence === "runs") {
		return quiet >= EVIDENCE_QUIET_DAYS * DAY
			? `It had no run for ${EVIDENCE_QUIET_DAYS} days`
			: undefined;
	}
	return !bencher && quiet >= QUIET_DAYS * DAY
		? `None of its workflows runs Bencher, and it had no run for ${QUIET_DAYS} days`
		: undefined;
};

/**
 * Why a refresh must not take the place of the last document, if it must not:
 * the page could not draw it, or too many projects are gone at once. A project
 * that the list dropped is not one of them.
 */
export const faultOf = (
	text: string,
	previous: ExploreDocument,
	projects: readonly Project[],
): string | undefined => {
	const next = readDocument(text);
	if (!next) {
		return "It holds no project, or does not match its schema";
	}
	const kept = new Set(next.projects.map(({ slug }) => slug));
	const listed = new Set(projects.map(({ slug }) => slug));
	const lost = previous.projects
		.map(({ slug }) => slug)
		.filter((slug) => listed.has(slug) && !kept.has(slug));
	return lost.length > MAX_LOST
		? `It loses ${lost.length} projects at once: ${lost.join(", ")}`
		: undefined;
};

interface Repository
	extends Pick<Read, "stars" | "description" | "language" | "topics"> {
	/** Whether one of its workflows runs Bencher; false where the list says that only its runs can tell. */
	bencher: boolean;
}

/** Each project's repository, some to a request, which the first project to need it sends. */
const gitHubReader = (projects: readonly Project[], sources: Sources) => {
	const sent: ReturnType<typeof readGitHub>[] = [];
	return async (project: Project): Promise<Repository> => {
		const at = Math.floor(projects.indexOf(project) / REPOSITORIES);
		sent[at] ??= readGitHub(
			projects.slice(at * REPOSITORIES, (at + 1) * REPOSITORIES),
			sources,
		);
		return (await sent[at])(project);
	};
};

/** The repositories in 1 request, then each by its project. */
const readGitHub = async (
	projects: readonly Project[],
	{ fetch, githubToken }: Sources,
): Promise<(project: Project) => Repository> => {
	const fields = projects.map(({ repository, evidence }, index) => {
		const [owner, name] = repository.split("/");
		return `r${index}: repository(owner: "${owner}", name: "${name}") {
			stargazerCount
			description
			primaryLanguage { name }
			repositoryTopics(first: 20) { nodes { topic { name } } }
			${evidence === "runs" ? "" : WORKFLOWS}
		}`;
	});
	const { data } = await answerOf<{
		data?: Record<string, GitHubRepository | null>;
	}>(fetch, "https://api.github.com/graphql", {
		method: "POST",
		headers: { Authorization: `Bearer ${githubToken}` },
		body: JSON.stringify({ query: `{ ${fields.join("\n")} }` }),
	});
	return ({ repository, description, evidence }) => {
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
			bencher:
				evidence !== "runs" &&
				workflowsOf(repository, found.workflows).some(runsBencher),
		};
	};
};

const WORKFLOWS = `workflows: object(expression: "HEAD:.github/workflows") {
	... on Tree { entries { name object { ... on Blob { text isTruncated } } } }
}`;

/** The text of each workflow. With none, or with one in part, GitHub did not answer. */
const workflowsOf = (
	repository: string,
	workflows: GitHubRepository["workflows"],
): string[] => {
	const files = (workflows?.entries ?? []).filter(({ name }) =>
		/\.ya?ml$/.test(name),
	);
	const texts = files.flatMap(({ object }) =>
		typeof object?.text === "string" && !object.isTruncated
			? [object.text]
			: [],
	);
	if (texts.length === 0 || texts.length < files.length) {
		throw new Unread(`GitHub did not give the workflows of ${repository}`);
	}
	return texts;
};

interface GitHubRepository {
	stargazerCount: number;
	description: string | null;
	primaryLanguage: { name: string } | null;
	repositoryTopics: { nodes: { topic: { name: string } }[] };
	workflows?: {
		entries?: {
			name: string;
			object: { text?: string | null; isTruncated?: boolean } | null;
		}[];
	} | null;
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
	return lines.flatMap(({ y, through }, index) => {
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

const inSeconds = (milliseconds: number) => Math.round(milliseconds / 1_000);

/** A value to 5 digits, finer than a card can show. */
const rounded = (value: number) => Number(value.toPrecision(5));
