import { describe, expect, test } from "vitest";
import {
	BASE_REPORT,
	BASE_RUN,
	BASE_VERSION,
	type Facts,
	GITLAB,
	NOW,
	PULL_REPORT,
	PULL_RUN,
	PULL_VERSION,
	REPOSITORY,
	before,
	job,
	minutes,
	setupOf,
} from "./fixtures";
import {
	type Answer,
	type Row,
	type State,
	type View,
	failureOfSteps,
	isRunning,
	ownName,
	primaryOf,
	repositoryName,
	rowsOf,
} from "./steps";

const VIEW: View = {
	slug: "widgets",
	members: "/console/organizations/acme/members",
	acts: true,
	mayInvite: true,
	hasRunner: true,
	now: Date.parse(NOW),
};
const RUNS = "/console/projects/widgets/runs";
const REPORTS = "/console/projects/widgets/reports";

const rows = (facts: Facts, view: Partial<View> = {}) =>
	rowsOf(setupOf(facts), { ...VIEW, ...view });
const row = (step: Row["step"], facts: Facts, view: Partial<View> = {}) => {
	const found = rows(facts, view).find((row) => row.step === step);
	if (!found) {
		throw new Error(`The setup has no step ${step}`);
	}
	return found;
};
/** A state as a person reads it. */
const said = (state: State) => {
	switch (state.kind) {
		case "text":
			return state.text;
		case "token":
			return `${state.text}${state.holder ?? ""}${state.after ? ` ${state.after}` : ""}`;
		case "pill":
			return [state.status, state.time].filter(Boolean).join(" ");
	}
};
const read = (row: Row) => [
	row.mark,
	row.data.map(({ text }) => text).join(" · "),
	said(row.state),
	...row.actions.map(({ label }) => label),
];

describe("the link's row", () => {
	const REASONS = [
		"not linked",
		"installed",
		"administrator",
		"needs push",
		"suspended",
		"uninstalled",
	] as const;
	const words = (more: Facts, view: Partial<View> = {}) =>
		REASONS.map((link) =>
			said(row("repository_linked", { ...more, link }, view).state),
		);
	const OWN_WORDS = [
		"Not linked",
		"Approved on GitHub",
		"Waiting for an administrator",
		"Needs push access",
		"Disconnected",
		"Disconnected",
	];

	// Kills Not proven beside a key, after the access ended, or in place of a
	// reason that says more; and one that only a person who manages the project
	// reads.
	test("Not proven takes the place of 2 reasons, only while an unproven access is live", () => {
		for (const acts of [true, false]) {
			expect(words({}, { acts })).toEqual([
				"Not proven",
				"Not proven",
				...OWN_WORDS.slice(2),
			]);
			expect(words({ key: "created" }, { acts })).toEqual(OWN_WORDS);
			expect(words({ access: "unused" }, { acts })).toEqual(OWN_WORDS);
			expect(words({ ci: { proven: true } }, { acts })).toEqual(OWN_WORDS);
		}
	});

	// Kills a row that offers no way on, or a button that another reason has.
	test("each reason has its own actions, and only for a reader who may act", () => {
		const actions = (view: Partial<View> = {}) =>
			REASONS.map((link) =>
				row("repository_linked", { link }, view).actions.map(
					({ label }) => label,
				),
			);
		expect(actions()).toEqual([
			["Install on GitHub", "Link repository"],
			["Link repository"],
			["Approve on GitHub", "Link repository"],
			["Invite", "Link repository"],
			["Restore on GitHub"],
			["Install on GitHub"],
		]);
		expect(actions({ acts: false }).flat()).toEqual([]);
	});

	// Kills a way to a page that refuses the reader.
	test("only a reader who may invite is offered to", () => {
		const actions = (mayInvite: boolean) =>
			row("repository_linked", { link: "needs push" }, { mayInvite }).actions;
		expect(actions(true)).toMatchObject([
			{ label: "Invite", href: VIEW.members },
			{ label: "Link repository" },
		]);
		expect(actions(false)).toMatchObject([{ label: "Link repository" }]);
	});

	// Kills a suspended app with 2 buttons for the same page, or with none.
	test("Restore on GitHub is on the page exactly once", () => {
		const count = (facts: Facts) =>
			rows(facts)
				.flatMap(({ actions }) => actions)
				.filter(({ label }) => label === "Restore on GitHub").length;
		expect(count({ link: "suspended", access: "suspended" })).toBe(1);
		expect(count({ link: "suspended" })).toBe(1);
		expect(count({ link: "suspended", key: "used" })).toBe(1);
	});

	const MISSING: Answer = { kind: "missing" };
	const APPROVAL: Answer = { kind: "approval", href: "https://github.com/x" };

	// Kills an answer of GitHub that the row does not say, or that hides why
	// somebody else must act.
	test("a repository that GitHub does not offer replaces 2 of the words", () => {
		expect(words({}, { answer: MISSING })).toEqual([
			"Not offered by GitHub",
			"Not offered by GitHub",
			...OWN_WORDS.slice(2),
		]);
		for (const link of ["not linked", "installed"] as const) {
			expect(
				row("repository_linked", { link }, { answer: MISSING }).actions.map(
					({ label }) => label,
				),
			).toEqual(["Install on GitHub", "Link repository"]);
		}
	});

	test("an installation that needs an approval replaces every word", () => {
		for (const link of REASONS) {
			const linked = row("repository_linked", { link }, { answer: APPROVAL });
			expect(said(linked.state)).toBe("Approval required");
			expect(linked.actions).toMatchObject([
				{ label: "Approve on GitHub", href: "https://github.com/x" },
				{ label: "Link repository", press: "authorize" },
			]);
		}
	});

	// Kills an answer that draws over a link that is there, or over one that
	// waits for another repository to go.
	test("an answer changes no other row", () => {
		for (const answer of [MISSING, APPROVAL]) {
			for (const link of ["linked", "todo"] as const) {
				expect(row("repository_linked", { link }, { answer })).toEqual(
					row("repository_linked", { link }),
				);
			}
		}
	});
});

