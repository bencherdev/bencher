import { duration, relativeTime } from "../reports/format";
import { connectionsPath, projectPath, reportPath, runPath } from "../paths";
import type { SetupSteps } from "./query";

export type Step = SetupSteps["steps"][number];
export type StepName = Step["step"];
type Run = NonNullable<Step["run"]>;
type CiReason = NonNullable<SetupSteps["ci"]["reason"]>;
type StepReason = NonNullable<Step["reason"]>;

/** How a step's mark looks: `ask` waits for the reader, and `hold` for somebody else. */
export type Mark =
	"done" | "now" | "ask" | "hold" | "failed" | "alert" | "todo";

/** Where or how a step stands, after its data. */
export type State =
	| { kind: "text"; text: string }
	| {
			kind: "token";
			tone: "yellow" | "red";
			text: string;
			/** A repository that the text names, which is cut if it is long. */
			holder?: string;
			after?: string;
	  }
	| {
			kind: "pill";
			status: "waiting" | "queued" | "running" | "failed" | "canceled";
			time?: string | undefined;
	  };

export interface Part {
	text: string;
	href?: string | undefined;
	/** Whether the text counts active alerts. */
	alerts?: boolean;
	/** Whether it can be longer than the row, which then cuts it and keeps the link beside it whole. */
	cut?: boolean;
}

/** What a press does. */
export type Press =
	| "key"
	| "revoke"
	| "grant"
	/** The app's page on GitHub, which installs, approves, or restores it. */
	| "install"
	/** GitHub's list of the repositories that the reader can link. */
	| "authorize";

export type Action = {
	label: string;
	/** What is left of the label where a row has little room. */
	short?: string;
	/** Whether a phone has room for all of it, when it is the row's only one. */
	fits?: boolean;
} & ({ press: Press } | { href: string; external?: boolean });

export interface Row {
	step: StepName;
	name: string;
	mark: Mark;
	/** What the step is about, unless its state says it. */
	data: Part[];
	/** Whether the data is a new name, which the reader reads in full before they approve it. */
	whole?: boolean;
	state: State;
	actions: Action[];
}

/** What GitHub's answer to the last trip said of the setup's own repository, if it did not link it. */
export type Answer =
	/** Its installation lacks a permission, which its owner approves at `href`. */
	| { kind: "approval"; href: string }
	/** GitHub did not list it. */
	| { kind: "missing" };

export interface View {
	slug: string;
	/** The organization's page of members. */
	members: string;
	/** Whether the reader may act: they manage the project, and nobody closed the steps. */
	acts: boolean;
	/** The server's clock. */
	now: number;
	answer?: Answer | undefined;
	/** Whether the reader may invite somebody who can push. */
	mayInvite?: boolean;
	/** Whether the page shows the setup's key, which its row then waits for. */
	holdsKey?: boolean;
	/** Whether CI can still come to use a key that CI access came in place of, as with no runner. */
	needsKey?: boolean;
	/** Whether the reader does the steps by hand, so no agent is asked after. */
	byHand?: boolean;
	/** Whether the server has a runner for bare metal, once the page knows. */
	hasRunner?: boolean | undefined;
}

export const KEY_NAME = "BENCHER_API_KEY";
/** What stores the key for CI. Each asks for it at a prompt, so it is on no command line and in no shell history. */
export const STORE_KEY = {
	github: `gh secret set ${KEY_NAME}`,
	gitlab: `printf 'Key: ' && read -rs KEY && printf %s "$KEY" | glab variable set ${KEY_NAME} --masked`,
	other: undefined,
} as const satisfies Record<SetupSteps["provider"], string | undefined>;

/** How long something has waited or run, coarsely, as the list of runs says it. */
const elapsed = (ms: number) => {
	const seconds = Math.max(0, Math.floor(ms / 1_000));
	const minutes = Math.floor(seconds / 60);
	return seconds < 60
		? `${seconds}s`
		: minutes < 60
			? `${minutes}m`
			: `${Math.floor(minutes / 60)}h`;
};

/** The setup page of a project. */
export const setupPagePath = (slug: string) => `${projectPath(slug)}setup`;

/** A repository by its name on the server's own GitHub, and with its host anywhere else. */
export const repositoryName = (url: string, isServerGitHub: boolean) => {
	const { host, pathname } = new URL(url);
	const path = pathname.replace(/^\/|\/$/g, "");
	return isServerGitHub ? path : `${host}/${path}`;
};

/** The setup's own repository by its name. */
export const ownName = ({ repository, server_github }: SetupSteps) =>
	repository && repositoryName(repository, server_github);

const text = (text: string): State => ({ kind: "text", text });
const token = (text: string, tone: "yellow" | "red" = "yellow"): State => ({
	kind: "token",
	tone,
	text,
});
const age = (time: string | undefined, now: number) =>
	text(time === undefined ? "" : relativeTime(Date.parse(time), now));
