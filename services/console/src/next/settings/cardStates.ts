import type {
	JsonCiAccess,
	JsonGitHubRepository,
	JsonLinkedRepository,
	JsonProjectCi,
	JsonProjectGitHub,
} from "../../types/bencher";
import { type Facts, GITLAB, before, setupOf } from "../setup/fixtures";
import type { Plain, ProjectSteps } from "../setup/query";
import { HOLDER, LONG } from "../setup/states";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;
const ADA = { uuid: "a", name: "Ada Park", slug: "ada-park" };

export type Github = Plain<JsonProjectGitHub>;
export type Ci = Plain<JsonProjectCi>;
export type Repository = Plain<JsonGitHubRepository>;

export const linkTo = (
	full_name = "acme/widgets",
	link: Partial<Plain<JsonLinkedRepository>> = {},
): Github => ({
	linked_repository: {
		full_name,
		status: "connected",
		user: ADA,
		linked: before(3 * DAY),
		...link,
	},
});
export const accessOf = (
	access: Partial<Plain<JsonCiAccess>> = {},
	repository = "acme/widgets",
): Ci => ({
	access: {
		uuid: "c",
		repository,
		url: `https://github.com/${repository}`,
		suspended: false,
		user: ADA,
		created: before(3 * DAY),
		...access,
	},
});
export const stepsOf = (facts: Facts = {}): ProjectSteps => ({
	setup: setupOf(facts),
});

/** Used by a job, of a repository that the link proved. */
export const GRANTED = accessOf({
	proven: before(3 * DAY),
	last_used: before(2 * HOUR),
});
/** Nothing has proved it, and no job has used it. */
export const NOT_PROVEN = accessOf({ expiration: before(-4 * DAY) });
const OLD = { created: before(10 * DAY) };
export const UNUSED = { ...OLD, expiration: before(3 * DAY) };
export const UNINSTALLED = accessOf({
	...OLD,
	last_used: before(3 * DAY),
	ended: before(DAY),
	end_reason: "uninstalled",
});
export const OWNER_CHANGED = accessOf({
	last_used: before(3 * DAY),
	ended: before(DAY),
	end_reason: "owner_changed",
});
const LOST = {
	status: "disconnected",
	linked: before(10 * DAY),
} as const;
/** The setup of acme/widgets, which waits while acme/old has the project. */
export const HELD: Facts = {
	access: "other_repository",
	link: "todo",
	ci: { repository: "acme/old" },
	wanted: "https://github.com/acme/widgets",
};
const HOLDS = { proven: before(9 * DAY), last_used: before(3 * DAY), ...OLD };
const SUSPENDED = { ...LOST, reason: "suspended" } as const;

export const repositoryOf = (
	full_name: string,
	repository: Partial<Repository> = {},
): Repository => ({
	full_name,
	installation: 1,
	installation_url: "https://github.com/organizations/acme",
	permission: "granted",
	grant: `grant-of-${full_name}`,
	...repository,
});
/** The setup's own repository, another one, and one that an administrator has to approve. */
const listedWith = (link: "change" | "refused") => [
	repositoryOf("acme/widgets", { link: "own" }),
	repositoryOf("acme/gateway", { link }),
	repositoryOf("acme/diner", {
		permission: "approval_required",
		grant: undefined as never,
	}),
];

/** What a read answers with, or that it fails. */
type Answer<Data> = Data | "failed";

export interface Case {
	/** None on a server with no GitHub App. */
	github?: Answer<Github> | "no_app";
	ci?: Answer<Ci>;
	steps?: Answer<ProjectSteps>;
	/** What GitHub listed as the reader came back. */
	listed?: Repository[];
	/** The button that opens a dialog. */
	opens?: string;
	/** The card's one primary action, by its name. */
	primary: string | undefined;
}

const GRANT = "Grant CI access";
const INSTALL = "Install on GitHub";
const LINK = "Link repository";
const CHANGE = "Change repository";