describe("the row of the CI access", () => {
	// Kills a reason without its words, or with another one's action.
	test("each reason says what it is and what the person does", () => {
		const of = (access: Facts["access"], ci: Facts["ci"] = {}) =>
			read(row("ci_access", { access, ci }));
		const own = "acme/widgets";
		expect(of("unused")).toEqual([
			"ask",
			own,
			"Unused for 7 days",
			"Grant CI access",
		]);
		expect(of("removed")).toEqual(["ask", own, "Removed", "Grant CI access"]);
		expect(of("uninstalled")).toEqual([
			"ask",
			own,
			"App uninstalled",
			"Grant CI access",
		]);
		expect(of("owner_changed", { repository: "globex/widgets" })).toEqual([
			"ask",
			"globex/widgets",
			"Owner changed",
			"Grant CI access",
			"Create key",
		]);
		expect(of("renamed", { repository: "acme/gadgets" })).toEqual([
			"ask",
			"acme/gadgets",
			"Renamed",
			"Grant CI access",
		]);
		expect(of("suspended")).toEqual([
			"ask",
			own,
			"Installation suspended",
			"Restore on GitHub",
		]);
		expect(of("other_repository", { repository: "acme/old" })).toEqual([
			"ask",
			"",
			"Held by acme/old",
			"Change repository",
		]);
	});

	// Kills a red that says something is broken where somebody only has to act.
	test("only a new owner is red", () => {
		const tone = (access: Facts["access"]) => {
			const { state } = row("ci_access", { access });
			return state.kind === "token" ? state.tone : undefined;
		};
		expect(tone("owner_changed")).toBe("red");
		for (const access of [
			"unused",
			"removed",
			"uninstalled",
			"renamed",
			"suspended",
			"other_repository",
		] as const) {
			expect(tone(access), access).toBe("yellow");
		}
	});

	// Kills a change of the repository that this page makes by itself.
	test("Change repository opens Connections", () => {
		expect(row("ci_access", { access: "other_repository" }).actions).toEqual([
			expect.objectContaining({
				href: "/console/projects/widgets/connections",
			}),
		]);
	});

	test("a reader who cannot manage the project reads that it waits", () => {
		const facts: Facts = {
			access: "unused",
			ci: { reason: undefined as never },
		};
		expect(read(row("ci_access", facts, { acts: false }))).toEqual([
			"hold",
			"",
			"Waiting",
		]);
	});
});

