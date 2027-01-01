import { type Facts, GITLAB, minutes } from "./fixtures";
import { HOLDER } from "./states";

export interface StripCase {
	facts: Facts;
	manage?: false;
	/** Whether a newer read of the steps failed. */
	isUnread?: true;
	/** The current step, and its place among all. */
	current: [step: string, words: string, place: string];
	/** The one action, with the page that it opens if it is a link. */
	action?: [label: string, href?: string];
	primary?: true;
}

const WAITS: Facts = { base: "done", pull: "waiting" };
const DONE: Facts = { base: "done", check: "done" };
const QUIET = { quiet: true, last_request: minutes(9) };
const SETUP = "/console/projects/widgets/setup";
const DOCS = "/docs/reference/errors/job_failed/";
const PULL = "https://github.com/acme/widgets/pull/42";

/** Every state of the row above the runs. */
export const STRIPS: Record<string, StripCase> = {
	"after the first result": {
		facts: WAITS,
		current: ["Pull request", "Waiting 2m", "4 of 5"],
	},
	"pull request running": {
		facts: { base: "done", pull: "running" },
		current: ["Pull request", "Running 48s", "4 of 5"],
	},
	"the pull request is quiet": {
		facts: { ...WAITS, ...QUIET },
		current: ["Pull request", "Check your agent", "4 of 5"],
	},
	"the app not installed": {
		facts: { ...WAITS, link: "not linked" },
		current: ["Repository linked", "Not linked", "2 of 5"],
		action: ["Install on GitHub"],
		primary: true,
	},
	"waiting for an administrator": {
		facts: { ...WAITS, link: "administrator" },
		current: ["Repository linked", "Waiting for an administrator", "2 of 5"],
		action: ["Approve on GitHub"],
	},
	"the administrator approved": {
		facts: { ...WAITS, link: "installed" },
		current: ["Repository linked", "Approved on GitHub", "2 of 5"],
		action: ["Link repository"],
		primary: true,
	},
	"needs push access": {
		facts: { ...WAITS, link: "needs push" },
		current: ["Repository linked", "Needs push access", "2 of 5"],
		action: ["Invite", "/console/organizations/acme/members"],
	},
	"the pull request failed": {
		facts: { base: "done", pull: "failed" },
		current: ["Pull request", "job_failed", "4 of 5"],
		action: ["Docs", DOCS],
	},
	"the pull request failed, and a quiet agent": {
		facts: { base: "done", pull: "failed", ...QUIET },
		current: ["Pull request", "Check your agent", "4 of 5"],
		action: ["Docs", DOCS],
	},
	"the pull request has no results": {
		facts: { base: "done", pull: "no results" },
		current: ["Pull request", "No results", "4 of 5"],
		action: ["Docs", "/docs/concepts/adapters/"],
	},
	"the pull request failed, and the app not installed": {
		facts: { base: "done", pull: "failed", link: "not linked" },
		current: ["Pull request", "job_failed", "4 of 5"],
		action: ["Docs", DOCS],
	},
	"the pull request was not compared": {
		facts: { base: "done", check: "not compared" },
		current: ["Checked", "No boundary", "5 of 5"],
	},
	checked: {
		facts: DONE,
		current: ["Checked", "just now", "5 of 5"],
		action: ["Open pull request", PULL],
		primary: true,
	},
	"checked · 1 alert": {
		facts: { base: "done", check: "alert" },
		current: ["Checked", "1 alert", "5 of 5"],
		action: ["Open pull request", PULL],
		primary: true,
	},
	"checked · the app not installed": {
		facts: { ...DONE, link: "not linked" },
		current: ["Checked", "just now", "5 of 5"],
		action: ["Open pull request", PULL],
		primary: true,
	},
	"checked · the key was replaced": {
		facts: { ...DONE, key: "replaced" },
		current: ["Checked", "just now", "6 of 6"],
		action: ["Open pull request", PULL],
		primary: true,
	},
	"a key and the link": {
		facts: { ...WAITS, key: "not created", link: "not linked" },
		current: ["Key", "Not created", "2 of 6"],
		action: ["Create key", SETUP],
		primary: true,
	},
	"a key, and waiting for an administrator": {
		facts: {
			base: "done",
			pull: "running",
			key: "used",
			link: "administrator",
		},
		current: ["Repository linked", "Waiting for an administrator", "3 of 6"],
		action: ["Approve on GitHub"],
	},
	"the key not used yet": {
		facts: { ...GITLAB, ...WAITS, key: "created" },
		current: ["Key", "Created 3m ago", "2 of 5"],
		action: ["New key", SETUP],
	},
	"the key was replaced": {
		facts: { ...WAITS, key: "replaced" },
		current: ["Pull request", "Waiting 2m", "5 of 6"],
	},
	"the CI access was not used for 7 days": {
		facts: { ...WAITS, access: "unused" },
		current: ["CI access", "Unused for 7 days", "2 of 6"],
		action: ["Grant CI access", SETUP],
		primary: true,
	},
	"another repository holds the CI access": {
		facts: {
			...WAITS,
			access: "other_repository",
			link: "todo",
			ci: { repository: HOLDER },
		},
		current: ["CI access", `Held by ${HOLDER}`, "2 of 6"],
		action: ["Change repository", "/console/projects/widgets/connections"],
		primary: true,
	},
	"the app is suspended": {
		facts: { ...WAITS, access: "suspended", link: "suspended" },
		current: ["CI access", "Installation suspended", "2 of 6"],
		action: ["Restore on GitHub"],
		primary: true,
	},
	"a pull request from a fork": {
		facts: { base: "done", check: "fork", link: "linked", push: false },
		current: ["Pull request", "From a fork", "4 of 5"],
	},
	"no Docker · the pull request makes the baseline": {
		facts: { base: "in the pull request", pull: "running" },
		current: ["Baseline", "In the pull request", "3 of 5"],
	},
	"the merge makes the baseline": {
		facts: { base: "after the merge", check: "not compared" },
		current: ["Baseline", "After the merge", "3 of 5"],
	},
	"the newest read failed": {
		facts: { ...WAITS, key: "used", link: "not linked" },
		isUnread: true,
		current: ["Repository linked", "Not linked", "3 of 6"],
		action: ["Retry"],
	},
	"read only · the newest read failed": {
		facts: WAITS,
		manage: false,
		isUnread: true,
		current: ["Pull request", "Waiting 2m", "4 of 5"],
		action: ["Retry"],
	},
	"read only": {
		facts: { ...WAITS, link: "not linked" },
		manage: false,
		current: ["Pull request", "Waiting 2m", "4 of 5"],
	},
	"read only · checked": {
		facts: DONE,
		manage: false,
		current: ["Checked", "just now", "5 of 5"],
	},
};