const NOT_STARTED = text("Not started");
const AFTER_MERGE = text("After the merge");

/** Every step of a setup as the page draws it. */
export const rowsOf = (setup: SetupSteps, view: View): Row[] =>
	setup.steps.map((step) => rowOf(setup, step, view));

const rowOf = (setup: SetupSteps, step: Step, view: View): Row => {
	const { acts, now } = view;
	const row: Row = {
		step: step.step,
		name: nameOf(setup, step.step),
		mark: markOf(step, acts),
		data: [],
		state: step.state === "todo" ? NOT_STARTED : age(step.time, now),
		actions: [],
	};
	const drawn = { ...row, ...DRAW[step.step](setup, step, view) };
	return acts ? drawn : { ...drawn, actions: [] };
};

const nameOf = ({ provider }: SetupSteps, step: StepName) =>
	step === "pull_request" && provider === "gitlab"
		? "Merge request"
		: NAMES[step];
const NAMES: Record<StepName, string> = {
	approved: "Approved",
	key: "Key",
	ci_access: "CI access",
	repository_linked: "Repository linked",
	baseline: "Baseline",
	pull_request: "Pull request",
	checked: "Checked",
};

/** A step that nothing has begun yet, of a setup with no answer to draw. */
export const todoRow = (step: StepName): Row => ({
	step,
	name: NAMES[step],
	mark: "todo",
	data: [],
	state: NOT_STARTED,
	actions: [],
});

/** Nothing here waits for a reader who cannot act on it. */
const markOf = ({ state }: Step, acts: boolean): Mark =>
	state === "person" && !acts ? "hold" : MARKS[state];
const MARKS: Record<Step["state"], Mark> = {
	todo: "todo",
	active: "now",
	person: "ask",
	waiting: "hold",
	failed: "failed",
	done: "done",
};

type Draw = (setup: SetupSteps, step: Step, view: View) => Partial<Row>;

const drawApproved: Draw = ({ device }) => ({
	data: device ? [{ text: device }] : [],
});

const drawKey: Draw = (setup, step, { now, holdsKey, needsKey, hasRunner }) => {
	const data = [{ text: KEY_NAME }];
	if (step.reason === "not_created") {
		return {
			data,
			state: text("Not created"),
			actions: [{ label: "Create key", press: "key" }],
		};
	}
	if (step.reason === "created" || needsKey) {
		return holdsKey
			? { data, mark: "ask", state: waiting(step, now) }
			: {
					data,
					mark: "now",
					state: created(step, now),
					actions: [{ label: "New key", press: "key" }],
				};
	}
	return {
		data,
		...(step.reason === "replaced" ? { state: created(step, now) } : {}),
		// CI signs in without it, but for one with no runner, whose workflows need it.
		actions:
			isKeyLeft(setup) && hasRunner
				? [{ label: "Revoke", press: "revoke" }]
				: [],
	};
};
/** Whether the setup still has a key, although its CI has access without one. */
export const isKeyLeft = ({ key, ci }: SetupSteps) =>
	key !== undefined && ci.access === "granted";
const created = ({ time }: Step, now: number) =>
	text(
		time === undefined
			? "Created"
			: `Created ${relativeTime(Date.parse(time), now)}`,
	);

const GRANT: Action = {
	label: "Grant CI access",
	short: "Grant",
	press: "grant",
};
const RESTORE: Action = {
	label: "Restore on GitHub",
	short: "Restore",
	press: "install",
};

const drawAccess: Draw = (setup, _step, { slug }) => {
	const { reason, repository } = setup.ci;
	const own = repository ?? ownName(setup);
	const data = own ? [{ text: own }] : [];
	switch (reason) {
		case undefined:
			return { data: [], state: text("Waiting") };
		case "other_repository":
			// The page's head has the setup's own repository, so the row names the other one.
			return {
				state: {
					...token("Held by "),
					...(repository && { holder: repository }),
				},
				actions: [
					{
						label: "Change repository",
						short: "Change",
						href: connectionsPath(slug),
					},
				],
			};
		case "suspended":
			return { data, state: ENDED[reason], actions: [RESTORE] };
		case "renamed":
			return { data, whole: true, state: ENDED[reason], actions: [GRANT] };
		case "owner_changed":
			// A private repository has no access before the app is at the new owner, and a key works at once.
			return {
				data,
				state: ENDED[reason],
				actions: [GRANT, { label: "Create key", press: "key" }],
			};
	}
	return { data, state: ENDED[reason], actions: [GRANT] };
};
const ENDED: Record<Exclude<CiReason, "other_repository">, State> = {
	unused: token("Unused for 7 days"),
	removed: token("Removed"),
	uninstalled: token("App uninstalled"),
	owner_changed: token("Owner changed", "red"),
	renamed: token("Renamed"),
	suspended: token("Installation suspended"),
};

