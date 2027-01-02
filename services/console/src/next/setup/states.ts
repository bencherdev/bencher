import type { Answer } from "./steps";
import { type Facts, GITLAB, REPOSITORY, minutes } from "./fixtures";

/** Two names of about 40 characters. The second has no hyphen in its last part, so few places to break it. */
export const LONG = "acme-robotics/warehouse-routing-simulation";
export const HOLDER = "acme-robotics/warehouse_routing_prototypes";
const LONG_BRANCH = "integration/warehouse-routing-simulation";
const QUIET = { quiet: true, last_request: minutes(6) };
const DONE: Facts = { base: "done", check: "done" };
const WAITS: Facts = { base: "done", pull: "waiting" };
const FORK: Facts = { push: false, pull: "fork", check: "fork" };
const held = (holder: string): Facts => ({
	access: "other_repository",
	link: "todo",
	ci: { repository: holder },
	wanted: REPOSITORY,
	...WAITS,
});

export interface Case {
	facts: Facts;
	/** The answer of GitHub that the page came back with. */
	answer?: Answer;
	byHand?: boolean;
	/** The API's URL, unless it is Bencher Cloud's. */
	host?: string;
	/** Whether the reader has just made the key. */
	made?: boolean;
	manage?: false;
	/** Whether the server has no runner for bare metal. */
	noRunner?: boolean;
	/** The one primary action of the page, by its name. */
	primary: string | undefined;
	/** What the page says beside its steps: whom it waits for, or the way to another repository. */
	says?: string;
}

const INSTALL = "Install on GitHub";
const LINK = "Link repository";
const OPEN = "Open pull request";
const PROMPT = "Copy Prompt";
const MISSING: Answer = { kind: "missing" };
const APPROVAL: Answer = {
	kind: "approval",
	href: "https://github.com/organizations/acme/settings/installations/1",
};

