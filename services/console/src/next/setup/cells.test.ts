import { describe, expect, test } from "vitest";
import { stripOf } from "./cells";
import { type Facts, NOW, minutes, setupOf } from "./fixtures";
import type { SetupSteps } from "./query";
import type { View } from "./steps";

const VIEW: View = {
	slug: "widgets",
	members: "/console/organizations/acme/members",
	acts: true,
	mayInvite: true,
	now: Date.parse(NOW),
};
const strip = (facts: Facts, view: Partial<View> = {}) =>
	stripOf(setupOf(facts), { ...VIEW, ...view });
const current = (setup: SetupSteps, view: Partial<View> = {}) => {
	const { cells, current } = stripOf(setup, { ...VIEW, ...view });
	return cells[current]?.step;
};
const words = (facts: Facts, step: string, view: Partial<View> = {}) =>
	strip(facts, view).cells.find((cell) => cell.step === step)?.text;

describe("the current step", () => {
	/** A setup whose 3 last steps have these states, and nothing else that is open. */
	const of = (...states: SetupSteps["steps"][number]["state"][]) => {
		const setup = setupOf({ base: "done" });
		const start = setup.steps.length - states.length;
		return {
			...setup,
			steps: setup.steps.map((step, index) => ({
				...step,
				state:
					index < start ? ("done" as const) : (states[index - start] ?? "done"),
			})),
		};
	};
	const STEPS = ["baseline", "pull_request", "checked"] as const;
	const ORDER = [
		"failed",
		"person",
		"waiting",
		"active",
		"todo",
		"done",
	] as const;

	// Kills a row about a step that can wait, while another one needs the reader.
	test("it is the first of the most urgent state, for each mix", () => {
		for (const a of ORDER) {
			for (const b of ORDER) {
				for (const c of ORDER) {
					const states = [a, b, c];
					if (states.every((state) => state === "done")) {
						continue;
					}
					for (const acts of [true, false]) {
						const urgent = ORDER.find(
							(state) => states.includes(state) && (acts || state !== "person"),
						);
						if (urgent === undefined || urgent === "done") {
							continue;
						}
						expect(current(of(a, b, c), { acts }), `${states} ${acts}`).toBe(
							STEPS[states.indexOf(urgent)],
						);
					}
				}
			}
		}
	});

	// Kills a setup that never ends in Runs, because its link or its key is open.
	test("once the pull request is checked, it is Checked, whatever else is open", () => {
		const done: Facts = { base: "done", check: "done" };
		for (const facts of [
			done,
			{ ...done, link: "not linked" },
			{ ...done, link: "administrator" },
			{ ...done, key: "replaced" },
			{ ...done, key: "created", link: "not linked" },
			{ ...done, access: "unused" },
			{ ...done, base: "failed" },
		] as const satisfies Facts[]) {
			expect(current(setupOf(facts))).toBe("checked");
			expect(strip(facts).action?.label).toBe("Open pull request");
			expect(strip(facts).primary).toBe(true);
		}
	});
});

// Kills a press that gives a repository CI access from a row which does not name it.
test("CI access is given on the setup page, whatever ended it", () => {
	for (const access of [
		"unused",
		"removed",
		"renamed",
		"uninstalled",
		"owner_changed",
	] as const) {
		expect(strip({ access }).action, access).toEqual({
			label: "Grant CI access",
			href: "/console/projects/widgets/setup",
		});
	}
});

describe("the words", () => {
	// Kills "Not proven" in Runs, where only the link itself has a word.
	test("the link has the word of its own state", () => {
		expect(words({ link: "not linked" }, "repository_linked")).toBe(
			"Not linked",
		);
		expect(words({ link: "installed" }, "repository_linked")).toBe(
			"Approved on GitHub",
		);
	});

	// Kills an error that a reader cannot have, told as a run with no results.
	test("a failure has its code, and none for a reader who gets none", () => {
		expect(words({ base: "refused" }, "baseline")).toBe("bandwidth_limit");
		expect(words({ base: "no results" }, "baseline")).toBe("No results");
		const setup = setupOf({ base: "refused" });
		const hidden = {
			...setup,
			steps: setup.steps.map(({ error: _error, ...step }) => step),
		};
		const { cells } = stripOf(hidden, { ...VIEW, acts: false });
		expect(cells.find(({ step }) => step === "baseline")?.text).toBe("Failed");
	});

	// Kills a call for an agent that a run or a reader's role answers.
	test("Check your agent is for a reader who can act", () => {
		const quiet: Facts = {
			base: "done",
			pull: "waiting",
			quiet: true,
			last_request: minutes(6),
		};
		expect(words(quiet, "pull_request")).toBe("Check your agent");
		expect(words(quiet, "pull_request", { acts: false })).toBe("Waiting 2m");
	});
});
