import type { JsonConsoleProject } from "../../types/bencher";
import type { Api, Method } from "../api";
import type { ProjectSteps, SetupSteps } from "./query";

type Step = SetupSteps["steps"][number];
type Run = NonNullable<Step["run"]>;
type Name = Step["step"];

/** The server's time in each answer, which the browser's clock is far from. */
export const NOW = "2026-12-28T12:00:00Z";
const START = Date.parse(NOW);
const SECOND = 1_000;
const MINUTE = 60 * SECOND;
/** So long before the server's time, as the API writes a time. */
export const before = (ms: number) => new Date(START - ms).toISOString();
export const minutes = (count: number) => before(count * MINUTE);

export const REPOSITORY = "https://github.com/acme/widgets";
export const BASE_REPORT = "00000000-0000-4000-8000-0000000000b1";
export const BASE_VERSION = "00000000-0000-4000-8000-0000000000b2";
export const PULL_REPORT = "00000000-0000-4000-8000-0000000000c1";
export const PULL_VERSION = "00000000-0000-4000-8000-0000000000c2";
export const KEY = "00000000-0000-4000-8000-0000000000d1";

export const BASE_RUN: Run = {
	report: BASE_REPORT,
	version: BASE_VERSION,
	branch: "main",
	hash: `3f1c2ab${"0".repeat(33)}`,
};
const PULL_RUN: Run = {
	report: PULL_REPORT,
	version: PULL_VERSION,
	branch: "bencher",
	hash: `9d04e7f${"0".repeat(33)}`,
	pull_request: 42,
	url: `${REPOSITORY}/pull/42`,
};

/** A job as it stands, by how long it has run or ran. */
export const job = (
	status: "queued" | "running" | "failed" | "canceled",
	seconds: number,
): NonNullable<Run["job"]> => {
	const isOver = status === "failed" || status === "canceled";
	const end = isOver ? START - MINUTE : START;
	const started = end - seconds * SECOND;
	return {
		status,
		created: started - SECOND,
		...(status === "queued" ? { created: started } : { started }),
		...(isOver ? { completed: end } : {}),
	};
};

/** Each step as a setup's facts make it, by a name for each. */
const LINKS = {
	linked: { state: "done", time: minutes(3) },
	"just linked": { state: "done", time: before(0) },
	"not linked": { state: "person", reason: "not_linked", time: minutes(4) },
	administrator: {
		state: "waiting",
		reason: "administrator",
		time: minutes(4),
	},
	installed: { state: "person", reason: "installed", time: minutes(1) },
	"needs push": { state: "waiting", reason: "needs_push", time: minutes(4) },
	suspended: { state: "waiting", reason: "disconnected", time: minutes(4) },
	uninstalled: { state: "person", reason: "disconnected", time: minutes(4) },
	todo: { state: "todo" },
} satisfies Record<string, Omit<Step, "step">>;
const BASES = {
	waiting: { state: "active", time: minutes(2) },
	queued: {
		state: "active",
		time: minutes(1),
		run: { ...BASE_RUN, job: job("queued", 60) },
	},
	running: {
		state: "active",
		time: minutes(1),
		run: { ...BASE_RUN, job: job("running", 60) },
	},
	"in the pull request": {
		state: "active",
		reason: "in_pull_request",
		time: minutes(1),
		run: { ...BASE_RUN, pull_request: 42, job: job("running", 48) },
	},
	/** Only a pull request has run, whose merge brings the base branch its first run. */
	"after the merge": {
		state: "active",
		reason: "in_pull_request",
		time: minutes(3),
	},
	failed: {
		state: "failed",
		time: minutes(1),
		error: "job_failed",
		run: { ...BASE_RUN, job: job("failed", 124) },
	},
	canceled: {
		state: "failed",
		time: minutes(1),
		error: "job_canceled",
		run: { ...BASE_RUN, job: job("canceled", 124) },
	},
	refused: { state: "failed", time: before(0), error: "bandwidth_limit" },
	"no results": {
		state: "failed",
		reason: "no_results",
		time: minutes(1),
		run: BASE_RUN,
	},
	/** It is newer than any run of a pull request. */
	"just failed": {
		state: "failed",
		reason: "no_results",
		time: before(0),
		run: BASE_RUN,
	},
	done: { state: "done", time: minutes(2), run: BASE_RUN },
	/** It is newer than any run of a pull request. */
	"just done": { state: "done", time: before(0), run: BASE_RUN },
	/** Its report is deleted. */
	"done, no run": { state: "done", time: minutes(2) },
} satisfies Record<string, Omit<Step, "step">>;
const PULLS = {
	todo: { state: "todo" },
	waiting: { state: "active", time: minutes(2) },
	running: {
		state: "active",
		time: before(48 * SECOND),
		run: { ...PULL_RUN, job: job("running", 48) },
	},
	/** A report that came with its results, which are not read yet. */
	arriving: { state: "active", time: before(0), run: PULL_RUN },
	failed: {
		state: "failed",
		time: minutes(1),
		error: "job_failed",
		run: { ...PULL_RUN, job: job("failed", 124) },
	},
	"no results": {
		state: "failed",
		reason: "no_results",
		time: minutes(1),
		run: PULL_RUN,
	},
	done: { state: "done", time: minutes(1), run: PULL_RUN },
	/** It is newer than any run of the base branch. */
	"just done": { state: "done", time: before(0), run: PULL_RUN },
	fork: { state: "waiting", reason: "from_fork", time: minutes(2) },
} satisfies Record<string, Omit<Step, "step">>;
const CHECKS = {
	todo: { state: "todo" },
	done: {
		state: "done",
		time: before(0),
		run: { ...PULL_RUN, alerts: 0, boundary: 0.05 },
	},
	alert: {
		state: "done",
		time: before(0),
		run: { ...PULL_RUN, alerts: 1, boundary: 0.05 },
	},
	"not compared": {
		state: "active",
		reason: "not_compared",
		time: minutes(1),
	},
	fork: { state: "waiting", reason: "after_merge", time: minutes(2) },
} satisfies Record<string, Omit<Step, "step">>;
const KEYS = {
	"not created": {
		state: "person",
		reason: "not_created",
		time: minutes(4),
	},
	created: { state: "active", reason: "created", time: minutes(3) },
	used: { state: "done", time: minutes(1) },
	replaced: { state: "done", reason: "replaced", time: minutes(3) },
} satisfies Record<string, Omit<Step, "step">>;

