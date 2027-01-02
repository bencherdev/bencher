import * as hegel from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import { expect, test } from "vitest";
import { stripOf } from "./cells";
import {
	BASE_RUN,
	type Facts,
	GITLAB,
	NAMES,
	NOW,
	REPOSITORY,
	minutes,
	setupOf,
} from "./fixtures";
import type { SetupSteps } from "./query";
import {
	type Action,
	type Answer,
	type View,
	needsLink,
	primaryOf,
	repositoryName,
	rowsOf,
} from "./steps";

type State = SetupSteps["steps"][number]["state"];

const START = Date.parse(NOW);
const VIEW: View = {
	slug: "widgets",
	members: "/console/organizations/acme/members",
	acts: true,
	now: START,
};
const APPROVAL = "https://github.com/settings/installations/1";

const maybe = <T>(values: readonly T[]) =>
	gs.sampledFrom<T | undefined>([undefined, ...values]);

/** A setup in any state. What the pull request has follows from the check, once there is one. */
const setups = gs.composite((tc): SetupSteps => {
	const check = tc.draw(gs.sampledFrom(NAMES.check));
	const facts: Facts = {
		key: tc.draw(maybe(NAMES.key)),
		base: tc.draw(gs.sampledFrom(NAMES.base)),
		check,
		...(check === "todo" ? { pull: tc.draw(gs.sampledFrom(NAMES.pull)) } : {}),
		...(tc.draw(gs.booleans()) ? { quiet: true } : {}),
		last_request: minutes(6),
	};
	if (tc.draw(gs.booleans())) {
		return setupOf({ ...GITLAB, ...facts });
	}
	return setupOf({
		...facts,
		link: tc.draw(maybe(NAMES.link)),
		access: tc.draw(
			maybe([
				"unused",
				"removed",
				"renamed",
				"uninstalled",
				"owner_changed",
				"suspended",
				"other_repository",
			] as const),
		),
	});
});
const views = gs.composite(
	(tc): View => ({
		...VIEW,
		mayInvite: tc.draw(gs.booleans()),
		holdsKey: tc.draw(gs.booleans()),
		byHand: tc.draw(gs.booleans()),
		answer: tc.draw(
			maybe<Answer>([
				{ kind: "missing" },
				{ kind: "approval", href: APPROVAL },
			]),
		),
	}),
);

const GITHUB = { press: "install" };
const PULL = { href: `${REPOSITORY}/pull/42`, external: true };
/** Where each button leads, by its label. */
const WAYS: Record<string, object[]> = {
	"Install on GitHub": [GITHUB],
	"Restore on GitHub": [GITHUB],
	"Approve on GitHub": [GITHUB, { href: APPROVAL, external: true }],
	"Link repository": [{ press: "authorize" }],
	"Grant CI access": [{ press: "grant" }],
	"Create key": [{ press: "key" }],
	"New key": [{ press: "key" }],
	Revoke: [{ press: "revoke" }],
	"Change repository": [{ href: "/console/projects/widgets/connections" }],
	Invite: [{ href: VIEW.members }],
	"Open pull request": [PULL],
	"Open merge request": [PULL],
};
const wayOf = ({ label: _, short: _short, fits: _fits, ...way }: Action) => way;

// Kills a button for a reader whom the API refuses, a row that says it needs
// them, and a fact that only a person who can act reads.
test("property_a_reader_who_cannot_act_reads_the_same_and_is_asked_for_nothing", () =>
	new hegel.Hegel((tc) => {
		const setup = tc.draw(setups, "setup");
		const view: View = {
			...tc.draw(views, "view"),
			// Only a person who can act made a key here, or came back from GitHub.
			holdsKey: false,
			answer: undefined,
		};
		const reader = { ...view, acts: false };
		const marks = rowsOf(setup, view).map(({ mark }) => mark);
		for (const [index, row] of rowsOf(setup, reader).entries()) {
			expect(row.actions).toEqual([]);
			expect(row.state).not.toMatchObject({ text: "Check your agent" });
			if (marks[index] === "ask") {
				expect(row.mark).toBe("hold");
			}
		}
		const facts = (view: View) =>
			rowsOf(setup, view).map(({ name, data }) => ({ name, data }));
		expect(facts(reader)).toEqual(facts(view));
		expect(stripOf(setup, reader).action).toBeUndefined();
	}).runSync());