const INSTALL: Action = {
	label: "Install on GitHub",
	short: "Install",
	fits: true,
	press: "install",
};
const LINK: Action = {
	label: "Link repository",
	short: "Link",
	fits: true,
	press: "authorize",
};

const drawLink: Draw = (setup, step, { members, mayInvite, answer }) => {
	const own = ownName(setup);
	const data = own ? [{ text: own }] : [];
	const reason = step.reason as LinkReason | undefined;
	if (reason === undefined || !(reason in LINKS)) {
		return { data };
	}
	if (answer?.kind === "approval") {
		return {
			data,
			mark: "ask",
			state: token("Approval required"),
			actions: [
				{
					label: "Approve on GitHub",
					short: "Approve",
					href: answer.href,
					external: true,
				},
				LINK,
			],
		};
	}
	const isUnknown = reason === "not_linked" || reason === "installed";
	if (isUnknown && answer) {
		return {
			data,
			state: token("Not offered by GitHub"),
			actions: [INSTALL, LINK],
		};
	}
	const isUnproven = setup.ci.access === "granted" && !setup.ci.proven;
	const hasAccessStep = setup.steps.some(({ step }) => step === "ci_access");
	const actions: Record<LinkReason, Action[]> = {
		not_linked: [INSTALL, LINK],
		installed: [LINK],
		administrator: [
			{ label: "Approve on GitHub", short: "Approve", press: "install" },
			LINK,
		],
		// The page of the members refuses a reader with no role in the organization.
		needs_push: mayInvite ? [{ label: "Invite", href: members }, LINK] : [LINK],
		// A suspended app is restored in the row of the CI access, if that is there.
		disconnected:
			step.state === "person" ? [INSTALL] : hasAccessStep ? [] : [RESTORE],
	};
	return {
		data,
		state: token(isUnknown && isUnproven ? "Not proven" : LINKS[reason]),
		actions: actions[reason],
	};
};
export type LinkReason = Extract<
	StepReason,
	"not_linked" | "installed" | "administrator" | "needs_push" | "disconnected"
>;
export const LINKS: Record<LinkReason, string> = {
	not_linked: "Not linked",
	installed: "Approved on GitHub",
	administrator: "Waiting for an administrator",
	needs_push: "Needs push access",
	disconnected: "Disconnected",
};

/** Whether only somebody who can push to the repository can link it. */
export const needsPush = ({ steps }: SetupSteps) =>
	steps.some(({ reason }) => reason === "needs_push");

/** Whether the row of the link waits for the person, or for somebody at GitHub. */
export const needsLink = ({ steps }: SetupSteps) =>
	steps.some(
		({ step, state }) =>
			step === "repository_linked" &&
			(state === "person" || state === "waiting"),
	);

const drawBaseline: Draw = (setup, step, view) => {
	const branch = step.run?.branch ?? setup.default_branch;
	return {
		data: [
			...(branch ? [{ text: branch, cut: true }] : []),
			...hashOf(step, view.slug),
		],
		...progress(setup, step, view),
	};
};

const drawPullRequest: Draw = (setup, step, view) => {
	const { run } = step;
	const data =
		run === undefined
			? []
			: [
					...(run.pull_request === undefined
						? []
						: [{ text: `#${run.pull_request}`, href: run.url }]),
					...hashOf(step, view.slug),
				];
	const open =
		run && setup.checked
			? run.url
				? { href: run.url, external: true }
				: { href: reportPath(view.slug, run.report) }
			: undefined;
	const name = nameOf(setup, "pull_request").toLowerCase();
	return {
		data,
		...(step.reason === "from_fork"
			? { state: text("From a fork") }
			: progress(setup, step, view)),
		actions: open
			? [{ label: `Open ${name}`, short: "Open", fits: true, ...open }]
			: [],
	};
};

const drawChecked: Draw = (setup, step, view) => {
	const { run } = step;
	if (step.reason === "not_compared") {
		const pull = setup.steps.find(({ step }) => step === "pull_request");
		return {
			mark: "hold",
			data: pull ? hashOf(pull, view.slug) : [],
			state: quiet(setup, view) ?? token("No boundary"),
		};
	}
	if (step.reason === "after_merge") {
		return { state: AFTER_MERGE };
	}
	if (run === undefined) {
		return {};
	}
	const { alerts = 0, boundary } = run;
	const limit = boundary === undefined ? [] : [percent(boundary)];
	const href = reportPath(view.slug, run.report);
	return {
		...(alerts > 0 ? { mark: "alert" } : {}),
		data:
			alerts > 0
				? [
						{
							text: alertsOf(alerts),
							alerts: true,
							href,
						},
						...limit.map((text) => ({ text })),
					]
				: [{ text: ["0 alerts", ...limit].join(" · "), href }],
	};
};
export const alertsOf = (count: number) =>
	`${count} ${count === 1 ? "alert" : "alerts"}`;