describe("the key's row", () => {
	const of = (facts: Facts, view: Partial<View> = {}) =>
		read(row("key", facts, view));
	const NAME = "BENCHER_API_KEY";

	// Kills a key that is offered for a revoke while CI needs it, or that stays
	// for good once the access replaced it.
	test("each state has its words and its action", () => {
		expect(of(GITLAB)).toEqual(["ask", NAME, "Not created", "Create key"]);
		expect(of(GITLAB, { acts: false })).toEqual(["hold", NAME, "Not created"]);
		const created: Facts = { ...GITLAB, key: "created" };
		expect(of(created)).toEqual(["now", NAME, "Created 3m ago", "New key"]);
		expect(of(created, { holdsKey: true })).toEqual([
			"ask",
			NAME,
			"waiting 3m",
		]);
		expect(of({ ...GITLAB, key: "used" })).toEqual(["done", NAME, "1m ago"]);
		expect(of({ key: "used" })).toEqual(["done", NAME, "1m ago", "Revoke"]);
		expect(of({ key: "replaced" })).toEqual([
			"done",
			NAME,
			"Created 3m ago",
			"Revoke",
		]);
		// Its workflows sign in with the key, and nobody knows that yet of one that is not read.
		for (const hasRunner of [false, undefined]) {
			for (const key of ["used", "replaced"] as const) {
				expect(of({ key }, { hasRunner })).not.toContain("Revoke");
			}
		}
		// One that CI can still come to use waits, whatever took its place.
		for (const access of [undefined, "removed"] as const) {
			const replaced: Facts = { key: "replaced", ...(access && { access }) };
			const view = { hasRunner: false, needsKey: true };
			expect(of(replaced, view)).toEqual(of(created));
			expect(of(replaced, { ...view, holdsKey: true })).toEqual(
				of(created, { holdsKey: true }),
			);
			expect(of(replaced, { ...view, needsKey: false })).toEqual([
				"done",
				NAME,
				"Created 3m ago",
			]);
		}
		// The access that replaced it has ended, so CI can need a key again.
		expect(of({ key: "replaced", access: "removed" })).toEqual([
			"done",
			NAME,
			"Created 3m ago",
		]);
	});
});