// Kills a row that needs the reader with no way on, a button that leads to the
// place of another one, a short label that is not the start of the whole one,
// which the page cuts there, and a primary action of a step that can wait.
test("property_a_step_that_needs_the_reader_has_its_own_way_on", () =>
	new hegel.Hegel((tc) => {
		const setup = tc.draw(setups, "setup");
		const view = tc.draw(views, "view");
		const rows = rowsOf(setup, view);
		for (const { step, mark, actions } of rows) {
			// The page shows the key itself, which its row waits for.
			if (mark === "ask" && !(step === "key" && view.holdsKey)) {
				expect(actions, step).not.toEqual([]);
			}
			for (const action of actions) {
				expect(WAYS[action.label], action.label).toContainEqual(wayOf(action));
				if (action.short !== undefined) {
					expect(action.label.startsWith(`${action.short} `)).toBe(true);
				}
			}
		}
		const isChecked = setup.checked !== undefined;
		expect(primaryOf(rows, isChecked)).toBe(
			isChecked
				? "pull_request"
				: rows.find(({ mark }) => mark === "ask")?.step,
		);
		const link = rows.find(({ step }) => step === "repository_linked");
		expect(needsLink(setup)).toBe(
			link?.mark === "ask" || link?.mark === "hold",
		);
	}).runSync());

/** What the setup page alone does, since it shows a new key and names a repository. */
const ON_ITS_PAGE = ["Create key", "New key", "Revoke", "Grant CI access"];

// Kills a press in Runs that makes a key, which only the setup page shows, or
// that gives a repository CI access which the row does not name; an error with
// no page; and a setup that never ends in Runs.
test("property_the_row_above_the_runs_has_the_first_action_of_its_step", () =>
	new hegel.Hegel((tc) => {
		const setup = tc.draw(setups, "setup");
		const { cells, current, action, primary } = stripOf(setup, VIEW);
		const rows = rowsOf(setup, VIEW);
		expect(cells.map(({ step, name, mark }) => [step, name, mark])).toEqual(
			rows.map(({ step, name, mark }) => [step, name, mark]),
		);
		const step = setup.steps[current];
		const isChecked = setup.checked !== undefined;
		// The states of the row's own browser test have each answer by hand.
		expect(primary).toBe(isChecked || cells[current]?.mark === "ask");
		if (step?.state === "failed") {
			expect(action).toEqual({
				label: "Docs",
				href: step.error
					? `/docs/reference/errors/${step.error}/`
					: "/docs/concepts/adapters/",
			});
			return;
		}
		const [first] =
			(isChecked
				? rows.find(({ step }) => step === "pull_request")
				: rows[current]
			)?.actions ?? [];
		if (isChecked) {
			expect(first?.label).toMatch(/^Open (pull|merge) request$/);
		}
		expect(action).toEqual(
			first && ON_ITS_PAGE.includes(first.label)
				? { label: first.label, href: "/console/projects/widgets/setup" }
				: first,
		);
	}).runSync());

const URGENCY: State[] = [
	"failed",
	"person",
	"waiting",
	"active",
	"todo",
	"done",
];
const STEPS = setupOf({ key: "used", access: "unused", base: "done" }).steps;

// Kills a row about a step that can wait, while another one needs the reader, and
// one that leaves out a state of 1 step.
test("property_the_row_above_the_runs_is_about_the_most_urgent_step", () =>
	new hegel.Hegel((tc) => {
		const others = tc.draw(
			gs.arrays(gs.sampledFrom(URGENCY), {
				minSize: STEPS.length,
				maxSize: STEPS.length,
			}),
			"others",
		);
		const acts = tc.draw(gs.booleans(), "acts");
		// What waits for somebody who can act is not about this reader.
		const isForOthers = (state: State) => state === "person" && !acts;
		const currentOf = (states: State[], facts: Facts = {}) => {
			const setup: SetupSteps = {
				...setupOf(facts),
				steps: STEPS.map((step, index) => ({
					...step,
					state: states[index] ?? "done",
				})),
			};
			const { cells, current } = stripOf(setup, { ...VIEW, acts });
			return cells[current]?.step;
		};
		for (const [urgency, state] of URGENCY.entries()) {
			if (state === "done" || isForOthers(state)) {
				continue;
			}
			for (const [at, { step }] of STEPS.entries()) {
				// Before the step nothing is as urgent, and after it nothing is more so.
				const states = others.map((other, index) => {
					const than = URGENCY.indexOf(other) - urgency;
					const canStand = index < at ? than > 0 : than >= 0;
					return canStand || isForOthers(other) ? other : "done";
				});
				states[at] = state;
				expect(currentOf(states), states.join()).toBe(step);
				expect(currentOf(states, { check: "done" })).toBe("checked");
			}
		}
		const open = others.map((other) => (isForOthers(other) ? other : "done"));
		expect(currentOf(open)).toBe(STEPS[0]?.step);
	}).runSync());