const percent = (boundary: number) =>
	`${Number((boundary * 100).toPrecision(3))}%`;

const DRAW: Record<StepName, Draw> = {
	approved: drawApproved,
	key: drawKey,
	ci_access: drawAccess,
	repository_linked: drawLink,
	baseline: drawBaseline,
	pull_request: drawPullRequest,
	checked: drawChecked,
};

/** The commit of a step's run: its report once the step is done, and else the run, whose job can still go on. */
const hashOf = ({ state, run }: Step, slug: string): Part[] =>
	run === undefined
		? []
		: [
				{
					text: run.hash?.slice(0, 7) ?? "Run",
					href: pageOf(run, slug, state === "done"),
				},
			];
const pageOf = (run: Run, slug: string, isDone: boolean) =>
	isDone ? reportPath(slug, run.report) : runPath(slug, run.version);

/** How a step that CI or the agent does goes on. */
const progress = (
	setup: SetupSteps,
	step: Step,
	view: View,
): Pick<Row, "state"> | Pick<Row, "state" | "mark"> | undefined => {
	const { now } = view;
	const job = step.run?.job;
	if (step.state === "failed") {
		// A refused request has no run, and its time is that of the refusal.
		return step.run
			? {
					state: {
						kind: "pill",
						status: job?.status === "canceled" ? "canceled" : "failed",
						time:
							job?.completed === undefined
								? undefined
								: duration(job.completed - (job.started ?? job.created)),
					},
				}
			: undefined;
	}
	if (step.state !== "active") {
		return undefined;
	}
	if (step.reason === "in_pull_request") {
		const isPullDone = setup.steps.some(
			({ step, state }) => step === "pull_request" && state === "done",
		);
		return step.run === undefined && isPullDone
			? { mark: "hold", state: AFTER_MERGE }
			: { state: text("In the pull request") };
	}
	if (step.run) {
		const isQueued = job?.status === "queued";
		const since =
			(isQueued ? job.created : job?.started) ??
			(step.time === undefined ? now : Date.parse(step.time));
		return {
			state: {
				kind: "pill",
				status: isQueued ? "queued" : "running",
				time: elapsed(now - since),
			},
		};
	}
	const asks = quiet(setup, view);
	return asks ? { mark: "hold", state: asks } : { state: waiting(step, now) };
};

const waiting = ({ time }: Step, now: number): State => ({
	kind: "pill",
	status: "waiting",
	time: time === undefined ? undefined : elapsed(now - Date.parse(time)),
});

/** What a step says that waits for an agent of which nobody has heard for a while. */
export const quiet = (
	setup: SetupSteps,
	{ acts, now, byHand }: View,
): Extract<State, { kind: "token" }> | undefined =>
	setup.quiet && acts && !byHand
		? {
				kind: "token",
				tone: "yellow",
				text: "Check your agent",
				after: elapsed(now - Date.parse(setup.last_request)),
			}
		: undefined;

/** The words of a pill. */
export const PILLS: Record<Extract<State, { kind: "pill" }>["status"], string> =
	{
		waiting: "Waiting",
		queued: "Queued",
		running: "Running",
		failed: "Failed",
		canceled: "Canceled",
	};

/** Whether a runner has a job of the setup, which the page waits for in place of the agent. */
export const isRunning = ({ steps }: SetupSteps) =>
	steps.some(({ state, run }) => state === "active" && run?.job !== undefined);

/** The step that the page's one primary action is for: the pull request once it is checked, and else the first that needs the reader. */
export const primaryOf = (
	rows: readonly Row[],
	checked: boolean,
): StepName | undefined =>
	(
		(checked &&
			rows.find(
				({ step, actions }) => step === "pull_request" && actions.length > 0,
			)) ||
		rows.find(({ mark }) => mark === "ask")
	)?.step;

/** The page of an error's code. A run with no results has none: its filter, its output, or its adapter is wrong. */
export const docsOf = (code: string | undefined) =>
	code === undefined
		? "/docs/concepts/adapters/"
		: `/docs/reference/errors/${encodeURIComponent(code)}/`;

/** The first step that failed, and what the page says of it. */
export const failureOfSteps = ({ steps }: SetupSteps, slug: string) => {
	const failed = steps.find(({ state }) => state === "failed");
	return failed === undefined
		? undefined
		: {
				/** The code of the error. A run with no results has none. */
				code: failed.error,
				run: failed.run && pageOf(failed.run, slug, false),
			};
};