/** Every state of the page after an approval. */
export const STATES: Record<string, Case> = {
	"agent at work": {
		facts: {},
		primary: undefined,
		says: "Waiting for the agent",
	},
	"by hand · the baseline": {
		facts: { link: "not linked" },
		byHand: true,
		primary: INSTALL,
	},
	"by hand · the pull request, linked": {
		facts: { ...WAITS, ...QUIET },
		byHand: true,
		primary: undefined,
	},
	"by hand · GitLab": {
		facts: { ...GITLAB, key: "created" },
		byHand: true,
		primary: undefined,
	},
	"by hand · self-hosted": {
		facts: { link: undefined },
		byHand: true,
		host: "https://api.bencher.acme.dev",
		primary: undefined,
	},
	"by hand · a server with no runner": {
		facts: { link: undefined },
		byHand: true,
		host: "https://api.bencher.acme.dev",
		noRunner: true,
		primary: undefined,
	},
	"by hand · no runner, the pull request to merge": {
		facts: {
			link: undefined,
			key: "used",
			base: "after the merge",
			check: "not compared",
		},
		byHand: true,
		host: "https://api.bencher.acme.dev",
		noRunner: true,
		primary: undefined,
	},
	"by hand · no runner, the next pull request": {
		facts: {
			link: undefined,
			key: "used",
			base: "just done",
			check: "not compared",
		},
		byHand: true,
		host: "https://api.bencher.acme.dev",
		noRunner: true,
		primary: undefined,
	},
	"by hand · no runner, GitLab's next merge request": {
		facts: {
			...GITLAB,
			key: "used",
			base: "just done",
			check: "not compared",
		},
		byHand: true,
		host: "https://api.bencher.acme.dev",
		noRunner: true,
		primary: undefined,
	},
	"by hand · no runner, from a fork": {
		facts: {
			link: undefined,
			push: false,
			pull: "fork",
			check: "fork",
		},
		byHand: true,
		host: "https://api.bencher.acme.dev",
		noRunner: true,
		primary: undefined,
	},
	"by hand · no runner, a fork's pull request is merged": {
		facts: {
			link: undefined,
			push: false,
			base: "just done",
			pull: "fork",
			check: "fork",
		},
		byHand: true,
		host: "https://api.bencher.acme.dev",
		noRunner: true,
		primary: undefined,
	},
	"by hand · no runner, a key from before the CI access": {
		facts: { link: "just linked", key: "replaced", change: "drop_key" },
		byHand: true,
		noRunner: true,
		primary: undefined,
	},
	"by hand · no push access, the key made, shown once": {
		facts: { ...FORK, key: "created", link: undefined },
		made: true,
		byHand: true,
		primary: "Copy the key",
	},
	"by hand · a fork, and the setup's key is left": {
		facts: { ...DONE, push: false, key: "used" },
		byHand: true,
		primary: OPEN,
	},
	"by hand · the pull request was not compared": {
		facts: { base: "done", check: "not compared" },
		byHand: true,
		primary: undefined,
	},
	"by hand · another host": {
		facts: {
			...GITLAB,
			provider: "other",
			repository: "https://git.acme.dev/acme/widgets",
			key: "created",
		},
		byHand: true,
		primary: undefined,
	},
	"by hand · nobody knows the default branch": {
		facts: { default_branch: undefined },
		byHand: true,
		primary: undefined,
	},
	"the baseline is quiet": {
		facts: QUIET,
		primary: PROMPT,
		says: "Waiting for the agent",
	},
	"the pull request is quiet": {
		facts: { ...WAITS, ...QUIET },
		primary: PROMPT,
	},
	"the baseline is quiet · by hand": {
		facts: QUIET,
		byHand: true,
		primary: undefined,
	},
	"baseline queued": {
		facts: { base: "queued" },
		primary: undefined,
		says: "Waiting for the runner",
	},
	"baseline running": {
		facts: { base: "running", last_request: minutes(1) },
		primary: undefined,
		says: "Waiting for the runner",
	},
	"baseline running · by hand": {
		facts: { base: "running", link: "not linked" },
		byHand: true,
		primary: INSTALL,
	},
	"first result": {
		facts: WAITS,
		primary: undefined,
		says: "Waiting for the agent",
	},
	"waiting for an administrator": {
		facts: { ...WAITS, link: "administrator" },
		primary: undefined,
	},
	"the administrator approved": {
		facts: { ...WAITS, link: "installed" },
		primary: LINK,
	},
	"linked · detached jobs": {
		facts: { ...DONE, link: "just linked", change: "detach" },
		primary: OPEN,
	},
	"linked · detached jobs, by hand": {
		facts: { ...DONE, link: "just linked", change: "detach" },
		byHand: true,
		primary: OPEN,
	},
	"pull request running": {
		facts: { base: "done", pull: "running" },
		primary: undefined,
		says: "Waiting for the runner",
	},
	"the baseline failed": {
		facts: { base: "failed" },
		primary: undefined,
		says: "Waiting for the agent",
	},
	"the baseline was canceled": {
		facts: { base: "canceled" },
		primary: undefined,
	},
	"the baseline has no results": {
		facts: { base: "no results" },
		primary: undefined,
	},
	"a refused push": { facts: { base: "refused" }, primary: undefined },
	"the pull request failed": {
		facts: { base: "done", pull: "failed" },
		primary: undefined,
	},
	"the pull request failed · by hand": {
		facts: { base: "done", pull: "failed" },
		byHand: true,
		primary: undefined,
	},
	"the pull request has no results": {
		facts: { base: "done", pull: "no results" },
		primary: undefined,
	},
	"the baseline failed, and a quiet agent": {
		facts: { base: "failed", ...QUIET },
		primary: PROMPT,
		says: "Check your agent",
	},
	"the pull request failed, and a quiet agent": {
		facts: { base: "done", pull: "failed", ...QUIET },
		primary: PROMPT,
		says: "Check your agent",
	},
	"the pull request was not compared": {
		facts: { base: "done", check: "not compared" },
		primary: undefined,
	},
	"the pull request was not compared, and a quiet agent": {
		facts: { base: "done", check: "not compared", ...QUIET },
		primary: PROMPT,
	},
	"the CI access was not used for 7 days": {
		facts: { ...WAITS, access: "unused" },
		primary: "Grant CI access",
	},
	"the CI access was removed": {
		facts: { ...WAITS, access: "removed" },
		primary: "Grant CI access",
	},
	"the owner changed": {
		facts: { ...WAITS, access: "owner_changed" },
		primary: "Grant CI access",
	},
	"the repository was renamed": {
		facts: {
			...WAITS,
			link: "not linked",
			access: "renamed",
			ci: { repository: HOLDER },
		},
		primary: "Grant CI access",
	},
	"another repository holds the CI access": {
		facts: held("acme/old"),
		primary: "Change repository",
	},
	"the app is suspended": {
		facts: { ...WAITS, access: "suspended", link: "suspended" },
		primary: "Restore on GitHub",
	},
	"the app is suspended, and CI uses the key": {
		facts: { ...WAITS, key: "used", link: "suspended" },
		primary: undefined,
	},
	"the app was uninstalled": {
		facts: { ...WAITS, access: "uninstalled", link: "uninstalled" },
		answer: MISSING,
		primary: "Grant CI access",
		says: "Another repository",
	},
	checked: { facts: DONE, primary: OPEN },
	"checked · 1 alert": {
		facts: { base: "done", check: "alert" },
		primary: OPEN,
	},
	"checked · the app not installed": {
		facts: { ...DONE, link: "not linked" },
		primary: OPEN,
	},
	"checked · the baseline's report is deleted": {
		facts: { ...DONE, base: "done, no run" },
		primary: OPEN,
	},
	"not installed, and a quiet agent": {
		facts: { link: "not linked", ...QUIET },
		primary: INSTALL,
	},
	"not installed, and a failed baseline": {
		facts: { link: "not linked", base: "failed" },
		primary: INSTALL,
	},
	"GitHub does not offer the repository": {
		facts: { ...WAITS, link: "installed" },
		answer: MISSING,
		primary: INSTALL,
		says: "Another repository",
	},
	"GitHub does not offer the repository, and an administrator must approve": {
		facts: { ...WAITS, link: "administrator" },
		answer: MISSING,
		primary: undefined,
		says: "Another repository",
	},
	"the installation needs an approval": {
		facts: { ...WAITS, link: "installed" },
		answer: APPROVAL,
		primary: "Approve on GitHub",
	},
	"no key, and a quiet agent": {
		facts: { ...GITLAB, ...QUIET },
		primary: "Create key",
	},
	"a long repository name": {
		facts: { repository: `https://github.com/${LONG}`, base: "running" },
		primary: undefined,
	},
	"a long repository name, and the app is suspended": {
		facts: {
			...WAITS,
			access: "suspended",
			link: "suspended",
			repository: `https://github.com/${LONG}`,
			ci: { repository: LONG },
		},
		primary: "Restore on GitHub",
	},
	"a long repository name holds the CI access": {
		facts: { ...held(HOLDER), repository: `https://github.com/${LONG}` },
		primary: "Change repository",
	},
	"a long device name": {
		facts: { device: "a-very-long-device-name-that-nobody-would-type.local" },
		primary: undefined,
	},
	"a long default branch": {
		facts: { default_branch: LONG_BRANCH },
		primary: undefined,
	},
	"a long default branch, and its baseline running": {
		facts: { default_branch: LONG_BRANCH, base: "running" },
		primary: undefined,
	},
	"a long default branch, and its baseline done": {
		facts: { default_branch: LONG_BRANCH, ...WAITS },
		primary: undefined,
	},
	"a long default branch, and its baseline failed": {
		facts: { default_branch: LONG_BRANCH, base: "failed" },
		primary: undefined,
	},
	"needs push access": {
		facts: { ...WAITS, link: "needs push" },
		answer: MISSING,
		primary: undefined,
		says: "Another repository",
	},
	"closed in Runs": {
		facts: { ...WAITS, closed: { at: minutes(120), user: "Lee Moss" } },
		primary: undefined,
	},
	"GitLab · no key yet": { facts: GITLAB, primary: "Create key" },
	"GitLab · the key made, shown once": {
		facts: { ...GITLAB, key: "created" },
		made: true,
		primary: "Copy Terminal",
	},
	"another host · the key made, shown once": {
		facts: {
			...GITLAB,
			provider: "other",
			repository: "https://git.acme.dev/acme/widgets",
			key: "created",
		},
		made: true,
		primary: "Copy Secret name",
	},
	"GitLab · the page loaded again": {
		facts: { ...GITLAB, ...WAITS, key: "created" },
		primary: undefined,
	},
	"GitLab · the key used": {
		facts: { ...GITLAB, base: "done", pull: "running", key: "used" },
		primary: undefined,
	},
	"GitHub · no ID, a key until the app arrives": {
		facts: { key: "not created", link: "not linked" },
		primary: "Create key",
	},
	"GitHub · the key made, shown once": {
		facts: { key: "created", link: "not linked" },
		made: true,
		primary: "Copy Terminal",
	},
	"GitHub · the app arrived": {
		facts: {
			...WAITS,
			key: "replaced",
			link: "just linked",
			change: "drop_key",
		},
		primary: "Copy Prompt · no key",
	},
	"no runner · the app arrived": {
		facts: {
			...WAITS,
			key: "replaced",
			link: "just linked",
			change: "drop_key",
		},
		noRunner: true,
		primary: "Copy Prompt · no key",
	},
	"no runner · the app arrived after the check": {
		facts: { ...DONE, key: "used", link: "just linked", change: "drop_key" },
		noRunner: true,
		primary: OPEN,
	},
	"no push access · the key made, shown once": {
		facts: { ...FORK, key: "created", link: undefined },
		made: true,
		primary: "Copy the key",
	},
	"no push access · the key made, and the repository not linked": {
		facts: { ...FORK, key: "created", link: "needs push" },
		made: true,
		primary: "Copy the key",
	},
	"GitHub · the app arrived, by hand": {
		facts: {
			...WAITS,
			key: "replaced",
			link: "just linked",
			change: "drop_key",
		},
		byHand: true,
		primary: undefined,
	},
	"GitHub · the app arrived after the check": {
		facts: { ...DONE, key: "used", link: "just linked", change: "drop_key" },
		primary: OPEN,
	},
	"GitHub · the app arrived after the check, by hand": {
		facts: { ...DONE, key: "used", link: "just linked", change: "drop_key" },
		byHand: true,
		primary: OPEN,
	},
	"GitHub · the key is left after the check": {
		facts: { ...DONE, key: "used", link: "just linked" },
		primary: OPEN,
	},
	"self-hosted · the server cannot reach GitHub": {
		facts: {
			key: "not created",
			link: undefined,
			server_github: false,
			ci: { repository: undefined } as Facts["ci"] & object,
		},
		primary: "Create key",
	},
	"no link step": { facts: { link: undefined }, primary: undefined },
	"no Docker · the pull request makes the baseline": {
		facts: { base: "in the pull request", pull: "running" },
		primary: undefined,
		says: "Waiting for the runner",
	},
	"no Docker · by hand": {
		facts: { base: "in the pull request", pull: "running" },
		byHand: true,
		primary: undefined,
	},
	"a pull request from a fork": {
		facts: {
			base: "done",
			check: "fork",
			link: "needs push",
			push: false,
			last_request: minutes(3),
		},
		primary: undefined,
	},
	"a pull request from a fork · by hand": {
		facts: {
			base: "done",
			check: "fork",
			link: "needs push",
			push: false,
			last_request: minutes(3),
		},
		byHand: true,
		primary: undefined,
	},
	"read only · in progress": {
		facts: { link: "not linked", base: "running" },
		manage: false,
		primary: undefined,
	},
	"read only · CI access ended": {
		facts: { ...WAITS, access: "unused", ci: { reason: undefined } as never },
		manage: false,
		primary: undefined,
	},
	"read only · checked": { facts: DONE, manage: false, primary: undefined },
	"read only · closed": {
		facts: { ...WAITS, closed: { at: minutes(120), user: "Lee Moss" } },
		manage: false,
		primary: undefined,
	},
};