describe("the runs", () => {
	const at = (step: "baseline" | "pull_request" | "checked", facts: Facts) =>
		read(row(step, facts));

	// Kills a state read as another one, or with another time.
	test("the baseline says how its run goes", () => {
		const base = (base: Facts["base"]) => at("baseline", { base });
		expect(base("waiting")).toEqual(["now", "main", "waiting 2m"]);
		expect(base("queued")).toEqual(["now", "main · 3f1c2ab", "queued 1m"]);
		expect(base("running")).toEqual(["now", "main · 3f1c2ab", "running 1m"]);
		expect(base("in the pull request")).toEqual([
			"now",
			"main · 3f1c2ab",
			"In the pull request",
		]);
		expect(
			at("baseline", { base: "after the merge", check: "not compared" }),
		).toEqual(["hold", "main", "After the merge"]);
		// Another run of the pull request makes it, with no merge.
		expect(
			at("baseline", { base: "in the pull request", check: "not compared" }),
		).toEqual(["now", "main · 3f1c2ab", "In the pull request"]);
		expect(base("failed")).toEqual([
			"failed",
			"main · 3f1c2ab",
			"failed 2m 04s",
		]);
		expect(base("canceled")).toEqual([
			"failed",
			"main · 3f1c2ab",
			"canceled 2m 04s",
		]);
		expect(base("no results")).toEqual(["failed", "main · 3f1c2ab", "failed"]);
		expect(base("refused")).toEqual(["failed", "main", "just now"]);
		expect(base("done")).toEqual(["done", "main · 3f1c2ab", "2m ago"]);
		expect(base("done, no run")).toEqual(["done", "main", "2m ago"]);
	});

	test("a repository with no known default branch names none", () => {
		expect(at("baseline", { default_branch: undefined })).toEqual([
			"now",
			"",
			"waiting 2m",
		]);
	});

	test("the pull request says how its run goes, and opens at the end", () => {
		const pull = (pull: Facts["pull"]) =>
			at("pull_request", { base: "done", pull });
		expect(pull("todo")).toEqual(["todo", "", "Not started"]);
		expect(pull("waiting")).toEqual(["now", "", "waiting 2m"]);
		expect(pull("running")).toEqual(["now", "#42 · 9d04e7f", "running 48s"]);
		expect(pull("no results")).toEqual(["failed", "#42 · 9d04e7f", "failed"]);
		expect(pull("done")).toEqual(["done", "#42 · 9d04e7f", "1m ago"]);
		expect(pull("fork")).toEqual(["hold", "", "From a fork"]);
		expect(at("pull_request", { base: "done", check: "done" })).toEqual([
			"done",
			"#42 · 9d04e7f",
			"1m ago",
			"Open pull request",
		]);
	});

	// Kills the one primary action at the end that opens Bencher's report in place
	// of the pull request with the check.
	test("Open pull request opens the page of the pull request", () => {
		for (const [provider, name] of [
			["github", "pull"],
			["gitlab", "merge"],
		] as const) {
			expect(
				row("pull_request", { provider, base: "done", check: "done" }).actions,
			).toEqual([
				{
					label: `Open ${name} request`,
					short: "Open",
					fits: true,
					href: `${REPOSITORY}/pull/42`,
					external: true,
				},
			]);
		}
	});

	// Kills a check that hides an alert, or a comparison that never was one.
	test("the check says its alerts, its boundary, and that nothing was compared", () => {
		const check = (check: Facts["check"], more: Facts = {}) =>
			at("checked", { base: "done", check, ...more });
		expect(check("todo")).toEqual(["todo", "", "Not started"]);
		expect(check("done")).toEqual(["done", "0 alerts · 5%", "just now"]);
		expect(check("alert")).toEqual(["alert", "1 alert · 5%", "just now"]);
		expect(check("not compared")).toEqual(["hold", "9d04e7f", "No boundary"]);
		// The person can go on without a comparison, so it is no error.
		expect(
			row("checked", { base: "done", check: "not compared" }).state,
		).toMatchObject({ tone: "yellow" });
		expect(check("fork")).toEqual(["hold", "", "After the merge"]);
		const quiet: Facts = { quiet: true, last_request: minutes(9) };
		expect(check("not compared", quiet)).toEqual([
			"hold",
			"9d04e7f",
			"Check your agent 9m",
		]);
	});

	test("a boundary reads as a percentage without a rounding error", () => {
		for (const [boundary, percent] of [
			[0.05, "5%"],
			[0.07, "7%"],
			[0.125, "12.5%"],
			[2, "200%"],
		] as const) {
			const setup = setupOf({ base: "done", check: "done" });
			const checked = setup.steps.at(-1);
			if (checked) {
				checked.run = { ...PULL_RUN, alerts: 2, boundary };
			}
			expect(read(rowsOf(setup, VIEW).at(-1) as Row)[1]).toBe(
				`2 alerts · ${percent}`,
			);
		}
	});

	// Kills a commit that opens another page than its run's.
	test("a commit opens its run, and its report once the step is done", () => {
		const hrefs = (step: Row["step"], facts: Facts) =>
			row(step, facts).data.map(({ href }) => href);
		expect(hrefs("baseline", { base: "running" })).toEqual([
			undefined,
			`${RUNS}/${BASE_VERSION}`,
		]);
		expect(hrefs("baseline", { base: "done" })).toEqual([
			undefined,
			`${REPORTS}/${BASE_REPORT}`,
		]);
		expect(hrefs("pull_request", { base: "done", pull: "failed" })).toEqual([
			`${REPOSITORY}/pull/42`,
			`${RUNS}/${PULL_VERSION}`,
		]);
		expect(hrefs("checked", { base: "done", check: "done" })).toEqual([
			`${REPORTS}/${PULL_REPORT}`,
		]);
	});

	// Kills a number that links to an address that a run made up, and a check
	// with nothing to open.
	test("a pull request with no page is plain text, and Open opens its report", () => {
		const setup = setupOf({ base: "done", check: "done" });
		for (const step of setup.steps) {
			if (step.run) {
				const { url: _, ...run } = step.run;
				step.run = run;
			}
		}
		const pull = rowsOf(setup, VIEW).find(
			({ step }) => step === "pull_request",
		);
		expect(pull?.data[0]).toEqual({ text: "#42", href: undefined });
		expect(pull?.actions).toMatchObject([
			{ label: "Open pull request", href: `${REPORTS}/${PULL_REPORT}` },
		]);
	});

	test("a run with no commit still opens", () => {
		const setup = setupOf({ base: "running" });
		const base = setup.steps.find(({ step }) => step === "baseline");
		if (base) {
			const { hash: _, ...run } = BASE_RUN;
			base.run = { ...run, job: job("running", 5) };
		}
		expect(
			read(rowsOf(setup, VIEW).find(({ step }) => step === "baseline") as Row),
		).toEqual(["now", "main · Run", "running 5s"]);
	});

	// Kills an agent asked after while a job runs, by a person who does the
	// steps by hand, or for a reader who has no agent there.
	test("a quiet agent shows in the row that waits for it", () => {
		const quiet: Facts = { quiet: true, last_request: minutes(6) };
		expect(at("baseline", quiet)).toEqual([
			"hold",
			"main",
			"Check your agent 6m",
		]);
		for (const view of [{ byHand: true }, { acts: false }]) {
			expect(read(row("baseline", quiet, view))).toEqual([
				"now",
				"main",
				"waiting 2m",
			]);
		}
		expect(at("baseline", { ...quiet, base: "failed" })[2]).toBe(
			"failed 2m 04s",
		);
	});
});