const SECOND = 1_000;
const UNITS = { s: SECOND, m: 60 * SECOND, h: 3_600 * SECOND };

// Kills a time that counts from the browser's clock or from the time of another
// event, one that is rounded up, and one below 0, when a runner's clock is ahead.
test("property_a_step_that_goes_on_says_for_how_long_in_whole_units", () =>
	new hegel.Hegel((tc) => {
		const unit = tc.draw(gs.sampledFrom(["s", "m", "h"] as const), "unit");
		const count = tc.draw(
			gs.integers({ minValue: unit === "s" ? 0 : 1, maxValue: 59 }),
			"count",
		);
		const rest = tc.draw(
			gs.integers({ minValue: 0, maxValue: UNITS[unit] - 1 }),
			"rest",
		);
		const isAhead = tc.draw(gs.booleans(), "isAhead");
		const passed = count * UNITS[unit] + rest;
		const since = START - (isAhead ? -passed : passed);
		const said = isAhead ? "0s" : `${count}${unit}`;
		const at = new Date(since).toISOString();
		const other = minutes(7);
		const baseline = (setup: SetupSteps) =>
			rowsOf(setup, VIEW).find(({ step }) => step === "baseline")?.state;
		const of = (fields: Partial<SetupSteps["steps"][number]>, more?: Facts) => {
			const setup = setupOf({ last_request: other, ...more });
			return baseline({
				...setup,
				steps: setup.steps.map((step) =>
					step.step === "baseline" ? { ...step, ...fields } : step,
				),
			});
		};
		const created = Date.parse(other);
		expect(of({ time: at })).toEqual({
			kind: "pill",
			status: "waiting",
			time: said,
		});
		expect(
			of({
				time: other,
				run: { ...BASE_RUN, job: { status: "queued", created: since } },
			}),
		).toEqual({ kind: "pill", status: "queued", time: said });
		expect(
			of({
				time: other,
				run: {
					...BASE_RUN,
					job: { status: "running", created, started: since },
				},
			}),
		).toEqual({ kind: "pill", status: "running", time: said });
		expect(of({ time: at, run: BASE_RUN })).toEqual({
			kind: "pill",
			status: "running",
			time: said,
		});
		expect(
			of({ time: other }, { quiet: true, last_request: at }),
		).toMatchObject({ text: "Check your agent", after: said });
	})
		.example("s", 59, 999, false)
		.example("m", 1, 0, false)
		.example("m", 59, 59_999, false)
		.example("h", 1, 0, false)
		.example("h", 59, 3_599_999, false)
		.runSync());

// Kills a percentage with a rounding error, or that loses a digit, and 1 alerts.
test("property_a_check_says_its_alerts_and_its_boundary_as_a_percentage", () =>
	new hegel.Hegel((tc) => {
		const digits = tc.draw(
			gs.integers({ minValue: 1, maxValue: 999 }),
			"digits",
		);
		const places = tc.draw(gs.integers({ minValue: 0, maxValue: 5 }), "places");
		const alerts = tc.draw(gs.integers({ minValue: 0, maxValue: 3 }), "alerts");
		const setup = setupOf({ check: "done" });
		const checked = setup.steps.at(-1);
		if (checked?.run) {
			checked.run.boundary = Number(`${digits}e-${places}`);
			checked.run.alerts = alerts;
		}
		// A percent is 2 places less.
		const padded = `${digits}00`.padStart(places + 1, "0");
		const point = padded.length - places;
		const percent = `${padded.slice(0, point)}.${padded.slice(point)}`;
		const data = rowsOf(setup, VIEW).at(-1)?.data ?? [];
		expect(data.map(({ text }) => text).join(" · ")).toBe(
			`${alerts} ${alerts === 1 ? "alert" : "alerts"} · ${percent.replace(/\.?0*$/, "")}%`,
		);
	}).runSync());

const words = gs.fromRegex("[A-Za-z][A-Za-z0-9_-]{0,8}");

// Kills a repository on GitHub Enterprise named with its host, and one of
// another host named without it.
test("property_a_repository_has_its_host_only_away_from_the_servers_github", () =>
	new hegel.Hegel((tc) => {
		const host = tc.draw(
			gs.sampledFrom(["github.com", "git.acme.dev:8443"]),
			"host",
		);
		const path = tc
			.draw(gs.arrays(words, { minSize: 2, maxSize: 4 }), "path")
			.join("/");
		const end = tc.draw(gs.sampledFrom(["", "/"]), "end");
		const url = `https://${host}/${path}${end}`;
		expect(repositoryName(url, true)).toBe(path);
		expect(repositoryName(url, false)).toBe(`${host}/${path}`);
	}).runSync());