/** The name of every state of each step, for a property to draw from. */
export const NAMES = {
	key: Object.keys(KEYS) as (keyof typeof KEYS)[],
	link: Object.keys(LINKS) as (keyof typeof LINKS)[],
	base: Object.keys(BASES) as (keyof typeof BASES)[],
	pull: Object.keys(PULLS) as (keyof typeof PULLS)[],
	check: Object.keys(CHECKS) as (keyof typeof CHECKS)[],
};

type Loose<T> = { [Field in keyof T]?: T[Field] | undefined };

export interface Facts extends Loose<Omit<SetupSteps, "steps" | "ci" | "key">> {
	key?: keyof typeof KEYS | undefined;
	/** Why CI has no access, although a person gave it once. */
	access?: SetupSteps["ci"]["reason"] | undefined;
	/** None on a server with no GitHub App, and for another host. */
	link?: keyof typeof LINKS | undefined;
	base?: keyof typeof BASES | undefined;
	pull?: keyof typeof PULLS | undefined;
	check?: keyof typeof CHECKS | undefined;
	ci?: Partial<SetupSteps["ci"]>;
}

/** The answer for a setup of acme/widgets that is linked and waits for its baseline, unless told otherwise. */
export const setupOf = (facts: Facts = {}): SetupSteps => {
	const { key, access, base = "waiting", ci, ...setup } = facts;
	const link = "link" in facts ? facts.link : "linked";
	const check = facts.check ?? "todo";
	const isChecked = check === "done" || check === "alert";
	const pull =
		facts.pull ??
		(check === "todo" ? "todo" : check === "fork" ? "fork" : "done");
	const isLinked = link === "linked" || link === "just linked";
	const of = (step: Name, fields: Omit<Step, "step">): Step => ({
		step,
		...fields,
	});
	const { link: _link, pull: _pull, check: _check, ...rest } = setup;
	const baseline: Omit<Step, "step"> = BASES[base];
	const { default_branch: branch = BASE_RUN.branch } = setup;
	const answer: Loose<SetupSteps> = {
		now: NOW,
		repository: REPOSITORY,
		provider: "github",
		server_github: true,
		default_branch: "main",
		device: "ada-mac",
		last_request: before(0),
		quiet: false,
		ci: {
			access: access ? "none" : key && !isLinked ? "key" : "granted",
			...(access ? { reason: access } : {}),
			proven: isLinked,
			job: isLinked ? "detach" : "wait",
			repository: "acme/widgets",
			...ci,
		},
		...(key && key !== "not created"
			? {
					key: {
						uuid: KEY,
						creation: minutes(3),
						...(key === "used" ? { last_report: minutes(1) } : {}),
					},
				}
			: {}),
		...(isChecked ? { checked: before(0) } : {}),
		...rest,
	};
	return {
		...answer,
		steps: [
			of("approved", { state: "done", time: minutes(4) }),
			...(key ? [of("key", KEYS[key])] : []),
			...(access
				? [of("ci_access", { state: "person", time: minutes(4) })]
				: []),
			...(link ? [of("repository_linked", LINKS[link])] : []),
			of("baseline", {
				...baseline,
				...(baseline.run ? { run: { ...baseline.run, branch } } : {}),
			}),
			of("pull_request", PULLS[pull]),
			of("checked", CHECKS[check]),
		],
	} as SetupSteps;
};