describe("the page", () => {
	test("GitLab has a merge request", () => {
		expect(rows({ ...GITLAB, key: "used" }).map(({ name }) => name)).toEqual([
			"Approved",
			"Key",
			"Baseline",
			"Merge request",
			"Checked",
		]);
		expect(
			row("pull_request", { ...GITLAB, base: "done", check: "done" }).actions,
		).toMatchObject([{ label: "Open merge request" }]);
	});

	// Kills a repository on GitHub Enterprise named with its host, and one of
	// another host named without it.
	test("a repository has its host only away from the server's GitHub", () => {
		expect(repositoryName("https://git.acme.dev/acme/widgets/", true)).toBe(
			"acme/widgets",
		);
		expect(repositoryName("https://gitlab.com/acme/tools/widgets", false)).toBe(
			"gitlab.com/acme/tools/widgets",
		);
		expect(ownName(setupOf({ repository: undefined }))).toBeUndefined();
	});

	// Kills 2 primary actions, or one that the end of the setup does not have.
	test("the first row that needs the person is primary, and at the end the pull request", () => {
		const primary = (facts: Facts) =>
			primaryOf(rows(facts), setupOf(facts).checked !== undefined);
		expect(primary({ key: "not created", link: "not linked" })).toBe("key");
		expect(primary({ access: "unused", link: "not linked" })).toBe("ci_access");
		expect(primary({ link: "not linked" })).toBe("repository_linked");
		expect(primary({ link: "administrator" })).toBeUndefined();
		expect(primary({ link: "not linked", base: "done", check: "done" })).toBe(
			"pull_request",
		);
	});

	// Kills a page that waits for a runner on a server that has none, where the
	// jobs of CI send their results themselves.
	test("only a run that a runner has is waited for", () => {
		const running = (facts: Facts) => isRunning(setupOf(facts));
		expect(running({ base: "queued" })).toBe(true);
		expect(running({ base: "in the pull request" })).toBe(true);
		expect(running({ base: "done", pull: "running" })).toBe(true);
		expect(running({ base: "done", pull: "arriving" })).toBe(false);
		expect(running({ base: "after the merge", check: "not compared" })).toBe(
			false,
		);
		expect(running({})).toBe(false);
		expect(running({ base: "failed" })).toBe(false);
		expect(running({ base: "done", check: "not compared" })).toBe(false);
	});

	// Kills an error with no code, or a refused request with a link to no run.
	test("a failure has its code, and its run if it had one", () => {
		const failure = (facts: Facts) => failureOfSteps(setupOf(facts), "widgets");
		expect(failure({})).toBeUndefined();
		expect(failure({ base: "failed" })).toEqual({
			code: "job_failed",
			run: `${RUNS}/${BASE_VERSION}`,
		});
		expect(failure({ base: "refused" })).toEqual({ code: "bandwidth_limit" });
		expect(failure({ base: "done", pull: "no results" })).toEqual({
			run: `${RUNS}/${PULL_VERSION}`,
		});
	});

	test("an age counts from the clock that the view gives", () => {
		const later = { now: Date.parse(NOW) + 60 * 60_000 };
		expect(read(row("approved", {}, later))).toEqual([
			"done",
			"ada-mac",
			"1h ago",
		]);
		expect(read(row("baseline", { last_request: before(0) }, later))).toEqual([
			"now",
			"main",
			"waiting 1h",
		]);
		// Kills an age below 0, when the clock of a runner is ahead of the server's.
		const earlier = { now: Date.parse(NOW) - 60 * 60_000 };
		expect(read(row("baseline", {}, earlier))).toEqual([
			"now",
			"main",
			"waiting 0s",
		]);
	});
});