const HELD_BY_OLD = {
	github: linkTo("acme/old", { linked: before(10 * DAY) }),
	ci: accessOf(HOLDS, "acme/old"),
	steps: stepsOf(HELD),
	primary: CHANGE,
} satisfies Case;
const ALL = { github: linkTo(), ci: GRANTED, steps: stepsOf() };

/** Every state of the card. One that is absent has no link, no access, or no setup. */
export const STATES: Record<string, Case> = {
	granted: { ...ALL, primary: undefined },
	"the app not installed": {
		ci: NOT_PROVEN,
		steps: stepsOf({ link: "not linked" }),
		primary: INSTALL,
	},
	"waiting for an administrator": {
		ci: NOT_PROVEN,
		steps: stepsOf({ link: "administrator" }),
		primary: undefined,
	},
	"the administrator approved": {
		ci: NOT_PROVEN,
		steps: stepsOf({ link: "installed" }),
		primary: LINK,
	},
	"needs push access": {
		ci: NOT_PROVEN,
		steps: stepsOf({ link: "needs push" }),
		primary: undefined,
	},
	"Unlink open": { ...ALL, opens: "Unlink", primary: undefined },
	"Remove open": { ...ALL, opens: "Remove CI access", primary: undefined },
	"linked before the release, or removed": {
		github: linkTo(),
		steps: stepsOf({ access: "removed" }),
		primary: GRANT,
	},
	"the owner changed on GitHub": {
		github: linkTo(),
		ci: OWNER_CHANGED,
		steps: stepsOf({ access: "owner_changed" }),
		primary: GRANT,
	},
	"not used for 7 days": {
		github: linkTo(),
		ci: accessOf(UNUSED),
		steps: stepsOf({ access: "unused" }),
		primary: GRANT,
	},
	"the app was uninstalled": {
		github: linkTo("acme/widgets", { ...LOST, reason: "uninstalled" }),
		ci: UNINSTALLED,
		steps: stepsOf({ access: "uninstalled", link: "uninstalled" }),
		primary: GRANT,
	},
	"the app is suspended": {
		github: linkTo("acme/widgets", SUSPENDED),
		ci: accessOf({ ...HOLDS, suspended: true }),
		steps: stepsOf({ access: "suspended", link: "suspended" }),
		primary: "Restore on GitHub",
	},
	"the repository was renamed": {
		ci: NOT_PROVEN,
		steps: stepsOf({
			access: "renamed",
			link: "not linked",
			ci: { repository: LONG },
		}),
		primary: GRANT,
	},
	"held by acme/old": HELD_BY_OLD,
	"held by acme/old, suspended": {
		...HELD_BY_OLD,
		github: linkTo("acme/old", SUSPENDED),
		ci: accessOf({ ...HOLDS, suspended: true }, "acme/old"),
	},
	"held by the CI access of acme/old alone": {
		ci: HELD_BY_OLD.ci,
		steps: HELD_BY_OLD.steps,
		primary: CHANGE,
	},
	"held by the link of acme/old alone": {
		github: HELD_BY_OLD.github,
		steps: HELD_BY_OLD.steps,
		primary: CHANGE,
	},
	"Change repository open": { ...HELD_BY_OLD, opens: CHANGE },
	"a long name holds it": {
		github: linkTo(HOLDER),
		ci: accessOf(HOLDS, HOLDER),
		steps: stepsOf({
			...HELD,
			repository: `https://github.com/${LONG}`,
			ci: { repository: HOLDER },
		}),
		opens: CHANGE,
		primary: CHANGE,
	},
	"no setup": { primary: LINK },
	"no setup, and a link": { github: linkTo(), primary: GRANT },
	"CI has a key": {
		steps: stepsOf({ link: "not linked", key: "used" }),
		primary: INSTALL,
	},
	"a setup on GitLab": {
		steps: stepsOf({ ...GITLAB, key: "used" }),
		primary: LINK,
	},
	"a setup on GitLab, and a link": {
		github: linkTo(),
		steps: stepsOf({ ...GITLAB, key: "used" }),
		primary: undefined,
	},
	"a setup on GitLab, and the app is suspended": {
		github: linkTo("acme/widgets", SUSPENDED),
		ci: accessOf({ ...HOLDS, suspended: true }),
		steps: stepsOf({ ...GITLAB, key: "used" }),
		primary: "Restore on GitHub",
	},
	"no GitHub App": {
		github: "no_app",
		ci: NOT_PROVEN,
		steps: stepsOf({ link: undefined }),
		primary: undefined,
	},
	"no GitHub App, held by acme/old": {
		github: "no_app",
		ci: HELD_BY_OLD.ci,
		steps: stepsOf({ ...HELD, link: undefined }),
		primary: CHANGE,
	},
	"no GitHub App, removed": {
		github: "no_app",
		steps: stepsOf({ link: undefined, access: "removed" }),
		primary: GRANT,
	},
	"no GitHub App, not used for 7 days": {
		github: "no_app",
		ci: accessOf(UNUSED),
		steps: stepsOf({ link: undefined, access: "unused" }),
		primary: GRANT,
	},
	"no GitHub App, the owner changed": {
		github: "no_app",
		ci: OWNER_CHANGED,
		steps: stepsOf({
			link: undefined,
			access: "owner_changed",
			repository: "https://github.com/globex/widgets",
		}),
		primary: GRANT,
	},
	"no GitHub App, a setup on GitLab": {
		github: "no_app",
		steps: stepsOf({ ...GITLAB, key: "used" }),
		primary: undefined,
	},
	"no GitHub App, no setup": { github: "no_app", primary: undefined },
	"back from GitHub": {
		ci: NOT_PROVEN,
		steps: stepsOf({ link: "installed" }),
		listed: listedWith("refused"),
		primary: undefined,
	},
	"back from GitHub, no repositories": { listed: [], primary: undefined },
	"back from GitHub, another repository open": {
		steps: stepsOf({ link: "installed", access: "removed" }),
		listed: listedWith("change"),
		opens: "Link acme/gateway",
		primary: GRANT,
	},
	"back from GitHub, the one that waits open": {
		github: linkTo("acme/old", { ...LOST, reason: "uninstalled" }),
		steps: stepsOf(HELD),
		listed: [
			repositoryOf("acme/widgets", { link: "change" }),
			repositoryOf("acme/old"),
		],
		opens: "Link acme/widgets",
		primary: CHANGE,
	},
	"back from GitHub, another repository has the CI access": {
		ci: accessOf({}, HOLDER),
		steps: stepsOf({ link: "installed" }),
		listed: [
			repositoryOf(LONG, { link: "refused" }),
			repositoryOf("acme/widgets", { link: "refused" }),
		],
		opens: `Link ${LONG}`,
		primary: undefined,
	},
	"GitHub did not load": { ...ALL, github: "failed", primary: undefined },
	"removed, and GitHub did not load": {
		github: "failed",
		steps: stepsOf({ access: "removed" }),
		primary: GRANT,
	},
	"the CI access did not load": { ...ALL, ci: "failed", primary: undefined },
	"held by acme/old, and the CI access did not load": {
		...HELD_BY_OLD,
		ci: "failed",
		primary: undefined,
	},
	"held by acme/old, and GitHub did not load": {
		...HELD_BY_OLD,
		github: "failed",
		primary: undefined,
	},
	"held by the CI access of acme/old alone, which did not load": {
		ci: "failed",
		steps: HELD_BY_OLD.steps,
		primary: LINK,
	},
	"held by the link of acme/old alone, which did not load": {
		github: "failed",
		steps: HELD_BY_OLD.steps,
		primary: undefined,
	},
	"the setup did not load": { ...ALL, steps: "failed", primary: undefined },
	"nothing loaded": {
		github: "failed",
		ci: "failed",
		steps: "failed",
		primary: undefined,
	},
};