/** The setup of a repository on GitLab, whose CI has a key. */
export const GITLAB: Facts = {
	link: undefined,
	key: "not created",
	provider: "gitlab",
	server_github: false,
	repository: "https://gitlab.com/acme/widgets",
	ci: { repository: undefined } as Facts["ci"] & object,
};

export const WIDGETS: JsonConsoleProject = {
	project: {
		uuid: "00000000-0000-4000-8000-0000000000f1",
		organization: "00000000-0000-4000-8000-00000000000a",
		name: "widgets",
		slug: "widgets",
		visibility: "public" as JsonConsoleProject["project"]["visibility"],
		bmf_version: 1,
		created: minutes(10),
		modified: minutes(10),
	},
	organization: {
		uuid: "00000000-0000-4000-8000-00000000000a",
		name: "Acme",
		slug: "acme",
	},
	permissions: {
		view: true,
		create: true,
		edit: true,
		delete: true,
		manage: true,
	},
	member: true,
	active_alerts: 0,
	active_changepoints: 0,
	plots: 0,
	setup_open: true,
};

/** The project as a reader sees who may only view it, with a role in it or with none. */
export const viewed = (member: boolean): JsonConsoleProject => ({
	...WIDGETS,
	permissions: {
		view: true,
		create: false,
		edit: false,
		delete: false,
		manage: false,
	},
	member,
	setup_open: member,
});

interface Sent {
	method: Method;
	path: string;
	body: unknown;
}

/** An API whose reads and changes a test answers by their path; any other one never comes. */
export const apiOf = ({
	reads = {},
	changes = {},
}: {
	reads?: Record<string, (path: string) => unknown>;
	changes?: Record<string, (body: unknown) => unknown>;
}) => {
	const asked: string[] = [];
	const sent: Sent[] = [];
	const answer = async <T>(data: unknown) => ({
		data: (await data) as T,
		headers: new Headers(),
	});
	const api: Api = {
		get: <T>(path: string) => {
			asked.push(path);
			const read = reads[path] ?? reads[path.split("?")[0] ?? ""];
			return read
				? (async () => answer<T>(read(path)))()
				: new Promise<never>(() => {});
		},
		send: async <T>(method: Method, path: string, body?: unknown) => {
			sent.push({ method, path, body });
			const change = changes[`${method} ${path}`];
			return change ? answer<T>(change(body)) : new Promise<never>(() => {});
		},
	};
	return { api, asked, sent };
};

export const STEPS = "/v0/projects/widgets/setup/steps";
export const PROJECT = "/v0/console/projects/widgets";
/** What the project can run on, which By hand reads. */
export const SETUP = "/v0/projects/widgets/setup";
export const metalOf = (registry = "registry.bencher.dev") => ({
	registry,
	image: `${registry}/widgets`,
	platform: "linux/amd64",
	spec: "intel-v1",
	testbed: "intel-v1",
});
export const stepsOf = (setup?: SetupSteps): ProjectSteps =>
	setup ? { setup } : {};

export const READER = {
	uuid: "00000000-0000-4000-8000-00000000000b",
	slug: "ada-park",
	name: "Ada Park",
};
