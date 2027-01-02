import { describe, expect, test } from "vitest";
import { stripOf } from "./cells";
import { type Facts, NOW, minutes, setupOf } from "./fixtures";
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
const words = (facts: Facts, step: string, view: Partial<View> = {}) =>
	strip(facts, view).cells.find((cell) => cell.step === step)?.text;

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
